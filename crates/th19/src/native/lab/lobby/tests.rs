use super::*;
use crate::bridge::RoomSummary;

fn press(menu: &mut Menu, sample: u8) -> Option<LobbyAction> {
    menu.input(0);
    menu.input(sample).1
}

#[test]
fn starcade_renders_at_both_menu_resolutions() {
    let mut menu = Menu {
        screen: Screen::Directory,
        ..Default::default()
    };
    menu.directory.preview(Instant::now());
    menu.public_title = "Evening practice".into();
    menu.private_name = Some("Moonlit Garden".into());
    for scale in [1, 2] {
        for screen in [
            Screen::Directory,
            Screen::Form {
                public: true,
                focus: FormFocus::Spectators,
            },
            Screen::Form {
                public: false,
                focus: FormFocus::Name,
            },
        ] {
            menu.screen = screen;
            let panel = menu.page().unwrap().panel.unwrap();
            let pixels = panel.paint(640 * scale, 480 * scale).unwrap();
            let at = |x: u32, y: u32| pixels[((y * scale * 640 + x) * scale) as usize];
            let (left, top, right, bottom) = if screen == Screen::Directory {
                assert_eq!(at(99, 176), 0xffffadc1);
                assert_eq!(at(94, 176) >> 24, 235);
                (80, 94, 560, 435)
            } else {
                (154, 146, 486, 362)
            };
            assert_eq!(at(left - 3, top), 0);
            assert_eq!(at(left, top - 2), 0xffffdb7c);
            assert_eq!(at(left + 4, top + 4), 0xffffdb7c);
            assert_eq!(at(right, top), 0xffffadc1);
            assert_eq!(at(left, bottom + 2), 0);
        }
    }
}

#[test]
fn held_shot_cannot_cross_a_screen() {
    let mut menu = Menu {
        selected: true,
        ..Default::default()
    };
    assert_eq!(menu.input(SHOT).1, None);
    assert_eq!(menu.screen, Screen::Title);
    for screen in [Screen::Home(0), Screen::Main(0)] {
        assert_eq!(press(&mut menu, SHOT), None);
        assert_eq!(menu.input(SHOT).1, None);
        assert_eq!(menu.screen, screen);
    }
    assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Browse));
}

#[test]
fn replay_opens_and_back_restores_each_level_and_the_virtual_row() {
    let mut menu = Menu {
        held: Some(0),
        ..Default::default()
    };
    for button in [DOWN, SHOT, UP] {
        assert!(menu.route(2, button, 0));
        assert_eq!(menu.input(button).1, None);
        menu.route(2, 0, 0);
        menu.input(0);
    }
    assert_eq!(menu.screen, Screen::Home(1));
    assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Replays));
    assert_eq!(menu.screen, Screen::Replays);
    assert_eq!(menu.input(SHOT).1, None);
    assert_eq!(press(&mut menu, BOMB), None);
    assert_eq!(menu.screen, Screen::Home(1));
    menu.input(0);
    assert!(menu.route(2, BOMB, 0));
    menu.input(BOMB);
    assert!(menu.screen == Screen::Title && menu.selected && menu.page().is_none());
    menu.input(0);
    assert!(!menu.route(2, DOWN, 0));
    assert!(!menu.selected);
}

#[test]
fn stock_confirm_and_wrap_are_not_intercepted() {
    for cursor in 0..8 {
        let mut menu = Menu {
            held: Some(0),
            ..Default::default()
        };
        assert!(!menu.route(cursor, SHOT, 0));
        assert_eq!(menu.input(SHOT).1, None);
        assert_eq!(menu.screen, Screen::Title);
    }
    let mut menu = Menu::default();
    assert!(!menu.route(0, UP, 0));
    assert!(!menu.route(7, DOWN, 0));
}

#[test]
fn preview_rooms_cannot_join_and_back_restores_each_level() {
    for back in [CHARGE, BOMB] {
        let mut menu = Menu {
            screen: Screen::Main(0),
            ..Default::default()
        };
        let browse = press(&mut menu, SHOT).unwrap();
        menu.reply(&browse, LobbyReply::Offline, Instant::now());
        for _ in 0..menu.directory.rows.len() {
            assert_eq!(press(&mut menu, SHOT), None);
            press(&mut menu, DOWN);
        }
        assert_eq!(menu.directory.cursor, 0);
        press(&mut menu, LEFT);
        assert_eq!(menu.directory.cursor, menu.directory.rows.len());
        press(&mut menu, SHOT);
        assert_eq!(
            menu.screen,
            Screen::Form {
                public: true,
                focus: FormFocus::Name
            }
        );
        for screen in [
            Screen::Directory,
            Screen::Main(0),
            Screen::Home(0),
            Screen::Title,
        ] {
            assert_eq!(press(&mut menu, back), None);
            assert_eq!(menu.screen, screen);
            menu.input(back);
            assert_eq!(menu.screen, screen);
        }
    }
}

#[test]
fn spectator_preferences_are_independent_and_back_never_submits() {
    let mut menu = Menu::default();
    assert!(menu.spectators.public && !menu.spectators.private);
    for public in [false, true] {
        menu.screen = Screen::Form {
            public,
            focus: FormFocus::Name,
        };
        for key in [DOWN, SHOT, DOWN, RIGHT, SHOT] {
            assert_eq!(press(&mut menu, key), None);
        }
        assert_eq!(
            menu.screen,
            if public {
                Screen::Directory
            } else {
                Screen::Main(1)
            }
        );
        assert!(menu.spectators.private);
        assert_eq!(menu.spectators.public, !public);
    }
}

#[test]
fn only_public_text_can_reach_the_host_action() {
    for public in [true, false] {
        let mut menu = Menu {
            screen: Screen::Form {
                public,
                focus: FormFocus::Name,
            },
            ..Default::default()
        };
        press(&mut menu, SHOT);
        menu.editor.as_mut().unwrap().insert("ZxC room");
        menu.edited(Event::Cancel);
        assert!(menu.form_text(public).is_empty());
        press(&mut menu, SHOT);
        menu.editor.as_mut().unwrap().insert("Case 02");
        menu.edited(Event::Accept);
        assert_eq!(menu.form_text(public), "Case 02");
        assert_eq!(menu.input(SHOT).1, None);
        assert_eq!(
            press(&mut menu, SHOT),
            public.then(|| LobbyAction::Host("Case 02".into()))
        );
        if !public {
            assert!(menu.notice.is_some());
        }
    }
}

#[test]
fn refresh_does_not_replace_the_browser_or_dispatch_a_stale_join() {
    let mut menu = Menu {
        screen: Screen::Directory,
        ..Default::default()
    };
    let now = Instant::now();
    let row = RoomSummary {
        id: 88,
        title: "Match".into(),
        version: "1.10c".into(),
        blocked: None,
    };
    menu.reply(
        &LobbyAction::Browse,
        LobbyReply::Rooms(vec![row.clone()]),
        now,
    );
    assert_eq!(menu.due(now), None);
    assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Join(88)));
    let later = now + Duration::from_secs(7);
    assert_eq!(menu.due(later), Some(LobbyAction::Browse));
    menu.reply(&LobbyAction::Browse, LobbyReply::Waiting, later);
    assert_eq!(menu.screen, Screen::Directory);
    assert_eq!(press(&mut menu, SHOT), None);
    menu.reply(
        &LobbyAction::Poll,
        LobbyReply::Rooms(vec![RoomSummary { id: 90, ..row }]),
        later,
    );
    assert!(menu.notice.is_some());
    assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Browse));
}

#[test]
fn failed_refresh_cannot_join_old_rows_and_failed_host_schedules_reload() {
    let now = Instant::now();
    let mut menu = Menu {
        screen: Screen::Directory,
        ..Default::default()
    };
    let row = RoomSummary {
        id: 1,
        title: "Test".into(),
        version: "1.10c".into(),
        blocked: None,
    };
    menu.reply(&LobbyAction::Browse, LobbyReply::Rooms(vec![row]), now);
    menu.reply(&LobbyAction::Browse, LobbyReply::Failed, now);
    assert!(menu.directory.rows.is_empty());
    assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Browse));
    menu.screen = Screen::Form {
        public: true,
        focus: FormFocus::Submit,
    };
    menu.reply(&LobbyAction::Host("Room".into()), LobbyReply::Failed, now);
    press(&mut menu, CHARGE);
    assert_eq!(menu.due(now), Some(LobbyAction::Browse));
}

#[test]
fn waiting_is_throttled_cancelable_and_ready_clears_the_page() {
    let mut menu = Menu {
        screen: Screen::Main(2),
        ..Default::default()
    };
    let now = Instant::now();
    assert_eq!(press(&mut menu, SHOT), Some(LobbyAction::Queue));
    menu.reply(&LobbyAction::Queue, LobbyReply::Waiting, now);
    assert_eq!(menu.due(now), None);
    assert_eq!(menu.due(now + POLL_INTERVAL), Some(LobbyAction::Poll));
    assert_eq!(press(&mut menu, BOMB), Some(LobbyAction::Cancel));
    menu.reply(&LobbyAction::Cancel, LobbyReply::Failed, now);
    assert!(menu.pending.is_some());
    menu.reply(&LobbyAction::Cancel, LobbyReply::Idle, now);
    assert_eq!(menu.due(now + POLL_INTERVAL), None);
    assert_eq!(menu.screen, Screen::Main(2));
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
    assert!(menu.page().is_none());
}
