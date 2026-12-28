use super::{DOWN, LEFT, RIGHT, UP, step};
use crate::bridge::RoomSummary;
use std::time::{Duration, Instant};

pub(super) const VISIBLE: usize = 6;
const REFRESH: Duration = Duration::from_secs(7);

#[derive(Default)]
pub(super) struct Directory {
    pub rows: Vec<RoomSummary>,
    pub cursor: usize,
    pub top: usize,
    pub preview: bool,
    pub refresh_at: Option<Instant>,
    pub(super) moved: bool,
}

impl Directory {
    pub fn selected(&self) -> Option<&RoomSummary> {
        self.rows.get(self.cursor)
    }

    pub fn navigate(&mut self, pressed: u8) {
        let n = self.rows.len();
        self.moved |= pressed & (UP | DOWN | LEFT | RIGHT) != 0;
        self.cursor = if pressed & (LEFT | RIGHT) != 0 {
            match self.cursor.checked_sub(n) {
                Some(0) => n + 1,
                Some(_) => n,
                None if pressed & LEFT != 0 => n,
                None => n + 1,
            }
        } else {
            step(self.cursor, n + 2, pressed & (UP | DOWN))
        };
        self.scroll();
    }

    fn scroll(&mut self) {
        self.top = self.top.min(self.rows.len().saturating_sub(VISIBLE));
        if self.cursor < self.rows.len() {
            self.top = self
                .top
                .clamp((self.cursor + 1).saturating_sub(VISIBLE), self.cursor);
        }
    }

    // Keep the same advertisement, not the same row. A vanished selection
    // moves to Refresh so another press can never join its replacement.
    pub fn replace(&mut self, rows: Vec<RoomSummary>, now: Instant) -> bool {
        let mut vanished = false;
        self.cursor = if let Some(old) = self.selected() {
            rows.iter().position(|r| r.id == old.id).unwrap_or_else(|| {
                vanished = true;
                rows.len() + 1
            })
        } else if self.refresh_at.is_none() && !self.preview && !self.moved {
            0
        } else {
            rows.len() + self.cursor.saturating_sub(self.rows.len()).min(1)
        };
        self.rows = rows;
        self.preview = false;
        self.refresh_at = Some(now + REFRESH);
        self.scroll();
        vanished
    }

    pub fn preview(&mut self, now: Instant) {
        let rows = EXAMPLES
            .iter()
            .enumerate()
            .map(|(id, &(_, title, patched, full))| RoomSummary {
                id: id as u64,
                title: title.into(),
                version: if patched { "1.10c + Balance" } else { "1.10c" }.into(),
                blocked: if full {
                    Some("This room is full.".into())
                } else if patched {
                    Some("This room requires the balance patch.".into())
                } else {
                    None
                },
            })
            .collect();
        self.replace(rows, now);
        self.preview = true;
        self.refresh_at = None;
    }

    pub fn details(&self, index: usize) -> (&'static str, &'static str) {
        // The service advertises neither host names nor occupancy yet.
        if self.preview
            && let Some(&(host, _, _, full)) = EXAMPLES.get(index)
        {
            (host, if full { "2/2" } else { "1/2" })
        } else {
            ("—", "—")
        }
    }
}

// Only used after an explicit Offline reply. No example ID goes to the launcher.
const EXAMPLES: &[(&str, &str, bool, bool)] = &[
    ("Nori", "After school sets", false, false),
    ("Seafoam", "Balance practice", true, false),
    ("Yuzu", "First to two", false, true),
    ("Mica", "Card experiments", false, false),
    ("RinRin", "Moonlit garden", true, false),
    ("Kite", "Learning Suika", false, false),
    ("Sprout", "New players welcome", false, false),
    ("Rain", "Weekend bracket warmup", true, true),
    ("Mallow", "One more game", false, false),
    ("Twilight", "Long sets", true, false),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_reply_preserves_explicit_toolbar_focus() {
        for button in [0, 1] {
            let mut list = Directory::default();
            list.navigate(DOWN);
            if button == 0 {
                list.navigate(UP);
            }
            list.preview(Instant::now());
            assert_eq!(list.cursor, list.rows.len() + button);
        }
    }

    #[test]
    fn reorder_removal_and_empty_lists_never_select_a_new_opponent() {
        let now = Instant::now();
        let mut list = Directory::default();
        list.preview(now);
        for _ in 0..7 {
            list.navigate(DOWN);
        }
        assert_eq!(list.top, 2);
        let mut rows = list.rows.clone();
        rows.reverse();
        assert!(!list.replace(rows.clone(), now));
        assert_eq!(list.selected().unwrap().id, 7);
        assert_eq!(list.cursor, 2);
        assert_eq!(list.details(2), ("—", "—"));
        rows.remove(2);
        assert!(list.replace(rows, now));
        assert_eq!(list.cursor, list.rows.len() + 1);
        list.replace(vec![], now);
        assert_eq!((list.cursor, list.top), (1, 0));
        list.navigate(UP);
        assert_eq!(list.cursor, 0);
    }
}
