//! The Live section (src/dr/views/live.ts): one row per channel (logo, now with its time and progress, next), and
//! to the right a live preview of the focused channel with sound (the same stream the full-screen player plays, in
//! the video window placed under the preview box), its programme's title, time and text ("MERE" opens the whole
//! text, also the blue key) and a shelf of earlier (on demand) and coming programmes. OK on a channel plays it full
//! screen (`LivePlayerView`); OK on a shelf tile plays, or says when it airs.
//!
//! The focus model, the 150 ms preview debounce and the shelf are `live::nav::LiveNav`; the data, the schedule
//! refresh and the media commands are the shared `LiveHub` (views/livehub.rs). The programme's picture covers the
//! box until the channel's picture runs, then fades away. A channel off air (DRTV Ekstra) shows its text and has no
//! preview. Back from the full-screen player the Live screen is on that channel and keeps its stream.
//!
//! Layout: the web app's 1280x720 units x 1.5 (bolli.css `.bd-live*`), the menu bar's 96 px on top.

use crate::api::schedules::tile_image_url;
use crate::danish_time::now_ms;
use crate::live::actions::{self, Pick, ProgrammeAction};
use crate::live::nav::{LiveNav, NavEffect, PreviewCmd, VISIBLE_ROWS, Zone};
use crate::live::state::{ChannelRow, PreviewInfo};
use crate::sdl::Rect;
use crate::ui::anim::Anim;
use crate::ui::gfx::{Font, font, grown, rect, rgba, scaled, white};
use crate::ui::theme::*;
use crate::ui::view::{Ctx, Key, View};
use crate::views::live_panel::{InfoPanel, PanelKey};
use crate::views::livehub::{FitCache, Hub, Thumb, fill_around, live_key, perform};
use std::time::Duration;

const LIST_X: i32 = 84;
const LIST_Y: i32 = MENU + 24;
const LIST_W: i32 = 900;
const ROW_H: i32 = 177;
const ROW_PITCH: i32 = 189;
const ROW_RADIUS: i32 = 21;
/// Where a row's text starts (inside the row), and its width
const TEXT_DX: i32 = 159;
const TEXT_W: i32 = LIST_W - TEXT_DX - 30;
const TIME_W: i32 = 180;
const BAR_W: i32 = 435;
const BAR_H: i32 = 6;

/// The preview box (520 x 293 layout units)
const SIDE_X: i32 = 1056;
const SIDE_W: i32 = 780;
pub const BOX: Rect = rect(SIDE_X, MENU + 24, SIDE_W, 440);
const BOX_RADIUS: i32 = 18;
const TITLE_Y: i32 = BOX.y + BOX.h + 33;
const TITLE_H: i32 = 51;
const TIME_Y: i32 = TITLE_Y + TITLE_H + 12;
const TIME_H: i32 = 32;
/// The description's box: 14 layout units wider each side, 4 of padding, two lines of 26
const TEXTBOX: Rect = rect(SIDE_X - 21, TIME_Y + TIME_H + 9, SIDE_W + 42, 90);
const TEXT_LINE: i32 = 39;
const MERE_H: i32 = 39;

/// The shelf: a column 12 units out from the preview's, clipped to it
const SHELF: Rect = rect(SIDE_X - 18, MENU + 24 + 684, 816, 267);
const SHELF_STRIP_DX: i32 = 18;
const SHELF_STRIP_DY: i32 = 42;
const TILE_W: i32 = 243;
const TILE_H: i32 = 137;
const TILE_RADIUS: i32 = 12;

const F_ROW_NAME: Font = font(22, true);
const F_ROW_NOW: Font = font(33, true);
const F_ROW_TIME: Font = font(22, true);
const F_ROW_NEXT: Font = font(22, false);
const F_P_TITLE: Font = font(42, true);
const F_P_TIME: Font = font(26, true);
const F_P_TEXT: Font = font(27, false);
const F_MERE: Font = font(21, true);
const F_SHELF_HEAD: Font = font(22, true);
const F_SHELF_TIME: Font = font(20, true);
const F_SHELF_TITLE: Font = font(22, true);

/// Layout units (1280-based) to screen pixels, for the animated shelf strip and the guide's plane
pub fn px_f(units: f32) -> i32 {
    (units * 1.5).round() as i32
}

/// Whether a description needs "MERE": it takes more than two lines at the preview's width
fn cut_short(lines_at_three: usize) -> bool {
    lines_at_three > 2
}

pub struct LiveView {
    hub: Hub,
    nav: LiveNav,
    shown: bool,
    rev: u64,
    guide_rev: u64,
    tick_rev: u64,
    watched_rev: u64,
    rows: Vec<ChannelRow>,
    preview: Option<PreviewInfo>,
    /// The description as drawn (two lines at most)
    text_lines: Vec<String>,
    thumb: Thumb,
    /// The focused channel's picture runs under the thumbnail
    running: bool,
    row_focus: Vec<Anim>,
    strip: Anim,
    tile_alpha: Vec<Anim>,
    tile_focus: Vec<Anim>,
    /// The shelf as drawn, rebuilt after anything that can change it
    shelf: Option<crate::live::nav::ShelfView>,
    panel: InfoPanel,
    fits: FitCache,
}

impl LiveView {
    pub fn new(hub: Hub) -> LiveView {
        LiveView {
            hub,
            nav: LiveNav::new(),
            shown: false,
            rev: 0,
            guide_rev: 0,
            tick_rev: 0,
            watched_rev: 0,
            rows: Vec::new(),
            preview: None,
            text_lines: Vec::new(),
            thumb: Thumb::new(),
            running: false,
            row_focus: Vec::new(),
            strip: Anim::new(0.0),
            tile_alpha: (0..crate::live::nav::SHELF_MAX).map(|_| Anim::new(0.0)).collect(),
            tile_focus: (0..crate::live::nav::SHELF_MAX).map(|_| Anim::new(0.0)).collect(),
            shelf: None,
            panel: InfoPanel::default(),
            fits: FitCache::default(),
        }
    }

    /// The texts for the clock now (rows, the preview's, the description and whether it is cut short)
    fn rebuild(&mut self, ctx: &mut Ctx, data: &crate::live::state::LiveState, now: i64) {
        self.rows = data.rows(now);
        self.preview = data.preview(self.nav.focus(), now);
        let text = self.preview.as_ref().map(|p| p.text.as_str()).unwrap_or("");
        self.text_lines = ctx.gfx.wrap(F_P_TEXT, text, SIDE_W, 2);
        let at_three = ctx.gfx.wrap(F_P_TEXT, text, SIDE_W, 3).len();
        self.nav.set_description_cut(cut_short(at_three));
        self.row_focus.resize_with(self.rows.len(), || Anim::new(0.0));
        // Each channel's picture ahead, so zapping shows it at once
        for r in &self.rows {
            if !r.image_url.is_empty() {
                ctx.images.prefetch(&r.image_url);
            }
        }
        self.shelf = None;
    }

    /// The focus moved to another channel: its texts and picture, the thumbnail back over the box
    fn focus_changed(&mut self, ctx: &mut Ctx, data: &crate::live::state::LiveState, now: i64) {
        self.rebuild(ctx, data, now);
        self.running = false;
        self.thumb.set_running(false);
        ctx.animate(Duration::from_millis(300));
    }

    fn effect(&mut self, ctx: &mut Ctx, effect: NavEffect) {
        let now = now_ms();
        match effect {
            NavEffect::Play(i) => perform(ctx, &self.hub, ProgrammeAction::WatchLive(i)),
            NavEffect::Programme(i, p) => {
                let pick = {
                    let hub = self.hub.borrow();
                    hub.data.channels.get(i).map(|c| actions::pick_programme(i, &p, c, now))
                };
                match pick {
                    Some(Pick::Toast(t)) => ctx.toast(&t),
                    Some(Pick::Do(a)) => perform(ctx, &self.hub, a),
                    None => {}
                }
            }
            NavEffect::More(i, p) => {
                let about = self.hub.borrow().data.channels.get(i).map(|c| actions::more_about(i, &p, c, now));
                if let Some(a) = about {
                    self.panel.open(a);
                }
            }
        }
    }

    fn draw_row(&mut self, ctx: &mut Ctx, i: usize, y: i32) {
        let focus = {
            let want = if self.nav.row_focused(i) { 1.0 } else { 0.0 };
            let a = &mut self.row_focus[i];
            a.set(want, Duration::from_millis(200));
            if a.moving() {
                ctx.animate(Duration::from_millis(30));
            }
            a.value()
        };
        let row = &self.rows[i];
        if focus > 0.0 {
            ctx.gfx.round_fill(scaled(rect(LIST_X, y, LIST_W, ROW_H), 1.0 + 0.03 * focus), ROW_RADIUS, white(0.12 * focus));
        }
        let logo = rect(LIST_X + 27, y + 37, 102, 102);
        if let Some((tex, fade)) = ctx.images.get(&row.logo_url) {
            ctx.gfx.image(tex, logo, fade);
        }
        let ground = (31.0 * focus) as u8;
        ctx.gfx.round_corners(logo, 18, rgba(ground, ground, ground, 255));
        let x = LIST_X + TEXT_DX;
        let name = self.fits.fit(ctx.gfx, F_ROW_NAME, &row.name, TEXT_W);
        ctx.gfx.text_in(F_ROW_NAME, &name, x, y + 20, 27, white(0.55));
        let now = self.fits.fit(ctx.gfx, F_ROW_NOW, &row.now_title, TEXT_W);
        ctx.gfx.text_in(F_ROW_NOW, &now, x, y + 50, 39, white(0.85 + 0.15 * focus));
        if row.show_bar {
            ctx.gfx.text_in(F_ROW_TIME, &row.time, x, y + 98, 27, white(0.55));
            let bar = rect(x + TIME_W, y + 98 + (27 - BAR_H) / 2, BAR_W, BAR_H);
            ctx.gfx.round_fill(bar, BAR_H / 2, white(0.2));
            let w = (BAR_W as f32 * row.progress_pct as f32 / 100.0).round() as i32;
            if w > 0 {
                ctx.gfx.round_fill(rect(bar.x, bar.y, w.max(BAR_H), BAR_H), BAR_H / 2, white(1.0));
            }
        }
        let next = self.fits.fit(ctx.gfx, F_ROW_NEXT, &row.next, TEXT_W);
        ctx.gfx.text_in(F_ROW_NEXT, &next, x, y + 131, 27, white(0.5));
    }

    fn draw_side(&mut self, ctx: &mut Ctx) {
        let Some(p) = self.preview.take() else { return };
        self.thumb.draw(ctx, &p.image_url, BOX, BOX_RADIUS);
        let title = self.fits.fit(ctx.gfx, F_P_TITLE, &p.title, SIDE_W);
        ctx.gfx.text_in(F_P_TITLE, &title, SIDE_X, TITLE_Y, TITLE_H, white(1.0));
        let time = self.fits.fit(ctx.gfx, F_P_TIME, &p.time_line, SIDE_W);
        ctx.gfx.text_in(F_P_TIME, &time, SIDE_X, TIME_Y, TIME_H, white(0.6));
        // The description, focusable as "MERE" when it is cut short
        let focused = self.nav.more_focused();
        let ground = if focused { rgba(38, 38, 42, 255) } else { BG };
        if focused {
            let b = scaled(TEXTBOX, 1.02);
            ctx.gfx.round_fill(b, 18, ground);
            ctx.gfx.round_ring(grown(b, RING), 18 + RING, RING, white(0.9));
        }
        for (k, l) in self.text_lines.iter().enumerate() {
            ctx.gfx.text_in(F_P_TEXT, l, SIDE_X, TEXTBOX.y + 6 + k as i32 * TEXT_LINE, TEXT_LINE, white(if focused { 1.0 } else { 0.78 }));
        }
        if self.nav.more_shown() {
            let label = "MERE";
            let lw = ctx.gfx.measure(F_MERE, label);
            let (dot, gap) = (18, 9);
            let right = TEXTBOX.x + TEXTBOX.w - 21;
            let left = right - (dot + gap + lw);
            let y = TEXTBOX.y + TEXTBOX.h - 6 - MERE_H;
            // Covers the end of the line, with a soft edge
            ctx.gfx.gradient_h(rect(left - 60, y, 60, MERE_H), ground, 0.0, 1.0);
            ctx.gfx.fill(rect(left, y, right - left + 21, MERE_H), ground);
            ctx.gfx.round_fill(rect(left, y + (MERE_H - dot) / 2 + 1, dot, dot), dot / 2, rgba(0x2f, 0x7b, 0xf0, 255));
            ctx.gfx.text_in(F_MERE, label, left + dot + gap, y, MERE_H, white(1.0));
        }
        self.preview = Some(p);
    }

    fn draw_shelf(&mut self, ctx: &mut Ctx) {
        if !self.nav.shelf_ready() {
            return;
        }
        let view = match self.shelf.take() {
            Some(v) => v,
            None => self.nav.shelf_view(),
        };
        if view.tiles.is_empty() {
            self.shelf = Some(view);
            return;
        }
        // The strip slides when the user moved, else jumps
        if self.strip.target() != view.strip_x as f32 {
            if self.nav.shelf_slides() {
                self.strip.set(view.strip_x as f32, Duration::from_millis(250));
            } else {
                self.strip.jump(view.strip_x as f32);
            }
        }
        if self.strip.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let strip = self.strip.value();
        ctx.gfx.clip(Some(SHELF));
        if view.earlier_head {
            ctx.gfx.text_in(F_SHELF_HEAD, "Tidligere", SHELF.x + SHELF_STRIP_DX, SHELF.y, 27, white(0.55));
        }
        if let Some(units) = view.next_head {
            ctx.gfx.text_in(F_SHELF_HEAD, "Næste", SHELF.x + px_f(units as f32), SHELF.y, 27, white(0.55));
        }
        let y0 = SHELF.y + SHELF_STRIP_DY;
        let mut focused_tile = None;
        for (i, t) in view.tiles.iter().enumerate().take(self.tile_alpha.len()) {
            self.tile_alpha[i].set(if t.visible { 1.0 } else { 0.0 }, Duration::from_millis(200));
            self.tile_focus[i].set(if t.focused { 1.0 } else { 0.0 }, Duration::from_millis(200));
            if self.tile_alpha[i].moving() || self.tile_focus[i].moving() {
                ctx.animate(Duration::from_millis(30));
            }
            let (a, f) = (self.tile_alpha[i].value(), self.tile_focus[i].value());
            if a < 0.01 {
                continue;
            }
            let x = SHELF.x + SHELF_STRIP_DX + px_f(strip + t.x as f32);
            if x > SHELF.x + SHELF.w || x + TILE_W < SHELF.x {
                continue;
            }
            if f > 0.0 {
                focused_tile = Some(i);
                continue;
            }
            self.draw_tile(ctx, &t.programme, t.load_image, x, y0, 0.0, a);
        }
        // The focused tile last, over its neighbours' edges
        if let Some(i) = focused_tile {
            let t = &view.tiles[i];
            let x = SHELF.x + SHELF_STRIP_DX + px_f(strip + t.x as f32);
            let (a, f) = (self.tile_alpha[i].value(), self.tile_focus[i].value());
            self.draw_tile(ctx, &t.programme, t.load_image, x, y0, f, a);
        }
        ctx.gfx.clip(None);
        self.shelf = Some(view);
    }

    /// A shelf tile: 16:9 picture, its start time and title under it; focus lifts it with a thin white ring
    #[allow(clippy::too_many_arguments)]
    fn draw_tile(&mut self, ctx: &mut Ctx, p: &crate::api::schedules::Programme, load_image: bool, x: i32, y: i32, focus: f32, alpha: f32) {
        let frame = rect(x, y, TILE_W, TILE_H);
        let f = scaled(frame, 1.0 + (FOCUS_SCALE - 1.0) * focus);
        let radius = (TILE_RADIUS as f32 * (1.0 + 0.1 * focus)).round() as i32;
        ctx.gfx.round_fill(f, radius, crate::ui::gfx::faded(TILE_BG, alpha));
        if load_image
            && let Some((tex, fade)) = ctx.images.get(&tile_image_url(&p.image, 162, 91)) {
                ctx.gfx.image(tex, f, fade * alpha);
            }
        ctx.gfx.round_corners(f, radius, BG);
        if focus > 0.0 {
            ctx.gfx.round_ring(grown(f, RING), radius + RING, RING, white(0.9 * focus * alpha));
        }
        let lift = (7.0 * focus) as i32;
        ctx.gfx.text_in(F_SHELF_TIME, &p.start_clock, x, y + TILE_H + 15 + lift, 24, white((0.5 + 0.5 * focus) * alpha));
        let title = self.fits.fit(ctx.gfx, F_SHELF_TITLE, &p.title, TILE_W);
        ctx.gfx.text_in(F_SHELF_TITLE, &title, x, y + TILE_H + 42 + lift, 29, white((0.78 + 0.22 * focus) * alpha));
    }
}

impl View for LiveView {
    fn show(&mut self, ctx: &mut Ctx) {
        self.shown = true;
        ctx.live.video.set([BOX.x, BOX.y, BOX.w, BOX.h]);
        let hub_rc = self.hub.clone();
        let mut hub = hub_rc.borrow_mut();
        let now = now_ms();
        self.rev = hub.rev;
        self.guide_rev = hub.guide_rev;
        self.tick_rev = hub.tick_rev;
        let mut asks: Vec<String> = Vec::new();
        asks.extend(self.nav.set_data(&hub.data, now));
        // Back from the full-screen player: on that channel
        let back_on = if hub.watched_rev != self.watched_rev { hub.watched } else { None };
        self.watched_rev = hub.watched_rev;
        if let Some(i) = back_on {
            self.nav.set_focus(&hub.data, i, now);
        }
        asks.extend(self.nav.show(&hub.data, now));
        self.rebuild(ctx, &hub.data, now);
        self.running = false;
        self.thumb.jump(false);
        if back_on.is_some() {
            // At once: the stream runs already, so the thumbnail does not come back
            let o = self.nav.preview_now(&hub.data, now);
            asks.extend(o.guide_for);
            if let Some(PreviewCmd::Play(i)) = o.command {
                hub.tune(ctx, i);
            }
            let focus = self.nav.focus();
            self.running = hub.running(&ctx.live.status, focus);
            self.thumb.jump(self.running);
            self.nav.set_preview_running(focus, self.running);
        }
        for id in asks {
            hub.ask_guide(ctx.jobs, &id, now);
        }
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
        let o = self.nav.preview_now(&hub.data, now);
        if let Some(PreviewCmd::Play(i)) = o.command {
            hub.tune(ctx, i);
        }
        if let Some(id) = o.guide_for {
            hub.ask_guide(ctx.jobs, &id, now);
        }
        self.running = false;
        let focus = self.nav.focus();
        self.nav.set_preview_running(focus, false);
        self.thumb.jump(false);
        ctx.animate(Duration::from_millis(300));
    }

    /// The internet is back: the preview again, a channel given up on tries once more
    fn network_back(&mut self, ctx: &mut Ctx) {
        self.foreground(ctx);
        if self.shown {
            let focus = self.nav.focus();
            let mut hub = self.hub.borrow_mut();
            if hub.tuner.gave_up {
                hub.retune(ctx, focus);
            }
        }
    }

    /// Leaving: the shell stops the stream unless the guide (the other preview) or the full-screen player takes it
    fn hide(&mut self, ctx: &mut Ctx) {
        self.shown = false;
        self.nav.hide();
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
        let mut asks: Vec<String> = Vec::new();
        if hub.rev != self.rev {
            self.rev = hub.rev;
            asks.extend(self.nav.set_data(&hub.data, now));
            self.rebuild(ctx, &hub.data, now);
            ctx.animate(Duration::from_millis(100));
        }
        if hub.tick_rev != self.tick_rev {
            self.tick_rev = hub.tick_rev;
            asks.extend(self.nav.refresh(&hub.data, now));
            self.rebuild(ctx, &hub.data, now);
            ctx.animate(Duration::from_millis(100));
        }
        if hub.guide_rev != self.guide_rev {
            self.guide_rev = hub.guide_rev;
            if let Some(id) = hub.data.channels.get(self.nav.focus()).map(|c| c.id.clone()) {
                self.nav.guide_arrived(&hub.data, &id, now);
                self.shelf = None;
                ctx.animate(Duration::from_millis(100));
            }
        }
        if self.nav.poll_preview(now) {
            let o = self.nav.preview_now(&hub.data, now);
            self.shelf = None;
            asks.extend(o.guide_for);
            match o.command {
                Some(PreviewCmd::Play(i)) => hub.tune(ctx, i),
                Some(PreviewCmd::Stop) => hub.stop(ctx),
                None => {}
            }
            ctx.animate(Duration::from_millis(100));
        }
        // The picture of the focused channel runs (or not): the thumbnail follows
        let focus = self.nav.focus();
        let running = hub.running(&ctx.live.status, focus);
        if running != self.running {
            self.running = running;
            self.nav.set_preview_running(focus, running);
            self.thumb.set_running(running);
            ctx.animate(Duration::from_millis(300));
        }
        for id in asks {
            hub.ask_guide(ctx.jobs, &id, now);
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        // The page is black but for the box the video shows through
        fill_around(ctx.gfx, BOX);
        if self.rows.is_empty() {
            let text = if ctx.live.error.is_empty() { "Henter kanaler…".to_string() } else { format!("Fejl: {}", ctx.live.error) };
            ctx.gfx.text(F_STATUS, &text, LIST_X, LIST_Y + 60, white(0.6));
            ctx.gfx.round_fill(BOX, BOX_RADIUS, TILE_BG);
            ctx.gfx.round_corners(BOX, BOX_RADIUS, BG);
            return;
        }
        let first = self.nav.first_visible_row();
        for i in first..self.rows.len().min(first + VISIBLE_ROWS) {
            let y = LIST_Y + (i - first) as i32 * ROW_PITCH;
            self.draw_row(ctx, i, y);
        }
        self.draw_side(ctx);
        self.draw_shelf(ctx);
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
                // Other keys close it and do what they do
                PanelKey::Unused => {
                    self.panel.close();
                    ctx.animate(Duration::from_millis(100));
                }
            }
        }
        let Some(k) = live_key(key) else { return false };
        let hub_rc = self.hub.clone();
        let now = now_ms();
        let before = self.nav.focus();
        let outcome = {
            let hub = hub_rc.borrow();
            self.nav.on_key(&hub.data, k, now)
        };
        self.shelf = None;
        if self.nav.focus() != before {
            let hub = hub_rc.borrow();
            self.focus_changed(ctx, &hub.data, now);
        }
        ctx.animate(Duration::from_millis(300));
        if let Some(e) = outcome.effect {
            self.effect(ctx, e);
        }
        outcome.handled
    }

    fn at_top(&self) -> bool {
        self.nav.focus() == 0 && self.nav.zone() == Zone::List
    }

    fn set_focused(&mut self, focused: bool) {
        self.nav.set_focused(focused);
    }

    fn transparent(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_shows_only_when_the_text_needs_more_than_two_lines() {
        assert!(!cut_short(0));
        assert!(!cut_short(2));
        assert!(cut_short(3));
    }

    #[test]
    fn layout_units_to_pixels() {
        assert_eq!(px_f(0.0), 0);
        assert_eq!(px_f(179.0), 269);
        assert_eq!(px_f(-358.0), -537);
        assert_eq!(px_f(12.0), 18);
    }

    #[test]
    fn preview_box_is_the_web_apps_520_by_293_scaled() {
        assert_eq!((BOX.x, BOX.y, BOX.w), (1056, 120, 780));
        assert!((BOX.h as f32 / BOX.w as f32 - 293.0 / 520.0).abs() < 0.002);
        // Five rows fit between the menu and the bottom edge, the shelf's bottom lines up with the list's
        const { assert!(LIST_Y + 4 * ROW_PITCH + ROW_H <= H) };
        const { assert!(SHELF.y + SHELF.h <= H) };
    }

    #[test]
    fn shelf_is_clipped_to_the_column_around_the_preview() {
        assert_eq!(SHELF.x, SIDE_X - 18);
        assert_eq!(SHELF.w, 816);
        // Three tiles of 243 plus the 12-unit edge fit the clip
        assert!(SHELF_STRIP_DX + 2 * px_f(179.0) + TILE_W <= SHELF.w);
    }
}
