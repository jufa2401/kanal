//! The shell (the TV's app.rs, = main.ts): the section menu, the screen stack, keys and mouse routed to the screen in
//! front, the actions screens ask for, the live data, the login's events, toasts, and the one video player under the
//! window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kanal_core::api::account::PersonalEvent;
use kanal_core::api::auth::{KeepAlive, text};
use kanal_core::api::catalog::{self, Item, UserList};
use kanal_core::danish_time;
use kanal_core::jobs::{Jobs, Pending};
use kanal_core::live::state::EVENT_EARLY_MS;
use kanal_core::net::Net;
use kanal_core::prefetch::{self, PrefetchSoon, Target};
use kanal_core::settings::LivePage;
use kanal_core::{playstate, session};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chrome;
use crate::cli::Options;
use crate::display::{self, FrameRate, RefreshMatch};
use crate::lists::{self, ListJob};
use crate::media::{self, MediaSession};
use crate::nav::{Key, Section};
use crate::panel::{self, PanelKey, PanelState};
use crate::player::{self, PipEvent, PlayState, PlayerEvent};
use crate::screens::account::AccountScreen;
use crate::screens::detail::{DetailScreen, backdrop_url};
use crate::screens::grid::GridScreen;
use crate::screens::guide::GuideScreen;
use crate::screens::live::{LivePlayerScreen, LiveScreen};
use crate::screens::page::PageScreen;
use crate::screens::player::VodScreen;
use crate::screens::search::{SearchScreen, searcher};
use crate::screens::settings::SettingsScreen;
use crate::screens::{Action, Env, Live, Screen, TileRoute, Video, tile_route};
use crate::theme;
use crate::ui::{Images, Ui, Wake};

/// Hover is ignored this long after a key (rows scrolling under a resting pointer must not steal the focus)
const HOVER_AFTER_KEY_MS: u64 = 400;
const TOAST_MS: u64 = 3500;
/// How long the volume indicator stays after a key or the wheel
const VOLUME_OSD_MS: u64 = 1200;
/// A press held this long on a tile is the right-click (the info panel)
const LONG_PRESS_MS: u64 = 500;

/// DR sends other pages after a login or logout: the catalogue's sections are built when they are next shown. The current
/// one is built here when pages cover it (`covered`), as going back to it does not build it.
fn forget_catalogue(roots: &mut [Option<Box<dyn Screen>>], current: Section, covered: bool) {
    for s in [Section::Forside, Section::Kategorier, Section::Born] {
        if s != current {
            roots[s.index()] = None;
        } else if covered {
            roots[s.index()] = Some(section_screen(s));
        }
    }
}

/// The section's own screen
fn section_screen(s: Section) -> Box<dyn Screen> {
    match s {
        // Forside is kept for the next start and drawn at once then (page.ts `keep`)
        Section::Forside => Box::new(PageScreen::new("/").keeping(kanal_core::api::store::keys::FORSIDE)),
        Section::Kategorier | Section::Born => Box::new(PageScreen::new(s.page_path().unwrap_or("/"))),
        // Live-siden: the channel list or the Tv-guide
        Section::Live => match session::settings().live_page() {
            LivePage::Guide => Box::new(GuideScreen::new()),
            LivePage::List => Box::new(LiveScreen::new()),
        },
        Section::Guide => Box::new(GuideScreen::new()),
        Section::Sog => Box::new(SearchScreen::new()),
        Section::Konto => Box::new(AccountScreen::new()),
        Section::Indstillinger => Box::new(SettingsScreen::new()),
    }
}

/// What a click on a channel item opens: the number its path ends in ("/kanal/dr1_20875"), else its id (a UUID);
/// `Live::channel_index` takes either
pub fn channel_id_of(item: &Item) -> String {
    kanal_core::api::schedules::channel_ref(&item.path, &item.id)
}

/// Starts the app was asked for on the command line, done once the data they need is here
#[derive(Default)]
struct Startup {
    play_channel: Option<String>,
    open: Option<String>,
    play_path: Option<String>,
    fullscreen: bool,
    pip: bool,
}

pub struct KanalApp {
    opts: Options,
    focus: FocusHandle,
    jobs: Jobs,
    video: Video,
    live: Live,
    images: Images,
    section: Section,
    roots: Vec<Option<Box<dyn Screen>>>,
    stack: Vec<Box<dyn Screen>>,
    menu_focused: bool,
    /// The login page pushed for a title (`playItem`): popped once logged in
    login_page: Option<usize>,
    toast: Option<(String, u64)>,
    /// Wheel movement over a player not yet turned into volume steps (px)
    wheel_px: f32,
    /// The volume indicator (YouTube's: icon and level at the top) shows until then (mono ms)
    volume_osd: Option<u64>,
    /// The volume slider is being dragged
    volume_drag: bool,
    started: Instant,
    last_key_ms: u64,
    last_stats_ms: u64,
    events: Option<Receiver<PersonalEvent>>,
    login_ended: Arc<AtomicBool>,
    _keep_alive: Option<KeepAlive>,
    startup: Startup,
    /// Where the mouse last was: a move event at the same spot (GPUI sends some on redraws) does not show the bar
    last_mouse: Option<(f32, f32)>,
    /// The pointer is hidden over a full-screen player whose bar has gone (shown again by the next real move)
    cursor_hidden: bool,
    /// Client-side decorations (`chrome`): the left button went down on the title bar's empty space; the next move
    /// with it held moves the window (a plain click stays a click)
    drag_armed: bool,
    /// The system's media keys and Now Playing
    media: MediaSession,
    /// The info panel in front of the screen (right-click, long press, the i key, MERE)
    panel: Option<PanelState>,
    /// Min liste changes DR is answering, and a press waiting to be long enough
    list_jobs: Vec<Pending<String>>,
    /// A finished live event's recording, its page being looked up (DR gives its path, not its item: the new backend
    /// knows items by UUID); it plays when found
    recording: Pending<Option<Item>>,
    press: Option<(usize, usize, u64)>,
    /// A long press opened a panel: the click that ends it is not a click
    suppress_click: bool,
    /// The tile the focus rests on has its page fetched ahead (`prefetch_seen`: what was last noted)
    prefetch: PrefetchSoon,
    prefetch_seen: Option<String>,
    ahead: Pending<Option<String>>,
    /// The window's width at the last frame (the backdrop is asked for at the size the page will draw it)
    vw: f32,
    /// The display's refresh rate matched to the video in full screen
    refresh: RefreshMatch,
    /// The playing video's frames per second, as AVPlayer measures them (noisy: 23 to 28 for 25 fps)
    frame_rate: FrameRate,
    _tasks: Vec<Task<()>>,
}

impl KanalApp {
    pub fn new(opts: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // Workers wake the UI thread when a job or a picture is done
        let (wake_tx, wake_rx) = unbounded::<()>();
        let wake_tx = Arc::new(Mutex::new(wake_tx));
        let wake: Wake = Arc::new(move || {
            let _ = wake_tx.lock().map(|t| t.unbounded_send(()));
        });
        {
            let w = wake.clone();
            kanal_core::jobs::set_wake_hook(move || w());
        }
        let jobs = Jobs::new(Net::new(), 4);

        let services = session::get();
        let login_ended = Arc::new(AtomicBool::new(false));
        if let Some(s) = services {
            let (flag, account, w) = (login_ended.clone(), s.account.clone(), wake.clone());
            s.auth.on_login_ended(move || {
                flag.store(true, Ordering::SeqCst);
                account.login_changed();
                w();
            });
            if s.auth.is_logged_in() {
                // DR's positions into the resume store
                let _ = jobs.run(|_| playstate::sync_watched());
            }
        }
        let section = opts.section;
        let startup = Startup { play_channel: opts.play.clone(), open: opts.open.clone(), play_path: opts.play_path.clone(), fullscreen: opts.fullscreen, pip: opts.pip };
        let mut app = KanalApp {
            focus,
            jobs,
            video: Video { audio: crate::audio::Audio::load(&session::store()), ..Video::default() },
            live: Live::default(),
            images: Images::start(6, wake.clone()),
            media: MediaSession::start(wake),
            refresh: RefreshMatch::default(),
            frame_rate: FrameRate::default(),
            section,
            roots: Section::ALL.iter().map(|_| None).collect(),
            stack: Vec::new(),
            menu_focused: true,
            login_page: None,
            toast: None,
            wheel_px: 0.0,
            volume_osd: None,
            volume_drag: false,
            started: Instant::now(),
            last_key_ms: 0,
            last_stats_ms: 0,
            events: services.map(|s| s.account.subscribe()),
            login_ended,
            _keep_alive: services.map(|s| s.auth.keep_alive()),
            startup,
            opts,
            last_mouse: None,
            cursor_hidden: false,
            drag_armed: false,
            panel: None,
            list_jobs: Vec::new(),
            recording: Pending::none(),
            press: None,
            suppress_click: false,
            prefetch: PrefetchSoon::default(),
            prefetch_seen: None,
            ahead: Pending::none(),
            vw: 1280.0,
            _tasks: Vec::new(),
        };
        app.switch_section(section, window, cx);

        // The loop: a tick when a worker wakes it or when the screen in front wants one
        app._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let mut rx: UnboundedReceiver<()> = wake_rx;
            loop {
                let ms = this.update(cx, |app, _| app.tick_ms()).unwrap_or(1000);
                let timer = cx.background_executor().timer(Duration::from_millis(ms));
                futures::future::select(Box::pin(timer), rx.next()).await;
                while rx.try_recv().is_ok() {}
                if this.update_in(cx, |app, window, cx| app.tick(window, cx)).is_err() {
                    break;
                }
            }
        }));
        app
    }

    fn mono(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn tick_ms(&self) -> u64 {
        let mut ms = self.top().map_or(1000, |s| s.tick_ms()).min(1000);
        if self.toast.is_some() || self.volume_osd.is_some() || self.prefetch_seen.is_some() {
            ms = ms.min(250);
        }
        if self.press.is_some() {
            ms = ms.min(100);
        }
        ms.max(16)
    }

    fn top(&self) -> Option<&dyn Screen> {
        match self.stack.last() {
            Some(s) => Some(s.as_ref()),
            None => self.roots[self.section.index()].as_deref(),
        }
    }

    /// Runs `f` on the screen in front with the app's services; returns its result and the actions it asked for
    fn with_top<R>(&mut self, f: impl FnOnce(&mut dyn Screen, &mut Env) -> R) -> (Option<R>, Vec<Action>) {
        let mono_ms = self.mono();
        let mut env = Env { jobs: &self.jobs, video: &mut self.video, live: &mut self.live, actions: Vec::new(), now_ms: danish_time::now_ms(), mono_ms };
        let top = match self.stack.last_mut() {
            Some(s) => Some(s),
            None => self.roots[self.section.index()].as_mut(),
        };
        let r = top.map(|s| f(s.as_mut(), &mut env));
        (r, env.actions)
    }

    fn act(&mut self, actions: Vec<Action>, window: &mut Window, cx: &mut Context<Self>) {
        let mut queue = actions;
        // Actions may lead to more (a screen shown asks for something at once)
        for _ in 0..8 {
            if queue.is_empty() {
                break;
            }
            let mut more = Vec::new();
            for a in std::mem::take(&mut queue) {
                more.extend(self.apply(a, window, cx));
            }
            queue = more;
        }
        self.sync_video();
        cx.notify();
    }

    fn apply(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) -> Vec<Action> {
        match a {
            Action::OpenIn(item, list) => self.open_tile(item, list),
            Action::OpenPage(item) => self.open_item(item),
            Action::Panel(content) => {
                self.panel = Some(PanelState::new(content));
                Vec::new()
            }
            Action::AddToList(item) => {
                let job = lists::add(&self.jobs, &item);
                self.list_job(job);
                Vec::new()
            }
            Action::RemoveFromList(list, item) => {
                let job = lists::remove(&self.jobs, list, &item);
                self.list_job(job);
                Vec::new()
            }
            Action::Mark { items, mark, title } => {
                // Kept at once (the page works out its checks, count, badge and Afspil from it); DR is told behind it
                let before = kanal_core::marking::apply(playstate::resume(), &items, mark);
                self.show_toast(&kanal_core::marking::toast(title.as_deref(), mark));
                if let Some(job) = lists::report_marks(&self.jobs, before, &items, mark) {
                    self.list_jobs.push(job);
                }
                for s in self.roots.iter_mut().flatten() {
                    s.watched_changed();
                }
                for s in &mut self.stack {
                    s.watched_changed();
                }
                Vec::new()
            }
            Action::Push(s) => self.push(s),
            Action::Back => self.back(window, cx),
            Action::ToggleFullScreen => {
                window.toggle_fullscreen();
                Vec::new()
            }
            Action::ToggleMute => {
                // The speaker button (or OK on it): its icon shows the change, no indicator
                self.change_audio(|a| a.toggle_mute(), false);
                Vec::new()
            }
            Action::PlayVod { item, playlist, from } => {
                if session::logged_in() || self.opts.no_login_gate {
                    self.push(Box::new(VodScreen::new(item, playlist, from)))
                } else {
                    // Logged out: the login first (main.ts `playItem`); nothing plays after it
                    self.show_toast(text::LOGIN_TO_PLAY);
                    if self.login_page.is_none() {
                        let out = self.push(Box::new(AccountScreen::new()));
                        self.login_page = Some(self.stack.len() - 1);
                        out
                    } else {
                        Vec::new()
                    }
                }
            }
            Action::PlayLive(i) => self.push(Box::new(LivePlayerScreen::new(i))),
            Action::Toast(t) => {
                self.show_toast(&t);
                Vec::new()
            }
            Action::LoginChanged => self.login_changed(window, cx),
            Action::RebuildLive => {
                self.roots[Section::Live.index()] = None;
                Vec::new()
            }
        }
    }

    /// OK on a tile (`list`: the user's list its row is, if any): a single title, or anything in Se videre, plays at once
    /// unless Indstillinger › "OK på et afsnit" says to open the page first; everything else opens
    fn open_tile(&mut self, item: Item, list: Option<UserList>) -> Vec<Action> {
        match tile_route(&item, list, session::settings().ok_plays()) {
            TileRoute::Play => vec![Action::PlayVod { item, playlist: Vec::new(), from: None }],
            TileRoute::Page => self.open_item(item),
        }
    }

    fn list_job(&mut self, job: ListJob) {
        match job {
            ListJob::Toast(t) => self.show_toast(&t),
            ListJob::Run(p) => self.list_jobs.push(p),
        }
    }

    /// The TV's `open_item`: a list's grid, a channel, a live event, a link page, a detail page
    fn open_item(&mut self, item: Item) -> Vec<Action> {
        if let Some(row) = item.list.clone() {
            return self.push(Box::new(GridScreen::new(*row)));
        }
        if item.kind == "channel" || item.path.starts_with("/kanal/") {
            return match self.live.channel_index(&channel_id_of(&item)) {
                Some(i) => self.push(Box::new(LivePlayerScreen::new(i))),
                None => {
                    self.show_toast("Kanalen findes ikke i listen over live-kanaler.");
                    Vec::new()
                }
            };
        }
        if let Some(e) = &item.event {
            let now = danish_time::now_ms();
            if now >= e.start - EVENT_EARLY_MS && now < e.end {
                match self.live.channel_index(&e.channel_id) {
                    Some(i) => return self.push(Box::new(LivePlayerScreen::new(i))),
                    None => self.show_toast(&format!("\"{}\" sendes nu, men kanalen findes ikke i listen over live-kanaler.", item.title)),
                }
            } else if now >= e.end && !e.vod_id.is_empty() {
                // Over: the recording, by its page (`vod_id` is the recording's path)
                let path = e.vod_id.clone();
                self.recording = self.jobs.run(move |net: &Net| catalog::item_at(net, &path));
            } else if now >= e.end {
                self.show_toast(&format!("\"{}\" er slut, og DR har ikke lagt den ud endnu.", item.title));
            } else {
                self.show_toast("Programsider kommer snart.");
            }
            return Vec::new();
        }
        if item.kind == "link" {
            return self.push(Box::new(PageScreen::new(&item.path)));
        }
        if catalog::opens_detail(&item) {
            // A page already in front (the player's "Gå til programsiden") is not opened twice
            if self.top().and_then(|s| s.path()) != Some(item.path.as_str()) {
                return self.push(Box::new(DetailScreen::new(&item.path)));
            }
        }
        Vec::new()
    }

    fn push(&mut self, mut screen: Box<dyn Screen>) -> Vec<Action> {
        let (_, mut out) = self.with_top(|s, env| s.hide(env));
        let mono_ms = self.mono();
        let mut env = Env { jobs: &self.jobs, video: &mut self.video, live: &mut self.live, actions: Vec::new(), now_ms: danish_time::now_ms(), mono_ms };
        screen.show(&mut env);
        out.extend(env.actions);
        self.stack.push(screen);
        self.menu_focused = false;
        out
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Action> {
        if self.stack.is_empty() {
            // On a section: the menu, then Forside
            if !self.menu_focused {
                self.menu_focused = true;
            } else if self.section != Section::Forside {
                self.switch_section(Section::Forside, window, cx);
            }
            return Vec::new();
        }
        let (_, mut out) = self.with_top(|s, env| s.hide(env));
        self.stack.pop();
        if self.login_page.is_some_and(|i| i >= self.stack.len()) {
            self.login_page = None;
        }
        let (_, more) = self.with_top(|s, env| s.show(env));
        out.extend(more);
        out
    }

    fn switch_section(&mut self, s: Section, window: &mut Window, cx: &mut Context<Self>) {
        let mut out = Vec::new();
        while !self.stack.is_empty() {
            let (_, a) = self.with_top(|s, env| s.hide(env));
            out.extend(a);
            self.stack.pop();
        }
        self.login_page = None;
        if s != self.section || self.roots[s.index()].is_none() {
            let (_, a) = self.with_top(|sc, env| sc.hide(env));
            out.extend(a);
        }
        self.section = s;
        if self.roots[s.index()].is_none() {
            self.roots[s.index()] = Some(section_screen(s));
        }
        let (_, a) = self.with_top(|sc, env| sc.show(env));
        out.extend(a);
        self.sync_video();
        if !out.is_empty() {
            self.act(out, window, cx);
        }
        cx.notify();
    }

    /// No screen in front shows video: the player stops (the TV's `sync_video`)
    fn sync_video(&mut self) {
        let wants = self.top().and_then(|s| s.video_rect(1280.0, 720.0)).is_some();
        if !wants {
            self.video.stop();
        }
    }

    /// Logged in or out: DR sends other pages, so what was fetched is forgotten and the catalogue built again
    fn login_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Action> {
        kanal_core::api::cache::cache().clear();
        playstate::playback_cache().clear();
        searcher().clear();
        self.live.guide_cache.clear();
        if session::logged_in() {
            let _ = self.jobs.run(|_| playstate::sync_watched());
        }
        forget_catalogue(&mut self.roots, self.section, !self.stack.is_empty());
        // Logged in from the login page on top: back to where the user was
        if session::logged_in() && self.login_page.is_some_and(|i| i + 1 == self.stack.len()) {
            self.login_page = None;
            return self.back(window, cx);
        }
        if self.stack.is_empty() && self.section.page_path().is_some() {
            self.roots[self.section.index()] = None;
            self.switch_section(self.section, window, cx);
        }
        Vec::new()
    }

    /// Changes the user's volume or mute: the player hears it, the store keeps it, a toast shows the level
    fn change_audio(&mut self, f: impl FnOnce(&mut crate::audio::Audio), indicator: bool) {
        let mut a = self.video.audio;
        f(&mut a);
        self.video.set_audio(a);
        // A drag saves once, when it ends
        if !self.volume_drag {
            a.save(&session::store());
        }
        if indicator {
            self.volume_osd = Some(self.mono() + VOLUME_OSD_MS);
        }
    }

    /// A press or drag on the volume slider: the level under the pointer
    pub fn volume_drag_to(&mut self, level: f64, cx: &mut Context<Self>) {
        self.volume_drag = true;
        self.change_audio(|a| a.set(level), false);
        cx.notify();
    }

    /// The button let go after a drag on the slider: the level is kept
    pub fn volume_drag_end(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.volume_drag) {
            self.video.audio.save(&session::store());
            cx.notify();
        }
    }

    /// The wheel over a player's picture or speaker button: a notch (or 40 px of a trackpad's scroll) is a step,
    /// up is louder
    pub fn volume_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        self.wheel_px += f32::from(ev.delta.pixel_delta(px(40.0)).y);
        let steps = (self.wheel_px / 40.0).trunc() as i32;
        if steps != 0 {
            self.wheel_px -= steps as f32 * 40.0;
            self.change_audio(|a| a.nudge(steps), true);
            cx.notify();
        }
    }

    fn show_toast(&mut self, t: &str) {
        eprintln!("kanal: toast: {t}");
        self.toast = Some((t.to_string(), self.mono() + TOAST_MS));
    }

    /// Every wake-up and timer: data in, the screen in front updated, drawn when something changed
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.video.player.is_none() {
            match player::create(window) {
                Ok(p) => self.video.player = Some(p),
                Err(e) => eprintln!("kanal: no video player: {e}"),
            }
        }
        let mut pip_events = Vec::new();
        if let Some(p) = self.video.player.as_mut() {
            for ev in p.poll_events() {
                eprintln!("kanal: player {ev:?} at {:.1}s (position {:.2}s)", self.started.elapsed().as_secs_f32(), p.position().unwrap_or(0.0));
                if let PlayerEvent::Pip(e) = ev {
                    pip_events.push(e);
                }
            }
        }
        for e in pip_events {
            match e {
                PipEvent::Failed(why) => self.show_toast(&why),
                // The player has shown the window again; GPUI's window is the active one
                PipEvent::Restored => window.activate_window(),
                PipEvent::Started | PipEvent::Stopped => {}
            }
            changed = true;
        }
        if self.startup.fullscreen {
            self.startup.fullscreen = false;
            if !window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        }
        if self.startup.pip && self.video.url.is_some() && self.video.state() == PlayState::Playing {
            self.startup.pip = false;
            self.toggle_pip(cx);
        }
        changed |= self.images.drain();
        // A failed picture due again: drawing asks for it
        changed |= self.images.retry_in().is_some_and(|d| d.is_zero());
        let now_ms = danish_time::now_ms();
        changed |= self.live.tick(&self.jobs, now_ms);
        let mut actions = Vec::new();
        if let Some(rx) = &self.events {
            for ev in rx.try_iter().collect::<Vec<_>>() {
                match ev {
                    PersonalEvent::LoginChanged => actions.push(Action::LoginChanged),
                    PersonalEvent::RefreshPersonal | PersonalEvent::ListChanged(_) => {
                        let listed = if let PersonalEvent::ListChanged(c) = &ev { Some(kanal_core::session::list_change(c)) } else { None };
                        for s in self.roots.iter_mut().flatten().chain(self.stack.iter_mut()) {
                            s.refresh_personal();
                            if let Some(c) = &listed {
                                s.list_changed(c.list, &c.item.id, c.index);
                            }
                        }
                    }
                }
            }
        }
        if self.login_ended.swap(false, Ordering::SeqCst) {
            self.show_toast(text::ENDED);
        }
        // DR's answers to Tilføj til / Fjern fra Min liste
        for job in &mut self.list_jobs {
            if let Some(answer) = job.poll() {
                let t = answer.unwrap_or_else(|e| e);
                if !t.is_empty() {
                    self.toast = Some((t, self.started.elapsed().as_millis() as u64 + TOAST_MS));
                    changed = true;
                }
            }
        }
        self.list_jobs.retain(|j| j.waiting());
        // A press held on a tile is the right-click
        if let Some((row, col, at)) = self.press
            && self.mono().saturating_sub(at) >= LONG_PRESS_MS
        {
            self.press = None;
            let (used, more) = self.with_top(|s, env| s.info(Some((row, col)), env));
            if used == Some(true) {
                self.suppress_click = true;
                self.menu_focused = false;
                changed = true;
                actions.extend(more);
            }
        }
        self.prefetching();
        // The media keys, AirPods, Control Center: to the screen in front
        for cmd in media::drain() {
            let (used, more) = self.with_top(|s, env| s.remote(cmd, env));
            if used != Some(true) {
                eprintln!("kanal: remote command {cmd:?}: nothing to do here");
            }
            changed = true;
            actions.extend(more);
        }
        let (r, more) = self.with_top(|s, env| s.update(env));
        changed |= r.unwrap_or(false);
        actions.extend(more);
        let mono = self.mono();
        let bar_gone = self.top().is_some_and(|s| s.full_screen() && !s.controls_shown(mono));
        if bar_gone && !self.cursor_hidden {
            self.cursor_hidden = true;
            hide_pointer_until_moved();
        } else if !bar_gone {
            self.cursor_hidden = false;
        }
        if let Some((_, until)) = &self.toast
            && self.mono() >= *until
        {
            self.toast = None;
            changed = true;
        }
        if self.volume_osd.is_some_and(|until| self.mono() >= until) {
            self.volume_osd = None;
            changed = true;
        }
        self.startup_actions(&mut actions);
        match self.recording.poll() {
            Some(Ok(Some(item))) => actions.push(Action::PlayVod { item, playlist: Vec::new(), from: None }),
            Some(Ok(None)) => self.show_toast("Optagelsen findes ikke hos DR."),
            Some(Err(e)) => {
                eprintln!("kanal: recording: {e}");
                self.show_toast("Kunne ikke hente optagelsen.");
            }
            None => {}
        }
        if !actions.is_empty() {
            self.act(actions, window, cx);
        }
        self.match_refresh(window, cx);
        let now_playing = if self.video.url.is_some() { self.top().and_then(|s| s.now_playing(&self.live, danish_time::now_ms())) } else { None };
        self.media.update(now_playing, self.mono(), &self.jobs);
        let mono = self.mono();
        if self.opts.stats && mono.saturating_sub(self.last_stats_ms) >= 5000 {
            self.last_stats_ms = mono;
            self.print_stats();
        }
        if let Some(q) = self.opts.quit_after
            && self.started.elapsed() >= Duration::from_secs(q)
        {
            self.print_stats();
            cx.quit();
        }
        if changed {
            cx.notify();
        }
    }

    /// Once the focus has rested on a tile: its page is fetched into the cache (opening it is then instant), and the
    /// page's backdrop picture is asked for when there is memory for it (main.ts `onPageAhead`)
    fn prefetching(&mut self) {
        let item = if self.menu_focused || self.panel.is_some() { None } else { self.top().and_then(|s| s.prefetch_item()) };
        let seen = item.as_ref().map(|i| format!("{}|{}", i.id, i.path));
        let now = self.mono();
        if seen != self.prefetch_seen {
            self.prefetch.soon(item.as_ref(), now);
            self.prefetch_seen = seen;
        }
        if let Some(target) = self.prefetch.poll(now)
            && !self.ahead.waiting()
        {
            let vw = self.vw;
            self.ahead = self.jobs.run(move |net: &Net| match target {
                Target::Page(path) => Ok(catalog::get_page(net, &path).ok().and_then(|p| p.item).map(|it| backdrop_url(&it, vw)).filter(|u| !u.is_empty())),
                Target::List(row) => Ok(catalog::get_list_page(net, *row, 1).ok().and(None)),
            });
        }
        if let Some(Ok(Some(url))) = self.ahead.poll() {
            let available = prefetch::memory_available_kb();
            if prefetch::memory_ok(available) {
                let _ = self.images.get(&url);
            } else {
                eprintln!("kanal: prefetch: no backdrop ({available:?} kB available)");
            }
        }
    }

    /// The command line's --play / --open / --play-path, once their data is here
    fn startup_actions(&mut self, actions: &mut Vec<Action>) {
        if let Some(path) = self.startup.open.take() {
            actions.push(Action::Push(Box::new(DetailScreen::new(&path))));
        }
        if let Some(path) = self.startup.play_path.take() {
            actions.push(Action::Push(Box::new(DetailScreen::new(&path).autoplay())));
        }
        if self.live.loaded
            && let Some(want) = self.startup.play_channel.take()
        {
            match self.live.state.channels.iter().position(|c| c.title.eq_ignore_ascii_case(&want)) {
                Some(i) => actions.push(Action::PlayLive(i)),
                None => eprintln!("kanal: --play {want}: no such channel"),
            }
        }
    }

    /// Full screen with a video of a known frame rate: the display at a rate that fits it (Tilpas skærmens Hz)
    fn match_refresh(&mut self, window: &Window, cx: &App) {
        let playing = self.video.url.is_some() && window.is_fullscreen() && self.top().is_some_and(|s| s.full_screen());
        if !(playing && display::enabled()) {
            self.refresh.update(None);
            self.frame_rate.clear();
            return;
        }
        // Until the rate is known (a channel just tuned) or while in PiP, the display stays as it is
        let Some(p) = self.video.player.as_ref().filter(|p| !p.pip_active()) else { return };
        if let Some(f) = p.stats().frame_rate {
            self.frame_rate.push(f);
        }
        let id = window.display(cx).map(|d| u64::from(d.id()) as u32);
        if let (Some(id), Some(fps)) = (id, self.frame_rate.nominal()) {
            self.refresh.update(Some((id, fps)));
        }
    }

    /// Picture in picture on or off (Vindue › Billede i billede, P in a player)
    pub fn toggle_pip(&mut self, cx: &mut Context<Self>) {
        // A page's preview clip is no video to take along
        let watching = !self.top().is_some_and(|s| s.clip_playing());
        match self.video.p().filter(|_| watching) {
            Some(p) => {
                let on = !p.pip_active();
                eprintln!("kanal: picture in picture {}", if on { "on" } else { "off" });
                if let Err(e) = p.set_pip(on) {
                    self.show_toast(&e);
                }
            }
            None => self.show_toast("Billede i billede virker, når der afspilles noget."),
        }
        cx.notify();
    }

    fn print_stats(&self) {
        if let (Some(p), Some(url)) = (&self.video.player, &self.video.url) {
            eprintln!(
                "kanal: stats t={:.0}s state={:?} pos={:?} {} url={url}",
                self.started.elapsed().as_secs_f32(),
                p.state(),
                p.position().map(|x| (x * 10.0).round() / 10.0),
                p.stats().line()
            );
        }
    }

    // ---- input

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let name = ks.key.as_str();
        // ⌘Q, ⌘F, ⌃⌘F … are the menu's key bindings (main.rs)
        if ks.modifiers.platform {
            return;
        }
        self.last_key_ms = self.mono();
        // The info panel takes every key while it is open (the screen under it waits)
        if self.panel.is_some() {
            let result = if name == "i" { Some(PanelKey::Closed) } else { Key::from_name(name).and_then(|k| self.panel.as_mut().map(|p| p.key(k))) };
            match result {
                Some(PanelKey::Closed) => self.panel = None,
                Some(PanelKey::Press(act)) => {
                    self.panel = None;
                    self.act(vec![panel::into_action(act)], window, cx);
                }
                Some(PanelKey::Used) | None => {}
            }
            cx.notify();
            return;
        }
        let full = self.top().is_some_and(|s| s.full_screen());
        if full && name == "f" {
            window.toggle_fullscreen();
            return;
        }
        // Sound in a player: + and − turn it (= is + without shift on US keyboards), M mutes
        if full && !ks.modifiers.control && !ks.modifiers.alt {
            let steps = match name {
                "+" | "=" => Some(1),
                "-" => Some(-1),
                _ => None,
            };
            if let Some(s) = steps {
                self.change_audio(|a| a.nudge(s), true);
                cx.notify();
                return;
            }
            if name == "m" {
                self.change_audio(|a| a.toggle_mute(), true);
                cx.notify();
                return;
            }
        }
        // Esc in a player leaves the OS's full screen first (as other video players do); a second Esc goes back
        if full && name == "escape" && window.is_fullscreen() {
            window.toggle_fullscreen();
            return;
        }
        if full && name == "p" {
            self.toggle_pip(cx);
            return;
        }
        // Typed text first (Søg; the live player's 1-4), unless it is a navigation key
        let navigation = matches!(name, "left" | "right" | "up" | "down" | "enter" | "escape" | "backspace" | "tab");
        if !navigation
            && !ks.modifiers.control
            && let Some(ch) = ks.key_char.clone()
        {
            let (used, actions) = self.with_top(|s, env| s.typed(&ch, env));
            if used == Some(true) {
                self.menu_focused = false;
                self.act(actions, window, cx);
                return;
            }
        }
        // i: the info panel of what is in focus (Søg types it)
        if name == "i" && !ks.modifiers.control && !ks.modifiers.alt && !self.menu_focused {
            let (used, actions) = self.with_top(|s, env| s.info(None, env));
            if used == Some(true) {
                self.act(actions, window, cx);
            }
            return;
        }
        let Some(key) = Key::from_name(name) else { return };
        if self.menu_focused && self.stack.is_empty() {
            match key {
                Key::Left | Key::Right => {
                    let i = self.section.index();
                    let j = if key == Key::Left { i.checked_sub(1) } else { (i + 1 < Section::ALL.len()).then_some(i + 1) };
                    if let Some(j) = j {
                        self.switch_section(Section::ALL[j], window, cx);
                    }
                }
                Key::Down | Key::Enter => {
                    if self.top().is_some_and(|s| s.can_focus()) {
                        self.menu_focused = false;
                    }
                }
                Key::Back | Key::Delete => {
                    let a = self.back(window, cx);
                    self.act(a, window, cx);
                }
                Key::Up | Key::Space => {}
            }
            cx.notify();
            return;
        }
        let (used, actions) = self.with_top(|s, env| s.key(key, env));
        if used != Some(true) {
            match key {
                Key::Up if self.stack.is_empty() => self.menu_focused = true,
                Key::Back | Key::Delete => {
                    let a = self.back(window, cx);
                    self.act(a, window, cx);
                }
                _ => {}
            }
        }
        self.act(actions, window, cx);
    }

    /// A click on (row, col) of the screen in front
    pub fn click(&mut self, row: usize, col: usize, double: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The mouse-up of a long press that opened the panel is not a click
        if std::mem::take(&mut self.suppress_click) {
            return;
        }
        self.menu_focused = false;
        let (_, actions) = self.with_top(|s, env| s.click(row, col, double, env));
        self.act(actions, window, cx);
    }

    /// A right-click on the thing at (row, col): its info panel
    pub fn info_at(&mut self, row: usize, col: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (used, actions) = self.with_top(|s, env| s.info(Some((row, col)), env));
        if used == Some(true) {
            self.menu_focused = false;
            self.act(actions, window, cx);
        }
    }

    /// The left button went down on (row, col): held long enough it is a right-click
    pub fn press_start(&mut self, row: usize, col: usize) {
        self.suppress_click = false;
        self.press = Some((row, col, self.mono()));
    }

    pub fn press_end(&mut self) {
        self.press = None;
    }

    /// A button of the info panel was clicked
    pub fn panel_press(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let act = self.panel.as_ref().and_then(|p| p.button(i));
        self.panel = None;
        if let Some(a) = act {
            self.act(vec![panel::into_action(a)], window, cx);
        }
        cx.notify();
    }

    pub fn panel_hover(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.panel.as_mut().is_some_and(|p| p.hover(i)) {
            cx.notify();
        }
    }

    pub fn panel_close(&mut self, cx: &mut Context<Self>) {
        self.panel = None;
        cx.notify();
    }

    pub fn hover(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        if self.mono().saturating_sub(self.last_key_ms) < HOVER_AFTER_KEY_MS {
            return;
        }
        let (moved, _) = self.with_top(|s, env| s.hover(row, col, env));
        // The pointer on the tile the screen's focus already rests on (the first one, after the menu was used) moves
        // nothing in the screen, but still takes the focus from the menu: else that tile never lights, and its preview
        // clip never starts
        if moved == Some(true) || (moved.is_some() && self.menu_focused) {
            self.menu_focused = false;
            cx.notify();
        }
    }

    /// The pointer on the player's seek bar (`screens/scrub.rs`)
    pub fn bar_mouse(&mut self, ev: crate::screens::scrub::BarMouse, cx: &mut Context<Self>) {
        let (r, _) = self.with_top(|s, env| s.bar_mouse(ev, env));
        if r != Some(false) {
            cx.notify();
        }
    }

    /// A press on the title bar's empty space, then a move with the button held: the compositor moves the window
    fn drag_move(&mut self, ev: &MouseMoveEvent, window: &mut Window) {
        if std::mem::take(&mut self.drag_armed) && ev.pressed_button == Some(MouseButton::Left) {
            window.start_window_move();
        }
    }

    /// Client-side decorations: the bar's empty space moves the window, a double click maximizes it, a right click
    /// opens the window menu. Buttons on the bar mark their presses (`prevent_default`) and stay buttons.
    fn title_bar<E: InteractiveElement + ParentElement + FluentBuilder>(&self, bar: E, buttons: bool, window: &Window, cx: &mut Context<Self>) -> E {
        if chrome::client_decorated(window).is_none() || window.is_fullscreen() {
            return bar;
        }
        let (start, end) = if buttons { (chrome::controls(window, cx, true), chrome::controls(window, cx, false)) } else { (None, None) };
        bar.on_mouse_down(
            MouseButton::Left,
            cx.listener(|app, ev: &MouseDownEvent, window, _| {
                if window.default_prevented() {
                    return;
                }
                if ev.click_count >= 2 {
                    app.drag_armed = false;
                    window.zoom_window();
                } else {
                    app.drag_armed = true;
                }
            }),
        )
        .on_mouse_down(MouseButton::Right, |ev, window, _| {
            if !window.default_prevented() {
                window.show_window_menu(ev.position);
            }
        })
        .on_mouse_move(cx.listener(|app, ev: &MouseMoveEvent, window, _| app.drag_move(ev, window)))
        .when_some(start, |d, c| d.child(div().absolute().left(px(16.0)).top_0().bottom_0().flex().items_center().child(c)))
        .when_some(end, |d, c| d.child(div().absolute().right(px(16.0)).top_0().bottom_0().flex().items_center().child(c)))
    }

    fn mouse_moved(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        if !real_move(self.last_mouse, (x, y)) {
            return;
        }
        self.last_mouse = Some((x, y));
        self.cursor_hidden = false;
        if !self.top().is_some_and(|s| s.full_screen()) {
            return;
        }
        let (r, _) = self.with_top(|s, env| s.mouse_moved(env));
        if r == Some(true) {
            cx.notify();
        }
    }

    // ---- drawing

    fn render_menu(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let menu_focused = self.menu_focused;
        let bar = div().relative();
        self.title_bar(bar, true, window, cx)
            .h(theme::MENU_H)
            .flex_none()
            .bg(theme::bg())
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .children(Section::ALL.into_iter().map(|s| {
                let current = s == self.section;
                let lit = current && menu_focused;
                div()
                    .id(SharedString::from(format!("menu-{}", s.index())))
                    .px(px(18.0))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .rounded(px(18.0))
                    .text_size(theme::MENU_TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if lit { theme::black(1.0) } else if current { theme::white(1.0) } else { theme::white(0.6) })
                    .when(lit, |d| d.bg(theme::white(1.0)))
                    .when(current && !lit, |d| d.bg(theme::white(0.12)))
                    .hover(|d| d.bg(theme::white(0.2)))
                    .cursor_pointer()
                    .child(s.label())
                    .on_any_mouse_down(|_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.switch_section(s, window, cx);
                        app.menu_focused = true;
                    }))
            }))
            .into_any_element()
    }

    fn render_back_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let bar = div().relative();
        self.title_bar(bar, true, window, cx)
            .h(theme::MENU_H)
            .flex_none()
            .bg(theme::bg())
            .flex()
            .items_center()
            // Right of the window's traffic lights
            .pl(px(84.0))
            .child(
                div()
                    .id("back")
                    .px(px(16.0))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .rounded(px(18.0))
                    .bg(theme::white(0.1))
                    .hover(|d| d.bg(theme::white(0.25)))
                    .cursor_pointer()
                    .text_size(px(17.0))
                    .child(format!("‹ {}", self.section.label()))
                    .on_any_mouse_down(|_, window, _| window.prevent_default())
                    .on_click(cx.listener(|app, _, window, cx| {
                        let a = app.back(window, cx);
                        app.act(a, window, cx);
                    })),
            )
            .into_any_element()
    }
}

impl Render for KanalApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vs = window.viewport_size();
        let (vw, vh) = (f32::from(vs.width), f32::from(vs.height));
        self.vw = vw;
        self.images.next_frame();
        // Pictures let go of (old artwork, scrub frames): GPUI forgets its decoded copies and atlas sprites
        crate::ui::free_released(window, cx);
        let full = self.top().is_some_and(|s| s.full_screen());
        let rect = self.top().and_then(|s| s.video_rect(vw, vh));
        if let Some(p) = self.video.player.as_mut() {
            p.set_window_size(vw, vh);
        }
        if let (Some(p), Some(r)) = (self.video.player.as_mut(), rect)
            && self.video.url.is_some()
        {
            p.set_video_rect(r);
        }
        let bar = if full {
            None
        } else if self.stack.is_empty() {
            Some(self.render_menu(window, cx))
        } else {
            Some(self.render_back_bar(window, cx))
        };
        // Client-side decorations: a full-screen player in a window gets an invisible title strip at the top (its
        // buttons show with the player's bar), and a window that is not maximized gets its resize edges
        let decorated = chrome::client_decorated(window);
        let strip = (full && decorated.is_some() && !window.is_fullscreen()).then(|| {
            let shown = self.top().is_some_and(|s| s.controls_shown(self.mono()));
            let strip = div().id("title-strip").absolute().top_0().left_0().right_0().h(px(32.0)).occlude();
            self.title_bar(strip, shown, window, cx)
        });
        let edges = decorated.map(|t| chrome::resize_handles(window, t)).unwrap_or_default();
        let video_state = self.video.state();
        let body = {
            let top = match self.stack.last_mut() {
                Some(s) => Some(s),
                None => self.roots[self.section.index()].as_mut(),
            };
            let mut ui = Ui { cx: &mut *cx, images: &mut self.images, vw, focused: !self.menu_focused, now_ms: danish_time::now_ms(), live: &self.live, video_state, art: true, hole: None, fullscreen: window.is_fullscreen(), audio: self.video.audio, volume_drag: self.volume_drag };
            match top {
                Some(s) => s.render(&mut ui),
                None => div().into_any_element(),
            }
        };
        let toast = self.toast.as_ref().map(|(t, _)| t.clone());
        let volume = self.volume_osd.map(|_| self.video.audio);
        let panel = self.panel.as_ref().map(|p| p.render(&mut self.images, cx));
        let root = div()
            .id("app")
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, window, cx| app.on_key(ev, window, cx)))
            .on_mouse_move(cx.listener(|app, ev: &MouseMoveEvent, window, cx| {
                app.drag_move(ev, window);
                app.mouse_moved(f32::from(ev.position.x), f32::from(ev.position.y), cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|app, _, _, cx| {
                app.drag_armed = false;
                app.volume_drag_end(cx);
            }))
            .text_color(theme::white(1.0))
            .flex()
            .flex_col()
            .when_some(bar, |d, b| d.child(b))
            .child(div().flex_1().min_h_0().child(body))
            .when_some(panel, |d, p| d.child(p))
            .when_some(toast, |d, t| {
                d.child(
                    div().absolute().bottom(px(48.0)).left_0().right_0().flex().justify_center().child(
                        div().max_w(px(760.0)).px(px(24.0)).py(px(14.0)).rounded(px(16.0)).bg(theme::panel()).text_size(px(18.0)).child(t),
                    ),
                )
            })
            // The volume indicator, as YouTube's: the speaker and the level at the top, over the picture
            .when_some(volume, |d, a| {
                d.child(
                    div().absolute().top(px(72.0)).left_0().right_0().flex().justify_center().child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .px(px(18.0))
                            .py(px(10.0))
                            .rounded(px(10.0))
                            .bg(theme::black(0.6))
                            .text_size(px(20.0))
                            .child(svg().path(a.icon()).size(px(22.0)).text_color(theme::white(1.0)))
                            .child(a.label()),
                    ),
                )
            })
            .when_some(strip, |d, s| d.child(s))
            .children(edges);
        // Windows: the UI goes on GPUI's overlay surface, above the video's visual (docs/video.md "Windows")
        #[cfg(target_os = "windows")]
        return crate::player::win_video::on_ui_surface(root);
        #[cfg(not(target_os = "windows"))]
        root
    }
}

#[cfg(test)]
mod tests {
    use super::{Section, channel_id_of, forget_catalogue};
    use crate::nav::Key;
    use crate::screens::{Env, Screen};
    use crate::ui::Ui;
    use gpui_kit::{AnyElement, IntoElement};
    use kanal_core::api::catalog::Item;

    /// What an earlier login left on a section
    struct Old;

    impl Screen for Old {
        fn path(&self) -> Option<&str> {
            Some("old")
        }
        fn update(&mut self, _env: &mut Env) -> bool {
            false
        }
        fn key(&mut self, _key: Key, _env: &mut Env) -> bool {
            false
        }
        fn click(&mut self, _row: usize, _col: usize, _double: bool, _env: &mut Env) {}
        fn render(&mut self, _ui: &mut Ui) -> AnyElement {
            gpui_kit::div().into_any_element()
        }
    }

    #[test]
    fn a_new_login_builds_the_catalogue_again_also_under_the_login_page() {
        let old = |r: &[Option<Box<dyn Screen>>], s: Section| r[s.index()].as_ref().map(|s| s.path() == Some("old"));
        let mut roots: Vec<Option<Box<dyn Screen>>> = Section::ALL.iter().map(|_| Some(Box::new(Old) as Box<dyn Screen>)).collect();
        forget_catalogue(&mut roots, Section::Forside, true);
        assert_eq!(old(&roots, Section::Forside), Some(false), "the page to go back to");
        assert_eq!(old(&roots, Section::Kategorier), None);
        assert_eq!(old(&roots, Section::Live), Some(true));
    }

    #[test]
    fn channel_ids_come_from_the_path_or_id() {
        assert_eq!(channel_id_of(&Item { path: "/kanal/dr1_20875".into(), ..Default::default() }), "20875");
        assert_eq!(channel_id_of(&Item { id: "20876".into(), ..Default::default() }), "20876");
        assert_eq!(channel_id_of(&Item { path: "/kanal/x".into(), ..Default::default() }), "");
        // The new backend's UUID is taken whole, not for the digits it happens to end in
        let uuid = "4b2f55f1-0a85-469a-b751-81617f455938";
        assert_eq!(channel_id_of(&Item { id: uuid.into(), ..Default::default() }), uuid);
        assert_eq!(channel_id_of(&Item { id: uuid.into(), path: "/kanal/drtv_192099".into(), ..Default::default() }), "192099");
    }
}

/// Moves of under 3 px (or none: GPUI repeats the last position on redraws) are not the user moving the mouse
fn real_move(last: Option<(f32, f32)>, now: (f32, f32)) -> bool {
    match last {
        None => true,
        Some((x, y)) => (now.0 - x).abs() >= 3.0 || (now.1 - y).abs() >= 3.0,
    }
}

/// Hides the pointer over the picture until the mouse moves (GPUI has no hidden cursor style)
fn hide_pointer_until_moved() {
    #[cfg(target_os = "macos")]
    objc2_app_kit::NSCursor::setHiddenUntilMouseMoves(true);
}

#[cfg(test)]
mod pointer_tests {
    use super::real_move;

    #[test]
    fn only_real_mouse_moves_show_the_bar() {
        assert!(real_move(None, (10.0, 10.0)));
        assert!(!real_move(Some((10.0, 10.0)), (10.0, 10.0)), "a redraw's repeat of the same spot");
        assert!(!real_move(Some((10.0, 10.0)), (11.5, 9.0)), "jitter");
        assert!(real_move(Some((10.0, 10.0)), (14.0, 10.0)));
        assert!(real_move(Some((10.0, 10.0)), (10.0, 6.0)));
    }
}
