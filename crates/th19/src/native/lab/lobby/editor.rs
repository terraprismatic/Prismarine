//! Frame-polled name editing. The parent owns menu/device suppression while editing
//! and should consume the exit key until release when leaving the editor.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const LIMIT: usize = 24;
const INVALID: &str = "Use ASCII letters, numbers, spaces, _, . or -.";
const TOO_LONG: &str = "Use at most 24 characters.";

type Paste = Result<String, &'static str>;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Event {
    None,
    Changed,
    Accept,
    Cancel,
    Error(&'static str),
}

#[derive(Clone, Copy)]
enum Key {
    Left,
    Right,
    Home,
    End,
    Backspace,
    Clear,
    Delete,
    Enter,
    Escape,
    Paste,
    Text([u16; 16], usize),
}

pub(super) struct Editor {
    text: String,
    caret: usize,
    #[cfg(windows)]
    focus: Option<(usize, u32)>,
    down: [bool; 256],
    repeat: [Option<Instant>; 256],
    keys: VecDeque<Key>,
    paste: Option<std::sync::mpsc::Receiver<Paste>>,
}

impl Editor {
    pub(super) fn new(text: String) -> Self {
        let caret = text.len();
        #[allow(unused_mut)]
        let mut editor = Self {
            text,
            caret,
            #[cfg(windows)]
            focus: None,
            down: [false; 256],
            repeat: [None; 256],
            keys: VecDeque::new(),
            paste: None,
        };
        #[cfg(all(windows, not(test)))]
        editor.sample();
        editor
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn caret(&self) -> usize {
        self.caret
    }

    // In an active field a keyboard binding such as X is always text. Only
    // accept a game-device cancel when no keyboard key could have caused it.
    pub(super) fn controller_only(&self) -> bool {
        self.focus.is_some() && !self.down.iter().any(|&key| key)
    }

    pub(super) fn poll(&mut self) -> Event {
        #[cfg(windows)]
        self.sample();
        if let Some(paste) = &self.paste {
            // Escape remains responsive even if the clipboard owner is hung.
            if self.keys.iter().any(|key| matches!(key, Key::Escape)) {
                self.keys.clear();
                self.paste = None;
                return Event::Cancel;
            }
            match paste.try_recv() {
                Ok(result) => {
                    self.paste = None;
                    return self.apply_paste(result);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.paste = None;
                    return Event::Error("Could not read the clipboard.");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return Event::None,
            }
        }
        while let Some(key) = self.keys.pop_front() {
            let event = match key {
                #[cfg(windows)]
                Key::Paste => match win::start_paste() {
                    Ok(paste) => {
                        self.paste = Some(paste);
                        return Event::None;
                    }
                    Err(message) => Event::Error(message),
                },
                _ => self.edit(key),
            };
            if event != Event::None {
                return event;
            }
        }
        Event::None
    }

    fn apply_paste(&mut self, result: Paste) -> Event {
        match result {
            Ok(text) => self.insert(&text),
            Err(message) => Event::Error(message),
        }
    }

    pub(super) fn insert(&mut self, text: &str) -> Event {
        if !allowed(text) {
            return Event::Error(INVALID);
        }
        if text.is_empty() {
            return Event::None;
        }
        if text.len() > LIMIT.saturating_sub(self.text.len()) {
            return Event::Error(TOO_LONG);
        }
        self.text.insert_str(self.caret, text);
        self.caret += text.len();
        Event::Changed
    }

    fn left(&self, at: usize) -> usize {
        self.text[..at]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn right(&self) -> usize {
        self.caret
            + self.text[self.caret..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn edit(&mut self, key: Key) -> Event {
        let old = self.caret;
        self.caret = match key {
            Key::Left => self.left(old),
            Key::Right => self.right(),
            Key::Home => 0,
            Key::End => self.text.len(),
            Key::Backspace | Key::Clear | Key::Delete => {
                let (start, end) = match key {
                    Key::Delete => (old, self.right()),
                    Key::Clear => (0, self.text.len()),
                    _ => (self.left(old), old),
                };
                if start == end {
                    return Event::None;
                }
                self.text.replace_range(start..end, "");
                self.caret = start;
                return Event::Changed;
            }
            Key::Enter => {
                return if self.text.is_empty() {
                    Event::Error("Enter a name.")
                } else if !allowed(&self.text) {
                    Event::Error(INVALID)
                } else if self.text.len() > LIMIT {
                    Event::Error(TOO_LONG)
                } else if self.text.starts_with(' ') || self.text.ends_with(' ') {
                    Event::Error("Remove leading or trailing spaces.")
                } else {
                    Event::Accept
                };
            }
            Key::Escape => return Event::Cancel,
            Key::Text(units, len) => {
                return match String::from_utf16(&units[..len]) {
                    Ok(text) => self.insert(&text),
                    Err(_) => Event::Error(INVALID),
                };
            }
            Key::Paste => return Event::None,
        };
        if self.caret != old {
            Event::Changed
        } else {
            Event::None
        }
    }
}

pub(super) fn valid(text: &str) -> bool {
    !text.is_empty() && text.len() <= LIMIT && text.trim() == text && allowed(text)
}

fn allowed(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" _.-".contains(&b))
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::{
        ffi::c_void,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
    };

    const SHIFT: usize = 0x10;
    const CTRL: usize = 0x11;
    const ALT: usize = 0x12;
    const CAPS: usize = 0x14;
    const NUM_LOCK: usize = 0x90;
    const SCROLL_LOCK: usize = 0x91;
    const CF_UNICODETEXT: u32 = 13;
    const INITIAL_REPEAT: Duration = Duration::from_millis(400);
    const REPEAT: Duration = Duration::from_millis(40);

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> usize;
        fn GetWindowThreadProcessId(window: usize, pid: *mut u32) -> u32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn GetKeyState(key: i32) -> i16;
        fn GetKeyboardLayout(thread: u32) -> usize;
        fn MapVirtualKeyExW(code: u32, map_type: u32, layout: usize) -> u32;
        fn ToUnicodeEx(
            key: u32,
            scan: u32,
            state: *const u8,
            out: *mut u16,
            capacity: i32,
            flags: u32,
            layout: usize,
        ) -> i32;
        fn OpenClipboard(window: usize) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(format: u32) -> usize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(memory: usize) -> *const c_void;
        fn GlobalUnlock(memory: usize) -> i32;
        fn GlobalSize(memory: usize) -> usize;
    }

    fn foreground() -> Option<(usize, u32)> {
        let mut pid = 0;
        // SAFETY: The PID output is writable and the window is only queried.
        unsafe {
            let window = GetForegroundWindow();
            let thread = GetWindowThreadProcessId(window, &mut pid);
            (thread != 0 && pid == std::process::id()).then_some((window, thread))
        }
    }

    impl Editor {
        pub(super) fn sample(&mut self) {
            let focus = foreground();
            let changed_focus = focus != self.focus;
            if changed_focus {
                self.focus = focus;
                self.repeat.fill(None);
                self.keys.clear();
                self.paste = None;
            }
            let Some((_, thread)) = focus else { return };
            let mut state = [0u8; 256];
            // SAFETY: Fixed virtual-key range; read only while this process is foreground.
            unsafe {
                for (vk, byte) in state.iter_mut().enumerate().take(255).skip(8) {
                    *byte = if GetAsyncKeyState(vk as i32) < 0 {
                        0x80
                    } else {
                        0
                    };
                }
                for vk in [CAPS, NUM_LOCK, SCROLL_LOCK] {
                    state[vk] |= GetKeyState(vk as i32) as u8 & 1;
                }
            }
            if foreground() != focus {
                self.focus = None;
                self.repeat.fill(None);
                self.keys.clear();
                self.paste = None;
                return;
            }
            let now = Instant::now();
            // SAFETY: The thread ID came from the foreground window.
            let layout = unsafe { GetKeyboardLayout(thread) };
            for (vk, byte) in state.iter().copied().enumerate() {
                let down = byte & 0x80 != 0;
                let pressed = down && !self.down[vk];
                self.down[vk] = down;
                if !down || changed_focus {
                    self.repeat[vk] = None;
                    continue;
                }
                if !pressed && !self.repeat[vk].is_some_and(|at| now >= at) {
                    continue;
                }
                if let Some(key) = command(vk, &state, layout) {
                    let once = matches!(key, Key::Enter | Key::Escape | Key::Paste);
                    if pressed || !once {
                        self.repeat[vk] =
                            (!once).then_some(now + if pressed { INITIAL_REPEAT } else { REPEAT });
                        // Don't build up a repeat backlog while a paste is pending.
                        if (self.paste.is_none() && self.keys.len() < 256)
                            || matches!(key, Key::Escape)
                        {
                            self.keys.push_back(key);
                        }
                    }
                }
            }
        }
    }

    fn command(vk: usize, state: &[u8; 256], layout: usize) -> Option<Key> {
        let down = |vk: usize| state[vk] & 0x80 != 0;
        if down(0x5b) || down(0x5c) {
            return None;
        }
        let ctrl = down(CTRL);
        let alt = down(ALT);
        let alt_gr = ctrl && alt && down(0xa5);
        if !alt {
            let key = match vk {
                0x1b => Some(Key::Escape),
                0x0d if !ctrl => Some(Key::Enter),
                0x08 if ctrl => Some(Key::Clear),
                0x08 => Some(Key::Backspace),
                0x2e => Some(Key::Delete),
                0x25 => Some(Key::Left),
                0x27 => Some(Key::Right),
                0x24 => Some(Key::Home),
                0x23 => Some(Key::End),
                0x56 if ctrl => Some(Key::Paste),
                0x2d if down(SHIFT) && !ctrl => Some(Key::Paste),
                _ => None,
            };
            if key.is_some() {
                return key;
            }
        }
        if (ctrl || alt) && !alt_gr || vk < 0x20 || (0x21..=0x2f).contains(&vk) {
            return None;
        }
        let mut units = [0u16; 16];
        // SAFETY: Input state and output match User32's buffer contracts. Flag 4
        // (Windows 10 1607+) avoids mutating the game's keyboard/dead-key state.
        let count = unsafe {
            let scan = MapVirtualKeyExW(vk as u32, 0, layout);
            ToUnicodeEx(
                vk as u32,
                scan,
                state.as_ptr(),
                units.as_mut_ptr(),
                units.len() as i32,
                4,
                layout,
            )
        };
        match count {
            0 => None,
            1..=16 => Some(Key::Text(units, count as usize)),
            _ => Some(Key::Text([0; 16], 1)),
        }
    }

    #[test]
    fn translates_focused_field_shortcuts_without_reading_the_clipboard() {
        // Exercise User32 translation with a synthetic state, not desktop key presses.
        let layout = unsafe { GetKeyboardLayout(0) };
        let mut state = [0; 256];
        state[0x20] = 0x80;
        assert!(
            matches!(command(0x20, &state, layout), Some(Key::Text(units, 1)) if units[0] == 32)
        );
        state[CTRL] = 0x80;
        assert!(matches!(command(0x08, &state, layout), Some(Key::Clear)));
        assert!(matches!(command(0x56, &state, layout), Some(Key::Paste)));
        assert!(command(0x58, &state, layout).is_none());
    }

    pub(super) fn start_paste() -> Result<mpsc::Receiver<Paste>, &'static str> {
        static BUSY: AtomicBool = AtomicBool::new(false);
        if BUSY.swap(true, Ordering::AcqRel) {
            return Err("A clipboard read is still pending.");
        }
        struct Release;
        impl Drop for Release {
            fn drop(&mut self) {
                BUSY.store(false, Ordering::Release);
            }
        }
        let release = Release;
        let (tx, rx) = mpsc::channel();
        // Delayed rendering may wait on another process. Never join this worker
        // from the game thread; dropping the editor discards its result.
        thread::Builder::new()
            .spawn(move || {
                let result = read_clipboard();
                drop(release);
                let _ = tx.send(result);
            })
            .map_err(|_| "Could not start clipboard read.")?;
        Ok(rx)
    }

    fn read_clipboard() -> Paste {
        struct Clipboard;
        impl Drop for Clipboard {
            fn drop(&mut self) {
                unsafe {
                    CloseClipboard();
                }
            }
        }
        struct Lock(usize);
        impl Drop for Lock {
            fn drop(&mut self) {
                unsafe {
                    GlobalUnlock(self.0);
                }
            }
        }
        // SAFETY: CF_UNICODETEXT is global memory. Keep it locked and the
        // clipboard open while inspecting a bounded range within GlobalSize.
        unsafe {
            if OpenClipboard(0) == 0 {
                return Err("Clipboard is busy; try again.");
            }
            let _clipboard = Clipboard;
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle == 0 {
                return Err("Clipboard has no readable text.");
            }
            let size = GlobalSize(handle) / std::mem::size_of::<u16>();
            let ptr = GlobalLock(handle).cast::<u16>();
            if ptr.is_null() {
                return Err("Could not read clipboard text.");
            }
            let _lock = Lock(handle);
            let units = std::slice::from_raw_parts(ptr, size.min(LIMIT + 1));
            let Some(end) = units.iter().position(|&unit| unit == 0) else {
                return Err(if size > LIMIT {
                    TOO_LONG
                } else {
                    "Invalid clipboard text."
                });
            };
            String::from_utf16(&units[..end]).map_err(|_| INVALID)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_byte_caret() {
        let mut editor = Editor::new("ZX C".into());
        assert_eq!(editor.edit(Key::Home), Event::Changed);
        assert_eq!(editor.edit(Key::Right), Event::Changed);
        assert_eq!(editor.edit(Key::Delete), Event::Changed);
        let mut units = [0; 16];
        units[0] = b'x' as u16;
        assert_eq!(editor.edit(Key::Text(units, 1)), Event::Changed);
        assert_eq!((editor.text(), editor.caret()), ("Zx C", 2));
        assert_eq!(editor.edit(Key::End), Event::Changed);
        assert_eq!(editor.edit(Key::Left), Event::Changed);
        assert_eq!(editor.edit(Key::Backspace), Event::Changed);
        assert_eq!((editor.text(), editor.caret()), ("ZxC", 2));
    }

    #[test]
    fn validates_paste_atomically_and_accepts_only_valid_names() {
        let mut editor = Editor::new(String::new());
        assert!(matches!(editor.edit(Key::Enter), Event::Error(_)));
        assert_eq!(editor.apply_paste(Ok("Zx C_.-".into())), Event::Changed);
        for bad in ["a\nb", "c!", "é", "abcdefghijklmnopqrstuvwx"] {
            assert!(matches!(
                editor.apply_paste(Ok(bad.into())),
                Event::Error(_)
            ));
            assert_eq!((editor.text(), editor.caret()), ("Zx C_.-", 7));
        }
        assert_eq!(editor.insert(" "), Event::Changed);
        assert!(matches!(editor.edit(Key::Enter), Event::Error(_)));
        assert_eq!(editor.edit(Key::Backspace), Event::Changed);
        assert_eq!(editor.edit(Key::Enter), Event::Accept);
        assert_eq!(editor.edit(Key::Escape), Event::Cancel);
    }

    #[test]
    fn ctrl_backspace_clears_the_whole_field_from_any_position() {
        let mut editor = Editor::new("Old room".into());
        editor.edit(Key::Left);
        assert_eq!(editor.edit(Key::Clear), Event::Changed);
        assert_eq!((editor.text(), editor.caret()), ("", 0));
    }
}
