//! Drawing on the SDL renderer: filled and rounded rectangles, focus rings, gradients, images and text (LG's fonts
//! through fontdue on SDL3, SDL2_ttf on the SDL2 fallback, each string kept as a texture while it is drawn). Everything is in 1920x1080 screen pixels.
//! Rounded shapes come from small generated textures (a circle, its inverse and rings, per radius), drawn as four
//! corners plus plain rectangles, so nothing is stretched. Where the backend has GPU geometry (SDL3: `Sdl::geometry`)
//! they are antialiased triangle meshes instead (`mesh.rs`), gradients are vertex colours, and the `_f` calls draw at
//! sub-pixel positions (smooth scrolling and focus lifts); on SDL2 those round to whole pixels and draw as before.

use super::mesh::Mesh;
use crate::sdl::{self, Color, FRect, Rect, Sdl, Ttf};
use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::sync::Arc;

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color { r, g, b, a }
}

/// White at an opacity (0..1), as the web app's rgba(255, 255, 255, a)
pub fn white(a: f32) -> Color {
    rgba(255, 255, 255, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn black(a: f32) -> Color {
    rgba(0, 0, 0, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// A colour with its alpha multiplied by f (fades)
pub fn faded(c: Color, f: f32) -> Color {
    rgba(c.r, c.g, c.b, (c.a as f32 * f.clamp(0.0, 1.0)).round() as u8)
}

pub const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

/// A rect grown (or shrunk) around its centre by factor s
pub fn scaled(r: Rect, s: f32) -> Rect {
    let (w, h) = ((r.w as f32 * s).round() as i32, (r.h as f32 * s).round() as i32);
    Rect { x: r.x - (w - r.w) / 2, y: r.y - (h - r.h) / 2, w, h }
}

pub fn grown(r: Rect, by: i32) -> Rect {
    Rect { x: r.x - by, y: r.y - by, w: r.w + 2 * by, h: r.h + 2 * by }
}

pub const fn frect(x: f32, y: f32, w: f32, h: f32) -> FRect {
    FRect { x, y, w, h }
}

/// `scaled` at sub-pixel precision
pub fn scaled_f(r: FRect, s: f32) -> FRect {
    let (w, h) = (r.w * s, r.h * s);
    FRect { x: r.x - (w - r.w) / 2.0, y: r.y - (h - r.h) / 2.0, w, h }
}

pub fn grown_f(r: FRect, by: f32) -> FRect {
    FRect { x: r.x - by, y: r.y - by, w: r.w + 2.0 * by, h: r.h + 2.0 * by }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Font {
    pub size: i32,
    /// LG Smart UI SemiBold (the web app's 600 and 700 weights)
    pub bold: bool,
}

pub const fn font(size: i32, bold: bool) -> Font {
    Font { size, bold }
}

pub struct Tex {
    pub ptr: *mut c_void,
    pub w: i32,
    pub h: i32,
}

struct TextTex {
    tex: Tex,
    used: u64,
}

const FONT: &str = "/usr/share/fonts/LG_Smart_UI-Regular.ttf";
const FONT_BOLD: &str = "/usr/share/fonts/LG_Smart_UI-SemiBold.ttf";
/// Rendered strings kept; beyond this the ones not drawn lately go
const TEXT_CAP: usize = 500;

pub struct Gfx {
    pub sdl: Arc<Sdl>,
    pub ttf: Ttf,
    pub ren: *mut c_void,
    fonts: HashMap<Font, *mut c_void>,
    texts: HashMap<(Font, String), TextTex>,
    /// Per radius: a white disc; its inverse (white outside it); per radius and width: a ring
    discs: HashMap<i32, Tex>,
    masks: HashMap<i32, Tex>,
    rings: HashMap<(i32, i32), Tex>,
    /// White, opaque at the top (left) and clear at the bottom (right)
    grad_down: Tex,
    grad_right: Tex,
    frame: u64,
    /// GPU geometry (SDL3): shapes as meshes, positions in floats
    smooth: bool,
    mesh: Mesh,
    /// The development preview's screenshot, taken before the next present
    snapshot: Option<String>,
}

impl Gfx {
    pub fn new(sdl: Arc<Sdl>, ttf: Ttf, ren: *mut c_void) -> Gfx {
        let grad: Vec<u8> = (0..256).flat_map(|i| [255, 255, 255, 255 - i as u8]).collect();
        let grad_down = make_tex(&sdl, ren, 1, 256, &grad);
        let grad_right = make_tex(&sdl, ren, 256, 1, &grad);
        Gfx {
            smooth: sdl.has_geometry(),
            mesh: Mesh::default(),
            snapshot: None,
            sdl,
            ttf,
            ren,
            fonts: HashMap::new(),
            texts: HashMap::new(),
            discs: HashMap::new(),
            masks: HashMap::new(),
            rings: HashMap::new(),
            grad_down,
            grad_right,
            frame: 0,
        }
    }

    /// Start of a frame: clear to colour (alpha 0 = the video plane shows through)
    pub fn begin(&mut self, c: Color) {
        self.frame += 1;
        // SAFETY: ren is the renderer this Gfx was made with, alive until `app::run` ends
        unsafe {
            (self.sdl.set_draw_blend_mode)(self.ren, sdl::BLENDMODE_NONE);
            (self.sdl.set_draw_color)(self.ren, c.r, c.g, c.b, c.a);
            (self.sdl.clear)(self.ren);
        }
    }

    pub fn present(&mut self) {
        if let Some(path) = self.snapshot.take() {
            let r = self.sdl.save_png(self.ren, &path);
            crate::log(&format!("preview: screen to {path}: {r:?}"));
        }
        // SAFETY: ren is the renderer this Gfx was made with, alive until `app::run` ends
        unsafe { (self.sdl.present)(self.ren) };
        if self.texts.len() > TEXT_CAP {
            let frame = self.frame;
            let old: Vec<(Font, String)> =
                self.texts.iter().filter(|(_, t)| frame - t.used > 120).map(|(k, _)| k.clone()).collect();
            for k in old {
                if let Some(t) = self.texts.remove(&k) {
                    // SAFETY: the texture was just taken out of the map that owned it, so it is destroyed once and not drawn again
                    unsafe { (self.sdl.destroy_texture)(t.tex.ptr) };
                }
            }
        }
    }

    /// Drawing is cut off outside r until the next call with None (a scrolling strip: the guide's window, the shelf)
    pub fn clip(&mut self, r: Option<Rect>) {
        // SAFETY: ren is this Gfx's live renderer; the pointer is null or to r, which outlives the call
        unsafe { (self.sdl.set_clip_rect)(self.ren, r.as_ref().map_or(std::ptr::null(), |r| r as *const Rect)) };
    }

    /// r cleared to transparent (the video plane shows through it): a preview clip under a picture
    pub fn punch(&mut self, r: Rect) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        // SAFETY: ren is this Gfx's live renderer, and r outlives the call that reads it
        unsafe {
            (self.sdl.set_draw_blend_mode)(self.ren, sdl::BLENDMODE_NONE);
            (self.sdl.set_draw_color)(self.ren, 0, 0, 0, 0);
            (self.sdl.fill_rect)(self.ren, &r);
        }
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        if c.a == 0 || r.w <= 0 || r.h <= 0 {
            return;
        }
        // SAFETY: ren is this Gfx's live renderer, and r outlives the call that reads it
        unsafe {
            (self.sdl.set_draw_blend_mode)(self.ren, sdl::BLENDMODE_BLEND);
            (self.sdl.set_draw_color)(self.ren, c.r, c.g, c.b, c.a);
            (self.sdl.fill_rect)(self.ren, &r);
        }
    }

    fn copy(&self, tex: *mut c_void, src: Option<Rect>, dst: Rect, c: Color) {
        // SAFETY: tex is a texture of this renderer still kept by its owner, or null (`make_tex` failed), which SDL refuses; src and
        // dst outlive the call
        unsafe {
            (self.sdl.set_texture_color_mod)(tex, c.r, c.g, c.b);
            (self.sdl.set_texture_alpha_mod)(tex, c.a);
            (self.sdl.copy)(self.ren, tex, src.as_ref().map(|r| r as *const Rect).unwrap_or(std::ptr::null()), &dst);
        }
    }

    /// The four corners of a 2r x 2r texture at the corners of dst
    fn corners(&self, tex: *mut c_void, r: i32, dst: Rect, c: Color) {
        let (x2, y2) = (dst.x + dst.w - r, dst.y + dst.h - r);
        self.copy(tex, Some(rect(0, 0, r, r)), rect(dst.x, dst.y, r, r), c);
        self.copy(tex, Some(rect(r, 0, r, r)), rect(x2, dst.y, r, r), c);
        self.copy(tex, Some(rect(0, r, r, r)), rect(dst.x, y2, r, r), c);
        self.copy(tex, Some(rect(r, r, r, r)), rect(x2, y2, r, r), c);
    }

    fn radius(r: i32, dst: Rect) -> i32 {
        r.min(dst.w / 2).min(dst.h / 2).max(0)
    }

    /// Save the next frame to a PNG before it is presented (the development preview)
    pub fn snapshot(&mut self, path: &str) {
        self.snapshot = Some(path.to_string());
    }

    /// Whether drawing has GPU geometry and sub-pixel positions (SDL3)
    pub fn smooth(&self) -> bool {
        self.smooth
    }

    /// Draws and empties the mesh built since the last call
    fn flush_mesh(&mut self) {
        self.sdl.geometry(self.ren, std::ptr::null_mut(), &self.mesh.verts, &self.mesh.idx);
        self.mesh.clear();
    }

    /// A rectangle with rounded corners
    pub fn round_fill(&mut self, dst: Rect, radius: i32, c: Color) {
        let r = Self::radius(radius, dst);
        if r < 2 {
            return self.fill(dst, c);
        }
        if c.a == 0 {
            return;
        }
        if self.smooth {
            return self.round_fill_f(dst.into(), r as f32, c);
        }
        let disc = self.disc(r);
        self.corners(disc, r, dst, c);
        self.fill(rect(dst.x + r, dst.y, dst.w - 2 * r, dst.h), c);
        self.fill(rect(dst.x, dst.y + r, r, dst.h - 2 * r), c);
        self.fill(rect(dst.x + dst.w - r, dst.y + r, r, dst.h - 2 * r), c);
    }

    /// A ring of width t inside dst's edge, rounded (the focus ring: dst grown by t around the focused frame)
    pub fn round_ring(&mut self, dst: Rect, radius: i32, t: i32, c: Color) {
        let r = Self::radius(radius, dst).max(t);
        if self.smooth {
            return self.round_ring_f(dst.into(), r as f32, t as f32, c);
        }
        let ring = self.ring(r, t);
        self.corners(ring, r, dst, c);
        self.fill(rect(dst.x + r, dst.y, dst.w - 2 * r, t), c);
        self.fill(rect(dst.x + r, dst.y + dst.h - t, dst.w - 2 * r, t), c);
        self.fill(rect(dst.x, dst.y + r, t, dst.h - 2 * r), c);
        self.fill(rect(dst.x + dst.w - t, dst.y + r, t, dst.h - 2 * r), c);
    }

    /// Paints the outside of dst's rounded corners in bg: an image under it gets round corners (on a plain ground)
    pub fn round_corners(&mut self, dst: Rect, radius: i32, bg: Color) {
        let r = Self::radius(radius, dst);
        if r >= 2 && self.smooth {
            return self.round_corners_f(dst.into(), r as f32, bg);
        }
        if r >= 2 {
            let mask = self.mask(r);
            self.corners(mask, r, dst, bg);
        }
    }

    /// A vertical gradient: from colour `top` at alpha a0 to alpha a1 at the bottom (same colour)
    pub fn gradient_v(&mut self, dst: Rect, c: Color, a0: f32, a1: f32) {
        self.gradient(dst, c, a0, a1, true);
    }

    pub fn gradient_h(&mut self, dst: Rect, c: Color, a0: f32, a1: f32) {
        self.gradient(dst, c, a0, a1, false);
    }

    fn gradient(&mut self, dst: Rect, c: Color, a0: f32, a1: f32, vertical: bool) {
        // The texture runs from alpha 1 to 0; a0 -> a1 is the part of it between those alphas, or the reverse,
        // drawn as a constant plus the ramp
        let (lo, hi) = (a0.min(a1), a0.max(a1));
        if hi <= 0.0 || dst.w <= 0 || dst.h <= 0 {
            return;
        }
        if self.smooth {
            // One quad with the alpha in its vertex colours: smooth both ways, no strips
            self.mesh.gradient(dst.into(), c, a0, a1, vertical);
            return self.flush_mesh();
        }
        if lo > 0.0 {
            self.fill(dst, faded(c, lo));
        }
        if hi - lo < 0.004 {
            return;
        }
        // Ramp from (hi - lo) at the a0 == hi end to 0 at the other
        let tex = if vertical { self.grad_down.ptr } else { self.grad_right.ptr };
        let amount = ((hi - lo) * 255.0).round() as u8;
        let col = rgba(c.r, c.g, c.b, amount);
        let flip = a1 > a0;
        // SAFETY: tex is one of this Gfx's own gradient textures, or null (`make_tex` failed), which SDL refuses; the rects are locals
        // that outlive each call
        unsafe {
            (self.sdl.set_texture_color_mod)(tex, col.r, col.g, col.b);
            (self.sdl.set_texture_alpha_mod)(tex, col.a);
            if !flip {
                (self.sdl.copy)(self.ren, tex, std::ptr::null(), &dst);
            } else {
                // Reverse: draw slice by slice (cheap: at most 64 strips)
                let n = 64;
                let len = if vertical { dst.h } else { dst.w };
                for k in 0..n {
                    let (a, b) = (len * k / n, len * (k + 1) / n);
                    if b <= a {
                        continue;
                    }
                    let src_i = 255 - (255 * (k * 2 + 1) / (2 * n));
                    let src = if vertical { rect(0, src_i, 1, 1) } else { rect(src_i, 0, 1, 1) };
                    let d = if vertical { rect(dst.x, dst.y + a, dst.w, b - a) } else { rect(dst.x + a, dst.y, b - a, dst.h) };
                    (self.sdl.copy)(self.ren, tex, &src, &d);
                }
            }
        }
    }

    /// `fill` at sub-pixel coordinates (antialiased edges with geometry)
    pub fn fill_f(&mut self, r: FRect, c: Color) {
        if !self.smooth {
            return self.fill(r.round(), c);
        }
        if c.a == 0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.mesh.round_rect(r, 0.0, c, 1.0);
        self.flush_mesh();
    }

    /// `round_fill` at sub-pixel coordinates and radius
    pub fn round_fill_f(&mut self, r: FRect, radius: f32, c: Color) {
        if !self.smooth {
            return self.round_fill(r.round(), radius.round() as i32, c);
        }
        if c.a == 0 {
            return;
        }
        self.mesh.round_rect(r, radius, c, 1.0);
        self.flush_mesh();
    }

    /// `round_ring` at sub-pixel coordinates
    pub fn round_ring_f(&mut self, r: FRect, radius: f32, t: f32, c: Color) {
        if !self.smooth {
            return self.round_ring(r.round(), radius.round() as i32, t.round() as i32, c);
        }
        if c.a == 0 {
            return;
        }
        self.mesh.ring(r, radius.max(t), t, c, 1.0);
        self.flush_mesh();
    }

    /// `round_corners` at sub-pixel coordinates
    pub fn round_corners_f(&mut self, r: FRect, radius: f32, bg: Color) {
        if !self.smooth {
            return self.round_corners(r.round(), radius.round() as i32, bg);
        }
        self.mesh.corner_mask(r, radius, bg);
        self.flush_mesh();
    }

    /// `image` at sub-pixel coordinates
    pub fn image_f(&mut self, tex: *mut c_void, dst: FRect, alpha: f32) {
        let c = white(alpha);
        // SAFETY: tex is a texture of this renderer still kept by its owner, or null, which SDL refuses
        unsafe {
            (self.sdl.set_texture_color_mod)(tex, c.r, c.g, c.b);
            (self.sdl.set_texture_alpha_mod)(tex, c.a);
        }
        self.sdl.copy_f(self.ren, tex, None, &dst);
    }

    /// A texture of RGBA pixels (a decoded preview frame); free it with `drop_texture`
    pub fn texture_rgba(&mut self, w: i32, h: i32, rgba_px: &[u8]) -> Tex {
        make_tex(&self.sdl, self.ren, w, h, rgba_px)
    }

    pub fn drop_texture(&mut self, tex: Tex) {
        if !tex.ptr.is_null() {
            // SAFETY: not null, made by `texture_rgba` on this renderer, and given up by the caller (Tex is neither Copy nor Clone)
            unsafe { (self.sdl.destroy_texture)(tex.ptr) };
        }
    }

    /// An image texture into dst at an opacity (0..1)
    pub fn image(&mut self, tex: *mut c_void, dst: Rect, alpha: f32) {
        self.copy(tex, None, dst, white(alpha));
    }

    fn font_ptr(&mut self, f: Font) -> *mut c_void {
        if let Some(p) = self.fonts.get(&f) {
            return *p;
        }
        let path = CString::new(if f.bold { FONT_BOLD } else { FONT }).unwrap();
        // SAFETY: path is NUL-terminated and outlives the call; a failed open is null, which every use checks
        let p = unsafe { (self.ttf.open_font)(path.as_ptr(), f.size) };
        if p.is_null() {
            crate::log(&format!("TTF_OpenFont {f:?} failed"));
        }
        self.fonts.insert(f, p);
        p
    }

    /// The height of a line of text in font f
    pub fn line_height(&mut self, f: Font) -> i32 {
        let p = self.font_ptr(f);
        if p.is_null() {
            return f.size;
        }
        // SAFETY: p is an open font (null checked above), kept open as long as this Gfx
        unsafe { (self.ttf.font_height)(p) }
    }

    pub fn measure(&mut self, f: Font, s: &str) -> i32 {
        if s.is_empty() {
            return 0;
        }
        if let Some(t) = self.texts.get(&(f, s.to_string())) {
            return t.tex.w;
        }
        let p = self.font_ptr(f);
        let Ok(c) = CString::new(s) else { return 0 };
        let (mut w, mut h) = (0, 0);
        if p.is_null() {
            return 0;
        }
        // SAFETY: p is an open font (null checked above), c outlives the call, and w and h are locals
        unsafe { (self.ttf.size_utf8)(p, c.as_ptr(), &mut w, &mut h) };
        w
    }

    fn text_tex(&mut self, f: Font, s: &str) -> Option<(*mut c_void, i32, i32)> {
        let frame = self.frame;
        let key = (f, s.to_string());
        if let Some(t) = self.texts.get_mut(&key) {
            t.used = frame;
            return Some((t.tex.ptr, t.tex.w, t.tex.h));
        }
        let p = self.font_ptr(f);
        if p.is_null() {
            return None;
        }
        let t = sdl::Text::new(&self.sdl, &self.ttf, self.ren, p, s, rgba(255, 255, 255, 255))?;
        // SAFETY: `Text::new` returned it, so the texture is live and not null
        unsafe { (self.sdl.set_texture_blend_mode)(t.tex, sdl::BLENDMODE_BLEND) };
        let out = (t.tex, t.w, t.h);
        self.texts.insert(key, TextTex { tex: Tex { ptr: t.tex, w: t.w, h: t.h }, used: frame });
        Some(out)
    }

    /// Text with its top-left at x, y; returns its width
    pub fn text(&mut self, f: Font, s: &str, x: i32, y: i32, c: Color) -> i32 {
        if s.is_empty() || c.a == 0 {
            return 0;
        }
        match self.text_tex(f, s) {
            Some((tex, w, h)) => {
                self.copy(tex, None, rect(x, y, w, h), c);
                w
            }
            None => 0,
        }
    }

    /// Text centred vertically in a line box from top to top + box_h (CSS line-height)
    pub fn text_in(&mut self, f: Font, s: &str, x: i32, top: i32, box_h: i32, c: Color) -> i32 {
        let lh = self.line_height(f);
        self.text(f, s, x, top + (box_h - lh) / 2, c)
    }

    /// s shortened with "…" to fit max_w
    pub fn fit(&mut self, f: Font, s: &str, max_w: i32) -> String {
        if self.measure(f, s) <= max_w {
            return s.to_string();
        }
        let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).skip(1).collect();
        let (mut lo, mut hi) = (0usize, ends.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cand = format!("{}…", s[..ends[mid - 1]].trim_end());
            if self.measure(f, &cand) <= max_w { lo = mid } else { hi = mid - 1 }
        }
        if lo == 0 { "…".into() } else { format!("{}…", s[..ends[lo - 1]].trim_end()) }
    }

    /// s broken into at most max_lines lines of max_w (the last one shortened with "…")
    pub fn wrap(&mut self, f: Font, s: &str, max_w: i32, max_lines: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        let words: Vec<&str> = s.split_whitespace().collect();
        let mut i = 0;
        while i < words.len() {
            let cand = if line.is_empty() { words[i].to_string() } else { format!("{line} {}", words[i]) };
            if line.is_empty() || self.measure(f, &cand) <= max_w {
                line = cand;
                i += 1;
                continue;
            }
            lines.push(std::mem::take(&mut line));
            if lines.len() == max_lines {
                break;
            }
        }
        if !line.is_empty() && lines.len() < max_lines {
            lines.push(line);
            i = words.len();
        }
        if let Some(last) = lines.last_mut() {
            let rest = if i < words.len() { format!("{last} {}", words[i..].join(" ")) } else { last.clone() };
            *last = self.fit(f, &rest, max_w);
            if i < words.len() && !last.ends_with('…') {
                last.push('…');
            }
        }
        lines
    }

    fn disc(&mut self, r: i32) -> *mut c_void {
        if !self.discs.contains_key(&r) {
            let t = make_tex(&self.sdl, self.ren, 2 * r, 2 * r, &shape(r, |d| cover(r as f32 - d)));
            self.discs.insert(r, t);
        }
        self.discs[&r].ptr
    }

    fn mask(&mut self, r: i32) -> *mut c_void {
        if !self.masks.contains_key(&r) {
            let t = make_tex(&self.sdl, self.ren, 2 * r, 2 * r, &shape(r, |d| 1.0 - cover(r as f32 - d)));
            self.masks.insert(r, t);
        }
        self.masks[&r].ptr
    }

    fn ring(&mut self, r: i32, t: i32) -> *mut c_void {
        if !self.rings.contains_key(&(r, t)) {
            let rf = r as f32;
            let tex = make_tex(&self.sdl, self.ren, 2 * r, 2 * r, &shape(r, |d| cover(rf - d) - cover(rf - t as f32 - d)));
            self.rings.insert((r, t), tex);
        }
        self.rings[&(r, t)].ptr
    }
}

/// How much of a pixel is inside an edge `inside` px away (antialiasing)
fn cover(inside: f32) -> f32 {
    (inside + 0.5).clamp(0.0, 1.0)
}

/// White RGBA pixels of a 2r square, alpha from the distance to its centre
fn shape(r: i32, alpha: impl Fn(f32) -> f32) -> Vec<u8> {
    let n = 2 * r;
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - r as f32, y as f32 + 0.5 - r as f32);
            let a = alpha((dx * dx + dy * dy).sqrt());
            px.extend_from_slice(&[255, 255, 255, (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
        }
    }
    px
}

/// Whether `len` bytes hold a w x h RGBA picture: SDL reads w*h*4 bytes from the pointer, pitch w*4
fn rgba_fits(w: i32, h: i32, len: usize) -> bool {
    w > 0 && h > 0 && w <= i32::MAX / 4 && (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).is_some_and(|n| len >= n)
}

/// A texture of w x h RGBA pixels (both SDL backends); a null one when `rgba_px` is too short for that size, so SDL
/// never reads past the slice
fn make_tex(sdl: &Sdl, ren: *mut c_void, w: i32, h: i32, rgba_px: &[u8]) -> Tex {
    if !rgba_fits(w, h, rgba_px.len()) {
        crate::log(&format!("texture: {} bytes for {w}x{h} RGBA", rgba_px.len()));
        return Tex { ptr: std::ptr::null_mut(), w, h };
    }
    // SAFETY: the slice holds w*h*4 bytes (checked above), what SDL_UpdateTexture reads at pitch w*4
    unsafe {
        let t = (sdl.create_texture)(ren, sdl::PIXELFORMAT_RGBA32, sdl::TEXTUREACCESS_STATIC, w, h);
        if !t.is_null() {
            (sdl.update_texture)(t, std::ptr::null(), rgba_px.as_ptr() as *const c_void, w * 4);
            (sdl.set_texture_blend_mode)(t, sdl::BLENDMODE_BLEND);
        }
        Tex { ptr: t, w, h }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_helpers() {
        let r = scaled(rect(100, 100, 200, 100), 1.1);
        assert_eq!((r.x, r.y, r.w, r.h), (90, 95, 220, 110));
        let g = grown(rect(10, 10, 20, 20), 5);
        assert_eq!((g.x, g.y, g.w, g.h), (5, 5, 30, 30));
    }

    #[test]
    fn shapes_are_antialiased() {
        let d = shape(8, |d| cover(8.0 - d));
        // Centre opaque, far corner clear
        assert_eq!(d[((8 * 16 + 8) * 4 + 3) as usize], 255);
        assert_eq!(d[3], 0);
        assert!(white(0.6).a == 153 && black(1.0).a == 255 && faded(white(1.0), 0.5).a == 128);
    }

    #[test]
    fn a_short_rgba_slice_makes_no_texture() {
        assert!(rgba_fits(640, 360, 640 * 360 * 4));
        assert!(rgba_fits(2, 2, 17), "longer is fine");
        assert!(!rgba_fits(640, 360, 640 * 360 * 4 - 1));
        assert!(!rgba_fits(0, 10, 100) && !rgba_fits(10, -1, 100));
        assert!(!rgba_fits(i32::MAX, i32::MAX, usize::MAX), "no overflow");
        assert!(!rgba_fits(i32::MAX / 2, 1, usize::MAX), "pitch w*4 must fit an int");
    }
}
