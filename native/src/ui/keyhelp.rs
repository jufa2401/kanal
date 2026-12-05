//! The key help overlay (src/dr/ui/keyhelp.ts + bolli.css `.bd-keys*`): the remote drawn on the left with the keys that
//! do something ringed, and on the right the keys for the current screen, the keys that work everywhere and the
//! colour keys. What it says is `misc::keyhelp::HelpContent` (Danish texts, both remotes' key positions); this draws
//! it over everything, a playing picture continuing under it. The web app's sizes x 1.5 (1280x720 -> 1920x1080).
//!
//! Not drawn: letter spacing, and the remote's icons are simple shapes (the web app uses SVG icons).

use super::gfx::{Gfx, font, grown, rect, rgba, white};
use super::theme::{H, W};
use crate::misc::keyhelp::{HelpContent, REMOTE, REMOTE_GTV, REMOTE_LABELS, RemoteKey, colour_pill_x};
use crate::misc::keymap::RemoteKind;
use crate::sdl::Color;

/// The web app's pixels on the 1080p canvas
fn s(v: i32) -> i32 {
    (v * 3 + 1) / 2
}

const PANEL: Color = rgba(11, 11, 13, 242);
const BODY: Color = rgba(0x1d, 0x1e, 0x22, 255);
const PAD_ROW: Color = rgba(0x17, 0x18, 0x1b, 255);
const KEY_BG: Color = rgba(0x2b, 0x2d, 0x33, 255);
const POWER: Color = rgba(0xb7, 0x32, 0x2d, 255);
const OK_BG: Color = rgba(0x3a, 0x3c, 0x44, 255);
const COLOURS: [Color; 4] = [rgba(0xe2, 0x45, 0x3b, 255), rgba(0x2f, 0xb3, 0xa2, 255), rgba(0xe6, 0xbb, 0x2e, 255), rgba(0x3b, 0x88, 0xde, 255)];

const F_HEAD: super::gfx::Font = font(22, true);
const F_NAME: super::gfx::Font = font(27, true);
const F_LINE: super::gfx::Font = font(27, false);
const F_HINT: super::gfx::Font = font(22, true);
const F_KEY: super::gfx::Font = font(23, true);
const F_KEY_WORD: super::gfx::Font = font(17, true);
const F_KEY_SMALL: super::gfx::Font = font(12, true);
const F_LABEL: super::gfx::Font = font(12, true);

/// A line of the text column: 24 px line, 10 px below it
const LINE_H: i32 = 36;
const LINE_GAP: i32 = 15;
/// Left of the text column, and its width
const TEXT_X: i32 = 630;
const TEXT_W: i32 = 1170;
/// The key's name column (190 + 12) and, in the colour part, a half (390) with the dot (38 + 14) and name (56 + 12)
const NAME_W: i32 = 285;
const NAME_GAP: i32 = 18;

pub fn draw(gfx: &mut Gfx, c: &HelpContent) {
    gfx.fill(rect(0, 0, W, H), PANEL);
    match c.kind {
        RemoteKind::Lg => draw_lg(gfx, c.colours_on),
        RemoteKind::Gtv => draw_gtv(gfx),
    }
    draw_text(gfx, c);
    let hw = gfx.measure(F_HINT, &c.hint);
    gfx.text(F_HINT, &c.hint, W - s(80) - hw, H - s(40) - 27, white(0.5));
}

// ---- the remotes

fn draw_lg(gfx: &mut Gfx, colours_on: bool) {
    let (ox, oy) = (s(96), s(8));
    gfx.round_fill(rect(ox, oy, s(248), s(704)), s(90), BODY);
    for r in 0..4 {
        gfx.round_fill(rect(ox + s(24), oy + s(70 + r * 38), s(200), s(32)), s(16), PAD_ROW);
    }
    for k in REMOTE.iter() {
        draw_key(gfx, ox, oy, k);
    }
    for (x, y, w, text) in REMOTE_LABELS.iter() {
        let tw = gfx.measure(F_LABEL, text);
        gfx.text_in(F_LABEL, text, ox + s(*x) + (s(*w) - tw) / 2, oy + s(*y), 15, white(0.3));
    }
    draw_wheel(gfx, ox + s(52), oy + s(380));
    for (i, colour) in COLOURS.iter().enumerate() {
        let r = rect(ox + s(colour_pill_x(i)), oy + s(620), s(42), s(18));
        if colours_on {
            gfx.round_ring(grown(r, 3), r.h / 2 + 3, 3, white(0.9));
            gfx.round_fill(r, r.h / 2, *colour);
        } else {
            gfx.round_fill(r, r.h / 2, super::gfx::faded(*colour, 0.35));
        }
    }
}

fn draw_gtv(gfx: &mut Gfx) {
    let (ox, oy) = (s(130), s(64));
    gfx.round_fill(rect(ox, oy, s(180), s(592)), s(90), BODY);
    draw_wheel(gfx, ox + s(18), oy + s(34));
    for k in REMOTE_GTV.iter() {
        draw_key(gfx, ox, oy, k);
    }
}

/// The arrows and OK (they always do something): a ring round the wheel
fn draw_wheel(gfx: &mut Gfx, x: i32, y: i32) {
    let d = s(144);
    let wheel = rect(x, y, d, d);
    gfx.round_ring(grown(wheel, 3), d / 2 + 3, 3, white(0.9));
    gfx.round_fill(wheel, d / 2, KEY_BG);
    let ok = rect(x + s(45), y + s(45), s(54), s(54));
    gfx.round_fill(ok, ok.w / 2, OK_BG);
    let tw = gfx.measure(F_KEY, "OK");
    gfx.text_in(F_KEY, "OK", ok.x + (ok.w - tw) / 2, ok.y, ok.h, white(1.0));
    // 12 wide, 9 deep triangles at the wheel's edges
    let (cx, cy) = (x + d / 2, y + d / 2);
    let (tw, th) = (s(12), s(9));
    triangle(gfx, Dir::Up, cx, y + s(14), tw, th, white(1.0));
    triangle(gfx, Dir::Down, cx, y + d - s(14) - th, tw, th, white(1.0));
    triangle(gfx, Dir::Left, x + s(14), cy, tw, th, white(1.0));
    triangle(gfx, Dir::Right, x + d - s(14) - th, cy, tw, th, white(1.0));
}

#[derive(Clone, Copy)]
enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// A filled triangle pointing `dir`: `base` wide, `depth` deep. Up/Down: `at` is the centre x and the top y; Left/Right:
/// the left x and the centre y.
fn triangle(gfx: &mut Gfx, dir: Dir, at_a: i32, at_b: i32, base: i32, depth: i32, c: Color) {
    for i in 0..depth {
        // Grows from the apex to the base
        let w = (base * (i + 1) / depth).max(1);
        match dir {
            Dir::Up => gfx.fill(rect(at_a - w / 2, at_b + i, w, 1), c),
            Dir::Down => gfx.fill(rect(at_a - w / 2, at_b + depth - 1 - i, w, 1), c),
            Dir::Left => gfx.fill(rect(at_a + i, at_b - w / 2, 1, w), c),
            Dir::Right => gfx.fill(rect(at_a + depth - 1 - i, at_b - w / 2, 1, w), c),
        }
    }
}

fn key_font(k: &RemoteKey) -> (super::gfx::Font, i32) {
    match k.cls {
        "word" => (F_KEY_WORD, 17),
        "small" => (F_KEY_SMALL, 12),
        _ => (F_KEY, 23),
    }
}

/// One key of the remote at the remote's origin (ox, oy): used keys ringed and bright, the rest faint
fn draw_key(gfx: &mut Gfx, ox: i32, oy: i32, k: &RemoteKey) {
    let r = rect(ox + s(k.x), oy + s(k.y), s(k.w), s(k.h));
    let radius = r.w.min(r.h) / 2;
    if k.used {
        gfx.round_ring(grown(r, 3), radius + 3, 3, white(0.9));
    }
    gfx.round_fill(r, radius, if k.cls == "power" { POWER } else { KEY_BG });
    let colour = if k.used {
        white(1.0)
    } else if k.cls == "power" {
        white(0.85)
    } else {
        white(0.35)
    };
    let (f, px) = key_font(k);
    match k.parts {
        [] => {}
        [one] => draw_part(gfx, one, f, r.x + r.w / 2, r.y, r.h, colour),
        parts => {
            // Stacked: each part on a line of 1.15 x the font (an icon: 15 px and 5 px above and below), centred together
            let heights: Vec<i32> = parts.iter().map(|p| if p.starts_with('@') { s(25) } else { px * 115 / 100 }).collect();
            let mut y = r.y + (r.h - heights.iter().sum::<i32>()) / 2;
            for (p, h) in parts.iter().zip(heights) {
                draw_part(gfx, p, f, r.x + r.w / 2, y, h, colour);
                y += h;
            }
        }
    }
}

/// A word or an icon (`@name`) centred on cx in a box of height h from top
fn draw_part(gfx: &mut Gfx, part: &str, f: super::gfx::Font, cx: i32, top: i32, h: i32, c: Color) {
    match part.strip_prefix('@') {
        Some(icon) => draw_icon(gfx, icon, cx, top + h / 2, c),
        None => {
            let w = gfx.measure(f, part);
            gfx.text_in(f, part, cx - w / 2, top, h, c);
        }
    }
}

/// The remote's icons as simple shapes in a 23 px box centred on (cx, cy)
fn draw_icon(gfx: &mut Gfx, name: &str, cx: i32, cy: i32, c: Color) {
    let u = s(15);
    let (l, t) = (cx - u / 2, cy - u / 2);
    let dot = |gfx: &mut Gfx, x: i32, y: i32, d: i32| gfx.round_fill(rect(x, y, d, d), d / 2, c);
    match name {
        "up" => triangle(gfx, Dir::Up, cx, cy - s(4), s(10), s(7), c),
        "down" => triangle(gfx, Dir::Down, cx, cy - s(3), s(10), s(7), c),
        "power" => {
            gfx.round_ring(rect(l + 2, t + 4, u - 4, u - 4), (u - 4) / 2, 3, c);
            gfx.fill(rect(cx - 1, t, 3, u / 2), c);
        }
        "mic" => {
            gfx.round_fill(rect(cx - s(3), t, s(6), s(9)), s(3), c);
            gfx.fill(rect(cx - 1, t + s(10), 3, s(3)), c);
            gfx.fill(rect(cx - s(3), t + s(13), s(6), 2), c);
        }
        "mute" | "volume" => {
            gfx.fill(rect(l, cy - s(2), s(4), s(4)), c);
            triangle(gfx, Dir::Left, l + s(4), cy, s(10), s(5), c);
            if name == "mute" {
                for k in 0..s(5) {
                    dot(gfx, cx + s(3) + k, cy - s(3) + k, 3);
                    dot(gfx, cx + s(3) + k, cy + s(2) - k, 3);
                }
            }
        }
        "quick" => {
            for row in 0..3 {
                for col in 0..3 {
                    dot(gfx, l + col * s(5), t + row * s(5), 4);
                }
            }
        }
        "home" => {
            triangle(gfx, Dir::Up, cx, t, u, s(7), c);
            gfx.fill(rect(l + s(2), t + s(7), u - s(4), s(7)), c);
        }
        "input" => {
            gfx.round_ring(rect(l, t + 2, u, u - 4), 4, 3, c);
            triangle(gfx, Dir::Right, cx - s(3), cy, s(6), s(5), c);
        }
        "settings" => {
            gfx.round_ring(rect(l + 2, t + 2, u - 4, u - 4), (u - 4) / 2, 4, c);
            dot(gfx, cx - 3, cy - 3, 6);
        }
        "back" => {
            triangle(gfx, Dir::Left, l, cy, s(9), s(6), c);
            gfx.fill(rect(l + s(6), cy - 1, s(9), 3), c);
        }
        _ => {}
    }
}

// ---- the text column

/// Section heading: 15 px bold capitals, dim; 12 px below
fn head(gfx: &mut Gfx, y: &mut i32, text: &str) {
    gfx.text_in(F_HEAD, &text.to_uppercase(), TEXT_X, *y, 27, white(0.55));
    *y += 27 + 18;
}

/// A divider (12 above, collapsed with the last line's 10; 22 below)
fn rule(gfx: &mut Gfx, y: &mut i32) {
    // The last line's margin is already in y: the rule's own (18) is the larger, so it replaces it
    *y += 18 - LINE_GAP;
    gfx.fill(rect(TEXT_X, *y, TEXT_W, 2), white(0.12));
    *y += 2 + 33;
}

/// Lines of "key: what it does"; the text wraps in its column, further lines under the first
fn lines(gfx: &mut Gfx, y: &mut i32, list: &[(String, String)], alpha: f32) {
    for (name, text) in list {
        let wrapped = gfx.wrap(F_LINE, text, TEXT_W - NAME_W - NAME_GAP, 3);
        gfx.text_in(F_NAME, name, TEXT_X, *y, LINE_H, white(alpha));
        for (i, l) in wrapped.iter().enumerate() {
            gfx.text_in(F_LINE, l, TEXT_X + NAME_W + NAME_GAP, *y + i as i32 * LINE_H, LINE_H, white(0.86 * alpha));
        }
        *y += wrapped.len().max(1) as i32 * LINE_H + LINE_GAP;
    }
}

/// The four colour keys in two columns, each starting with its colour's dot
fn colour_lines(gfx: &mut Gfx, y: &mut i32, list: &[(String, String)], on: bool) {
    let alpha = if on { 1.0 } else { 0.4 };
    let half = s(390);
    for (row, pair) in list.chunks(2).enumerate() {
        let mut tallest = 1;
        for (col, (name, text)) in pair.iter().enumerate() {
            let x = TEXT_X + col as i32 * half;
            let i = row * 2 + col;
            gfx.round_fill(rect(x, *y + 8, s(38), s(20)), s(10), super::gfx::faded(COLOURS[i], alpha));
            let nx = x + s(38) + s(14);
            gfx.text_in(F_NAME, name, nx, *y, LINE_H, white(alpha));
            let tx = nx + s(56) + NAME_GAP;
            let wrapped = gfx.wrap(F_LINE, text, x + half - s(18) - tx, 3);
            for (k, l) in wrapped.iter().enumerate() {
                gfx.text_in(F_LINE, l, tx, *y + k as i32 * LINE_H, LINE_H, white(0.86 * alpha));
            }
            tallest = tallest.max(wrapped.len() as i32);
        }
        *y += tallest * LINE_H + LINE_GAP;
    }
}

fn draw_text(gfx: &mut Gfx, c: &HelpContent) {
    let mut y = s(56);
    head(gfx, &mut y, &c.here_title);
    lines(gfx, &mut y, &c.here, 1.0);
    rule(gfx, &mut y);
    head(gfx, &mut y, "Overalt");
    lines(gfx, &mut y, &c.everywhere, 1.0);
    if let Some(title) = &c.colour_title {
        rule(gfx, &mut y);
        head(gfx, &mut y, title);
        colour_lines(gfx, &mut y, &c.colours, c.colours_on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::keymap::RemoteKind;

    #[test]
    fn pixels_are_the_web_apps_times_one_and_a_half() {
        assert_eq!((s(0), s(10), s(15), s(56), s(96)), (0, 15, 23, 84, 144));
        // The remote: 704 high from 8 fits the 720 high web screen, so 1056 from 12 fits 1080
        assert!(s(8) + s(704) <= H);
        assert_eq!(TEXT_X, s(420));
        assert_eq!(TEXT_W, s(780));
        assert_eq!((NAME_W, NAME_GAP), (s(190), s(12)));
    }

    #[test]
    fn both_remotes_fit_the_screen() {
        for k in REMOTE.iter() {
            assert!(s(96) + s(k.x + k.w) <= s(96 + 248) && s(8) + s(k.y + k.h) <= s(8 + 704), "{:?}", k.parts);
        }
        for k in REMOTE_GTV.iter() {
            assert!(s(130) + s(k.x + k.w) <= s(130 + 180) + 20 && s(64) + s(k.y + k.h) <= s(64 + 592), "{:?}", k.parts);
        }
        assert!(s(8 + 620 + 18) < s(8 + 704));
    }

    #[test]
    fn the_stacked_parts_are_what_the_drawing_lists() {
        let rockers: Vec<usize> = REMOTE.iter().filter(|k| k.parts.len() > 1).map(|k| k.parts.len()).collect();
        assert_eq!(rockers, [2, 3, 3, 2]);
        // The panel has the same remote as the content says
        let c = crate::misc::keyhelp::compose(crate::misc::keyhelp::HelpPlace::Search, &[], true, RemoteKind::Lg, false);
        assert_eq!(c.colours.len(), COLOURS.len());
    }
}
