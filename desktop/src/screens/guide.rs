//! The Tv-guide (src/dr/views/guide.ts, the TV's views/guide.rs): every channel's programmes on a time line, a red
//! line at now, the window sliding in half hours as the focus moves. Left/Right go along a channel, Up/Down to the
//! programme of the channel above or below at the same time. Enter: a coming programme says when it airs, one on
//! now plays the channel, one that is over plays on demand (core's `pick_programme`). Above the time line: the focused
//! programme's text and a preview box (the TV's guide preview): once the focus has rested 150 ms the channel plays
//! small in it when the programme is on now, else its picture shows. A click on the box goes full screen; the i key or
//! a right-click opens the programme's whole text with its buttons.

use std::sync::Arc;

use kanal_core::api::catalog::{Images, Item};
use kanal_core::api::schedules::{self, Programme};
use kanal_core::danish_time::{MIN_MS, danish_clock};
use kanal_core::jobs::Pending;
use kanal_core::live::actions::ProgrammeItem;
use kanal_core::live::state::PREVIEW_MS;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::live::{live_now_playing, stream_url, zap_target};
use super::{AGAIN_MS, Action, Env, Live, PreviewRetry, Screen, more};
use crate::media::{NowPlaying, Remote};
use crate::nav::Key;
use crate::player::{PlayState, VideoRect};
use crate::theme;
use crate::ui::Ui;

const HALF_HOUR: i64 = 30 * MIN_MS;
/// Logical px per minute of the time line
const PX_PER_MIN: f32 = 5.0;
const LOGO_W: f32 = 120.0;
const ROW_H: f32 = 56.0;
const ROW_GAP: f32 = 6.0;
/// A pointer sweeping over the cells must not start a stream at every one: it rests this long first
const HOVER_REST_MS: u64 = 500;
/// Click target of the preview box (the cells are (row, cell))
const HIT_BOX: usize = usize::MAX;

/// The preview box in the window (logical px): top right, under the menu
pub fn preview_box(vw: f32) -> (f32, f32, f32, f32) {
    let w = (vw * 0.26).clamp(260.0, 416.0);
    (vw - theme::PAD_F - w, theme::MENU_H_F + 8.0, w, w * 9.0 / 16.0)
}

/// Whether the focused programme plays in the box: it is on now and its channel is on air
pub fn wants_preview(live: &Live, row: usize, p: Option<&Programme>, now_ms: i64) -> bool {
    match (p, live.state.channels.get(row)) {
        (Some(p), Some(c)) => p.start <= now_ms && now_ms < p.end && live.state.on_air(c, now_ms),
        _ => false,
    }
}

/// The guide's first half hour for a moment: the half hour before the one it falls in
pub fn origin_for(now_ms: i64) -> i64 {
    now_ms.div_euclid(HALF_HOUR) * HALF_HOUR - HALF_HOUR
}

/// The programme of `list` at `t` (else the first one after it, else the last)
pub fn programme_at(list: &[Programme], t: i64) -> Option<usize> {
    if list.is_empty() {
        return None;
    }
    list.iter().position(|p| p.start <= t && t < p.end).or_else(|| list.iter().position(|p| p.start > t)).or(Some(list.len() - 1))
}

/// The window start that shows `p` when the window is `span` ms wide (moving in half hours)
pub fn slide(window: i64, span: i64, p: &Programme) -> i64 {
    let mut w = window;
    while p.start < w && p.end <= w + HALF_HOUR / 2 {
        w -= HALF_HOUR;
    }
    while p.start >= w + span {
        w += HALF_HOUR;
    }
    w
}

/// A programme as the on-demand player's item
pub fn vod_item(p: &ProgrammeItem) -> Item {
    Item {
        id: p.id.clone(),
        kind: p.kind.to_string(),
        title: p.title.clone(),
        subtitle: p.subtitle.clone(),
        description: p.description.clone(),
        path: p.path.clone(),
        duration: p.duration_s.max(0) as u32,
        images: Images { tile: p.image.clone(), ..Default::default() },
        ..Default::default()
    }
}

pub struct GuideScreen {
    row: usize,
    cell: usize,
    window: i64,
    /// The time Up/Down keeps (the focused programme's start, within the window)
    anchor: i64,
    guides: Vec<Pending<(String, Arc<Vec<Programme>>)>>,
    asked_at: Option<i64>,
    /// When it was hidden last
    left_at: Option<i64>,
    scroll: ScrollHandle,
    last_vw: f32,
    /// When the focused programme goes into the box (the app's clock); None when it is settled
    preview_due: Option<u64>,
    /// The channel the box was told to play, and the player's state (the picture covers the box until it runs)
    previewing: Option<usize>,
    preview_retry: PreviewRetry,
    video_state: PlayState,
    /// The half minute the preview was last checked in (a programme beginning or ending under the focus)
    checked: i64,
}

impl GuideScreen {
    pub fn new() -> GuideScreen {
        GuideScreen { row: 0, cell: 0, window: 0, anchor: 0, guides: Vec::new(), asked_at: None, left_at: None, scroll: ScrollHandle::new(), last_vw: 0.0, preview_due: None, previewing: None, preview_retry: PreviewRetry::default(), video_state: PlayState::Loading, checked: 0 }
    }

    fn list<'a>(&self, live: &'a Live, row: usize) -> &'a [Programme] {
        live.state.channels.get(row).map(|c| live.state.programmes_for(c)).unwrap_or(&[])
    }

    fn span(vw: f32) -> i64 {
        (((vw - 2.0 * theme::PAD_F - LOGO_W) / PX_PER_MIN) as i64) * MIN_MS
    }

    /// The focus to the programme at the anchor time in `row`
    fn focus_row(&mut self, live: &Live, row: usize) {
        self.row = row;
        let list = self.list(live, row);
        self.cell = programme_at(list, self.anchor.max(self.window)).unwrap_or(0);
    }

    fn focus_cell(&mut self, live: &Live, cell: usize, span: i64) {
        let list = self.list(live, self.row);
        if let Some(p) = list.get(cell) {
            self.cell = cell;
            self.window = slide(self.window, span, p);
            self.anchor = p.start.max(self.window);
        }
    }

    fn pick(&mut self, env: &mut Env) {
        let Some(p) = self.list(env.live, self.row).get(self.cell).cloned() else { return };
        super::pick(env, self.row, &p);
    }

    fn pick_and(&mut self, env: &mut Env) -> bool {
        self.pick(env);
        true
    }

    /// The channels' own guides are to be fetched (once the channels are here)
    fn guides_due(&self, env: &Env) -> bool {
        env.live.loaded && self.asked_at.is_none_or(|at| env.now_ms - at >= HALF_HOUR)
    }

    /// The focus moved: the box follows once it rests
    fn rest(&mut self, mono_ms: u64, wait: u64) {
        self.preview_due = Some(mono_ms + wait);
    }

    fn focused_programme(&self, live: &Live) -> Option<Programme> {
        self.list(live, self.row).get(self.cell).cloned()
    }
}

impl Screen for GuideScreen {
    fn show(&mut self, env: &mut Env) {
        // The first time, and after a while away, at now; back from a programme's page, where it was
        if self.anchor == 0 || self.left_at.is_some_and(|at| env.now_ms - at >= HALF_HOUR) {
            self.window = origin_for(env.now_ms);
            self.anchor = env.now_ms;
            let row = self.row;
            self.focus_row(env.live, row);
        }
        self.rest(env.mono_ms, PREVIEW_MS as u64);
    }

    fn hide(&mut self, env: &mut Env) {
        self.left_at = Some(env.now_ms);
        self.preview_due = None;
        self.previewing = None;
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let mut changed = false;
        // Each channel's own guide (6 hours each way), once the channels are here and again as the hours pass
        if self.guides_due(env) {
            self.asked_at = Some(env.now_ms);
            let now = env.now_ms;
            for c in &env.live.state.channels {
                let (id, cache) = (c.id.clone(), env.live.guide_cache.clone());
                self.guides.push(env.jobs.run(move |net| schedules::fetch_guide(net, &cache, &id, now, schedules::GUIDE_HOURS).map(|g| (id.clone(), g))));
            }
            changed = true;
        }
        for g in &mut self.guides {
            match g.poll() {
                Some(Ok((id, list))) => changed |= env.live.state.set_guide(&id, list),
                Some(Err(e)) => {
                    eprintln!("kanal: guide: {e}");
                    // Asked for again soon, not in half an hour (the channels that came are cached)
                    self.asked_at = Some(env.now_ms - HALF_HOUR + AGAIN_MS as i64);
                }
                None => {}
            }
        }
        self.guides.retain(|g| g.waiting());
        if changed {
            let row = self.row;
            self.focus_row(env.live, row);
        }
        // The box: the focused programme plays when it is on now and its channel on air, else the picture shows
        if self.preview_due.is_some_and(|due| env.mono_ms >= due) && env.live.loaded {
            self.preview_due = None;
            let p = self.focused_programme(env.live);
            if wants_preview(env.live, self.row, p.as_ref(), env.now_ms) {
                if let Some(c) = env.live.state.channels.get(self.row).cloned() {
                    if let Err(e) = env.video.tune(&stream_url(&c)) {
                        eprintln!("kanal: guide preview {}: {e}", c.title);
                    }
                    self.previewing = Some(self.row);
                }
            } else {
                env.video.stop();
                self.previewing = None;
            }
            changed = true;
        }
        // Every half minute: a programme began or ended under the focus
        if env.now_ms / 30_000 != self.checked {
            self.checked = env.now_ms / 30_000;
            let p = self.focused_programme(env.live);
            if self.preview_due.is_none() && env.live.loaded && wants_preview(env.live, self.row, p.as_ref(), env.now_ms) != self.previewing.is_some() {
                self.rest(env.mono_ms, PREVIEW_MS as u64);
            }
        }
        if self.previewing.is_some() {
            self.preview_retry.watch(env.video, env.mono_ms);
        }
        let state = env.video.state();
        if state != self.video_state {
            self.video_state = state;
            changed = true;
        }
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        let n = env.live.state.channels.len();
        if n == 0 {
            return false;
        }
        // The span the window last drew at (a 1280 window before the first frame)
        let span = Self::span(self.vw());
        match key {
            Key::Up if self.row == 0 => return false,
            Key::Up => self.focus_row(env.live, self.row - 1),
            Key::Down if self.row + 1 < n => self.focus_row(env.live, self.row + 1),
            Key::Left if self.cell > 0 => self.focus_cell(env.live, self.cell - 1, span),
            Key::Right => self.focus_cell(env.live, self.cell + 1, span),
            Key::Enter | Key::Space => return self.pick_and(env),
            Key::Back | Key::Delete => return false,
            _ => {}
        }
        self.scroll.scroll_to_item(self.row);
        self.rest(env.mono_ms, PREVIEW_MS as u64);
        true
    }

    fn click(&mut self, row: usize, col: usize, _double: bool, env: &mut Env) {
        // The box: the channel in focus full screen
        if row == HIT_BOX {
            if env.live.state.channels.get(self.row).is_some() {
                env.act(Action::PlayLive(self.row));
            }
            return;
        }
        self.row = row;
        self.cell = col;
        if let Some(p) = self.list(env.live, row).get(col) {
            self.anchor = p.start.max(self.window);
        }
        self.pick(env);
    }

    fn hover(&mut self, row: usize, col: usize, env: &mut Env) -> bool {
        if row == HIT_BOX || (self.row, self.cell) == (row, col) {
            return false;
        }
        self.row = row;
        self.cell = col;
        if let Some(p) = self.list(env.live, row).get(col) {
            self.anchor = p.start.max(self.window);
        }
        self.rest(env.mono_ms, HOVER_REST_MS);
        true
    }

    /// The programme's whole text and buttons: the i key (the focused one) or a right-click
    fn info(&mut self, at: Option<(usize, usize)>, env: &mut Env) -> bool {
        if let Some((r, c)) = at {
            if r == HIT_BOX {
                return false;
            }
            self.row = r;
            self.cell = c;
        }
        match self.focused_programme(env.live) {
            Some(p) => {
                more(env, self.row, &p);
                true
            }
            None => false,
        }
    }

    fn remote(&mut self, cmd: Remote, env: &mut Env) -> bool {
        if self.previewing.is_none() {
            return false;
        }
        match cmd {
            Remote::Play | Remote::Pause | Remote::Toggle => {
                let play = match cmd {
                    Remote::Play => true,
                    Remote::Pause => false,
                    _ => env.video.state() == PlayState::Paused,
                };
                if let Some(p) = env.video.p() {
                    if play { p.play() } else { p.pause() }
                }
                true
            }
            // The next and the previous channel on air take the focus, and the box follows
            Remote::NextTrack | Remote::PreviousTrack => match zap_target(env.live, self.row, if cmd == Remote::NextTrack { 1 } else { -1 }, env.now_ms) {
                Some(j) => {
                    // A zap lands on what is on now (the box plays it), not on the time column the focus was in
                    self.anchor = env.now_ms;
                    self.focus_row(env.live, j);
                    self.scroll.scroll_to_item(self.row);
                    self.rest(env.mono_ms, PREVIEW_MS as u64);
                    true
                }
                None => false,
            },
            Remote::SkipForward(_) | Remote::SkipBackward(_) => false,
        }
    }

    /// The channel in the box is what plays: it is Now Playing
    fn now_playing(&self, live: &Live, now_ms: i64) -> Option<NowPlaying> {
        let i = self.previewing?;
        Some(live_now_playing(live, i, now_ms, self.video_state != PlayState::Paused))
    }

    fn video_rect(&self, vw: f32, _vh: f32) -> Option<VideoRect> {
        let (x, y, w, h) = preview_box(vw);
        Some(VideoRect { x, y, w, h })
    }

    fn tick_ms(&self) -> u64 {
        if self.preview_due.is_some() {
            50
        } else if self.guides.is_empty() {
            1000
        } else {
            200
        }
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        self.last_vw = ui.vw;
        let live = ui.live;
        let span = Self::span(ui.vw);
        let x_of = |t: i64, w: i64| ((t - w) as f32 / MIN_MS as f32) * PX_PER_MIN;
        let window = self.window;
        let track_w = ui.vw - 2.0 * theme::PAD_F - LOGO_W;
        // Half-hour marks
        let marks: Vec<AnyElement> = (0..=(span / HALF_HOUR))
            .map(|k| {
                let t = window + k * HALF_HOUR;
                div().absolute().left(px(x_of(t, window))).top_0().text_size(px(14.0)).text_color(theme::white(0.6)).child(danish_clock(t)).into_any_element()
            })
            .collect();
        let head = div().flex().h(px(28.0)).child(div().w(px(LOGO_W))).child(div().relative().w(px(track_w)).h_full().overflow_hidden().children(marks));
        let mut rows = div().id("guide").flex_1().min_h_0().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll).flex().flex_col().gap(px(ROW_GAP));
        if live.state.channels.is_empty() {
            rows = rows.child(div().text_size(px(19.0)).text_color(theme::white(0.6)).child(live.error.clone().unwrap_or_else(|| "Henter kanalerne …".into())));
        }
        let mut focused_programme: Option<(Programme, String)> = None;
        for (r, c) in live.state.channels.iter().enumerate() {
            let logo = ui.image(&schedules::logo_url(c, 40));
            let list = live.state.programmes_for(c);
            let mut cells: Vec<AnyElement> = Vec::new();
            for (k, p) in list.iter().enumerate() {
                if p.end <= window || p.start >= window + span {
                    continue;
                }
                let x0 = x_of(p.start.max(window), window);
                let x1 = x_of(p.end.min(window + span), window);
                let focus = (r, k) == (self.row, self.cell);
                if focus {
                    focused_programme = Some((p.clone(), c.title.clone()));
                }
                let lit = focus && ui.focused;
                let on = p.start <= ui.now_ms && ui.now_ms < p.end;
                let past = p.end <= ui.now_ms;
                cells.push(
                    ui.hit(format!("g-{r}-{k}"), r, k)
                        .absolute()
                        .left(px(x0))
                        .top_0()
                        .w(px((x1 - x0 - 4.0).max(4.0)))
                        .h(px(ROW_H))
                        .rounded(px(8.0))
                        .px(px(10.0))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .overflow_hidden()
                        .bg(if lit { theme::white(1.0) } else if on { theme::white(0.16) } else { theme::white(0.07) })
                        .text_color(if lit { theme::black(1.0) } else { theme::white(if past { 0.55 } else { 0.9 }) })
                        .hover(|d| d.bg(theme::white(0.25)))
                        .child(div().text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().truncate().child(p.title.clone()))
                        .child(div().text_size(px(12.0)).opacity(0.7).whitespace_nowrap().child(p.start_clock.clone()))
                        .into_any_element(),
                );
            }
            rows = rows.child(
                div()
                    .flex()
                    .h(px(ROW_H))
                    .child(div().w(px(LOGO_W)).h_full().flex().items_center().when_some(logo, |d, l| d.child(img(l).w(px(40.0)).h(px(40.0)).object_fit(ObjectFit::Contain))).when(logo_missing(c), |d| d.child(c.title.clone())))
                    .child(div().relative().w(px(track_w)).h_full().overflow_hidden().children(cells)),
            );
        }
        let now_x = x_of(ui.now_ms, window);
        let now_line = (now_x >= 0.0 && now_x <= track_w).then(|| div().absolute().top(px(8.0)).bottom_0().left(theme::PAD + px(LOGO_W + now_x)).w(px(2.0)).bg(theme::live_red()));
        let (_, _, bw, bh) = preview_box(ui.vw);
        // The box: the video shows through it; the programme's picture (else the channel's) covers it until it runs
        let running = self.previewing == Some(self.row) && ui.video_state == PlayState::Playing;
        let still = if running {
            None
        } else {
            // The programme's picture, else the channel's own
            let url = live.state.channels.get(self.row).map(|c| kanal_core::live::state::preview_image(c, focused_programme.as_ref().map(|(p, _)| p)));
            url.and_then(|u| ui.image(&u))
        };
        // A row with nothing in the window: the channel's name (and what DR says when it is off air)
        let channel_only = live.state.channels.get(self.row).map(|c| (c.title.clone(), c.off_air.clone()));
        let boxed = ui
            .hit("guide-box", HIT_BOX, 0)
            .flex_none()
            .w(px(bw))
            .h(px(bh))
            .rounded(px(12.0))
            .overflow_hidden()
            .when(!running, |d| d.bg(theme::tile_bg()))
            .when_some(still, |d, s| d.child(img(s).size_full().object_fit(ObjectFit::Cover)));
        let nothing = focused_programme.is_none();
        let info = focused_programme.map(|(p, channel)| {
            let on = p.start <= ui.now_ms && ui.now_ms < p.end;
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().text_size(px(15.0)).text_color(theme::white(0.6)).child(format!("{channel}{}  ·  {}", if on { "  ·  Nu" } else { "" }, kanal_core::live::state::programme_when(&p, ui.now_ms))))
                .child(div().text_size(px(26.0)).font_weight(FontWeight::BOLD).line_clamp(2).child(p.title.clone()))
                .child(div().text_size(px(15.0)).line_height(px(22.0)).text_color(theme::white(0.8)).line_clamp(4).child(p.description))
                .child(div().pt(px(4.0)).text_size(px(13.0)).text_color(theme::white(0.4)).child("i eller højreklik: hele teksten"))
        });
        let info = info.or_else(|| {
            channel_only.filter(|_| nothing).map(|(title, off_air)| {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().text_size(px(26.0)).font_weight(FontWeight::BOLD).child(title))
                    .child(div().text_size(px(15.0)).text_color(theme::white(0.6)).child(if off_air.is_empty() { "Ingen udsendelse i guiden".to_string() } else { off_air }))
            })
        });
        // While the box's video runs the screen paints no background: the video sits under the window and only shows
        // where nothing is painted (the player's own view is black everywhere else)
        div()
            .size_full()
            .when(!running, |d| d.bg(theme::bg()))
            .flex()
            .flex_col()
            .child(div().flex().flex_none().gap(px(28.0)).px(theme::PAD).pt(px(8.0)).pb(px(8.0)).child(div().flex_1().min_w_0().children(info)).child(boxed))
            .child(div().relative().flex_1().min_h_0().flex().flex_col().px(theme::PAD).pt(px(8.0)).child(head).child(rows).when_some(now_line, |d, l| d.child(l)))
            .into_any_element()
    }
}

fn logo_missing(c: &schedules::Channel) -> bool {
    c.logo.is_empty()
}

impl GuideScreen {
    fn vw(&self) -> f32 {
        if self.last_vw > 0.0 { self.last_vw } else { 1280.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::{GuideScreen, HALF_HOUR, HIT_BOX, origin_for, preview_box, programme_at, slide, wants_preview};
    use crate::media::Remote;
    use crate::nav::Key;
    use crate::screens::{AGAIN_MS, Action, Env, Live, Screen, Video};
    use kanal_core::api::schedules::{Channel, Programme};
    use kanal_core::danish_time::HOUR_MS;
    use kanal_core::jobs::Jobs;
    use kanal_core::live::state::LiveState;
    use kanal_core::net::Net;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn prog(id: &str, start_min: i64, end_min: i64) -> Programme {
        Programme { id: id.into(), title: id.into(), start: T0 + start_min * MIN, end: T0 + end_min * MIN, start_clock: "20:45".into(), end_clock: "21:30".into(), description: format!("Om {id}"), ..Default::default() }
    }

    /// DR1: one programme on now, one coming; DR2: one on now; DRTV Ekstra: off air
    fn rig() -> (Jobs, Live) {
        let ch = |id: &str, title: &str, off: &str| Channel { id: id.into(), title: title.into(), off_air: off.into(), ..Default::default() };
        let mut state = LiveState::with(vec![ch("1", "DR1", ""), ch("2", "DR2", ""), ch("3", "DRTV Ekstra", "Intet nu")], Default::default());
        state.schedules.insert("1".into(), vec![prog("n", -5, 25), prog("c", 25, 60)]);
        state.schedules.insert("2".into(), vec![prog("n2", -10, 20)]);
        (Jobs::new(Net::new(), 0), Live { state, loaded: true, ..Default::default() })
    }

    fn p(start_min: i64, end_min: i64) -> Programme {
        Programme { start: start_min * 60_000, end: end_min * 60_000, ..Default::default() }
    }

    #[test]
    fn origin_is_the_half_hour_before() {
        assert_eq!(origin_for(HOUR_MS + 10 * 60_000), HOUR_MS - HALF_HOUR);
        assert_eq!(origin_for(HOUR_MS), HOUR_MS - HALF_HOUR);
    }

    #[test]
    fn the_programme_at_a_time() {
        let list = [p(0, 30), p(30, 90), p(120, 150)];
        assert_eq!(programme_at(&list, 40 * 60_000), Some(1));
        // A gap: the next one
        assert_eq!(programme_at(&list, 100 * 60_000), Some(2));
        assert_eq!(programme_at(&list, 999 * 60_000), Some(2));
        assert_eq!(programme_at(&[], 0), None);
    }

    #[test]
    fn the_window_slides_in_half_hours() {
        let span = 3 * HOUR_MS;
        // Starts after the window: moves on until it is in
        assert_eq!(slide(0, span, &p(200, 230)), HALF_HOUR);
        // Ended before the window: moves back
        assert_eq!(slide(HOUR_MS, span, &p(0, 20)), 0);
        // In the window: stays
        assert_eq!(slide(0, span, &p(30, 60)), 0);
    }

    #[test]
    fn the_box_plays_a_programme_that_is_on_now_on_a_channel_on_air() {
        let (_, live) = rig();
        let on = prog("n", -5, 25);
        assert!(wants_preview(&live, 0, Some(&on), T0));
        assert!(!wants_preview(&live, 0, Some(&prog("c", 25, 60)), T0), "coming: the picture only");
        assert!(!wants_preview(&live, 0, Some(&prog("o", -90, -30)), T0), "over: the picture only");
        assert!(!wants_preview(&live, 2, Some(&on), T0), "the channel is off air");
        assert!(!wants_preview(&live, 0, None, T0));
        assert!(!wants_preview(&live, 9, Some(&on), T0));
    }

    #[test]
    fn the_box_sits_top_right_under_the_menu() {
        let (x, y, w, h) = preview_box(1280.0);
        assert!((x + w - (1280.0 - 56.0)).abs() < 0.01 && y == 72.0);
        assert!((h - w * 9.0 / 16.0).abs() < 0.01);
        assert_eq!(preview_box(4000.0).2, 416.0, "no bigger than the TV's");
        assert_eq!(preview_box(600.0).2, 260.0);
    }

    #[test]
    fn the_box_follows_the_focus_once_it_rests_and_stops_on_a_coming_programme() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = GuideScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        s.show(&mut env);
        s.update(&mut env);
        assert_eq!((s.row, s.cell), (0, 0));
        env.mono_ms = 149;
        s.update(&mut env);
        assert_eq!(s.previewing, None, "not before the focus has rested");
        env.mono_ms = 150;
        s.update(&mut env);
        assert_eq!(s.previewing, Some(0), "DR1's programme is on now");
        // Right: the coming programme, which has no picture to play
        assert!(s.key(Key::Right, &mut env));
        env.mono_ms = 400;
        s.update(&mut env);
        assert_eq!(s.previewing, None);
        // Down: DR2's programme on now plays again
        assert!(s.key(Key::Left, &mut env));
        assert!(s.key(Key::Down, &mut env));
        env.mono_ms = 700;
        s.update(&mut env);
        assert_eq!(s.previewing, Some(1));
    }

    #[test]
    fn the_guide_follows_the_clock_after_a_while_away() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = GuideScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        s.show(&mut env);
        s.update(&mut env);
        assert_eq!(s.guides.len(), 0, "(no workers: the jobs are lost at once)");
        // They failed: asked for again soon, not in half an hour
        assert!(!s.guides_due(&env));
        env.now_ms = T0 + AGAIN_MS as i64;
        assert!(s.guides_due(&env));
        // From here on as if they had come
        s.asked_at = Some(T0);
        // A programme's page for five minutes: the guide stands where it was
        s.window = T0 + 3 * HOUR_MS;
        s.hide(&mut env);
        env.now_ms = T0 + 5 * MIN;
        s.show(&mut env);
        assert_eq!(s.window, T0 + 3 * HOUR_MS);
        assert!(!s.guides_due(&env));
        // The next evening: at now, and the guides are asked for again
        s.hide(&mut env);
        env.now_ms = T0 + 24 * HOUR_MS;
        s.show(&mut env);
        assert_eq!((s.window, s.anchor), (origin_for(T0 + 24 * HOUR_MS), T0 + 24 * HOUR_MS));
        assert!(s.guides_due(&env));
        // Left open: again after half an hour
        s.update(&mut env);
        s.asked_at = Some(env.now_ms);
        assert!(!s.guides_due(&env));
        env.now_ms += HALF_HOUR;
        assert!(s.guides_due(&env));
    }

    #[test]
    fn the_box_the_i_key_and_the_media_keys() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = GuideScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        s.show(&mut env);
        s.update(&mut env);
        // Nothing in the box yet: no Now Playing, the media keys are not used
        assert_eq!(s.now_playing(env.live, T0), None);
        assert!(!s.remote(Remote::NextTrack, &mut env));
        env.mono_ms = 150;
        s.update(&mut env);
        let np = s.now_playing(env.live, T0).unwrap();
        assert_eq!((np.title.as_str(), np.programme.as_str(), np.live, np.has_next), ("n", "DR1", true, true));
        // A click on the box: the channel in focus full screen
        s.click(HIT_BOX, 0, false, &mut env);
        assert!(matches!(env.actions.pop(), Some(Action::PlayLive(0))));
        // i: the focused programme's text, with Se live
        assert!(s.info(None, &mut env));
        match env.actions.pop() {
            Some(Action::Panel(c)) => assert_eq!((c.title.as_str(), c.text.as_str(), c.buttons[0].0.as_str()), ("n", "Om n", "Se live")),
            _ => panic!("the programme's panel"),
        }
        // Next track: DR2 takes the focus (DRTV Ekstra is off air); previous: DR1 again
        s.anchor = T0 + 40 * MIN;
        assert!(s.remote(Remote::NextTrack, &mut env));
        assert_eq!(s.row, 1);
        assert!(s.remote(Remote::PreviousTrack, &mut env));
        assert_eq!(s.row, 0);
        // Hiding stops the box's claim
        s.hide(&mut env);
        assert_eq!(s.now_playing(env.live, T0), None);
    }
}
