//! DR's subtitles on the overlay (the web app's SubtitleView, src/player/subtitles.ts, and `.vod-subtitles` in
//! bolli.css): the cue text centred at the bottom, each line on its own dark box, raised above the info bar
//! while that shows. The cues come from `subtitles::SubtitleTrack::text_at`; the style numbers are
//! `subtitles::style`.

use super::gfx::{Gfx, rect, rgba};
use super::theme::*;
use crate::sdl::Rect;
use crate::subtitles::style;

/// How many lines a cue's line may wrap to
const WRAP_LINES: usize = 3;
/// The raise follows the info bar over this long (the web app's .2 s transition)
pub const RAISE_MS: u64 = 200;

/// The widest a line of text may be: between the side margins, less the box padding
pub fn max_text_width() -> i32 {
    W - 2 * style::SIDE_MARGIN - 2 * style::PAD_X
}

/// The boxes behind the lines of text, top to bottom, centred on the screen; the block's bottom edge is
/// BOTTOM_MARGIN above the screen's bottom, raised by `raise` px. widths: each line's text width.
pub fn boxes(widths: &[i32], raise: i32) -> Vec<Rect> {
    let n = widths.len() as i32;
    let bottom = H - style::BOTTOM_MARGIN - raise;
    widths
        .iter()
        .enumerate()
        .map(|(k, &w)| {
            let w = w + 2 * style::PAD_X;
            rect((W - w) / 2, bottom - (n - k as i32) * style::LINE_HEIGHT, w, style::LINE_HEIGHT)
        })
        .collect()
}

/// Draws a cue's text (lines joined with '\n'), raise: px above the resting place
pub fn draw(gfx: &mut Gfx, text: &str, raise: i32) {
    let mut lines: Vec<String> = Vec::new();
    for source in text.split('\n') {
        if source.trim().is_empty() {
            continue;
        }
        lines.extend(gfx.wrap(F_SUBTITLE, source, max_text_width(), WRAP_LINES));
    }
    let widths: Vec<i32> = lines.iter().map(|l| gfx.measure(F_SUBTITLE, l)).collect();
    let (r, g, b, a) = style::BACKGROUND;
    for (line, bx) in lines.iter().zip(boxes(&widths, raise)) {
        gfx.round_fill(bx, style::RADIUS, rgba(r, g, b, a));
        gfx.text_in(F_SUBTITLE, line, bx.x + style::PAD_X, bx.y, bx.h, rgba(255, 255, 255, 255));
    }
}

/// The raise (px) `ms` after the info bar's showing changed: eased from `from` to `to` over RAISE_MS
pub fn raise_at(from: i32, to: i32, ms: u64) -> i32 {
    if ms >= RAISE_MS {
        return to;
    }
    let t = ms as f32 / RAISE_MS as f32;
    from + ((to - from) as f32 * super::anim::ease(t)).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_stack_up_from_the_bottom_margin() {
        let b = boxes(&[400, 200], 0);
        assert_eq!(b.len(), 2);
        // The last line's box ends 90 px above the screen's bottom; each is 69 tall; centred, padded 18 each side
        assert_eq!(b[1].y + b[1].h, 1080 - 90);
        assert_eq!(b[0].y + b[0].h, b[1].y);
        assert_eq!((b[0].w, b[1].w), (436, 236));
        assert_eq!(b[0].x, (1920 - 436) / 2);
        assert_eq!(b[1].x, (1920 - 236) / 2);
    }

    #[test]
    fn raised_while_the_bar_shows() {
        let rest = boxes(&[300], 0)[0];
        let up = boxes(&[300], style::RAISE_WITH_BAR)[0];
        assert_eq!(rest.y - up.y, 225);
        assert_eq!(up.y + up.h, 1080 - 90 - 225);
    }

    #[test]
    fn text_width_is_the_margins_less_padding() {
        assert_eq!(max_text_width(), 1920 - 360 - 36);
    }

    #[test]
    fn the_raise_eases_over_a_fifth_of_a_second() {
        assert_eq!(raise_at(0, 225, 0), 0);
        assert_eq!(raise_at(0, 225, 200), 225);
        assert_eq!(raise_at(0, 225, 5000), 225);
        let mid = raise_at(0, 225, 100);
        assert!(mid > 100 && mid < 225);
        // Down again
        assert_eq!(raise_at(225, 0, 200), 0);
        assert!(raise_at(225, 0, 100) < 125);
    }
}
