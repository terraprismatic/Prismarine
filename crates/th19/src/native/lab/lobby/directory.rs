use super::{DOWN, LEFT, RIGHT, UP, step};
use crate::bridge::RoomSummary;
use std::time::{Duration, Instant};

pub(super) const VISIBLE: usize = 9;
const REFRESH: Duration = Duration::from_secs(7);

#[derive(Default)]
pub(super) struct Directory {
    pub rows: Vec<RoomSummary>,
    pub cursor: usize,
    pub top: usize,
    pub preview: bool,
    pub refresh_at: Option<Instant>,
    pub(super) moved: bool,
    last_room: Option<u64>,
}

impl Directory {
    pub fn selected(&self) -> Option<&RoomSummary> {
        self.rows.get(self.cursor)
    }

    pub fn focus(&mut self, target: usize) {
        if target >= self.rows.len()
            && let Some(row) = self.selected()
        {
            self.last_room = Some(row.id);
        }
        self.moved = true;
        self.cursor = target;
        self.scroll();
    }

    pub fn navigate(&mut self, pressed: u8) {
        let n = self.rows.len();
        let target = if pressed & (LEFT | RIGHT) != 0 {
            match self.cursor.checked_sub(n) {
                Some(0) => n + 1,
                Some(_) => n,
                None if pressed & LEFT != 0 => n,
                None => n + 1,
            }
        } else if n != 0 && pressed & (UP | DOWN) != 0 {
            if self.cursor < n {
                step(self.cursor, n, pressed & (UP | DOWN))
            } else {
                self.last_room
                    .and_then(|id| self.rows.iter().position(|r| r.id == id))
                    .unwrap_or(0)
            }
        } else {
            return;
        };
        self.focus(target);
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
        self.replace_rows(rows, now, false)
    }

    fn replace_rows(&mut self, rows: Vec<RoomSummary>, now: Instant, preview: bool) -> bool {
        // Preview IDs and advertised IDs are from different namespaces.
        let position = |id| {
            if self.preview == preview {
                rows.iter().position(|r| r.id == id)
            } else {
                None
            }
        };
        let mut vanished = false;
        self.cursor = if let Some(old) = self.selected() {
            position(old.id).unwrap_or_else(|| {
                vanished = true;
                rows.len() + 1
            })
        } else if self.refresh_at.is_none() && !self.preview && !self.moved {
            0
        } else {
            rows.len() + self.cursor.saturating_sub(self.rows.len()).min(1)
        };
        self.last_room = self
            .last_room
            .filter(|&id| !vanished && position(id).is_some());
        self.rows = rows;
        self.preview = preview;
        self.refresh_at = (!preview).then_some(now + REFRESH);
        self.scroll();
        vanished
    }

    pub fn preview(&mut self, now: Instant) {
        let rows = EXAMPLES
            .iter()
            .enumerate()
            .map(|(id, &(title, _, patched, opponent))| RoomSummary {
                id: id as u64,
                title: title.into(),
                version: if patched { "1.10c + Balance" } else { "1.10c" }.into(),
                blocked: if opponent.is_some() {
                    Some("This room is full.".into())
                } else if patched {
                    Some("This room requires the balance patch.".into())
                } else {
                    None
                },
            })
            .collect();
        self.replace_rows(rows, now, true);
    }

    pub fn details(&self, index: usize) -> (&'static str, Option<&'static str>) {
        // The service does not advertise player names yet.
        if self.preview
            && let Some(&(_, host, _, opponent)) = EXAMPLES.get(index)
        {
            (host, opponent)
        } else {
            ("—", None)
        }
    }
}

// Only used after an explicit Offline reply. No example ID goes to the launcher.
const EXAMPLES: &[(&str, &str, bool, Option<&str>)] = &[
    ("After school sets", "Nori", false, None),
    ("Balance practice", "Seafoam", true, None),
    ("First to two", "Yuzu", false, Some("Kite")),
    ("Card experiments", "Mica", false, None),
    ("Moonlit garden", "RinRin", true, Some("Sprout")),
    ("Learning Suika", "Kite_2", false, None),
    ("New players welcome", "Mallow", false, None),
    ("Weekend bracket warmup", "Rain", true, Some("Twilight")),
    ("One more game", "Juniper", false, Some("Poppy")),
    ("Long sets", "Willow", true, None),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_reply_preserves_explicit_toolbar_focus() {
        for offset in [0, 1] {
            let mut list = Directory::default();
            list.navigate(RIGHT);
            if offset == 0 {
                list.navigate(LEFT);
            }
            list.navigate(DOWN);
            assert_eq!(list.cursor, offset);
            list.preview(Instant::now());
            assert_eq!(list.cursor, list.rows.len() + offset);
            list.navigate(UP);
            assert_eq!((list.cursor, list.top), (0, 0));
        }
    }

    #[test]
    fn room_navigation_scrolls_and_wraps_without_visiting_actions() {
        let mut list = Directory::default();
        list.preview(Instant::now());
        for row in 0..VISIBLE {
            assert_eq!((list.cursor, list.top), (row, 0));
            list.navigate(DOWN);
        }
        assert_eq!((list.cursor, list.top), (9, 1));
        list.navigate(DOWN);
        assert_eq!((list.cursor, list.top), (0, 0));
        list.navigate(UP);
        assert_eq!((list.cursor, list.top), (9, 1));
        list.navigate(LEFT);
        assert_eq!(list.cursor, list.rows.len());
        list.navigate(RIGHT);
        assert_eq!(list.cursor, list.rows.len() + 1);
        list.navigate(DOWN);
        assert_eq!((list.cursor, list.top), (9, 1));
    }

    #[test]
    fn preview_shows_player_names_and_live_rows_do_not() {
        let now = Instant::now();
        let mut list = Directory::default();
        list.preview(now);
        assert_eq!(list.details(0), ("Nori", None));
        assert_eq!(list.details(2), ("Yuzu", Some("Kite")));
        assert_eq!(list.details(8), ("Juniper", Some("Poppy")));
        assert_eq!(list.details(list.rows.len()), ("—", None));
        assert!(list.replace(list.rows.clone(), now));
        assert_eq!(list.cursor, list.rows.len() + 1);
        assert_eq!(list.details(2), ("—", None));
    }

    #[test]
    fn toolbar_remembers_a_room_by_id_until_removed() {
        let now = Instant::now();
        let mut examples = Directory::default();
        examples.preview(now);
        let mut list = Directory::default();
        let mut rows = examples.rows;
        list.replace(rows.clone(), now);
        list.navigate(DOWN);
        list.navigate(RIGHT);
        rows.reverse();
        assert!(!list.replace(rows.clone(), now));
        assert_eq!(list.cursor, list.rows.len() + 1);
        list.navigate(UP);
        assert_eq!(list.selected().unwrap().id, 1);
        list.navigate(LEFT);
        rows.retain(|r| r.id != 1);
        assert!(!list.replace(rows, now));
        assert_eq!(list.cursor, list.rows.len());
        list.navigate(DOWN);
        assert_eq!(list.cursor, 0);
    }

    #[test]
    fn reorder_removal_and_empty_lists_never_select_a_new_opponent() {
        let now = Instant::now();
        let mut list = Directory::default();
        let mut examples = Directory::default();
        examples.preview(now);
        list.replace(examples.rows, now);
        list.navigate(UP);
        assert_eq!(list.top, 1);
        let mut rows = list.rows.clone();
        rows.reverse();
        assert!(!list.replace(rows.clone(), now));
        assert_eq!(list.selected().unwrap().id, 9);
        assert_eq!((list.cursor, list.top), (0, 0));
        rows.remove(0);
        assert!(list.replace(rows, now));
        assert_eq!(list.cursor, list.rows.len() + 1);
        list.replace(vec![], now);
        assert_eq!((list.cursor, list.top), (1, 0));
        list.navigate(UP);
        list.navigate(DOWN);
        assert_eq!(list.cursor, 1);
        list.navigate(LEFT);
        assert_eq!(list.cursor, 0);
        assert!(list.selected().is_none());
    }
}
