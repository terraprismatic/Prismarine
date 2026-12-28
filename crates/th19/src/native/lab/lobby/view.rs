use super::{
    HOME, MAIN, Menu, Pending, Screen,
    directory::VISIBLE,
    hud::{Page, panel::Panel},
};

const INK: u32 = 0xfff4faff;
const LIGHT: u32 = 0xffbfdae9;
const TEAL: u32 = 0xff62ffdc;
const PINK: u32 = 0xffff99bd;
const NAVY: u32 = 0xc6091a34;
const RULE: u32 = 0x665dc9ce;
const FOCUS: u32 = 0xe71b5265;

fn frame(x: i32, y: i32, w: i32, h: i32) -> Panel {
    let mut p = Panel::default();
    p.fill([x, y, w, h], NAVY);
    for edge in [
        [x, y, w, 1],
        [x, y + h - 1, w, 1],
        [x, y, 1, h],
        [x + w - 1, y, 1, h],
    ] {
        p.fill(edge, 0xcf55e8d0);
    }
    p.fill([x, y, 48, 3], TEAL);
    p.fill([x + 48, y, 14, 3], PINK);
    p
}

fn button(p: &mut Panel, x: i32, y: i32, width: i32, title: &str, active: bool) {
    p.fill([x, y, width, 30], if active { TEAL } else { 0xcc1a3654 });
    p.text(
        x + 13,
        y + 15,
        width - 20,
        14,
        if active { 0xff072139 } else { INK },
        title,
    );
}

impl Menu {
    pub(super) fn page(&self) -> Option<Page> {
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
            p.text(140, 210, 360, 20, INK, status);
            if let Some(note) = self.notice {
                p.text(140, 239, 360, 13, PINK, note);
            }
            button(&mut p, 140, 264, 98, "Cancel", true);
            page.panel = Some(p);
        } else {
            match self.screen {
                Screen::Title | Screen::Closed => return None,
                Screen::Home(selected) | Screen::Main(selected) => {
                    page.choices = if matches!(self.screen, Screen::Home(_)) {
                        &HOME
                    } else {
                        &MAIN
                    };
                    page.selected = selected;
                    if let Some(note) = self.notice {
                        let mut p = frame(122, 354, 396, 38);
                        p.text(138, 373, 366, 14, PINK, note);
                        page.panel = Some(p);
                    }
                }
                Screen::Directory => page.panel = Some(self.directory_panel()),
                Screen::Form { public, submit } => {
                    page.panel = Some(self.form_panel(public, submit))
                }
            }
        }
        Some(page)
    }

    fn form_panel(&self, public: bool, submit: bool) -> Panel {
        let mut p = frame(88, 118, 464, 276);
        let (heading, label, description, action) = if public {
            (
                "Create Public Room",
                "Room title",
                "Your room title will appear in the public list.",
                "Create Room",
            )
        } else {
            (
                "Private Room",
                "Room name",
                "Enter the same name as your opponent. Case matters.",
                "Join or Create",
            )
        };
        p.text(112, 149, 365, 22, INK, heading);
        p.text(112, 177, 425, 14, LIGHT, description);
        p.fill([112, 196, 416, 1], RULE);
        let field = self.editor.as_deref();
        let text = field.map_or_else(|| self.form_text(public), |e| e.text());
        p.text(112, 216, 215, 14, if submit { LIGHT } else { TEAL }, label);
        p.text(470, 216, 58, 13, LIGHT, format!("{} / 24", text.len()));
        p.fill([112, 232, 416, 40], 0xed06152c);
        p.fill([112, 270, 416, 2], if submit { RULE } else { TEAL });
        if field.is_none() && text.is_empty() {
            p.text(
                124,
                251,
                296,
                15,
                LIGHT,
                if public {
                    "Untitled room"
                } else {
                    "Enter room name"
                },
            );
        } else {
            let width = if field.is_none() && !submit { 352 } else { 391 };
            p.field(124, 251, width, text, field.map(|e| e.caret()));
        }
        if field.is_none() && !submit {
            p.text(487, 251, 38, 13, TEAL, "Edit");
        }
        if let Some(note) = self.notice {
            p.text(112, 296, 422, 14, PINK, note);
        } else if field.is_some() {
            p.text(
                112,
                296,
                422,
                14,
                LIGHT,
                "Use A–Z, a–z, 0–9, spaces, dots, _ or -.",
            );
        } else {
            let rules = crate::versus::Rules::default();
            p.text(
                112,
                296,
                422,
                14,
                LIGHT,
                format!(
                    "First to {}    /    {} minutes per round",
                    rules.wins, rules.minutes
                ),
            );
        }
        button(&mut p, 112, 337, 139, action, submit);
        p
    }

    fn directory_panel(&self) -> Panel {
        let list = &self.directory;
        let n = list.rows.len();
        let busy = self.pending.is_some();
        let mut p = frame(28, 91, 584, 348);
        p.text(48, 118, 201, 21, INK, "Public Rooms");
        if list.preview {
            p.text(220, 119, 170, 13, PINK, "OFFLINE PREVIEW");
        }
        let stock = list.rows.iter().filter(|r| r.version == "1.10c").count();
        p.text(
            420,
            119,
            175,
            13,
            LIGHT,
            format!("{stock} stock    /    {} patched", n - stock),
        );
        p.fill([48, 140, 544, 1], RULE);
        for (x, name) in [
            (54, "ROOM"),
            (245, "HOST"),
            (350, "VERSION"),
            (525, "PLAYERS"),
        ] {
            p.text(x, 155, 80, 12, TEAL, name);
        }
        let end = n.min(list.top + VISIBLE);
        if n == 0 {
            p.text(
                54,
                211,
                485,
                16,
                LIGHT,
                if busy {
                    "Looking for rooms…"
                } else {
                    "No public rooms to show."
                },
            );
        }
        for i in list.top..end {
            let y = 183 + (i - list.top) as i32 * 28;
            let row = &list.rows[i];
            let (host, players) = list.details(i);
            let active = i == list.cursor;
            if active {
                p.fill([45, y - 14, 539, 28], FOCUS);
                p.fill([45, y - 14, 3, 28], TEAL);
            }
            let color = if active { TEAL } else { INK };
            p.text(54, y, 182, 14, color, &row.title);
            p.text(245, y, 96, 14, LIGHT, host);
            p.text(
                350,
                y,
                168,
                14,
                if row.blocked.is_some() { PINK } else { INK },
                &row.version,
            );
            p.text(
                537,
                y,
                46,
                14,
                if players == "2/2" { PINK } else { LIGHT },
                players,
            );
        }
        if n > VISIBLE {
            let h = (168 * VISIBLE / n).max(9);
            let y = 169 + (168 - h) * list.top / (n - VISIBLE);
            p.fill([589, 169, 3, 168], RULE);
            p.fill([589, y as i32, 3, h as i32], TEAL);
        }
        p.fill([48, 345, 544, 1], RULE);
        let (color, detail) = if let Some(note) = self.notice {
            (PINK, note.to_owned())
        } else if busy {
            (LIGHT, "Refreshing rooms…".into())
        } else if let Some(row) = list.selected() {
            if let Some(reason) = &row.blocked {
                (PINK, reason.clone())
            } else if list.preview {
                (LIGHT, "Sample room. Joining is unavailable offline.".into())
            } else {
                (TEAL, format!("Join  ·  {}", row.title))
            }
        } else if list.cursor == n {
            (LIGHT, "Host a match in the public list.".into())
        } else {
            (LIGHT, "Check for new rooms.".into())
        };
        p.text(48, 365, 543, 14, color, detail);
        button(&mut p, 48, 390, 143, "+ Create Room", list.cursor == n);
        button(&mut p, 201, 390, 94, "Refresh", list.cursor == n + 1);
        if n > 0 {
            p.text(
                450,
                405,
                145,
                13,
                LIGHT,
                format!("{}–{end} of {n} rooms", list.top + 1),
            );
        }
        p
    }
}
