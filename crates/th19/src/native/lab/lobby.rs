//! Own the virtual title row and the native VS selection screen until handoff.
mod directory;
mod editor;
mod pointer;
mod replays;
mod smoke;
#[cfg(test)]
mod tests;
mod view;

use super::{
    LocalMemory, hud, lobby_exchange,
    selection::{inject, inject_devices, navigation_keys},
};
use crate::{
    bridge::{LobbyAction, LobbyReply},
    layout,
    observe::{update_tasks, word},
};
use directory::Directory;
use editor::{Editor, Event};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const SHOT: u8 = 1;
const CHARGE: u8 = 2;
const BOMB: u8 = 4;
const BACK: u8 = CHARGE | BOMB;
const UP: u8 = 16;
const DOWN: u8 = 32;
const LEFT: u8 = 64;
const RIGHT: u8 = 128;
const POLL_INTERVAL: Duration = Duration::from_millis(350);
const HOME: [&str; 2] = ["Play Matches", "View Replay"];
const MAIN: [&str; 3] = ["Public Rooms", "Private Room", "Quick Match"];

fn step(index: usize, count: usize, pressed: u8) -> usize {
    if pressed & UP != 0 {
        if index == 0 { count - 1 } else { index - 1 }
    } else if pressed & DOWN != 0 {
        (index + 1) % count
    } else {
        index
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Screen {
    #[default]
    Title,
    Home(usize),
    Main(usize),
    Directory,
    Replays,
    Form {
        public: bool,
        focus: FormFocus,
    },
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormFocus {
    Name,
    Spectators,
    Submit,
    Back,
}

impl FormFocus {
    fn navigate(self, pressed: u8) -> Self {
        use FormFocus::*;
        match self {
            Submit if pressed & (LEFT | RIGHT) != 0 => Back,
            Back if pressed & (LEFT | RIGHT) != 0 => Submit,
            _ => {
                let row = match self {
                    Name => 0,
                    Spectators => 1,
                    Submit | Back => 2,
                };
                [Name, Spectators, Submit][step(row, 3, pressed)]
            }
        }
    }
}

// UI preferences only until the room service supports spectators.
struct SpectatorPreferences {
    public: bool,
    private: bool,
}

impl Default for SpectatorPreferences {
    fn default() -> Self {
        Self {
            public: true,
            private: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Browse,
    Join,
    Host,
    Queue,
}

#[derive(Default)]
struct Menu {
    screen: Screen,
    selected: bool,
    swallow: bool,
    transition: Option<(Transition, u16)>,
    held: Option<u8>,
    directory: Directory,
    replays: replays::Replays,
    pointer: pointer::Pointer,
    scroll_ticks: u8,
    pending: Option<(Pending, Instant)>,
    spectators: SpectatorPreferences,
    public_title: String,
    private_name: Option<String>,
    editor: Option<Box<Editor>>,
    notice: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum Transition {
    Enter,
    Leave,
}

#[derive(Clone, Copy)]
enum NativeScreen {
    Title { cursor: u32, address: usize },
    Matchup,
}

fn native_screen(base: usize) -> Option<NativeScreen> {
    let read = |addr| word(&LocalMemory, addr);
    let app = read(base + layout::APP_ROOT)? as usize;
    let (_, _, menu) = update_tasks(&LocalMemory, app)?
        .into_iter()
        .find(|t| t.0 == 11)?;
    match (read(menu + 0x18)?, read(menu + 0x34)?) {
        (1, 8) if read(menu + 0x100)? == 0 => {
            let address = menu + 0x2c;
            let cursor = read(address).filter(|&cursor| cursor < 8)?;
            Some(NativeScreen::Title { cursor, address })
        }
        (9, 5) => Some(NativeScreen::Matchup),
        _ => None,
    }
}

// Keep one local preference, never part of the game install, log or lobby wire.
fn last_room_path() -> Option<PathBuf> {
    if cfg!(test) || TEST.load(Ordering::Relaxed) {
        return None;
    }
    let root = PathBuf::from(std::env::var_os("APPDATA")?);
    root.is_absolute()
        .then(|| root.join("Prismarine").join("last-private-room.txt"))
}

fn last_room() -> String {
    last_room_path()
        .and_then(|path| {
            if std::fs::metadata(&path).ok()?.len() > 24 {
                return None;
            }
            std::fs::read_to_string(path)
                .ok()
                .filter(|s| editor::valid(s))
        })
        .unwrap_or_default()
}

impl Menu {
    // Keep the real cursor on Online VS (2). From below, let TH19 move
    // 3 -> 2; from above, consume Down. Reverse those moves on departure.
    fn route(&mut self, cursor: u32, sample: u8, repeat: u8) -> bool {
        if self.screen != Screen::Title {
            return true;
        }
        if cursor != 2 {
            self.selected = false;
        }
        if self.swallow {
            self.swallow = sample & (UP | DOWN | SHOT | BACK) != 0;
            return true;
        }
        if sample & (SHOT | BACK) != 0 {
            return self.selected;
        }
        let direction = (sample & !self.held.unwrap_or(sample) | repeat) & (UP | DOWN);
        match (cursor, self.selected, direction) {
            (2, false, DOWN) | (2, true, UP) => {
                self.selected = !self.selected;
                self.swallow = true;
                true
            }
            (3, false, UP) => {
                self.selected = true;
                false
            }
            (2, true, DOWN) => {
                self.selected = false;
                false
            }
            _ => self.selected,
        }
    }

    fn form_text(&self, public: bool) -> &str {
        if public {
            &self.public_title
        } else {
            self.private_name.as_deref().unwrap_or_default()
        }
    }

    fn edited(&mut self, event: Event) -> bool {
        let Screen::Form { public, .. } = self.screen else {
            return false;
        };
        self.notice = match event {
            Event::None => return false,
            Event::Error(note) => Some(note),
            Event::Changed => None,
            Event::Cancel => {
                self.editor = None;
                None
            }
            Event::Accept => {
                let Some(editor) = self.editor.take() else {
                    return false;
                };
                let text = editor.text().to_owned();
                if public {
                    self.public_title = text;
                } else {
                    self.private_name = Some(text);
                }
                self.screen = Screen::Form {
                    public,
                    focus: FormFocus::Submit,
                };
                None
            }
        };
        true
    }

    fn form_input(&mut self, public: bool, focus: FormFocus, pressed: u8) -> Option<LobbyAction> {
        use FormFocus::*;
        if pressed & BACK != 0 || (pressed & SHOT != 0 && focus == Back) {
            self.screen = if public {
                Screen::Directory
            } else {
                Screen::Main(1)
            };
        } else if pressed & SHOT != 0 {
            if focus == Spectators {
                let allowed = if public {
                    &mut self.spectators.public
                } else {
                    &mut self.spectators.private
                };
                *allowed = !*allowed;
                return None;
            }
            let text = self.form_text(public).to_owned();
            if focus == Name || !editor::valid(&text) {
                self.editor = Some(Box::new(Editor::new(text)));
                self.screen = Screen::Form {
                    public,
                    focus: Name,
                };
                if focus == Submit {
                    self.notice = Some("Enter a name first.");
                }
            } else if public {
                return Some(LobbyAction::Host(text));
            } else {
                self.notice = Some("Named rooms are not connected in this preview.");
                if let Some(path) = last_room_path()
                    && let Some(dir) = path.parent()
                    && std::fs::create_dir_all(dir)
                        .and_then(|_| std::fs::write(&path, text))
                        .is_err()
                {
                    self.notice = Some("Named rooms offline. Could not save this name.");
                }
            }
        } else if pressed & (UP | DOWN | LEFT | RIGHT) != 0 {
            self.screen = Screen::Form {
                public,
                focus: focus.navigate(pressed),
            };
        }
        None
    }

    fn directory_input(&mut self, pressed: u8) -> Option<LobbyAction> {
        let refreshing = self.pending.is_some();
        if pressed & BACK != 0 {
            self.screen = Screen::Main(0);
            return refreshing.then_some(LobbyAction::Cancel);
        }
        let list = &mut self.directory;
        if pressed & SHOT == 0 {
            list.navigate(pressed);
        } else if list.cursor == list.rows.len() {
            self.screen = Screen::Form {
                public: true,
                focus: FormFocus::Name,
            };
            return refreshing.then_some(LobbyAction::Cancel);
        } else if !refreshing {
            if let Some(row) = list.selected() {
                if row.blocked.is_none() {
                    if !list.preview {
                        return Some(LobbyAction::Join(row.id));
                    }
                    self.notice = Some("Offline preview. Sample rooms cannot be joined.");
                }
            } else {
                return Some(LobbyAction::Browse);
            }
        }
        None
    }

    fn input(&mut self, sample: u8) -> (bool, Option<LobbyAction>) {
        let previous = self.held.replace(sample);
        let mut pressed = previous.map_or(0, |old| sample & !old);
        let vertical = sample & (UP | DOWN);
        if matches!(self.screen, Screen::Directory | Screen::Replays)
            && matches!(vertical, UP | DOWN)
            && pressed == 0
        {
            self.scroll_ticks += 1;
            if self.scroll_ticks == 24 {
                pressed = vertical;
                self.scroll_ticks = 19;
            }
        } else {
            self.scroll_ticks = 0;
        }
        // Text owns the entire device poll. Z, X and C must not dispatch
        // menu actions, even when editing finishes with Enter still held.
        if let Some(editor) = self.editor.as_mut() {
            let event = if TEST.load(Ordering::Relaxed) {
                smoke::edit(editor, pressed)
            } else {
                let event = editor.poll();
                if event == Event::None && pressed & BACK != 0 && editor.controller_only() {
                    Event::Cancel
                } else {
                    event
                }
            };
            return (self.edited(event), None);
        }
        if pressed == 0 {
            return (previous.is_none(), None);
        }
        self.notice = None;
        if let Some((pending, _)) = self.pending
            && pending != Pending::Browse
        {
            return (
                true,
                (pressed & (BACK | SHOT) != 0).then_some(LobbyAction::Cancel),
            );
        }
        let action = match self.screen {
            Screen::Title if self.selected && !self.swallow && pressed & SHOT != 0 => {
                self.screen = Screen::Home(0);
                None
            }
            Screen::Home(cursor) => {
                if pressed & BACK != 0 {
                    self.screen = Screen::Title;
                } else if pressed & SHOT != 0 {
                    if cursor == 0 {
                        self.screen = Screen::Main(0);
                    } else {
                        self.screen = Screen::Replays;
                        return (true, Some(LobbyAction::Replays));
                    }
                } else {
                    self.screen = Screen::Home(step(cursor, HOME.len(), pressed));
                }
                None
            }
            Screen::Main(cursor) => {
                if pressed & BACK != 0 {
                    self.screen = Screen::Home(0);
                } else if pressed & SHOT != 0 {
                    match cursor {
                        0 => {
                            self.directory = Directory::default();
                            self.screen = Screen::Directory;
                            return (true, Some(LobbyAction::Browse));
                        }
                        1 => {
                            self.private_name.get_or_insert_with(last_room);
                            self.screen = Screen::Form {
                                public: false,
                                focus: FormFocus::Name,
                            };
                        }
                        _ => return (true, Some(LobbyAction::Queue)),
                    }
                } else {
                    self.screen = Screen::Main(step(cursor, MAIN.len(), pressed));
                }
                None
            }
            Screen::Form { public, focus } => self.form_input(public, focus, pressed),
            Screen::Directory => self.directory_input(pressed),
            Screen::Replays => self.replay_input(pressed),
            _ => None,
        };
        (true, action)
    }

    fn due(&self, now: Instant) -> Option<LobbyAction> {
        if let Some((_, at)) = self.pending {
            return (now >= at).then_some(LobbyAction::Poll);
        }
        (self.screen == Screen::Directory && self.directory.refresh_at.is_some_and(|at| now >= at))
            .then_some(LobbyAction::Browse)
    }

    fn reply(&mut self, action: &LobbyAction, reply: LobbyReply, now: Instant) -> bool {
        if matches!(action, LobbyAction::Replays | LobbyAction::Watch(_)) {
            self.pending = None;
            match reply {
                LobbyReply::Playback { .. } | LobbyReply::Ready { .. } | LobbyReply::Exit => {
                    self.screen = Screen::Closed;
                }
                LobbyReply::Replays(rows) => {
                    self.replays.replace(rows);
                    self.notice = None;
                }
                _ if matches!(action, LobbyAction::Replays) => {
                    self.replays.replace(Vec::new());
                    self.replays.failed = true;
                    self.notice = Some("Could not load replays. Select Refresh to try again.");
                }
                _ if crate::bridge::NATIVE_REPLAY_PROFILE.is_none() => {
                    self.notice = Some("Playback requires the stock v1.10c arena trial.");
                }
                _ => self.notice = Some("Could not play this replay. Try another or refresh."),
            }
            return true;
        }
        let old = self.pending.take();
        let operation = match action {
            LobbyAction::Browse => Pending::Browse,
            LobbyAction::Queue => Pending::Queue,
            LobbyAction::Host(_) => Pending::Host,
            LobbyAction::Join(_) => Pending::Join,
            _ => old.map_or(Pending::Queue, |p| p.0),
        };
        match reply {
            LobbyReply::Ready { .. } | LobbyReply::Playback { .. } | LobbyReply::Exit => {
                self.screen = Screen::Closed;
            }
            LobbyReply::Replays(rows) => self.replays.replace(rows),
            LobbyReply::Rooms(rows) => {
                self.notice = self
                    .directory
                    .replace(rows, now)
                    .then_some("That room is no longer available.");
            }
            LobbyReply::Offline if operation == Pending::Browse => {
                self.directory.preview(now);
                self.notice = None;
            }
            LobbyReply::Offline => self.notice = Some("Room service unavailable in offline mode."),
            LobbyReply::Waiting => {
                self.pending = Some((operation, now + POLL_INTERVAL));
                return old.is_none();
            }
            LobbyReply::Idle => {
                // Cancel invalidates the launcher's previously advertised IDs.
                if matches!(action, LobbyAction::Cancel) && !self.directory.preview {
                    self.directory.refresh_at = Some(now);
                }
            }
            LobbyReply::Failed => {
                if matches!(action, LobbyAction::Cancel) {
                    self.pending = Some((operation, now + POLL_INTERVAL));
                    self.notice = Some("Could not cancel. Please try again.");
                } else if operation == Pending::Browse {
                    self.directory.replace(Vec::new(), now);
                    self.notice = Some("Room service unavailable. Try refreshing.");
                } else if operation == Pending::Join {
                    self.notice = Some("Could not join. The room may have filled or closed.");
                } else {
                    if operation == Pending::Host {
                        self.directory.refresh_at = Some(now);
                    }
                    self.notice = Some("Could not connect to the room service.");
                }
            }
        }
        true
    }
}

thread_local! {
    static MENU: RefCell<Menu> = RefCell::new(Menu::default());
}

pub(super) static TEST: AtomicBool = AtomicBool::new(false);

pub(super) fn poll(base: usize) -> Result<(), &'static str> {
    // Keep idle menus cancellable, including during the initial title fade.
    thread_local! { static PING: Cell<Option<Instant>> = const { Cell::new(None) }; }
    if PING
        .get()
        .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
    {
        if lobby_exchange(LobbyAction::Ping)? != LobbyReply::Idle {
            return Err("unexpected lobby heartbeat");
        }
        PING.set(Some(Instant::now()));
    }
    let native = native_screen(base);
    let transition = MENU.with_borrow(|m| m.transition);
    let inside = MENU.with_borrow(|m| m.screen != Screen::Title);
    let mut arrived = false;
    let cursor = match (transition, native) {
        (Some((Transition::Enter, _)), Some(NativeScreen::Matchup)) => {
            MENU.with_borrow_mut(|m| m.transition = None);
            arrived = true;
            2
        }
        (Some((Transition::Leave, _)), Some(NativeScreen::Title { address, .. })) => {
            // SAFETY: the live priority-11 title task has eight enabled rows.
            // Restore the stock anchor of the virtual selection after VS returns.
            unsafe { (address as *mut u32).write_volatile(2) };
            MENU.with_borrow_mut(|m| {
                m.transition = None;
                m.swallow = true;
            });
            hud::lobby(false);
            2
        }
        (Some((direction, ticks)), _) => {
            // Do not trap stock input if the game ignores a transition during a fade.
            if ticks >= 180 {
                if matches!(native, Some(NativeScreen::Matchup)) {
                    // A failed cancel must not hand stock VS a held confirm.
                    MENU.with_borrow_mut(|m| {
                        m.transition = None;
                        m.held = None;
                        m.screen = Screen::Home(0);
                        m.notice = Some("Could not return to title. Try again.");
                        hud::page(m.page());
                    });
                    hud::title(None);
                    return inject(base, [0; 2]);
                }
                MENU.set(Menu::default());
                hud::title(None);
                hud::lobby(false);
                hud::page(None);
                return Ok(());
            }
            MENU.with_borrow_mut(|m| m.transition = Some((direction, ticks + 1)));
            let pulse = if matches!(direction, Transition::Leave)
                && ticks % 20 == 19
                && matches!(native, Some(NativeScreen::Matchup))
            {
                BOMB
            } else {
                0
            };
            return inject_devices(base, [pulse, 0, pulse]);
        }
        (None, Some(NativeScreen::Title { cursor, .. })) => cursor,
        (None, Some(NativeScreen::Matchup)) if inside => 2,
        _ => {
            hud::title(None);
            hud::lobby(false);
            MENU.with_borrow_mut(|menu| {
                if menu.held.is_some() {
                    *menu = Menu::default();
                    hud::page(None);
                }
            });
            if TEST.load(Ordering::Relaxed) {
                smoke::poll(base, None)?;
            }
            return Ok(());
        }
    };
    if TEST.load(Ordering::Relaxed) {
        smoke::poll(base, Some(cursor))?;
    }
    let raw = word(&LocalMemory, base + layout::P1_INPUT).ok_or("missing lobby device poll")?;
    let shared = word(
        &LocalMemory,
        base + layout::P1_INPUT + 2 * layout::INPUT_BLOCK_LEN,
    )
    .unwrap_or_default();
    let mut buttons = (raw | shared) as u8 | u8::from((raw | shared) & 0x80000 != 0);
    if !TEST.load(Ordering::Relaxed) {
        buttons |= navigation_keys();
    }
    let repeated = [0, 2].into_iter().fold(0u8, |mask, side| {
        mask | word(
            &LocalMemory,
            base + layout::P1_INPUT + side * layout::INPUT_BLOCK_LEN + 8,
        )
        .unwrap_or_default() as u8
    });
    let (mut redraw, action, consume) = MENU.with_borrow_mut(|menu| {
        let consume = menu.route(cursor, buttons, repeated);
        hud::title((!inside).then_some(menu.selected));
        let click = if inside && !TEST.load(Ordering::Relaxed) {
            menu.pointer.poll()
        } else {
            None
        };
        let (mut redraw, mut action) = menu.input(buttons);
        if let Some((x, y)) = click
            && buttons == 0
            && !redraw
            && action.is_none()
        {
            action = menu.click(x, y);
            redraw = true;
        }
        (redraw, action.or_else(|| menu.due(Instant::now())), consume)
    });
    let now_inside = MENU.with_borrow(|m| m.screen != Screen::Title);
    if inside != now_inside {
        // Keep drawing our virtual row over the stock VS decision animation.
        hud::title(Some(true));
        hud::page(None);
        hud::lobby(true);
        let (direction, pulse) = if now_inside {
            let Some(NativeScreen::Title { cursor: 2, address }) = native else {
                return Err("missing Prismarine title anchor");
            };
            // SAFETY: the same checked title task is still in this device poll.
            // Dispatch stock VS, letting TH19 construct the selection background.
            unsafe { (address as *mut u32).write_volatile(1) };
            (Transition::Enter, SHOT)
        } else {
            (Transition::Leave, BOMB)
        };
        MENU.with_borrow_mut(|m| m.transition = Some((direction, 0)));
        return inject_devices(base, [pulse, 0, pulse]);
    }
    redraw |= arrived;
    if consume {
        inject(base, [0; 2])?;
    }
    if let Some(action) = action {
        let reply = lobby_exchange(action.clone()).inspect_err(|_| hud::page(None))?;
        redraw |= MENU.with_borrow_mut(|menu| menu.reply(&action, reply, Instant::now()));
    }
    if !super::waiting_for_lobby() {
        hud::lobby(false);
        hud::title(None);
        if super::MODE
            .get()
            .and_then(|m| m.network())
            .is_some_and(|s| s.playback)
        {
            hud::playback();
        } else {
            hud::page(None);
        }
    } else if redraw {
        hud::page(MENU.with_borrow(Menu::page));
    }
    Ok(())
}
