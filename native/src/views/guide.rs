//! The Tv-guide (src/dr/views/guide.ts): every channel's programmes along a time axis. Up/Down change channel
//! (keeping the time), Left/Right move to the programme before or after; the 2.5-hour window follows the focus and
//! slides when it moves. Above the grid: the focused programme's text and a small live preview of the channel (the
//! video window placed under the box) when the programme is on now. The now line runs down through the rows; a
//! programme that began before the window keeps its title at the window's edge. OK on a programme: a coming one
//! says when it airs, the others play (live, or on demand); the blue key opens the whole text in the panel.
//!
//! The model (rows, cells, window, focus, preview debounce) is `live::guide::Guide`; the data and media commands are
//! the shared `LiveHub`. Layout: the web app's 1280x720 units x 1.5 (bolli.css `.bd-guide*`), the menu's 96 px on top.

use crate::api::schedules::{logo_url, time_range};
use crate::danish_time::now_ms;
use crate::live::actions::{self, Pick};
use crate::live::guide::{CELL_PAD, CellBox, Guide, GuideEffect, ROW_PITCH, ROWS_TOP};
use crate::live::nav::PreviewCmd;
use crate::sdl::Rect;
use crate::ui::anim::Anim;
use crate::ui::gfx::{Font, font, grown, rect, rgba, white};
use crate::ui::theme::*;
use crate::ui::view::{Ctx, Key, View};
use crate::views::live::px_f;
use crate::views::live_panel::{InfoPanel, PanelKey};
use crate::views::livehub::{FitCache, Hub, LiveHub, Thumb, fill_around, live_key, perform};
use std::time::Duration;

const INFO_X: i32 = 84;
const INFO_Y: i32 = MENU + 24;
const INFO_W: i32 = 1050;
/// The preview box (416 x 234 layout units)
pub const BOX: Rect = rect(1212, MENU + 24, 624, 351);
const BOX_RADIUS: i32 = 18;
/// The grid: logos on the left, the window of programmes (1052 units wide) to their right
const GRID_Y: i32 = MENU + 405;
const LOGO_X: i32 = 105;
const LOGO_SIZE: i32 = 78;
const WIN_X: i32 = 258;
const WIN_W: i32 = 1578;
const WIN_H: i32 = 579;
const CELL_H: i32 = 84;
const CELL_RADIUS: i32 = 12;
const NOW_W: i32 = 3;
const TEXT_LINES: usize = 4;

const F_CHANNEL: Font = font(22, true);
const F_TITLE: Font = font(45, true);
const F_TIME: Font = font(26, true);
const F_TEXT: Font = font(26, false);
const F_CELL_TITLE: Font = font(22, true);
const F_CELL_TIME: Font = font(18, true);
const F_HOUR: Font = font(20, true);

/// A cell's rectangle on screen: its box on the plane (layout units), the plane's offset (layout units, negative
/// while the window is further on) and the row
pub fn cell_rect(b: CellBox, offset: f32, row: usize) -> Rect {
    rect(WIN_X + px_f(offset + b.left as f32), GRID_Y + px_f((ROWS_TOP + row as i32 * ROW_PITCH) as f32), px_f(b.width as f32), CELL_H)
}

/// Whether anything of a cell shows in the window
fn in_window(r: Rect) -> bool {
    r.x < WIN_X + WIN_W && r.x + r.w > WIN_X
}

pub struct GuideView {
    hub: Hub,
    guide: Guide,
    shown: bool,
    rev: u64,
    guide_rev: u64,
    tick_rev: u64,
    watched_rev: u64,
    /// The preview's picture (after the focus rested) and whether the channel's picture runs under it
    thumb: Thumb,
    thumb_url: String,
    running: bool,
    /// The plane's x offset (layout units), moving when the window does
    plane: Anim,
    plane_set: bool,
    /// The cells with a title moved to the window's edge, after the last change
    pinned: Vec<crate::live::guide::Pinned>,
    logos: Vec<String>,
    /// The focused programme's text, broken into lines (for the text it was made of)
    text: (String, Vec<String>),
    panel: InfoPanel,
    fits: FitCache,
}

impl GuideView {
    pub fn new(hub: Hub) -> GuideView {
        GuideView {
            hub,
            guide: Guide::new(),
            shown: false,
            rev: 0,
            guide_rev: 0,
            tick_rev: 0,
            watched_rev: 0,
            thumb: Thumb::new(),
            thumb_url: String::new(),
            running: false,
            plane: Anim::new(0.0),
            plane_set: false,
            pinned: Vec::new(),
            logos: Vec::new(),
            text: (String::new(), Vec::new()),
            panel: InfoPanel::default(),
            fits: FitCache::default(),
        }
    }

    /// The window's pinned titles and the logos, after the guide changed
    fn changed(&mut self, data: &crate::live::state::LiveState) {
        self.pinned = self.guide.pinned();
        self.logos = data.channels.iter().map(|c| logo_url(c, 52)).collect();
    }

    /// Every channel's guide (cached a while on the worker, shared with the Live screen's shelf)
    fn ask_all(hub: &mut LiveHub, ctx: &mut Ctx, now: i64) {
        let ids: Vec<String> = hub.data.channels.iter().map(|c| c.id.clone()).collect();
        for id in ids {
            hub.ask_guide(ctx.jobs, &id, now);
        }
    }

    /// The focus moved (to another programme): the thumbnail comes back over the box until the new one plays
    fn focus_moved(&mut self, ctx: &mut Ctx) {
        self.running = false;
        self.thumb.set_running(false);
        ctx.animate(Duration::from_millis(300));
    }

    fn apply_preview(&mut self, ctx: &mut Ctx, hub: &mut LiveHub, now: i64) {
        let o = self.guide.preview_now(&hub.data, now);
        self.thumb_url = o.image_url;
        match o.command {
            Some(PreviewCmd::Play(i)) => hub.tune(ctx, i),
            Some(PreviewCmd::Stop) => hub.stop(ctx),
            None => {}
        }
    }

    fn effect(&mut self, ctx: &mut Ctx, effect: GuideEffect) {
        let now = now_ms();
        match effect {
            GuideEffect::Programme(i, p) => {
                let pick = self.hub.borrow().data.channels.get(i).map(|c| actions::pick_programme(i, &p, c, now));
                match pick {
                    Some(Pick::Toast(t)) => ctx.toast(&t),
                    Some(Pick::Do(a)) => perform(ctx, &self.hub, a),
                    None => {}
                }
            }
            GuideEffect::More(i, p) => {
                let about = self.hub.borrow().data.channels.get(i).map(|c| actions::more_about(i, &p, c, now));
                if let Some(a) = about {
                    self.panel.open(a);
                }
            }
        }
    }

    fn draw_info(&mut self, ctx: &mut Ctx, now: i64) {
        let info = self.guide.info(now);
        let channel = self.fits.fit(ctx.gfx, F_CHANNEL, &info.channel, INFO_W);
        ctx.gfx.text_in(F_CHANNEL, &channel, INFO_X, INFO_Y, 27, white(0.55));
        let title = self.fits.fit(ctx.gfx, F_TITLE, &info.title, INFO_W);
        ctx.gfx.text_in(F_TITLE, &title, INFO_X, INFO_Y + 36, 54, white(1.0));
        let time = self.fits.fit(ctx.gfx, F_TIME, &info.time, INFO_W);
        ctx.gfx.text_in(F_TIME, &time, INFO_X, INFO_Y + 99, 32, white(0.6));
        if self.text.0 != info.text {
            self.text = (info.text.clone(), ctx.gfx.wrap(F_TEXT, &info.text, INFO_W, TEXT_LINES));
        }
        for (k, l) in self.text.1.iter().enumerate() {
            ctx.gfx.text_in(F_TEXT, l, INFO_X, INFO_Y + 146 + k as i32 * 38, 38, white(0.8));
        }
    }

    fn draw_grid(&mut self, ctx: &mut Ctx, now: i64) {
        // The plane follows the window: slides when the focus moved it, else (first draw) jumps
        let target = self.guide.plane_offset() as f32;
        if !self.plane_set {
            self.plane_set = true;
            self.plane.jump(target);
        } else if self.plane.target() != target {
            self.plane.set(target, Duration::from_millis(250));
        }
        if self.plane.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let offset = self.plane.value();
        // Logos
        for (k, url) in self.logos.iter().enumerate() {
            let r = rect(LOGO_X, GRID_Y + px_f(Guide::logo_top(k) as f32), LOGO_SIZE, LOGO_SIZE);
            if let Some((tex, fade)) = ctx.images.get(url) {
                ctx.gfx.image(tex, r, fade);
            }
            ctx.gfx.round_corners(r, 15, BG);
        }
        ctx.gfx.clip(Some(rect(WIN_X, GRID_Y, WIN_W, WIN_H)));
        // Half-hour marks, the now line (under the cells)
        for (x, label) in self.guide.head_marks() {
            let sx = WIN_X + px_f(offset + x as f32);
            if sx > WIN_X - 120 && sx < WIN_X + WIN_W {
                ctx.gfx.text(F_HOUR, &label, sx, GRID_Y + 3, white(0.5));
            }
        }
        let now_x = WIN_X + px_f(offset + self.guide.now_line_x(now) as f32);
        ctx.gfx.fill(rect(now_x, GRID_Y + 33, NOW_W, px_f(self.guide.now_line_height() as f32)), rgba(0xd6, 0x26, 0x2e, 255));
        let mut focused: Option<(Rect, usize, usize)> = None;
        for ri in 0..self.guide.rows().len() {
            for ci in 0..self.guide.rows()[ri].programmes.len() {
                let (b, is_now) = {
                    let row = &self.guide.rows()[ri];
                    (self.guide.cell_box(&row.programmes[ci]), row.now_at == Some(ci))
                };
                let r = cell_rect(b, offset, ri);
                if !in_window(r) {
                    continue;
                }
                if self.guide.cell_focused(ri, ci) {
                    focused = Some((r, ri, ci));
                    continue;
                }
                self.draw_cell(ctx, r, ri, ci, b, if is_now { 0.13 } else { 0.07 });
            }
        }
        // The focused cell over its neighbours: lighter, with a thin white ring
        if let Some((r, ri, ci)) = focused {
            let b = self.guide.cell_box(&self.guide.rows()[ri].programmes[ci]);
            self.draw_cell(ctx, r, ri, ci, b, 0.24);
            ctx.gfx.round_ring(grown(r, RING), CELL_RADIUS + RING, RING, white(0.9));
        }
        ctx.gfx.clip(None);
    }

    fn draw_cell(&mut self, ctx: &mut Ctx, r: Rect, ri: usize, ci: usize, b: CellBox, shade: f32) {
        ctx.gfx.round_fill(r, CELL_RADIUS, white(shade));
        if !b.show_title {
            return;
        }
        // The programme that began before the window: its title at the window's edge
        let pad = self.pinned.iter().find(|p| p.row == ri && p.cell == ci).map_or(CELL_PAD, |p| p.padding_left);
        let pad = px_f(pad as f32);
        let p = &self.guide.rows()[ri].programmes[ci];
        let width = r.w - pad - px_f(CELL_PAD as f32);
        let title = self.fits.fit(ctx.gfx, F_CELL_TITLE, &p.title, width);
        ctx.gfx.text_in(F_CELL_TITLE, &title, r.x + pad, r.y + 12, 29, white(1.0));
        if !p.start_clock.is_empty() {
            let time = time_range(p);
            ctx.gfx.text_in(F_CELL_TIME, &time, r.x + pad, r.y + 41, 24, white(0.55));
        }
    }
}

impl View for GuideView {
    fn show(&mut self, ctx: &mut Ctx) {
        self.shown = true;
        ctx.live.video.set([BOX.x, BOX.y, BOX.w, BOX.h]);
        let hub_rc = self.hub.clone();
        let mut hub = hub_rc.borrow_mut();
        let now = now_ms();
        self.rev = hub.rev;
        self.guide_rev = hub.guide_rev;
        self.tick_rev = hub.tick_rev;
        // Back from the full-screen player: on that channel
        let back_on = if hub.watched_rev != self.watched_rev { hub.watched } else { None };
        self.watched_rev = hub.watched_rev;
        if let Some(i) = back_on {
            self.guide.set_focus(i, now);
        }
        self.guide.show(&hub.data, now);
        self.changed(&hub.data);
        self.plane_set = false;
        self.running = false;
        self.thumb.jump(false);
        if back_on.is_some() {
            // At once: the stream runs already, so the thumbnail does not come back
            self.apply_preview(ctx, &mut hub, now);
            let focus = self.guide.focus();
            self.running = self.guide.previewing() && hub.running(&ctx.live.status, focus);
            self.thumb.jump(self.running);
            self.guide.set_preview_running(focus, self.running);
        }
        Self::ask_all(&mut hub, ctx, now);
        ctx.animate(Duration::from_millis(300));
    }

    /// Back in front after the background: the focused channel's preview starts again (the app stopped the stream)
    fn foreground(&mut self, ctx: &mut Ctx) {
        if !self.shown {
            return;
        }
        let hub_rc = self.hub.clone();
        let mut hub = hub_rc.borrow_mut();
        let now = now_ms();
        self.apply_preview(ctx, &mut hub, now);
        self.running = false;
        let focus = self.guide.focus();
        self.guide.set_preview_running(focus, false);
        self.thumb.jump(false);
        ctx.animate(Duration::from_millis(300));
    }

    /// The internet is back: the preview again, a channel given up on tries once more
    fn network_back(&mut self, ctx: &mut Ctx) {
        self.foreground(ctx);
        if self.shown {
            let focus = self.guide.focus();
            let mut hub = self.hub.borrow_mut();
            if hub.tuner.gave_up {
                hub.retune(ctx, focus);
            }
        }
    }

    /// Leaving: the shell stops the stream unless the Live screen (the other preview) or the player takes it
    fn hide(&mut self, ctx: &mut Ctx) {
        self.shown = false;
        self.guide.hide();
        self.panel.close();
        ctx.live.video.set([0; 4]);
    }

    fn update(&mut self, ctx: &mut Ctx) {
        if !self.shown {
            return;
        }
        let hub_rc = self.hub.clone();
        let mut hub = hub_rc.borrow_mut();
        let now = now_ms();
        let (rev, guide_rev, tick_rev) = (hub.rev != self.rev, hub.guide_rev != self.guide_rev, hub.tick_rev != self.tick_rev);
        if rev || guide_rev || tick_rev {
            self.rev = hub.rev;
            self.guide_rev = hub.guide_rev;
            self.tick_rev = hub.tick_rev;
            let u = self.guide.update(&hub.data, now);
            self.changed(&hub.data);
            if u.focus_moved {
                self.focus_moved(ctx);
            }
            // New channels, or guides whose time ran out (the rest come from the cache)
            if rev || tick_rev {
                Self::ask_all(&mut hub, ctx, now);
            }
            ctx.animate(Duration::from_millis(100));
        }
        if self.guide.poll_preview(now) {
            self.apply_preview(ctx, &mut hub, now);
            ctx.animate(Duration::from_millis(100));
        }
        let focus = self.guide.focus();
        let running = self.guide.previewing() && hub.running(&ctx.live.status, focus);
        if running != self.running {
            self.running = running;
            self.guide.set_preview_running(focus, running);
            self.thumb.set_running(running);
            ctx.animate(Duration::from_millis(300));
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        fill_around(ctx.gfx, BOX);
        if self.guide.rows().is_empty() {
            let text = if ctx.live.error.is_empty() { "Henter kanaler…".to_string() } else { format!("Fejl: {}", ctx.live.error) };
            ctx.gfx.text(F_STATUS, &text, INFO_X, INFO_Y + 60, white(0.6));
            ctx.gfx.round_fill(BOX, BOX_RADIUS, TILE_BG);
            ctx.gfx.round_corners(BOX, BOX_RADIUS, BG);
            return;
        }
        let now = now_ms();
        let url = std::mem::take(&mut self.thumb_url);
        self.thumb.draw(ctx, &url, BOX, BOX_RADIUS);
        self.thumb_url = url;
        self.draw_info(ctx, now);
        self.draw_grid(ctx, now);
        self.panel.draw(ctx);
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        if self.panel.is_open() {
            match self.panel.key(key) {
                PanelKey::Used | PanelKey::Closed => {
                    ctx.animate(Duration::from_millis(100));
                    return true;
                }
                PanelKey::Press(a) => {
                    perform(ctx, &self.hub, a);
                    return true;
                }
                PanelKey::Unused => {
                    self.panel.close();
                    ctx.animate(Duration::from_millis(100));
                }
            }
        }
        let Some(k) = live_key(key) else { return false };
        let now = now_ms();
        let before = (self.guide.focus(), self.guide.focused_cell());
        let out = self.guide.on_key(k, now);
        if (self.guide.focus(), self.guide.focused_cell()) != before {
            self.pinned = self.guide.pinned();
            self.focus_moved(ctx);
        }
        ctx.animate(Duration::from_millis(300));
        if let Some(e) = out.effect {
            self.effect(ctx, e);
        }
        out.handled
    }

    fn at_top(&self) -> bool {
        self.guide.at_top()
    }

    fn set_focused(&mut self, focused: bool) {
        self.guide.set_focused(focused);
    }

    fn transparent(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_sits_on_the_plane_at_the_windows_offset() {
        let b = CellBox { left: 100, width: 200, show_title: true };
        // The window at its start: the cell is 100 units (150 px) into the window
        let r = cell_rect(b, 0.0, 0);
        assert_eq!((r.x, r.w, r.h), (WIN_X + 150, 300, CELL_H));
        assert_eq!(r.y, GRID_Y + 45, "the rows start 30 units under the hour marks");
        // The plane slid 70 units left: the cell moved with it; row 1 is one pitch lower
        let r = cell_rect(b, -70.0, 1);
        assert_eq!(r.x, WIN_X + 45);
        assert_eq!(r.y, GRID_Y + 45 + 102);
    }

    #[test]
    fn cells_outside_the_window_are_skipped() {
        assert!(in_window(rect(WIN_X, 0, 10, 10)));
        assert!(in_window(rect(WIN_X - 50, 0, 51, 10)), "a cell reaching into the window");
        assert!(!in_window(rect(WIN_X - 50, 0, 50, 10)));
        assert!(in_window(rect(WIN_X + WIN_W - 1, 0, 50, 10)));
        assert!(!in_window(rect(WIN_X + WIN_W, 0, 50, 10)));
    }

    #[test]
    fn grid_geometry_is_the_web_apps_scaled() {
        // 1052 units wide window, 386 tall, 172 from the left; the preview box 416 x 234
        assert_eq!((WIN_X, WIN_W, WIN_H), (258, 1578, 579));
        assert!((BOX.h as f32 / BOX.w as f32 - 234.0 / 416.0).abs() < 0.002);
        // Five rows of 68 units fit the window (the web app's channel list)
        const { assert!(ROWS_TOP + 5 * ROW_PITCH <= 386) };
        const { assert!(GRID_Y + WIN_H <= H) };
        // Preview box and window do not overlap
        const { assert!(BOX.y + BOX.h < GRID_Y) };
    }
}
