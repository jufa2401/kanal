//! QR codes for the login URL: port of src/ui/qr.ts. The web app draws the module matrix with whole-pixel
//! modules inside a 4-module quiet zone; `draw` gives the same as rectangles for the UI to fill (white
//! background, then the dark rects in black). Pure Rust (qrcodegen, Nayuki, MIT), error correction M like the
//! web app.

use qrcodegen::{QrCode, QrCodeEcc};

/// White modules around the code, as the QR standard asks
pub const QUIET: usize = 4;

pub struct Qr {
    n: usize,
    modules: Vec<bool>,
}

/// A filled rectangle in pixels from the code's top left corner (quiet zone included)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// What to draw: a white `pixels` x `pixels` square, then `dark` in black
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrDraw {
    pub pixels: usize,
    /// Pixels per module
    pub cell: usize,
    pub dark: Vec<Rect>,
}

impl Qr {
    /// The code for `text` (the smallest version that holds it); None when it is too long for a QR code
    pub fn encode(text: &str) -> Option<Qr> {
        let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
        let n = code.size() as usize;
        let modules = (0..n * n).map(|i| code.get_module((i % n) as i32, (i / n) as i32)).collect();
        Some(Qr { n, modules })
    }

    /// Modules per side (without the quiet zone)
    pub fn size(&self) -> usize {
        self.n
    }

    pub fn is_dark(&self, row: usize, col: usize) -> bool {
        row < self.n && col < self.n && self.modules[row * self.n + col]
    }

    /// qr.ts `drawQr`: every module a whole number of pixels (`cell`, at least 1) so phones read it easily, the
    /// whole code (quiet zone included) at most `size` x `size` pixels. Horizontal runs of dark modules are one
    /// rect, so a code is a few hundred fills.
    pub fn draw(&self, size: usize) -> QrDraw {
        let cell = (size / (self.n + 2 * QUIET)).max(1);
        let mut dark = Vec::new();
        for row in 0..self.n {
            let mut col = 0;
            while col < self.n {
                if !self.is_dark(row, col) {
                    col += 1;
                    continue;
                }
                let start = col;
                while col < self.n && self.is_dark(row, col) {
                    col += 1;
                }
                dark.push(Rect { x: (start + QUIET) * cell, y: (row + QUIET) * cell, w: (col - start) * cell, h: cell });
            }
        }
        QrDraw { pixels: cell * (self.n + 2 * QUIET), cell, dark }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://www.dr.dk/aktiver?code=ABCD-EFGH";

    #[test]
    fn matrix_has_the_fixed_patterns() {
        let qr = Qr::encode(URL).unwrap();
        let n = qr.size();
        // 40 bytes at level M: version 3, 29 modules
        assert_eq!(n, 29);
        // Finder patterns: dark 7x7 ring, light ring, dark 3x3 core, in three corners
        for (r0, c0) in [(0, 0), (0, n - 7), (n - 7, 0)] {
            for r in 0..7 {
                for c in 0..7 {
                    let ring = r == 0 || r == 6 || c == 0 || c == 6;
                    let core = (2..=4).contains(&r) && (2..=4).contains(&c);
                    assert_eq!(qr.is_dark(r0 + r, c0 + c), ring || core, "finder at {r0},{c0}: {r},{c}");
                }
            }
        }
        // Timing patterns alternate between the finders (dark on even positions)
        for i in 8..n - 8 {
            assert_eq!(qr.is_dark(6, i), i % 2 == 0);
            assert_eq!(qr.is_dark(i, 6), i % 2 == 0);
        }
        // The always-dark module
        assert!(qr.is_dark(n - 8, 8));
    }

    #[test]
    fn encoding_is_deterministic_and_depends_on_the_text() {
        let (a, b, c) = (Qr::encode(URL).unwrap(), Qr::encode(URL).unwrap(), Qr::encode("https://www.dr.dk/aktiver?code=ZZZZ-EFGH").unwrap());
        assert_eq!(a.modules, b.modules);
        assert_ne!(a.modules, c.modules);
    }

    #[test]
    fn too_long_text_is_none() {
        assert!(Qr::encode(&"x".repeat(3000)).is_none());
        assert!(Qr::encode("").is_some());
    }

    #[test]
    fn draw_uses_whole_pixel_modules_with_a_quiet_zone() {
        let qr = Qr::encode(URL).unwrap();
        // The web app's size 232 (layout units) at 1920x1080 is 232 * 1.5 = 348 px: 348 / (29 + 8) = 9
        let d = qr.draw(348);
        assert_eq!((d.cell, d.pixels), (9, 9 * 37));
        assert!(d.pixels <= 348);
        let (min_x, min_y) = (d.dark.iter().map(|r| r.x).min().unwrap(), d.dark.iter().map(|r| r.y).min().unwrap());
        assert_eq!((min_x, min_y), (4 * 9, 4 * 9));
        let max = d.dark.iter().map(|r| (r.x + r.w, r.y + r.h)).fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        assert!(max.0 <= d.pixels - 4 * 9 && max.1 <= d.pixels - 4 * 9);
        // Tiny space: at least 1 px per module
        assert_eq!(qr.draw(10).cell, 1);
    }

    #[test]
    fn rects_repaint_exactly_the_dark_modules() {
        let qr = Qr::encode(URL).unwrap();
        let d = qr.draw(300);
        let mut painted = vec![false; d.pixels * d.pixels];
        for r in &d.dark {
            for y in r.y..r.y + r.h {
                for x in r.x..r.x + r.w {
                    assert!(!painted[y * d.pixels + x], "rects overlap");
                    painted[y * d.pixels + x] = true;
                }
            }
        }
        for row in 0..qr.size() {
            for col in 0..qr.size() {
                let (x, y) = ((col + QUIET) * d.cell, (row + QUIET) * d.cell);
                assert_eq!(painted[y * d.pixels + x], qr.is_dark(row, col));
                // The module's far corner agrees: whole modules
                assert_eq!(painted[(y + d.cell - 1) * d.pixels + x + d.cell - 1], qr.is_dark(row, col));
            }
        }
        // Run-merging pays off
        let dark_modules = (0..qr.size() * qr.size()).filter(|i| qr.is_dark(i / qr.size(), i % qr.size())).count();
        assert!(d.dark.len() < dark_modules);
    }
}
