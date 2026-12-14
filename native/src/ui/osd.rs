//! The players' info bar along the bottom (src/player/osd.ts; the theme draws it on a dark gradient): a small label
//! (the series), the title, the time beside a progress bar (with a marker for a pending seek), the description when
//! the user opened the bar (not when it appears by itself on a seek), a line for the keys (led by the playing
//! quality, e.g. "1080p · 50 fps") and a message line for problems. It hides after a few seconds unless the player
//! wants it to stay (`OsdTimer::tick`'s `stay`).

use super::gfx::{Gfx, rect, rgba, white};
use super::theme::*;
use super::view::Ctx;
use super::widgets::draw_bar;

/// How long the bar stays after it was last shown
pub const SHOW_MS: u64 = 5000;

/// When the bar shows and hides (the clock is the caller's, in ms)
#[derive(Debug, Default)]
pub struct OsdTimer {
    shown: bool,
    shown_at: u64,
    /// The user asked for the bar (Up, Blue): it shows the description, until it hides
    asked: bool,
}

impl OsdTimer {
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Shown at the user's request (with the description)
    pub fn asked(&self) -> bool {
        self.shown && self.asked
    }

    /// Shows the bar (again: the time starts over). with_text: the user asked for it; the description stays until
    /// the bar hides, whatever shows the bar meanwhile.
    pub fn show(&mut self, now: u64, with_text: bool) {
        self.asked = self.asked || with_text;
        self.shown = true;
        self.shown_at = now;
    }

    pub fn hide(&mut self) {
        self.shown = false;
        self.asked = false;
    }

    /// Time is up: hides, or (stay) waits another SHOW_MS. True when it hid.
    pub fn tick(&mut self, now: u64, stay: bool) -> bool {
        if !self.shown || now.saturating_sub(self.shown_at) < SHOW_MS {
            return false;
        }
        if stay {
            self.shown_at = now;
            false
        } else {
            self.hide();
            true
        }
    }
}

/// What the bar says
#[derive(Debug, Default, Clone, PartialEq)]
pub struct OsdContent {
    /// The small line over the title (an episode's series line)
    pub label: String,
    /// A channel's logo (URL) left of the label, 66 px; '' for none (live)
    pub logo: String,
    pub title: String,
    /// "12:03 / 58:10"
    pub time: String,
    /// The filled part of the bar, 0..1
    pub share: f32,
    /// Where a pending seek lands, 0..1
    pub marker: Option<f32>,
    /// Shown only when the user asked for the bar
    pub description: String,
    pub show_description: bool,
    /// The keys, or "Henter …"
    pub line: String,
    /// "1080p  ·  50 fps" while a picture is decoded; '' hides the tag
    pub quality: String,
    pub message: String,
    /// Scrubbing: the label, title and description make way for the preview card (`views/scrub.rs`)
    pub scrubbing: bool,
}

/// The bar's side and bottom padding (the players line things up with it, e.g. the skip button)
pub const PAD_X: i32 = 84;
const PAD_TOP: i32 = 180;
pub const PAD_BOTTOM: i32 = 66;
const HEAD_H: i32 = 66;
const TITLE_GAP: i32 = 18;
const TITLE_H: i32 = 62;
const TIME_GAP: i32 = 24;
const TIME_H: i32 = 30;
const TEXT_GAP: i32 = 21;
const TEXT_LINE: i32 = 42;
/// The description's longest (bolli.css: 4 lines)
const TEXT_LINES: usize = 4;
const TEXT_W: i32 = 1470;
const LINE_GAP: i32 = 18;
const LINE_H: i32 = 33;
const MSG_GAP: i32 = 12;
const MSG_H: i32 = 34;
/// The time's box, then the bar (1000 x 5 in the web app's units)
const TIME_W: i32 = 210;
const BAR_W: i32 = 1500;
const BAR_H: i32 = 8;

/// Where each part of the bar goes (screen px); bottom-anchored, so more text grows it upwards
#[derive(Debug, PartialEq)]
pub struct OsdLayout {
    /// The gradient's top
    pub top: i32,
    pub head_y: i32,
    pub title_y: i32,
    pub time_y: i32,
    pub text_y: Option<i32>,
    pub line_y: i32,
    pub message_y: Option<i32>,
}

/// The progress bar's place in a layout (the scrub card centres over its marker)
pub fn bar_rect(l: &OsdLayout) -> crate::sdl::Rect {
    rect(PAD_X + TIME_W, l.time_y + (TIME_H - BAR_H) / 2, BAR_W, BAR_H)
}

/// text_lines: the description's lines (0: not shown)
pub fn layout(text_lines: usize, message: bool) -> OsdLayout {
    let text_h = if text_lines > 0 { TEXT_GAP + text_lines as i32 * TEXT_LINE } else { 0 };
    let msg_h = if message { MSG_GAP + MSG_H } else { 0 };
    let content = HEAD_H + TITLE_GAP + TITLE_H + TIME_GAP + TIME_H + text_h + LINE_GAP + LINE_H + msg_h;
    let top = H - PAD_BOTTOM - content - PAD_TOP;
    let head_y = top + PAD_TOP;
    let title_y = head_y + HEAD_H + TITLE_GAP;
    let time_y = title_y + TITLE_H + TIME_GAP;
    let mut y = time_y + TIME_H;
    let text_y = (text_lines > 0).then(|| {
        let t = y + TEXT_GAP;
        y = t + text_lines as i32 * TEXT_LINE;
        t
    });
    let line_y = y + LINE_GAP;
    let message_y = message.then_some(line_y + LINE_H + MSG_GAP);
    OsdLayout { top, head_y, title_y, time_y, text_y, line_y, message_y }
}

/// The description's lines as the bar shows them (none unless asked for)
fn description_lines(gfx: &mut Gfx, c: &OsdContent) -> Vec<String> {
    if c.show_description && !c.scrubbing && !c.description.is_empty() { gfx.wrap(F_OSD_TEXT, &c.description, TEXT_W, TEXT_LINES) } else { Vec::new() }
}

/// The layout the bar draws with for this content (the players place things over it)
pub fn layout_for(gfx: &mut Gfx, c: &OsdContent) -> OsdLayout {
    layout(description_lines(gfx, c).len(), !c.message.is_empty())
}

pub fn draw(ctx: &mut Ctx, c: &OsdContent) {
    let lines = description_lines(ctx.gfx, c);
    let l = layout(lines.len(), !c.message.is_empty());
    ctx.gfx.gradient_v(rect(0, l.top, W, H - l.top), rgba(0, 0, 0, 255), 0.0, 0.85);
    let mut label_x = PAD_X;
    if !c.logo.is_empty() {
        let logo = rect(PAD_X, l.head_y, HEAD_H, HEAD_H);
        if let Some((tex, fade)) = ctx.images.get(&c.logo) {
            ctx.gfx.image(tex, logo, fade);
        }
        label_x += HEAD_H + 21;
    }
    if !c.scrubbing {
        ctx.gfx.text_in(F_OSD_LABEL, &c.label, label_x, l.head_y, HEAD_H, white(0.6));
        let title = ctx.gfx.fit(F_OSD_TITLE, &c.title, W - 2 * PAD_X);
        ctx.gfx.text_in(F_OSD_TITLE, &title, PAD_X, l.title_y, TITLE_H, white(1.0));
    }
    ctx.gfx.text_in(F_OSD_TIME, &c.time, PAD_X, l.time_y, TIME_H, white(0.7));
    draw_bar(ctx.gfx, bar_rect(&l), c.share, c.marker);
    for (k, line) in lines.iter().enumerate() {
        ctx.gfx.text_in(F_OSD_TEXT, line, PAD_X, l.text_y.unwrap_or(0) + k as i32 * TEXT_LINE, TEXT_LINE, white(0.86));
    }
    let mut x = PAD_X;
    if !c.quality.is_empty() {
        let w = ctx.gfx.measure(F_OSD_TAG, &c.quality) + 24;
        let tag = rect(x, l.line_y, w, LINE_H);
        ctx.gfx.round_ring(tag, 8, 2, white(0.4));
        ctx.gfx.text_in(F_OSD_TAG, &c.quality, x + 12, l.line_y, LINE_H, white(0.8));
        x += w + 24;
    }
    ctx.gfx.text_in(F_OSD_LINE, &c.line, x, l.line_y, LINE_H, white(0.6));
    if let Some(y) = l.message_y {
        ctx.gfx.text_in(F_OSD_LINE, &c.message, PAD_X, y, MSG_H, rgba(0xff, 0x69, 0x61, 255));
    }
}

/// "1080p  ·  50 fps" (nothing until a picture is decoded)
pub fn quality_tag(height: u32, frame_rate: f32) -> String {
    if height == 0 {
        String::new()
    } else if frame_rate > 0.5 {
        format!("{height}p  ·  {} fps", frame_rate.round() as u32)
    } else {
        format!("{height}p")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_hides_after_five_seconds_unless_asked_to_stay() {
        let mut t = OsdTimer::default();
        assert!(!t.shown() && !t.tick(10_000, false));
        t.show(1000, false);
        assert!(t.shown() && !t.asked());
        assert!(!t.tick(5999, false) && t.shown());
        // Time is up but the player wants it (paused, a seek pending): it waits another 5 s from now
        assert!(!t.tick(6000, true) && t.shown());
        assert!(!t.tick(10_999, true) && t.shown());
        assert!(!t.tick(11_000, true));
        // Nothing holds it any more
        assert!(t.tick(16_000, false) && !t.shown());
    }

    #[test]
    fn showing_again_starts_the_time_over_and_the_description_request_lasts() {
        let mut t = OsdTimer::default();
        t.show(0, true);
        assert!(t.asked());
        // A seek shows the bar meanwhile: the description stays
        t.show(3000, false);
        assert!(t.asked());
        assert!(!t.tick(7999, false));
        assert!(t.tick(8000, false));
        // Hidden: the next showing is without the description again
        t.show(9000, false);
        assert!(t.shown() && !t.asked());
    }

    #[test]
    fn layout_is_anchored_to_the_bottom_and_grows_upwards() {
        let plain = layout(0, false);
        // content 66+18+62+24+30 + 18+33 = 251, with the paddings the bar starts at 1080 - 66 - 251 - 180
        assert_eq!(plain.top, 583);
        assert_eq!((plain.head_y, plain.title_y, plain.time_y, plain.line_y), (763, 847, 933, 981));
        assert_eq!(plain.text_y, None);
        assert_eq!(plain.line_y + 33 + 66, H);
        let full = layout(4, true);
        assert_eq!(full.top, 583 - (21 + 4 * 42) - (12 + 34));
        // The description sits between the time and the keys line, the message under it
        assert_eq!(full.text_y, Some(full.time_y + 30 + 21));
        assert_eq!(full.line_y, full.text_y.unwrap() + 4 * 42 + 18);
        assert_eq!(full.message_y, Some(full.line_y + 33 + 12));
        assert_eq!(full.message_y.unwrap() + 34 + 66, H);
    }

    #[test]
    fn quality_tag_text() {
        assert_eq!(quality_tag(0, 50.0), "");
        assert_eq!(quality_tag(1080, 50.0), "1080p  ·  50 fps");
        assert_eq!(quality_tag(720, 0.0), "720p");
        assert_eq!(quality_tag(1080, 25.0), "1080p  ·  25 fps");
    }
}
