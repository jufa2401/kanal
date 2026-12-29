//! Live TV (src/dr/views/live.ts and player/live-player.ts, the TV's views/live.rs and live_player.rs): the channel
//! list with now/next and a progress bar from DR's schedules, the focused channel playing in the preview box after
//! the focus rests 150 ms, and the channel full screen (Enter, a double click or a click on the box) with its info
//! bar, zapping with Up/Down (channels off air are skipped) and the number keys 1-4.

use std::sync::Arc;

use kanal_core::api::schedules::{self, Channel, Programme};
use kanal_core::jobs::Pending;
use kanal_core::live::Key as LiveKey;
use kanal_core::live::nav::{LiveNav, NavEffect, PreviewCmd, SHELF_EDGE, SHELF_SHOWN, SHELF_STEP};
use kanal_core::live::player as liveplay;
use kanal_core::live::state::CHANNEL_KEYS;
use kanal_core::livewatch::{self, Health, LiveGuard, Picture};
use kanal_core::playstate;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Action, Env, Live, PreviewRetry, Screen, more, pick};
use crate::media::{NowPlaying, Remote};
use crate::nav::Key;
use crate::player::{PlayState, VideoRect};
use crate::theme;
use crate::ui::{self, Ui};

/// The info bar on the full-screen channel hides after this long
const INFO_MS: u64 = 5000;

/// The channel's stream for the user's wishes (subtitles / DR1syn variants), as the TV tunes it. AVPlayer picks the
/// master's variant itself, so the master plays as it is.
pub fn stream_url(c: &Channel) -> String {
    let wishes = playstate::live_wishes();
    let variant = liveplay::variant_for(c, &wishes);
    liveplay::stream_for(c, variant, wishes.quality_height).url().to_string()
}

/// A channel's Now Playing: the programme on now, the channel, the programme's picture (else the channel's logo)
pub fn live_now_playing(live: &Live, index: usize, now_ms: i64, playing: bool) -> NowPlaying {
    let c = live.state.channels.get(index).cloned().unwrap_or_default();
    let nn = live.state.now_next(&c, now_ms);
    let (title, artwork_url) = match nn.now {
        Some(p) if !p.image.is_empty() => (p.title.clone(), schedules::image_url(&p.image, 640, 360, schedules::ImageFormat::Jpg)),
        Some(p) => (p.title.clone(), schedules::logo_url(&c, 256)),
        None => (if c.off_air.is_empty() { c.title.clone() } else { c.off_air.clone() }, schedules::logo_url(&c, 256)),
    };
    NowPlaying {
        title,
        programme: c.title.clone(),
        artwork_url,
        elapsed: 0.0,
        duration: None,
        playing,
        live: true,
        can_skip: false,
        has_next: zap_target(live, index, 1, now_ms).is_some_and(|i| i != index),
        has_prev: zap_target(live, index, -1, now_ms).is_some_and(|i| i != index),
    }
}

/// The channel `step` away from `from` that is on air (the TV's CH+/CH−), wrapping
pub fn zap_target(live: &Live, from: usize, step: i32, now_ms: i64) -> Option<usize> {
    let n = live.state.channels.len() as i32;
    if n == 0 {
        return None;
    }
    let mut i = from as i32;
    for _ in 0..n {
        i = (i + step).rem_euclid(n);
        let c = &live.state.channels[i as usize];
        if live.state.on_air(c, now_ms) {
            return Some(i as usize);
        }
    }
    None
}

/// The preview box in the window (logical px): right of the list, under the menu
fn preview_box(vw: f32) -> (f32, f32, f32, f32) {
    let w = (vw * 0.40).clamp(320.0, 680.0);
    let h = w * 9.0 / 16.0;
    (vw - theme::PAD_F - w, theme::MENU_H_F + 16.0, w, h)
}

/// Click targets besides the channel rows (rows 0..n): the box, "MERE", and the shelf's tiles (col = the tile)
const HIT_BOX: usize = usize::MAX;
const HIT_MORE: usize = usize::MAX - 1;
const HIT_SHELF: usize = usize::MAX - 2;

/// The description's font and line height, and how many lines it gets before "MERE" shows
const TEXT_PX: f32 = 16.0;
const TEXT_LINES: usize = 2;
/// An average character of DR's texts is this share of the font size wide
const CHAR_EM: f32 = 0.55;

/// How many lines `text` takes at `width` px (a word-wrapping estimate: the window has no text measuring here)
pub fn lines_needed(text: &str, width: f32, font_px: f32) -> usize {
    let cw = font_px * CHAR_EM;
    let per_line = (width / cw).floor().max(1.0) as usize;
    let (mut lines, mut used) = (0, 0usize);
    for word in text.split_whitespace() {
        let mut len = word.chars().count();
        // A word longer than a line breaks over lines
        while len > per_line {
            if used > 0 {
                lines += 1;
                used = 0;
            }
            lines += 1;
            len -= per_line;
        }
        if used > 0 && used + 1 + len > per_line {
            lines += 1;
            used = 0;
        }
        used += if used > 0 { 1 + len } else { len };
    }
    lines + usize::from(used > 0)
}

/// Whether the description is cut short at the preview's width ("MERE" shows)
pub fn description_cut(text: &str, width: f32) -> bool {
    lines_needed(text, width, TEXT_PX) > TEXT_LINES
}

fn nav_key(key: Key) -> Option<LiveKey> {
    Some(match key {
        Key::Up => LiveKey::Up,
        Key::Down => LiveKey::Down,
        Key::Left => LiveKey::Left,
        Key::Right => LiveKey::Right,
        Key::Enter | Key::Space => LiveKey::Ok,
        Key::Back | Key::Delete => LiveKey::Back,
    })
}

/// A channel's guide being fetched: the channel id and its programmes
type GuideAsk = Pending<(String, Arc<Vec<Programme>>)>;

/// The list's own model is core's `LiveNav` (focus, the 150 ms preview debounce, "MERE", the shelf of earlier and
/// coming programmes); this draws it and performs what it asks for
pub struct LiveScreen {
    nav: LiveNav,
    scroll: ScrollHandle,
    /// The guides asked for (the shelf's programmes), by channel
    guides: Vec<(String, GuideAsk)>,
    /// The channel in the box and whether its picture runs
    previewing: Option<usize>,
    preview_retry: PreviewRetry,
    video_state: PlayState,
    /// What the nav was last given (channels, half minute)
    synced: Option<(usize, i64)>,
    /// The width the description is laid out in, from the last frame
    text_w: f32,
    /// The focus moved and the box has not followed yet (the screen ticks fast until it does)
    settling: bool,
}

impl LiveScreen {
    pub fn new() -> LiveScreen {
        LiveScreen { nav: LiveNav::new(), scroll: ScrollHandle::new(), guides: Vec::new(), previewing: None, preview_retry: PreviewRetry::default(), video_state: PlayState::Loading, synced: None, text_w: preview_box(1280.0).2, settling: true }
    }

    fn ask_guide(&mut self, env: &Env, id: Option<String>) {
        let Some(id) = id else { return };
        if self.guides.iter().any(|(i, _)| *i == id) {
            return;
        }
        let (cache, now, ask) = (env.live.guide_cache.clone(), env.now_ms, id.clone());
        self.guides.push((id, env.jobs.run(move |net| schedules::fetch_guide(net, &cache, &ask, now, schedules::GUIDE_HOURS).map(|g| (ask.clone(), g)))));
    }

    fn cut(&self, live: &Live, now: i64) -> bool {
        live.state.preview(self.nav.focus(), now).is_some_and(|p| description_cut(&p.text, self.text_w))
    }

    fn effect(&mut self, effect: NavEffect, env: &mut Env) {
        match effect {
            NavEffect::Play(i) => env.act(Action::PlayLive(i)),
            NavEffect::Programme(i, p) => pick(env, i, &p),
            NavEffect::More(i, p) => more(env, i, &p),
        }
    }
}

impl Screen for LiveScreen {
    fn show(&mut self, env: &mut Env) {
        // Back from full screen or another section: the box plays again (after the debounce)
        self.synced = None;
        self.settling = true;
        let g = self.nav.show(&env.live.state, env.now_ms);
        self.ask_guide(env, g);
    }

    fn hide(&mut self, _env: &mut Env) {
        self.nav.hide();
        self.previewing = None;
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let now = env.now_ms;
        let mut changed = false;
        // The description's "MERE" is decided before the nav looks at it
        let cut = self.cut(env.live, now);
        self.nav.set_description_cut(cut);
        // New channels, and every half minute: the shelf and the on-air check
        let sync = (env.live.state.channels.len(), now / kanal_core::live::state::TICK_MS);
        if self.synced != Some(sync) {
            self.synced = Some(sync);
            let g = self.nav.set_data(&env.live.state, now);
            self.ask_guide(env, g);
            self.settling = true;
            changed = true;
        }
        if self.nav.poll_preview(now) {
            self.settling = false;
            let o = self.nav.preview_now(&env.live.state, now);
            match o.command {
                Some(PreviewCmd::Play(i)) => {
                    if let Some(c) = env.live.state.channels.get(i).cloned() {
                        if let Err(e) = env.video.tune(&stream_url(&c)) {
                            eprintln!("kanal: preview {}: {e}", c.title);
                        }
                        self.previewing = Some(i);
                    }
                }
                Some(PreviewCmd::Stop) => {
                    env.video.stop();
                    self.previewing = None;
                }
                None => {}
            }
            self.ask_guide(env, o.guide_for);
            changed = true;
        }
        // The guides that came: the shelf shows the focused channel's programmes
        for (_, job) in &mut self.guides {
            if let Some(Ok((id, list))) = job.poll() {
                if env.live.state.set_guide(&id, list) {
                    self.nav.guide_arrived(&env.live.state, &id, now);
                }
                changed = true;
            }
        }
        self.guides.retain(|(_, j)| j.waiting());
        if env.live.state.channels.is_empty() {
            // Nothing to settle on until the channels are here
            self.settling = false;
        }
        if self.previewing.is_some() {
            self.preview_retry.watch(env.video, env.mono_ms);
        }
        let state = env.video.state();
        if let Some(i) = self.previewing {
            self.nav.set_preview_running(i, state == PlayState::Playing);
        }
        if state != self.video_state {
            self.video_state = state;
            changed = true;
        }
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        let Some(k) = nav_key(key) else { return false };
        let o = self.nav.on_key(&env.live.state, k, env.now_ms);
        if let Some(e) = o.effect {
            self.effect(e, env);
        }
        if o.handled {
            self.scroll.scroll_to_item(self.nav.focus());
            self.settling = true;
        }
        o.handled
    }

    fn click(&mut self, row: usize, col: usize, double: bool, env: &mut Env) {
        let n = env.live.state.channels.len();
        match row {
            HIT_BOX if n > 0 => env.act(Action::PlayLive(self.nav.focus())),
            HIT_MORE => {
                if let Some(e) = self.nav.on_key(&env.live.state, LiveKey::Blue, env.now_ms).effect {
                    self.effect(e, env);
                }
            }
            HIT_SHELF => {
                let tile = self.nav.shelf_view().tiles.get(col).map(|t| t.programme.clone());
                if let Some(p) = tile {
                    pick(env, self.nav.focus(), &p);
                }
            }
            r if r < n => {
                if self.nav.focus() != r {
                    self.nav.set_focus(&env.live.state, r, env.now_ms);
                    self.settling = true;
                }
                if double {
                    env.act(Action::PlayLive(r));
                }
            }
            _ => {}
        }
    }

    fn hover(&mut self, _row: usize, _col: usize, _env: &mut Env) -> bool {
        // The list follows clicks, not the pointer: hovering would zap the box
        false
    }

    /// "MERE" for the focused channel's programme (the i key), a channel's or a shelf tile's (a right-click)
    fn info(&mut self, at: Option<(usize, usize)>, env: &mut Env) -> bool {
        let n = env.live.state.channels.len();
        match at {
            Some((HIT_SHELF, col)) => {
                let tile = self.nav.shelf_view().tiles.get(col).map(|t| t.programme.clone());
                match tile {
                    Some(p) => {
                        more(env, self.nav.focus(), &p);
                        true
                    }
                    None => false,
                }
            }
            Some((r, _)) if r < n => {
                self.nav.set_focus(&env.live.state, r, env.now_ms);
                self.settling = true;
                self.info(None, env)
            }
            Some(_) => false,
            None => match self.nav.on_key(&env.live.state, LiveKey::Blue, env.now_ms).effect {
                Some(e) => {
                    self.effect(e, env);
                    true
                }
                None => false,
            },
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
            }
            // The next and the previous channel on air take the focus (from where it is), and the box follows
            Remote::NextTrack | Remote::PreviousTrack => {
                let step = if cmd == Remote::NextTrack { 1 } else { -1 };
                match zap_target(env.live, self.nav.focus(), step, env.now_ms) {
                    Some(j) => {
                        self.nav.set_focus(&env.live.state, j, env.now_ms);
                        self.scroll.scroll_to_item(j);
                        self.settling = true;
                    }
                    None => return false,
                }
            }
            Remote::SkipForward(_) | Remote::SkipBackward(_) => return false,
        }
        true
    }

    /// The channel in the box is what plays: it is Now Playing
    fn now_playing(&self, live: &Live, now_ms: i64) -> Option<NowPlaying> {
        let i = self.previewing?;
        Some(live_now_playing(live, i, now_ms, self.video_state != PlayState::Paused))
    }

    fn can_focus(&self) -> bool {
        true
    }

    fn tick_ms(&self) -> u64 {
        if self.settling || !self.guides.is_empty() { 50 } else { 1000 }
    }

    fn video_rect(&self, vw: f32, _vh: f32) -> Option<VideoRect> {
        let (x, y, w, h) = preview_box(vw);
        Some(VideoRect { x, y, w, h })
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        let live = ui.live;
        let rows = live.state.rows(ui.now_ms);
        let focused = self.nav.focus();
        let (_, _, bw, bh) = preview_box(ui.vw);
        self.text_w = bw;
        // The box's column ends at the right margin, where `preview_box` puts the video
        let list_w = ui.vw - bw - theme::PAD_F - 32.0;
        let mut list = div().id("channels").w(px(list_w)).h_full().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll).flex().flex_col().gap(px(8.0)).pl(theme::PAD).pt(px(16.0)).pb(px(40.0));
        if rows.is_empty() {
            let text = live.error.clone().unwrap_or_else(|| "Henter kanalerne …".into());
            list = list.child(div().text_size(px(19.0)).text_color(theme::white(0.6)).child(text));
        }
        for (i, r) in rows.iter().enumerate() {
            let lit = self.nav.row_focused(i) && ui.focused;
            let current = i == focused;
            let logo = ui.image(&r.logo_url);
            list = list.child(
                ui.hit(format!("ch-{i}"), i, 0)
                    .flex()
                    .items_center()
                    .gap(px(18.0))
                    .px(px(16.0))
                    .py(px(12.0))
                    .rounded(px(14.0))
                    .bg(if lit { theme::white(0.16) } else if current { theme::white(0.07) } else { theme::black(0.0) })
                    .border_2()
                    .border_color(if lit { theme::white(0.9) } else { theme::black(0.0) })
                    .hover(|d| d.bg(theme::white(0.1)))
                    .child(
                        div().flex_none().w(px(64.0)).h(px(64.0)).rounded(px(12.0)).bg(theme::tile_bg()).flex().items_center().justify_center().child(match logo {
                            Some(l) => img(l).w(px(48.0)).h(px(48.0)).object_fit(ObjectFit::Contain).into_any_element(),
                            None => div().text_size(px(14.0)).child(r.name.clone()).into_any_element(),
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(div().text_size(px(19.0)).font_weight(FontWeight::SEMIBOLD).truncate().child(r.now_title.clone()))
                            .child(div().text_size(px(15.0)).text_color(theme::white(0.6)).child(if r.time.is_empty() { r.name.clone() } else { format!("{}  ·  {}", r.name, r.time) }))
                            .when(r.show_bar, |d| d.child(ui::bar(r.progress_pct as f32 / 100.0, px(220.0), px(4.0))))
                            .when(!r.next.is_empty(), |d| d.child(div().text_size(px(14.0)).text_color(theme::white(0.45)).truncate().child(r.next.clone()))),
                    ),
            );
        }
        // The box: the video shows through it; the programme's picture covers it until the picture runs
        let preview = live.state.preview(focused, ui.now_ms);
        let running = self.previewing == Some(focused) && ui.video_state == PlayState::Playing;
        let still = if running { None } else { preview.as_ref().and_then(|p| ui.image(&p.image_url)) };
        let boxed = ui
            .hit("live-box", HIT_BOX, 0)
            .w(px(bw))
            .h(px(bh))
            .flex_none()
            .rounded(px(12.0))
            .overflow_hidden()
            .when(!running, |d| d.bg(theme::tile_bg()))
            .when_some(still, |d, s| d.child(img(s).size_full().object_fit(ObjectFit::Cover)));
        let more_shown = self.nav.more_shown();
        let more_lit = self.nav.more_focused() && ui.focused;
        let more = more_shown.then(|| {
            ui.hit("live-more", HIT_MORE, 0)
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(10.0))
                .h(px(26.0))
                .rounded(px(13.0))
                .bg(if more_lit { theme::white(0.2) } else { theme::black(0.0) })
                .border_2()
                .border_color(if more_lit { theme::white(0.9) } else { theme::black(0.0) })
                .hover(|d| d.bg(theme::white(0.14)))
                .child(div().w(px(12.0)).h(px(12.0)).rounded(px(6.0)).bg(theme::c(0x2f, 0x7b, 0xf0, 1.0)))
                .child(div().text_size(px(14.0)).font_weight(FontWeight::BOLD).child("MERE"))
        });
        let info = preview.map(|p| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .pt(px(14.0))
                .child(div().text_size(px(15.0)).text_color(theme::white(0.6)).truncate().child(p.time_line))
                .child(div().text_size(px(24.0)).font_weight(FontWeight::BOLD).truncate().child(p.title))
                .child(div().text_size(px(TEXT_PX)).line_height(px(23.0)).h(px(46.0)).overflow_hidden().text_color(theme::white(0.8)).child(p.text))
                .child(div().h(px(26.0)).flex().items_center().children(more))
        });
        let shelf = self.shelf(ui, bw);
        div()
            .size_full()
            .flex()
            .child(list)
            .child(div().pt(px(16.0)).pl(px(32.0)).w(px(bw + 32.0)).flex().flex_col().child(boxed).when_some(info, |d, i| d.child(i)).when_some(shelf, |d, s| d.child(s)))
            .into_any_element()
    }
}

impl LiveScreen {
    /// The shelf: the focused channel's earlier programmes (on demand) and the coming ones, three in view
    fn shelf(&self, ui: &mut Ui, width: f32) -> Option<AnyElement> {
        if !self.nav.shelf_ready() {
            return None;
        }
        let view = self.nav.shelf_view();
        if view.tiles.is_empty() {
            return None;
        }
        let gap = 12.0;
        let tile_w = (width - 2.0 * gap) / SHELF_SHOWN as f32;
        let tile_h = tile_w * 9.0 / 16.0;
        // "Tidligere" over the first tile in view, "Næste" over the first coming one
        let next_at = view.next_head.map(|x| ((x - SHELF_EDGE) / SHELF_STEP).max(0) as usize);
        let mut tiles: Vec<AnyElement> = Vec::new();
        for (i, t) in view.tiles.iter().enumerate().filter(|(_, t)| t.visible) {
            let k = view.tiles.iter().take(i).filter(|t| t.visible).count();
            let head = if k == 0 && view.earlier_head {
                "Tidligere"
            } else if Some(k) == next_at {
                "Næste"
            } else {
                ""
            };
            let url = if t.load_image { schedules::tile_image_url(&t.programme.image, 208, 117) } else { String::new() };
            let art = ui.image(&url);
            let lit = t.focused && ui.focused;
            let p = &t.programme;
            let over = p.end <= ui.now_ms;
            tiles.push(
                div()
                    .flex_none()
                    .w(px(tile_w))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().h(px(18.0)).text_size(px(13.0)).font_weight(FontWeight::BOLD).text_color(theme::white(0.6)).child(head))
                    .child(
                        ui.hit(format!("shelf-{i}"), HIT_SHELF, i)
                            .w(px(tile_w))
                            .h(px(tile_h))
                            .rounded(px(8.0))
                            .overflow_hidden()
                            .bg(theme::tile_bg())
                            .border_2()
                            .border_color(if lit { theme::white(0.9) } else { theme::black(0.0) })
                            .when_some(art, |d, a| d.child(img(a).size_full().object_fit(ObjectFit::Cover))),
                    )
                    .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::white(if lit { 1.0 } else { 0.8 })).truncate().child(p.title.clone()))
                    .child(div().text_size(px(12.0)).text_color(theme::white(0.5)).child(if over { format!("{}  ·  afspil", p.start_clock) } else { p.start_clock.clone() }))
                    .into_any_element(),
            );
        }
        Some(div().pt(px(10.0)).flex().gap(px(gap)).children(tiles).into_any_element())
    }
}

/// A channel full screen
pub struct LivePlayerScreen {
    index: usize,
    url: String,
    /// The fallback ladder: the channel's stream, its master again, the backup, giving up (core, as on the TV)
    ladder: liveplay::Ladder,
    /// Every way the picture stops without an error (frozen, buffering for good, no picture, a live stream that
    /// "ends"): loaded again, the second time within a minute the next stream
    guard: LiveGuard,
    /// Every stream failed: the channel is tried again by itself at this time (mono ms), as a stop and start would
    retry_at: Option<u64>,
    /// Automatic tries since the channel last played steadily
    retries: u32,
    info_until: u64,
    problem: String,
    tuned_at: u64,
    state: PlayState,
    seen: String,
}

/// The player's state as the live guard reads it (a failure is the ladder's, not the guard's)
fn picture_of(state: PlayState) -> Picture {
    match state {
        PlayState::Playing => Picture::Running,
        PlayState::Paused => Picture::Paused,
        PlayState::Buffering => Picture::Buffering,
        PlayState::Ended => Picture::Ended,
        PlayState::Loading | PlayState::Failed => Picture::Loading,
    }
}

impl LivePlayerScreen {
    pub fn new(index: usize) -> LivePlayerScreen {
        LivePlayerScreen {
            index,
            url: String::new(),
            ladder: liveplay::Ladder::new(),
            guard: LiveGuard::default(),
            retry_at: None,
            retries: 0,
            info_until: 0,
            problem: String::new(),
            tuned_at: 0,
            state: PlayState::Loading,
            seen: String::new(),
        }
    }

    /// A channel (a zap, the screen shown, Enter after giving up): its stream for the wishes from the top of the ladder.
    /// The preview's stream goes on when it is the same (`Video::tune`).
    fn tune(&mut self, env: &mut Env, index: usize) {
        let Some(c) = env.live.state.channels.get(index).cloned() else { return };
        self.index = index;
        self.ladder.reset();
        self.guard.forget();
        self.retries = 0;
        self.info_until = env.mono_ms + INFO_MS;
        eprintln!("kanal: live {}", c.title);
        self.load_top(env, &c, false);
    }

    /// The channel's first stream (the ladder's top)
    fn load_top(&mut self, env: &mut Env, c: &Channel, fresh: bool) {
        let url = match self.ladder.tune(c, &playstate::live_wishes()) {
            liveplay::Tune::Load(src) => src.url().to_string(),
            liveplay::Tune::AlreadyTuned => stream_url(c),
        };
        self.start(env, url, fresh);
    }

    /// Plays `url`; `fresh`: loaded anew even when it is the address playing (a reload), else a preview of the same
    /// stream goes on
    fn start(&mut self, env: &mut Env, url: String, fresh: bool) {
        self.url = url;
        self.problem.clear();
        self.retry_at = None;
        self.tuned_at = env.mono_ms;
        self.guard.reset();
        let r = if fresh { env.video.play(&self.url, 0.0) } else { env.video.tune(&self.url) };
        if let Err(e) = r {
            self.problem = e;
        }
    }

    /// The stream failed or stalled again: the next of the channel's streams, else nothing plays and the channel is
    /// tried again by itself after a while
    fn step_on(&mut self, env: &mut Env) {
        let Some(c) = env.live.state.channels.get(self.index).cloned() else { return };
        match self.ladder.on_error(&c) {
            liveplay::Step::Load { url, note, toast, .. } => {
                eprintln!("kanal: live {}: {note}", c.title);
                if let Some(t) = toast {
                    env.act(Action::Toast(t));
                }
                self.start(env, url, true);
            }
            liveplay::Step::GiveUp => {
                let wait = livewatch::retry_after_ms(self.retries);
                eprintln!("kanal: live {}: every stream failed, trying again in {} s", c.title, wait / 1000);
                env.video.stop();
                self.retry_at = Some(env.mono_ms + wait);
                self.problem = format!("{} · prøver igen om {} s · Enter: prøv nu", liveplay::GAVE_UP, wait / 1000);
            }
        }
    }

    /// Watches the picture: a stall loads the stream again, a failure goes down the ladder, a steady minute starts the
    /// ladder over, and after giving up the channel is tried again when its time comes
    fn watch(&mut self, env: &mut Env) {
        let now = env.mono_ms;
        let title = env.live.state.channels.get(self.index).map(|c| c.title.clone()).unwrap_or_default();
        if let Some(at) = self.retry_at {
            if now >= at
                && let Some(c) = env.live.state.channels.get(self.index).cloned()
            {
                self.retries += 1;
                eprintln!("kanal: live {title}: trying again by itself (try {})", self.retries);
                self.ladder.reset();
                self.guard.forget();
                self.load_top(env, &c, true);
            }
            return;
        }
        if !self.problem.is_empty() {
            return;
        }
        let position_ms = env.video.position().map(|s| (s.max(0.0) * 1000.0) as u64).unwrap_or(0);
        match self.guard.tick(now, picture_of(self.state), position_ms) {
            Some(Health::Steady) => {
                if self.ladder.steady() || self.retries > 0 {
                    eprintln!("kanal: live {title}: playing steadily again, the fallbacks start over");
                }
                self.retries = 0;
            }
            Some(Health::Stalled { kind, again: false }) => {
                eprintln!("kanal: live {title}: {}, loading it again", kind.name());
                let url = self.url.clone();
                self.start(env, url, true);
            }
            Some(Health::Stalled { kind, again: true }) => {
                eprintln!("kanal: live {title}: {} again within a minute, the next stream", kind.name());
                self.step_on(env);
            }
            None => {
                if self.state == PlayState::Failed && now.saturating_sub(self.tuned_at) > 800 {
                    eprintln!("kanal: live {title}: the stream failed");
                    self.step_on(env);
                }
            }
        }
    }
}

impl Screen for LivePlayerScreen {
    fn show(&mut self, env: &mut Env) {
        let i = self.index;
        self.tune(env, i);
    }

    fn update(&mut self, env: &mut Env) -> bool {
        self.state = env.video.state();
        self.watch(env);
        let sig = format!("{}|{:?}|{}|{}", env.mono_ms < self.info_until, self.state, self.problem, env.now_ms / 30_000);
        let changed = sig != self.seen;
        self.seen = sig;
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        match key {
            Key::Up | Key::Down => {
                if let Some(i) = zap_target(env.live, self.index, if key == Key::Up { -1 } else { 1 }, env.now_ms) {
                    self.tune(env, i);
                }
                true
            }
            // Given up (or a load refused): Enter tries the channel again now
            Key::Enter | Key::Space if !self.problem.is_empty() => {
                let i = self.index;
                self.tune(env, i);
                true
            }
            Key::Enter | Key::Space | Key::Left | Key::Right => {
                self.info_until = env.mono_ms + INFO_MS;
                true
            }
            Key::Back | Key::Delete => false,
        }
    }

    fn typed(&mut self, text: &str, env: &mut Env) -> bool {
        // 1-4: the first four channels
        match text.parse::<usize>() {
            Ok(n) if (1..=CHANNEL_KEYS).contains(&n) && n <= env.live.state.channels.len() => {
                self.tune(env, n - 1);
                true
            }
            _ => false,
        }
    }

    fn click(&mut self, row: usize, _col: usize, double: bool, env: &mut Env) {
        if row == 1 {
            env.act(Action::Back);
        } else if row == 3 {
            env.act(Action::ToggleMute);
        } else if row == 2 || double {
            env.act(Action::ToggleFullScreen);
        } else {
            self.info_until = env.mono_ms + INFO_MS;
        }
    }

    fn controls_shown(&self, mono_ms: u64) -> bool {
        mono_ms < self.info_until || !self.problem.is_empty()
    }

    fn remote(&mut self, cmd: Remote, env: &mut Env) -> bool {
        let paused = env.video.state() == PlayState::Paused;
        match cmd {
            Remote::Play | Remote::Pause | Remote::Toggle => {
                let play = match cmd {
                    Remote::Play => true,
                    Remote::Pause => false,
                    _ => paused,
                };
                if let Some(p) = env.video.p() {
                    if play { p.play() } else { p.pause() }
                }
            }
            // Next / previous track: the next / previous channel on air
            Remote::NextTrack | Remote::PreviousTrack => match zap_target(env.live, self.index, if cmd == Remote::NextTrack { 1 } else { -1 }, env.now_ms) {
                Some(i) => self.tune(env, i),
                None => return false,
            },
            Remote::SkipForward(_) | Remote::SkipBackward(_) => return false,
        }
        self.info_until = env.mono_ms + INFO_MS;
        true
    }

    fn now_playing(&self, live: &Live, now_ms: i64) -> Option<NowPlaying> {
        if !self.problem.is_empty() {
            return None;
        }
        Some(live_now_playing(live, self.index, now_ms, self.state != PlayState::Paused))
    }

    fn mouse_moved(&mut self, env: &mut Env) -> bool {
        let was = env.mono_ms < self.info_until;
        self.info_until = env.mono_ms + INFO_MS;
        !was
    }

    fn video_rect(&self, vw: f32, vh: f32) -> Option<VideoRect> {
        Some(VideoRect { x: 0.0, y: 0.0, w: vw, h: vh })
    }

    fn full_screen(&self) -> bool {
        true
    }

    fn tick_ms(&self) -> u64 {
        500
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        let shown = self.seen.starts_with("true") || !self.problem.is_empty() || self.state != PlayState::Playing;
        let picture = ui.hit("live-picture", 0, 0).absolute().inset_0();
        let mut root = div().size_full().relative().child(ui.volume_wheel(picture));
        if shown {
            let live = ui.live;
            let c = live.state.channels.get(self.index).cloned().unwrap_or_default();
            let nn = live.state.now_next(&c, ui.now_ms);
            let (title, time, share) = match nn.now {
                Some(p) => (p.title.clone(), schedules::time_range(p), kanal_core::danish_time::progress(p.start, p.end, ui.now_ms) as f32),
                None => (if c.off_air.is_empty() { c.title.clone() } else { c.off_air.clone() }, String::new(), 0.0),
            };
            let next = nn.next.map(schedules::next_line).unwrap_or_default();
            let logo = ui.image(&schedules::logo_url(&c, 44));
            let state = match self.state {
                PlayState::Loading => "Indlæser …",
                PlayState::Buffering => "Buffer …",
                _ => "",
            };
            let back = ui.hit("live-back", 1, 0).occlude().px(px(16.0)).h(px(36.0)).flex().items_center().rounded(px(18.0)).bg(theme::black(0.5)).text_size(px(16.0)).hover(|d| d.bg(theme::white(0.25))).child("‹ Tilbage");
            let full = ui.full_screen_button("live-fullscreen", 2, 0);
            let sound = ui.volume_control("live-volume", 3, 0);
            let right = div().flex().gap(px(10.0)).child(sound).child(full);
            root = root.child(div().absolute().top(px(34.0)).left(theme::PAD).right(theme::PAD).flex().justify_between().child(back).child(right));
            root = root.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .px(theme::PAD)
                    .pt(px(60.0))
                    .pb(px(28.0))
                    .bg(linear_gradient(180.0, linear_color_stop(theme::black(0.0), 0.0), linear_color_stop(theme::black(0.85), 0.5)))
                    .flex()
                    .items_center()
                    .gap(px(22.0))
                    .when_some(logo, |d, l| d.child(img(l).w(px(66.0)).h(px(66.0)).object_fit(ObjectFit::Contain)))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(div().px(px(8.0)).py(px(2.0)).rounded(px(5.0)).bg(theme::live_red()).text_size(px(13.0)).font_weight(FontWeight::BOLD).child("LIVE"))
                                    .child(div().text_size(px(16.0)).text_color(theme::white(0.7)).child(if time.is_empty() { c.title.clone() } else { format!("{}  ·  {}", c.title, time) }))
                                    .child(div().text_size(px(16.0)).text_color(theme::white(0.7)).child(state)),
                            )
                            .child(div().text_size(px(30.0)).font_weight(FontWeight::BOLD).truncate().child(title))
                            .when(nn.now.is_some(), |d| d.child(ui::bar(share, px(ui.vw - 2.0 * theme::PAD_F - 90.0), px(5.0))))
                            .child(
                                div()
                                    .flex()
                                    .text_size(px(15.0))
                                    .text_color(theme::white(0.6))
                                    .child(next)
                                    .child(div().flex_1())
                                    .child(if self.problem.is_empty() { "op/ned: skift kanal  ·  1-4: kanal  ·  Esc: tilbage".to_string() } else { self.problem.clone() }),
                            ),
                    ),
            );
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{HIT_BOX, LiveScreen, description_cut, lines_needed, live_now_playing, preview_box, zap_target};
    use crate::media::Remote;
    use crate::nav::Key;
    use crate::screens::{Action, Env, Live, Screen, Video};
    use kanal_core::api::schedules::tests::{iso, sample_channels, sample_schedules};
    use kanal_core::api::schedules::{Channel, Programme};
    use kanal_core::jobs::Jobs;
    use kanal_core::live::nav::Zone;
    use kanal_core::live::state::LiveState;
    use kanal_core::net::Net;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn prog(id: &str, start_min: i64, end_min: i64, item: &str, text: &str) -> Programme {
        Programme {
            id: id.into(),
            title: id.into(),
            start: T0 + start_min * MIN,
            end: T0 + end_min * MIN,
            start_clock: "20:45".into(),
            end_clock: "21:30".into(),
            item_id: item.into(),
            description: text.into(),
            ..Default::default()
        }
    }

    /// DR1: an earlier programme (on demand), one on now with a long text, one coming; DR2: one on now
    fn rig() -> (Jobs, Live) {
        let ch = |id: &str, title: &str| Channel { id: id.into(), title: title.into(), ..Default::default() };
        let mut state = LiveState::with(vec![ch("1", "DR1"), ch("2", "DR2")], Default::default());
        state.schedules.insert("1".into(), vec![prog("e", -90, -30, "55", "Før"), prog("n", -5, 25, "", &"Lang tekst. ".repeat(40)), prog("c", 25, 60, "", "Senere")]);
        state.schedules.insert("2".into(), vec![prog("n2", -10, 20, "", "Kort")]);
        // No workers: the shelf's guide is asked for and never comes (no network in tests)
        (Jobs::new(Net::new(), 0), Live { state, loaded: true, ..Default::default() })
    }

    /// The screen shown and settled: the focus has rested 150 ms, the box and the shelf are in
    fn settle(s: &mut LiveScreen, env: &mut Env) {
        s.show(env);
        s.update(env);
        env.now_ms = T0 + 150;
        s.update(env);
    }

    #[test]
    fn the_box_follows_the_focus_after_150_ms_and_the_shelf_and_mere_come_with_it() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = LiveScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        s.show(&mut env);
        s.update(&mut env);
        env.now_ms = T0 + 149;
        s.update(&mut env);
        assert_eq!(s.previewing, None, "not before the focus has rested");
        env.now_ms = T0 + 150;
        s.update(&mut env);
        assert_eq!(s.previewing, Some(0));
        assert!(s.nav.more_shown(), "the description takes more than two lines");
        let shelf: Vec<String> = s.nav.shelf_view().tiles.iter().map(|t| t.programme.id.clone()).collect();
        assert_eq!(shelf, ["e", "c"], "the earlier programme on demand, and the coming one");
        assert!(!s.settling, "the screen ticks slowly again");
    }

    #[test]
    fn right_goes_to_mere_enter_opens_the_text_and_the_shelf_plays_an_earlier_programme() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = LiveScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        settle(&mut s, &mut env);
        assert!(s.key(Key::Right, &mut env));
        assert_eq!(s.nav.zone(), Zone::More);
        assert!(s.key(Key::Enter, &mut env));
        match env.actions.pop() {
            Some(Action::Panel(c)) => assert_eq!((c.title.as_str(), c.buttons[0].0.as_str(), c.meta.starts_with("DR1")), ("n", "Se live", true)),
            _ => panic!("MERE opens the programme's panel"),
        }
        assert!(s.key(Key::Right, &mut env));
        assert_eq!(s.nav.zone(), Zone::Shelf);
        assert!(s.key(Key::Enter, &mut env));
        assert!(matches!(env.actions.pop(), Some(Action::PlayVod { item, .. }) if item.id == "55"));
        // Left from the first tile and Back both come back to the channels; Up at the top is the menu's
        assert!(s.key(Key::Back, &mut env));
        assert_eq!(s.nav.zone(), Zone::List);
        assert!(!s.key(Key::Up, &mut env));
    }

    #[test]
    fn a_click_picks_a_channel_a_double_click_plays_it_and_the_i_key_opens_the_text() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = LiveScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        settle(&mut s, &mut env);
        s.click(1, 0, false, &mut env);
        assert_eq!(s.nav.focus(), 1);
        assert!(env.actions.is_empty(), "a click only picks the channel for the box");
        s.click(1, 0, true, &mut env);
        assert!(matches!(env.actions.pop(), Some(Action::PlayLive(1))));
        s.click(HIT_BOX, 0, false, &mut env);
        assert!(matches!(env.actions.pop(), Some(Action::PlayLive(1))), "a click on the box goes full screen");
        // The i key: the focused channel's programme; a right-click on another row moves the focus there first
        assert!(s.info(None, &mut env));
        assert!(matches!(env.actions.pop(), Some(Action::Panel(c)) if c.title == "n2"));
        assert!(s.info(Some((0, 0)), &mut env));
        assert_eq!(s.nav.focus(), 0);
        assert!(matches!(env.actions.pop(), Some(Action::Panel(c)) if c.title == "n"));
    }

    #[test]
    fn the_channel_in_the_box_is_now_playing_and_next_track_moves_the_focus() {
        let (jobs, mut live) = rig();
        let mut video = Video::default();
        let mut s = LiveScreen::new();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: T0, mono_ms: 0 };
        // Nothing in the box yet: no Now Playing, the media keys are not used
        assert_eq!(s.now_playing(env.live, T0), None);
        assert!(!s.remote(Remote::NextTrack, &mut env));
        settle(&mut s, &mut env);
        let np = s.now_playing(env.live, T0 + 150).unwrap();
        assert_eq!((np.title.as_str(), np.programme.as_str(), np.live, np.has_next, np.has_prev), ("n", "DR1", true, true, true));
        assert!(s.remote(Remote::NextTrack, &mut env));
        assert_eq!(s.nav.focus(), 1, "the box follows the next channel on air");
        assert!(s.remote(Remote::PreviousTrack, &mut env));
        assert_eq!(s.nav.focus(), 0);
        assert!(!s.remote(Remote::SkipForward(10.0), &mut env), "a live channel has no skipping");
    }

    #[test]
    fn zapping_skips_channels_off_air_and_wraps() {
        let live = Live { state: LiveState::with(sample_channels(), sample_schedules()), ..Default::default() };
        // The sample's third channel (DRTV Ekstra) has an off-air text and no programme at this time
        let now = iso("2026-12-03T23:30:00Z");
        assert_eq!(zap_target(&live, 0, 1, now), Some(1));
        assert_eq!(zap_target(&live, 1, 1, now), Some(0));
        assert_eq!(zap_target(&live, 0, -1, now), Some(1));
        assert_eq!(zap_target(&Live::default(), 0, 1, now), None);
    }

    #[test]
    fn now_playing_is_the_programme_on_the_channel_live() {
        let live = Live { state: LiveState::with(sample_channels(), sample_schedules()), ..Default::default() };
        let np = live_now_playing(&live, 0, iso("2026-12-03T10:30:00Z"), true);
        assert_eq!((np.title.as_str(), np.programme.as_str(), np.artwork_url.as_str()), ("Sporløs UK", "DR1", "https://x.example/b.jpg"));
        assert!(np.live && np.playing && !np.can_skip && np.duration.is_none());
        assert!(np.has_next && np.has_prev, "DR2 is on air, before and after DR1 in the loop");
        // Nothing on: the channel's name and logo
        let off = live_now_playing(&live, 0, iso("2026-12-03T23:30:00Z"), false);
        assert_eq!(off.title, "DR1");
        assert!(off.artwork_url.contains("ResizeImage") && !off.playing);
    }

    #[test]
    fn the_description_is_cut_when_it_takes_more_than_two_lines() {
        let w = preview_box(1280.0).2;
        assert_eq!(lines_needed("", w, 16.0), 0);
        assert_eq!(lines_needed("Kort tekst.", w, 16.0), 1);
        let long = "Lang tekst om et program der varer og varer. ".repeat(12);
        assert!(lines_needed(&long, w, 16.0) > 2);
        assert!(description_cut(&long, w));
        assert!(!description_cut("Kort tekst.", w));
        // A narrow box wraps the same text onto more lines
        let text = "Nyhederne fra ind- og udland med dagens vigtigste historier og vejret til sidst.";
        assert!(lines_needed(text, 200.0, 16.0) > lines_needed(text, 600.0, 16.0));
        // A word longer than a line does not loop
        assert_eq!(lines_needed(&"x".repeat(200), 100.0, 16.0), 200_usize.div_ceil((100.0_f32 / 8.8).floor() as usize));
    }

    #[test]
    fn the_box_sits_right_of_the_list() {
        let (x, y, w, h) = preview_box(1280.0);
        assert_eq!((x + w, y), (1280.0 - 56.0, 80.0));
        assert!((h - w * 9.0 / 16.0).abs() < 0.01);
    }
}
