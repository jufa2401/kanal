//! What the Live section, the Tv-guide and the full-screen live player share (src/dr/main.ts' live data and
//! live-player.ts, on top of `live/` and `api/schedules`): the channels and their schedules (refreshed on the
//! half-minute tick, saved under the web app's `live` key), each channel's guide (fetched on a worker, kept 30
//! minutes), and the one stream the media server plays: the preview in the Live section's box, the guide's small
//! picture, or full screen. One `LiveHub` per app, shared as `Hub` (`Rc<RefCell<..>>`); the shell calls
//! `update` once per loop turn.
//!
//! Playback: `Tuner` decides what the media server is told (`Cmd::Play` with the channel's master, or DR's own
//! subtitle/syn stream; the fallback ladder when a stream fails; `Cmd::Stop`). A preview and the full-screen player
//! are the same stream in a different place on screen (`LiveState::video`), so going full screen from the preview
//! loads nothing: `handoff` tells the shell not to stop the stream between the two screens.
//!
//! A picture that stops without an error is loaded again at the live edge (`livewatch::LiveGuard`: frozen four seconds
//! on the media server's `currentTime`, buffering 12 s, no picture 20 s, a live stream that "ends"), the second time
//! within a minute goes on to the next stream, and after the last stream the tuner tries again by itself; the first
//! picture of each zap is timed in the log (`zap DR1: 1234 ms`, `noteZap`).

use crate::api::catalog::{Images, Item};
use crate::api::playback as pb;
use crate::api::schedules::{self, GuideCache, Programme, Schedules};
use crate::api::store::{self, Store};
use crate::danish_time::now_ms;
use crate::jobs::{Jobs, Pending};
use crate::live::actions::{ProgrammeAction, ProgrammeItem};
use crate::live::player::{self as lp, Ladder, StreamSource, Tune};
use crate::livewatch::{Health, LiveGuard, PerfLog, Picture};
use crate::live::state::{LIVE_START_MS, LiveState as Data, next_tick_delay};
use crate::media::{Cmd, Status};
use crate::playstate;
use crate::sdl::Rect;
use crate::ui::anim::Anim;
use crate::ui::gfx::{Gfx, rect};
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key};
use crate::views::live_player::LivePlayerView;
use crate::views::player::VodPlayerView;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type Hub = Rc<RefCell<LiveHub>>;

/// A guide already asked for is asked again no sooner than this (DR's answer is cached 30 minutes, so asking is cheap,
/// but each ask is a job on a worker)
const GUIDE_ASK_MS: i64 = 20_000;
/// A failure counts only this long after the load was sent: the media thread picks a command up within 20 ms but may
/// be busy unloading the last stream, and the status is stale until then
const FAIL_GATE_MS: u64 = 1500;
/// The picture counts as running this long after the load was sent (same staleness)
const RUN_GATE_MS: u64 = 300;

// ---- keys

/// The remote's key as the live models read it. LIST and GUIDE are the shell's (LIST on a programme is not a live key).
pub fn live_key(key: Key) -> Option<crate::live::Key> {
    use crate::live::Key as L;
    Some(match key {
        Key::Up => L::Up,
        Key::Down => L::Down,
        Key::Left => L::Left,
        Key::Right => L::Right,
        Key::Ok => L::Ok,
        Key::Back => L::Back,
        Key::Blue => L::Blue,
        // OK held (Google TV's remote): the programme's panel, as blue does
        Key::Hold => L::Hold,
        Key::ChUp => L::ChUp,
        Key::ChDown => L::ChDown,
        _ => return None,
    })
}

// ---- the user's wishes (shared with the on-demand player: playstate)

pub fn live_wishes() -> lp::Wishes {
    playstate::live_wishes()
}

pub fn wish_subtitles(s: lp::Subtitles) {
    let choice = match s {
        lp::Subtitles::Off => pb::Subtitles::Off,
        lp::Subtitles::Foreign => pb::Subtitles::Foreign,
        lp::Subtitles::All => pb::Subtitles::All,
    };
    playstate::change_wishes(|w| w.wish_subtitles(choice));
}

pub fn wish_access(a: lp::Access) {
    let choice = match a {
        lp::Access::Off => pb::Access::Off,
        lp::Access::Spoken => pb::Access::Spoken,
        lp::Access::Described => pb::Access::Described,
        lp::Access::Signed => pb::Access::Signed,
        lp::Access::Syn => pb::Access::Syn,
    };
    playstate::change_wishes(|w| w.wish_access(choice));
}

// ---- what the media server is told

/// What a failing stream asks for next
#[derive(Debug, PartialEq)]
pub struct Retune {
    pub cmd: Cmd,
    pub toast: Option<String>,
}

/// The live stream's bookkeeping, without the media server: which channel plays, the fallback ladder, the gates
/// against the media thread's stale status. Times are ms on a monotonic clock.
#[derive(Debug, Default)]
pub struct Tuner {
    ladder: Ladder,
    /// The channel the media server was told to play (index in the list); stays set after giving up
    pub playing: Option<usize>,
    sent_ms: u64,
    max_height: u32,
    /// The wishes of the last tune (an automatic try after giving up tunes with them)
    wishes: lp::Wishes,
    /// Every stream failed (full screen: OK tries again at once; the tuner tries again by itself at `retry_at`)
    pub gave_up: bool,
    retry_at: Option<u64>,
    /// Automatic tries since the channel last played steadily
    retries: u32,
    /// What was last loaded (a stall loads it again: address, height, adaptive), and when the zap started and for
    /// which channel (`noteZap`)
    last_load: Option<(String, u32, bool)>,
    zap: Option<(String, u64)>,
    /// The key press that caused the zap came this long before it (ms), for the start-up timing line
    zap_lead_ms: u64,
    /// Every way the picture stops without an error (frozen, buffering, no picture, the stream "ended"): loaded again
    /// at the live edge (live-player.ts `watchStill`, `livewatch::LiveGuard`)
    guard: LiveGuard,
    pub perf: PerfLog,
}

/// The parts of a zap's start-up line: a live stream is known, so fetching is only the key press's lead; the rest
/// is the media server's own times from the command
fn zap_times(lead_ms: u64, st: &Status) -> crate::starttiming::StartTimes {
    crate::starttiming::StartTimes {
        prepared: None,
        fetch: lead_ms,
        picture_after_command: st.picture_ms.unwrap_or(0),
        load: st.loaded_ms,
        load_completed: st.load_completed_ms,
    }
}

fn play(url: &str, max_height: u32, adaptive: bool) -> Cmd {
    Cmd::Play { master: url.to_string(), max_height, adaptive }
}

impl Tuner {
    pub fn new() -> Tuner {
        Tuner::default()
    }

    /// The channel's stream for the wishes, unless it plays already: the command to send
    pub fn tune(&mut self, data: &Data, index: usize, wishes: &lp::Wishes, now: u64) -> Option<Cmd> {
        let c = data.channels.get(index)?;
        // Something else had the media server (or it was stopped): load again, and nothing of the last channel's
        // troubles counts
        if self.playing != Some(index) {
            self.ladder.reset();
            self.guard.forget();
            self.retries = 0;
            self.retry_at = None;
        }
        self.wishes = *wishes;
        match self.ladder.tune(c, wishes) {
            Tune::AlreadyTuned => None,
            Tune::Load(src) => {
                let cmd = self.load(index, &src, now);
                self.zap = Some((c.title.clone(), now));
                self.zap_lead_ms = crate::starttiming::key_lead_ms();
                Some(cmd)
            }
        }
    }

    /// A tune's load: the channel's first stream (the best variant of its master, or DR's own subtitle/syn stream)
    fn load(&mut self, index: usize, src: &StreamSource, now: u64) -> Cmd {
        self.playing = Some(index);
        self.sent_ms = now;
        self.gave_up = false;
        self.retry_at = None;
        self.max_height = self.wishes.quality_height;
        let (url, height) = match src {
            StreamSource::Direct(u) => (u.as_str(), self.wishes.quality_height),
            StreamSource::Master { url, max_height } => (url.as_str(), *max_height),
        };
        self.last_load = Some((url.to_string(), height, false));
        self.guard.reset();
        play(url, height, false)
    }

    /// The same channel loaded again (a subtitle or access choice, OK after giving up)
    pub fn retune(&mut self, data: &Data, index: usize, wishes: &lp::Wishes, now: u64) -> Option<Cmd> {
        self.ladder.reset();
        self.playing = None;
        self.tune(data, index, wishes, now)
    }

    /// Stops what plays (Some: send it)
    pub fn stop(&mut self) -> Option<Cmd> {
        self.ladder.reset();
        self.gave_up = false;
        self.retry_at = None;
        self.retries = 0;
        self.zap = None;
        self.guard.forget();
        self.playing.take().map(|_| Cmd::Stop)
    }

    /// The channel's picture runs (the media server reports a decoded picture for the load sent last)
    pub fn running(&self, st: &Status, now: u64) -> bool {
        self.playing.is_some() && !self.gave_up && now.saturating_sub(self.sent_ms) >= RUN_GATE_MS && st.state == "spiller" && st.picture_ms.is_some()
    }

    /// Channel `index` is the one loaded, and the user holds it (⏸)
    fn held(&self, index: usize, st: &Status, now: u64) -> bool {
        self.playing == Some(index) && now.saturating_sub(self.sent_ms) >= RUN_GATE_MS && (st.paused || st.state == "pause")
    }

    /// The media server's status as the live guard reads it. The status is stale for a moment after a load (the
    /// media thread is still unloading the last one): loading until then.
    fn picture(&self, st: &Status, now: u64) -> Picture {
        if now.saturating_sub(self.sent_ms) < RUN_GATE_MS {
            Picture::Loading
        } else if st.paused || st.state == "pause" {
            Picture::Paused
        } else if st.state == "slut" || st.ended {
            Picture::Ended
        } else if st.buffering && st.picture_ms.is_some() {
            Picture::Buffering
        } else if self.running(st, now) {
            Picture::Running
        } else {
            Picture::Loading
        }
    }

    /// The media server's state: the first picture of a zap is timed (`noteZap`); a picture that stops without an
    /// error (`LiveGuard`: frozen, buffering for good, no picture, a live stream that "ended") is loaded again at the
    /// live edge as the adaptive master, and again within a minute goes on to the next stream (live-player.ts
    /// `stalled`); a stream that failed makes way for the next of the channel's streams. After the last one the player
    /// gives up (`gave_up`, nothing plays), and tries again by itself after a while (`livewatch::retry_after_ms`),
    /// as a stop and start by hand would. A stream that has played steadily for a minute starts the ladder over.
    pub fn on_status(&mut self, data: &Data, st: &Status, now: u64) -> Option<Retune> {
        let index = self.playing?;
        if self.gave_up {
            return self.try_again(data, index, now);
        }
        let title = data.channels.get(index).map(|c| c.title.clone()).unwrap_or_default();
        if self.running(st, now)
            && let Some((zap_title, at)) = self.zap.take()
        {
            crate::log(&self.perf.note_zap(&zap_title, now.saturating_sub(at)));
            crate::log(&crate::starttiming::start_line(&zap_title, &zap_times(self.zap_lead_ms, st)));
        }
        match self.guard.tick(now, self.picture(st, now), st.position_ms) {
            Some(Health::Steady) => {
                if self.ladder.steady() || self.retries > 0 {
                    crate::log(&format!("live {title}: playing steadily again, the fallbacks start over"));
                }
                self.retries = 0;
            }
            Some(Health::Stalled { kind, again: true }) => {
                // The reload did not help: the next stream, as an error does
                let r = self.step_on(data, index, now);
                let what = match &r {
                    Some(Retune { cmd: Cmd::Stop, .. }) => "gave up",
                    _ => "next stream",
                };
                crate::log(&self.perf.note_stall(&title, &format!("{what} ({})", kind.name())));
                return r;
            }
            Some(Health::Stalled { kind, again: false }) => {
                // The same stream again at the live edge (its fallback step kept, not a zap), as the adaptive master: a
                // stall at the fixed top variant is most likely a network that cannot carry it
                crate::log(&self.perf.note_stall(&title, &format!("reload ({})", kind.name())));
                let (url, height, _) = self.last_load.clone()?;
                self.last_load = Some((url.clone(), height, true));
                self.sent_ms = now;
                self.guard.reset();
                return Some(Retune { cmd: play(&url, height, true), toast: None });
            }
            None => {}
        }
        if now.saturating_sub(self.sent_ms) < FAIL_GATE_MS || !(st.state == "fejl" || !st.error.is_empty()) {
            return None;
        }
        crate::log(&format!("live {title}: {} (state {})", st.error, st.state));
        self.step_on(data, index, now)
    }

    /// Given up: the channel tuned again from its first stream once `retry_at` has come
    fn try_again(&mut self, data: &Data, index: usize, now: u64) -> Option<Retune> {
        if self.retry_at.is_none_or(|at| now < at) {
            return None;
        }
        let c = data.channels.get(index)?;
        self.retries += 1;
        crate::log(&format!("live {}: trying again by itself (try {})", c.title, self.retries));
        self.ladder.reset();
        let wishes = self.wishes;
        match self.ladder.tune(c, &wishes) {
            Tune::Load(src) => Some(Retune { cmd: self.load(index, &src, now), toast: None }),
            Tune::AlreadyTuned => None,
        }
    }

    /// The stream failed (or stalled again): the next of the channel's streams, else give up (and try again later)
    fn step_on(&mut self, data: &Data, index: usize, now: u64) -> Option<Retune> {
        let c = data.channels.get(index)?;
        self.guard.reset();
        match self.ladder.on_error(c) {
            lp::Step::Load { url, note, toast, adaptive } => {
                crate::log(&format!("live {}: {note}", c.title));
                self.sent_ms = now;
                self.last_load = Some((url.clone(), self.max_height, adaptive));
                Some(Retune { cmd: play(&url, self.max_height, adaptive), toast })
            }
            lp::Step::GiveUp => {
                self.gave_up = true;
                let wait = crate::livewatch::retry_after_ms(self.retries);
                self.retry_at = Some(now + wait);
                crate::log(&format!("live {}: every stream failed, trying again in {} s", c.title, wait / 1000));
                Some(Retune { cmd: Cmd::Stop, toast: None })
            }
        }
    }

    /// The variant that plays (for the menu's check marks)
    pub fn variant(&self) -> Option<lp::Variant> {
        self.ladder.variant
    }
}

// ---- the hub

struct GuideAsk {
    pending: Pending<Arc<Vec<Programme>>>,
    asked_ms: i64,
}

pub struct LiveHub {
    pub data: Data,
    /// Counters the views compare with what they last drew: channels or schedules changed, a guide arrived, the
    /// half-minute tick came (texts and progress move with the clock)
    pub rev: u64,
    pub guide_rev: u64,
    pub tick_rev: u64,
    got_channels: bool,
    next_tick: i64,
    schedules: Pending<Schedules>,
    guide_asks: HashMap<String, GuideAsk>,
    guide_cache: GuideCache,
    store: Option<Arc<Store>>,
    pub tuner: Tuner,
    base: Instant,
    /// The full-screen player is about to take the stream from the preview: the shell leaves it playing
    pub handoff: bool,
    /// The full-screen player is in front
    pub player_open: bool,
    /// The channel last watched full screen: the Live screen comes back on it
    pub watched: Option<usize>,
    pub watched_rev: u64,
}

impl LiveHub {
    /// `store`: where the `live` key is kept, so the next start draws at once (None: not saved)
    pub fn new(store: Option<Arc<Store>>) -> LiveHub {
        let data = store
            .as_ref()
            .and_then(|s| s.load_value(store::keys::LIVE))
            .and_then(|v| Data::restore(&v))
            .unwrap_or_default();
        LiveHub {
            data,
            rev: 1,
            guide_rev: 0,
            tick_rev: 0,
            got_channels: false,
            next_tick: now_ms() + LIVE_START_MS,
            schedules: Pending::none(),
            guide_asks: HashMap::new(),
            guide_cache: GuideCache::new(),
            store,
            tuner: Tuner::new(),
            base: Instant::now(),
            handoff: false,
            player_open: false,
            watched: None,
            watched_rev: 0,
        }
    }

    pub fn shared(store: Option<Arc<Store>>) -> Hub {
        Rc::new(RefCell::new(LiveHub::new(store)))
    }

    /// Milliseconds on the monotonic clock the tuner counts in
    pub fn mono(&self) -> u64 {
        self.base.elapsed().as_millis() as u64
    }

    /// Every loop turn: the shell's channel list in, finished jobs in, the half-minute tick, the media server's state
    pub fn update(&mut self, ctx: &mut Ctx) {
        let now = now_ms();
        if !ctx.live.channels.is_empty() && self.data.channels != ctx.live.channels {
            self.data.set_channels(ctx.live.channels.clone());
            self.rev += 1;
            // The first fresh list: its schedules at once (as the web app does)
            if !self.got_channels {
                self.got_channels = true;
                self.refresh(ctx.jobs, now);
            }
        }
        match self.schedules.poll() {
            Some(Ok(s)) => {
                self.data.apply_schedules(s, now);
                self.rev += 1;
                self.save(now);
                ctx.animate(Duration::from_millis(100));
            }
            Some(Err(e)) => crate::log(&format!("live schedules: {e}")),
            None => {}
        }
        for (id, ask) in &mut self.guide_asks {
            match ask.pending.poll() {
                Some(Ok(list)) => {
                    if self.data.set_guide(id, list) {
                        self.guide_rev += 1;
                        ctx.animate(Duration::from_millis(100));
                    }
                }
                Some(Err(e)) => crate::log(&format!("guide {id}: {e}")),
                None => {}
            }
        }
        if now >= self.next_tick {
            self.next_tick = now + next_tick_delay(now);
            self.tick_rev += 1;
            if self.data.needs_schedule_refresh(now) {
                self.refresh(ctx.jobs, now);
            }
            ctx.animate(Duration::from_millis(100));
        }
        if let Some(r) = self.tuner.on_status(&self.data, &ctx.live.status, self.mono()) {
            ctx.media(r.cmd);
            if let Some(t) = r.toast {
                ctx.toast(&t);
            }
            ctx.animate(Duration::from_millis(200));
        }
    }

    /// The half-minute tick comes at the next update (the app is back in front, or the internet is): clock, texts and
    /// the schedules when they are due
    pub fn tick_now(&mut self) {
        self.next_tick = 0;
    }

    /// Schedules for the channels, on a worker (one at a time)
    fn refresh(&mut self, jobs: &Jobs, now: i64) {
        if self.schedules.waiting() {
            return;
        }
        if let Some(req) = self.data.begin_schedule_refresh(now) {
            self.schedules = jobs.run(move |net| req.fetch(net));
        }
    }

    fn save(&self, now: i64) {
        if let Some(s) = &self.store
            && !self.data.channels.is_empty() {
                s.save(store::keys::LIVE, &self.data.to_saved(now));
            }
    }

    /// A channel's guide (the shelf's, the Tv-guide's): fetched on a worker, shown when `guide_rev` moves
    pub fn ask_guide(&mut self, jobs: &Jobs, id: &str, now: i64) {
        let ask = self.guide_asks.entry(id.to_string()).or_insert_with(|| GuideAsk { pending: Pending::none(), asked_ms: i64::MIN / 2 });
        if ask.pending.waiting() || now - ask.asked_ms < GUIDE_ASK_MS {
            return;
        }
        ask.asked_ms = now;
        let (cache, id) = (self.guide_cache.clone(), id.to_string());
        ask.pending = jobs.run(move |net| schedules::fetch_guide(net, &cache, &id, now, schedules::GUIDE_HOURS));
    }

    // ---- playback

    /// The channel plays: a preview, a zap, the player opened. A channel that was paused in the player and then left
    /// starts again at the live edge (as ▶ does), else its preview and the player stood still without a word
    pub fn tune(&mut self, ctx: &mut Ctx, index: usize) {
        if self.tuner.held(index, &ctx.live.status, self.mono()) {
            self.retune(ctx, index);
            return;
        }
        if let Some(cmd) = self.tuner.tune(&self.data, index, &live_wishes(), self.mono()) {
            crate::log(&format!("zap: {}", self.data.channels[index].title));
            ctx.media(cmd);
        }
    }

    pub fn retune(&mut self, ctx: &mut Ctx, index: usize) {
        if let Some(cmd) = self.tuner.retune(&self.data, index, &live_wishes(), self.mono()) {
            ctx.media(cmd);
        }
    }

    pub fn stop(&mut self, ctx: &mut Ctx) {
        if let Some(cmd) = self.tuner.stop() {
            ctx.media(cmd);
        }
    }

    /// The shell leaves the picture to someone else (or nobody): the stop to send, if the stream plays
    pub fn release(&mut self) -> Option<Cmd> {
        self.tuner.stop()
    }

    /// The picture of channel `index` runs
    pub fn running(&self, st: &Status, index: usize) -> bool {
        self.tuner.playing == Some(index) && self.tuner.running(st, self.mono())
    }
}

// ---- performing what `live::actions` returns

/// A programme as the on-demand player's item (`programmeItem` in main.ts)
pub fn item_of(p: &ProgrammeItem) -> Item {
    Item {
        id: p.id.clone(),
        kind: p.kind.to_string(),
        title: p.title.clone(),
        subtitle: p.subtitle.clone(),
        path: p.path.clone(),
        description: p.description.clone(),
        duration: p.duration_s.max(0) as u32,
        images: Images { tile: p.image.clone(), ..Default::default() },
        ..Default::default()
    }
}

/// What a programme's button or a picked programme does: the channel full screen, or the on-demand player (logged
/// out: the login first, as the web app's `playItem` / `startOver`; `Action::Play`).
pub fn perform(ctx: &mut Ctx, hub: &Hub, action: ProgrammeAction) {
    match action {
        ProgrammeAction::WatchLive(i) => open_player(ctx, hub, i),
        ProgrammeAction::PlayOnDemand(item) => ctx.act(Action::Play(Box::new(VodPlayerView::new(item_of(&item), Vec::new())))),
        ProgrammeAction::StartOver(s) => {
            ctx.act(Action::Play(Box::new(VodPlayerView::new(item_of(&s.item), Vec::new()).starting_at(s.from_s as f64))));
        }
    }
}

/// The channel full screen over the current screen (a stream already playing goes on)
pub fn open_player(ctx: &mut Ctx, hub: &Hub, index: usize) {
    hub.borrow_mut().handoff = true;
    ctx.act(Action::Push(Box::new(LivePlayerView::new(hub.clone(), index))));
}

// ---- the preview box

/// The programme's picture over the preview box until the channel's picture runs, then fading away (and back in,
/// quicker, on the next channel): `bd-live-preview` / `--live`
pub struct Thumb {
    alpha: Anim,
}

impl Default for Thumb {
    fn default() -> Self {
        Thumb::new()
    }
}

impl Thumb {
    pub fn new() -> Thumb {
        Thumb { alpha: Anim::new(1.0) }
    }

    pub fn set_running(&mut self, running: bool) {
        self.alpha.set(if running { 0.0 } else { 1.0 }, Duration::from_millis(if running { 250 } else { 150 }));
    }

    /// At once (back from the full-screen player: the stream runs already)
    pub fn jump(&mut self, running: bool) {
        self.alpha.jump(if running { 0.0 } else { 1.0 });
    }

    pub fn draw(&mut self, ctx: &mut Ctx, url: &str, r: Rect, radius: i32) {
        if self.alpha.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let a = self.alpha.value();
        if a > 0.0 {
            ctx.gfx.fill(r, crate::ui::gfx::faded(TILE_BG, a));
            if let Some((tex, fade)) = ctx.images.get(url) {
                ctx.gfx.image(tex, r, fade * a);
            }
        }
        // The black ring that rounds the video's corners like the thumbnail's
        ctx.gfx.round_corners(r, radius, BG);
    }
}

/// Titles shortened with "…" to a width, kept: measuring a string that does not fit is a search over font sizes, and
/// the same few strings are drawn every frame
#[derive(Default)]
pub struct FitCache {
    map: HashMap<(crate::ui::gfx::Font, String, i32), String>,
}

impl FitCache {
    pub fn fit(&mut self, gfx: &mut Gfx, f: crate::ui::gfx::Font, s: &str, w: i32) -> String {
        if s.is_empty() {
            return String::new();
        }
        let key = (f, s.to_string(), w);
        if let Some(v) = self.map.get(&key) {
            return v.clone();
        }
        // Long-running: the strings of programmes long gone are not kept
        if self.map.len() > 600 {
            self.map.clear();
        }
        let v = gfx.fit(f, s, w);
        self.map.insert(key, v.clone());
        v
    }
}

/// The page's black everywhere but the hole the video shows through
pub fn fill_around(gfx: &mut Gfx, hole: Rect) {
    let bottom = hole.y + hole.h;
    gfx.fill(rect(0, 0, W, hole.y), BG);
    gfx.fill(rect(0, bottom, W, H - bottom), BG);
    gfx.fill(rect(0, hole.y, hole.x, hole.h), BG);
    gfx.fill(rect(hole.x + hole.w, hole.y, W - hole.x - hole.w, hole.h), BG);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::tests::sample_channels;
    use crate::live::player::Variant;

    fn data() -> Data {
        // DR1, DR2 (with a subtitle stream in the sample?), DRTV Ekstra
        Data::with(sample_channels(), Default::default())
    }

    fn status(state: &str, picture: Option<u64>, error: &str) -> Status {
        Status { state: state.into(), picture_ms: picture, error: error.into(), ..Default::default() }
    }

    fn master(c: Option<Cmd>) -> String {
        match c {
            Some(Cmd::Play { master, .. }) => master,
            other => panic!("not a play: {other:?}"),
        }
    }

    #[test]
    fn keys_map_to_the_live_models() {
        use crate::live::Key as L;
        assert_eq!(live_key(Key::Up), Some(L::Up));
        assert_eq!(live_key(Key::Ok), Some(L::Ok));
        assert_eq!(live_key(Key::Blue), Some(L::Blue));
        assert_eq!(live_key(Key::ChDown), Some(L::ChDown));
        assert_eq!(live_key(Key::Back), Some(L::Back));
        assert_eq!(live_key(Key::Hold), Some(L::Hold));
        assert_eq!(live_key(Key::Digit(3)), None);
        assert_eq!(live_key(Key::Red), None);
        assert_eq!(live_key(Key::Other(1056)), None);
    }

    #[test]
    fn tune_plays_the_masters_best_variant_once() {
        let d = data();
        let mut t = Tuner::new();
        let w = lp::Wishes::default();
        let first = t.tune(&d, 0, &w, 100);
        match &first {
            Some(Cmd::Play { master, max_height, adaptive }) => {
                assert_eq!(master, &d.channels[0].hls);
                assert_eq!(*max_height, 1080);
                assert!(!adaptive, "a zap starts at the best variant");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(t.playing, Some(0));
        // The same channel again (the preview going full screen): nothing is sent
        assert_eq!(t.tune(&d, 0, &w, 200), None);
        // Another channel: loaded
        assert_eq!(master(t.tune(&d, 1, &w, 300)), d.channels[1].hls);
        assert_eq!(t.playing, Some(1));
        // A channel that is not there
        assert_eq!(t.tune(&d, 9, &w, 400), None);
    }

    fn playing_at(position_ms: u64) -> Status {
        Status { state: "spiller".into(), picture_ms: Some(500), position_ms, ..Default::default() }
    }

    /// Feeds the tuner a status once a second from `from` ms; returns the first retune and when
    fn watch(t: &mut Tuner, d: &Data, from: u64, until: u64, st: impl Fn(u64) -> Status) -> Option<(u64, Retune)> {
        let mut now = from;
        while now <= until {
            if let Some(r) = t.on_status(d, &st(now), now) {
                return Some((now, r));
            }
            now += 250;
        }
        None
    }

    #[test]
    fn a_frozen_live_picture_is_loaded_again_then_goes_on_to_the_next_stream() {
        let d = data();
        let mut t = Tuner::new();
        let w = lp::Wishes::default();
        let first_cmd = t.tune(&d, 0, &w, 0).unwrap();
        let first = master(Some(first_cmd));
        // Plays and moves for 3 s, then freezes
        let (at, r) = watch(&mut t, &d, 500, 30_000, |n| playing_at(n.min(3000))).expect("a stall");
        assert!((7000..=9500).contains(&at), "after about four frozen seconds: {at}");
        assert!(matches!(&r.cmd, Cmd::Play { adaptive: true, .. }), "reloaded as the adaptive master: {:?}", r.cmd);
        assert_eq!(master(Some(r.cmd)), first, "the same stream again at the live edge");
        assert_eq!(r.toast, None);
        assert!(t.perf.stalls.iter().any(|s| s.1 == "reload (frozen)"), "{:?}", t.perf.stalls);
        // The reload loads (no picture), then plays and freezes again within a minute
        assert_eq!(watch(&mut t, &d, at + 250, at + 2000, |_| status("indlæser", None, "")), None);
        let (at2, r2) = watch(&mut t, &d, at + 2250, at + 40_000, |n| playing_at(1000 + (n - at - 2250).min(2000))).expect("a second stall");
        assert!(t.perf.stalls.iter().any(|s| s.1.starts_with("next stream") || s.1.starts_with("gave up")), "{:?}", t.perf.stalls);
        assert!(matches!(r2.cmd, Cmd::Play { .. }), "the ladder's next stream is loaded (the adaptive master): {at2}");
    }

    #[test]
    fn a_stream_without_position_reports_is_not_a_stall_and_the_first_picture_is_timed() {
        let d = data();
        let mut t = Tuner::new();
        t.tune(&d, 0, &lp::Wishes::default(), 1000);
        assert_eq!(watch(&mut t, &d, 1000, 61_000, |_| playing_at(0)), None);
        assert_eq!(t.perf.zaps.len(), 1, "timed once, at the first picture");
        assert_eq!(t.perf.zaps[0].0, d.channels[0].title);
        assert!((300..=1500).contains(&t.perf.zaps[0].1), "{:?}", t.perf.zaps);
        assert!(t.perf.stalls.is_empty());
    }

    #[test]
    fn a_zaps_start_line_has_the_media_servers_times() {
        let st = Status { picture_ms: Some(900), loaded_ms: Some(60), load_completed_ms: Some(700), ..Default::default() };
        assert_eq!(
            crate::starttiming::start_line("DR1", &zap_times(25, &st)),
            "start: DR1 ok->picture 925 ms (fetch 25 ms, load 60 ms, loadCompleted 700 ms)"
        );
        let none = zap_times(0, &Status::default());
        assert_eq!((none.load, none.load_completed), (None, None));
    }

    #[test]
    fn stop_sends_once_and_the_next_tune_loads_again() {
        let d = data();
        let mut t = Tuner::new();
        let w = lp::Wishes::default();
        assert_eq!(t.stop(), None, "nothing plays");
        t.tune(&d, 0, &w, 0);
        assert_eq!(t.stop(), Some(Cmd::Stop));
        assert_eq!(t.stop(), None);
        assert_eq!(t.playing, None);
        assert!(t.tune(&d, 0, &w, 10).is_some(), "stopped: tuned again, not \"already\"");
    }

    #[test]
    fn retune_loads_the_same_channel_again() {
        let d = data();
        let mut t = Tuner::new();
        let w = lp::Wishes::default();
        t.tune(&d, 0, &w, 0);
        assert_eq!(t.tune(&d, 0, &w, 1), None);
        assert!(t.retune(&d, 0, &w, 2).is_some());
        assert_eq!(t.playing, Some(0));
    }

    #[test]
    fn a_subtitle_wish_plays_drs_own_stream() {
        let mut d = data();
        d.channels[0].hls_subtitles = "https://x/sub.m3u8".into();
        let mut t = Tuner::new();
        let w = lp::Wishes { subtitles: lp::Subtitles::All, ..lp::Wishes::default() };
        assert_eq!(master(t.tune(&d, 0, &w, 0)), "https://x/sub.m3u8");
        assert_eq!(t.variant(), Some(Variant::Subtitles));
        // A channel without one: the plain master
        assert_eq!(master(t.tune(&d, 1, &w, 1)), d.channels[1].hls);
    }

    #[test]
    fn quality_wish_caps_the_height() {
        let d = data();
        let mut t = Tuner::new();
        let w = lp::Wishes { quality_height: 720, ..lp::Wishes::default() };
        assert!(matches!(t.tune(&d, 0, &w, 0), Some(Cmd::Play { max_height: 720, .. })));
    }

    #[test]
    fn running_waits_for_the_load_that_was_sent() {
        let d = data();
        let mut t = Tuner::new();
        let st = status("spiller", Some(900), "");
        assert!(!t.running(&st, 10_000), "nothing plays");
        t.tune(&d, 0, &lp::Wishes::default(), 1000);
        // The status of the channel before is still in the slot for a moment
        assert!(!t.running(&st, 1100));
        assert!(t.running(&st, 1300));
        assert!(!t.running(&status("spiller", None, ""), 1300), "no picture yet");
        assert!(!t.running(&status("indlæser", Some(900), ""), 1300));
    }

    #[test]
    fn a_held_channel_is_told_from_one_that_runs() {
        let d = data();
        let mut t = Tuner::new();
        t.tune(&d, 0, &lp::Wishes::default(), 1000);
        let paused = Status { paused: true, ..playing_at(3000) };
        assert!(t.held(0, &paused, 5000) && t.held(0, &status("pause", Some(1), ""), 5000));
        assert!(!t.held(0, &playing_at(3000), 5000));
        assert!(!t.held(1, &paused, 5000), "another channel is loaded anyway");
        assert!(!t.held(0, &paused, 1100), "the status of what played before");
    }

    #[test]
    fn a_failing_stream_goes_down_the_ladder_then_gives_up() {
        let mut d = data();
        d.channels[0].hls_backup = "https://x/backup.m3u8".into();
        let mut t = Tuner::new();
        t.tune(&d, 0, &lp::Wishes::default(), 0);
        let fail = status("fejl", None, "Failed To Load");
        // A stale error right after the load is not believed
        assert_eq!(t.on_status(&d, &fail, 1000), None);
        // The adaptive master (the plain channel stream)
        let r = t.on_status(&d, &fail, 2000).unwrap();
        assert_eq!(master(Some(r.cmd)), d.channels[0].hls);
        // Not again at once (the new load's gate)
        assert_eq!(t.on_status(&d, &fail, 2500), None);
        // The backup
        let r = t.on_status(&d, &fail, 4000).unwrap();
        assert_eq!(master(Some(r.cmd)), "https://x/backup.m3u8");
        // Nothing left
        let r = t.on_status(&d, &fail, 6000).unwrap();
        assert_eq!(r.cmd, Cmd::Stop);
        assert!(t.gave_up);
        assert!(!t.running(&status("spiller", Some(1), ""), 9000));
        assert_eq!(t.on_status(&d, &fail, 9000), None, "given up: quiet");
        // OK tries again from the first stream
        assert!(t.retune(&d, 0, &lp::Wishes::default(), 9500).is_some());
        assert!(!t.gave_up);
    }

    #[test]
    fn after_giving_up_the_tuner_tries_again_by_itself_waiting_longer_each_time() {
        let mut d = data();
        d.channels[0].hls_backup.clear();
        let mut t = Tuner::new();
        t.tune(&d, 0, &lp::Wishes::default(), 0);
        let fail = status("fejl", None, "Failed To Load");
        // Fails: the adaptive master, then nothing left
        let gave_up_at = |t: &mut Tuner, from: u64| -> u64 {
            let mut now = from;
            loop {
                if let Some(r) = t.on_status(&d, &fail, now)
                    && r.cmd == Cmd::Stop
                {
                    return now;
                }
                now += 250;
                assert!(now < from + 60_000, "never gave up");
            }
        };
        let mut at = gave_up_at(&mut t, 0);
        for wait in [5_000, 15_000, 30_000, 60_000] {
            assert!(t.gave_up);
            assert_eq!(t.on_status(&d, &fail, at + wait - 250), None, "not before {wait} ms");
            let r = t.on_status(&d, &fail, at + wait).expect("a try");
            assert_eq!(master(Some(r.cmd.clone())), d.channels[0].hls, "from the first stream");
            assert!(matches!(r.cmd, Cmd::Play { adaptive: false, .. }));
            assert!(!t.gave_up);
            at = gave_up_at(&mut t, at + wait);
        }
        // Leaving the channel ends the tries
        t.stop();
        assert_eq!(t.on_status(&d, &fail, at + 120_000), None);
    }

    #[test]
    fn a_minute_of_steady_picture_starts_the_ladder_and_the_tries_over() {
        let mut d = data();
        d.channels[0].hls_backup = "https://x/backup.m3u8".into();
        let mut t = Tuner::new();
        t.tune(&d, 0, &lp::Wishes::default(), 0);
        let fail = status("fejl", None, "x");
        // Two failures: on the backup
        t.on_status(&d, &fail, 2000).unwrap();
        let r = t.on_status(&d, &fail, 4000).unwrap();
        assert_eq!(master(Some(r.cmd)), "https://x/backup.m3u8");
        // The backup plays for over a minute
        assert!(watch(&mut t, &d, 4500, 70_000, playing_at).is_none());
        // An hour later it fails: the ladder starts over (the plain master), it does not give up
        let r = t.on_status(&d, &fail, 3_600_000).unwrap();
        assert_eq!(master(Some(r.cmd)), d.channels[0].hls);
        assert!(!t.gave_up);
    }

    #[test]
    fn buffering_that_does_not_end_or_the_end_of_a_live_stream_reload_it() {
        let d = data();
        let mut t = Tuner::new();
        t.tune(&d, 0, &lp::Wishes::default(), 0);
        let buffering = |n: u64| Status { buffering: n >= 5000, ..playing_at(n.min(5000)) };
        let (at, r) = watch(&mut t, &d, 500, 40_000, buffering).expect("a stall");
        assert!((17_000..=18_000).contains(&at), "12 s after the buffering began: {at}");
        assert!(matches!(r.cmd, Cmd::Play { adaptive: true, .. }));
        assert!(t.perf.stalls.iter().any(|s| s.1 == "reload (buffering too long)"), "{:?}", t.perf.stalls);
        // The reload plays, then the media server says the stream ended (within a minute: the next stream)
        let ended = |n: u64| if n < at + 5000 { playing_at(n) } else { Status { state: "slut".into(), ended: true, ..playing_at(n) } };
        let (_, r) = watch(&mut t, &d, at + 250, at + 20_000, ended).expect("the end");
        assert!(matches!(r.cmd, Cmd::Play { adaptive: true, .. }));
        assert!(t.perf.stalls.iter().any(|s| s.1 == "next stream (stream ended)"), "{:?}", t.perf.stalls);
    }

    #[test]
    fn a_failing_special_stream_falls_back_to_the_plain_one_with_a_toast() {
        let mut d = data();
        d.channels[0].hls_subtitles = "https://x/sub.m3u8".into();
        let mut t = Tuner::new();
        let w = lp::Wishes { subtitles: lp::Subtitles::All, ..lp::Wishes::default() };
        t.tune(&d, 0, &w, 0);
        let r = t.on_status(&d, &status("fejl", None, "x"), 2000).unwrap();
        assert_eq!(master(Some(r.cmd)), d.channels[0].hls);
        assert_eq!(r.toast.as_deref(), Some("Danske undertekster virker ikke lige nu på DR1."));
    }

    #[test]
    fn programme_item_for_the_on_demand_player() {
        let p = ProgrammeItem {
            id: "55".into(),
            kind: "episode",
            title: "Nyhederne".into(),
            subtitle: "DR1 · 20:45 – 21:30".into(),
            path: "/episode/n_55".into(),
            description: "Tekst".into(),
            duration_s: 2700,
            image: "https://x/i.jpg".into(),
        };
        let i = item_of(&p);
        assert_eq!((i.id.as_str(), i.kind.as_str(), i.duration), ("55", "episode", 2700));
        assert_eq!(i.images.tile, "https://x/i.jpg");
        assert_eq!(i.subtitle, "DR1 · 20:45 – 21:30");
        assert_eq!(i.path, "/episode/n_55");
    }

    #[test]
    fn wishes_round_trip_through_playstate() {
        // Reads what playstate holds (other tests may have changed it): only the mapping is checked
        let w = live_wishes();
        assert!(w.quality_height >= 540);
        wish_subtitles(lp::Subtitles::All);
        assert_eq!(live_wishes().subtitles, lp::Subtitles::All);
        assert_eq!(live_wishes().latest, lp::Latest::Subtitles);
        wish_access(lp::Access::Syn);
        assert_eq!(live_wishes().access, lp::Access::Syn);
        assert_eq!(live_wishes().latest, lp::Latest::Access);
        // Back to the defaults
        wish_subtitles(lp::Subtitles::Foreign);
        wish_access(lp::Access::Off);
    }

    #[test]
    fn hole_is_surrounded_by_four_fills() {
        // The pure geometry: the four strips cover everything but the hole
        let hole = rect(1056, 120, 780, 440);
        let area = |r: Rect| r.w as i64 * r.h as i64;
        let bottom = hole.y + hole.h;
        let strips = [
            rect(0, 0, W, hole.y),
            rect(0, bottom, W, H - bottom),
            rect(0, hole.y, hole.x, hole.h),
            rect(hole.x + hole.w, hole.y, W - hole.x - hole.w, hole.h),
        ];
        assert_eq!(strips.iter().map(|r| area(*r)).sum::<i64>() + area(hole), W as i64 * H as i64);
    }
}
