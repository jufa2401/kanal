//! Scrubbing in the on-demand player (`docs/scrubbing.md`): the shared state machine (`core::scrub::Scrubber`)
//! and preview (`core::thumbs::Preview`), plus what the TV draws for them: a card centred over the bar's marker
//! with the keyframe at the target (432x243, the 640x360 I-frame scaled by SDL) and under it the target's time in
//! big type with how far it is from where the picture stands ("+1:30"). Without a preview (a title with no
//! I-frame playlist, an MP4) the card is only the time. The player (`views/player.rs`) sends the media commands:
//! the picture holds while scrubbing, one seek when it ends.

use crate::scrub::Scrubber;
use crate::sdl::Rect;
use crate::thumbs::{AHEAD, Preview, State};
use crate::ui::gfx::{Tex, rect, rgba, white};
use crate::ui::osd::{self, OsdLayout};
use crate::ui::theme::*;
use crate::ui::view::Ctx;
use crate::vod::clock;

/// The preview's size on screen (16:9)
pub const IMG_W: i32 = 432;
pub const IMG_H: i32 = 243;
const BORDER: i32 = 3;
/// Image, then the time row, then this gap to the bar's row
const ROW_GAP: i32 = 10;
const TIME_ROW: i32 = 58;
const BAR_GAP: i32 = 14;

/// Where the card's parts go for a marker at `share` (0..1) of the bar
pub struct CardLayout {
    /// The image (inside its border), when there is one
    pub image: Option<Rect>,
    /// The time row's top, and the x its text centres on
    pub time_y: i32,
    pub center_x: i32,
}

pub fn card_layout(l: &OsdLayout, share: f32, with_image: bool) -> CardLayout {
    let bar = osd::bar_rect(l);
    let x = bar.x + (share.clamp(0.0, 1.0) * bar.w as f32).round() as i32;
    let half = IMG_W / 2 + BORDER;
    let center_x = x.clamp(PAD + half, W - PAD - half);
    let time_y = l.time_y - BAR_GAP - TIME_ROW;
    let image = with_image.then(|| rect(center_x - IMG_W / 2, time_y - ROW_GAP - IMG_H, IMG_W, IMG_H));
    CardLayout { image, time_y, center_x }
}

/// The scrub of one player and its preview
#[derive(Default)]
pub struct Scrub {
    pub keys: Scrubber,
    pub preview: Preview,
    /// The shown frame as a texture, and its keyframe index
    tex: Option<(usize, Tex)>,
}

impl Scrub {
    pub fn active(&self) -> bool {
        self.keys.active()
    }

    /// A Left/Right press while the picture runs: the new target (seconds); the preview fetches it
    pub fn press(&mut self, ctx: &mut Ctx, dir: i32, now_ms: u64, current: f64, duration: f64, playing: bool) -> f64 {
        let target = self.keys.press(now_ms, dir, current, duration, playing);
        let ahead = self.keys.ahead(AHEAD);
        self.preview.want(ctx.jobs, target, &ahead);
        target
    }

    /// The scrub ended (committed or undone): the preview stops showing
    pub fn ended(&mut self, ctx: &mut Ctx) {
        self.preview.stop();
        self.drop_tex(ctx);
    }

    /// A new title (master: its HLS master's upstream address, None for an MP4 or a live archive)
    pub fn title(&mut self, ctx: &mut Ctx, master: Option<&str>) {
        self.keys.reset();
        match master {
            Some(m) => self.preview.open(m),
            None => self.preview.close(),
        }
        self.drop_tex(ctx);
    }

    /// Leaving the player: everything goes (the cache too)
    pub fn close(&mut self, ctx: &mut Ctx) {
        self.keys.reset();
        self.preview.close();
        self.drop_tex(ctx);
    }

    /// Every frame: the preview's finished work. True when what shows changed.
    pub fn update(&mut self, ctx: &mut Ctx) -> bool {
        self.preview.update(ctx.jobs)
    }

    /// For the player's redraw signature
    pub fn sig(&self) -> String {
        format!("{:?}|{:?}|{:?}", self.keys.target().map(|t| t as i64), self.preview.frame().map(|f| f.index), self.preview.state())
    }

    fn drop_tex(&mut self, ctx: &mut Ctx) {
        if let Some((_, t)) = self.tex.take() {
            ctx.gfx.drop_texture(t);
        }
    }

    /// The card over the bar (the bar itself is the info bar's, drawn with `scrubbing` set)
    pub fn draw(&mut self, ctx: &mut Ctx, l: &OsdLayout) {
        let (Some(target), Some(share), Some(delta)) = (self.keys.target(), self.keys.share(), self.keys.delta()) else { return };
        let state = self.preview.state();
        let c = card_layout(l, share, state != State::Absent);
        if let Some(img) = c.image {
            let frame = self.preview.frame().cloned();
            if let Some(f) = &frame {
                if self.tex.as_ref().map(|t| t.0) != Some(f.index) {
                    self.drop_tex(ctx);
                    let t = ctx.gfx.texture_rgba(f.width as i32, f.height as i32, &f.rgba);
                    self.tex = Some((f.index, t));
                }
            }
            let outer = rect(img.x - BORDER, img.y - BORDER, img.w + 2 * BORDER, img.h + 2 * BORDER);
            ctx.gfx.round_fill(outer, 9, white(0.92));
            match (&frame, &self.tex) {
                (Some(_), Some((_, t))) if !t.ptr.is_null() => ctx.gfx.image(t.ptr, img, 1.0),
                // Loading: a dark box until the first keyframe is in
                _ => ctx.gfx.fill(img, TILE_BG),
            }
        }
        let time = clock(target);
        let (tw, dw, gap) = (ctx.gfx.measure(F_SCRUB_TIME, &time), ctx.gfx.measure(F_SCRUB_DELTA, &delta), 18);
        let x = (c.center_x - (tw + gap + dw) / 2).clamp(PAD, W - PAD - (tw + gap + dw));
        ctx.gfx.text_in(F_SCRUB_TIME, &time, x, c.time_y, TIME_ROW, white(1.0));
        ctx.gfx.text_in(F_SCRUB_DELTA, &delta, x + tw + gap, c.time_y + 6, TIME_ROW, rgba(255, 255, 255, 160));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_centres_over_the_marker_and_stays_on_screen() {
        let l = osd::layout(0, false);
        let bar = osd::bar_rect(&l);
        let mid = card_layout(&l, 0.5, true);
        assert_eq!(mid.center_x, bar.x + bar.w / 2);
        let img = mid.image.unwrap();
        assert_eq!((img.w, img.h), (IMG_W, IMG_H));
        // Image, time row, bar: stacked upwards from the bar's row, inside the info bar's gradient
        assert_eq!(mid.time_y + TIME_ROW + BAR_GAP, l.time_y);
        assert_eq!(img.y + IMG_H + ROW_GAP, mid.time_y);
        assert!(img.y - BORDER >= l.top, "{} under the gradient top {}", img.y, l.top);
        // At the ends the card stops at the page margin
        for share in [0.0, 1.0, -3.0, 7.0] {
            let c = card_layout(&l, share, true);
            let i = c.image.unwrap();
            assert!(i.x - BORDER >= PAD && i.x + i.w + BORDER <= W - PAD, "share {share}: x {}", i.x);
        }
        assert!(card_layout(&l, 0.5, false).image.is_none());
    }
}
