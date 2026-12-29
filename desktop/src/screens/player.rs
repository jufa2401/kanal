//! The on-demand player (src/dr/player/vod-player.ts, the TV's views/player.rs) on the OS's player: the title plays
//! under the window, GPUI draws the bar, the menu, DR's WebVTT subtitles and the end card over it.
//!
//! The flow is the TV's: `begin` fetches the title's streams (a worker), `choose` picks the version for the user's
//! wishes, a worker checks the stream (an HLS master that is DRM, not AES-128, is "only in DR's app"), then it
//! loads at the resume position. A stream that fails makes way for the next one (HLS, MP4, archive); none left:
//! "Programmet kan ikke afspilles lige nu". The position goes to the resume store every 30 s, on pause and on
//! leaving (and to DR with a login); at the end the next episode counts down from 10, or DR's suggestion shows.
//! DR's time codes (`kanal_core::skip`): in the summary or the intro a "Spring resumé over" / "Spring intro over" button
//! shows bottom right for its first ten seconds (and again while the bar shows); a click, Enter while it shows or S
//! skips to the segment's end. When the end credits begin the next episode counts down already (Esc stops it and the
//! credits play on).
//! Not ported: the TV's stall watch and hold-paused-after-Back (AVPlayer buffers and recovers on its own).
//!
//! Keys: Space/Enter pause and play, Left/Right scrub (`scrub.rs`, native/docs/scrubbing.md: the picture holds, the
//! target moves in growing steps with its keyframe over the bar, one seek and play when the presses rest or on
//! Space/Enter, Esc undoes), Up the bar with the description, Down the menu, Esc/Backspace back. Mouse: moving shows
//! the bar, a click pauses, hovering the bar shows the keyframe at the pointer, a click or drag on it seeks on release.
//!
//! Where it is in its series (native/docs/series-nav.md): an episode's own page is fetched (its season, the series'
//! seasons), so the line over the title says "Testserie  ·  Sæson 2  ·  Afsnit 3 af 8", the end card names a new season,
//! and Up with the bar showing (or the bar's Afsnit button, the menu's Alle afsnit) raises the episodes shelf
//! (`shelf.rs`).

use std::collections::HashMap;
use std::rc::Rc;

use kanal_core::api::catalog::{self, Item, Page};
use kanal_core::api::playback::{self, Access, Encryption, Failure, Http, Playback, Stream, StreamKind, Subtitles, check_hls, choose, streams, subtitle_file, ts_variant, version_for};
use kanal_core::jobs::Pending;
use kanal_core::playstate;
use kanal_core::series;
use kanal_core::skip::{self, Offer, SkipWatch};
use kanal_core::subtitles::SubtitleTrack;
use kanal_core::vod::{self, Reporter, Watched};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::shelf::{self, Shelf, ShelfKey};
use super::{Action, Env, Screen};
use crate::nav::Key;
use crate::media::{NowPlaying, Remote};
use crate::player::{PlayState, Seek, VideoRect};
use crate::screens::scrub::{BarMouse, DeskScrub, PointerSeek};
use crate::theme;
use crate::ui::{self, Ui};

/// Room over the bar for the scrub card (its picture, its time) while the title makes way
const CARD_ROOM: f32 = crate::screens::scrub::CARD_H + 60.0;
/// The bar hides after this long without a key or a mouse move
const OSD_MS: u64 = 5000;
/// A failed or not-yet-ready player state is believed only this long after a load (AVPlayer reports the last
/// item's state for a moment)
const GATE_MS: u64 = 800;

// ---- pure bookkeeping (as the TV's)

#[derive(Debug, PartialEq)]
pub enum Count {
    None,
    Show(u32),
    Play,
}

/// The end card's countdown to the next episode: 10, 9 ... 1, then it plays
#[derive(Debug, Default)]
pub struct Countdown {
    pub left: Option<u32>,
    next_at: u64,
}

impl Countdown {
    pub fn start(&mut self, now: u64) {
        self.left = Some(vod::NEXT_COUNTDOWN_S);
        self.next_at = now + 1000;
    }
    pub fn active(&self) -> bool {
        self.left.is_some()
    }
    pub fn stop(&mut self) {
        self.left = None;
    }
    pub fn tick(&mut self, now: u64) -> Count {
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
pub struct StartPlan {
    pub from_s: f64,
    pub toast: Option<String>,
}

pub fn plan_start(saved: Option<&Watched>, duration_s: f64, explicit: Option<f64>, again: bool) -> StartPlan {
    let position = explicit.unwrap_or_else(|| vod::watched_position(saved));
    let from_s = if again { position } else { vod::start_from(position, duration_s) };
    StartPlan { from_s, toast: (from_s > 0.0 && !again).then(|| vod::resume_toast(from_s)) }
}

/// The item after `id` in the list (an episode's season)
pub fn playlist_next(list: &[Item], id: &str) -> Option<Item> {
    let i = list.iter().position(|it| it.id == id)?;
    list.get(i + 1).cloned()
}

/// The item before `id` in the list (an episode's season)
pub fn playlist_prev(list: &[Item], id: &str) -> Option<Item> {
    let i = list.iter().position(|it| it.id == id)?;
    list.get(i.checked_sub(1)?).cloned()
}

/// What the keys line under the bar says (vod-player.ts keysLine, in desktop keys). `episodes`: an episode of a season
/// (Up raises the shelf); `shelf`: the shelf is open.
#[allow(clippy::too_many_arguments)]
pub fn keys_line(problem: Option<bool>, counting: bool, suggesting: bool, ended: bool, paused: bool, episodes: bool, shelf: bool) -> &'static str {
    if shelf {
        return "Enter: afspil  ·  venstre/højre: afsnit  ·  ned: luk";
    }
    if let Some(retryable) = problem {
        if retryable { "Enter: prøv igen  ·  Esc: tilbage" } else { "Esc: tilbage" }
    } else if counting {
        "Enter: afspil nu  ·  Esc: stop"
    } else if suggesting {
        "Enter: se mere  ·  Esc: tilbage"
    } else if ended {
        "Slut  ·  Enter: se igen  ·  Esc: tilbage"
    } else if paused {
        if episodes { "Pause  ·  Mellemrum: afspil  ·  op: afsnit  ·  ned: menu" } else { "Pause  ·  Mellemrum: afspil  ·  ned: menu" }
    } else if episodes {
        "Mellemrum: pause  ·  venstre/højre: spol  ·  op: afsnit  ·  ned: menu  ·  F: fuld skærm  ·  M: lyd"
    } else {
        "Mellemrum: pause  ·  venstre/højre: spol  ·  ned: menu  ·  F: fuld skærm  ·  M: lyd"
    }
}

/// What a stream needs done before it plays
#[derive(Debug, Clone, PartialEq)]
enum Prepared {
    Play(String),
    Failed(Failure),
}

/// The checks before a stream plays (blocks: a worker runs it). An HLS master whose encryption is not AES-128 is DRM
/// (`Failure::only_dr`); AES-128 plays from the address the OS's player needs (`player::aes128_url`: as it is for
/// AVPlayer, through core's decrypting proxy for GStreamer). The live archive: the variant for the quality. An MP4 as
/// it is.
fn prepare_stream(http: &dyn Http, stream: &Stream, max_height: u32) -> Prepared {
    match stream.kind {
        StreamKind::Hls => match check_hls(http, &stream.url, max_height) {
            Err(f) if !f.retryable => Prepared::Failed(f),
            Ok(Encryption::Aes128) => Prepared::Play(crate::player::aes128_url(&stream.url)),
            _ => Prepared::Play(stream.url.clone()),
        },
        StreamKind::Mp4 => Prepared::Play(stream.url.clone()),
        StreamKind::Ts => {
            let variant = http.get(&stream.url, None).ok().and_then(|text| ts_variant(&text, &stream.url, max_height));
            Prepared::Play(variant.map(|v| v.url).unwrap_or_else(|| stream.url.clone()))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum MenuId {
    Heading,
    Subtitles(Subtitles),
    Access(Access),
    Restart,
    Next,
    /// The episodes shelf
    Episodes,
    Page,
}

struct MenuLine {
    label: String,
    id: MenuId,
    checked: bool,
}

#[derive(Default)]
struct Menu {
    lines: Vec<MenuLine>,
    focus: usize,
}

impl Menu {
    fn pickable(&self, i: usize) -> bool {
        self.lines.get(i).is_some_and(|l| l.id != MenuId::Heading)
    }

    fn step(&mut self, delta: i32) {
        let mut i = self.focus as i32;
        loop {
            i += delta;
            if i < 0 || i as usize >= self.lines.len() {
                return;
            }
            if self.pickable(i as usize) {
                self.focus = i as usize;
                return;
            }
        }
    }
}

// Click targets: row 0 the picture, row 1 the menu's lines, row 2 the top buttons, row 3 the end card (4 and 5: the
// shelf's), row 6 the question about Cisco's OpenH264 (`crate::codec`), row 7 the skip button
const HIT_PICTURE: usize = 0;
const HIT_MENU: usize = 1;
const HIT_TOP: usize = 2;
const HIT_CARD: usize = 3;
const HIT_CODEC: usize = 6;
const HIT_SKIP: usize = 7;

pub struct VodScreen {
    item: Item,
    playlist: Vec<Item>,
    start_at: Option<f64>,
    started: bool,
    fetch: Pending<Playback>,
    playback: Option<Playback>,
    access: Access,
    subtitles: Subtitles,
    streams: Vec<Stream>,
    stream_ix: usize,
    prepare: Pending<Prepared>,
    from: Option<f64>,
    again: bool,
    start_at_s: f64,
    /// Paused while a stream was being fetched: it is paused as soon as it is sent
    hold: bool,
    sent: bool,
    sent_at: u64,
    running: bool,
    stood_at: f64,
    track: Option<Rc<SubtitleTrack>>,
    tracks: HashMap<String, Rc<SubtitleTrack>>,
    track_pending: Pending<(String, SubtitleTrack)>,
    sub_text: String,
    osd_until: u64,
    osd_text: bool,
    menu: Option<Menu>,
    scrub: DeskScrub,
    was_paused: bool,
    next: Option<Item>,
    /// The episode before this one in its season (the previous-track key)
    prev: Option<Item>,
    next_pending: Pending<Option<Item>>,
    suggestion: Option<Item>,
    suggest_pending: Pending<Vec<Item>>,
    suggesting: bool,
    countdown: Countdown,
    ended_handled: bool,
    /// The next episode was offered when the end credits began (again only once the picture went back before them)
    credits_offered: bool,
    skip_watch: SkipWatch,
    /// The intro or summary on offer to skip (S skips it; the button and Enter only while `shown`)
    skip: Option<Offer>,
    problem: String,
    retryable: bool,
    reporter: Reporter,
    report_jobs: Vec<Pending<()>>,
    // What shows, for the redraw check
    pos: f64,
    dur: f64,
    paused: bool,
    ended: bool,
    quality: String,
    osd_visible: bool,
    seen: String,
    // Where it is in its series
    /// The playing episode's own page (its season's episodes, the series' seasons); None for a film or until fetched
    season_page: Option<Page>,
    season_pending: Pending<Page>,
    /// "Testserie  ·  Sæson 2  ·  Afsnit 3 af 8" ('' until known: DR's subtitle shows)
    where_line: String,
    shelf: Shelf,
    /// A distribution build's first scrub asks whether to fetch Cisco's OpenH264 for the preview (`crate::codec`)
    codec_ask: bool,
}

impl VodScreen {
    /// item: the programme or episode; playlist: its season's episodes (empty for a film); from: a start position
    /// asked for (None: where it was left)
    pub fn new(item: Item, playlist: Vec<Item>, from: Option<f64>) -> VodScreen {
        VodScreen {
            item,
            playlist,
            start_at: from,
            started: false,
            fetch: Pending::none(),
            playback: None,
            access: Access::Off,
            subtitles: Subtitles::Off,
            streams: Vec::new(),
            stream_ix: 0,
            prepare: Pending::none(),
            from: None,
            again: false,
            start_at_s: 0.0,
            hold: false,
            sent: false,
            sent_at: 0,
            running: false,
            stood_at: 0.0,
            track: None,
            tracks: HashMap::new(),
            track_pending: Pending::none(),
            sub_text: String::new(),
            osd_until: 0,
            osd_text: false,
            menu: None,
            scrub: DeskScrub::default(),
            was_paused: false,
            next: None,
            prev: None,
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
            pos: 0.0,
            dur: 0.0,
            paused: false,
            ended: false,
            quality: String::new(),
            osd_visible: true,
            seen: String::new(),
            season_page: None,
            season_pending: Pending::none(),
            where_line: String::new(),
            shelf: Shelf::default(),
            codec_ask: false,
        }
    }

    // ---- starting

    fn begin(&mut self, env: &mut Env, item: Item, from: Option<f64>, again: bool) {
        if self.sent {
            env.video.stop();
        }
        let id = item.id.clone();
        self.next = playlist_next(&self.playlist, &id);
        self.prev = playlist_prev(&self.playlist, &id);
        self.item = item;
        self.from = from;
        self.again = again;
        self.sent = false;
        self.hold = false;
        self.stood_at = 0.0;
        self.running = false;
        // (Of the title before)
        self.paused = false;
        self.ended = false;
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
        self.scrub.title(None);
        self.menu = None;
        self.shelf.close();
        self.follow_series(env);
        self.reporter.reset();
        self.pos = 0.0;
        self.dur = self.item.duration as f64;
        // (Worked out again when DR has answered: a press meanwhile goes on from here)
        self.start_at_s = self.plan().from_s;
        self.show_osd(env, false);
        eprintln!("kanal: vod {}: {}", self.item.id, self.item.title);
        let fetch_id = id.clone();
        self.fetch = env.jobs.run(move |net| playstate::playback_cache().get(net, &kanal_core::session::LoginSession, &fetch_id).map_err(|e| e.message));
        self.next_pending = env.jobs.run(move |net| catalog::get_next(net, &id));
        // Watched on another device a moment ago: DR's map is asked again (cached a minute) and the newer position kept
        let _ = env.jobs.run(|_| playstate::sync_watched());
    }

    /// Where the new title is in its series: the season known already (the next episode, one picked on the shelf), else
    /// the episode's own page is fetched (`on_season_page`)
    fn follow_series(&mut self, env: &mut Env) {
        let id = self.item.id.clone();
        if self.season_page.as_ref().is_some_and(|p| p.episodes.iter().any(|e| e.id == id)) {
            self.on_season_known();
            self.shelf.set_playing(&id);
            return;
        }
        self.season_page = None;
        self.where_line.clear();
        self.season_pending = Pending::none();
        if self.item.kind == "episode" && !self.item.path.is_empty() {
            let path = self.item.path.clone();
            self.season_pending = env.jobs.run(move |net| catalog::get_page(net, &path));
        }
    }

    fn on_season_page(&mut self, page: Page) {
        // Only the page of what plays (the user may have moved on meanwhile)
        let mine = page.item.as_ref().is_some_and(|i| i.id == self.item.id) || page.episodes.iter().any(|e| e.id == self.item.id);
        if !mine {
            return;
        }
        self.shelf.set_page(&page, &self.item);
        self.season_page = Some(page);
        self.on_season_known();
    }

    /// The line over the title, and the series remembers this episode (the detail page opens on its season)
    fn on_season_known(&mut self) {
        let Some(p) = &self.season_page else { return };
        self.where_line = series::where_line(&p.show_title, series::season_number(&p.seasons, &p.season_id), self.item.episode_number, p.episodes.len());
        let show = if self.item.show_id.is_empty() { p.item.as_ref().map(|i| i.show_id.clone()).unwrap_or_default() } else { self.item.show_id.clone() };
        series::memory().remember(&show, &p.season_id, &self.item.id);
    }

    fn open_shelf(&mut self, env: &mut Env) {
        // Choosing another episode: the countdown to the next one stops
        self.hide_end_card();
        self.menu = None;
        self.shelf.open();
        self.show_osd(env, false);
    }

    /// An episode picked on the shelf: the position of this one is kept, that one starts
    fn switch_to(&mut self, env: &mut Env, item: Item) {
        if self.sent && self.running {
            let at = (self.pos * 1000.0) as u64;
            self.report(env, at, self.ended);
        }
        self.begin(env, item, None, false);
    }

    /// The next episode is the first of another season (the season playing is known)
    fn new_season(&self, next: &Item) -> bool {
        let season = self.season_page.as_ref().map_or(&self.playlist, |p| &p.episodes);
        series::is_new_season(next, season)
    }

    /// Where the title starts: at a place asked for, else where it was left
    fn plan(&self) -> StartPlan {
        plan_start(playstate::resume().get(&self.item.id).as_ref(), self.item.duration as f64, self.from, self.again)
    }

    fn on_playback(&mut self, env: &mut Env, pb: Playback) {
        let choice = match choose(&pb, &playstate::wishes()) {
            Ok(c) => c,
            Err(f) => return self.fail(env, &f.message, f.retryable),
        };
        let plan = self.plan();
        if let Some(t) = plan.toast {
            env.toast(t);
        }
        self.start_at_s = plan.from_s;
        self.access = choice.access;
        self.streams = choice.streams;
        self.stream_ix = 0;
        self.playback = Some(pb);
        self.show_subtitles(env, choice.subtitles);
        self.start_stream(env);
    }

    fn start_stream(&mut self, env: &mut Env) {
        let Some(stream) = self.streams.get(self.stream_ix).cloned() else {
            return self.fail(env, playback::FAIL_PLAY, true);
        };
        let max = playstate::wishes().quality.max_height();
        eprintln!("kanal: vod {}: {:?} {}", self.item.id, stream.kind, stream.url);
        // The scrub preview reads the master's I-frame playlist
        self.scrub.title((stream.kind == StreamKind::Hls).then_some(stream.url.as_str()));
        self.prepare = env.jobs.run(move |net| Ok(prepare_stream(net, &stream, max)));
    }

    fn send_play(&mut self, env: &mut Env, url: String) {
        if let Err(e) = env.video.play(&url, self.start_at_s) {
            return self.fail(env, &e, false);
        }
        if std::mem::take(&mut self.hold)
            && let Some(p) = env.video.p()
        {
            p.pause();
        }
        self.sent = true;
        self.sent_at = env.mono_ms;
        self.running = false;
        self.ended_handled = false;
    }

    fn next_stream_or_fail(&mut self, env: &mut Env, why: Failure) {
        if self.stream_ix + 1 < self.streams.len() {
            self.stream_ix += 1;
            // It failed on the way: the next one goes on from there, not from where the title began
            if self.stood_at > 0.0 {
                self.start_at_s = self.stood_at;
            }
            self.start_stream(env);
        } else {
            self.fail(env, &why.message, why.retryable);
        }
    }

    fn fail(&mut self, env: &mut Env, message: &str, retryable: bool) {
        eprintln!("kanal: vod {}: {message}", self.item.id);
        self.problem = message.to_string();
        self.retryable = retryable;
        self.hold = false;
        self.countdown.stop();
        self.menu = None;
        if let Some(p) = env.video.p() {
            p.pause();
        }
        self.show_osd(env, false);
    }

    fn retry_now(&mut self, env: &mut Env) {
        if self.problem.is_empty() || !self.retryable {
            return;
        }
        let here = if self.stood_at > 0.0 { Some(self.stood_at) } else { self.from };
        let item = self.item.clone();
        self.begin(env, item, here, true);
    }

    fn reload_at(&mut self, env: &mut Env, seconds: f64) {
        self.start_at_s = seconds;
        self.stream_ix = 0;
        self.problem.clear();
        self.retryable = false;
        self.start_stream(env);
    }

    // ---- subtitles

    fn show_subtitles(&mut self, env: &mut Env, choice: Subtitles) {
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
        self.track_pending = env.jobs.run(move |net| playback::load_track(net, &url).map(|t| (url.clone(), t)).map_err(|e| e.message));
    }

    // ---- the bar, the menu

    fn show_osd(&mut self, env: &Env, with_text: bool) {
        self.osd_until = env.mono_ms + OSD_MS;
        self.osd_text = with_text;
    }

    fn stays(&self) -> bool {
        self.paused || self.ended || self.scrub.active() || self.scrub.dragging() || self.countdown.active() || self.suggesting || !self.problem.is_empty() || self.menu.is_some() || self.shelf.open
    }

    fn osd_shown(&self, now: u64) -> bool {
        now < self.osd_until || self.stays()
    }

    fn open_menu(&mut self, env: &mut Env) {
        self.hide_end_card();
        let mut lines = vec![MenuLine { label: "Undertekster".into(), id: MenuId::Heading, checked: false }];
        let sub_options = self.playback.as_ref().map(playback::subtitle_options).unwrap_or_else(|| vec![Subtitles::Off]);
        for c in sub_options {
            lines.push(MenuLine { label: c.label().into(), id: MenuId::Subtitles(c), checked: c == self.subtitles });
        }
        let access_options = self.playback.as_ref().map(playback::access_options).unwrap_or_default();
        if access_options.len() > 1 {
            lines.push(MenuLine { label: "Tilgængelighed".into(), id: MenuId::Heading, checked: false });
            for c in access_options {
                lines.push(MenuLine { label: c.label().into(), id: MenuId::Access(c), checked: c == self.access });
            }
        }
        lines.push(MenuLine { label: "Afspilning".into(), id: MenuId::Heading, checked: false });
        lines.push(MenuLine { label: "Start forfra".into(), id: MenuId::Restart, checked: false });
        if let Some(next) = &self.next {
            lines.push(MenuLine { label: format!("{}: {}", vod::next_label(&next.kind), next.title), id: MenuId::Next, checked: false });
        }
        if self.shelf.has_episodes() {
            lines.push(MenuLine { label: "Alle afsnit".into(), id: MenuId::Episodes, checked: false });
        }
        if !self.item.path.is_empty() {
            lines.push(MenuLine { label: "Gå til programsiden".into(), id: MenuId::Page, checked: false });
        }
        let focus = lines.iter().position(|l| l.checked).or_else(|| lines.iter().position(|l| l.id != MenuId::Heading)).unwrap_or(0);
        self.menu = Some(Menu { lines, focus });
        self.show_osd(env, false);
    }

    /// A menu line picked; true closes the menu (a group's options leave it open, the check mark moves)
    fn pick(&mut self, env: &mut Env, id: MenuId) -> bool {
        match id {
            MenuId::Heading => false,
            MenuId::Subtitles(c) => {
                playstate::change_wishes(|w| w.wish_subtitles(c));
                if c != self.subtitles {
                    self.show_subtitles(env, c);
                }
                let now = self.subtitles;
                if let Some(m) = &mut self.menu {
                    for l in &mut m.lines {
                        if let MenuId::Subtitles(x) = l.id {
                            l.checked = x == now;
                        }
                    }
                }
                false
            }
            MenuId::Access(c) => {
                playstate::change_wishes(|w| w.wish_access(c));
                if c != self.access {
                    self.access = c;
                    if let Some(pb) = &self.playback {
                        self.streams = streams(version_for(pb, c), false);
                    }
                    let at = if self.sent { self.pos } else { self.start_at_s };
                    // Paused by the viewer, it stays paused (`fail` pauses too; a stream on its way has its own `hold`)
                    if !self.loading() {
                        self.hold = self.problem.is_empty() && (self.paused || (self.sent && env.video.state() == PlayState::Paused));
                    }
                    self.reload_at(env, at);
                }
                let now = self.access;
                if let Some(m) = &mut self.menu {
                    for l in &mut m.lines {
                        if let MenuId::Access(x) = l.id {
                            l.checked = x == now;
                        }
                    }
                }
                false
            }
            MenuId::Restart => {
                if !self.problem.is_empty() || !self.running {
                    let item = self.item.clone();
                    self.begin(env, item, Some(0.0), true);
                } else {
                    self.seek_to_s(env, 0.0, Seek::Exact);
                    self.hold = false;
                    if let Some(p) = env.video.p() {
                        p.play();
                    }
                    self.ended_handled = false;
                }
                true
            }
            MenuId::Episodes => {
                self.open_shelf(env);
                true
            }
            MenuId::Next => {
                self.play_next(env);
                true
            }
            MenuId::Page => {
                self.leave_for(env, self.item.clone());
                true
            }
        }
    }

    /// The title's own page, or a suggestion's: this screen goes and the app opens it
    fn leave_for(&mut self, env: &mut Env, item: Item) {
        env.act(Action::Back);
        env.act(Action::OpenPage(item));
    }

    // ---- the end

    fn on_ended(&mut self, env: &mut Env) {
        let end = (self.pos.max(self.dur) * 1000.0) as u64;
        self.report(env, end, true);
        self.menu = None;
        self.shelf.close();
        if self.next.is_some() {
            // (Counting since the credits began: it counts on)
            if !self.countdown.active() {
                self.countdown.start(env.mono_ms);
            }
        } else {
            self.suggesting = self.suggestion.is_some();
        }
        self.show_osd(env, false);
    }

    fn hide_end_card(&mut self) {
        self.countdown.stop();
        self.suggesting = false;
    }

    /// The skip offer and the credits' offer of the next episode, from DR's time codes at the playing position
    fn follow_time_codes(&mut self, env: &mut Env) {
        let now = env.mono_ms;
        let playing_on = self.sent && self.running && self.problem.is_empty() && !self.ended;
        let offer = if playing_on { self.skip_watch.update(self.playback.as_ref(), self.pos, self.dur, self.osd_shown(now)) } else { None };
        // Not over the menu, the shelf, a scrub or the end card
        let busy = self.scrub.active() || self.scrub.dragging() || self.menu.is_some() || self.shelf.open || self.countdown.active() || self.suggesting;
        self.skip = offer.filter(|_| !busy);
        let Some(pb) = self.playback.as_ref().filter(|_| playing_on) else { return };
        if !skip::in_credits(pb, self.pos, self.dur) {
            self.credits_offered = false;
        } else if !self.credits_offered && self.next.is_some() && !busy {
            // The end credits began: the next episode counts down now rather than when the title ends
            self.credits_offered = true;
            self.countdown.start(now);
            self.show_osd(env, false);
        }
    }

    /// The skip button while it shows
    fn skip_shown(&self) -> Option<Offer> {
        self.skip.filter(|o| o.shown)
    }

    /// To the end of the intro or summary, playing
    fn skip_segment(&mut self, env: &mut Env, offer: Offer) {
        eprintln!("kanal: vod {}: {}", self.item.id, offer.label());
        self.skip_watch.skipped();
        self.skip = None;
        self.seek_to_s(env, offer.target, Seek::Exact);
        self.hold = false;
        if self.paused
            && let Some(p) = env.video.p()
        {
            p.play();
        }
    }

    fn render_skip(&self, ui: &mut Ui, bar_shown: bool) -> Option<AnyElement> {
        let offer = self.skip_shown()?;
        // The key that skips, as a key cap after the label
        let cap = div().px(px(6.0)).rounded(px(4.0)).border_1().border_color(theme::black(0.45)).text_size(px(13.0)).text_color(theme::black(0.6)).child("S");
        Some(
            ui.hit("vod-skip", HIT_SKIP, 0)
                .occlude()
                .absolute()
                .right(theme::PAD)
                .bottom(px(if bar_shown { 170.0 } else { 60.0 }))
                .px(px(20.0))
                .h(px(44.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .rounded(px(22.0))
                .bg(theme::white(0.92))
                .text_color(theme::black(1.0))
                .text_size(px(17.0))
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|d| d.bg(theme::white(1.0)))
                .child(offer.label())
                .child(cap)
                .into_any_element(),
        )
    }

    fn play_next(&mut self, env: &mut Env) {
        self.hide_end_card();
        if let Some(next) = self.next.clone() {
            // The position of this one first
            if self.sent && self.running {
                let at = (self.pos * 1000.0) as u64;
                self.report(env, at, self.ended);
            }
            self.begin(env, next, None, false);
        }
    }

    fn play_prev(&mut self, env: &mut Env) {
        self.hide_end_card();
        if let Some(prev) = self.prev.clone() {
            if self.sent && self.running {
                let at = (self.pos * 1000.0) as u64;
                self.report(env, at, self.ended);
            }
            self.begin(env, prev, None, false);
        }
    }

    // ---- remembering where the title stood

    fn report(&mut self, env: &mut Env, position_ms: u64, ended: bool) {
        // A trailer keeps no position: neither here nor at DR (Se videre)
        if !kanal_core::trailer::keeps_position(&self.item) {
            return;
        }
        let duration = self.dur;
        if ended {
            playstate::resume().put(&self.item.id, playstate::watched_after(position_ms as f64 / 1000.0, duration, true));
        }
        if let Some(secs) = self.reporter.report(position_ms) {
            self.save(env, secs, duration, ended);
        }
    }

    fn save(&mut self, env: &mut Env, secs: u64, duration: f64, ended: bool) {
        playstate::resume().put(&self.item.id, playstate::watched_after(secs as f64, duration, ended));
        let id = self.item.id.clone();
        self.report_jobs.push(env.jobs.run(move |net| playstate::report_to_dr(net, &id, secs)));
    }

    // ---- keys and clicks

    /// A stream is being fetched (the first one, or the next after one that failed): it plays when it comes
    fn loading(&self) -> bool {
        self.fetch.waiting() || self.prepare.waiting()
    }

    fn toggle(&mut self, env: &mut Env) {
        if !self.problem.is_empty() {
            self.retry_now(env);
        } else if self.countdown.active() {
            self.play_next(env);
        } else if self.suggesting {
            if let Some(s) = self.suggestion.clone() {
                self.leave_for(env, s);
            }
        } else if self.hold || self.paused || self.ended || (self.sent && env.video.state() == PlayState::Paused) {
            // (Paused before the first picture is not `paused` yet: it goes on as well)
            self.hold = false;
            if self.sent
                && let Some(p) = env.video.p()
            {
                if self.ended {
                    p.seek(0.0, Seek::Exact);
                }
                p.play();
            }
            self.hide_end_card();
            self.show_osd(env, false);
        } else if self.sent || self.loading() {
            self.hold = self.loading();
            if self.sent {
                if let Some(p) = env.video.p() {
                    p.pause();
                }
                let at = (self.pos * 1000.0) as u64;
                self.report(env, at, false);
            }
            self.show_osd(env, false);
        }
    }

    /// Left/Right (native/docs/scrubbing.md): while the picture runs, a scrub: the picture holds, the target moves in
    /// growing steps with its keyframe over the bar, and `commit_scrub` seeks once. Before the picture runs each press
    /// moves the start (or seeks) at once, 10 s.
    fn seek_key(&mut self, env: &mut Env, direction: i32) {
        self.hide_end_card();
        self.show_osd(env, false);
        if !self.running {
            let current = if self.sent { self.pos } else { self.start_at_s };
            self.scrub.keys.press(env.mono_ms, direction, current, self.dur, false);
            let target = self.scrub.keys.commit().map_or(current, |e| e.at);
            return self.seek_to_s(env, target, Seek::Exact);
        }
        let first = !self.scrub.active();
        let playing = !self.paused && !self.ended;
        self.ask_codec();
        self.scrub.press(env.jobs, direction, env.mono_ms, self.pos, self.dur, playing);
        // The picture holds while scrubbing
        if first
            && playing
            && let Some(p) = env.video.p()
        {
            p.pause();
        }
    }

    /// A scrub in a distribution build that has not asked yet: the question about Cisco's OpenH264 shows (until
    /// answered or the player closes)
    fn ask_codec(&mut self) {
        if crate::codec::should_ask() {
            self.codec_ask = true;
        }
    }

    /// The question's answer (the button's column: 0 yes, 1 no)
    fn answer_codec(&mut self, yes: bool) {
        crate::codec::set(yes);
        self.codec_ask = false;
    }

    fn render_codec_question(&self, ui: &mut Ui) -> Option<AnyElement> {
        if !self.codec_ask || !crate::codec::should_ask() {
            return None;
        }
        let (title, text, attribution) = crate::codec::question();
        let button = |ui: &mut Ui, col: usize, label: &'static str, primary: bool| {
            ui.hit(format!("codec-{col}"), HIT_CODEC, col)
                .occlude()
                .px(px(18.0))
                .h(px(36.0))
                .flex()
                .items_center()
                .rounded(px(18.0))
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .bg(if primary { theme::white(0.92) } else { theme::white(0.16) })
                .text_color(if primary { theme::black(1.0) } else { theme::white(1.0) })
                .hover(|d| d.bg(theme::white(0.6)))
                .child(label)
        };
        let yes = button(ui, 0, "Ja, hent", true);
        let no = button(ui, 1, "Nej tak", false);
        Some(
            div()
                .absolute()
                .top(px(90.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("codec-question")
                        .occlude()
                        .w(px(520.0))
                        .p(px(20.0))
                        .rounded(px(14.0))
                        .bg(theme::black(0.85))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(div().text_size(px(20.0)).font_weight(FontWeight::BOLD).child(title))
                        .child(div().text_size(px(15.0)).line_height(px(21.0)).text_color(theme::white(0.8)).child(text))
                        .child(div().flex().gap(px(10.0)).child(yes).child(no))
                        .child(div().text_size(px(13.0)).text_color(theme::white(0.6)).child(attribution)),
                )
                .into_any_element(),
        )
    }

    /// The scrub ends at its target: one exact seek, then it plays (play: false for a pause key, which stays paused)
    fn commit_scrub(&mut self, env: &mut Env, play: bool) {
        let Some(end) = self.scrub.keys.commit() else { return };
        self.scrub.ended();
        self.seek_to_s(env, end.at, Seek::Exact);
        self.hold = !play && self.loading();
        if play && let Some(p) = env.video.p() {
            p.play();
        }
        self.show_osd(env, false);
    }

    /// Esc while scrubbing: no seek; it plays on where it stood if it played
    fn cancel_scrub(&mut self, env: &mut Env) {
        let Some(end) = self.scrub.keys.cancel() else { return };
        self.scrub.ended();
        if end.was_playing && let Some(p) = env.video.p() {
            p.play();
        }
        self.show_osd(env, false);
    }

    /// The media keys' / Control Center's skip buttons
    fn skip(&mut self, env: &mut Env, by: f64) {
        self.hide_end_card();
        self.cancel_scrub(env);
        let current = if self.sent { self.pos } else { self.start_at_s };
        let end = if self.dur > 0.0 { self.dur - 1.0 } else { f64::MAX };
        self.seek_to_s(env, (current + by).min(end).max(0.0), Seek::Exact);
        self.show_osd(env, false);
    }

    fn seek_to_s(&mut self, env: &mut Env, target: f64, how: Seek) {
        eprintln!("kanal: vod {}: seek to {target:.2}s ({how:?})", self.item.id);
        if self.sent {
            let ended = self.ended;
            if let Some(p) = env.video.p() {
                p.seek(target, how);
                if ended {
                    p.play();
                }
            }
            self.pos = target;
            // The stream being fetched takes over from there
            if self.loading() {
                self.start_at_s = target;
                self.stood_at = target;
            }
        } else {
            self.start_at_s = target;
            // The user's choice: it starts exactly there, also once DR has answered or after a retry
            self.from = Some(target);
            self.again = true;
        }
    }

    fn menu_key(&mut self, key: Key, env: &mut Env) {
        let Some(m) = &mut self.menu else { return };
        match key {
            Key::Up => m.step(-1),
            Key::Down => m.step(1),
            Key::Enter | Key::Space => {
                let id = m.lines.get(m.focus).map(|l| l.id);
                if let Some(id) = id
                    && self.pick(env, id)
                {
                    self.menu = None;
                }
            }
            Key::Back | Key::Delete | Key::Left => self.menu = None,
            Key::Right => {}
        }
        self.show_osd(env, false);
    }

    // ---- drawing

    fn render_menu(&self, ui: &mut Ui) -> Option<AnyElement> {
        let m = self.menu.as_ref()?;
        let lines: Vec<AnyElement> = m
            .lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                if l.id == MenuId::Heading {
                    return div().pt(px(12.0)).pb(px(4.0)).px(px(18.0)).text_size(px(14.0)).font_weight(FontWeight::BOLD).text_color(theme::white(0.5)).child(l.label.to_uppercase()).into_any_element();
                }
                let lit = i == m.focus;
                ui.hit(format!("pm-{i}"), HIT_MENU, i)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(18.0))
                    .h(px(38.0))
                    .rounded(px(10.0))
                    .text_size(px(18.0))
                    .when(lit, |d| d.bg(theme::white(1.0)).text_color(theme::black(1.0)))
                    .hover(|d| d.bg(theme::white(0.2)))
                    .child(div().flex_none().w(px(18.0)).child(if l.checked { "✓" } else { "" }))
                    .child(l.label.clone())
                    .into_any_element()
            })
            .collect();
        Some(
            div()
                .id("vod-menu-panel")
                .occlude()
                .absolute()
                .right(theme::PAD)
                .bottom(px(150.0))
                .w(px(380.0))
                .p(px(10.0))
                .rounded(px(18.0))
                .bg(theme::panel())
                .flex()
                .flex_col()
                .children(lines)
                .into_any_element(),
        )
    }

    fn render_end_card(&self, ui: &mut Ui) -> Option<AnyElement> {
        if !(self.countdown.active() || self.suggesting) {
            return None;
        }
        let after = if self.next.is_some() { self.next.as_ref() } else { self.suggestion.as_ref() }?;
        let label = match (self.countdown.left, &self.next) {
            (Some(left), Some(n)) => series::next_line(n, self.new_season(n), Some(left)),
            _ => "Du vil måske også kunne lide".to_string(),
        };
        let (w, h) = (380.0, 214.0);
        let src = if after.images.tile.is_empty() { &after.images.wallpaper } else { &after.images.tile };
        let picture = ui.image(&catalog::image_url(src, (w * 2.0) as i32, (h * 2.0) as i32, None));
        Some(
            ui.hit("endcard", HIT_CARD, 0)
                .occlude()
                .absolute()
                .right(theme::PAD)
                .bottom(px(170.0))
                .w(px(w + 24.0))
                .p(px(12.0))
                .rounded(px(24.0))
                .bg(theme::panel())
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().w(px(w)).h(px(h)).rounded(px(14.0)).overflow_hidden().bg(theme::tile_bg()).when_some(picture, |d, p| d.child(img(p).size_full().object_fit(ObjectFit::Cover))))
                .child(div().px(px(8.0)).text_size(px(16.0)).text_color(theme::white(0.6)).child(label))
                .child(div().px(px(8.0)).pb(px(4.0)).text_size(px(22.0)).font_weight(FontWeight::BOLD).truncate().child(after.title.clone()))
                .into_any_element(),
        )
    }
}

impl Screen for VodScreen {
    fn path(&self) -> Option<&str> {
        None
    }

    fn show(&mut self, env: &mut Env) {
        if !self.started {
            self.started = true;
            let item = self.item.clone();
            self.begin(env, item, self.start_at, false);
        }
    }

    /// Leaving: the position is kept and the video stops
    fn hide(&mut self, env: &mut Env) {
        if self.sent && self.running {
            let at = (self.pos * 1000.0) as u64;
            self.report(env, at, self.ended);
        }
        env.video.stop();
        self.scrub.close();
        self.sent = false;
        self.running = false;
        self.menu = None;
        self.shelf.close();
        self.started = false;
        playstate::player_closed();
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let now = env.mono_ms;
        match self.fetch.poll() {
            Some(Ok(pb)) => self.on_playback(env, pb),
            Some(Err(e)) => {
                eprintln!("kanal: vod {}: videos: {e}", self.item.id);
                let f = playback::Failure::of_fetch(&e);
                self.fail(env, &f.message, f.retryable);
            }
            None => {}
        }
        match self.prepare.poll() {
            Some(Ok(Prepared::Play(url))) => self.send_play(env, url),
            Some(Ok(Prepared::Failed(f))) => self.next_stream_or_fail(env, f),
            Some(Err(e)) => {
                eprintln!("kanal: vod {}: prepare: {e}", self.item.id);
                self.next_stream_or_fail(env, Failure::play());
            }
            None => {}
        }
        if let Some(Ok((url, t))) = self.track_pending.poll() {
            let t = Rc::new(t);
            self.tracks.insert(url.clone(), t.clone());
            if self.playback.as_ref().and_then(|p| subtitle_file(p, self.subtitles)).is_some_and(|f| f.url == url) {
                self.track = Some(t);
            }
        }
        if let Some(r) = self.next_pending.poll() {
            match r {
                Ok(Some(n)) => self.next = Some(n),
                _ => {
                    if self.next.is_none() {
                        let id = self.item.id.clone();
                        self.suggest_pending = env.jobs.run(move |net| catalog::get_related(net, &id));
                    }
                }
            }
        }
        if let Some(Ok(list)) = self.suggest_pending.poll() {
            self.suggestion = list.into_iter().next();
        }
        match self.season_pending.poll() {
            Some(Ok(page)) => self.on_season_page(page),
            Some(Err(e)) => eprintln!("kanal: vod {}: its page: {e}", self.item.id),
            None => {}
        }
        let shelf_changed = self.shelf.update(env.jobs, now);
        self.report_jobs.retain_mut(|p| p.poll().is_none() && p.waiting());

        if self.sent && self.problem.is_empty() {
            let state = env.video.state();
            let gated = now.saturating_sub(self.sent_at) >= GATE_MS;
            if let Some(p) = env.video.position() {
                self.pos = p;
            }
            if let Some(d) = env.video.duration().filter(|d| *d > 0.0) {
                self.dur = d;
            }
            if let Some(stats) = env.video.player.as_ref().map(|p| p.stats()) {
                self.quality = stats.height.map(|h| format!("{h}p")).unwrap_or_default();
            }
            if state == PlayState::Failed && gated {
                // (Not again while the next stream is being prepared: the player still shows the old one's failure)
                if !self.prepare.waiting() {
                    self.next_stream_or_fail(env, Failure::play());
                }
            } else {
                if matches!(state, PlayState::Playing | PlayState::Paused | PlayState::Ended) && !self.running && (self.pos > 0.0 || state == PlayState::Playing) {
                    self.running = true;
                    self.show_osd(env, false);
                }
                if self.pos > 0.0 {
                    self.stood_at = self.pos;
                }
                self.ended = state == PlayState::Ended && gated;
                if self.ended && !self.ended_handled {
                    self.ended_handled = true;
                    self.on_ended(env);
                } else if !self.ended {
                    self.ended_handled = false;
                }
                self.paused = state == PlayState::Paused && self.running;
                if self.paused != self.was_paused {
                    self.was_paused = self.paused;
                    if self.paused {
                        let at = (self.pos * 1000.0) as u64;
                        self.report(env, at, false);
                    }
                    self.show_osd(env, false);
                }
                if self.running && !self.paused && !self.ended
                    && let Some(secs) = self.reporter.tick(now, (self.pos * 1000.0) as u64)
                {
                    let duration = self.dur;
                    self.save(env, secs, duration, false);
                }
            }
        }
        // Presses have rested: the scrub's one seek, then it plays
        if self.scrub.keys.due(now) {
            self.commit_scrub(env, true);
        }
        let scrub_changed = self.scrub.update(env.jobs);
        self.follow_time_codes(env);
        if let Count::Play = self.countdown.tick(now) {
            self.play_next(env);
        }
        // (Not while scrubbing: the card sits over the bar)
        let text = if self.running && !self.scrub.active() { self.track.as_ref().and_then(|t| t.text_at(self.pos)).unwrap_or("").to_string() } else { String::new() };
        self.sub_text = text;
        self.osd_visible = self.osd_shown(now);
        if !self.osd_visible {
            self.scrub.pointer_gone();
        }
        let sig = format!(
            "{}|{}|{}|{}|{:.0}|{:.0}|{}|{}|{}|{:?}|{}|{}|{}|{}|{:?}|{}|{:?}",
            self.shelf.sig(),
            self.where_line,
            self.osd_shown(now),
            self.sub_text,
            self.pos,
            self.dur,
            self.paused,
            self.ended,
            self.running,
            self.countdown.left,
            self.suggesting,
            self.problem,
            self.quality,
            self.menu.as_ref().map(|m| m.focus).unwrap_or(999),
            self.scrub.sig(),
            self.codec_ask && crate::codec::should_ask(),
            self.skip_shown().map(|o| o.label())
        );
        let changed = sig != self.seen || shelf_changed || scrub_changed;
        self.seen = sig;
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        // Scrubbing: Space/Enter seek there and play, Esc/Backspace undo; another key seeks and plays, then does what
        // it does
        if self.scrub.active() {
            match key {
                Key::Left | Key::Right => {}
                Key::Back | Key::Delete => {
                    self.cancel_scrub(env);
                    return true;
                }
                Key::Enter | Key::Space => {
                    self.commit_scrub(env, true);
                    return true;
                }
                _ => self.commit_scrub(env, true),
            }
        }
        if self.menu.is_some() {
            self.menu_key(key, env);
            return true;
        }
        match self.shelf.key(key, env.mono_ms) {
            ShelfKey::Play(item) => {
                self.switch_to(env, item);
                return true;
            }
            ShelfKey::Used | ShelfKey::Closed => {
                self.show_osd(env, false);
                return true;
            }
            ShelfKey::Unused => {}
        }
        match key {
            // The skip button shows: Enter presses it (Space still pauses)
            Key::Enter if let Some(offer) = self.skip_shown() => self.skip_segment(env, offer),
            Key::Enter | Key::Space => self.toggle(env),
            Key::Left => self.seek_key(env, -1),
            Key::Right => self.seek_key(env, 1),
            Key::Up => {
                let shown = self.osd_shown(env.mono_ms);
                // With the bar showing, an episode raises its season's shelf; else the bar (with the description)
                if self.shelf.has_episodes() && shown && self.problem.is_empty() {
                    self.open_shelf(env);
                } else {
                    let with_text = shown || self.shelf.has_episodes();
                    self.show_osd(env, with_text);
                }
            }
            Key::Down => self.open_menu(env),
            // Counting down over the credits while the title plays: Esc stops the countdown, the credits play on
            Key::Back | Key::Delete if self.countdown.active() && !self.ended => {
                self.hide_end_card();
                self.show_osd(env, false);
            }
            // Back: the app pops the screen (hide reports the position)
            Key::Back | Key::Delete => return false,
        }
        true
    }

    /// S: skips the intro or summary, the button showing or not
    fn typed(&mut self, text: &str, env: &mut Env) -> bool {
        if !text.eq_ignore_ascii_case("s") {
            return false;
        }
        let Some(offer) = self.skip else { return false };
        self.skip_segment(env, offer);
        true
    }

    fn click(&mut self, row: usize, col: usize, double: bool, env: &mut Env) {
        match row {
            // The first click of the two paused or played: the second puts that back and toggles the full screen
            HIT_PICTURE if double => {
                if self.menu.is_none() {
                    self.toggle(env);
                }
                env.act(Action::ToggleFullScreen);
            }
            HIT_PICTURE => {
                if self.menu.is_some() {
                    self.menu = None;
                } else {
                    self.toggle(env);
                }
            }
            HIT_MENU => {
                if let Some(m) = &mut self.menu {
                    m.focus = col;
                }
                self.menu_key(Key::Enter, env);
            }
            HIT_TOP if col == 0 => env.act(Action::Back),
            HIT_TOP if col == 1 => {
                if self.menu.is_some() {
                    self.menu = None;
                } else {
                    self.open_menu(env);
                }
            }
            HIT_TOP if col == 3 => env.act(Action::ToggleFullScreen),
            HIT_TOP if col == 4 => env.act(Action::ToggleMute),
            HIT_TOP if col == 2 => {
                if self.shelf.open {
                    self.shelf.close();
                } else {
                    self.open_shelf(env);
                }
            }
            HIT_CARD => self.toggle(env),
            HIT_SKIP => {
                if let Some(offer) = self.skip {
                    self.skip_segment(env, offer);
                }
            }
            HIT_CODEC => self.answer_codec(col == 0),
            shelf::HIT_TABS => self.shelf.click_tab(col, env.mono_ms),
            shelf::HIT_TILES => {
                if let ShelfKey::Play(item) = self.shelf.click_tile(col) {
                    self.switch_to(env, item);
                }
            }
            _ => {}
        }
        self.show_osd(env, false);
    }

    fn hover(&mut self, row: usize, col: usize, _env: &mut Env) -> bool {
        if row == shelf::HIT_TILES && self.shelf.open {
            return self.shelf.hover_tile(col);
        }
        if row == HIT_MENU
            && let Some(m) = &mut self.menu
            && m.focus != col
        {
            m.focus = col;
            return true;
        }
        false
    }

    fn controls_shown(&self, mono_ms: u64) -> bool {
        self.osd_shown(mono_ms)
    }

    fn mouse_moved(&mut self, env: &mut Env) -> bool {
        let was = self.osd_visible;
        self.osd_until = env.mono_ms + OSD_MS;
        self.osd_visible = true;
        !was
    }

    fn bar_mouse(&mut self, ev: BarMouse, env: &mut Env) -> bool {
        if matches!(ev, BarMouse::Down(_)) {
            // A press on the bar ends a keys' scrub where it is (the drag decides the place)
            self.commit_scrub(env, true);
        }
        if matches!(ev, BarMouse::Move(_) | BarMouse::Down(_)) && self.sent && self.dur > 0.0 {
            self.ask_codec();
        }
        match self.scrub.mouse(env.jobs, ev, if self.sent { self.dur } else { 0.0 }) {
            PointerSeek::To(at) => {
                self.hide_end_card();
                self.seek_to_s(env, at, Seek::Exact);
            }
            PointerSeek::None => {}
        }
        self.show_osd(env, false);
        true
    }

    fn remote(&mut self, cmd: Remote, env: &mut Env) -> bool {
        // Scrubbing: play/toggle seek there and play, pause seeks and stays paused
        if self.scrub.active() && matches!(cmd, Remote::Play | Remote::Pause | Remote::Toggle) {
            self.commit_scrub(env, cmd != Remote::Pause);
            return true;
        }
        // Playing, or loading and about to
        let going = !self.hold && !self.paused && !self.ended && self.problem.is_empty() && if self.sent { env.video.state() != PlayState::Paused } else { self.loading() };
        match cmd {
            Remote::Play if going => {}
            Remote::Pause if !going => {}
            Remote::Pause => {
                // In the credits a pause is no yes to the title on offer, as `toggle` takes it
                self.hide_end_card();
                self.toggle(env);
            }
            Remote::Play | Remote::Toggle => self.toggle(env),
            Remote::SkipForward(s) => self.skip(env, s),
            Remote::SkipBackward(s) => self.skip(env, -s),
            Remote::NextTrack if self.next.is_some() => self.play_next(env),
            Remote::PreviousTrack if self.prev.is_some() => self.play_prev(env),
            Remote::NextTrack | Remote::PreviousTrack => return false,
        }
        self.show_osd(env, false);
        true
    }

    fn now_playing(&self, _live: &crate::screens::Live, _now_ms: i64) -> Option<NowPlaying> {
        if !self.sent || !self.problem.is_empty() {
            return None;
        }
        let images = &self.item.images;
        let src = [&images.tile, &images.wallpaper, &images.poster].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
        Some(NowPlaying {
            title: self.item.title.clone(),
            programme: if self.item.subtitle.is_empty() { "DR".to_string() } else { self.item.subtitle.clone() },
            artwork_url: if src.is_empty() { src } else { catalog::image_url(&src, 640, 360, Some("jpg")) },
            elapsed: self.pos,
            duration: (self.dur > 0.0).then_some(self.dur),
            playing: self.running && !self.paused && !self.ended,
            live: false,
            can_skip: true,
            has_next: self.next.is_some(),
            has_prev: self.prev.is_some(),
        })
    }

    fn video_rect(&self, vw: f32, vh: f32) -> Option<VideoRect> {
        Some(VideoRect { x: 0.0, y: 0.0, w: vw, h: vh })
    }

    fn full_screen(&self) -> bool {
        true
    }

    fn tick_ms(&self) -> u64 {
        // Subtitles want the position often; a paused or failed title little (a season being fetched for the shelf: often)
        if (self.problem.is_empty() && !self.paused) || self.shelf.busy() { 100 } else { 500 }
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        // No background: the video under the window shows through
        let shown = self.osd_visible || self.stays();
        // (Scrubbing: the time and the fill say where the picture holds; the card over the marker says the target)
        let (time, share) = vod::time_line((self.pos * 1000.0) as u64, (self.dur * 1000.0) as u64);
        let marker = self.scrub.keys.share();
        let line = if self.scrub.active() {
            "Enter: afspil herfra  ·  Esc: fortryd".to_string()
        } else if !self.problem.is_empty() || self.running {
            let keys = keys_line((!self.problem.is_empty()).then_some(self.retryable), self.countdown.active(), self.suggesting, self.ended, self.paused, self.shelf.has_episodes(), self.shelf.open);
            // (The skip button shows only while the title plays on: the line is the playing or paused one)
            if self.skip_shown().is_some() { format!("Enter: spring over  ·  {keys}") } else { keys.to_string() }
        } else {
            "Henter …".to_string()
        };
        let bar_w = ui.vw - 2.0 * theme::PAD_F;
        let picture = ui.hit("picture", HIT_PICTURE, 0).absolute().inset_0();
        let mut root = div().size_full().relative().child(ui.volume_wheel(picture));
        // The shelf covers the lower half: no end card or subtitles under it
        if !self.shelf.open
            && let Some(card) = self.render_end_card(ui)
        {
            root = root.child(card);
        }
        if !self.shelf.open
            && let Some(button) = self.render_skip(ui, shown)
        {
            root = root.child(button);
        }
        if shown {
            let back = ui.hit("vod-back", HIT_TOP, 0).occlude().px(px(16.0)).h(px(36.0)).flex().items_center().rounded(px(18.0)).bg(theme::black(0.5)).text_size(px(16.0)).hover(|d| d.bg(theme::white(0.25))).child("‹ Tilbage");
            let menu = ui.hit("vod-menu", HIT_TOP, 1).occlude().px(px(16.0)).h(px(36.0)).flex().items_center().rounded(px(18.0)).bg(theme::black(0.5)).text_size(px(16.0)).hover(|d| d.bg(theme::white(0.25))).child("Menu");
            let episodes = self.shelf.has_episodes().then(|| {
                ui.hit("vod-episodes", HIT_TOP, 2)
                    .occlude()
                    .px(px(16.0))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .rounded(px(18.0))
                    .bg(if self.shelf.open { theme::white(0.9) } else { theme::black(0.5) })
                    .text_color(if self.shelf.open { theme::black(1.0) } else { theme::white(1.0) })
                    .text_size(px(16.0))
                    .hover(|d| d.bg(theme::white(0.25)))
                    .child("Afsnit")
            });
            let full = ui.full_screen_button("vod-fullscreen", HIT_TOP, 3);
            let sound = ui.volume_control("vod-volume", HIT_TOP, 4);
            let right = div().flex().gap(px(10.0)).children(episodes).child(menu).child(sound).child(full);
            root = root.child(div().absolute().top(px(34.0)).left(theme::PAD).right(theme::PAD).flex().justify_between().child(back).child(right));
            // The pointer on the bar (`scrub.rs`): hover previews, press and drag move the card, release seeks once
            let at = move |x: Pixels| (f32::from(x) - theme::PAD_F) / bar_w;
            let card = self.scrub.render(bar_w, if self.sent { self.dur } else { 0.0 });
            let seek_bar = div()
                .id("seekbar")
                .relative()
                .w(px(bar_w))
                .h(px(24.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, ui.cx.listener(move |app, ev: &MouseDownEvent, _, cx| app.bar_mouse(BarMouse::Down(at(ev.position.x)), cx)))
                .on_mouse_move(ui.cx.listener(move |app, ev: &MouseMoveEvent, _, cx| app.bar_mouse(BarMouse::Move(at(ev.position.x)), cx)))
                .on_mouse_up(MouseButton::Left, ui.cx.listener(move |app, ev: &MouseUpEvent, _, cx| app.bar_mouse(BarMouse::Up(at(ev.position.x)), cx)))
                .on_mouse_up_out(MouseButton::Left, ui.cx.listener(move |app, ev: &MouseUpEvent, _, cx| app.bar_mouse(BarMouse::Up(at(ev.position.x)), cx)))
                .on_hover(ui.cx.listener(move |app, hovered: &bool, _, cx| {
                    if !*hovered {
                        app.bar_mouse(BarMouse::Leave, cx);
                    }
                }))
                .child(ui::bar(share as f32, px(bar_w), px(6.0)))
                .when_some(marker, |d, m| d.child(div().absolute().top(px(4.0)).left(px(m * bar_w - 2.0)).w(px(4.0)).h(px(16.0)).rounded(px(2.0)).bg(theme::white(1.0))))
                .children(card);
            let mut bottom = div().px(theme::PAD).pb(px(28.0)).flex().flex_col().gap(px(10.0));
            // Where it is in its series, else DR's line
            let label = if self.where_line.is_empty() { self.item.subtitle.clone() } else { self.where_line.clone() };
            // While the scrub card shows, the label, title and description make way for it
            let carding = self.scrub.card(if self.sent { self.dur } else { 0.0 }).is_some();
            if carding {
                bottom = bottom.child(div().h(px(CARD_ROOM)));
            } else if !label.is_empty() {
                bottom = bottom.child(div().text_size(px(16.0)).text_color(theme::white(0.65)).child(label));
            }
            if !carding {
                bottom = bottom.child(div().text_size(px(30.0)).font_weight(FontWeight::BOLD).truncate().child(self.item.title.clone()));
            }
            if !carding && self.osd_text && !self.shelf.open && !self.item.description.is_empty() {
                bottom = bottom.child(div().w(px(bar_w.min(900.0))).text_size(px(17.0)).text_color(theme::white(0.85)).line_clamp(4).child(self.item.description.clone()));
            }
            if !self.problem.is_empty() {
                bottom = bottom.child(div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(0xff, 0x8a, 0x80, 1.0)).child(self.problem.clone()));
            }
            bottom = bottom.child(seek_bar).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .text_size(px(16.0))
                    .text_color(theme::white(0.75))
                    .child(time)
                    .when(!self.quality.is_empty(), |d| d.child(div().px(px(6.0)).rounded(px(4.0)).border_1().border_color(theme::white(0.5)).text_size(px(13.0)).child(self.quality.clone())))
                    .child(div().flex_1())
                    .child(line),
            );
            let mut osd = div()
                .id("vod-osd")
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .pt(px(60.0))
                .bg(if self.shelf.open {
                    // The shelf's tabs and tiles over the picture need a darker shade from the top
                    linear_gradient(180.0, linear_color_stop(theme::black(0.0), 0.0), linear_color_stop(theme::black(0.88), 0.3))
                } else {
                    linear_gradient(180.0, linear_color_stop(theme::black(0.0), 0.0), linear_color_stop(theme::black(0.85), 0.5))
                })
                .flex()
                .flex_col();
            if self.shelf.open {
                osd = osd.child(self.shelf.render(ui));
            }
            root = root.child(osd.child(bottom));
        }
        // Subtitles (over the bar's shade): each line on a dark box, raised above the bar while it shows
        // (Not under the scrub card: it sits where the raised subtitles would)
        if !self.sub_text.is_empty() && !self.shelf.open && self.scrub.card(self.dur).is_none() {
            let lines: Vec<AnyElement> = self
                .sub_text
                .lines()
                .map(|l| div().px(px(12.0)).py(px(2.0)).rounded(px(6.0)).bg(theme::black(0.72)).text_size(theme::SUBTITLE).line_height(px(46.0)).font_weight(FontWeight::SEMIBOLD).child(l.to_string()).into_any_element())
                .collect();
            root = root.child(div().absolute().left(px(120.0)).right(px(120.0)).bottom(px(if shown { 170.0 } else { 60.0 })).flex().flex_col().items_center().gap(px(4.0)).children(lines));
        }
        if let Some(q) = self.render_codec_question(ui) {
            root = root.child(q);
        }
        if let Some(m) = self.render_menu(ui) {
            root = root.child(m);
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Count, Countdown, Menu, MenuId, MenuLine, VodScreen, keys_line, plan_start, playlist_next, playlist_prev};
    use crate::media::Remote;
    use crate::nav::Key;
    use crate::player::{PlayState, Player, PlayerEvent, Seek, Stats, VideoRect};
    use crate::screens::scrub::BarMouse;
    use crate::screens::{Env, Live, Screen, Video};
    use kanal_core::api::catalog::Item;
    use kanal_core::api::playback::{Playback, Stream, StreamKind};
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;
    use kanal_core::vod::Watched;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn start_plan_resumes_past_30_s_and_not_near_the_end() {
        let w = Watched { position: 600.0, is_fully_watched: false };
        let p = plan_start(Some(&w), 3000.0, None, false);
        assert_eq!(p.from_s, 600.0);
        assert!(p.toast.unwrap().starts_with("Fortsætter fra 10:00"));
        assert_eq!(plan_start(Some(&Watched { position: 10.0, is_fully_watched: false }), 3000.0, None, false).from_s, 0.0);
        assert_eq!(plan_start(Some(&Watched { position: 2990.0, is_fully_watched: false }), 3000.0, None, false).from_s, 0.0);
        // A retry starts exactly where it stood, without the toast
        assert_eq!(plan_start(None, 3000.0, Some(12.0), true), super::StartPlan { from_s: 12.0, toast: None });
        // Start forfra
        assert_eq!(plan_start(Some(&w), 3000.0, Some(0.0), true).from_s, 0.0);
    }

    #[test]
    fn countdown_runs_ten_seconds_then_plays() {
        let mut c = Countdown::default();
        c.start(0);
        assert_eq!(c.tick(500), Count::None);
        assert_eq!(c.tick(1000), Count::Show(9));
        let mut last = Count::None;
        for s in 2..=10 {
            last = c.tick(s * 1000);
        }
        assert_eq!(last, Count::Play);
        assert!(!c.active());
    }

    #[test]
    fn next_in_the_season_and_key_lines() {
        let list: Vec<Item> = ["a", "b"].iter().map(|id| Item { id: id.to_string(), ..Default::default() }).collect();
        assert_eq!(playlist_next(&list, "a").map(|i| i.id), Some("b".to_string()));
        assert_eq!(playlist_next(&list, "b"), None);
        assert_eq!(playlist_prev(&list, "b").map(|i| i.id), Some("a".to_string()));
        assert_eq!(playlist_prev(&list, "a"), None, "the first episode has none before it");
        assert_eq!(playlist_prev(&list, "zz"), None);
        assert_eq!(keys_line(Some(true), false, false, false, false, false, false), "Enter: prøv igen  ·  Esc: tilbage");
        assert_eq!(keys_line(None, true, false, false, false, true, false), "Enter: afspil nu  ·  Esc: stop");
        assert!(keys_line(None, false, false, false, true, false, false).starts_with("Pause"));
        // An episode: Up raises the shelf; the shelf open: its own keys
        assert_eq!(keys_line(None, false, false, false, false, true, false), "Mellemrum: pause  ·  venstre/højre: spol  ·  op: afsnit  ·  ned: menu  ·  F: fuld skærm  ·  M: lyd");
        assert_eq!(keys_line(None, false, false, false, true, true, true), "Enter: afspil  ·  venstre/højre: afsnit  ·  ned: luk");
    }

    /// A player that only writes down the seeks it is asked for, and play / pause as these marks. Its state is `1`
    struct SeekLog(Rc<RefCell<Vec<(f64, Seek)>>>, PlayState);
    const PLAY: (f64, Seek) = (-1.0, Seek::Fast);
    const PAUSE: (f64, Seek) = (-2.0, Seek::Fast);

    impl Player for SeekLog {
        fn load(&mut self, _url: &str) -> Result<(), String> {
            Ok(())
        }
        fn play(&mut self) {
            self.0.borrow_mut().push(PLAY);
        }
        fn pause(&mut self) {
            self.0.borrow_mut().push(PAUSE);
        }
        fn seek(&mut self, seconds: f64, how: Seek) {
            self.0.borrow_mut().push((seconds, how));
        }
        fn position(&self) -> Option<f64> {
            Some(100.0)
        }
        fn duration(&self) -> Option<f64> {
            Some(3000.0)
        }
        fn state(&self) -> PlayState {
            self.1
        }
        fn poll_events(&mut self) -> Vec<PlayerEvent> {
            Vec::new()
        }
        fn set_video_rect(&mut self, _rect: VideoRect) {}
        fn stats(&self) -> Stats {
            Stats::default()
        }
        fn stop(&mut self) {}
    }

    /// The player's seeks logged: where it was and what it was asked
    type SeekCalls = Rc<RefCell<Vec<(f64, Seek)>>>;

    /// A screen playing at 100 s of 3000 s, its player, and what that player was asked
    fn playing() -> (VodScreen, Video, SeekCalls) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let video = Video { player: Some(Box::new(SeekLog(log.clone(), PlayState::Playing))), url: Some("https://x/master.m3u8".into()), ..Video::default() };
        let mut s = VodScreen::new(Item { id: "1".into(), title: "Afsnit 1".into(), ..Default::default() }, Vec::new(), None);
        (s.sent, s.running, s.pos, s.dur) = (true, true, 100.0, 3000.0);
        (s, video, log)
    }

    #[test]
    fn a_stream_that_fails_midway_hands_over_to_the_next_one_where_it_stood() {
        // The only worker is held up: the next stream stays "being prepared"
        let jobs = Jobs::new(Net::new(), 1);
        let (_open, gate) = std::sync::mpsc::channel::<()>();
        let _held = jobs.run(move |_| {
            let _ = gate.recv();
            Ok(())
        });
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        video.player = Some(Box::new(SeekLog(log, PlayState::Failed)));
        s.stood_at = 100.0;
        let stream = |url: &str| Stream { url: url.into(), kind: StreamKind::Mp4, encrypted: false };
        s.streams = vec![stream("https://x/1"), stream("https://x/2"), stream("https://x/3")];
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.update(&mut env);
        assert_eq!((s.stream_ix, s.start_at_s), (1, 100.0));
        // The old failure is not counted again meanwhile
        s.update(&mut env);
        s.update(&mut env);
        assert_eq!((s.stream_ix, s.problem.as_str()), (1, ""));
    }

    /// A job that stays under way
    fn under_way<T: Send + 'static>() -> (std::sync::mpsc::Sender<()>, kanal_core::jobs::Pending<T>) {
        let jobs = Jobs::new(Net::new(), 1);
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let job = jobs.run(move |_| {
            let _ = gate.recv();
            Err("over".into())
        });
        (open, job)
    }

    #[test]
    fn a_pause_and_a_seek_while_the_next_stream_is_prepared_are_kept() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        video.player = Some(Box::new(SeekLog(log.clone(), PlayState::Failed)));
        (s.start_at_s, s.stood_at) = (100.0, 100.0);
        let (_open, job) = under_way();
        s.prepare = job;
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.seek_to_s(&mut env, 400.0, Seek::Exact);
        assert_eq!((s.start_at_s, s.stood_at), (400.0, 400.0));
        assert!(s.key(Key::Space, &mut env));
        log.borrow_mut().clear();
        s.send_play(&mut env, "https://x/2".into());
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), [(400.0, Seek::Exact), PAUSE]);
        // Paused and going on again meanwhile: it plays, and an earlier pause is not kept for a later stream
        s.toggle(&mut env);
        s.toggle(&mut env);
        log.borrow_mut().clear();
        s.send_play(&mut env, "https://x/3".into());
        assert_eq!(*log.borrow(), [(400.0, Seek::Exact)]);
    }

    #[test]
    fn a_pause_before_the_first_stream_is_ready_is_kept() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        // The title before it ended
        s.ended = true;
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.begin(&mut env, Item { id: "2".into(), title: "Afsnit 2".into(), ..Default::default() }, None, false);
        let (_open, job) = under_way();
        s.prepare = job;
        log.borrow_mut().clear();
        assert!(s.remote(Remote::Play, &mut env), "about to play already");
        assert!(s.remote(Remote::Pause, &mut env));
        assert!(s.remote(Remote::Pause, &mut env), "a second pause does not undo it");
        assert!(log.borrow().is_empty(), "nothing for the player of the title before");
        s.send_play(&mut env, "https://x/1".into());
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), [PAUSE]);
    }

    #[test]
    fn a_press_before_dr_answered_moves_the_resume_position() {
        use kanal_core::api::playback::Version;
        use kanal_core::playstate;
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let film = || Item { id: "early-press".into(), title: "Film".into(), duration: 3000, ..Default::default() };
        playstate::resume().put("early-press", Watched { position: 600.0, is_fully_watched: false });
        let answer = || Playback { standard: Version { mp4: "https://x/1.mp4".into(), ..Default::default() }, ..Default::default() };
        let (mut s, mut video, _log) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        // Not pressed: the resume position, and the toast says so
        s.begin(&mut env, film(), None, false);
        s.on_playback(&mut env, answer());
        assert_eq!((s.start_at_s, env.actions.len()), (600.0, 1));
        // Pressed: 10 s on from there, also when it is tried again after a failure
        env.actions.clear();
        s.begin(&mut env, film(), None, false);
        s.key(Key::Right, &mut env);
        s.on_playback(&mut env, answer());
        assert_eq!((s.start_at_s, env.actions.len()), (610.0, 0));
        s.fail(&mut env, "nej", true);
        s.retry_now(&mut env);
        s.on_playback(&mut env, answer());
        assert_eq!(s.start_at_s, 610.0);
        // The skip buttons too, and back to the very start
        s.begin(&mut env, film(), None, false);
        s.remote(Remote::SkipBackward(590.0), &mut env);
        s.on_playback(&mut env, answer());
        assert_eq!(s.start_at_s, 10.0);
        // Another title starts at its own place
        s.begin(&mut env, Item { id: "early-press-2".into(), ..film() }, None, false);
        s.key(Key::Right, &mut env);
        s.on_playback(&mut env, answer());
        assert_eq!(s.start_at_s, 10.0);
    }

    #[test]
    fn a_paused_title_stays_paused_in_another_version() {
        use kanal_core::api::playback::{Access, Version};
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let version = |url: &str| Version { mp4: url.into(), ..Default::default() };
        for (state, pause) in [(PlayState::Paused, true), (PlayState::Playing, false)] {
            let (mut s, mut video, log) = playing();
            video.player = Some(Box::new(SeekLog(log.clone(), state)));
            s.paused = pause;
            s.playback = Some(Playback { standard: version("https://x/1.mp4"), signed: version("https://x/2.mp4"), ..Default::default() });
            let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
            s.pick(&mut env, MenuId::Access(Access::Signed));
            log.borrow_mut().clear();
            s.send_play(&mut env, "https://x/2.mp4".into());
            assert_eq!(log.borrow().contains(&PAUSE), pause);
            // Play pressed while it is fetched: it plays
            (s.access, s.prepare) = (Access::Off, kanal_core::jobs::Pending::none());
            s.pick(&mut env, MenuId::Access(Access::Signed));
            if pause {
                s.toggle(&mut env);
            }
            log.borrow_mut().clear();
            s.send_play(&mut env, "https://x/2.mp4".into());
            assert!(!log.borrow().contains(&PAUSE));
        }
    }

    #[test]
    fn start_over_and_skip_play_on_while_another_version_is_fetched() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let rig = || {
            let (mut s, mut video, log) = playing();
            video.player = Some(Box::new(SeekLog(log.clone(), PlayState::Paused)));
            let (open, job) = under_way();
            (s.paused, s.hold, s.start_at_s, s.stood_at, s.prepare) = (true, true, 100.0, 100.0, job);
            (s, video, log, open)
        };
        // Paused, another version picked, then "Start forfra": from the start, playing
        let (mut s, mut video, log, _open) = rig();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.pick(&mut env, MenuId::Restart);
        log.borrow_mut().clear();
        s.send_play(&mut env, "https://x/2.mp4".into());
        assert_eq!((s.start_at_s, log.borrow().contains(&PAUSE)), (0.0, false));
        // The skip button likewise
        let (mut s, mut video, log, _open) = rig();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.playback = Some(Playback { intro: Some((95.0, 150.0)), ..Default::default() });
        s.update(&mut env);
        assert!(s.typed("s", &mut env));
        log.borrow_mut().clear();
        s.send_play(&mut env, "https://x/2.mp4".into());
        assert_eq!((s.start_at_s, log.borrow().contains(&PAUSE)), (150.0, false));
    }

    #[test]
    fn a_version_picked_after_one_that_failed_plays() {
        use kanal_core::api::playback::{Access, Version};
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let version = |url: &str| Version { mp4: url.into(), ..Default::default() };
        let (mut s, mut video, log) = playing();
        // The failure paused the old stream, the viewer did not
        video.player = Some(Box::new(SeekLog(log.clone(), PlayState::Paused)));
        s.playback = Some(Playback { standard: version("https://x/1.mp4"), described: version("https://x/3.mp4"), signed: version("https://x/2.mp4"), ..Default::default() });
        s.access = Access::Signed;
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.fail(&mut env, "nej", true);
        s.pick(&mut env, MenuId::Access(Access::Off));
        assert!(!s.hold);
        // Also when it is changed again before the stream is here (the old one still stands paused)
        let (_open, job) = under_way();
        s.prepare = job;
        s.update(&mut env);
        assert!(s.paused);
        s.pick(&mut env, MenuId::Access(Access::Described));
        log.borrow_mut().clear();
        s.send_play(&mut env, "https://x/3.mp4".into());
        assert!(!log.borrow().contains(&PAUSE));
    }

    #[test]
    fn a_pause_before_the_first_picture_can_be_undone() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        video.player = Some(Box::new(SeekLog(log.clone(), PlayState::Paused)));
        s.running = false;
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.toggle(&mut env);
        assert_eq!(*log.borrow(), [PLAY]);
    }

    #[test]
    fn clicks_and_skips_seek_exactly_and_a_scrub_seeks_once_then_plays() {
        let jobs = Jobs::new(Net::new(), 1);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        // A click half way along the bar
        s.bar_mouse(BarMouse::Down(0.5), &mut env);
        s.bar_mouse(BarMouse::Up(0.5), &mut env);
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(1500.0, Seek::Exact)]);
        // The skip buttons (media keys, Control Center)
        assert!(s.remote(Remote::SkipForward(10.0), &mut env));
        assert!(s.remote(Remote::SkipBackward(10.0), &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(1510.0, Seek::Exact), (1500.0, Seek::Exact)]);
        // Right twice: the picture holds, no seek while the presses come
        s.seek_key(&mut env, 1);
        env.mono_ms += 100;
        s.seek_key(&mut env, 1);
        assert_eq!(s.scrub.keys.target(), Some(1520.0));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![PAUSE]);
        // Resting: one exact seek at the target, then it plays
        env.mono_ms += kanal_core::scrub::REST_MS;
        s.update(&mut env);
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(1520.0, Seek::Exact), PLAY]);
        assert!(!s.scrub.active());
        // Paused before: Enter seeks and plays at once
        s.paused = true;
        s.seek_key(&mut env, -1);
        assert_eq!(log.borrow().len(), 0, "a paused picture is not paused again");
        assert!(s.key(Key::Enter, &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(1510.0, Seek::Exact), PLAY]);
        // Esc undoes: no seek, and a title that was paused stays paused
        s.seek_key(&mut env, 1);
        assert!(s.key(Key::Back, &mut env));
        assert_eq!(log.borrow().len(), 0);
        s.paused = false;
        // The pause key during a scrub seeks and stays paused
        s.seek_key(&mut env, 1);
        log.borrow_mut().clear();
        assert!(s.remote(Remote::Pause, &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(1520.0, Seek::Exact)]);
    }

    #[test]
    fn the_pointer_previews_and_seeks_once_on_release() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.scrub.title(Some("https://x/master.m3u8"));
        s.bar_mouse(BarMouse::Move(0.1), &mut env);
        s.bar_mouse(BarMouse::Down(0.2), &mut env);
        s.bar_mouse(BarMouse::Move(0.4), &mut env);
        assert_eq!(log.borrow().len(), 0, "no seek while dragging");
        s.bar_mouse(BarMouse::Up(0.5), &mut env);
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(1500.0, Seek::Exact)]);
    }

    #[test]
    fn previous_track_is_the_episode_before_in_the_season() {
        let live = Live::default();
        let ep = |id: &str| Item { id: id.into(), title: format!("Afsnit {id}"), ..Default::default() };
        let mut s = VodScreen::new(ep("2"), vec![ep("1"), ep("2"), ep("3")], None);
        s.prev = playlist_prev(&s.playlist, "2");
        s.next = playlist_next(&s.playlist, "2");
        (s.sent, s.running, s.pos, s.dur) = (true, true, 100.0, 3000.0);
        let np = s.now_playing(&live, 0).unwrap();
        assert!(np.has_prev && np.has_next);
        assert_eq!(s.prev.as_ref().map(|i| i.id.as_str()), Some("1"));
        // The first episode: the button goes
        s.prev = playlist_prev(&s.playlist, "1");
        assert!(!s.now_playing(&live, 0).unwrap().has_prev);
    }

    #[test]
    fn remote_play_pause_and_now_playing() {
        let jobs = Jobs::new(Net::new(), 1);
        let mut live = Live::default();
        let (mut s, mut video, _) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        // Play while playing does nothing; no next episode: next-track is not used
        assert!(s.remote(Remote::Play, &mut env));
        assert!(!s.remote(Remote::NextTrack, &mut env));
        assert!(!s.remote(Remote::PreviousTrack, &mut env), "nothing before it either");
        let np = s.now_playing(env.live, 0).unwrap();
        assert_eq!((np.title.as_str(), np.elapsed, np.duration, np.playing, np.live, np.can_skip, np.has_next, np.has_prev), ("Afsnit 1", 100.0, Some(3000.0), true, false, true, false, false));
        // Not sent yet: nothing plays
        let (mut idle, _, _) = playing();
        idle.sent = false;
        assert_eq!(idle.now_playing(env.live, 0), None);
    }

    #[test]
    fn remote_play_and_pause_while_the_title_loads() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        video.player = Some(Box::new(SeekLog(log.clone(), PlayState::Loading)));
        s.running = false;
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        assert!(s.remote(Remote::Play, &mut env));
        assert_eq!(log.borrow().len(), 0, "it plays as soon as it can already");
        assert!(s.remote(Remote::Pause, &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![PAUSE]);
        // Paused before the first picture: play goes on, a second pause does nothing
        env.video.player = Some(Box::new(SeekLog(log.clone(), PlayState::Paused)));
        assert!(s.remote(Remote::Pause, &mut env));
        assert_eq!(log.borrow().len(), 0);
        assert!(s.remote(Remote::Play, &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![PLAY]);
    }

    #[test]
    fn remote_pause_in_the_credits_pauses_and_does_not_go_to_the_next_episode() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        s.next = Some(Item { id: "2".into(), title: "Afsnit 2".into(), ..Default::default() });
        s.countdown.start(10_000);
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        assert!(s.remote(Remote::Pause, &mut env));
        assert_eq!((s.item.id.as_str(), s.countdown.active()), ("1", false));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![PAUSE]);
    }

    #[test]
    fn the_skip_button_seeks_to_the_end_of_the_intro_and_space_still_pauses() {
        let jobs = Jobs::new(Net::new(), 1);
        let mut live = Live::default();
        let (mut s, mut video, log) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        // No time codes: nothing on offer, S is not the player's
        s.update(&mut env);
        assert_eq!(s.skip, None);
        assert!(!s.typed("s", &mut env));
        // In the intro (the player stands at 100 s): the button shows
        s.playback = Some(Playback { intro: Some((95.0, 150.0)), ..Default::default() });
        s.update(&mut env);
        assert_eq!(s.skip_shown().map(|o| (o.label(), o.target)), Some(("Spring intro over", 150.0)));
        // Space pauses as ever
        log.borrow_mut().clear();
        assert!(s.key(Key::Space, &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![PAUSE]);
        s.paused = false;
        // Enter skips: one exact seek to the intro's end
        assert!(s.key(Key::Enter, &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(150.0, Seek::Exact)]);
        // The player still says 100 s (the seek not landed yet): the skipped intro stays quiet
        s.update(&mut env);
        assert_eq!(s.skip, None);
        // The menu open: no button over it, Enter is the menu's
        let (mut s, mut video, log) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.playback = Some(Playback { summary: Some((0.0, 120.0)), ..Default::default() });
        s.key(Key::Down, &mut env);
        s.update(&mut env);
        assert_eq!(s.skip, None);
        s.key(Key::Back, &mut env);
        s.update(&mut env);
        assert_eq!(s.skip_shown().map(|o| o.label()), Some("Spring resumé over"));
        // S, and a click on the button, skip too
        assert!(s.typed("S", &mut env));
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(120.0, Seek::Exact)]);
        let (mut s, mut video, log) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.playback = Some(Playback { summary: Some((0.0, 120.0)), ..Default::default() });
        s.update(&mut env);
        s.click(super::HIT_SKIP, 0, false, &mut env);
        assert_eq!(log.borrow_mut().drain(..).collect::<Vec<_>>(), vec![(120.0, Seek::Exact)]);
    }

    #[test]
    fn the_end_credits_start_the_countdown_and_esc_lets_them_play() {
        let jobs = Jobs::new(Net::new(), 1);
        let mut live = Live::default();
        let (mut s, mut video, _) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        // The player stands at 100 s, past the credits' start; no next episode: nothing
        s.playback = Some(Playback { credits: Some((90.0, 2990.0)), ..Default::default() });
        s.update(&mut env);
        assert!(!s.countdown.active());
        // A next episode: it counts down while the credits play
        s.next = Some(Item { id: "2".into(), title: "Afsnit 2".into(), kind: "episode".into(), ..Default::default() });
        s.update(&mut env);
        assert_eq!(s.countdown.left, Some(10));
        // Esc stops it without leaving, and it is not offered again in the same credits
        assert!(s.key(Key::Back, &mut env));
        assert!(!s.countdown.active());
        s.update(&mut env);
        assert!(!s.countdown.active());
        // Esc again: back as ever
        assert!(!s.key(Key::Back, &mut env));
        // Before the credits: nothing
        let (mut s, mut video, _) = playing();
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 10_000 };
        s.next = Some(Item { id: "2".into(), ..Default::default() });
        s.playback = Some(Playback { credits: Some((2900.0, 2990.0)), ..Default::default() });
        s.update(&mut env);
        assert!(!s.countdown.active());
    }

    #[test]
    fn menu_steps_over_headings() {
        let line = |id| MenuLine { label: String::new(), id, checked: false };
        let mut m = Menu { lines: vec![line(MenuId::Heading), line(MenuId::Restart), line(MenuId::Heading), line(MenuId::Page)], focus: 1 };
        m.step(1);
        assert_eq!(m.focus, 3);
        m.step(1);
        assert_eq!(m.focus, 3);
        m.step(-1);
        assert_eq!(m.focus, 1);
        m.step(-1);
        assert_eq!(m.focus, 1);
    }
}
