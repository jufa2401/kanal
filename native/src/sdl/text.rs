//! Text for the SDL3 build, in place of SDL2_ttf: LG's own fonts (`/usr/share/fonts/LG_Smart_UI-*.ttf`, read at run
//! time as before) rasterised by fontdue. A string is laid out glyph by glyph (advances plus the font's `kern` pairs,
//! as SDL2_ttf/FreeType did), its glyphs' coverage maps are kept per face (each glyph is rasterised once), and the
//! string is composed into one RGBA image that `ui/gfx.rs` keeps as a texture while it is drawn, exactly as with
//! `TTF_RenderUTF8_Blended`. Metrics follow SDL2_ttf: a line is `ceil(ascent) + ceil(-descent)` high and the baseline
//! sits `ceil(ascent)` from its top.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// One font file at one pixel size
pub struct Face {
    font: Arc<fontdue::Font>,
    px: f32,
    ascent: i32,
    height: i32,
    glyphs: RefCell<HashMap<char, Glyph>>,
}

struct Glyph {
    metrics: fontdue::Metrics,
    coverage: Vec<u8>,
}

/// Where each glyph of a string goes: its pen position, and the string's width
#[derive(Debug, PartialEq)]
pub struct Layout {
    pub pens: Vec<(char, f32)>,
    pub width: i32,
}

impl Face {
    pub fn new(font: Arc<fontdue::Font>, px: f32) -> Face {
        let (ascent, height) = match font.horizontal_line_metrics(px) {
            Some(m) => (m.ascent.ceil() as i32, m.ascent.ceil() as i32 + (-m.descent).ceil() as i32),
            None => (px.ceil() as i32, (px * 1.2).ceil() as i32),
        };
        Face { font, px, ascent, height, glyphs: RefCell::new(HashMap::new()) }
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    fn with_glyph<T>(&self, c: char, f: impl FnOnce(&Glyph) -> T) -> T {
        let mut g = self.glyphs.borrow_mut();
        let glyph = g.entry(c).or_insert_with(|| {
            let (metrics, coverage) = self.font.rasterize(c, self.px);
            Glyph { metrics, coverage }
        });
        f(glyph)
    }

    /// Pen positions with kerning; width is the advance of the whole string, widened to any ink past it
    pub fn layout(&self, s: &str) -> Layout {
        let mut pens = Vec::with_capacity(s.len());
        let (mut pen, mut right) = (0.0f32, 0.0f32);
        let mut prev: Option<char> = None;
        for c in s.chars() {
            if let Some(p) = prev {
                pen += self.font.horizontal_kern(p, c, self.px).unwrap_or(0.0);
            }
            pens.push((c, pen));
            let (adv, ink_right) = self.with_glyph(c, |g| (g.metrics.advance_width, (g.metrics.xmin + g.metrics.width as i32) as f32));
            right = right.max(pen.round() + ink_right);
            pen += adv;
            prev = Some(c);
        }
        Layout { pens, width: pen.ceil().max(right) as i32 }
    }

    /// The string as white-on-transparent coverage, `width x height` (alpha only)
    pub fn render_alpha(&self, s: &str) -> (i32, i32, Vec<u8>) {
        let layout = self.layout(s);
        let (w, h) = (layout.width.max(1), self.height.max(1));
        let mut alpha = vec![0u8; (w * h) as usize];
        for (c, pen) in &layout.pens {
            self.with_glyph(*c, |g| {
                let m = &g.metrics;
                let x0 = pen.round() as i32 + m.xmin;
                let y0 = self.ascent - m.ymin - m.height as i32;
                for gy in 0..m.height as i32 {
                    let y = y0 + gy;
                    if y < 0 || y >= h {
                        continue;
                    }
                    for gx in 0..m.width as i32 {
                        let x = x0 + gx;
                        if x < 0 || x >= w {
                            continue;
                        }
                        let a = g.coverage[(gy * m.width as i32 + gx) as usize];
                        let px = &mut alpha[(y * w + x) as usize];
                        *px = (*px).max(a);
                    }
                }
            });
        }
        (w, h, alpha)
    }
}

/// Fonts by path, parsed once (every size of a font shares it)
#[derive(Default)]
pub struct Fonts {
    files: HashMap<String, Arc<fontdue::Font>>,
}

impl Fonts {
    pub fn open(&mut self, path: &str, px: f32) -> Result<Face, String> {
        if let Some(f) = self.files.get(path) {
            return Ok(Face::new(f.clone(), px));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings { scale: 40.0, ..Default::default() }).map_err(|e| format!("{path}: {e}"))?;
        let font = Arc::new(font);
        self.files.insert(path.to_string(), font.clone());
        Ok(Face::new(font, px))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font with Danish letters and a kern table on the development Mac (LG's fonts are only on the TV)
    fn face(px: f32) -> Option<Face> {
        let path = "/System/Library/Fonts/Supplemental/Arial.ttf";
        if !std::path::Path::new(path).exists() {
            eprintln!("{path} missing: text tests skipped");
            return None;
        }
        Some(Fonts::default().open(path, px).unwrap())
    }

    #[test]
    fn danish_letters_have_ink_and_their_own_advance() {
        let Some(f) = face(30.0) else { return };
        for c in ['æ', 'ø', 'å', 'Æ', 'Ø', 'Å'] {
            let (w, h, a) = f.render_alpha(&c.to_string());
            assert!(w > 5 && h == f.height(), "{c}: {w}x{h}");
            assert!(a.iter().filter(|&&v| v > 128).count() > 20, "{c} has no ink");
        }
        // Å reaches higher than A (the ring)
        let top = |s: &str| {
            let (w, _, a) = f.render_alpha(s);
            a.iter().position(|&v| v > 64).map(|i| i as i32 / w).unwrap()
        };
        assert!(top("Å") < top("A"));
    }

    #[test]
    fn kerning_pulls_pairs_together_and_widths_add_up() {
        let Some(f) = face(30.0) else { return };
        let av = f.layout("AV");
        let a = f.layout("A");
        assert!(av.pens[1].1 < a.width as f32 - 0.5, "AV is kerned: {:?} vs {}", av.pens, a.width);
        let long = f.layout("Søren Ryge præsenterer");
        assert!(long.width > f.layout("Søren").width + f.layout("Ryge").width);
        assert_eq!(f.layout("").width, 0);
        // Pens only move right
        assert!(long.pens.windows(2).all(|p| p[1].1 > p[0].1));
    }

    #[test]
    fn line_height_and_baseline_follow_sdl_ttf() {
        let Some(f) = face(30.0) else { return };
        // Arial: ascent 0.905 em, descent 0.212 em -> 28 + 7
        assert_eq!((f.ascent, f.height), (28, 35));
        let (_, h, a) = f.render_alpha("x");
        // The x sits on the baseline: its lowest ink row is the row above `ascent`
        let w = a.len() as i32 / h;
        let last = a.iter().rposition(|&v| v > 64).unwrap() as i32 / w;
        assert!((last - (f.ascent - 1)).abs() <= 1, "x bottom row {last}, baseline {}", f.ascent);
    }

    #[test]
    fn glyphs_are_rasterised_once_per_face() {
        let Some(f) = face(22.0) else { return };
        f.render_alpha("aaaa bbb");
        assert_eq!(f.glyphs.borrow().len(), 3);
    }
}
