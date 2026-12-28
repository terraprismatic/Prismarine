//! Title-screen netplay UI. Device neutralization and bridge handoff belong to lab.
use super::{
    LocalMemory, hud, lobby_exchange,
    selection::{inject, navigation_keys},
};
use crate::{
    bridge::{LobbyAction, LobbyReply},
    layout,
    observe::{update_tasks, word},
};
use std::{
    cell::RefCell,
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
const ROOM_ROWS: usize = 5;
const HOME: [&str; 2] = ["Play Matches", "View Replay"];
const MAIN: [&str; 4] = [
    "Quick queue",
    "Host a public room",
    "Browse compatible rooms",
    "Back",
];
const GLYPHS: &[u8] = b" ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-.";

struct Title {
    bytes: [u8; 24],
    cursor: usize,
}

impl Default for Title {
    fn default() -> Self {
        let mut bytes = [b' '; 24];
        bytes[..4].copy_from_slice(b"Room");
        Self { bytes, cursor: 0 }
    }
}

impl Title {
    fn edit(&mut self, pressed: u8) {
        if pressed & LEFT != 0 {
            self.cursor = self.cursor.saturating_sub(1);
        } else if pressed & RIGHT != 0 {
            self.cursor = (self.cursor + 1).min(self.bytes.len() - 1);
        } else if pressed & (UP | DOWN) != 0 {
            let byte = &mut self.bytes[self.cursor];
            let index = GLYPHS.iter().position(|ch| ch == byte).unwrap_or(0);
            *byte = GLYPHS[step(index, GLYPHS.len(), pressed)];
        }
    }

    fn name(&self) -> Option<String> {
        let name = std::str::from_utf8(&self.bytes).ok()?.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }

    fn display(&self) -> String {
        self.bytes
            .iter()
            .enumerate()
            .fold(String::from("Title: "), |mut out, (i, &byte)| {
                if i == self.cursor {
                    out.push('[');
                }
                out.push(char::from(byte));
                if i == self.cursor {
                    out.push(']');
                }
                out
            })
    }
}

fn step(index: usize, count: usize, pressed: u8) -> usize {
    if pressed & UP != 0 {
        if index == 0 { count - 1 } else { index - 1 }
    } else if pressed & DOWN != 0 {
        (index + 1) % count
    } else {
        index
    }
}

#[derive(Default)]
enum Screen {
    #[default]
    Title,
    Home(usize),
    Main(usize),
    Edit(Title),
    Rooms {
        names: Vec<String>,
        cursor: usize,
    },
    Waiting,
    Closed,
}

#[derive(Default)]
struct Menu {
    screen: Screen,
    selected: bool,
    swallow: bool,
    transition: Option<(Transition, u16)>,
    held: Option<u8>,
    next_poll: Option<Instant>,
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

impl Menu {
    // Keep the real cursor on Online VS (2). From below, let TH19 move
    // 3 -> 2; from above, consume Down. Reverse those moves on departure.
    fn route(&mut self, cursor: u32, sample: u8, repeat: u8) -> bool {
        if !matches!(self.screen, Screen::Title) {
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

    fn input(&mut self, sample: u8) -> (bool, Option<LobbyAction>) {
        let previous = self.held.replace(sample);
        let pressed = previous.map_or(0, |old| sample & !old);
        if pressed == 0 {
            return (previous.is_none(), None);
        }
        self.notice = None;
        let action = match &mut self.screen {
            Screen::Title if self.selected && pressed & SHOT != 0 => {
                self.screen = Screen::Home(0);
                None
            }
            Screen::Home(cursor) => {
                if pressed & BACK != 0 {
                    self.screen = Screen::Title;
                } else if pressed & SHOT != 0 {
                    if *cursor == 0 {
                        self.screen = Screen::Main(0);
                    }
                } else {
                    *cursor = step(*cursor, HOME.len(), pressed);
                }
                None
            }
            Screen::Main(cursor) => {
                if pressed & BACK != 0 {
                    self.screen = Screen::Home(0);
                    None
                } else if pressed & SHOT != 0 {
                    match *cursor {
                        0 => Some(LobbyAction::Queue),
                        1 => {
                            self.screen = Screen::Edit(Title::default());
                            None
                        }
                        2 => Some(LobbyAction::Browse),
                        _ => {
                            self.screen = Screen::Home(0);
                            None
                        }
                    }
                } else {
                    *cursor = step(*cursor, MAIN.len(), pressed);
                    None
                }
            }
            Screen::Edit(title) => {
                if pressed & BACK != 0 {
                    self.screen = Screen::Main(1);
                    None
                } else if pressed & SHOT != 0 {
                    if let Some(name) = title.name() {
                        Some(LobbyAction::Host(name))
                    } else {
                        self.notice = Some("Enter a room title first.");
                        None
                    }
                } else {
                    title.edit(pressed);
                    None
                }
            }
            Screen::Rooms { names, cursor } => {
                if pressed & BACK != 0 {
                    self.screen = Screen::Main(2);
                    None
                } else if pressed & SHOT != 0 {
                    if *cursor < names.len() {
                        Some(LobbyAction::Join(*cursor))
                    } else if *cursor == names.len() {
                        Some(LobbyAction::Browse)
                    } else {
                        self.screen = Screen::Main(2);
                        None
                    }
                } else {
                    *cursor = step(*cursor, names.len() + 2, pressed);
                    None
                }
            }
            Screen::Waiting if pressed & (BACK | SHOT) != 0 => Some(LobbyAction::Cancel),
            _ => None,
        };
        (true, action)
    }

    fn due(&self, now: Instant) -> bool {
        matches!(self.screen, Screen::Waiting) && self.next_poll.is_some_and(|at| now >= at)
    }

    fn reply(&mut self, action: &LobbyAction, reply: LobbyReply, now: Instant) -> bool {
        self.next_poll = None;
        match reply {
            LobbyReply::Ready { .. } | LobbyReply::Exit => self.screen = Screen::Closed,
            LobbyReply::Rooms(names) => self.screen = Screen::Rooms { names, cursor: 0 },
            LobbyReply::Waiting => {
                let entering = !matches!(self.screen, Screen::Waiting);
                self.screen = Screen::Waiting;
                self.next_poll = Some(now + POLL_INTERVAL);
                return entering;
            }
            LobbyReply::Idle if matches!(self.screen, Screen::Waiting) => {
                self.screen = Screen::Main(0);
            }
            LobbyReply::Idle => {}
            LobbyReply::Failed => {
                // A failed cancel is not confirmation that we left the queue.
                if matches!(action, LobbyAction::Cancel) {
                    self.next_poll = Some(now + POLL_INTERVAL);
                } else if matches!(self.screen, Screen::Waiting) {
                    self.screen = Screen::Main(0);
                }
                self.notice = Some("Room service unavailable or request failed.");
            }
        }
        true
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = vec!["PRISMARINE NETPLAY".into()];
        match &self.screen {
            Screen::Title => return Vec::new(),
            Screen::Home(cursor) => {
                lines[0] = "Prismarine".into();
                for (i, label) in HOME.iter().enumerate() {
                    lines.push(choice(i == *cursor, label));
                }
                lines.push("Up/Down: move   Shot: OK   X/Charge or Bomb: back".into());
                return lines;
            }
            Screen::Main(cursor) => {
                for (i, label) in MAIN.iter().enumerate() {
                    lines.push(choice(i == *cursor, label));
                }
                lines.push("Up/Down: move   Shot: OK   X/Charge or Bomb: back".into());
            }
            Screen::Edit(title) => lines.extend([
                "Host a named public room".into(),
                title.display(),
                "Left/Right: cursor   Up/Down: change letter".into(),
                "Shot: publish room   X/Charge or Bomb: back".into(),
            ]),
            Screen::Rooms { names, cursor } => {
                lines.push("Compatible public rooms".into());
                if names.is_empty() {
                    lines.push("No compatible rooms found.".into());
                } else {
                    let start = ((*cursor).min(names.len() - 1) / ROOM_ROWS) * ROOM_ROWS;
                    let end = (start + ROOM_ROWS).min(names.len());
                    lines.push(format!("Showing {}-{} of {}", start + 1, end, names.len()));
                    for (i, name) in names[start..end].iter().enumerate() {
                        lines.push(choice(start + i == *cursor, name));
                    }
                }
                lines.push(choice(*cursor == names.len(), "Refresh"));
                lines.push(choice(*cursor == names.len() + 1, "Back"));
                lines.push("Up/Down: move   Shot: OK   X/Charge or Bomb: back".into());
            }
            Screen::Waiting => lines.extend([
                "Waiting for an opponent...".into(),
                "> Cancel (X/Charge or Bomb)".into(),
            ]),
            Screen::Closed => return Vec::new(),
        }
        if let Some(notice) = self.notice {
            lines.push(notice.into());
        }
        lines.extend([
            "Named room titles are listed publicly.".into(),
            "Direct play shares your network address with your peer.".into(),
        ]);
        lines
    }
}

fn choice(selected: bool, label: &str) -> String {
    format!("{}{label}", if selected { "> " } else { "  " })
}

thread_local! {
    static MENU: RefCell<Menu> = RefCell::new(Menu::default());
}

pub(super) fn poll(base: usize) -> Result<(), &'static str> {
    // Keep idle menus cancellable, including during the initial title fade.
    thread_local! {
        static PING: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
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
    let inside = MENU.with_borrow(|m| !matches!(m.screen, Screen::Title));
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
                MENU.set(Menu::default());
                hud::lobby(false);
                hud::overlay(Vec::new());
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
            return super::selection::inject_devices(base, [pulse, 0, pulse]);
        }
        (None, Some(NativeScreen::Title { cursor, .. })) => cursor,
        (None, Some(NativeScreen::Matchup)) if inside => 2,
        _ => {
            hud::title(None);
            hud::lobby(false);
            MENU.with_borrow_mut(|menu| {
                if menu.held.is_some() {
                    *menu = Menu::default();
                    hud::overlay(Vec::new());
                }
            });
            if TEST.load(std::sync::atomic::Ordering::Relaxed) {
                smoke_poll(base, None)?;
            }
            return Ok(());
        }
    };
    if TEST.load(std::sync::atomic::Ordering::Relaxed) {
        smoke_poll(base, Some(cursor))?;
    }
    let raw = word(&LocalMemory, base + layout::P1_INPUT).ok_or("missing lobby device poll")?;
    let shared = word(
        &LocalMemory,
        base + layout::P1_INPUT + 2 * layout::INPUT_BLOCK_LEN,
    )
    .unwrap_or_default();
    let mut buttons = (raw | shared) as u8 | u8::from((raw | shared) & 0x80000 != 0);
    if !TEST.load(std::sync::atomic::Ordering::Relaxed) {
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
        let (redraw, action) = menu.input(buttons);
        (
            redraw,
            action.or_else(|| menu.due(Instant::now()).then_some(LobbyAction::Poll)),
            consume,
        )
    });
    let now_inside = MENU.with_borrow(|m| !matches!(m.screen, Screen::Title));
    if inside != now_inside {
        hud::title(None);
        hud::overlay(Vec::new());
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
        return super::selection::inject_devices(base, [pulse, 0, pulse]);
    }
    redraw |= arrived;
    if consume {
        inject(base, [0; 2])?;
    }
    if let Some(action) = action {
        let reply = match lobby_exchange(action.clone()) {
            Ok(reply) => reply,
            Err(reason) => {
                hud::overlay(Vec::new());
                return Err(reason);
            }
        };
        redraw |= MENU.with_borrow_mut(|menu| menu.reply(&action, reply, Instant::now()));
    }
    if !super::waiting_for_lobby() {
        hud::lobby(false);
        hud::title(None);
    }
    if redraw {
        hud::overlay(MENU.with_borrow(Menu::lines));
    }
    Ok(())
}

pub(super) static TEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// --menu-test drives both dispatchers through the device blocks. Check
// the previous pulse's effect before allowing the next one.
fn smoke_poll(base: usize, cursor: Option<u32>) -> Result<(), &'static str> {
    use crate::probe::report;
    use serde_json::json;
    use std::cell::Cell;
    thread_local! { static TICK: Cell<usize> = const { Cell::new(0) }; }
    const STEPS: &[(u32, &str, u8)] = &[
        (0, "stock", UP),
        (7, "stock", DOWN),
        (0, "stock", DOWN),
        (1, "stock", DOWN),
        (2, "stock", DOWN),
        (2, "title", SHOT),
        (2, "play", DOWN),
        (2, "replay", SHOT),
        (2, "replay", CHARGE),
        (2, "title", SHOT),
        (2, "play", SHOT),
        (2, "rooms", CHARGE),
        (2, "play", BOMB),
        (2, "title", DOWN),
        (3, "stock", DOWN),
        (4, "stock", DOWN),
        (5, "stock", DOWN),
        (6, "stock", DOWN),
        (7, "stock", UP),
        (6, "stock", UP),
        (5, "stock", UP),
        (4, "stock", UP),
        (3, "stock", UP),
        (2, "title", UP),
        (2, "stock", UP),
        (1, "stock", SHOT),
    ];
    let tick = TICK.get();
    let index = tick.saturating_sub(300) / 12;
    let mut input = 0;
    if index == STEPS.len() {
        if matches!(super::menu_state(&LocalMemory, base), Some((9, _, 5, ..))) {
            report(json!({"event":"title_test_complete"}));
            TICK.set(usize::MAX);
        }
    } else if let Some(cursor) = cursor
        && index < STEPS.len()
    {
        TICK.set(tick + 1);
        if tick >= 300 {
            let (expected, screen, button) = STEPS[index];
            if tick.is_multiple_of(12) {
                let actual = MENU.with_borrow(|menu| match menu.screen {
                    Screen::Title if menu.selected => "title",
                    Screen::Title => "stock",
                    Screen::Home(0) => "play",
                    Screen::Home(1) => "replay",
                    Screen::Main(0) => "rooms",
                    _ => "unexpected",
                });
                report(
                    json!({"event":"title_test_step","index":index,"cursor":cursor,"screen":actual}),
                );
                if (cursor, actual) != (expected, screen) {
                    return Err("unexpected title navigation");
                }
            }
            if tick % 12 < 3 {
                input = button;
            }
            if index + 1 == STEPS.len() {
                TICK.set(300 + STEPS.len() * 12);
            }
        }
    }
    super::selection::inject_devices(base, [input, 0, input])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_shot_does_not_open_or_queue_until_pressed_again() {
        let mut menu = Menu {
            selected: true,
            ..Menu::default()
        };
        assert_eq!(menu.input(SHOT).1, None);
        assert!(matches!(menu.screen, Screen::Title));
        menu.input(0);
        assert_eq!(menu.input(SHOT).1, None);
        assert!(matches!(menu.screen, Screen::Home(0)));
        assert_eq!(menu.input(SHOT).1, None);
        menu.input(0);
        assert_eq!(menu.input(SHOT).1, None);
        assert!(matches!(menu.screen, Screen::Main(0)));
        assert_eq!(menu.input(SHOT).1, None);
        menu.input(0);
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Queue));
    }

    #[test]
    fn replay_is_inert_and_back_restores_the_virtual_row() {
        let mut menu = Menu {
            held: Some(0),
            ..Menu::default()
        };
        for (cursor, button, consumed) in [
            (2, DOWN, true),
            (2, SHOT, true),
            (2, UP, true),
            (2, SHOT, true),
            (2, SHOT, true),
        ] {
            assert_eq!(menu.route(cursor, button, 0), consumed);
            assert_eq!(menu.input(button).1, None);
            menu.route(cursor, 0, 0);
            menu.input(0);
        }
        assert!(matches!(menu.screen, Screen::Home(1)));
        assert!(menu.route(2, BOMB, 0));
        menu.input(BOMB);
        assert!(matches!(menu.screen, Screen::Title) && menu.selected);
        assert!(menu.lines().is_empty());
        assert!(menu.route(2, BOMB, 0));
        menu.input(0);
        assert!(!menu.route(2, DOWN, 0));
        assert!(!menu.selected);
    }

    #[test]
    fn charge_and_bomb_cancel_each_level() {
        for back in [CHARGE, BOMB] {
            let mut menu = Menu {
                screen: Screen::Waiting,
                held: Some(0),
                ..Menu::default()
            };
            assert_eq!(menu.input(back).1, Some(LobbyAction::Cancel));
            menu.screen = Screen::Edit(Title::default());
            menu.input(0);
            menu.input(back);
            assert!(matches!(menu.screen, Screen::Main(1)));
            menu.input(0);
            menu.input(back);
            assert!(matches!(menu.screen, Screen::Home(0)));
            menu.input(back);
            assert!(matches!(menu.screen, Screen::Home(0)));
            menu.input(0);
            menu.input(back);
            assert!(matches!(menu.screen, Screen::Title));
        }
    }

    #[test]
    fn stock_confirm_and_wrap_are_not_intercepted() {
        for cursor in 0..8 {
            let mut menu = Menu {
                held: Some(0),
                ..Menu::default()
            };
            assert!(!menu.route(cursor, SHOT, 0));
            assert_eq!(menu.input(SHOT).1, None);
            assert!(matches!(menu.screen, Screen::Title));
        }
        let mut menu = Menu::default();
        assert!(!menu.route(0, UP, 0));
        assert!(!menu.route(7, DOWN, 0));
    }

    #[test]
    fn browse_refresh_resets_cursor_and_join_uses_original_index() {
        let mut menu = Menu {
            screen: Screen::Main(2),
            held: Some(0),
            ..Menu::default()
        };
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Browse));
        let now = Instant::now();
        menu.reply(
            &LobbyAction::Browse,
            LobbyReply::Rooms((0..7).map(|i| i.to_string()).collect()),
            now,
        );
        for _ in 0..6 {
            menu.input(0);
            menu.input(DOWN);
        }
        assert!(menu.lines().iter().any(|line| line == "> 6"));
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Join(6)));
        menu.reply(&LobbyAction::Browse, LobbyReply::Rooms(Vec::new()), now);
        menu.input(0);
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Browse));
    }

    #[test]
    fn editor_rejects_empty_title_and_sends_edited_name() {
        let title = Title {
            bytes: [b' '; 24],
            cursor: 0,
        };
        let mut menu = Menu {
            screen: Screen::Edit(title),
            held: Some(0),
            ..Menu::default()
        };
        assert_eq!(menu.input(SHOT).1, None);
        menu.input(DOWN);
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Host("A".into())));
    }

    #[test]
    fn waiting_is_throttled_cancelable_and_ready_clears_overlay() {
        let mut menu = Menu {
            held: Some(0),
            ..Menu::default()
        };
        let now = Instant::now();
        menu.reply(&LobbyAction::Queue, LobbyReply::Waiting, now);
        assert!(!menu.due(now));
        assert!(menu.due(now + POLL_INTERVAL));
        assert_eq!(menu.input(BOMB).1, Some(LobbyAction::Cancel));
        menu.reply(&LobbyAction::Cancel, LobbyReply::Failed, now);
        assert!(matches!(menu.screen, Screen::Waiting));
        menu.reply(&LobbyAction::Cancel, LobbyReply::Idle, now);
        assert!(!menu.due(now + POLL_INTERVAL));
        menu.reply(
            &LobbyAction::Poll,
            LobbyReply::Ready {
                seat: 0,
                delay: 2,
                port: 1,
                token: 0,
            },
            now,
        );
        assert!(menu.lines().is_empty());
    }
}
