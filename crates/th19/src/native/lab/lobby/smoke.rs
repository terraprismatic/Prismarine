//! Offline --menu-test drives both dispatchers through the native device blocks.
use super::*;
use crate::probe::report;
use serde_json::json;

// Do not read the real keyboard, clipboard or saved room during a smoke run.
pub(super) fn edit(editor: &mut Editor, pressed: u8) -> Event {
    match pressed {
        RIGHT => editor.insert("ZxC Practice"),
        SHOT if editor::valid(editor.text()) => Event::Accept,
        _ => Event::None,
    }
}

fn screen(menu: &Menu) -> &'static str {
    match menu.screen {
        Screen::Title if menu.selected => "title",
        Screen::Title => "stock",
        Screen::Home(0) => "play",
        Screen::Home(1) => "replay",
        Screen::Replays => "replays",
        Screen::Main(0) => "public",
        Screen::Main(1) => "private",
        Screen::Main(2) if menu.notice.is_some() => "failed",
        Screen::Main(2) => "quick",
        Screen::Form { .. } if menu.editor.is_some() => {
            if menu
                .editor
                .as_ref()
                .is_some_and(|e| e.text() == "ZxC Practice")
            {
                "typed"
            } else {
                "typing"
            }
        }
        Screen::Form {
            public: true,
            focus: FormFocus::Name,
        } => "host",
        Screen::Form {
            public: false,
            focus: FormFocus::Name,
        } => "name",
        Screen::Form {
            public,
            focus: FormFocus::Spectators,
        } => {
            let allowed = if public {
                menu.spectators.public
            } else {
                menu.spectators.private
            };
            if allowed { "allowed" } else { "disallowed" }
        }
        Screen::Form {
            public: true,
            focus: FormFocus::Submit,
        } if menu.notice.is_some() => "unavailable",
        Screen::Form {
            public: false,
            focus: FormFocus::Submit,
        } if menu.notice.is_some() => "unlisted",
        Screen::Form {
            public: true,
            focus: FormFocus::Submit,
        } if !menu.spectators.public => "publish",
        Screen::Form {
            public: false,
            focus: FormFocus::Submit,
        } if menu.spectators.private => "join",
        Screen::Directory if menu.directory.preview => {
            let list = &menu.directory;
            match list.cursor {
                n if n == list.rows.len() => "create",
                n if n == list.rows.len() + 1 => "refresh",
                0 if list.top == 0 && menu.notice.is_some() => "offline",
                0 if list.top == 0 => "list",
                1 => "patched",
                2 => "full",
                9 if list.top == 1 => "scrolled",
                _ => "rooms",
            }
        }
        _ => "unexpected",
    }
}

const STEPS: &[(u32, &str, u8)] = &[
    (0, "stock", UP),
    (7, "stock", DOWN),
    (0, "stock", DOWN),
    (1, "stock", DOWN),
    (2, "stock", DOWN),
    (2, "title", SHOT),
    (2, "play", DOWN),
    (2, "replay", 0), // Keep the original capture indices unless testing the library.
    (2, "replay", CHARGE),
    (2, "title", SHOT),
    (2, "play", SHOT),
    (2, "public", SHOT),
    (2, "list", SHOT),
    (2, "offline", DOWN),
    (2, "patched", DOWN),
    (2, "full", DOWN),
    (2, "rooms", DOWN),
    (2, "rooms", DOWN),
    (2, "rooms", DOWN),
    (2, "rooms", DOWN),
    (2, "rooms", DOWN),
    (2, "rooms", DOWN),
    (2, "scrolled", DOWN),
    (2, "list", UP),
    (2, "scrolled", RIGHT),
    (2, "refresh", UP),
    (2, "scrolled", LEFT),
    (2, "create", SHOT),
    (2, "host", DOWN),
    (2, "allowed", SHOT),
    (2, "disallowed", UP),
    (2, "host", SHOT),
    (2, "typing", RIGHT),
    (2, "typed", SHOT),
    (2, "publish", SHOT),
    (2, "unavailable", BOMB),
    (2, "create", BOMB),
    (2, "public", DOWN),
    (2, "private", SHOT),
    (2, "name", DOWN),
    (2, "disallowed", SHOT),
    (2, "allowed", UP),
    (2, "name", SHOT),
    (2, "typing", RIGHT),
    (2, "typed", SHOT),
    (2, "join", SHOT),
    (2, "unlisted", CHARGE),
    (2, "private", DOWN),
    (2, "quick", SHOT),
    (2, "failed", BOMB),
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

fn steps() -> &'static [(u32, &'static str, u8)] {
    static STEPS_WITH_REPLAYS: std::sync::OnceLock<Vec<(u32, &'static str, u8)>> =
        std::sync::OnceLock::new();
    STEPS_WITH_REPLAYS.get_or_init(|| {
        let mut steps = STEPS.to_vec();
        let replay = std::env::var("PRISMARINE_MENU_TEST_REPLAYS");
        if replay.as_deref() == Ok("watch") {
            steps.truncate(7);
            steps.extend([(2, "replay", SHOT), (2, "replays", SHOT)]);
        } else if replay.as_deref() == Ok("1") {
            steps.splice(
                7..8,
                [
                    (2, "replay", SHOT),
                    (2, "replays", DOWN),
                    (2, "replays", UP),
                    (2, "replays", CHARGE),
                ],
            );
        }
        steps
    })
}

pub(super) fn poll(base: usize, cursor: Option<u32>) -> Result<(), &'static str> {
    let steps = steps();
    thread_local! { static TICK: Cell<usize> = const { Cell::new(0) }; }
    let tick = TICK.get();
    let index = tick.saturating_sub(300) / 12;
    let mut input = 0;
    if index == steps.len() {
        if matches!(
            super::super::menu_state(&LocalMemory, base),
            Some((9, _, 5, ..))
        ) {
            report(json!({"event":"title_test_complete"}));
            TICK.set(usize::MAX);
        }
    } else if let Some(cursor) = cursor
        && index < steps.len()
    {
        TICK.set(tick + 1);
        if tick >= 300 {
            let (expected, name, button) = steps[index];
            if tick.is_multiple_of(12) {
                let actual = MENU.with_borrow(screen);
                report(
                    json!({"event":"title_test_step","index":index,"cursor":cursor,"screen":actual}),
                );
                if (cursor, actual) != (expected, name) {
                    return Err("unexpected title navigation");
                }
            }
            // Leave the inspected state visible for a few frames before pressing.
            if (4..7).contains(&(tick % 12)) {
                input = button;
                if index + 1 == steps.len() {
                    TICK.set(300 + steps.len() * 12);
                }
            }
        }
    }
    inject_devices(base, [input, 0, input])
}
