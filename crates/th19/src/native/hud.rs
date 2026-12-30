//! Draw in the game's own text pass, including in exclusive fullscreen.
//! Only live trial ticks update the counters; playback hides the live diagnostics.
pub(super) mod panel;
mod surface;

use super::{LocalMemory, lab_base};
use crate::{layout::CallSite, observe::GameMemory, probe::report};
use serde_json::json;
use std::cell::RefCell;
use std::{cell::Cell, ffi::c_void, io::Write};

// v1.10c text ABI identified with the help of Junowen's th19 bindings.
pub(super) const TEXT_PASS: CallSite = CallSite {
    name: "text_pass",
    rva: 0xe6ef8,
    instruction: [0xe8, 0x63, 0xfc, 0xff, 0xff],
    target: 0xe6b60,
    target_prefix: &[0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf8],
};
pub(super) const TEXT_LINE: CallSite = CallSite {
    name: "text_line",
    rva: 0xe6b99,
    instruction: [0xe8, 0xb2, 0xec, 0xff, 0xff],
    target: 0xe5850,
    target_prefix: &[0x53, 0x8b, 0xdc, 0x83, 0xec, 0x08],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Line {
    message: [u8; 256],
    position: [f32; 3],
    argb: u32,
    scale: [f32; 2],
    reserved: [u32; 3],
    font: u32,
    shadow: u32,
    layer: u32,
    hidden: u32,
    align: [u32; 2],
}
const _: () = assert!(size_of::<Line>() == 0x13c);

#[derive(Clone, Copy, Default)]
struct Status {
    playback: bool,
    selection: Option<(crate::bridge::Selection, bool)>,
    player: usize,
    delay: u8,
    inputs: [u32; 2],
    ticks: usize,
    peak: usize,
    previous: usize,
}

impl Status {
    fn advance(&mut self, depth: usize, inputs: [u32; 2]) {
        self.inputs = inputs;
        self.ticks += 1;
        self.peak = self.peak.max(depth);
        if self.ticks.is_multiple_of(60) {
            self.previous = self.peak;
            self.peak = 0;
        }
    }

    fn line(self, width: u32, height: u32) -> Line {
        let (cue, argb) = match self.ticks {
            0 => ("WAIT   ", 0xffffd080),
            1..=90 => ("GO!   ", 0xff88ffbb),
            _ => ("", 0xfff0f6ff),
        };
        let mut line = Line {
            message: [0; 256],
            position: [(width / 80) as f32, (height * 47 / 48) as f32, 0.],
            argb,
            scale: [1.; 2],
            reserved: [0; 3],
            font: 1,
            shadow: 1,
            layer: 0,
            hidden: 0,
            align: [1; 2],
        };
        if self.playback {
            line.argb = 0xfff6f9f2;
            line.message[..6].copy_from_slice(b"Replay");
            return line;
        }
        let rollback = if self.ticks < 60 {
            self.peak
        } else {
            self.previous
        };
        let mut text = &mut line.message[..255];
        if let Some((state, enabled)) = self.selection {
            let i = self.player - 1;
            let pick = state.picks[i];
            let name = crate::bridge::Pick::CHARACTERS[pick.character as usize];
            let hint = if !enabled {
                "WAIT"
            } else if state.ready[i] {
                "READY   Bomb to undo"
            } else {
                "Arrows   Focus + L/R cards   Shot ready"
            };
            let _ = write!(
                text,
                "P{}   {name}   Card {}   {hint}",
                self.player,
                pick.card + 1
            );
            return line;
        }
        let _ = write!(
            text,
            "{cue}P{}   DELAY {}   ROLLBACK {rollback}",
            self.player, self.delay
        );
        if WARNING.with_borrow(|w| {
            if let Some(msg) = w {
                let _ = write!(text, "   {msg}");
                true
            } else {
                false
            }
        }) {
            line.argb = 0xffff8866;
            return line;
        }
        if self.ticks > 0 {
            // These are the masks adopted for gameplay (including prediction).
            // Show both even when the local seat is P2 or the round is frozen.
            for (side, input) in self.inputs.into_iter().enumerate() {
                let _ = write!(text, "   {}:", side + 1);
                if input == 0 {
                    let _ = text.write_all(b"-");
                }
                for (bit, name) in b"SCBFUDLR".iter().enumerate() {
                    if input & (1 << bit) != 0 {
                        let _ = text.write_all(&[*name]);
                    }
                }
            }
        }
        line
    }
}

fn overlay_line(text: &str, row: usize, width: u32, height: u32) -> Line {
    let mut message = [0; 256];
    // TH19's font uses native byte strings. Keep remote titles printable,
    // NUL-terminated, and free of format directives at the native boundary.
    for (out, ch) in message[..56].iter_mut().zip(text.chars()) {
        *out = match ch {
            ' '..='~' if ch != '%' => ch as u8,
            _ => b'?',
        };
    }
    Line {
        message,
        position: [
            (width / 24) as f32,
            height as f32 * (0.10 + row as f32 * 0.045),
            0.,
        ],
        argb: if text.starts_with("> ") {
            0xff88ffbb
        } else {
            0xfff0f6ff
        },
        scale: [1.; 2],
        reserved: [0; 3],
        font: 1,
        shadow: 1,
        layer: 0,
        hidden: 0,
        align: [1; 2],
    }
}

thread_local! {
    static LOBBY: Cell<bool> = const { Cell::new(false) };
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
    static REVISION: Cell<u64> = const { Cell::new(0) };
    static TITLE: Cell<Option<bool>> = const { Cell::new(None) };
    static OVERLAY: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static WARNING: RefCell<Option<String>> = const {RefCell::new(None)};
    static STATUS: Cell<Option<Status>> = const { Cell::new(None) };
    static PLAYBACK: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn overlay(lines: Vec<String>) {
    OVERLAY.set(lines);
}

/// Mark this session once, before selection/start; both preserve playback mode.
pub(super) fn playback() {
    PLAYBACK.set(true);
    let mut panel = panel::Panel::default();
    panel.fill([0, 0, 640, 480], 0xff061d16);
    panel.fill([238, 259, 164, 1], 0xffffdb7c);
    page(Some(Page {
        panel: Some(panel),
        text: vec![AtlasText {
            text: "Loading Replay".into(),
            rect: [243, 240, 154, 20],
            color: 0xfff6f9f2,
        }],
        ..Page::default()
    }));
    WARNING.set(None);
    OVERLAY.set(Vec::new());
    STATUS.set(Some(Status {
        playback: true,
        ..Status::default()
    }));
}

pub(crate) fn playback_started() {
    page(None);
}

pub(super) fn select(seat: usize, state: crate::bridge::Selection, enabled: bool) {
    STATUS.set(Some(Status {
        playback: PLAYBACK.get(),
        player: seat + 1,
        selection: Some((state, enabled)),
        ..Status::default()
    }));
}

pub(crate) fn warn(index: usize, reason: &str) {
    WARNING.with_borrow_mut(|warning| {
        if warning.is_none() {
            report(json!({"event":"desync","update":index,"reason":reason}));
            *warning = Some(format!(
                "DESYNC @{index}  {}",
                reason.split_whitespace().next().unwrap_or("world")
            ));
        }
    })
}

pub(crate) fn start(seat: usize, delay: u8) {
    WARNING.set(None);
    STATUS.set(Some(Status {
        playback: PLAYBACK.get(),
        player: seat + 1,
        delay,
        ..Status::default()
    }));
}

pub(crate) fn advance(depth: usize, inputs: [u32; 2]) {
    if let Some(mut status) = STATUS.get() {
        status.advance(depth, inputs);
        STATUS.set(Some(status));
    }
}

type TextPass = unsafe extern "thiscall" fn(*mut c_void, u32) -> u32;
type TextLine = unsafe extern "thiscall" fn(*mut c_void, *mut Line) -> u32;

// Junowen identifies these as the VS matchup selector sprites. Only hide
// them during our own visit to the native selection screen.
pub(super) const MENU_OBJECT: CallSite = CallSite {
    name: "menu_object",
    rva: 0xcc6cc,
    instruction: [0xe8, 0x1f, 0x8a, 0xff, 0xff],
    target: 0xc50f0,
    target_prefix: &[0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf8],
};

pub(super) unsafe extern "thiscall" fn menu_object(renderer: *mut c_void, obj: *const c_void) {
    if LOBBY.get() && !obj.is_null() {
        // SAFETY: the verified v1.10c object renderer receives an ANM object.
        let id = unsafe { obj.byte_add(0x28).cast::<u32>().read_unaligned() };
        if (0xb4..=0xc0).contains(&id) {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| report(json!({"event":"matchup_hidden","id":id})));
            return;
        }
    }
    type Render = unsafe extern "thiscall" fn(*mut c_void, *const c_void);
    // SAFETY: startup verified the call and target; forward both arguments.
    unsafe { std::mem::transmute::<usize, Render>(lab_base() + MENU_OBJECT.target)(renderer, obj) };
}

pub(super) fn lobby(active: bool) {
    if active {
        PLAYBACK.set(false);
        STATUS.set(None);
    }
    LOBBY.set(active);
}

const ACTIVE: u32 = 0xff57ffdb;
const IDLE: u32 = 0xff809490;

#[derive(Default)]
pub(super) struct Page {
    pub choices: &'static [&'static str],
    pub selected: usize,
    pub panel: Option<panel::Panel>,
    pub text: Vec<AtlasText>,
}

pub(super) fn page(page: Option<Page>) {
    if !page.as_ref().is_some_and(|p| p.panel.is_some()) {
        surface::clear();
    }
    REVISION.set(REVISION.get().wrapping_add(1));
    PAGE.set(page);
}

fn lobby_line(text: &str, y: f32, argb: u32, width: u32, height: u32) -> Line {
    let mut line = overlay_line(text, 0, width, height);
    line.position = [width as f32 / 2., height as f32 * y / 960., 0.];
    line.align = [0, 0];
    line.font = 7;
    line.shadow = 0;
    line.argb = argb;
    line
}

/// Native atlas label in the same 640x480 coordinates as panel hit targets.
pub(super) struct AtlasText {
    pub text: String,
    pub rect: [i32; 4],
    pub color: u32,
}

impl AtlasText {
    fn line(&self, width: u32, height: u32) -> Line {
        let [x, y, w, size] = self.rect;
        let mut line = overlay_line(&self.text, 0, width, height);
        let count = self.text.chars().take(56).count().max(1) as f32;
        // TH19 scales font 1 with the inner viewport itself; only positions
        // are device pixels. Allow six logical pixels per ASCII cell at 1x.
        let scale = size as f32 / 11.;
        line.scale = [scale.min(w as f32 / (count * 6.)), scale];
        line.position = [
            x as f32 * width as f32 / 640.,
            (y as f32 - size as f32 / 2.) * height as f32 / 480.,
            0.,
        ];
        line.argb = self.color;
        line
    }
}

impl Page {
    fn draw(&self, base: usize, width: u32, height: u32, draw: &impl Fn(&mut Line)) {
        let label = |text: &str, y: f32, color: u32| {
            let mut line = lobby_line(text, y, color, width, height);
            let mut outline = line;
            outline.font = 9;
            outline.argb = 0xff000000;
            draw(&mut outline);
            draw(&mut line);
        };
        label("Prismarine", 112., 0xffffffff);
        for (index, text) in self.choices.iter().enumerate() {
            let y = 480. + (index as f32 - (self.choices.len() as f32 - 1.) / 2.) * 56.;
            label(text, y, if self.selected == index { ACTIVE } else { IDLE });
        }
        if let Some(panel) = &self.panel
            && !surface::draw(base, width, height, REVISION.get(), || {
                panel.paint(width, height)
            })
        {
            panel.fallback(width, height, draw);
        }
        for text in &self.text {
            draw(&mut text.line(width, height));
        }
    }
}

pub(super) fn title(selected: Option<bool>) {
    TITLE.set(selected);
}

fn inner_size(base: usize) -> Option<(u32, u32)> {
    let mut size = [0; 8];
    if !LocalMemory.read(base + 0x22ee90, &mut size) {
        return None;
    }
    let width = u32::from_le_bytes(size[..4].try_into().unwrap());
    let height = u32::from_le_bytes(size[4..].try_into().unwrap());
    ((1..=16384).contains(&width) && (1..=16384).contains(&height)).then_some((width, height))
}

// As in Junowen, make space above the fourth stock label, not in
// TH19's action table. Only modify a temporary copy of each text record.
fn shift_title(line: &mut Line, selected: bool, width: u32, height: u32) -> bool {
    let online = line.message.starts_with(b"Online VS Mode\0");
    if online || line.message.starts_with(b"Story Mode\0") || line.message.starts_with(b"VS Mode\0")
    {
        line.position[1] -= (height * 50 / 960) as f32;
    }
    // TH19 dispatches VS behind the virtual row. Keep both stock labels
    // idle throughout the decide animation, including the cursor swap.
    if selected && (online || line.message.starts_with(b"VS Mode\0")) {
        line.position[0] = (width * 64 / 1280) as f32;
        line.position[1] = (height * if online { 550 } else { 500 } / 960) as f32;
        line.argb = if line.font == 9 {
            0xff404040
        } else {
            0xff808060
        };
    }
    online && line.font == 7
}

pub(super) unsafe extern "thiscall" fn title_line(renderer: *mut c_void, line: *mut Line) -> u32 {
    let base = lab_base();
    // SAFETY: verified TEXT_LINE ABI; the original consumes the record synchronously.
    let original = unsafe { std::mem::transmute::<usize, TextLine>(base + TEXT_LINE.target) };
    let Some(selected) = TITLE.get() else {
        return unsafe { original(renderer, line) };
    };
    let Some((width, height)) = inner_size(base) else {
        return unsafe { original(renderer, line) };
    };
    // SAFETY: stock text pass supplies a complete Line for this call.
    let mut stock = unsafe { line.read_unaligned() };
    if shift_title(&mut stock, selected, width, height) {
        let mut row = overlay_line("Prismarine", 0, width, height);
        row.position = [(width * 64 / 1280) as f32, (height * 600 / 960) as f32, 0.];
        row.shadow = 0;
        for (font, active, idle) in [(9, 0xff000000, 0xff404040), (7, ACTIVE, IDLE)] {
            row.font = font;
            row.argb = if selected { active } else { idle };
            unsafe { original(renderer, &mut row) };
        }
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| report(json!({"event":"title_draw","width":width,"height":height})));
    }
    unsafe { original(renderer, &mut stock) }
}

pub(super) unsafe extern "thiscall" fn draw(renderer: *mut c_void, layer: u32) -> u32 {
    let base = lab_base();
    // SAFETY: Both calls and function entries were verified at startup.
    // Forward the renderer, layer and original return value unchanged.
    let result =
        unsafe { std::mem::transmute::<usize, TextPass>(base + TEXT_PASS.target)(renderer, layer) };
    let status = STATUS.get();
    if status.is_some()
        || PAGE.with_borrow(Option::is_some)
        || OVERLAY.with_borrow(|lines| !lines.is_empty())
    {
        // Inner render size excludes the letterbox bars. TH19 handles the
        // viewport offset when drawing its own text.
        let Some((width, height)) = inner_size(base) else {
            return result;
        };
        // SAFETY: Startup verified TEXT_LINE. The stock renderer consumes
        // the NUL-terminated record synchronously with the pass's this pointer.
        let draw_line = |line: &mut Line| unsafe {
            std::mem::transmute::<usize, TextLine>(base + TEXT_LINE.target)(renderer, line);
        };
        if !PLAYBACK.get() {
            OVERLAY.with_borrow(|lines| {
                for (row, text) in lines.iter().take(16).enumerate() {
                    draw_line(&mut overlay_line(text, row, width, height));
                }
            });
        }
        PAGE.with_borrow(|page| {
            if let Some(page) = page {
                page.draw(base, width, height, &draw_line);
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| {
                    report(json!({"event":"lobby_draw","width":width,"height":height}))
                });
            }
        });
        if let Some(status) = status {
            draw_line(&mut status.line(width, height));
            if status.ticks == 1 {
                report(json!({"event":"trial_display","width":width,"height":height}));
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submenu_is_centered_at_both_display_sizes() {
        for (w, h) in [(640, 480), (1280, 960)] {
            for choices in [&["Play", "Replay"][..], &["Public", "Private", "Quick"][..]] {
                let page = Page {
                    choices,
                    ..Page::default()
                };
                let lines = RefCell::new(Vec::new());
                page.draw(0, w, h, &|line| {
                    if line.font == 7 {
                        lines.borrow_mut().push(*line);
                    }
                });
                let lines = lines.into_inner();
                assert_eq!(lines[0].position[1], h as f32 * 112. / 960.);
                assert!(
                    lines
                        .iter()
                        .all(|l| l.align == [0, 0] && l.position[0] == w as f32 / 2.)
                );
                assert_eq!(lines[1].argb, ACTIVE);
                assert_eq!(lines[2].argb, IDLE);
                assert_eq!(
                    lines[1].position[1] + lines[choices.len()].position[1],
                    h as f32
                );
            }
        }
    }

    #[test]
    fn virtual_selection_masks_the_underlying_vs_decision() {
        for (label, y) in [("VS Mode", 250.), ("Online VS Mode", 275.)] {
            let mut line = overlay_line(label, 0, 640, 480);
            line.font = 7;
            line.position = [40., 300., 0.];
            line.argb = 0xffffffff;
            shift_title(&mut line, true, 640, 480);
            assert_eq!(line.position, [32., y, 0.]);
            assert_eq!(line.argb, 0xff808060);
        }
    }

    #[test]
    fn virtual_row_shifts_only_the_three_preceding_labels() {
        for (width, height) in [(640, 480), (1280, 960)] {
            for label in ["Story Mode", "VS Mode", "Online VS Mode", "Other"] {
                let mut line = overlay_line(label, 0, width, height);
                line.font = 7;
                line.position[1] = (height * 600 / 960) as f32;
                assert_eq!(
                    shift_title(&mut line, false, width, height),
                    label == "Online VS Mode"
                );
                let y = if label == "Other" { 600 } else { 550 };
                assert_eq!(line.position[1], (height * y / 960) as f32);
            }
        }
    }

    #[test]
    fn overlay_text_is_bounded_and_safe_for_native_text() {
        let line = overlay_line(&format!("> %n\0雪{}", "a".repeat(300)), 0, 640, 480);
        assert!(line.message.starts_with(b"> ?n??"));
        assert!(line.message[6..56].iter().all(|&byte| byte == b'a'));
        assert!(line.message[56..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn playback_survives_selection_and_start_without_prompts_or_debug_text() {
        playback();
        select(
            0,
            crate::bridge::Selection {
                picks: crate::bridge::Pick::DEFAULTS,
                ready: [false; 2],
            },
            true,
        );
        assert!(
            STATUS
                .get()
                .unwrap()
                .line(640, 480)
                .message
                .starts_with(b"Replay\0")
        );
        start(1, 3);
        advance(9, [255; 2]);
        let line = STATUS.get().unwrap().line(640, 480);
        assert_eq!(&line.message[..7], b"Replay\0");
        assert!(line.message[7..].iter().all(|&b| b == 0));
        lobby(true);
        assert!(!PLAYBACK.get());
        assert!(STATUS.get().is_none());
        lobby(false);
    }

    #[test]
    fn atlas_labels_scale_fit_columns_and_sanitize_native_strings() {
        let text = AtlasText {
            text: "ABCDEFGHIJKLMNOPQRSTUVWX%n\0".into(),
            rect: [38, 158, 174, 15],
            color: ACTIVE,
        };
        let small = text.line(640, 480);
        let large = text.line(1280, 960);
        assert_eq!(small.font, 1);
        assert_eq!(small.align, [1; 2]);
        assert!(small.message.starts_with(b"ABCDEFGHIJKLMNOPQRSTUVWX?n?\0"));
        assert!(small.scale[0] * 27. * 6. <= 174.);
        assert_eq!(large.scale, small.scale);
        assert_eq!(large.position, small.position.map(|v| v * 2.));
    }

    #[test]
    fn start_cue_and_peak_follow_live_ticks_only() {
        let mut status = Status {
            player: 2,
            delay: 3,
            ..Status::default()
        };
        let line = |s: Status| s.line(640, 480).message;
        assert!(line(status).starts_with(b"WAIT   P2"));
        status.advance(7, [144, 9]);
        assert!(line(status).starts_with(b"GO!   P2   DELAY 3   ROLLBACK 7   1:UR   2:SF\0"));
        for _ in 1..91 {
            status.advance(0, [0; 2]);
        }
        assert!(line(status).starts_with(b"P2   DELAY 3   ROLLBACK 7   1:-   2:-\0"));
        for _ in 91..120 {
            status.advance(0, [0; 2]);
        }
        assert!(line(status).starts_with(b"P2   DELAY 3   ROLLBACK 0   1:-   2:-\0"));
    }
}
