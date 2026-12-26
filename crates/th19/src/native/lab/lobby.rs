//! Title-screen netplay UI. Device neutralization and bridge handoff belong to lab.
use super::{LocalMemory, hud, lobby_exchange, menu_state, selection::navigation_keys};
use crate::{
    bridge::{LobbyAction, LobbyReply},
    layout,
    observe::word,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

const SHOT: u8 = 1;
const BOMB: u8 = 4;
const UP: u8 = 16;
const DOWN: u8 = 32;
const LEFT: u8 = 64;
const RIGHT: u8 = 128;
const POLL_INTERVAL: Duration = Duration::from_millis(350);
const ROOM_ROWS: usize = 5;
const MAIN: [&str; 5] = [
    "Quick queue",
    "Host a public room",
    "Browse compatible rooms",
    "Back to title",
    "Quit TH19",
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
    held: Option<u8>,
    next_poll: Option<Instant>,
    notice: Option<&'static str>,
}

impl Menu {
    fn input(&mut self, sample: u8) -> (bool, Option<LobbyAction>) {
        let previous = self.held.replace(sample);
        let pressed = previous.map_or(0, |old| sample & !old);
        if pressed == 0 {
            return (previous.is_none(), None);
        }
        self.notice = None;
        let action = match &mut self.screen {
            Screen::Title if pressed & SHOT != 0 => {
                self.screen = Screen::Main(0);
                None
            }
            Screen::Main(cursor) => {
                if pressed & BOMB != 0 {
                    self.screen = Screen::Title;
                    None
                } else if pressed & SHOT != 0 {
                    match *cursor {
                        0 => Some(LobbyAction::Queue),
                        1 => {
                            self.screen = Screen::Edit(Title::default());
                            None
                        }
                        2 => Some(LobbyAction::Browse),
                        3 => {
                            self.screen = Screen::Title;
                            None
                        }
                        _ => Some(LobbyAction::Quit),
                    }
                } else {
                    *cursor = step(*cursor, MAIN.len(), pressed);
                    None
                }
            }
            Screen::Edit(title) => {
                if pressed & BOMB != 0 {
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
                if pressed & BOMB != 0 {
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
            Screen::Waiting if pressed & (BOMB | SHOT) != 0 => Some(LobbyAction::Cancel),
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
                self.notice = Some("Lobby request failed. Try again.");
            }
        }
        true
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = vec!["PRISMARINE NETPLAY".into()];
        match &self.screen {
            Screen::Title => lines.extend([
                "> Prismarine".into(),
                "Shot to open netplay (P1 controls)".into(),
            ]),
            Screen::Main(cursor) => {
                for (i, label) in MAIN.iter().enumerate() {
                    lines.push(choice(i == *cursor, label));
                }
                lines.push("Up/Down: select   Shot: confirm   Bomb: back".into());
            }
            Screen::Edit(title) => lines.extend([
                "Host a named public room".into(),
                title.display(),
                "Left/Right: cursor   Up/Down: change letter".into(),
                "Shot: publish room   Bomb: back".into(),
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
                lines.push("Up/Down: select   Shot: confirm   Bomb: back".into());
            }
            Screen::Waiting => lines.extend([
                "Waiting for an opponent...".into(),
                "> Cancel (Shot or Bomb)".into(),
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
    if !matches!(menu_state(&LocalMemory, base), Some((1, _, 8, ..))) {
        MENU.with_borrow_mut(|menu| {
            if menu.held.take().is_some() {
                hud::overlay(Vec::new());
            }
        });
        return Ok(());
    }
    if MENU.with_borrow(|menu| matches!(menu.screen, Screen::Closed)) {
        return Ok(());
    }
    let raw = word(&LocalMemory, base + layout::P1_INPUT).ok_or("missing lobby device poll")?;
    let shared = word(
        &LocalMemory,
        base + layout::P1_INPUT + 2 * layout::INPUT_BLOCK_LEN,
    )
    .unwrap_or_default();
    let buttons =
        (raw | shared) as u8 | navigation_keys() | u8::from((raw | shared) & 0x80000 != 0);
    let (mut redraw, action) = MENU.with_borrow_mut(|menu| {
        let (redraw, action) = menu.input(buttons);
        (
            redraw,
            action.or_else(|| menu.due(Instant::now()).then_some(LobbyAction::Poll)),
        )
    });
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
    if redraw {
        hud::overlay(MENU.with_borrow(Menu::lines));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_shot_does_not_open_or_queue_until_pressed_again() {
        let mut menu = Menu::default();
        assert_eq!(menu.input(SHOT).1, None);
        assert!(matches!(menu.screen, Screen::Title));
        menu.input(0);
        assert_eq!(menu.input(SHOT).1, None);
        assert!(matches!(menu.screen, Screen::Main(0)));
        assert_eq!(menu.input(SHOT).1, None);
        menu.input(0);
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Queue));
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
