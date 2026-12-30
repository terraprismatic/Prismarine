//! Local replay list: launcher order and stable IDs are authoritative.
use super::{BACK, DOWN, LEFT, LobbyAction, Menu, RIGHT, SHOT, Screen, UP, hud, step};
use crate::bridge::{Pick, ReplaySummary};
use hud::{AtlasText, Page, panel::Panel};

pub(super) const VISIBLE: usize = 9;
pub(super) const ROW_HEIGHT: i32 = 25;
pub(super) const ROWS: [i32; 4] = [30, 146, 570, ROW_HEIGHT * VISIBLE as i32];
pub(super) const TRACK: [i32; 4] = [603, 146, 9, ROWS[3]];
pub(super) const REFRESH: [i32; 4] = [30, 409, 100, 25];
pub(super) const RETURN: [i32; 4] = [140, 409, 70, 25];
const INK: u32 = 0xfff6f9f2;
const LIGHT: u32 = 0xffc5d3c8;
const GOLD: u32 = 0xffffdb7c;
const PINK: u32 = 0xffffadc1;
const RULE: u32 = 0x47ffdb7c;

#[derive(Default)]
pub(super) struct Replays {
    pub rows: Vec<ReplaySummary>,
    pub cursor: usize,
    pub top: usize,
    pub failed: bool,
}

impl Replays {
    pub fn focus(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.rows.len() + 1);
        self.top = self.top.min(self.rows.len().saturating_sub(VISIBLE));
        if self.cursor < self.rows.len() {
            self.top = self
                .top
                .clamp((self.cursor + 1).saturating_sub(VISIBLE), self.cursor);
        }
    }

    pub fn replace(&mut self, rows: Vec<ReplaySummary>) {
        let n = self.rows.len();
        let cursor = if let Some(row) = self.rows.get(self.cursor) {
            rows.iter()
                .position(|r| r.id == row.id)
                .unwrap_or(rows.len())
        } else if n == 0 && self.cursor == 0 {
            0
        } else {
            rows.len() + self.cursor.saturating_sub(n).min(1)
        };
        self.rows = rows;
        self.failed = false;
        self.focus(cursor);
    }

    pub fn navigate(&mut self, pressed: u8) {
        let n = self.rows.len();
        let target = if pressed & (UP | DOWN) != 0 {
            step(self.cursor, n + 2, pressed)
        } else if pressed & (LEFT | RIGHT) != 0 {
            if self.cursor >= n {
                n + usize::from(self.cursor == n)
            } else if pressed & LEFT != 0 {
                self.cursor.saturating_sub(VISIBLE)
            } else {
                (self.cursor + VISIBLE).min(n - 1)
            }
        } else {
            return;
        };
        self.focus(target);
    }

    // First click selects; a second click on the selected row watches it.
    pub fn click(&mut self, x: i32, y: i32) -> bool {
        let hit = |[l, t, w, h]: [i32; 4]| (l..l + w).contains(&x) && (t..t + h).contains(&y);
        let n = self.rows.len();
        let target = if hit(REFRESH) {
            n
        } else if hit(RETURN) {
            n + 1
        } else if hit(ROWS) {
            let row = self.top + ((y - ROWS[1]) / ROW_HEIGHT) as usize;
            if row >= n {
                return false;
            }
            row
        } else if n > VISIBLE && hit(TRACK) {
            let span = (TRACK[3] - 1) as usize;
            self.top = ((y - TRACK[1]) as usize * (n - VISIBLE) + span / 2) / span;
            self.focus(self.cursor.clamp(self.top, self.top + VISIBLE - 1));
            return false;
        } else {
            return false;
        };
        let activate = target >= n || self.cursor == target;
        self.focus(target);
        activate
    }
}

fn matchup(picks: [Pick; 2]) -> String {
    let name = |p: Pick| {
        Pick::CHARACTERS
            .get(p.character as usize)
            .copied()
            .unwrap_or("?")
    };
    format!("{} vs {}", name(picks[0]), name(picks[1]))
}

fn duration(seconds: u32) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

impl Menu {
    pub(super) fn replay_input(&mut self, pressed: u8) -> Option<LobbyAction> {
        let n = self.replays.rows.len();
        if pressed & BACK != 0 || pressed & SHOT != 0 && self.replays.cursor == n + 1 {
            self.screen = Screen::Home(1);
        } else if pressed & SHOT != 0 {
            return Some(
                self.replays
                    .rows
                    .get(self.replays.cursor)
                    .map_or(LobbyAction::Replays, |row| LobbyAction::Watch(row.id)),
            );
        } else {
            self.replays.navigate(pressed);
        }
        None
    }

    pub(super) fn replay_page(&self) -> Page {
        let list = &self.replays;
        let n = list.rows.len();
        let mut p = Panel::default();
        // A restrained room-panel palette leaves the stock VS background visible.
        p.fill([20, 86, 600, 356], 0xeb08291e);
        p.fill([20, 84, 600, 2], GOLD);
        p.fill([20, 442, 600, 2], PINK);
        p.fill([30, 121, 580, 1], RULE);
        p.fill([30, 143, 570, 1], RULE);
        let mut page = Page::default();
        let mut text = |x, y, w, size, color, text: String| {
            page.text.push(AtlasText {
                text,
                rect: [x, y, w, size],
                color,
            });
        };
        text(30, 104, 300, 20, INK, "View Replay".into());
        let count = if n == 1 {
            "1 replay".into()
        } else {
            format!("{n} replays")
        };
        text(512, 104, 96, 13, GOLD, count);
        for (x, w, name) in [
            (39, 154, "Opponent"),
            (205, 170, "Matchup"),
            (383, 50, "Rounds"),
            (449, 50, "Time"),
            (511, 86, "Date"),
        ] {
            text(x, 133, w, 13, GOLD, name.into());
        }
        if n == 0 {
            text(
                55,
                233,
                530,
                16,
                LIGHT,
                if list.failed {
                    "Replay list unavailable."
                } else {
                    "No saved replays yet."
                }
                .into(),
            );
        }
        for (i, row) in list.rows.iter().enumerate().skip(list.top).take(VISIBLE) {
            let top = ROWS[1] + (i - list.top) as i32 * ROW_HEIGHT;
            let y = top + ROW_HEIGHT / 2;
            let active = list.cursor == i;
            if active {
                p.fill([ROWS[0], top, ROWS[2], ROW_HEIGHT], 0xff3e4642);
                p.diamond(30, y, PINK);
            }
            p.fill([30, top + ROW_HEIGHT - 1, 570, 1], 0x14ffffff);
            text(
                39,
                y,
                154,
                15,
                if active { GOLD } else { INK },
                row.opponent.clone(),
            );
            text(205, y, 170, 15, INK, matchup(row.picks));
            text(401, y, 30, 15, LIGHT, row.rounds.to_string());
            text(449, y, 50, 15, LIGHT, duration(row.seconds));
            text(511, y, 86, 15, LIGHT, row.date.clone());
        }
        if n > VISIBLE {
            let h = (TRACK[3] as usize * VISIBLE / n).max(9) as i32;
            let y = TRACK[1] + ((TRACK[3] - h) as usize * list.top / (n - VISIBLE)) as i32;
            p.fill([606, TRACK[1], 3, TRACK[3]], RULE);
            p.fill([606, y, 3, h], GOLD);
        }
        if let Some(note) = self.notice {
            text(30, 389, 580, 13, PINK, note.into());
        } else if let Some(row) = list.rows.get(list.cursor) {
            let [a, b] = row.picks;
            text(
                39,
                389,
                550,
                13,
                LIGHT,
                format!("P1  Card {:02}      P2  Card {:02}", a.card + 1, b.card + 1),
            );
        }
        for (rect, title, active) in [
            (REFRESH, "Refresh", list.cursor == n),
            (RETURN, "Back", list.cursor == n + 1),
        ] {
            let [x, y, w, h] = rect;
            p.fill(rect, if active { GOLD } else { 0xff2d442c });
            text(
                x + 10,
                y + h / 2,
                w - 20,
                14,
                if active { 0xff041711 } else { INK },
                title.into(),
            );
        }
        page.panel = Some(p);
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::LobbyReply;
    use std::time::{Duration, Instant};

    fn rows(n: usize) -> Vec<ReplaySummary> {
        (0..n)
            .map(|id| ReplaySummary {
                id: id as u64 + 100,
                opponent: "ABCDEFGHIJKLMNOPQRSTUVWX".into(),
                picks: Pick::DEFAULTS,
                rounds: 3,
                seconds: 125,
                date: "30/12/2026".into(),
            })
            .collect()
    }

    fn press(menu: &mut Menu, button: u8) -> Option<LobbyAction> {
        menu.input(0);
        menu.input(button).1
    }

    #[test]
    fn scroll_page_wrap_and_empty_toolbar_are_bounded() {
        let mut list = Replays::default();
        list.replace(rows(23));
        list.navigate(RIGHT);
        assert_eq!((list.cursor, list.top), (9, 1));
        list.navigate(RIGHT);
        assert_eq!((list.cursor, list.top), (18, 10));
        list.navigate(RIGHT);
        assert_eq!((list.cursor, list.top), (22, 14));
        list.navigate(DOWN);
        assert_eq!(list.cursor, 23);
        list.navigate(RIGHT);
        assert_eq!(list.cursor, 24);
        list.navigate(DOWN);
        assert_eq!((list.cursor, list.top), (0, 0));
        list.navigate(UP);
        assert_eq!(list.cursor, 24);
        list.replace(vec![]);
        for key in [UP, DOWN, LEFT, RIGHT] {
            list.navigate(key);
            assert!(list.cursor <= 1);
            assert_eq!(list.top, 0);
        }
    }

    #[test]
    fn refresh_preserves_id_and_removal_cannot_watch_its_replacement() {
        let mut list = Replays::default();
        list.replace(rows(12));
        list.focus(10);
        let mut replacement = rows(12);
        replacement.reverse();
        list.replace(replacement.clone());
        assert_eq!(list.rows[list.cursor].id, 110);
        replacement.remove(list.cursor);
        list.replace(replacement);
        assert_eq!(list.cursor, list.rows.len());
    }

    #[test]
    fn list_and_watch_failures_never_poll_or_open_a_waiting_screen() {
        let now = Instant::now();
        let mut menu = Menu {
            screen: Screen::Home(1),
            ..Menu::default()
        };
        let action = press(&mut menu, SHOT).unwrap();
        assert_eq!(action, LobbyAction::Replays);
        menu.reply(&action, LobbyReply::Failed, now);
        assert!(menu.replays.failed);
        assert!(
            menu.replay_page()
                .text
                .iter()
                .any(|t| t.text == "Replay list unavailable.")
        );
        assert_eq!(menu.due(now + Duration::from_secs(60)), None);
        assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Replays));
        menu.reply(&action, LobbyReply::Replays(vec![]), now);
        assert!(!menu.replays.failed);
        assert!(
            menu.replay_page()
                .text
                .iter()
                .any(|t| t.text == "No saved replays yet.")
        );
        menu.reply(&action, LobbyReply::Replays(rows(12)), now);
        assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Watch(100)));
        menu.reply(&LobbyAction::Watch(100), LobbyReply::Failed, now);
        assert_eq!(menu.screen, Screen::Replays);
        assert_eq!(menu.replays.rows.len(), 12);
        assert!(menu.notice.is_some());
        assert!(menu.pending.is_none());
        menu.reply(
            &LobbyAction::Watch(100),
            LobbyReply::Playback {
                port: 1,
                token: 0,
                picks: Pick::DEFAULTS,
            },
            now,
        );
        assert_eq!(menu.screen, Screen::Closed);
        assert!(menu.page().is_none());
    }

    #[test]
    fn pointer_selects_then_watches_and_supports_track_and_toolbar() {
        let mut menu = Menu {
            screen: Screen::Home(0),
            ..Menu::default()
        };
        assert_eq!(menu.click(300, 254), Some(LobbyAction::Replays));
        menu.replays.replace(rows(23));
        assert_eq!(menu.click(50, 183), None);
        assert_eq!(menu.replays.cursor, 1);
        assert_eq!(menu.click(50, 183), Some(LobbyAction::Watch(101)));
        assert_eq!(menu.click(607, 370), None);
        assert_eq!(menu.replays.top, 14);
        assert_eq!(menu.click(50, 358), None);
        assert_eq!(menu.replays.cursor, 22);
        assert_eq!(menu.click(50, 358), Some(LobbyAction::Watch(122)));
        assert_eq!(menu.click(50, 420), Some(LobbyAction::Replays));
        assert_eq!(menu.click(160, 420), None);
        assert_eq!(menu.screen, Screen::Home(1));
    }

    #[test]
    fn held_navigation_repeats_but_held_confirm_never_replays_twice() {
        let mut menu = Menu {
            screen: Screen::Replays,
            held: Some(0),
            ..Menu::default()
        };
        menu.replays.replace(rows(23));
        assert_eq!(menu.input(SHOT).1, Some(LobbyAction::Watch(100)));
        for _ in 0..60 {
            assert_eq!(menu.input(SHOT).1, None);
        }
        menu.input(DOWN);
        for _ in 0..29 {
            menu.input(DOWN);
        }
        assert_eq!(menu.replays.cursor, 3);
    }

    #[test]
    fn replay_columns_use_native_labels_and_format_supplied_metadata() {
        let mut menu = Menu {
            screen: Screen::Replays,
            ..Menu::default()
        };
        menu.replays.replace(rows(12));
        let page = menu.page().unwrap();
        for title in [
            "Opponent",
            "Matchup",
            "Rounds",
            "Time",
            "Date",
            "Reimu vs Marisa",
            "02:05",
            "30/12/2026",
        ] {
            assert!(page.text.iter().any(|t| t.text == title), "missing {title}");
        }
        assert_eq!(duration(0), "00:00");
        assert_eq!(duration(3599), "59:59");
        assert_eq!(duration(6000), "100:00");
        assert_eq!(
            matchup(
                [Pick {
                    character: 255,
                    card: 0
                }; 2]
            ),
            "? vs ?"
        );
        assert_eq!(
            page.text
                .iter()
                .filter(|t| t.text == "ABCDEFGHIJKLMNOPQRSTUVWX")
                .count(),
            VISIBLE
        );
        for label in &page.text {
            assert!(label.text.len() <= 56);
            let [x, y, w, size] = label.rect;
            assert!(x >= 20 && x + w <= 620);
            assert!(y - size / 2 >= 86 && y + size / 2 <= 442);
        }
    }
}
