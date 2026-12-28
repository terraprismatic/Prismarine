//! Map focused client clicks into the same 4:3 inner view as the panel renderer.
use super::{Directory, LobbyAction, Menu, Pending, SHOT, Screen, directory::VISIBLE};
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

impl Directory {
    fn click(&mut self, x: i32, y: i32) -> bool {
        let n = self.rows.len();
        let target = match (x, y) {
            (48..191, 390..420) => n,
            (201..295, 390..420) => n + 1,
            (45..584, 169..337) => {
                let row = self.top + (y as usize - 169) / 28;
                if row >= n {
                    return false;
                }
                row
            }
            (584..603, 169..337) if n > VISIBLE => {
                self.top = (y as usize - 169) * (n - VISIBLE) / 167;
                self.cursor = self.cursor.clamp(self.top, self.top + VISIBLE - 1);
                return false;
            }
            _ => return false,
        };
        self.moved = true;
        let activate = target >= n || target == self.cursor;
        self.cursor = target;
        activate
    }
}

impl Menu {
    pub(super) fn click(&mut self, x: i32, y: i32) -> Option<LobbyAction> {
        if let Some((op, _)) = self.pending
            && op != Pending::Browse
        {
            return ((140..238).contains(&x) && (264..294).contains(&y))
                .then_some(LobbyAction::Cancel);
        }
        if self.editor.is_some() {
            return None;
        }
        match self.screen {
            Screen::Directory => {
                self.notice = None;
                if self.directory.click(x, y) {
                    self.directory_input(SHOT)
                } else {
                    None
                }
            }
            Screen::Form { public, .. } => match (x, y) {
                (112..528, 232..272) => {
                    self.notice = None;
                    self.form_input(public, false, SHOT)
                }
                (112..251, 337..367) => self.form_input(public, true, SHOT),
                _ => None,
            },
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
        assert!(!list.click(100, 215));
        assert_eq!(list.cursor, 1);
        assert!(list.click(100, 215));
        assert!(!list.click(590, 336));
        assert_eq!(list.top, list.rows.len() - VISIBLE);
        assert!(list.click(66, 400));
        assert_eq!(list.cursor, list.rows.len());
    }
}
