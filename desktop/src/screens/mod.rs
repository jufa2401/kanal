//! The screens (the TV app's `views/`, ported to GPUI): what a screen is, what it may ask of the app, and the
//! state they share (the live channels, the video).

pub mod account;
pub mod clip;
pub mod detail;
pub mod grid;
pub mod guide;
pub mod live;
pub mod page;
pub mod player;
pub mod scrub;
pub mod search;
pub mod settings;
pub mod shelf;

use std::time::Instant;

use kanal_core::api::catalog::{self, Item, Row, RowKind, Source, UserList};
use kanal_core::api::schedules::{self, Channel, GuideCache, Programme, Schedules};
use kanal_core::jobs::{Jobs, Pending};
use kanal_core::live::actions::{Pick, ProgrammeAction, more_about, pick_programme};
use kanal_core::live::state::LiveState;
use kanal_core::marking::Mark;
use kanal_core::panel::{HoldAction, OpenWith, PanelContent, hold_content_with, tile_open};
use gpui_kit::AnyElement;

use crate::media::{NowPlaying, Remote};
use crate::nav::Key;
use crate::panel::{self, PanelAct};
use crate::player::{PlayState, Player, VideoRect};
use crate::ui::Ui;

/// What a screen asks the app to do (the TV app's `Action`)
pub enum Action {
    /// OK on a tile (`list`: the user's list its row is, None: it is not one): a single title plays at once unless
    /// Indstillinger says to open its page, anything in Se videre plays; else a list's grid, a channel, an event, a
    /// link page, a detail page (the TV's `open_tile`)
    OpenIn(Item, Option<UserList>),
    /// An item's page, a list's grid, a channel ... never playing it (the info panel's "Åbn programside", the player's
    /// "Gå til programsiden")
    OpenPage(Item),
    /// The info panel (right-click, long press, the i key, "MERE")
    Panel(PanelContent<PanelAct>),
    /// "Tilføj til Min liste" and "Fjern fra …" (DR is asked on a worker, the answer is a toast)
    AddToList(Item),
    RemoveFromList(UserList, Item),
    /// "Markér som set" / "ikke set" on `items` (`title`: a title's name for the toast, None for a season): kept here
    /// at once, DR told on a worker when logged in
    Mark { items: Vec<Item>, mark: Mark, title: Option<String> },
    Push(Box<dyn Screen>),
    Back,
    /// The window into the OS's full screen or out of it (a player's button, a double click on its picture)
    ToggleFullScreen,
    /// The user's sound off or on again (a player's speaker button)
    ToggleMute,
    /// An on-demand title (logged out: the login first, as `playItem`). `playlist`: its season's episodes.
    PlayVod { item: Item, playlist: Vec<Item>, from: Option<f64> },
    /// A live channel full screen (index in the channel list)
    PlayLive(usize),
    Toast(String),
    /// Logged in or out: the catalogue sections are built again
    LoginChanged,
    /// Live-siden changed: the Live section is built again
    RebuildLive,
}

/// A live preview whose stream failed or ended is loaded again after `AGAIN_MS`: the network was away, or the computer
/// slept (only the full-screen player has the fallback ladder)
#[derive(Default)]
pub struct PreviewRetry {
    since: Option<u64>,
}

impl PreviewRetry {
    /// Every update while a screen previews a channel
    pub fn watch(&mut self, video: &mut Video, mono_ms: u64) {
        if !matches!(video.state(), PlayState::Failed | PlayState::Ended) {
            self.since = None;
        } else if mono_ms.saturating_sub(*self.since.get_or_insert(mono_ms)) >= AGAIN_MS
            && let Some(url) = video.url.clone()
        {
            self.since = None;
            if let Err(e) = video.play(&url, 0.0) {
                eprintln!("kanal: preview again: {e}");
            }
        }
    }
}

/// The one video player, under the window, with what it plays
#[derive(Default)]
pub struct Video {
    pub player: Option<Box<dyn Player>>,
    pub url: Option<String>,
    /// The user's volume and mute (`audio.rs`), given to every load
    pub audio: crate::audio::Audio,
}

impl Video {
    /// Plays `url` from `start` seconds (anew even when it is the same address)
    pub fn play(&mut self, url: &str, start: f64) -> Result<(), String> {
        // KANAL_NO_VIDEO=1: no stream is ever started (screenshots and checks that must not decode video)
        if std::env::var_os("KANAL_NO_VIDEO").is_some() {
            return Err("video is off (KANAL_NO_VIDEO)".into());
        }
        let p = self.player.as_mut().ok_or("ingen videoafspiller")?;
        eprintln!("kanal: load {url} at {start:.0}s");
        p.load_at(url, start)?;
        p.set_volume(self.audio.gain());
        p.set_muted(self.audio.muted);
        self.url = Some(url.to_string());
        Ok(())
    }

    /// The user changed the volume or the mute: what plays hears it at once
    pub fn set_audio(&mut self, audio: crate::audio::Audio) {
        self.audio = audio;
        if let Some(p) = self.player.as_mut() {
            p.set_volume(audio.gain());
            p.set_muted(audio.muted);
        }
    }

    /// Plays a screen's preview clip from the start, muted (`clip.rs`)
    pub fn play_clip(&mut self, url: &str) -> Result<(), String> {
        self.play(url, 0.0)?;
        if let Some(p) = self.player.as_mut() {
            p.set_muted(true);
        }
        Ok(())
    }

    /// Plays `url` unless it plays already (a live preview that goes full screen). What plays already may be a
    /// muted preview clip (Forside's live tile, `play_clip`), so the sound goes back on
    pub fn tune(&mut self, url: &str) -> Result<(), String> {
        if self.url.as_deref() == Some(url) {
            if let Some(p) = self.player.as_mut() {
                p.set_volume(self.audio.gain());
                p.set_muted(self.audio.muted);
                if p.state() == PlayState::Paused {
                    p.play();
                }
            }
            return Ok(());
        }
        self.play(url, 0.0)
    }

    pub fn stop(&mut self) {
        if self.url.take().is_some()
            && let Some(p) = self.player.as_mut()
        {
            p.stop();
        }
    }

    pub fn state(&self) -> PlayState {
        match (&self.player, &self.url) {
            (Some(p), Some(_)) => p.state(),
            _ => PlayState::Loading,
        }
    }

    pub fn position(&self) -> Option<f64> {
        self.url.as_ref()?;
        self.player.as_ref()?.position()
    }

    pub fn duration(&self) -> Option<f64> {
        self.url.as_ref()?;
        self.player.as_ref()?.duration()
    }

    pub fn p(&mut self) -> Option<&mut Box<dyn Player>> {
        self.url.as_ref()?;
        self.player.as_mut()
    }
}

/// The live channels and their schedules, shared by Live, Guide, the live player and opening a channel item
pub struct Live {
    pub state: LiveState,
    pub loaded: bool,
    pub error: Option<String>,
    channels_job: Pending<Vec<Channel>>,
    schedules_job: Pending<Schedules>,
    pub guide_cache: GuideCache,
    asked_at: i64,
}

impl Default for Live {
    fn default() -> Live {
        Live {
            state: LiveState::default(),
            loaded: false,
            error: None,
            channels_job: Pending::none(),
            schedules_job: Pending::none(),
            guide_cache: GuideCache::new(),
            // Asked at once (the clock is epoch ms)
            asked_at: i64::MIN / 2,
        }
    }
}

impl Live {
    /// Every tick: the channel list once (again after a failure, every 30 s), the schedules every 5 minutes or when a
    /// programme ended. True when something new arrived.
    pub fn tick(&mut self, jobs: &Jobs, now_ms: i64) -> bool {
        let mut changed = false;
        match self.channels_job.poll() {
            Some(Ok(channels)) => {
                eprintln!("kanal: {} live channels", channels.len());
                self.state.set_channels(channels);
                self.loaded = true;
                self.error = None;
                changed = true;
            }
            Some(Err(e)) => {
                eprintln!("kanal: channels: {e}");
                self.error = Some("Kunne ikke hente kanalerne.".into());
                changed = true;
            }
            None => {}
        }
        if !self.loaded && !self.channels_job.waiting() && now_ms - self.asked_at > 30_000 {
            self.asked_at = now_ms;
            self.channels_job = jobs.run(schedules::channels);
        }
        match self.schedules_job.poll() {
            Some(Ok(s)) => {
                self.state.apply_schedules(s, now_ms);
                changed = true;
            }
            Some(Err(e)) => eprintln!("kanal: schedules: {e}"),
            None => {}
        }
        if self.loaded && !self.schedules_job.waiting() && self.state.needs_schedule_refresh(now_ms)
            && let Some(req) = self.state.begin_schedule_refresh(now_ms)
        {
            self.schedules_job = jobs.run(move |net| req.fetch(net));
        }
        changed
    }

    pub fn channel_index(&self, id: &str) -> Option<usize> {
        self.state.channel_index(id)
    }
}

/// What the screens get when they act
pub struct Env<'a> {
    pub jobs: &'a Jobs,
    pub video: &'a mut Video,
    pub live: &'a mut Live,
    pub actions: Vec<Action>,
    /// Epoch ms
    pub now_ms: i64,
    /// The app's monotonic clock, ms
    pub mono_ms: u64,
}

impl Env<'_> {
    pub fn act(&mut self, a: Action) {
        self.actions.push(a);
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.actions.push(Action::Toast(text.into()));
    }
}

/// A screen: a section's own (Forside, Live …) or one pushed on top (a detail page, a grid, a player)
pub trait Screen {
    /// The page path it shows (opening it again while it is in front does nothing)
    fn path(&self) -> Option<&str> {
        None
    }
    fn show(&mut self, _env: &mut Env) {}
    fn hide(&mut self, _env: &mut Env) {}
    /// Polls its jobs and timers; true when it should be drawn again
    fn update(&mut self, env: &mut Env) -> bool;
    /// An arrow, Enter, Back … key; false: not used (Up at the top then goes to the menu, Back goes back)
    fn key(&mut self, key: Key, env: &mut Env) -> bool;
    /// Typed text (Søg); false: not used
    fn typed(&mut self, _text: &str, _env: &mut Env) -> bool {
        false
    }
    /// A click on the thing at (row, col) of its focus model
    fn click(&mut self, row: usize, col: usize, double: bool, env: &mut Env);
    /// The info panel for the thing at `at` (row, col; None: the thing in focus): right-click, a long press, the i key.
    /// True when it asked for a panel.
    fn info(&mut self, _at: Option<(usize, usize)>, _env: &mut Env) -> bool {
        false
    }
    /// What the focus rests on, for fetching its page ahead (opening it is then instant)
    fn prefetch_item(&self) -> Option<Item> {
        None
    }
    /// The mouse is over (row, col): it takes the focus; true when that changed something
    fn hover(&mut self, _row: usize, _col: usize, _env: &mut Env) -> bool {
        false
    }
    /// The pointer on a seek bar (hover, press, drag, release: `screens/scrub.rs`); true when that changed something
    fn bar_mouse(&mut self, _ev: scrub::BarMouse, _env: &mut Env) -> bool {
        false
    }
    /// A full-screen player: whether its bar / info is on screen now (`mono_ms`); when it is not, the pointer hides
    fn controls_shown(&self, _mono_ms: u64) -> bool {
        true
    }
    /// The mouse moved anywhere (a player shows its bar)
    fn mouse_moved(&mut self, _env: &mut Env) -> bool {
        false
    }
    fn render(&mut self, ui: &mut Ui) -> AnyElement;
    /// Where the video shows (None: no video on this screen; the app stops it)
    fn video_rect(&self, _vw: f32, _vh: f32) -> Option<VideoRect> {
        None
    }
    /// What plays is this screen's preview clip (`clip.rs`), not something the user asked to watch
    fn clip_playing(&self) -> bool {
        false
    }
    /// True for a full-screen player: no menu, no background
    fn full_screen(&self) -> bool {
        false
    }
    /// How soon `update` wants calling again (ms)
    fn tick_ms(&self) -> u64 {
        1000
    }
    /// Whether it puts the menu's focus into it on Down (false: nothing to focus)
    fn can_focus(&self) -> bool {
        true
    }
    /// The app's login changed or a title was watched: rows of the user's lists fetch again
    fn refresh_personal(&mut self) {}
    /// One of the user's lists changed on some screen (`index` -1: removed): a screen that shows a title's place on
    /// Min liste follows it
    fn list_changed(&mut self, _list: UserList, _item_id: &str, _index: i64) {}
    /// A title or a season was marked seen / not seen (the info panel): checks, counts and Afspil are worked out again
    fn watched_changed(&mut self) {}
    /// A command from the system's media controls (media keys, AirPods, Control Center); false: not used
    fn remote(&mut self, _cmd: Remote, _env: &mut Env) -> bool {
        false
    }
    /// What plays, for the system's Now Playing (None: nothing; it is cleared)
    fn now_playing(&self, _live: &Live, _now_ms: i64) -> Option<NowPlaying> {
        None
    }
}

/// What DR did not answer is asked for again after this
pub const AGAIN_MS: u64 = 30_000;

/// A row of a page: its items load on a worker when it comes near
pub struct RowState {
    pub row: Row,
    pub items: Vec<Item>,
    pub loaded: bool,
    /// When DR did not answer (None: it did, or was not asked yet)
    pub failed: Option<Instant>,
    /// The items are the ones stored at the last start (shown at once); DR's are fetched again
    pub stale: bool,
    job: Pending<(Row, Vec<Item>)>,
}

impl RowState {
    pub fn new(row: Row) -> RowState {
        // A row that came with its items (and no further page to ask) shows at once
        let ready = !row.items.is_empty() && catalog::row_items_url(&row).is_none() && row.source == Source::List;
        let items = if ready { catalog::with_more(&row, row.items.clone()) } else { Vec::new() };
        RowState { row, items, loaded: ready, failed: None, stale: false, job: Pending::none() }
    }

    /// A row drawn from the tiles stored at the last start; `freshen` makes it fetch DR's again
    pub fn kept(row: Row, items: Vec<Item>) -> RowState {
        RowState { row, items, loaded: true, failed: None, stale: true, job: Pending::none() }
    }

    /// DR's page came again with this row (same id and kind): a row of stored tiles fetches its own again, the others
    /// keep what they have
    pub fn freshen(&mut self, row: Row) {
        self.row = row;
        if self.stale {
            self.loaded = false;
            self.failed = None;
        }
    }

    /// Its items are to be fetched: not yet, or again a while after a failure (the login's rows not while logged out:
    /// they come with the login, `refresh`)
    fn due(&self, now: Instant, logged_in: impl FnOnce() -> bool) -> bool {
        if self.loaded || self.job.waiting() {
            return false;
        }
        self.failed.is_none_or(|at| now.saturating_duration_since(at).as_millis() >= u128::from(AGAIN_MS) && (!matches!(self.row.source, Source::User | Source::Recommendation) || logged_in()))
    }

    pub fn load(&mut self, jobs: &Jobs) {
        if !self.due(Instant::now(), kanal_core::session::logged_in) {
            return;
        }
        let row = self.row.clone();
        self.job = jobs.run(move |net| catalog::get_row_items(net, row));
    }

    /// Fetch again (the user's lists after watching or logging in)
    pub fn refresh(&mut self) {
        if matches!(self.row.source, Source::User | Source::Recommendation) {
            self.loaded = false;
            self.failed = None;
        }
    }

    /// True when the items arrived (or failed)
    pub fn update(&mut self) -> bool {
        match self.job.poll() {
            Some(Ok((row, items))) => {
                let items = if row.source == Source::List { catalog::with_more(&row, items) } else { items };
                self.row = row;
                self.items = items;
                self.loaded = true;
                self.stale = false;
                true
            }
            Some(Err(e)) => {
                eprintln!("kanal: row {}: {e}", self.row.title);
                self.failed = Some(Instant::now());
                true
            }
            None => false,
        }
    }

    pub fn kind(&self) -> RowKind {
        self.row.kind
    }
}


/// What OK on a tile does: a single playable title (anything in Se videre) plays at once when Indstillinger says so,
/// everything else opens its page
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileRoute {
    Play,
    Page,
}

pub fn tile_route(item: &Item, list: Option<UserList>, ok_plays: bool) -> TileRoute {
    if ok_plays && catalog::plays_on_ok(item, list) { TileRoute::Play } else { TileRoute::Page }
}

/// The info panel of a tile as the app shows it (None: not a programme: a channel, a link, "Se alle")
#[cfg(test)]
pub fn tile_panel_content(item: &Item, list: Option<UserList>, open: OpenWith, ok_plays: bool) -> Option<PanelContent<PanelAct>> {
    tile_panel_content_with(item, list, open, ok_plays, Vec::new())
}

/// `tile_panel_content` with the programme page's extra buttons (Markér som set / ikke set)
pub fn tile_panel_content_with(item: &Item, list: Option<UserList>, open: OpenWith, ok_plays: bool, extra: Vec<(String, HoldAction)>) -> Option<PanelContent<PanelAct>> {
    hold_content_with(item, list, tile_open(open, item, list, ok_plays), extra).map(panel::from_hold)
}

pub fn tile_panel(item: &Item, list: Option<UserList>, open: OpenWith) -> Option<Action> {
    tile_panel_with(item, list, open, Vec::new())
}

pub fn tile_panel_with(item: &Item, list: Option<UserList>, open: OpenWith, extra: Vec<(String, HoldAction)>) -> Option<Action> {
    tile_panel_content_with(item, list, open, kanal_core::session::settings().ok_plays(), extra).map(Action::Panel)
}

/// OK on a programme of channel `index` (the shelf, the guide): a coming one says when it airs, the others play
pub fn pick(env: &mut Env, index: usize, p: &Programme) {
    let Some(c) = env.live.state.channels.get(index).cloned() else { return };
    match pick_programme(index, p, &c, env.now_ms) {
        Pick::Toast(t) => env.toast(t),
        Pick::Do(a) => env.act(programme_action(a)),
    }
}

/// "MERE": the programme's whole text and what can be done with it, in the info panel
pub fn more(env: &mut Env, index: usize, p: &Programme) {
    let Some(c) = env.live.state.channels.get(index).cloned() else { return };
    let about = more_about(index, p, &c, env.now_ms);
    env.act(Action::Panel(panel::from_programme(about.into())));
}

/// What a button of a programme's panel does on the desktop
pub fn programme_action(a: ProgrammeAction) -> Action {
    match a {
        ProgrammeAction::WatchLive(i) => Action::PlayLive(i),
        ProgrammeAction::PlayOnDemand(item) => Action::PlayVod { item: guide::vod_item(&item), playlist: Vec::new(), from: None },
        ProgrammeAction::StartOver(s) => Action::PlayVod { item: guide::vod_item(&s.item), playlist: Vec::new(), from: Some(s.from_s as f64) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanal_core::live::actions::{ProgrammeItem, StartOver};

    fn item(kind: &str, path: &str) -> Item {
        Item { id: "7".into(), kind: kind.into(), path: path.into(), title: "Testprogram".into(), ..Default::default() }
    }

    /// A player that counts its loads
    struct Loads(std::rc::Rc<std::cell::Cell<u32>>, PlayState);

    impl Player for Loads {
        fn load(&mut self, _url: &str) -> Result<(), String> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
        fn play(&mut self) {}
        fn pause(&mut self) {}
        fn seek(&mut self, _seconds: f64, _how: crate::player::Seek) {}
        fn position(&self) -> Option<f64> {
            None
        }
        fn duration(&self) -> Option<f64> {
            None
        }
        fn state(&self) -> PlayState {
            self.1
        }
        fn poll_events(&mut self) -> Vec<crate::player::PlayerEvent> {
            Vec::new()
        }
        fn set_video_rect(&mut self, _rect: VideoRect) {}
        fn stats(&self) -> crate::player::Stats {
            Default::default()
        }
        fn stop(&mut self) {}
    }

    #[test]
    fn a_preview_that_failed_is_loaded_again_after_a_while() {
        let loads = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut video = Video { player: Some(Box::new(Loads(loads.clone(), PlayState::Failed))), url: Some("https://x/dr1.m3u8".into()), ..Video::default() };
        let mut r = PreviewRetry::default();
        r.watch(&mut video, 1000);
        r.watch(&mut video, 999 + AGAIN_MS);
        assert_eq!(loads.get(), 0);
        r.watch(&mut video, 1000 + AGAIN_MS);
        assert_eq!(loads.get(), 1);
        // Still failed: the wait starts over
        r.watch(&mut video, 1500 + AGAIN_MS);
        assert_eq!(loads.get(), 1);
        // It plays: nothing to do, also when it fails much later
        video.player = Some(Box::new(Loads(loads.clone(), PlayState::Playing)));
        r.watch(&mut video, 9 * AGAIN_MS);
        video.player = Some(Box::new(Loads(loads.clone(), PlayState::Failed)));
        r.watch(&mut video, 10 * AGAIN_MS);
        assert_eq!(loads.get(), 1);
    }

    #[test]
    fn ok_plays_a_single_title_and_opens_the_rest() {
        let ep = item("episode", "/episode/testprogram_7");
        assert_eq!(tile_route(&ep, None, true), TileRoute::Play);
        // The setting says open the page first
        assert_eq!(tile_route(&ep, None, false), TileRoute::Page);
        // A series, a link, "Se alle": never played from a tile
        for kind in ["show", "season", "link", "channel", "more"] {
            assert_eq!(tile_route(&item(kind, "/x"), None, true), TileRoute::Page, "{kind}");
        }
        let all = Item { list: Some(Box::default()), ..item("program", "/p") };
        assert_eq!(tile_route(&all, None, true), TileRoute::Page);
        // Se videre plays anything that can play, but not a series
        assert_eq!(tile_route(&item("link-ish", "/x"), Some(UserList::Continue), true), TileRoute::Play);
        assert_eq!(tile_route(&item("show", "/x"), Some(UserList::Continue), true), TileRoute::Page);
        assert_eq!(tile_route(&item("show", "/x"), Some(UserList::Bookmarks), true), TileRoute::Page);
    }

    #[test]
    fn a_tile_panel_follows_the_setting_and_skips_what_is_not_a_programme() {
        let ep = item("episode", "/episode/testprogram_7");
        let labels = |c: &PanelContent<PanelAct>| c.buttons.iter().map(|b| b.0.clone()).collect::<Vec<_>>();
        let c = tile_panel_content(&ep, None, OpenWith::Open, true).unwrap();
        assert_eq!(labels(&c), ["Afspil", "Åbn programside", "Tilføj til Min liste"]);
        let c = tile_panel_content(&ep, None, OpenWith::Open, false).unwrap();
        assert_eq!(labels(&c), ["Åbn", "Tilføj til Min liste"]);
        let c = tile_panel_content(&item("program", "/p/x"), Some(UserList::Bookmarks), OpenWith::Open, true).unwrap();
        assert_eq!(labels(&c), ["Afspil", "Åbn programside", "Fjern fra Min liste"]);
        assert!(tile_panel_content(&item("link", "/l"), None, OpenWith::Open, true).is_none());
        assert!(tile_panel_content(&item("channel", "/kanal/1"), None, OpenWith::Open, true).is_none());
    }

    #[test]
    fn a_programmes_buttons_become_the_apps_actions() {
        assert!(matches!(programme_action(ProgrammeAction::WatchLive(3)), Action::PlayLive(3)));
        let p = ProgrammeItem { id: "55".into(), kind: "episode", title: "Titel".into(), subtitle: "DR1 · 20:45 – 21:30".into(), path: "/episode/t_55".into(), description: String::new(), duration_s: 2700, image: String::new() };
        match programme_action(ProgrammeAction::PlayOnDemand(p.clone())) {
            Action::PlayVod { item, from: None, playlist } => assert_eq!((item.id.as_str(), item.duration, playlist.len()), ("55", 2700, 0)),
            _ => panic!("on demand plays the programme"),
        }
        let s = StartOver { item: p, from_s: 0, logo_url: String::new(), channel_id: "1".into() };
        assert!(matches!(programme_action(ProgrammeAction::StartOver(s)), Action::PlayVod { from: Some(f), .. } if f == 0.0));
    }
}
