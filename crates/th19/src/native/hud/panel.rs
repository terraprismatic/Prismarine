//! Room UI uses a proportional Windows font, not TH19's fixed glyph atlas.
//! Coordinates are in the 640x480 inner view; rasterize at the actual resolution.
use windows::{
    Win32::{
        Foundation::{COLORREF, RECT, SIZE},
        Graphics::Gdi::*,
    },
    core::w,
};

#[derive(Default)]
pub(crate) struct Panel {
    fills: Vec<([i32; 4], u32)>,
    labels: Vec<Label>,
    cursor: Option<(i32, i32, u32)>,
}

struct Label {
    x: i32,
    y: i32,
    width: i32,
    size: i32,
    color: u32,
    text: String,
    caret: Option<usize>,
    heading: bool,
}

impl Panel {
    pub(crate) fn fill(&mut self, area: [i32; 4], argb: u32) {
        self.fills.push((area, argb));
    }

    pub(crate) fn diamond(&mut self, x: i32, y: i32, color: u32) {
        self.cursor = Some((x, y, color));
    }

    pub(crate) fn heading(&mut self, x: i32, y: i32, width: i32, color: u32, title: &str) {
        self.labels.push(Label {
            x,
            y,
            width,
            size: 17,
            color,
            text: title.to_ascii_uppercase(),
            caret: None,
            heading: true,
        });
    }

    pub(crate) fn text(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        size: i32,
        color: u32,
        text: impl Into<String>,
    ) {
        self.labels.push(Label {
            x,
            y,
            width,
            size,
            color,
            text: text.into(),
            caret: None,
            heading: false,
        });
    }

    pub(crate) fn field(&mut self, x: i32, y: i32, width: i32, text: &str, caret: Option<usize>) {
        self.labels.push(Label {
            x,
            y,
            width,
            size: 13,
            color: 0xffffffff,
            text: text.into(),
            caret,
            heading: false,
        });
    }

    pub(crate) fn paint(&self, width: u32, height: u32) -> Option<Vec<u32>> {
        let mut pixels = vec![0; (width * height) as usize];
        let scale_x = |x: i32| (x * width as i32 + 320) / 640;
        let scale_y = |y: i32| (y * height as i32 + 240) / 480;
        let stride = width as usize;
        for &([x, y, w, h], color) in &self.fills {
            let left = scale_x(x).clamp(0, width as i32) as usize;
            let right = scale_x(x + w).clamp(left as i32, width as i32) as usize;
            for row in scale_y(y).max(0)..scale_y(y + h).min(height as i32) {
                let start = row as usize * stride;
                let target = &mut pixels[start + left..start + right];
                if color >> 24 == 255 || target.iter().all(|&v| v == 0) {
                    target.fill(over(0, color, color >> 24));
                } else {
                    for dst in target {
                        *dst = over(*dst, color, color >> 24);
                    }
                }
            }
        }
        // Rasterize the rotated 6px square at output resolution, not as a scaled sprite.
        if let Some((x, y, color)) = self.cursor {
            let radius = 3.0 * std::f32::consts::SQRT_2 * height as f32 / 480.0;
            let (cx, cy) = (scale_x(x), scale_y(y));
            let r = radius.ceil() as i32;
            for py in (cy - r).max(0)..(cy + r).min(height as i32) {
                for px in (cx - r).max(0)..(cx + r).min(width as i32) {
                    let d = ((px - cx) as f32 + 0.5).abs() + ((py - cy) as f32 + 0.5).abs();
                    let coverage = (radius + 0.5 - d).clamp(0.0, 1.0);
                    let dst = &mut pixels[py as usize * stride + px as usize];
                    *dst = over(*dst, color, (coverage * 255.0) as u32);
                }
            }
        }
        // GDI ignores the high byte of a 32-bit DIB. Draw white on black in a
        // reusable scratch row and use its grayscale coverage, not DIB alpha.
        let mask = Mask::new(width as i32, scale_y(40))?;
        for label in &self.labels {
            let x = scale_x(label.x);
            let h = scale_y(label.size + 8);
            let top = scale_y(label.y) - h / 2;
            let w = scale_x(label.width).min(width as i32 - x);
            if x < 0 || w <= 0 || top < 0 || top + h > height as i32 || h > mask.height {
                return None;
            }
            let caret = mask.write(label, w, h, scale_y(label.size))?;
            // SAFETY: GDI has flushed the selected DIB; rows are top-down and
            // contain exactly `stride` 32-bit samples. No reference survives a draw.
            let samples = unsafe { std::slice::from_raw_parts(mask.bits, h as usize * stride) };
            for y in 0..h as usize {
                let start = (top as usize + y) * stride + x as usize;
                for (i, dst) in pixels[start..start + w as usize].iter_mut().enumerate() {
                    let coverage = samples[y * stride + i] & 255;
                    if coverage != 0 {
                        *dst = over(*dst, label.color, coverage);
                    }
                    if let Some(cx) = caret
                        && (cx..cx + scale_x(2)).contains(&(i as i32))
                        && (h / 8..h * 7 / 8).contains(&(y as i32))
                    {
                        *dst = 0xffffdb7c;
                    }
                }
            }
        }
        Some(pixels)
    }

    // Keep controls readable if an unusual render target rejects the custom surface.
    pub(super) fn fallback(&self, width: u32, height: u32, draw: &impl Fn(&mut super::Line)) {
        for label in &self.labels {
            let mut text = label.text.clone();
            if let Some(caret) = label.caret {
                text.insert(caret, '|');
            }
            let mut line = super::overlay_line(&text, 0, width, height);
            line.position = [
                width as f32 * label.x as f32 / 640.,
                height as f32 * (label.y - 5) as f32 / 480.,
                0.,
            ];
            line.argb = label.color;
            draw(&mut line);
        }
    }
}

// Source-over onto a premultiplied ARGB destination. Text supplies its own coverage.
fn over(dst: u32, src: u32, alpha: u32) -> u32 {
    let mix = |shift: u32| {
        (((src >> shift) & 255) * alpha + ((dst >> shift) & 255) * (255 - alpha) + 127) / 255
    };
    let a = alpha + ((dst >> 24) * (255 - alpha) + 127) / 255;
    (a << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

struct Mask {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    height: i32,
    width: i32,
}

impl Drop for Mask {
    fn drop(&mut self) {
        // SAFETY: deleting the private memory DC first deselects its bitmap.
        unsafe {
            let _ = DeleteDC(self.dc);
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
        }
    }
}

impl Mask {
    fn new(width: i32, height: i32) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the bitmap and its memory are owned by this object alone.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut mask = Self {
                dc,
                bitmap: HBITMAP::default(),
                bits: std::ptr::null_mut(),
                height,
                width,
            };
            let mut bits = std::ptr::null_mut();
            mask.bitmap =
                CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            if bits.is_null() || SelectObject(dc, mask.bitmap.into()).is_invalid() {
                return None;
            }
            mask.bits = bits.cast();
            SetTextColor(dc, COLORREF(0xffffff));
            SetBkMode(dc, TRANSPARENT);
            Some(mask)
        }
    }

    fn write(&self, label: &Label, width: i32, height: i32, size: i32) -> Option<Option<i32>> {
        let mut text: Vec<_> = label.text.encode_utf16().collect();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        // SAFETY: fixed font name, bounded scratch DIB, valid UTF-16 buffer.
        // Restore the previous font before deleting the temporary one.
        unsafe {
            self.bits.write_bytes(0, (self.width * height) as usize);
            let font = CreateFontW(
                -size,
                0,
                0,
                0,
                if label.heading { 700 } else { 500 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                if label.heading {
                    w!("Cascadia Mono")
                } else {
                    w!("Bahnschrift")
                },
            );
            if font.is_invalid() {
                return None;
            }
            let previous = SelectObject(self.dc, font.into());
            if previous.is_invalid() {
                let _ = DeleteObject(font.into());
                return None;
            }
            SetTextCharacterExtra(self.dc, if label.heading { (size + 8) / 17 } else { 0 });
            let caret = label.caret.map(|at| {
                let mut extent = SIZE::default();
                let prefix = label.text[..at].encode_utf16().count();
                if prefix > 0 {
                    let _ = GetTextExtentPoint32W(self.dc, &text[..prefix], &mut extent);
                }
                extent.cx.min(width - 2)
            });
            let ok = text.is_empty()
                || DrawTextW(
                    self.dc,
                    &mut text,
                    &mut rect,
                    DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                ) != 0;
            let flushed = GdiFlush().as_bool();
            let _ = SelectObject(self.dc, previous);
            let _ = DeleteObject(font.into());
            (ok && flushed).then_some(caret)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translucent_navy_and_text_are_premultiplied() {
        assert_eq!(over(0, 0x800a1a30, 128), 0x80050d18);
        assert_eq!(over(0x80050d18, 0xffccffee, 255), 0xffccffee);
        let mut panel = Panel::default();
        panel.fill([20, 70, 600, 300], 0x800a1a30);
        panel.text(40, 110, 100, 16, 0xffffffff, "Rooms");
        for (w, h) in [(640, 480), (1280, 960)] {
            let pixels = panel.paint(w, h).unwrap();
            assert_eq!(pixels[0], 0);
            assert!(pixels.iter().any(|p| *p == 0xffffffff));
        }
    }
}
