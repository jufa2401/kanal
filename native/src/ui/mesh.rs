//! Triangle meshes for SDL_RenderGeometry (the SDL3 build): rounded rectangles, rings, the outside of rounded corners
//! and gradients, at sub-pixel positions and any radius. Edges are antialiased by a 1-px fringe: every outline is
//! emitted twice, half a pixel inside at the shape's alpha and half a pixel outside at alpha 0, and the GPU blends
//! across it. (The SDL2 build draws the same shapes from small per-radius textures, `gfx.rs`.)

use crate::sdl::{Color, FRect, Vertex};

#[derive(Default)]
pub struct Mesh {
    pub verts: Vec<Vertex>,
    pub idx: Vec<i32>,
}

fn rgba(c: Color, alpha: f32) -> [f32; 4] {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, c.a as f32 / 255.0 * alpha.clamp(0.0, 1.0)]
}

/// Segments per quarter circle: enough that a 1080p corner looks round, few for small radii
pub fn segments(radius: f32) -> usize {
    ((radius.max(0.0).sqrt() * 2.5).ceil() as usize).clamp(2, 16)
}

/// The largest radius r allows (half its shorter side), never under half a pixel (the fringe needs a normal)
fn clamp_radius(r: FRect, radius: f32) -> f32 {
    radius.min(r.w / 2.0).min(r.h / 2.0).max(0.5)
}

/// Points around a rounded rectangle, clockwise from the top-left corner's left end, pushed `offset` px outwards
/// along the corner normals; `n` segments per corner, so every loop of the same n has the same length
pub fn outline(r: FRect, radius: f32, offset: f32, n: usize) -> Vec<[f32; 2]> {
    let centres = [
        (r.x + radius, r.y + radius, std::f32::consts::PI),
        (r.x + r.w - radius, r.y + radius, 1.5 * std::f32::consts::PI),
        (r.x + r.w - radius, r.y + r.h - radius, 0.0),
        (r.x + radius, r.y + r.h - radius, 0.5 * std::f32::consts::PI),
    ];
    let reach = (radius + offset).max(0.0);
    let mut pts = Vec::with_capacity(4 * (n + 1));
    for (cx, cy, start) in centres {
        for i in 0..=n {
            let a = start + std::f32::consts::FRAC_PI_2 * i as f32 / n as f32;
            pts.push([cx + reach * a.cos(), cy + reach * a.sin()]);
        }
    }
    pts
}

impl Mesh {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.idx.clear();
    }

    fn push(&mut self, p: [f32; 2], color: [f32; 4]) -> i32 {
        self.verts.push(Vertex { pos: p, color, uv: [0.0, 0.0] });
        self.verts.len() as i32 - 1
    }

    fn push_loop(&mut self, pts: &[[f32; 2]], color: [f32; 4]) -> i32 {
        let first = self.verts.len() as i32;
        for p in pts {
            self.push(*p, color);
        }
        first
    }

    /// Triangles between two closed loops of `len` points starting at a and b
    fn band(&mut self, a: i32, b: i32, len: i32) {
        for i in 0..len {
            let j = (i + 1) % len;
            self.idx.extend_from_slice(&[a + i, a + j, b + i, b + i, a + j, b + j]);
        }
    }

    /// A filled rounded rectangle
    pub fn round_rect(&mut self, r: FRect, radius: f32, c: Color, alpha: f32) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let rad = clamp_radius(r, radius);
        let n = segments(rad);
        let (solid, clear) = (rgba(c, alpha), rgba(c, 0.0));
        let inner = outline(r, rad, -0.5, n);
        let len = inner.len() as i32;
        let centre = self.push([r.x + r.w / 2.0, r.y + r.h / 2.0], solid);
        let a = self.push_loop(&inner, solid);
        for i in 0..len {
            self.idx.extend_from_slice(&[centre, a + i, a + (i + 1) % len]);
        }
        let b = self.push_loop(&outline(r, rad, 0.5, n), clear);
        self.band(a, b, len);
    }

    /// A ring of width t inside r's edge (the focus ring)
    pub fn ring(&mut self, r: FRect, radius: f32, t: f32, c: Color, alpha: f32) {
        if r.w <= 0.0 || r.h <= 0.0 || t <= 0.0 {
            return;
        }
        let rad = clamp_radius(r, radius);
        let n = segments(rad);
        let inner_r = FRect { x: r.x + t, y: r.y + t, w: (r.w - 2.0 * t).max(0.0), h: (r.h - 2.0 * t).max(0.0) };
        let inner_rad = (rad - t).max(0.5);
        // Thinner than the fringe: the ring fades instead of vanishing
        let (solid, clear) = (rgba(c, alpha * t.min(1.0)), rgba(c, 0.0));
        let o_out = self.push_loop(&outline(r, rad, 0.5, n), clear);
        let o_in = self.push_loop(&outline(r, rad, -0.5, n), solid);
        let i_out = self.push_loop(&outline(inner_r, inner_rad, 0.5, n), solid);
        let i_in = self.push_loop(&outline(inner_r, inner_rad, -0.5, n), clear);
        let len = 4 * (n as i32 + 1);
        self.band(o_out, o_in, len);
        self.band(o_in, i_out, len);
        self.band(i_out, i_in, len);
    }

    /// The outside of r's rounded corners in c (an image under it gets round corners on a plain ground)
    pub fn corner_mask(&mut self, r: FRect, radius: f32, c: Color) {
        if r.w <= 0.0 || r.h <= 0.0 || radius < 1.0 {
            return;
        }
        let rad = clamp_radius(r, radius);
        let n = segments(rad);
        let (solid, clear) = (rgba(c, 1.0), rgba(c, 0.0));
        let outer = outline(r, rad, 0.5, n);
        let inner = outline(r, rad, -0.5, n);
        let corners = [[r.x, r.y], [r.x + r.w, r.y], [r.x + r.w, r.y + r.h], [r.x, r.y + r.h]];
        for (k, corner) in corners.iter().enumerate() {
            let arc = k * (n + 1)..(k + 1) * (n + 1);
            let p = self.push(*corner, solid);
            let a = self.push_loop(&outer[arc.clone()], solid);
            let b = self.push_loop(&inner[arc], clear);
            for i in 0..n as i32 {
                self.idx.extend_from_slice(&[p, a + i, a + i + 1]);
                self.idx.extend_from_slice(&[a + i, a + i + 1, b + i, b + i, a + i + 1, b + i + 1]);
            }
        }
    }

    /// r in colour c from alpha a0 to a1 (top to bottom, or left to right)
    pub fn gradient(&mut self, r: FRect, c: Color, a0: f32, a1: f32, vertical: bool) {
        let (c0, c1) = (rgba(c, a0), rgba(c, a1));
        let (tl, tr, br, bl) = if vertical { (c0, c0, c1, c1) } else { (c0, c1, c1, c0) };
        let a = self.push([r.x, r.y], tl);
        self.push([r.x + r.w, r.y], tr);
        self.push([r.x + r.w, r.y + r.h], br);
        self.push([r.x, r.y + r.h], bl);
        self.idx.extend_from_slice(&[a, a + 1, a + 2, a, a + 2, a + 3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };

    fn fr(x: f32, y: f32, w: f32, h: f32) -> FRect {
        FRect { x, y, w, h }
    }

    /// The mesh's alpha at a point (barycentric interpolation inside its triangles; max over overlaps)
    fn alpha_at(m: &Mesh, p: [f32; 2]) -> f32 {
        let mut best = 0.0f32;
        for t in m.idx.as_chunks::<3>().0 {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| &m.verts[i as usize]);
            let d = (b.pos[1] - c.pos[1]) * (a.pos[0] - c.pos[0]) + (c.pos[0] - b.pos[0]) * (a.pos[1] - c.pos[1]);
            if d.abs() < 1e-9 {
                continue;
            }
            let l1 = ((b.pos[1] - c.pos[1]) * (p[0] - c.pos[0]) + (c.pos[0] - b.pos[0]) * (p[1] - c.pos[1])) / d;
            let l2 = ((c.pos[1] - a.pos[1]) * (p[0] - c.pos[0]) + (a.pos[0] - c.pos[0]) * (p[1] - c.pos[1])) / d;
            let l3 = 1.0 - l1 - l2;
            if l1 >= -1e-4 && l2 >= -1e-4 && l3 >= -1e-4 {
                best = best.max(l1 * a.color[3] + l2 * b.color[3] + l3 * c.color[3]);
            }
        }
        best
    }

    #[test]
    fn outlines_have_one_length_per_segment_count_and_run_round_the_corners() {
        let r = fr(10.0, 20.0, 200.0, 100.0);
        let o = outline(r, 12.0, 0.0, 4);
        assert_eq!(o.len(), 20);
        // Top-left corner's left end and the top edge's start
        assert!((o[0][0] - 10.0).abs() < 1e-4 && (o[0][1] - 32.0).abs() < 1e-4, "{:?}", o[0]);
        assert!((o[4][0] - 22.0).abs() < 1e-4 && (o[4][1] - 20.0).abs() < 1e-4, "{:?}", o[4]);
        // Every point stays within the rect (offset 0)
        assert!(o.iter().all(|p| p[0] >= 10.0 - 1e-3 && p[0] <= 210.0 + 1e-3 && p[1] >= 20.0 - 1e-3 && p[1] <= 120.0 + 1e-3));
        assert_eq!(outline(r, 3.0, 0.5, 4).len(), o.len());
        assert!(segments(1.0) >= 2 && segments(24.0) > segments(4.0) && segments(10_000.0) == 16);
    }

    #[test]
    fn a_rounded_rect_is_solid_inside_clear_outside_and_round_at_the_corner() {
        let mut m = Mesh::default();
        let r = fr(100.5, 50.25, 384.0, 216.0);
        m.round_rect(r, 24.0, WHITE, 1.0);
        assert!(m.idx.len() % 3 == 0 && m.idx.iter().all(|&i| (i as usize) < m.verts.len()));
        assert!((alpha_at(&m, [300.0, 150.0]) - 1.0).abs() < 1e-3, "centre");
        assert!((alpha_at(&m, [101.5, 150.0]) - 1.0).abs() < 1e-3, "just inside the left edge");
        assert_eq!(alpha_at(&m, [99.0, 150.0]), 0.0, "outside");
        // The very corner of the box is outside the rounding; a point on the arc is half covered
        assert_eq!(alpha_at(&m, [101.0, 51.0]), 0.0, "corner cut off");
        let d = 24.0 / std::f32::consts::SQRT_2;
        let on_arc = [r.x + 24.0 - d, r.y + 24.0 - d];
        assert!((alpha_at(&m, on_arc) - 0.5).abs() < 0.1, "antialiased arc: {}", alpha_at(&m, on_arc));
    }

    #[test]
    fn a_huge_radius_makes_a_pill_and_tiny_shapes_stay_sane() {
        let mut m = Mesh::default();
        m.round_rect(fr(0.0, 0.0, 200.0, 40.0), 999.0, WHITE, 1.0);
        assert!((alpha_at(&m, [20.0, 20.0]) - 1.0).abs() < 1e-3);
        assert_eq!(alpha_at(&m, [2.0, 2.0]), 0.0, "pill ends are round");
        let mut t = Mesh::default();
        t.round_rect(fr(0.0, 0.0, 0.0, 10.0), 4.0, WHITE, 1.0);
        assert!(t.verts.is_empty());
        t.round_rect(fr(0.0, 0.0, 3.0, 3.0), 4.0, WHITE, 1.0);
        assert!(t.verts.iter().all(|v| v.pos.iter().all(|c| c.is_finite())));
    }

    #[test]
    fn a_ring_is_hollow() {
        let mut m = Mesh::default();
        m.ring(fr(0.0, 0.0, 300.0, 200.0), 30.0, 6.0, WHITE, 0.9);
        assert!((alpha_at(&m, [3.0, 100.0]) - 0.9).abs() < 1e-3, "in the band");
        assert_eq!(alpha_at(&m, [150.0, 100.0]), 0.0, "hollow middle");
        assert_eq!(alpha_at(&m, [-2.0, 100.0]), 0.0, "outside");
        assert!(alpha_at(&m, [7.0, 100.0]) < 0.5, "past the band's inner edge");
    }

    #[test]
    fn the_corner_mask_covers_only_outside_the_rounding() {
        let mut m = Mesh::default();
        let r = fr(0.0, 0.0, 100.0, 100.0);
        m.corner_mask(r, 20.0, WHITE);
        assert!((alpha_at(&m, [0.5, 0.5]) - 1.0).abs() < 1e-3, "the cut-off corner is painted");
        assert!((alpha_at(&m, [99.5, 99.5]) - 1.0).abs() < 1e-3);
        assert_eq!(alpha_at(&m, [50.0, 50.0]), 0.0, "the middle is left alone");
        assert_eq!(alpha_at(&m, [10.0, 10.0]), 0.0, "inside the arc");
        assert_eq!(alpha_at(&m, [50.0, 0.5]), 0.0, "the straight edges are left alone");
    }

    #[test]
    fn gradients_run_from_a0_to_a1() {
        let mut m = Mesh::default();
        m.gradient(fr(0.0, 0.0, 100.0, 200.0), WHITE, 0.0, 0.8, true);
        assert!(alpha_at(&m, [50.0, 1.0]) < 0.01);
        assert!((alpha_at(&m, [50.0, 100.0]) - 0.4).abs() < 0.01);
        let mut h = Mesh::default();
        h.gradient(fr(0.0, 0.0, 100.0, 200.0), WHITE, 0.7, 0.0, false);
        assert!((alpha_at(&h, [25.0, 100.0]) - 0.525).abs() < 0.01);
    }
}
