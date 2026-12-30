//! Map focused client clicks into the same 4:3 inner view as the panel renderer.
use super::{
    Directory, FormFocus, LobbyAction, Menu, Pending, SHOT, Screen, directory::VISIBLE, view,
};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Input::KeyboardAndMouse::GetAsyncKeyState,
        WindowsAndMessaging::{
            GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId,
        },
    },
};

#[derive(Default)]
pub(super) struct Pointer {
    down: Option<bool>,
}

fn map(x: i32, y: i32, width: i32, height: i32) -> Option<(i32, i32)> {
    if !(4..=32768).contains(&width) || !(3..=32768).contains(&height) {
        return None;
    }
    let w = width.min(height * 4 / 3);
    let h = height.min(width * 3 / 4);
    let x = x - (width - w) / 2;
    let y = y - (height - h) / 2;
    ((0..w).contains(&x) && (0..h).contains(&y)).then(|| (x * 640 / w, y * 480 / h))
}

impl Pointer {
    pub fn poll(&mut self) -> Option<(i32, i32)> {
        // SAFETY: read a click only for our focused window, with writable outputs.
        unsafe {
            let window = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pid != std::process::id() {
                self.down = None;
                return None;
            }
            let down = GetAsyncKeyState(1) < 0;
            if self.down.replace(down) != Some(false) || !down {
                return None;
            }
            let mut pos = POINT::default();
            let mut client = RECT::default();
            GetClientRect(window, &mut client).ok()?;
            GetCursorPos(&mut pos).ok()?;
            if !ScreenToClient(window, &mut pos).as_bool() || GetForegroundWindow() != window {
                return None;
            }
            map(pos.x, pos.y, client.right, client.bottom)
        }
    }
}

fn hit([left, top, w, h]: view::Rect, x: i32, y: i32) -> bool {
    (left..left + w).contains(&x) && (top..top + h).contains(&y)
}

impl Directory {
    fn click(&mut self, x: i32, y: i32) -> bool {
        let n = self.rows.len();
        let target = if hit(view::CREATE, x, y) {
            n
        } else if hit(view::REFRESH, x, y) {
            n + 1
        } else if hit(view::ROWS, x, y) {
            let row = self.top + ((y - view::ROWS[1]) / view::ROW_HEIGHT) as usize;
            if row >= n {
                return false;
            }
            row
        } else if n > VISIBLE && hit(view::TRACK, x, y) {
            let span = (view::TRACK[3] - 1) as usize;
            self.top = ((y - view::TRACK[1]) as usize * (n - VISIBLE) + span / 2) / span;
            self.focus(self.cursor.clamp(self.top, self.top + VISIBLE - 1));
            return false;
        } else {
            return false;
        };
        let activate = target >= n || target == self.cursor;
        self.focus(target);
        activate
    }
}

impl Menu {
    pub(super) fn click(&mut self, x: i32, y: i32) -> Option<LobbyAction> {
        if let Some((op, _)) = self.pending
            && op != Pending::Browse
        {
            return hit(view::CANCEL, x, y).then_some(LobbyAction::Cancel);
        }
        if self.editor.is_some() {
            return None;
        }
        match self.screen {
            Screen::Home(_) => {
                if hit([180, 212, 280, 28], x, y) {
                    self.screen = Screen::Main(0);
                } else if hit([180, 240, 280, 28], x, y) {
                    self.notice = None;
                    self.screen = Screen::Replays;
                    return Some(LobbyAction::Replays);
                }
                None
            }
            Screen::Replays => {
                if self.replays.click(x, y) {
                    self.notice = None;
                    self.replay_input(SHOT)
                } else {
                    None
                }
            }
            Screen::Directory => {
                self.notice = None;
                if self.directory.click(x, y) {
                    self.directory_input(SHOT)
                } else {
                    None
                }
            }
            Screen::Form { public, .. } => {
                let (_, focus) = [
                    (view::FIELD, FormFocus::Name),
                    (view::SPECTATORS, FormFocus::Spectators),
                    (view::SUBMIT, FormFocus::Submit),
                    (view::BACK, FormFocus::Back),
                ]
                .into_iter()
                .find(|(rect, _)| hit(*rect, x, y))?;
                self.notice = None;
                self.screen = Screen::Form { public, focus };
                self.form_input(public, focus, SHOT)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_letterboxes_and_scales_to_logical_rows() {
        for (width, height, x, y) in [
            (640, 480, 54, 183),
            (1280, 960, 108, 366),
            (1920, 1080, 362, 412),
        ] {
            assert_eq!(map(x, y, width, height), Some((54, 183)));
        }
        assert_eq!(map(0, 180, 1920, 1080), None);
        assert_eq!(map(25, 30, 640, 720), None);
        assert_eq!(map(640, 180, 640, 480), None);
    }
    #[test]
    fn select_before_join_and_scroll_by_track() {
        let mut list = Directory::default();
        list.preview(std::time::Instant::now());
        assert!(!list.click(107, 188));
        assert_eq!(list.cursor, 1);
        assert!(list.click(107, 188));
        assert!(!list.click(107, 371));
        assert_eq!(list.cursor, 8);
        assert!(!list.click(107, 372));
        assert!(!list.click(538, 351));
        assert_eq!(list.top, list.rows.len() - VISIBLE);
        assert!(!list.click(107, 371));
        assert_eq!(list.cursor, 9);
        assert!(list.click(120, 412));
        assert_eq!(list.cursor, list.rows.len());
        assert!(list.click(230, 412));
        assert_eq!(list.cursor, list.rows.len() + 1);
        list.navigate(super::super::UP);
        assert_eq!(list.cursor, 9);
    }

    #[test]
    fn form_clicks_toggle_only_the_target_and_back_exits() {
        let mut menu = Menu {
            screen: Screen::Form {
                public: false,
                focus: FormFocus::Name,
            },
            ..Menu::default()
        };
        assert_eq!(menu.click(180, 282), None);
        assert!(menu.spectators.private);
        assert_eq!(menu.click(320, 334), None);
        assert_eq!(menu.screen, Screen::Main(1));
    }
}
