use super::{
    FormFocus, HOME, MAIN, Menu, Pending, Screen,
    directory::VISIBLE,
    hud::{Page, panel::Panel},
};

const INK: u32 = 0xfff6f9f2;
const LIGHT: u32 = 0xffd6e4c8;
const GOLD: u32 = 0xffffdb7c;
const PINK: u32 = 0xffffadc1;
const GROVE: u32 = 0xeb08291e;
const SHADE: u32 = 0xff041711;
const RULE: u32 = 0x47ffdb7c;
const FOCUS: u32 = 0xff3e4642;

// Logical rectangles are shared with pointer hit testing.
pub(super) type Rect = [i32; 4];
pub(super) const ROW_HEIGHT: i32 = 23;
pub(super) const ROWS: Rect = [99, 165, 435, ROW_HEIGHT * VISIBLE as i32];
pub(super) const TRACK: Rect = [534, ROWS[1], 8, ROWS[3]];
const ACTION_Y: i32 = ROWS[1] + ROWS[3] + 29;
pub(super) const CREATE: Rect = [99, ACTION_Y, 108, 25];
pub(super) const REFRESH: Rect = [215, ACTION_Y, 70, 25];
pub(super) const FIELD: Rect = [174, 240, 292, 28];
pub(super) const SPECTATORS: Rect = [174, 270, 133, 23];
pub(super) const SUBMIT: Rect = [174, 322, 108, 25];
pub(super) const BACK: Rect = [290, 322, 60, 25];
pub(super) const CANCEL: Rect = [140, 264, 98, 25];

fn outline(p: &mut Panel, [x, y, w, h]: Rect, color: u32) {
    p.fill([x, y, w, 1], color);
    p.fill([x, y + h - 1, w, 1], color);
    p.fill([x, y + 1, 1, h - 2], color);
    p.fill([x + w - 1, y + 1, 1, h - 2], color);
}

fn frame(x: i32, y: i32, w: i32, h: i32) -> Panel {
    let mut p = Panel::default();
    p.fill([x, y, w, h], GROVE);
    p.fill([x, y - 2, w, 2], GOLD);
    p.fill([x - 2, y, 2, h], GOLD);
    p.fill([x, y + h, w, 2], PINK);
    p.fill([x + w, y, 2, h], PINK);
    outline(&mut p, [x + 4, y + 4, w - 8, h - 8], GOLD);
    p
}

fn button(p: &mut Panel, rect: Rect, title: &str, active: bool) {
    let [x, y, w, h] = rect;
    p.fill(rect, if active { GOLD } else { 0xff2d442c });
    p.fill([x, y + h - 2, w, 2], 0x44000000);
    p.text(
        x + 13,
        y + h / 2,
        w - 18,
        12,
        if active { SHADE } else { INK },
        title,
    );
}

impl Menu {
    pub(super) fn page(&self) -> Option<Page> {
        if self.screen == Screen::Replays {
            return Some(self.replay_page());
        }
        let mut page = Page::default();
        if let Some((pending, _)) = self.pending
            && pending != Pending::Browse
        {
            let mut p = frame(115, 174, 410, 142);
            let status = match pending {
                Pending::Host => "Waiting for an opponent…",
                Pending::Join => "Joining room…",
                _ => "Looking for an opponent…",
            };
            p.heading(140, 210, 360, INK, status);
            if let Some(note) = self.notice {
                p.text(140, 239, 360, 12, PINK, note);
            }
            button(&mut p, CANCEL, "Cancel", true);
            page.panel = Some(p);
        } else {
            match self.screen {
                Screen::Title | Screen::Closed | Screen::Replays => return None,
                Screen::Home(selected) | Screen::Main(selected) => {
                    page.choices = if matches!(self.screen, Screen::Home(_)) {
                        &HOME
                    } else {
                        &MAIN
                    };
                    page.selected = selected;
                    if let Some(note) = self.notice {
                        let mut p = frame(122, 354, 396, 38);
                        p.text(138, 373, 366, 12, PINK, note);
                        page.panel = Some(p);
                    }
                }
                Screen::Directory => page.panel = Some(self.directory_panel()),
                Screen::Form { public, focus } => page.panel = Some(self.form_panel(public, focus)),
            }
        }
        Some(page)
    }

    fn form_panel(&self, public: bool, focus: FormFocus) -> Panel {
        let mut p = frame(154, 146, 332, 216);
        let (heading, label, description, action, allowed) = if public {
            (
                "Create Public Room",
                "Room title",
                "Your room title will be public.",
                "Create Room",
                self.spectators.public,
            )
        } else {
            (
                "Private Room",
                "Room name",
                "Use the same room name. Case matters.",
                "Join or Create",
                self.spectators.private,
            )
        };
        p.heading(174, 176, 292, INK, heading);
        p.fill([174, 193, 292, 1], RULE);
        p.text(174, 207, 292, 12, LIGHT, description);
        let field = self.editor.as_deref();
        let text = field.map_or_else(|| self.form_text(public), |e| e.text());
        p.text(174, 230, 215, 12, GOLD, label);
        p.text(426, 230, 40, 11, LIGHT, format!("{} / 24", text.len()));
        p.fill(FIELD, SHADE);
        outline(
            &mut p,
            FIELD,
            if focus == FormFocus::Name { GOLD } else { RULE },
        );
        if field.is_none() && text.is_empty() {
            p.text(
                182,
                254,
                276,
                13,
                LIGHT,
                if public {
                    "Untitled room"
                } else {
                    "Enter a room name"
                },
            );
        } else {
            p.field(182, 254, 276, text, field.map(|e| e.caret()));
        }
        let focused = focus == FormFocus::Spectators;
        if focused {
            p.diamond(166, 283, PINK);
        }
        outline(
            &mut p,
            [174, 276, 14, 14],
            if focused { GOLD } else { LIGHT },
        );
        if allowed {
            p.fill([177, 279, 8, 8], GOLD);
        }
        p.text(
            195,
            283,
            120,
            12,
            if focused { GOLD } else { INK },
            "Allow spectators",
        );
        let (color, note) = if let Some(note) = self.notice {
            (PINK, note.to_owned())
        } else if field.is_some() {
            (LIGHT, "Use A–Z, a–z, 0–9, spaces, dots, _ or -.".into())
        } else if focused {
            (
                PINK,
                "Preview only. Spectating is not available yet.".into(),
            )
        } else {
            let rules = crate::versus::Rules::default();
            (
                LIGHT,
                format!(
                    "First to {}    /    {} minutes per round",
                    rules.wins, rules.minutes
                ),
            )
        };
        p.text(174, 307, 292, 12, color, note);
        button(&mut p, SUBMIT, action, focus == FormFocus::Submit);
        button(&mut p, BACK, "Back", focus == FormFocus::Back);
        p
    }

    fn directory_panel(&self) -> Panel {
        let list = &self.directory;
        let n = list.rows.len();
        let busy = self.pending.is_some();
        let mut p = frame(80, 94, 480, 134 + ROWS[3]);
        p.heading(99, 124, 188, INK, "Public Rooms");
        if list.preview {
            p.text(294, 124, 125, 11, PINK, "OFFLINE PREVIEW");
        }
        let units = if n == 1 { "room" } else { "rooms" };
        p.text(480, 124, 61, 12, GOLD, format!("{n} {units}"));
        p.fill([99, 141, 442, 1], RULE);
        for (x, name) in [
            (107, "ROOM"),
            (241, "PLAYER(S)"),
            (388, "VERSION"),
            (490, "SEATS"),
        ] {
            p.text(x, 153, 534 - x, 10, GOLD, name);
        }
        if n == 0 {
            p.text(
                107,
                211,
                420,
                13,
                LIGHT,
                if busy {
                    "Looking for rooms…"
                } else {
                    "No public rooms to show."
                },
            );
        }
        for i in list.top..n.min(list.top + VISIBLE) {
            let top = ROWS[1] + (i - list.top) as i32 * ROW_HEIGHT;
            let y = top + ROW_HEIGHT / 2;
            let row = &list.rows[i];
            let (host, opponent) = list.details(i);
            if i == list.cursor {
                p.fill([ROWS[0], top, ROWS[2], ROW_HEIGHT], FOCUS);
                p.diamond(ROWS[0], y, PINK);
            }
            p.fill([ROWS[0], top + ROW_HEIGHT - 1, ROWS[2], 1], 0x14ffffff);
            p.text(107, y, 130, 12, INK, &row.title);
            let names =
                opponent.map_or_else(|| host.to_owned(), |other| format!("{host}  VS  {other}"));
            p.text(241, y, 143, 12, LIGHT, names);
            let highlight_version = if list.preview {
                row.version != "1.10c"
            } else {
                row.blocked.is_some()
            };
            p.text(
                388,
                y,
                99,
                12,
                if highlight_version { PINK } else { INK },
                &row.version,
            );
            let (color, seats) = if !list.preview {
                (LIGHT, "—")
            } else if opponent.is_some() {
                (PINK, "2/2")
            } else {
                (INK, "1/2")
            };
            p.text(497, y, 36, 12, color, seats);
        }
        if n > VISIBLE {
            let [x, top, _, height] = TRACK;
            let h = (height as usize * VISIBLE / n).max(9) as i32;
            let y = top + ((height - h) as usize * list.top / (n - VISIBLE)) as i32;
            p.fill([x + 3, top, 2, height], RULE);
            p.fill([x + 3, y, 2, h], GOLD);
        }
        let (color, detail) = if let Some(note) = self.notice {
            (PINK, note.to_owned())
        } else if busy {
            (LIGHT, "Refreshing rooms…".into())
        } else if let Some(row) = list.selected() {
            if let Some(reason) = &row.blocked {
                (PINK, format!("{reason} · {}", row.title))
            } else {
                (LIGHT, format!("Join {}", row.title))
            }
        } else if list.cursor == n {
            (LIGHT, "Host a match in the public list.".into())
        } else {
            (LIGHT, "Check for new rooms.".into())
        };
        p.text(99, ACTION_Y - 14, 442, 12, color, detail);
        button(&mut p, CREATE, "+ Create Room", list.cursor == n);
        button(&mut p, REFRESH, "Refresh", list.cursor == n + 1);
        p
    }
}
