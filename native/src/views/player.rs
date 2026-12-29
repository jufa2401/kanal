//! The on-demand player (src/dr/player/vod-player.ts + src/player/osd.ts, menu.ts): the title plays through the TV's
//! media server into the video window under the app's surface, which is transparent here but for the info bar,
//! the menu, DR's subtitles and the end card. Keys: OK pause/play, Left/Right scrub (`views/scrub.rs`, docs/scrubbing.md:
//! the picture holds, a marker moves in growing steps with the keyframe at the target over it, one seek and play
//! when the presses rest or on OK, Back undoes), Up the info bar (again: the menu), Down the menu, Blue the bar, Back leaves. It resumes
//! where the user stopped, remembers the position (`playstate`; DR gets it once there is a login), draws DR's WebVTT
//! subtitles itself, and at the end counts down to the next episode or shows one of DR's suggestions.
//!
//! DR's time codes (`skip.rs`): in the summary or the intro a "Spring resumé over" / "Spring intro over" button shows
//! bottom right for its first ten seconds (and again while the bar shows); OK then skips to the segment's end instead
//! of pausing. When the end credits begin the next episode counts down already (Back stops it and the credits play on).
//!
//! The flow: `begin` fetches the title's streams (a worker), `choose` picks the version for the user's wishes, a
//! worker prepares the stream (the DRM check of an HLS master, AES-128 through the local decrypting proxy `hlsproxy`, the variant of a live archive), then `Cmd::PlayVod`
//! goes to the media server and `update` follows its `Status` (position, duration, pause, end, error). A stream that
//! fails makes way for the next one (HLS, MP4, archive); none left: "Programmet kan ikke afspilles lige nu".
//!
//! Where it is in its series (docs/series-nav.md): an episode's own page is fetched (its season, the series' seasons), so
//! the line over the title says "Testserie  ·  Sæson 2  ·  Afsnit 3 af 8", the end card names a new season, and Up with
//! the bar showing raises the episodes shelf (`views/shelf.rs`; on a film Up goes to the menu as before).
//!
//! Back from a title whose picture ran keeps it loaded paused for a minute (`vodhold.rs`): playing it again within the
//! minute sends `Cmd::Resume` instead of loading. Not ported: the quality choice in the menu (the web app has it in
//! Indstillinger only; the media server picks the HLS variant itself).

use crate::api::catalog::{self, Item, Page, image_url};
use crate::api::playback::{
    self, Access, Encryption, Failure, Http, Playback, Stream, StreamKind, Subtitles, check_hls, choose, streams, subtitle_file, ts_variant, version_for,
};
use crate::jobs::Pending;
use crate::media::{Cmd, Status};
use crate::playstate;
use crate::series;
use crate::skip::{self, Offer, SkipWatch};
use crate::subtitles::{SubtitleTrack, style};
use crate::ui::gfx::{rect, rgba, white};
use crate::ui::osd::{self, OsdContent, OsdTimer};
use crate::ui::pmenu::{Entry, PlayerMenu, PmKey};
use crate::ui::subs;
use crate::ui::widgets::{BUTTON_H, button_width, draw_button};
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::views::shelf::{Shelf, ShelfKey};
use crate::starttiming::StartTimes;
use crate::views::scrub::Scrub;
use crate::vod::{self, Reporter, Watched};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Status read this long after a load was sent is the load's own (the media thread picks commands up within 20 ms,
/// but may be busy unloading the last title): until then a stale "slut" or position is not believed
const GATE_MS: u64 = 1500;
/// A frozen picture this long reloads at its position; a second freeze within a minute fails
const STALL_MS: u64 = vod::STALL_S * 1000;
const STALL_AGAIN_MS: u64 = 60_000;
/// A held title that the media server does not show playing this long after Resume is loaded afresh
const CONTINUE_WAIT_MS: u64 = 3000;
/// After a scrub's seek the bar shows the target until the media server reports a position this near it (its seek
/// lands on a keyframe, up to a segment early), or LANDING_MS pass
const LANDING_NEAR_MS: u64 = 12_000;
const LANDING_MS: u64 = 4000;

// ---- pure bookkeeping

/// Whether the media server's `Status` is about the title this player loaded last. `sent` starts the wait after
/// PlayVod; the status counts once it shows the load running ("indlæser") or GATE_MS have passed.
#[derive(Debug, Default)]
struct Gate {
    sent: Option<u64>,
    armed: bool,
}

impl Gate {
    fn sent(&mut self, now: u64) {
        self.sent = Some(now);
        self.armed = false;
    }

    fn armed(&mut self, now: u64, state: &str, vod: bool) -> bool {
        if let Some(sent) = self.sent
            && !self.armed && vod && (state == "indlæser" || now.saturating_sub(sent) >= GATE_MS) {
                self.armed = true;
            }
        self.armed
    }
}

/// The media server reports `currentTime` about once a second; subtitles and the bar need the position between
/// reports, so it is carried on by the clock while the title plays (never further than EXTRAPOLATE_MS past a report)
#[derive(Debug, Default)]
struct PositionClock {
    pos: u64,
    seen: u64,
    was_playing: bool,
}

const EXTRAPOLATE_MS: u64 = 2000;

impl PositionClock {
    /// Every update: the media server's position, and whether the title is playing
    fn update(&mut self, now: u64, reported: u64, playing: bool) {
        if reported != self.pos || (playing && !self.was_playing) {
            self.pos = reported;
            self.seen = now;
        }
        self.was_playing = playing;
    }

    /// Where the picture is now (ms); duration 0: unknown
    fn at(&self, now: u64, playing: bool, duration: u64) -> u64 {
        if !playing {
            return self.pos;
        }
        let p = self.pos + now.saturating_sub(self.seen).min(EXTRAPOLATE_MS);
        if duration > 0 { p.min(duration) } else { p }
    }
}

#[derive(Debug, PartialEq)]
enum Stall {
    None,
    Reload,
    Fail,
}

/// A picture that stands still (position not moving while playing): a slow seek may wait a few seconds, so only
/// STALL_S seconds count; the first time the title is reloaded where it stood, a second time within a minute fails
#[derive(Debug, Default)]
struct StallWatch {
    last_pos: u64,
    moved_at: u64,
    reloaded_at: Option<u64>,
}

impl StallWatch {
    /// `watching`: the title should be moving (playing, not paused, not at the end)
    fn check(&mut self, now: u64, position_ms: u64, watching: bool) -> Stall {
        if !watching || position_ms != self.last_pos {
            self.last_pos = position_ms;
            self.moved_at = now;
            return Stall::None;
        }
        if now.saturating_sub(self.moved_at) < STALL_MS {
            return Stall::None;
        }
        self.moved_at = now;
        match self.reloaded_at {
            Some(t) if now.saturating_sub(t) < STALL_AGAIN_MS => Stall::Fail,
            _ => {
                self.reloaded_at = Some(now);
                Stall::Reload
            }
        }
    }

    /// A new load or seek: the clock starts over
    fn restart(&mut self, now: u64) {
        self.moved_at = now;
    }
}

#[derive(Debug, PartialEq)]
enum Count {
    None,
    /// Seconds left to show
    Show(u32),
    Play,
}

/// The end card's countdown to the next episode: 10, 9 ... 1, then it plays
#[derive(Debug, Default)]
struct Countdown {
    left: Option<u32>,
    next_at: u64,
}

impl Countdown {
    fn start(&mut self, now: u64) {
        self.left = Some(vod::NEXT_COUNTDOWN_S);
        self.next_at = now + 1000;
    }

    fn active(&self) -> bool {
        self.left.is_some()
    }

    fn stop(&mut self) {
        self.left = None;
    }

    fn tick(&mut self, now: u64) -> Count {
        let Some(left) = self.left else { return Count::None };
        if now < self.next_at {
            return Count::None;
        }
        self.next_at += 1000;
        if left <= 1 {
            self.left = None;
            Count::Play
        } else {
            self.left = Some(left - 1);
            Count::Show(left - 1)
        }
    }
}

/// Where to start and what to tell the user (vod-player.ts play()). `explicit`: a position asked for (the menu's
/// "Start forfra", a retry); `again`: a retry after a failure, which starts exactly there without the toast.
#[derive(Debug, PartialEq)]
struct StartPlan {
    from_s: f64,
    toast: Option<String>,
}

fn plan_start(saved: Option<&Watched>, duration_s: f64, explicit: Option<f64>, again: bool) -> StartPlan {
    let position = explicit.unwrap_or_else(|| vod::watched_position(saved));
    let from_s = if again { position } else { vod::start_from(position, duration_s) };
    StartPlan { from_s, toast: (from_s > 0.0 && !again).then(|| vod::resume_toast(from_s)) }
}

/// Where the title starts, from the key press until its stream is sent
#[derive(Debug, Default, PartialEq)]
struct Start {
    /// A position asked for (None: where it was left)
    from: Option<f64>,
    /// `from` is taken exactly, without the toast
    exact: bool,
    at_s: f64,
}

impl Start {
    /// Works out the place; asked again once DR has answered (the resume position may be newer then)
    fn plan(&mut self, saved: Option<&Watched>, duration_s: f64) -> Option<String> {
        let plan = plan_start(saved, duration_s, self.from, self.exact);
        self.at_s = plan.from_s;
        plan.toast
    }

    /// Left/Right before the stream is sent
    fn moved(&mut self, target_s: f64) {
        *self = Start { from: Some(target_s), exact: true, at_s: target_s };
    }
}

/// The item after `id` in the list (an episode's season)
fn playlist_next(list: &[Item], id: &str) -> Option<Item> {
    let i = list.iter().position(|it| it.id == id)?;
    list.get(i + 1).cloned()
}

/// Paused by the user (the media server says `paused` once playing; a pause asked while loading is the state alone)
fn is_paused(st: &Status) -> bool {
    st.paused || st.state == "pause"
}

/// What the keys line under the bar says (vod-player.ts keysLine)
struct KeysState {
    /// A problem is shown; whether OK retries
    problem: Option<bool>,
    counting: bool,
    suggesting: bool,
    ended: bool,
    /// The skip button shows: OK skips
    skip: bool,
    paused: bool,
    /// An episode of a season: Up raises the shelf
    episodes: bool,
    /// The shelf is open
    shelf: bool,
}

fn keys_line(s: &KeysState) -> &'static str {
    if s.shelf {
        return "OK: afspil  ·  venstre/højre: afsnit  ·  ned: luk";
    }
    if let Some(retryable) = s.problem {
        if retryable { "OK: prøv igen  ·  Back: tilbage" } else { "Back: tilbage" }
    } else if s.counting {
        "OK: afspil nu  ·  Back: stop"
    } else if s.suggesting {
        "OK: se mere  ·  Back: tilbage"
    } else if s.ended {
        "Slut  ·  OK: se igen  ·  Back: tilbage"
    } else if s.skip {
        if s.episodes { "OK: spring over  ·  venstre/højre: spol  ·  op: afsnit  ·  ned: menu" } else { "OK: spring over  ·  venstre/højre: spol  ·  ned: menu" }
    } else if s.paused {
        if s.episodes { "Pause  ·  OK: afspil  ·  op: afsnit  ·  ned: menu" } else { "Pause  ·  OK: afspil  ·  ned: menu" }
    } else if s.episodes {
        "OK: pause  ·  venstre/højre: spol  ·  op: afsnit  ·  ned: menu"
    } else {
        "OK: pause  ·  venstre/højre: spol  ·  ned: menu"
    }
}

/// The bar stays while paused, while a seek is pending, at the end, on a problem and while the menu is open
fn bar_stays(paused: bool, ended: bool, seeking: bool, counting: bool, suggesting: bool, problem: bool, menu: bool) -> bool {
    paused || ended || seeking || counting || suggesting || problem || menu
}

/// The skip button's top: over the bar's label while the bar shows (`bar_head`: the label's y), else near the bottom
fn skip_button_y(bar_head: Option<i32>) -> i32 {
    match bar_head {
        Some(head) => head - BUTTON_H - 24,
        None => H - osd::PAD_BOTTOM - BUTTON_H,
    }
}

/// What a stream needs done before it goes to the media server
#[derive(Debug, Clone, PartialEq)]
enum Prepared {
    /// The address to load
    Play(String),
    Failed(Failure),
}

/// The checks before a stream is handed to the media server (blocks: a worker runs it). An HLS master: DR's
/// encryption that is not AES-128 is DRM (`Failure::only_dr`); a failed lookup is left to the media server. The live
/// archive: the variant for the quality, as live plays it. An MP4 as it is.
fn prepare_stream(http: &dyn Http, stream: &Stream, max_height: u32) -> Prepared {
    match stream.kind {
        // The master's check a prepared start made, when it is the same master at the same quality
        StreamKind::Hls => match crate::prefetch::prepared().hls(&stream.url, max_height).unwrap_or_else(|| check_hls(http, &stream.url, max_height)) {
            Err(f) if !f.retryable => Prepared::Failed(f),
            // AES-128 (DR's "PlayReady" versions): the media server cannot decrypt fMP4, our proxy does
            Ok(Encryption::Aes128) => match crate::hlsproxy::url_for(&stream.url) {
                Ok(url) => Prepared::Play(url),
                Err(e) => {
                    crate::log(&format!("hlsproxy: {e}; playing the address directly"));
                    Prepared::Play(stream.url.clone())
                }
            },
            _ => Prepared::Play(stream.url.clone()),
        },
        StreamKind::Mp4 => Prepared::Play(stream.url.clone()),
        StreamKind::Ts => {
            let variant = http.get(&stream.url, None).ok().and_then(|text| ts_variant(&text, &stream.url, max_height));
            Prepared::Play(variant.map(|v| v.url).unwrap_or_else(|| stream.url.clone()))
        }
    }
}

/// What the menu's lines do
#[derive(Clone, Copy, Debug, PartialEq)]
enum MenuId {
    Subtitles(Subtitles),
    Access(Access),
    Restart,
    Next,
    /// The episodes shelf
    Episodes,
    Page,
}

pub struct VodPlayerView {
    item: Item,
    /// The title's season: what comes after an episode when DR does not say
    playlist: Vec<Item>,
    /// A pending start position for the title (seconds): "Se fra start" on a live programme starts at 0 whatever
    /// the resume store says
    start_at: Option<f64>,
    base: Instant,
    now_ms: u64,
    started: bool,
    // What plays
    fetch: Pending<Playback>,
    playback: Option<Playback>,
    access: Access,
    subtitles: Subtitles,
    streams: Vec<Stream>,
    stream_ix: usize,
    prepare: Pending<Prepared>,
    /// Where to start (set by `begin`)
    start: Start,
    /// PlayVod was sent for this title
    sent: bool,
    gate: Gate,
    /// The last position the picture reached (ms), for a retry
    stood_at_ms: u64,
    stall: StallWatch,
    clock_pos: PositionClock,
    // Subtitles
    track: Option<Rc<SubtitleTrack>>,
    tracks: HashMap<String, Rc<SubtitleTrack>>,
    track_pending: Pending<(String, SubtitleTrack)>,
    sub_text: String,
    raise_from: i32,
    raise_to: i32,
    raise_since: u64,
    // The bar, menu, seeking
    osd: OsdTimer,
    menu: PlayerMenu<MenuId>,
    scrub: Scrub,
    /// A scrub's seek went out: the bar shows its target (ms) until the media server reports a new position near it,
    /// or until the testprogram (ms) passes; and the position it reported before the seek
    landing: Option<(u64, u64, u64)>,
    running: bool,
    was_paused: bool,
    // The end
    next: Option<Item>,
    next_pending: Pending<Option<Item>>,
    suggestion: Option<Item>,
    suggest_pending: Pending<Vec<Item>>,
    suggesting: bool,
    countdown: Countdown,
    ended_handled: bool,
    /// The next episode was offered when the end credits began (again only once the picture went back before them)
    credits_offered: bool,
    // Skipping the intro or summary
    skip_watch: SkipWatch,
    /// The skip button showing (OK skips)
    skip: Option<Offer>,
    // Problems and reports
    problem: String,
    retryable: bool,
    reporter: Reporter,
    report_jobs: Vec<Pending<()>>,
    /// What was drawn last (the media thread changes the status without waking the loop)
    seen: String,
    /// Back was pressed (not another way out): the title stays loaded paused for a minute (vodhold.rs)
    back_pressed: bool,
    /// The title is leaving for its own page or a suggestion: not held
    opening: bool,
    /// The title Back left is still loaded: it continues at this position (ms) without loading, and when the media
    /// server does not show it playing by the testprogram (ms on this view's clock) it is loaded as usual
    continuing: Option<(u64, u64)>,
    /// The start being timed: its log line comes with the first picture
    timing: Option<StartMarks>,
    // Where it is in its series
    /// The playing episode's own page (its season's episodes, the series' seasons); None for a film or until fetched
    season_page: Option<Page>,
    season_pending: Pending<Page>,
    /// "Testserie  ·  Sæson 2  ·  Afsnit 3 af 8" ('' until known: DR's subtitle shows)
    where_line: String,
    shelf: Shelf,
}

/// What the view knows of a start for its timing line (ms on the view's clock)
#[derive(Debug, Clone, Copy, PartialEq)]
struct StartMarks {
    /// The key press that began it came this long before `begin`
    lead_ms: u64,
    begun_ms: u64,
    /// When the load command went to the media server
    command_ms: Option<u64>,
    /// The start was prepared when it began (prefetch.rs `PreparedStart`)
    prepared: bool,
}

impl StartMarks {
    /// The parts of the line when the picture shows at `now_ms`: `picture`, `loaded` and `completed` are the media
    /// server's own times from its command (the picture falls back to the view's clock when it reported none)
    fn times(&self, now_ms: u64, picture: Option<u64>, loaded: Option<u64>, completed: Option<u64>) -> StartTimes {
        let command = self.command_ms.unwrap_or(self.begun_ms);
        StartTimes {
            prepared: Some(self.prepared),
            fetch: self.lead_ms + command.saturating_sub(self.begun_ms),
            picture_after_command: picture.unwrap_or_else(|| now_ms.saturating_sub(command)),
            load: loaded,
            load_completed: completed,
        }
    }
}

impl VodPlayerView {
    /// item: the programme or episode; playlist: its season's episodes (empty for a film)
    pub fn new(item: Item, playlist: Vec<Item>) -> VodPlayerView {
        VodPlayerView {
            item,
            playlist,
            start_at: None,
            base: Instant::now(),
            now_ms: 0,
            started: false,
            fetch: Pending::none(),
            playback: None,
            access: Access::Off,
            subtitles: Subtitles::Off,
            streams: Vec::new(),
            stream_ix: 0,
            prepare: Pending::none(),
            start: Start::default(),
            sent: false,
            gate: Gate::default(),
            stood_at_ms: 0,
            stall: StallWatch::default(),
            clock_pos: PositionClock::default(),
            track: None,
            tracks: HashMap::new(),
            track_pending: Pending::none(),
            sub_text: String::new(),
            raise_from: 0,
            raise_to: 0,
            raise_since: 0,
            osd: OsdTimer::default(),
            menu: PlayerMenu::default(),
            scrub: Scrub::default(),
            landing: None,
            running: false,
            was_paused: false,
            next: None,
            next_pending: Pending::none(),
            suggestion: None,
            suggest_pending: Pending::none(),
            suggesting: false,
            countdown: Countdown::default(),
            ended_handled: false,
            credits_offered: false,
            skip_watch: SkipWatch::default(),
            skip: None,
            problem: String::new(),
            retryable: false,
            reporter: Reporter::new(),
            report_jobs: Vec::new(),
            seen: String::new(),
            back_pressed: false,
            opening: false,
            continuing: None,
            timing: None,
            season_page: None,
            season_pending: Pending::none(),
            where_line: String::new(),
            shelf: Shelf::default(),
        }
    }

    /// Starts the title at `seconds` instead of where it was left (the live channel's "Se fra start": 0)
    pub fn starting_at(mut self, seconds: f64) -> VodPlayerView {
        self.start_at = Some(seconds);
        self
    }

    fn tick_clock(&mut self, ctx: &Ctx) {
        self.now_ms = ctx.now.saturating_duration_since(self.base).as_millis() as u64;
    }

    // ---- starting

    /// Starts a title (the first, a next episode, a retry): its streams are fetched, then it plays
    fn begin(&mut self, ctx: &mut Ctx, item: Item, from: Option<f64>, again: bool) {
        if self.sent {
            ctx.media(Cmd::Stop);
        }
        let id = item.id.clone();
        self.next = playlist_next(&self.playlist, &id);
        self.item = item;
        self.start = Start { from, exact: again, at_s: 0.0 };
        self.sent = false;
        self.gate = Gate::default();
        self.stood_at_ms = 0;
        self.running = false;
        self.was_paused = false;
        self.playback = None;
        self.streams.clear();
        self.stream_ix = 0;
        self.prepare = Pending::none();
        self.track = None;
        self.tracks.clear();
        self.track_pending = Pending::none();
        self.sub_text.clear();
        self.problem.clear();
        self.retryable = false;
        self.suggestion = None;
        self.suggest_pending = Pending::none();
        self.suggesting = false;
        self.countdown.stop();
        self.ended_handled = false;
        self.credits_offered = false;
        self.skip_watch.reset();
        self.skip = None;
        // The title Back left a moment ago is still loaded paused: it continues where it stood (vod-player.ts `play`)
        self.timing = Some(StartMarks { lead_ms: crate::starttiming::key_lead_ms(), begun_ms: self.now_ms, command_ms: None, prepared: crate::prefetch::prepared().ready(&id) });
        self.continuing = (from.is_none() && !again).then(|| crate::vodhold::global().take(&id, None, crate::vodhold::now_ms())).flatten().map(|p| (p, self.now_ms + CONTINUE_WAIT_MS));
        let _ = self.start.plan(playstate::resume().get(&id).as_ref(), self.item.duration as f64);
        if let Some((pos, _)) = self.continuing {
            self.start.at_s = pos as f64 / 1000.0;
        }
        self.scrub.title(ctx, None);
        self.landing = None;
        self.menu.close();
        self.shelf.close();
        self.follow_series(ctx);
        self.reporter.reset();
        self.stall.restart(self.now_ms);
        self.clock_pos = PositionClock::default();
        self.osd.show(self.now_ms, false);
        let fetch_id = id.clone();
        self.fetch = ctx.jobs.run(move |net| playstate::playback_cache().get(net, &crate::session::LoginSession, &fetch_id).map_err(|e| e.message));
        self.next_pending = ctx.jobs.run(move |net| catalog::get_next(net, &id));
        // Watched on another device a moment ago: DR's map is asked again (cached a minute) and the newer position kept
        let _ = ctx.jobs.run(|_| playstate::sync_watched());
        ctx.animate(Duration::from_millis(300));
    }

    /// Where the new title is in its series: the season known already (the next episode, one picked on the shelf), else
    /// the episode's own page is fetched (`on_season_page`)
    fn follow_series(&mut self, ctx: &mut Ctx) {
        let id = self.item.id.clone();
        if self.season_page.as_ref().is_some_and(|p| p.episodes.iter().any(|e| e.id == id)) {
            self.on_season_known(ctx);
            self.shelf.set_playing(ctx, &id);
            return;
        }
        self.season_page = None;
        self.where_line.clear();
        self.season_pending = Pending::none();
        if self.item.kind == "episode" && !self.item.path.is_empty() {
            let path = self.item.path.clone();
            self.season_pending = ctx.jobs.run(move |net| catalog::get_page(net, &path));
        }
    }

    fn on_season_page(&mut self, ctx: &mut Ctx, page: Page) {
        // Only the page of what plays (the user may have moved on meanwhile)
        let mine = page.item.as_ref().is_some_and(|i| i.id == self.item.id) || page.episodes.iter().any(|e| e.id == self.item.id);
        if !mine {
            return;
        }
        self.shelf.set_page(ctx, &page, &self.item);
        self.season_page = Some(page);
        self.on_season_known(ctx);
    }

    /// The line over the title, and the series remembers this episode (the detail page opens on its season)
    fn on_season_known(&mut self, ctx: &mut Ctx) {
        let Some(p) = &self.season_page else { return };
        self.where_line = series::where_line(&p.show_title, series::season_number(&p.seasons, &p.season_id), self.item.episode_number, p.episodes.len());
        let show = if self.item.show_id.is_empty() { p.item.as_ref().map(|i| i.show_id.clone()).unwrap_or_default() } else { self.item.show_id.clone() };
        series::memory().remember(&show, &p.season_id, &self.item.id);
        ctx.animate(Duration::from_millis(100));
    }

    fn open_shelf(&mut self, ctx: &mut Ctx) {
        // Choosing another episode: the countdown to the next one stops
        self.hide_end_card();
        self.menu.close();
        self.shelf.open(ctx);
        self.show_osd(ctx, false);
    }

    /// An episode picked on the shelf: the position of this one is kept, that one starts
    fn switch_to(&mut self, ctx: &mut Ctx, item: Item) {
        let st = ctx.live.status.clone();
        if self.sent && self.running {
            let at = self.pos_ms(&st);
            self.report(ctx, at, st.ended);
        }
        self.begin(ctx, item, None, false);
    }

    fn on_playback(&mut self, ctx: &mut Ctx, pb: Playback) {
        let choice = match choose(&pb, &playstate::wishes()) {
            Ok(c) => c,
            Err(f) => return self.fail(ctx, &f.message, f.retryable),
        };
        let saved = playstate::resume().get(&self.item.id);
        let toast = self.start.plan(saved.as_ref(), self.item.duration as f64);
        // (A title still loaded from a moment ago continues without the resume toast)
        if let Some(t) = toast.as_ref().filter(|_| self.continuing.is_none()) {
            ctx.toast(t);
        }
        self.access = choice.access;
        self.streams = choice.streams;
        self.stream_ix = 0;
        self.playback = Some(pb);
        self.show_subtitles(ctx, choice.subtitles);
        if let Some((pos, _)) = self.continuing {
            // Still loaded on the media server, paused where Back left it (vodhold.rs): play on at once
            crate::log(&format!("vod {}: continues at {pos} ms without loading", self.item.id));
            self.start.at_s = pos as f64 / 1000.0;
            ctx.media(Cmd::Resume);
            self.sent = true;
            self.gate.sent(self.now_ms.saturating_sub(GATE_MS));
            self.stall.restart(self.now_ms);
            self.clock_pos = PositionClock::default();
            return;
        }
        self.start_stream(ctx);
    }

    /// Prepares the stream at `stream_ix` (a worker), then it is sent to the media server
    fn start_stream(&mut self, ctx: &mut Ctx) {
        let Some(stream) = self.streams.get(self.stream_ix).cloned() else {
            return self.fail(ctx, playback::FAIL_PLAY, true);
        };
        let max = playstate::wishes().quality.max_height();
        crate::log(&format!("vod {}: {:?} {}", self.item.id, stream.kind, stream.url));
        // The scrub preview reads the master's I-frame playlist (upstream, not the proxy's address)
        self.scrub.title(ctx, (stream.kind == StreamKind::Hls).then_some(stream.url.as_str()));
        self.prepare = ctx.jobs.run(move |net| Ok(prepare_stream(net, &stream, max)));
    }

    fn send_play(&mut self, ctx: &mut Ctx, url: String) {
        ctx.media(Cmd::PlayVod { url, start_pos: (self.start.at_s * 1000.0) as u64 });
        if let Some(t) = self.timing.as_mut() {
            t.command_ms = Some(self.now_ms);
        }
        self.sent = true;
        self.gate.sent(self.now_ms);
        self.stall.restart(self.now_ms);
        self.clock_pos = PositionClock::default();
        self.running = false;
        self.ended_handled = false;
    }

    /// The stream failed: the next one (HLS, MP4, archive), else the message
    fn next_stream_or_fail(&mut self, ctx: &mut Ctx, why: Failure) {
        if self.stream_ix + 1 < self.streams.len() {
            self.stream_ix += 1;
            // It failed on the way: the next one goes on from there, not from where the title began
            if self.stood_at_ms > 0 {
                self.start.at_s = self.stood_at_ms as f64 / 1000.0;
            }
            self.start_stream(ctx);
        } else {
            self.fail(ctx, &why.message, why.retryable);
        }
    }

    fn fail(&mut self, ctx: &mut Ctx, message: &str, retryable: bool) {
        crate::log(&format!("vod {}: {message}", self.item.id));
        self.problem = message.to_string();
        self.retryable = retryable;
        self.countdown.stop();
        self.menu.close();
        // Paused, so the screensaver may come
        ctx.media(Cmd::Pause);
        self.show_osd(ctx, false);
    }

    /// Where the picture is, for a retry there (before it began: the intended start)
    fn here(&self) -> Option<f64> {
        if self.stood_at_ms > 0 { Some(self.stood_at_ms as f64 / 1000.0) } else { self.start.from }
    }

    fn retry_now(&mut self, ctx: &mut Ctx) -> bool {
        if self.problem.is_empty() || !self.retryable {
            return false;
        }
        let (item, here) = (self.item.clone(), self.here());
        self.begin(ctx, item, here, true);
        true
    }

    /// Reloads the title where it stands (another access service, a stalled picture)
    fn reload_at(&mut self, ctx: &mut Ctx, seconds: f64) {
        self.start.at_s = seconds;
        self.stream_ix = 0;
        self.problem.clear();
        self.retryable = false;
        self.start_stream(ctx);
    }

    // ---- subtitles

    fn show_subtitles(&mut self, ctx: &mut Ctx, choice: Subtitles) {
        self.subtitles = choice;
        self.track = None;
        self.sub_text.clear();
        self.track_pending = Pending::none();
        let Some(file) = self.playback.as_ref().and_then(|p| subtitle_file(p, choice)) else { return };
        let url = file.url.clone();
        if let Some(t) = self.tracks.get(&url) {
            self.track = Some(t.clone());
            return;
        }
        self.track_pending = ctx.jobs.run(move |net| playback::load_track(net, &url).map(|t| (url.clone(), t)).map_err(|e| e.message));
    }

    // ---- the bar, keys

    /// The title is moving: playing, not paused, not at the end
    fn playing(&self, st: &Status) -> bool {
        self.running && st.state == "spiller" && !is_paused(st) && !st.ended
    }

    /// Where the picture is now (ms), carried on between the media server's reports
    fn pos_ms(&self, st: &Status) -> u64 {
        self.clock_pos.at(self.now_ms, self.playing(st), self.duration_ms(st))
    }

    fn duration_ms(&self, st: &Status) -> u64 {
        if st.duration_ms > 0 { st.duration_ms } else { self.item.duration as u64 * 1000 }
    }

    fn show_osd(&mut self, ctx: &mut Ctx, with_text: bool) {
        self.osd.show(self.now_ms, with_text);
        ctx.animate(Duration::from_millis(osd::SHOW_MS + 100));
    }

    fn keys_state(&self, st: &Status) -> KeysState {
        KeysState {
            problem: (!self.problem.is_empty()).then_some(self.retryable),
            counting: self.countdown.active(),
            suggesting: self.suggesting,
            ended: st.ended,
            skip: self.skip.is_some(),
            paused: is_paused(st),
            episodes: self.shelf.has_episodes(),
            shelf: self.shelf.is_open(),
        }
    }

    fn content(&self, st: &Status) -> OsdContent {
        // (Scrubbing: the time and the fill say where the picture holds; the card over the marker says the target)
        let pos = self.landing.map_or_else(|| self.pos_ms(st), |(at, _, _)| at);
        let dur = self.duration_ms(st);
        let (time, share) = vod::time_line(pos, dur);
        let line = if self.scrub.active() {
            "OK: afspil herfra  ·  Back: fortryd".to_string()
        } else if !self.problem.is_empty() || self.running {
            keys_line(&self.keys_state(st)).to_string()
        } else {
            "Henter …".to_string()
        };
        OsdContent {
            label: if self.where_line.is_empty() { self.item.subtitle.clone() } else { self.where_line.clone() },
            title: self.item.title.clone(),
            time,
            share: share as f32,
            marker: self.scrub.keys.share(),
            scrubbing: self.scrub.active(),
            description: self.item.description.clone(),
            // (The shelf sits where the description would push the bar)
            show_description: self.osd.asked() && !self.shelf.is_open(),
            line,
            quality: osd::quality_tag(st.height, st.frame_rate),
            message: self.problem.clone(),
            ..Default::default()
        }
    }

    fn stays(&self, st: &Status) -> bool {
        bar_stays(is_paused(st), st.ended, self.scrub.active(), self.countdown.active(), self.suggesting, !self.problem.is_empty(), self.menu.is_open()) || self.shelf.is_open()
    }

    /// Left/Right (docs/scrubbing.md): while the picture runs, a scrub: the picture holds, the target moves in
    /// growing steps with its keyframe over the bar, and `commit_scrub` seeks once. Before the picture runs each press
    /// moves the start (or seeks) at once, 10 s.
    fn seek_key(&mut self, ctx: &mut Ctx, direction: i32) {
        let st = ctx.live.status.clone();
        // From the end card: back into the title
        self.hide_end_card();
        let duration = self.duration_ms(&st) as f64 / 1000.0;
        self.show_osd(ctx, false);
        if !self.running {
            let current = if self.sent { self.pos_ms(&st) as f64 / 1000.0 } else { self.start.at_s };
            self.scrub.keys.press(self.now_ms, direction, current, duration, false);
            let target = self.scrub.keys.commit().map_or(current, |e| e.at);
            if self.sent {
                ctx.media(Cmd::Seek((target * 1000.0) as u64));
                self.stall.restart(self.now_ms);
            } else {
                self.start.moved(target);
                // (A title still loaded from a moment ago is loaded afresh there)
                if self.continuing.take().is_some() {
                    ctx.media(Cmd::Stop);
                }
            }
            return;
        }
        let first = !self.scrub.active();
        let playing = self.playing(&st);
        let current = self.landing.map_or_else(|| self.pos_ms(&st), |(at, _, _)| at) as f64 / 1000.0;
        self.scrub.press(ctx, direction, self.now_ms, current, duration, playing);
        // The picture holds while scrubbing
        if first && playing {
            ctx.media(Cmd::Pause);
        }
    }

    /// The scrub ends at its target: one seek, then it plays (play: false for the remote's ⏸, which stays paused)
    fn commit_scrub(&mut self, ctx: &mut Ctx, play: bool) {
        let Some(end) = self.scrub.keys.commit() else { return };
        self.scrub.ended(ctx);
        let at = (end.at * 1000.0) as u64;
        crate::log(&format!("vod {}: scrub to {at} ms{}", self.item.id, if play { ", play" } else { "" }));
        ctx.media(Cmd::Seek(at));
        if play {
            ctx.media(Cmd::Resume);
        }
        self.landing = Some((at, self.now_ms + LANDING_MS, ctx.live.status.position_ms));
        self.stall.restart(self.now_ms);
        self.show_osd(ctx, false);
    }

    /// Back while scrubbing: no seek; the title plays on where it stood if it played
    fn cancel_scrub(&mut self, ctx: &mut Ctx) {
        let Some(end) = self.scrub.keys.cancel() else { return };
        self.scrub.ended(ctx);
        if end.was_playing {
            ctx.media(Cmd::Resume);
        }
        self.stall.restart(self.now_ms);
        self.show_osd(ctx, false);
    }

    fn open_menu(&mut self, ctx: &mut Ctx) {
        self.hide_end_card();
        let mut entries: Vec<Entry<MenuId>> = vec![Entry::heading("Undertekster")];
        let sub_options = self.playback.as_ref().map(playback::subtitle_options).unwrap_or_else(|| vec![Subtitles::Off]);
        for c in sub_options {
            entries.push(Entry::item(c.label(), c == self.subtitles, MenuId::Subtitles(c)));
        }
        let access_options = self.playback.as_ref().map(playback::access_options).unwrap_or_default();
        // One of DR's versions plays at a time; switching continues from the current position
        if access_options.len() > 1 {
            entries.push(Entry::heading("Tilgængelighed"));
            for c in access_options {
                entries.push(Entry::item(c.label(), c == self.access, MenuId::Access(c)));
            }
        }
        entries.push(Entry::heading("Afspilning"));
        entries.push(Entry::item("Start forfra", false, MenuId::Restart));
        if let Some(next) = &self.next {
            entries.push(Entry::item(&format!("{}: {}", vod::next_label(&next.kind), next.title), false, MenuId::Next));
        }
        if self.shelf.has_episodes() {
            entries.push(Entry::item("Alle afsnit", false, MenuId::Episodes));
        }
        if !self.item.path.is_empty() {
            entries.push(Entry::item("Gå til programsiden", false, MenuId::Page));
        }
        self.menu.show(entries);
        self.show_osd(ctx, false);
    }

    /// A menu line picked; true closes the menu (the options of a group leave it open, the check mark moves)
    fn pick(&mut self, ctx: &mut Ctx, id: MenuId) -> bool {
        match id {
            MenuId::Subtitles(c) => {
                playstate::change_wishes(|w| w.wish_subtitles(c));
                if c != self.subtitles {
                    self.show_subtitles(ctx, c);
                }
                let now = self.subtitles;
                self.menu.set_chosen(|m| if let MenuId::Subtitles(x) = m { Some(x == now) } else { None });
                false
            }
            MenuId::Access(c) => {
                playstate::change_wishes(|w| w.wish_access(c));
                if c != self.access {
                    self.access = c;
                    if let Some(pb) = &self.playback {
                        self.streams = streams(version_for(pb, c), false);
                    }
                    let at = if self.sent { ctx.live.status.position_ms as f64 / 1000.0 } else { self.start.at_s };
                    self.reload_at(ctx, at);
                }
                let now = self.access;
                self.menu.set_chosen(|m| if let MenuId::Access(x) = m { Some(x == now) } else { None });
                false
            }
            MenuId::Restart => {
                // After a failure or while loading: load from the beginning; else a seek
                if !self.problem.is_empty() || !self.running {
                    let item = self.item.clone();
                    self.begin(ctx, item, Some(0.0), true);
                } else {
                    ctx.media(Cmd::Seek(0));
                    self.ended_handled = false;
                }
                true
            }
            MenuId::Next => {
                self.play_next(ctx);
                true
            }
            MenuId::Episodes => {
                self.open_shelf(ctx);
                true
            }
            MenuId::Page => {
                self.leave_for(ctx, self.item.clone());
                true
            }
        }
    }

    /// The title's own page, or a suggestion's: this screen goes (Back) and the shell opens it (it shows the page it
    /// was started from again instead of opening it twice)
    fn leave_for(&mut self, ctx: &mut Ctx, item: Item) {
        self.opening = true;
        ctx.act(Action::Back);
        ctx.act(Action::OpenPage(item));
    }

    // ---- the end

    fn on_ended(&mut self, ctx: &mut Ctx, st: &Status) {
        // Watched to the end: DR takes it out of "Se videre"
        let end = st.position_ms.max(self.duration_ms(st));
        self.report(ctx, end, true);
        self.menu.close();
        self.shelf.close();
        if self.next.is_some() {
            // (Counting since the credits began: it counts on)
            if !self.countdown.active() {
                self.countdown.start(self.now_ms);
            }
        } else {
            self.suggesting = self.suggestion.is_some();
        }
        self.show_osd(ctx, false);
    }

    /// The skip button and the credits' offer of the next episode, from DR's time codes at the playing position
    fn follow_time_codes(&mut self, ctx: &mut Ctx, st: &Status) {
        let playing_on = self.running && self.problem.is_empty() && !st.ended;
        let (pos, dur) = (self.pos_ms(st) as f64 / 1000.0, self.duration_ms(st) as f64 / 1000.0);
        let offer = if playing_on { self.skip_watch.update(self.playback.as_ref(), pos, dur, self.osd.shown()) } else { None };
        // Not over the menu, the shelf, a scrub (or its seek landing) or the end card
        let busy = self.scrub.active() || self.landing.is_some() || self.menu.is_open() || self.shelf.is_open() || self.countdown.active() || self.suggesting;
        self.skip = offer.filter(|o| o.shown && !busy);
        let Some(pb) = self.playback.as_ref().filter(|_| playing_on) else { return };
        if !skip::in_credits(pb, pos, dur) {
            self.credits_offered = false;
        } else if !self.credits_offered && self.next.is_some() && !busy {
            // The end credits began: the next episode counts down now rather than when the title ends
            self.credits_offered = true;
            self.countdown.start(self.now_ms);
            self.show_osd(ctx, false);
        }
    }

    /// OK on the skip button: to the end of the intro or summary, playing
    fn skip_segment(&mut self, ctx: &mut Ctx, offer: Offer) {
        let st = ctx.live.status.clone();
        let at = (offer.target * 1000.0) as u64;
        crate::log(&format!("vod {}: {} to {at} ms", self.item.id, offer.label()));
        self.skip_watch.skipped();
        self.skip = None;
        ctx.media(Cmd::Seek(at));
        if is_paused(&st) {
            ctx.media(Cmd::Resume);
        }
        self.landing = Some((at, self.now_ms + LANDING_MS, st.position_ms));
        self.stall.restart(self.now_ms);
    }

    /// The next episode is the first of another season (the season playing is known)
    fn new_season(&self, next: &Item) -> bool {
        let season = self.season_page.as_ref().map_or(&self.playlist, |p| &p.episodes);
        series::is_new_season(next, season)
    }

    fn hide_end_card(&mut self) {
        self.countdown.stop();
        self.suggesting = false;
    }

    fn play_next(&mut self, ctx: &mut Ctx) {
        self.hide_end_card();
        if let Some(next) = self.next.clone() {
            self.begin(ctx, next, None, false);
        }
    }

    // ---- remembering where the title stood

    /// The position to the resume store and, with a login, to DR (only when it changed since the last report)
    fn report(&mut self, ctx: &mut Ctx, position_ms: u64, ended: bool) {
        // A trailer keeps no position: neither here nor at DR (Se videre)
        if !kanal_core::trailer::keeps_position(&self.item) {
            return;
        }
        let duration = self.duration_ms(&ctx.live.status) as f64 / 1000.0;
        if ended {
            // The end counts as watched, whatever the last report was
            playstate::resume().put(&self.item.id, playstate::watched_after(position_ms as f64 / 1000.0, duration, true));
        }
        if let Some(secs) = self.reporter.report(position_ms) {
            self.save(ctx, secs, duration, ended);
        }
    }

    fn save(&mut self, ctx: &mut Ctx, secs: u64, duration: f64, ended: bool) {
        playstate::resume().put(&self.item.id, playstate::watched_after(secs as f64, duration, ended));
        let id = self.item.id.clone();
        self.report_jobs.push(ctx.jobs.run(move |net| playstate::report_to_dr(net, &id, secs)));
    }

    // ---- drawing

    fn draw_end_card(&self, ctx: &mut Ctx) {
        let after = if self.next.is_some() { self.next.as_ref() } else { self.suggestion.as_ref() };
        let Some(after) = after else { return };
        if !(self.countdown.active() || self.suggesting) {
            return;
        }
        let (w, img_h) = (570, 300);
        let h = 18 + img_h + 21 + 29 + 6 + 40 + 9 + 18;
        let card = rect(W - 84 - w, H - 321 - h, w, h);
        ctx.gfx.round_fill(card, 39, rgba(30, 30, 32, 240));
        let img = rect(card.x + 18, card.y + 18, w - 36, img_h);
        ctx.gfx.round_fill(img, 24, TILE_BG);
        let src = if after.images.tile.is_empty() { &after.images.wallpaper } else { &after.images.tile };
        if let Some((tex, fade)) = ctx.images.get(&image_url(src, w - 36, img_h, None)) {
            ctx.gfx.image(tex, img, fade);
        }
        ctx.gfx.round_corners(img, 24, rgba(30, 30, 32, 255));
        let label = match (self.countdown.left, &self.next) {
            (Some(left), Some(n)) => series::next_line(n, self.new_season(n), Some(left)),
            _ => "Du vil måske også kunne lide".to_string(),
        };
        let label = ctx.gfx.fit(F_NEXT_LABEL, &label, w - 48);
        ctx.gfx.text_in(F_NEXT_LABEL, &label, card.x + 30, img.y + img_h + 21, 29, white(0.55));
        let title = ctx.gfx.fit(F_NEXT_TITLE, &after.title, w - 48);
        ctx.gfx.text_in(F_NEXT_TITLE, &title, card.x + 30, img.y + img_h + 21 + 29 + 6, 40, white(1.0));
    }
}

impl VodPlayerView {
    fn draw_skip(&self, ctx: &mut Ctx, bar: Option<&OsdContent>) {
        let Some(offer) = self.skip else { return };
        let label = offer.label();
        let head = bar.map(|c| osd::layout_for(ctx.gfx, c).head_y);
        let x = W - osd::PAD_X - button_width(ctx.gfx, label);
        // The one thing OK presses while it shows: drawn focused
        draw_button(ctx.gfx, x, skip_button_y(head), label, true);
    }
}

impl View for VodPlayerView {
    fn show(&mut self, ctx: &mut Ctx) {
        self.tick_clock(ctx);
        if !self.started {
            self.started = true;
            let item = self.item.clone();
            self.begin(ctx, item, self.start_at, false);
        }
    }

    /// Leaving (Back, another section, a page opened from the menu): the position is kept and the media unloaded
    fn hide(&mut self, ctx: &mut Ctx) {
        self.tick_clock(ctx);
        let st = ctx.live.status.clone();
        if self.sent && self.running {
            self.report(ctx, st.position_ms, st.ended);
        }
        if self.sent {
            // Back from a title whose picture ran: it stays loaded paused for a minute, so playing it again
            // continues at once (vod-player.ts `leave`); any other way out stops it
            let kept = self.back_pressed
                && !self.opening
                && crate::vodhold::global().leave(&self.item.id, st.position_ms, self.running && self.stood_at_ms > 0, st.ended, !self.problem.is_empty(), crate::vodhold::now_ms());
            ctx.media(if kept { Cmd::Pause } else { Cmd::Stop });
        }
        self.back_pressed = false;
        self.opening = false;
        self.continuing = None;
        self.scrub.close(ctx);
        self.landing = None;
        self.sent = false;
        self.running = false;
        self.osd.hide();
        self.menu.close();
        self.shelf.close();
        self.started = false;
        // The last position is on its way to DR: "Se videre" is fetched again once it has it
        playstate::player_closed();
    }

    fn update(&mut self, ctx: &mut Ctx) {
        self.tick_clock(ctx);
        let now = self.now_ms;
        match self.fetch.poll() {
            Some(Ok(pb)) => self.on_playback(ctx, pb),
            Some(Err(e)) => {
                crate::log(&format!("vod {}: videos: {e}", self.item.id));
                let f = playback::Failure::of_fetch(&e);
                self.fail(ctx, &f.message, f.retryable);
            }
            None => {}
        }
        match self.prepare.poll() {
            Some(Ok(Prepared::Play(url))) => self.send_play(ctx, url),
            Some(Ok(Prepared::Failed(f))) => self.next_stream_or_fail(ctx, f),
            Some(Err(e)) => {
                crate::log(&format!("vod {}: prepare: {e}", self.item.id));
                self.next_stream_or_fail(ctx, Failure::play());
            }
            None => {}
        }
        if let Some(Ok((url, t))) = self.track_pending.poll() {
            let t = Rc::new(t);
            self.tracks.insert(url.clone(), t.clone());
            // Only if it is still the file wanted
            if self.playback.as_ref().and_then(|p| subtitle_file(p, self.subtitles)).is_some_and(|f| f.url == url) {
                self.track = Some(t);
            }
        }
        if let Some(r) = self.next_pending.poll() {
            match r {
                Ok(Some(n)) => self.next = Some(n),
                // Nothing comes after (or DR could not say): DR's suggestion for the end card
                _ => {
                    if self.next.is_none() {
                        let id = self.item.id.clone();
                        self.suggest_pending = ctx.jobs.run(move |net| catalog::get_related(net, &id));
                    }
                }
            }
        }
        if let Some(Ok(list)) = self.suggest_pending.poll() {
            self.suggestion = list.into_iter().next();
        }
        match self.season_pending.poll() {
            Some(Ok(page)) => self.on_season_page(ctx, page),
            Some(Err(e)) => crate::log(&format!("vod {}: its page: {e}", self.item.id)),
            None => {}
        }
        self.shelf.update(ctx);
        self.report_jobs.retain_mut(|p| p.poll().is_none() && p.waiting());

        let st = ctx.live.status.clone();
        // A held title that does not play on Resume (the TV let it go): loaded afresh at that position
        if let Some((_, testprogram)) = self.continuing {
            if self.running {
                self.continuing = None;
            } else if now >= testprogram {
                crate::log(&format!("vod {}: the held title is gone, loading it afresh", self.item.id));
                self.continuing = None;
                self.start_stream(ctx);
            }
        }
        self.clock_pos.update(now, st.position_ms, self.playing(&st));
        if self.sent && self.problem.is_empty() && self.gate.armed(now, &st.state, st.vod) {
            if st.state == "fejl" {
                // (Not again while the next stream is being prepared: the status is still the old one's failure)
                if !self.prepare.waiting() {
                    crate::log(&format!("vod {}: media: {}", self.item.id, st.error));
                    self.next_stream_or_fail(ctx, Failure::play());
                }
            } else {
                let moving = matches!(st.state.as_str(), "spiller" | "pause" | "slut") && (st.picture_ms.is_some() || st.position_ms > 0);
                if moving && !self.running {
                    // The picture runs: the bar shows the key hints instead of "Henter …"
                    self.running = true;
                    if let Some(t) = self.timing.take() {
                        // A held title continues without a load of its own: only the whole is known
                        let line = if self.continuing.is_some() {
                            crate::starttiming::held_line(&self.item.title, t.lead_ms + now.saturating_sub(t.begun_ms))
                        } else {
                            crate::starttiming::start_line(&self.item.title, &t.times(now, st.picture_ms, st.loaded_ms, st.load_completed_ms))
                        };
                        crate::log(&line);
                    }
                    self.show_osd(ctx, false);
                }
                if st.position_ms > 0 {
                    self.stood_at_ms = st.position_ms;
                }
                if st.ended && !self.ended_handled {
                    self.ended_handled = true;
                    self.on_ended(ctx, &st);
                } else if !st.ended {
                    self.ended_handled = false;
                }
                let paused = is_paused(&st);
                if paused != self.was_paused {
                    self.was_paused = paused;
                    if paused && self.running {
                        self.report(ctx, st.position_ms, false);
                    }
                    self.show_osd(ctx, false);
                }
                if self.running && !paused && !st.ended
                    && let Some(secs) = self.reporter.tick(now, st.position_ms) {
                        let duration = self.duration_ms(&st) as f64 / 1000.0;
                        self.save(ctx, secs, duration, false);
                    }
                let watching = self.playing(&st) && !self.scrub.active();
                match self.stall.check(now, st.position_ms, watching) {
                    Stall::None => {}
                    Stall::Reload => {
                        crate::log(&format!("vod {}: stalled at {} ms, reload", self.item.id, st.position_ms));
                        self.reload_at(ctx, st.position_ms as f64 / 1000.0);
                    }
                    Stall::Fail => {
                        self.fail(ctx, playback::FAIL_STALLED, true);
                    }
                }
            }
        }
        // Presses have rested: the scrub's one seek, then it plays
        if self.scrub.keys.due(now) {
            self.commit_scrub(ctx, true);
        }
        let _ = self.scrub.update(ctx);
        // A scrub's seek has landed (the media server reports near the target), or it took too long to say
        if let Some((at, until, before)) = self.landing
            && ((st.position_ms != before && st.position_ms.abs_diff(at) <= LANDING_NEAR_MS) || now >= until) {
                self.landing = None;
            }
        self.follow_time_codes(ctx, &st);
        let stay = self.stays(&st);
        if self.osd.tick(now, stay) {
            ctx.animate(Duration::from_millis(100));
        }
        match self.countdown.tick(now) {
            Count::Play => self.play_next(ctx),
            Count::Show(_) | Count::None => {}
        }
        // Subtitles: the text at the playing position
        // (Not while scrubbing: the card sits where the raised subtitles would)
        let text = if self.running && !self.scrub.active() { self.track.as_ref().and_then(|t| t.text_at_ms(self.pos_ms(&st))).unwrap_or("").to_string() } else { String::new() };
        if text != self.sub_text {
            self.sub_text = text;
        }
        // Raised above the bar while it shows
        let want = if self.osd.shown() { style::RAISE_WITH_BAR } else { 0 };
        if want != self.raise_to {
            self.raise_from = subs::raise_at(self.raise_from, self.raise_to, now.saturating_sub(self.raise_since));
            self.raise_to = want;
            self.raise_since = now;
        }
        // Draw when something that shows changed
        let c = self.content(&st);
        let sig = format!(
            "{}|{}|{}|{}|{}|{}|{}|{:?}|{}|{}|{}|{}|{}|{}|{:?}",
            self.scrub.sig(),
            self.shelf.sig(),
            self.where_line,
            self.osd.shown(),
            c.time,
            (c.share * 1500.0) as i32,
            c.line,
            c.marker.map(|m| (m * 1500.0) as i32),
            self.sub_text,
            self.menu.is_open(),
            self.countdown.left.unwrap_or(99),
            self.suggesting,
            self.problem,
            self.osd.asked(),
            self.skip.map(|o| o.label())
        );
        if sig != self.seen {
            self.seen = sig;
            ctx.animate(Duration::from_millis(100));
        }
        if now.saturating_sub(self.raise_since) < subs::RAISE_MS {
            ctx.animate(Duration::from_millis(30));
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        let st = ctx.live.status.clone();
        let raise = subs::raise_at(self.raise_from, self.raise_to, self.now_ms.saturating_sub(self.raise_since));
        // The shelf covers the lower half: no subtitles or end card under it
        if self.shelf.is_open() {
            self.shelf.draw(ctx);
        } else {
            if !self.sub_text.is_empty() {
                subs::draw(ctx.gfx, &self.sub_text, raise);
            }
            self.draw_end_card(ctx);
        }
        let bar = self.osd.shown().then(|| self.content(&st));
        if let Some(c) = &bar {
            osd::draw(ctx, c);
            if c.scrubbing {
                // (The info bar's layout while scrubbing: no description)
                self.scrub.draw(ctx, &osd::layout(0, !c.message.is_empty()));
            }
        }
        self.draw_skip(ctx, bar.as_ref());
        self.menu.draw(ctx);
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        self.tick_clock(ctx);
        // Scrubbing: OK and ▶ seek there and play, ⏸ seeks and stays paused, Back undoes; another key seeks and plays,
        // then does what it does
        if self.scrub.active() {
            match key {
                Key::Left | Key::Right => {}
                Key::Back => {
                    self.cancel_scrub(ctx);
                    return true;
                }
                Key::Ok | Key::Play | Key::Pause => {
                    self.commit_scrub(ctx, key != Key::Pause);
                    return true;
                }
                _ => self.commit_scrub(ctx, true),
            }
        }
        if self.menu.is_open() {
            return match self.menu.key(key) {
                PmKey::Pick(id) => {
                    if self.pick(ctx, id) {
                        self.menu.close();
                    }
                    self.show_osd(ctx, false);
                    true
                }
                PmKey::Closed | PmKey::Used => true,
                PmKey::Unused => false,
            };
        }
        match self.shelf.key(ctx, key) {
            ShelfKey::Play(item) => {
                self.switch_to(ctx, item);
                return true;
            }
            ShelfKey::Used | ShelfKey::Closed => {
                self.show_osd(ctx, false);
                return true;
            }
            // Closed, or a key that is the player's (▶/⏸, Blue)
            ShelfKey::Unused => {}
        }
        let st = ctx.live.status.clone();
        match key {
            Key::Ok => {
                if !self.problem.is_empty() {
                    self.retry_now(ctx);
                } else if self.countdown.active() {
                    self.play_next(ctx);
                } else if self.suggesting {
                    if let Some(s) = self.suggestion.clone() {
                        self.leave_for(ctx, s);
                    }
                } else if let Some(offer) = self.skip {
                    self.skip_segment(ctx, offer);
                } else if is_paused(&st) || st.ended {
                    ctx.media(Cmd::Resume);
                    self.hide_end_card();
                    self.show_osd(ctx, false);
                } else {
                    ctx.media(Cmd::Pause);
                    let at = self.pos_ms(&st);
                    self.report(ctx, at, false);
                    self.show_osd(ctx, false);
                }
                true
            }
            // The remote's ▶ / ⏸: like OK, but each only one way
            Key::Play => {
                if self.problem.is_empty() && (is_paused(&st) || st.ended) {
                    ctx.media(Cmd::Resume);
                    self.hide_end_card();
                }
                self.show_osd(ctx, false);
                true
            }
            Key::Pause => {
                if self.problem.is_empty() && !is_paused(&st) && !st.ended {
                    ctx.media(Cmd::Pause);
                    let at = self.pos_ms(&st);
                    self.report(ctx, at, false);
                }
                self.show_osd(ctx, false);
                true
            }
            Key::Left | Key::Right => {
                self.seek_key(ctx, if key == Key::Left { -1 } else { 1 });
                true
            }
            Key::Up => {
                // With the bar showing, an episode raises its season's shelf; a film: Up again while the bar shows on
                // request opens the menu, like Down
                if self.shelf.has_episodes() && self.osd.shown() && self.problem.is_empty() {
                    self.open_shelf(ctx);
                } else if self.osd.asked() {
                    self.open_menu(ctx);
                } else {
                    self.show_osd(ctx, true);
                }
                true
            }
            Key::Blue => {
                self.show_osd(ctx, true);
                true
            }
            Key::Down => {
                self.open_menu(ctx);
                true
            }
            // Counting down over the credits while the title plays: Back stops the countdown, the credits play on
            Key::Back if self.countdown.active() && !st.ended => {
                self.hide_end_card();
                self.show_osd(ctx, false);
                true
            }
            // Back: the shell pops this screen (hide() stops the media)
            _ => false,
        }
    }

    fn transparent(&self) -> bool {
        true
    }

    fn left_by_back(&mut self) {
        self.back_pressed = true;
    }

    /// OK after a failure that a retry may cure
    fn retry(&mut self, ctx: &mut Ctx) -> bool {
        self.tick_clock(ctx);
        self.retry_now(ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::playback::HttpError;

    #[test]
    fn status_counts_once_the_load_runs() {
        let mut g = Gate::default();
        // Nothing sent yet
        assert!(!g.armed(0, "indlæser", true));
        g.sent(1000);
        // The previous title's ended status: not believed
        assert!(!g.armed(1010, "slut", true));
        assert!(!g.armed(1200, "spiller", true));
        // The media thread picked the load up
        assert!(g.armed(1250, "indlæser", true));
        assert!(g.armed(1300, "slut", true));
        // Missed it (a fast load): believed after the wait, if it is a VOD status
        g.sent(5000);
        assert!(!g.armed(6499, "spiller", true));
        assert!(!g.armed(7000, "spiller", false));
        assert!(g.armed(7000, "spiller", true));
        // A new send disarms
        g.sent(8000);
        assert!(!g.armed(8001, "slut", true));
    }

    #[test]
    fn a_press_before_dr_answered_moves_the_resume_position() {
        let saved = Watched { position: 600.0, is_fully_watched: false };
        let mut s = Start::default();
        assert!(s.plan(Some(&saved), 3000.0).is_some());
        assert_eq!(s.at_s, 600.0);
        // Right, then DR's answer: 10 s on, and no toast about the old place
        s.moved(610.0);
        assert_eq!((s.plan(Some(&saved), 3000.0), s.at_s), (None, 610.0));
        // Also when it is tried again
        assert_eq!(s.from, Some(610.0));
        // Close to the start or the end it is taken as it is too
        s.moved(5.0);
        assert_eq!((s.plan(Some(&saved), 3000.0), s.at_s), (None, 5.0));
    }

    #[test]
    fn position_is_carried_on_between_reports() {
        let mut c = PositionClock::default();
        c.update(0, 1000, true);
        assert_eq!(c.at(0, true, 60_000), 1000);
        assert_eq!(c.at(500, true, 60_000), 1500);
        // Reports stopped: no further than two seconds on
        assert_eq!(c.at(5000, true, 60_000), 3000);
        // A new report takes over, whatever the clock had said
        c.update(1000, 2100, true);
        assert_eq!(c.at(1200, true, 60_000), 2300);
        c.update(1300, 2100, true);
        assert_eq!(c.at(1400, true, 60_000), 2500);
        // Never past the end
        assert_eq!(c.at(1400, true, 2400), 2400);
        // Paused: where it is
        assert_eq!(c.at(1400, false, 60_000), 2100);
        // Playing again after a pause: counted from now, not from the last report
        c.update(9000, 2100, false);
        c.update(10_000, 2100, true);
        assert_eq!(c.at(10_000, true, 60_000), 2100);
        assert_eq!(c.at(10_250, true, 60_000), 2350);
    }

    #[test]
    fn the_start_line_counts_from_the_key_press() {
        // Pressed 30 ms before begin; the load command went 400 ms after begin; the media server's picture came
        // 1500 ms after the command
        let marks = StartMarks { lead_ms: 30, begun_ms: 1000, command_ms: Some(1400), prepared: false };
        let t = marks.times(2900, Some(1500), Some(80), Some(900));
        assert_eq!((t.fetch, t.ok_to_picture()), (430, 1930));
        assert_eq!(
            crate::starttiming::start_line("Testprogram", &t),
            "start: Testprogram ok->picture 1930 ms (cold, fetch 430 ms, load 80 ms, loadCompleted 900 ms)"
        );
        let t = StartMarks { prepared: true, ..marks }.times(2900, Some(1500), Some(80), Some(900));
        assert!(crate::starttiming::start_line("Testprogram", &t).contains("(prepared, fetch 430 ms,"));
        // No picture time from the media server: the view's clock stands in
        let t = marks.times(2900, None, None, None);
        assert_eq!((t.picture_after_command, t.load, t.load_completed), (1500, None, None));
        // Never sent: all of it is fetching
        assert_eq!(StartMarks { lead_ms: 0, begun_ms: 5, command_ms: None, prepared: false }.times(5, None, None, None).fetch, 0);
    }

    #[test]
    fn a_frozen_picture_reloads_once_then_fails() {
        let mut s = StallWatch::default();
        // Moving: nothing
        assert_eq!(s.check(0, 1000, true), Stall::None);
        assert_eq!(s.check(5000, 6000, true), Stall::None);
        // Standing still since 5 s: 9.999 s is not yet
        assert_eq!(s.check(14_999, 6000, true), Stall::None);
        assert_eq!(s.check(15_000, 6000, true), Stall::Reload);
        // The reload runs, then freezes again within a minute: fails
        assert_eq!(s.check(20_000, 6000, true), Stall::None);
        assert_eq!(s.check(25_000, 6000, true), Stall::Fail);
        // Later than a minute after the reload: a reload again
        let mut s = StallWatch::default();
        assert_eq!(s.check(0, 500, true), Stall::None);
        assert_eq!(s.check(10_000, 500, true), Stall::Reload);
        assert_eq!(s.check(80_000, 700, true), Stall::None);
        assert_eq!(s.check(90_000, 700, true), Stall::Reload);
    }

    #[test]
    fn a_paused_or_loading_picture_is_not_a_stall() {
        let mut s = StallWatch::default();
        for t in (0..60_000).step_by(1000) {
            assert_eq!(s.check(t, 1234, false), Stall::None);
        }
        // Back to playing: the clock runs from the last time it was not watching (59 s)
        assert_eq!(s.check(60_000, 1234, true), Stall::None);
        assert_eq!(s.check(68_999, 1234, true), Stall::None);
        assert_eq!(s.check(69_000, 1234, true), Stall::Reload);
        // A seek restarts the clock
        s.restart(80_000);
        assert_eq!(s.check(85_000, 1234, true), Stall::None);
    }

    #[test]
    fn next_episode_countdown_runs_ten_seconds() {
        let mut c = Countdown::default();
        assert_eq!(c.tick(0), Count::None);
        c.start(0);
        assert!(c.active());
        assert_eq!(c.left, Some(10));
        assert_eq!(c.tick(999), Count::None);
        assert_eq!(c.tick(1000), Count::Show(9));
        assert_eq!(c.tick(1500), Count::None);
        for (k, t) in (2..=9).zip((2000..).step_by(1000)) {
            assert_eq!(c.tick(t), Count::Show(10 - k));
        }
        assert_eq!(c.left, Some(1));
        // After ten seconds it plays, once
        assert_eq!(c.tick(10_000), Count::Play);
        assert!(!c.active());
        assert_eq!(c.tick(11_000), Count::None);
        // Stopped (a seek, Back into the title): nothing more
        c.start(20_000);
        c.stop();
        assert_eq!(c.tick(30_000), Count::None);
    }

    #[test]
    fn start_position_follows_the_resume_rules() {
        let saved = Watched { position: 600.0, is_fully_watched: false };
        let p = plan_start(Some(&saved), 3000.0, None, false);
        assert_eq!(p.from_s, 600.0);
        assert_eq!(p.toast.as_deref(), Some("Fortsætter fra 10:00. Start forfra findes i menuen (ned)."));
        // Near the start or the end: from the start, no toast
        let near = Watched { position: 20.0, is_fully_watched: false };
        assert_eq!(plan_start(Some(&near), 3000.0, None, false), StartPlan { from_s: 0.0, toast: None });
        let end = Watched { position: 2950.0, is_fully_watched: false };
        assert_eq!(plan_start(Some(&end), 3000.0, None, false).from_s, 0.0);
        // Watched, or nothing saved
        assert_eq!(plan_start(Some(&Watched { position: 900.0, is_fully_watched: true }), 3000.0, None, false).from_s, 0.0);
        assert_eq!(plan_start(None, 3000.0, None, false).from_s, 0.0);
        // A position asked for (the next season's first episode from 0) is still held to the rules; a retry is exact
        assert_eq!(plan_start(Some(&saved), 3000.0, Some(0.0), false).from_s, 0.0);
        assert_eq!(plan_start(None, 3000.0, Some(12.0), true), StartPlan { from_s: 12.0, toast: None });
        assert_eq!(plan_start(None, 3000.0, Some(1500.0), true).toast, None);
        // Unknown length: only the start rule
        assert_eq!(plan_start(Some(&saved), 0.0, None, false).from_s, 600.0);
    }

    #[test]
    fn the_next_episode_is_the_one_after_in_the_list() {
        let list: Vec<Item> = ["a", "b", "c"].iter().map(|id| Item { id: id.to_string(), kind: "episode".into(), ..Default::default() }).collect();
        assert_eq!(playlist_next(&list, "a").unwrap().id, "b");
        assert_eq!(playlist_next(&list, "b").unwrap().id, "c");
        assert!(playlist_next(&list, "c").is_none());
        assert!(playlist_next(&list, "x").is_none());
        assert!(playlist_next(&[], "a").is_none());
    }

    #[test]
    fn a_pause_asked_while_loading_counts_as_paused() {
        let st = |state: &str, paused: bool| Status { state: state.into(), paused, ..Default::default() };
        assert!(is_paused(&st("pause", false)) && is_paused(&st("spiller", true)));
        assert!(!is_paused(&st("spiller", false)) && !is_paused(&st("indlæser", false)));
    }

    #[test]
    fn keys_line_texts_are_the_web_apps() {
        let base = KeysState { problem: None, counting: false, suggesting: false, ended: false, skip: false, paused: false, episodes: false, shelf: false };
        assert_eq!(keys_line(&base), "OK: pause  ·  venstre/højre: spol  ·  ned: menu");
        assert_eq!(keys_line(&KeysState { paused: true, ..base }), "Pause  ·  OK: afspil  ·  ned: menu");
        assert_eq!(keys_line(&KeysState { ended: true, ..base }), "Slut  ·  OK: se igen  ·  Back: tilbage");
        assert_eq!(keys_line(&KeysState { counting: true, ..base }), "OK: afspil nu  ·  Back: stop");
        assert_eq!(keys_line(&KeysState { suggesting: true, ..base }), "OK: se mere  ·  Back: tilbage");
        assert_eq!(keys_line(&KeysState { problem: Some(true), ..base }), "OK: prøv igen  ·  Back: tilbage");
        assert_eq!(keys_line(&KeysState { problem: Some(false), paused: true, ..base }), "Back: tilbage");
        // An episode: Up raises the shelf
        assert_eq!(keys_line(&KeysState { episodes: true, ..base }), "OK: pause  ·  venstre/højre: spol  ·  op: afsnit  ·  ned: menu");
        assert_eq!(keys_line(&KeysState { episodes: true, paused: true, ..base }), "Pause  ·  OK: afspil  ·  op: afsnit  ·  ned: menu");
        // The end card's keys win over the shelf hint
        assert_eq!(keys_line(&KeysState { episodes: true, counting: true, ..base }), "OK: afspil nu  ·  Back: stop");
        assert_eq!(keys_line(&KeysState { shelf: true, paused: true, ..base }), "OK: afspil  ·  venstre/højre: afsnit  ·  ned: luk");
        // The skip button shows: OK skips, paused or not
        assert_eq!(keys_line(&KeysState { skip: true, ..base }), "OK: spring over  ·  venstre/højre: spol  ·  ned: menu");
        assert_eq!(keys_line(&KeysState { skip: true, paused: true, episodes: true, ..base }), "OK: spring over  ·  venstre/højre: spol  ·  op: afsnit  ·  ned: menu");
        assert_eq!(keys_line(&KeysState { skip: true, counting: true, ..base }), "OK: afspil nu  ·  Back: stop");
    }

    #[test]
    fn the_skip_button_sits_over_the_bar_or_near_the_bottom() {
        let l = osd::layout(0, false);
        let over = skip_button_y(Some(l.head_y));
        assert!(over + BUTTON_H < l.head_y && over > l.top, "in the bar's shade, over its label");
        assert_eq!(skip_button_y(None) + BUTTON_H, H - osd::PAD_BOTTOM);
    }

    #[test]
    fn the_bar_stays_for_what_needs_it() {
        assert!(!bar_stays(false, false, false, false, false, false, false));
        for k in 0..7 {
            let f = |i: usize| i == k;
            assert!(bar_stays(f(0), f(1), f(2), f(3), f(4), f(5), f(6)), "flag {k}");
        }
    }

    /// Streams and playlists from a map of address to text
    struct Fake(HashMap<String, String>);

    impl Http for Fake {
        fn get(&self, url: &str, _bearer: Option<&str>) -> Result<String, HttpError> {
            self.0.get(url).cloned().ok_or(HttpError { status: 404, message: format!("{url}: 404") })
        }

        fn send(&self, _method: &str, _url: &str, _bearer: Option<&str>) -> Result<(), HttpError> {
            Ok(())
        }
    }

    const MASTER: &str = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Dansk\",DEFAULT=YES,URI=\"audio.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=700000,RESOLUTION=640x360,AUDIO=\"a\"\nlow.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,AUDIO=\"a\"\nhigh.m3u8\n";

    fn hls(url: &str) -> Stream {
        Stream { url: url.into(), kind: StreamKind::Hls, encrypted: false }
    }

    #[test]
    fn drm_gives_the_only_dr_message_and_aes_plays() {
        let media = |key: &str| format!("#EXTM3U\n#EXT-X-KEY:METHOD={key},URI=\"k\"\n#EXTINF:6,\ns.m4s\n");
        let site = |video_key: &str| {
            Fake(HashMap::from([
                ("https://h/m.m3u8".to_string(), MASTER.to_string()),
                ("https://h/high.m3u8".to_string(), media(video_key)),
                ("https://h/audio.m3u8".to_string(), "#EXTM3U\n#EXTINF:6,\na.m4s\n".to_string()),
            ]))
        };
        // AES-128 goes through the local decrypting proxy (127.0.0.1, `.m3u8` so the media server loads it as HLS)
        let Prepared::Play(proxied) = prepare_stream(&site("AES-128"), &hls("https://h/m.m3u8"), 1080) else { panic!("AES-128 plays") };
        assert!(proxied.starts_with("http://127.0.0.1:") && proxied.contains("/p.m3u8?u=https%3A%2F%2Fh%2Fm.m3u8"), "{proxied}");
        assert_eq!(prepare_stream(&site("NONE"), &hls("https://h/m.m3u8"), 1080), Prepared::Play("https://h/m.m3u8".into()));
        assert_eq!(prepare_stream(&site("SAMPLE-AES"), &hls("https://h/m.m3u8"), 1080), Prepared::Failed(Failure::only_dr()));
        // The message is DR's, exactly
        assert_eq!(Failure::only_dr().message, "Denne titel kan kun ses i DR's egen app.");
        // A lookup that fails is left to the media server (it reports its own error)
        assert_eq!(prepare_stream(&Fake(HashMap::new()), &hls("https://h/m.m3u8"), 1080), Prepared::Play("https://h/m.m3u8".into()));
    }

    #[test]
    fn a_prepared_start_spares_the_playlist_check() {
        // The playlists were checked when the focus rested on the tile: the start asks no one (an empty site)
        let none = Fake(HashMap::new());
        let store = crate::prefetch::prepared();
        let crate::prefetch::Begin::Go(t) = store.begin("player-test", None) else { panic!("prepared") };
        let drm = "https://h/prepared-drm.m3u8";
        assert!(store.finish(t, Some((drm.into(), 1080, Err(Failure::only_dr())))));
        assert!(store.ready("player-test"));
        assert_eq!(prepare_stream(&none, &hls(drm), 1080), Prepared::Failed(Failure::only_dr()));
        // Another quality was not checked: left to the media server as ever
        assert_eq!(prepare_stream(&none, &hls(drm), 720), Prepared::Play(drm.into()));
        let ok = "https://h/prepared-ok.m3u8";
        let crate::prefetch::Begin::Go(t) = store.begin("player-test-2", None) else { panic!("prepared") };
        assert!(store.finish(t, Some((ok.into(), 1080, Ok(Encryption::None)))));
        assert_eq!(prepare_stream(&none, &hls(ok), 1080), Prepared::Play(ok.into()));
        // A newer title replaced the first
        assert!(!store.ready("player-test"));
        assert_eq!(prepare_stream(&none, &hls(drm), 1080), Prepared::Play(drm.into()));
    }

    #[test]
    fn mp4_as_it_is_and_the_archive_by_quality() {
        let mp4 = Stream { url: "https://h/x.mp4".into(), kind: StreamKind::Mp4, encrypted: false };
        assert_eq!(prepare_stream(&Fake(HashMap::new()), &mp4, 1080), Prepared::Play("https://h/x.mp4".into()));
        let ts = Stream { url: "https://h/live/m.m3u8".into(), kind: StreamKind::Ts, encrypted: false };
        let site = Fake(HashMap::from([("https://h/live/m.m3u8".to_string(), MASTER.to_string())]));
        assert_eq!(prepare_stream(&site, &ts, 1080), Prepared::Play("https://h/live/high.m3u8".into()));
        assert_eq!(prepare_stream(&site, &ts, 540), Prepared::Play("https://h/live/low.m3u8".into()));
        // No master to read: the address itself
        assert_eq!(prepare_stream(&Fake(HashMap::new()), &ts, 1080), Prepared::Play("https://h/live/m.m3u8".into()));
    }

    /// A real episode from DR's front page, resolved as the player does, logged out (network): cargo test --release
    /// -- --ignored. The new backend has no playback without a login, so the lookup says "Log ind for at afspille"
    /// without asking DR; the page, its episodes and what comes next are read anonymously (`sub=Anonymous2`).
    #[test]
    #[ignore]
    fn live_episode_resolves_to_a_playable_stream() {
        use crate::net::Net;
        let net = Net::new();
        let front = catalog::get_page(&net, "/").unwrap();
        let ep = front.rows.iter().flat_map(|r| r.items.iter()).find(|i| i.kind == "episode" && !i.path.is_empty()).expect("an episode").clone();
        let page = catalog::get_page(&net, &ep.path).unwrap();
        let item = page.item.expect("detail item");
        println!("{} ({}, {}): {} episodes, {} seasons, {} rows", item.title, item.kind, item.id, page.episodes.len(), page.seasons.len(), page.rows.len());
        assert!(!page.episodes.is_empty());
        assert!(item.id.len() == 36 && item.id.matches('-').count() == 4, "a UUID: {}", item.id);
        let err = playstate::playback_cache().get(&net, &crate::api::playback::NoLogin, &item.id).unwrap_err();
        assert_eq!(Failure::of_fetch(&err.message).message, crate::api::auth::text::LOGIN_TO_PLAY);
        println!("next: {:?}", catalog::get_next(&net, &item.id).map(|n| n.map(|n| n.title)));
        // DR's related list wants a login on the new backend (401 logged out)
        println!("related: {:?}", catalog::get_related(&net, &item.id).map(|r| r.len()));
    }
}
