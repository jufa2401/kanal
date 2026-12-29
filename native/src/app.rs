//! The app shell (src/dr/main.ts): the menu, the sections (built on first visit, alive while hidden), the stack of
//! pushed screens over the current section, the focus between menu and screen, and the live data and stream
//! (`views/livehub.rs`): the Live section and the guide play the focused channel small as their preview, the
//! full-screen live player (number keys, OK on a channel) plays it large; the shell stops the stream when none of
//! them is in front. Back pops a pushed screen, then returns to Forside, then exits.

use crate::api::account::PersonalEvent;
use crate::api::auth::{KeepAlive, text as login_text};
use crate::api::catalog::{self, Item, UserList, opens_detail};
use crate::dr::{self, Channel};
use crate::jobs::{self, Jobs, Pending};
use crate::keys::{KeyPump, RawKey};
use crate::lifecycle::{self, Behind, Edge, ImageRelease, Lifecycle, Visibility};
use crate::media::{Cmd, Media};
use crate::misc::keymap::{self, HeadStep, NumberAction, RouteCtx, Tail};
use crate::net::Net;
use crate::prefetch::{self, Begin, PrefetchSoon, StartRest, Target};
use crate::shell::{self, Shell};
use crate::sdl::{self, Event, Rect};
use crate::ui::gfx::{Gfx, rect, rgba};
use crate::ui::images::Images;
use crate::ui::menu::{Menu, MenuKey, Section, unix_ms};
use crate::ui::{keyhelp, overlays};
use crate::ui::theme::*;
use crate::ui::view::{Action, AfterLogin, Ctx, Key, LiveState, View};
use crate::views::holdpanel::HoldAction;
use crate::views::live_panel::{InfoPanel, PanelKey};
use crate::views::personal::ListActions;
use crate::views::{
    account::AccountView, detail::DetailView, grid::GridView, guide::GuideView, live::LiveView, live_player::LivePlayerView,
    livehub::{Hub, LiveHub}, page::PageView, player::VodPlayerView, search::SearchView, settings::SettingsView,
};
use crate::{playstate, session, settings::{Effect, LivePage}};
use std::collections::HashMap;
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

const APP_ID: &str = "dk.kanal.tv";
/// Texture memory for artwork (the TV has some 300-600 MB free; a 1080p banner is 6.5 MB, a tile 0.3 MB)
const IMAGE_CAP: usize = 64 * 1024 * 1024;
/// A section not built yet (and Live, which starts a stream) is switched to once the menu rests on it this long
const SECTION_WAIT: Duration = Duration::from_millis(250);
/// A live event's channel opens this long before it starts
const EVENT_EARLY_MS: i64 = 15 * 60 * 1000;
/// A failed fetch of the channel list is tried again after this
const CHANNELS_AGAIN: Duration = Duration::from_secs(30);

/// The web app's menu is Forside, Live, Kategorier, Børn, Søg; Guide, Konto and Indstillinger are this app's own sections
const SECTIONS: [(&str, &str); 8] = [
    ("forside", "Forside"),
    ("live", "Live"),
    ("kategorier", "Kategorier"),
    ("boern", "Børn"),
    ("guide", "Guide"),
    ("soeg", "Søg"),
    ("konto", "Konto"),
    ("indstillinger", "Indstillinger"),
];

/// The catalogue sections: DR's pages, built again when the login changes (main.ts `loginChanged`)
const CATALOGUE: [&str; 3] = ["forside", "kategorier", "boern"];

/// What views draw and work with, owned by the loop (separate from the App so a view can borrow both)
pub struct Env {
    pub gfx: Gfx,
    pub images: Images,
    pub jobs: Jobs,
    pub actions: Vec<Action>,
    pub redraw_until: Instant,
}

macro_rules! ctx {
    ($env:expr, $live:expr) => {
        &mut Ctx {
            gfx: &mut $env.gfx,
            images: &mut $env.images,
            jobs: &$env.jobs,
            live: $live,
            now: Instant::now(),
            actions: &mut $env.actions,
            redraw_until: &mut $env.redraw_until,
        }
    };
}

/// The screen in front: the top of the stack, else the current section (always built by switch_section)
fn top_of<'a>(
    stack: &'a mut [Box<dyn View>],
    sections: &'a mut HashMap<&'static str, Box<dyn View>>,
    current: &'static str,
) -> &'a mut Box<dyn View> {
    match stack.last_mut() {
        Some(v) => v,
        None => sections.get_mut(current).expect("current section built"),
    }
}

pub struct App {
    sections: HashMap<&'static str, Box<dyn View>>,
    current: &'static str,
    stack: Vec<Box<dyn View>>,
    menu: Menu,
    menu_focused: bool,
    pending_section: Option<(&'static str, Instant)>,
    live: LiveState,
    channels: Pending<Vec<Channel>>,
    /// When DR did not give the channel list (`channels_due`)
    channels_failed: Option<Instant>,
    media: Media,
    /// The live data and the stream, shared by the Live section, the guide and the full-screen player
    hub: Hub,
    /// Toast, key help, network state, screensaver answers (shell.rs; misc/)
    shell: Shell,
    toast_shown: bool,
    /// A page the number keys 8/9 or green opened (stack index, path): it replaces another of them instead of piling up
    key_page: Option<(usize, &'static str)>,
    /// The login pushed over a screen (stack index) and where it goes on once logged in (main.ts `afterLogin`)
    account_page: Option<usize>,
    after_login: Option<AfterLogin>,
    quit: bool,
    /// SDL key events to routed keys: the scancode table, the repeat filter, OK held (keys.rs)
    keys: KeyPump,
    /// The app in the background or in front; the fresh start after an hour hidden (lifecycle.rs)
    life: Lifecycle,
    /// Behind a full-screen player the app lets go of its pictures after a while (main.ts hideApp / unhideApp)
    release: ImageRelease,
    /// The pictures drawn in this frame or later stay when the rest is let go (the screen Back returns to)
    keep_frame: u64,
    base: Instant,
    /// The tile the focus rests on: its page is fetched ahead (catalog.ts `prefetchSoon`), and its backdrop picture
    prefetch: PrefetchSoon,
    ahead: Pending<Option<String>>,
    /// The tile OK would play, once the focus has rested on it: its start is prepared (prefetch.rs `PreparedStart`: one
    /// kept, the newest wins), so the press pays neither the playback info nor the playlists
    start_rest: StartRest,
    start_job: Pending<()>,
    /// A finished live event's recording, its page being looked up (DR gives its path, not its item: the new backend
    /// knows items by UUID); it plays when found
    recording: Pending<Option<Item>>,
    /// OK held on a tile: its text and actions (main.ts `panel`), and the list actions its buttons do
    panel: InfoPanel<HoldAction>,
    hold_actions: ListActions,
    /// Changes of the user's lists, of the login (main.ts `loginChanged`, `listChanged`, `refreshPersonal`)
    events: Receiver<PersonalEvent>,
    /// DR ended the login (told from a worker thread)
    login_ended: Arc<AtomicBool>,
    /// Renews the login now and every hour while the app runs
    _keep_alive: KeepAlive,
}

/// Whether the channel list is fetched again after a failure (DR did not answer; for a network that was away,
/// `network_back` does it at once)
fn channels_due(failed: Option<Instant>, waiting: bool, now: Instant) -> bool {
    !waiting && failed.is_some_and(|at| now.saturating_duration_since(at) >= CHANNELS_AGAIN)
}

impl App {
    fn new(env: &mut Env, media: Media) -> App {
        let sections = SECTIONS.iter().map(|&(id, label)| Section { id, label }).collect();
        let channels = env.jobs.run(|net: &Net| dr::channels(net));
        // The store, the saved login and the settings, at start; a login stays until the user logs out
        let services = session::init(&crate::datadir::data_dir());
        let login_ended = Arc::new(AtomicBool::new(false));
        {
            let (flag, account) = (login_ended.clone(), services.account.clone());
            services.auth.on_login_ended(move || {
                flag.store(true, Ordering::SeqCst);
                account.login_changed();
            });
        }
        if services.auth.is_logged_in() {
            // DR's positions into the resume store
            let _ = env.jobs.run(|_| playstate::sync_watched());
        }
        let mut app = App {
            sections: HashMap::new(),
            current: "forside",
            stack: Vec::new(),
            menu: Menu::new(sections, icon_url()),
            // A fresh start has the focus on "Forside" in the menu
            menu_focused: true,
            pending_section: None,
            live: LiveState::default(),
            channels,
            channels_failed: None,
            media,
            hub: LiveHub::shared(Some(crate::api::store::global())),
            shell: Shell::new(APP_ID),
            toast_shown: false,
            key_page: None,
            account_page: None,
            after_login: None,
            quit: false,
            keys: KeyPump::new(),
            life: Lifecycle::new(0),
            release: ImageRelease::default(),
            keep_frame: 0,
            base: Instant::now(),
            prefetch: PrefetchSoon::default(),
            ahead: Pending::none(),
            start_rest: StartRest::default(),
            start_job: Pending::none(),
            recording: Pending::none(),
            panel: InfoPanel::default(),
            hold_actions: ListActions::default(),
            events: services.account.subscribe(),
            login_ended,
            _keep_alive: services.auth.keep_alive(),
        };
        crate::misc::sdlkeys::load_overrides(&crate::datadir::data_dir());
        app.live.media = Some(app.media.handle());
        // Google TV's remote: OK held is a key of its own (Indstillinger › Fjernbetjening)
        app.keys.set_hold_ok(app.shell.remote_kind().hold_ok());
        app.switch_section(env, "forside");
        app.update_menu();
        app
    }

    fn section(&mut self, id: &'static str) -> &mut Box<dyn View> {
        let hub = self.hub.clone();
        self.sections.entry(id).or_insert_with(|| -> Box<dyn View> {
            match id {
                "forside" => Box::new(PageView::new("/", "").keeping(crate::api::store::keys::FORSIDE)),
                // main.ts `section`: DR's category page and the children's page
                "kategorier" => Box::new(PageView::new("/kategorier", "")),
                "boern" => Box::new(PageView::new("/ramasjang", "")),
                // As Indstillinger says (main.ts `makeLive`): the channel list or the Tv-guide; the Guide section is the guide
                "live" if session::settings().live_page() == LivePage::Guide => Box::new(GuideView::new(hub)),
                "live" => Box::new(LiveView::new(hub)),
                "guide" => Box::new(GuideView::new(hub)),
                "soeg" => Box::new(SearchView::new()),
                "konto" => Box::new(AccountView::new()),
                _ => Box::new(SettingsView::new()),
            }
        })
    }

    fn top(&mut self) -> &mut Box<dyn View> {
        top_of(&mut self.stack, &mut self.sections, self.current)
    }

    /// The stream belongs to the Live section and the guide (their preview) and to the full-screen live player;
    /// when none of them is in front it is stopped. A player view that starts something in `show()` (the on-demand
    /// player) is not stopped by this: it runs before the new view shows. `handoff`: the full-screen player is
    /// about to take the preview's stream, which goes on.
    fn sync_video(&mut self) {
        let live_front = self.stack.is_empty() && (self.current == "live" || self.current == "guide");
        let cmd = {
            let mut hub = self.hub.borrow_mut();
            if live_front || hub.player_open || hub.handoff {
                return;
            }
            hub.release()
        };
        if let Some(cmd) = cmd {
            crate::log("live left: stop");
            self.media.send(cmd);
        }
    }

    fn switch_section(&mut self, env: &mut Env, id: &'static str) {
        self.pending_section = None;
        self.clear_stack(env);
        if let Some(v) = self.sections.get_mut(self.current) {
            v.hide(ctx!(env, &self.live));
        }
        self.current = id;
        self.menu.select(id);
        self.section(id);
        if let Some(v) = self.sections.get_mut(id) {
            v.show(ctx!(env, &self.live));
        }
        self.sync_video();
    }

    /// From the menu: a section that exists switches at once; a new one (and Live, which starts a stream) waits
    /// until the menu rests on it, so running over the tabs builds and plays nothing on the way
    fn pick_section(&mut self, env: &mut Env, id: &'static str) {
        if self.sections.contains_key(id) && id != "live" {
            self.switch_section(env, id);
        } else {
            self.pending_section = Some((id, Instant::now() + SECTION_WAIT));
        }
    }

    fn leave_menu(&mut self, env: &mut Env) {
        self.menu_focused = false;
        if let Some((id, _)) = self.pending_section.take() {
            self.switch_section(env, id);
        }
    }

    /// A screen on top; the menu cannot keep the focus under it. Live stops (sync_video) before the new screen
    /// shows, so a player starting in show() is not stopped by it
    fn push(&mut self, env: &mut Env, view: Box<dyn View>) {
        self.prefetch.soon(None, 0);
        self.start_rest.soon(None, 0);
        self.leave_menu(env);
        {
            let live = &self.live;
            if let Some(top) = self.stack.last_mut() {
                top.hide(ctx!(env, live));
            } else if let Some(v) = self.sections.get_mut(self.current) {
                v.hide(ctx!(env, live));
            }
        }
        self.stack.push(view);
        self.sync_video();
        let live = &self.live;
        if let Some(top) = self.stack.last_mut() {
            top.show(ctx!(env, live));
        }
    }

    fn pop_view(&mut self, env: &mut Env) {
        if let Some(mut v) = self.stack.pop() {
            v.hide(ctx!(env, &self.live));
        }
        if self.key_page.is_some_and(|(i, _)| i >= self.stack.len()) {
            self.key_page = None;
        }
        if self.account_page.is_some_and(|i| i >= self.stack.len()) {
            self.account_page = None;
            self.after_login = None;
        }
    }

    fn clear_stack(&mut self, env: &mut Env) {
        while !self.stack.is_empty() {
            self.pop_view(env);
        }
    }

    fn back(&mut self, env: &mut Env) {
        if !self.stack.is_empty() {
            if let Some(top) = self.stack.last_mut() {
                top.left_by_back();
            }
            self.pop_view(env);
            top_of(&mut self.stack, &mut self.sections, self.current).show(ctx!(env, &self.live));
            self.sync_video();
        } else if self.current != "forside" {
            self.switch_section(env, "forside");
        } else {
            self.quit = true;
        }
    }

    /// Runs after every key: pushed screens hide the menu; sections hide it while focus is down in their content
    fn update_menu(&mut self) {
        let focused = self.menu_focused;
        let stacked = !self.stack.is_empty();
        let hidden = {
            let v = self.top();
            v.set_focused(!focused);
            v.menu_hidden()
        };
        self.menu.set_focused(focused);
        self.menu.set_hidden(!focused && (stacked || hidden));
    }

    /// Milliseconds on the monotonic clock the models of lifecycle.rs and keys.rs count in
    fn now_ms(&self) -> u64 {
        self.base.elapsed().as_millis() as u64
    }

    /// A full-screen player (the live player or an on-demand one) is in front
    fn player_up(&self) -> bool {
        self.hub.borrow().player_open || self.stack.last().is_some_and(|v| v.transparent())
    }

    /// An on-demand player is in front (the live player is not a screen of the stack's top that is transparent only)
    fn vod_playing(&self) -> bool {
        !self.hub.borrow().player_open && self.stack.last().is_some_and(|v| v.transparent())
    }

    /// An SDL key event: the table, the repeat filter and OK held decide what key (if any) the screens get
    fn raw_key(&mut self, env: &mut Env, raw: RawKey) {
        let now = self.now_ms();
        let pumped = self.keys.event(raw, now);
        if let Some(note) = pumped.note {
            crate::log(&note);
        }
        if let Some(key) = pumped.key {
            crate::log(&format!("key {key:?} ({})", raw.scancode));
            self.dispatch(env, key);
        }
    }

    /// Every loop turn: OK held long enough becomes the hold key
    fn key_tick(&mut self, env: &mut Env) {
        let now = self.now_ms();
        if let Some(key) = self.keys.tick(now) {
            crate::log(&format!("key {key:?}"));
            self.dispatch(env, key);
        }
    }

    /// How long the loop may sleep waiting for an event: 50 ms, less when a held OK or the release of the pictures
    /// is due sooner
    fn wait_ms(&self) -> i32 {
        let now = self.now_ms();
        [self.keys.next_tick(), self.release.next_due()].into_iter().flatten().map(|at| at.saturating_sub(now).max(1)).fold(50, u64::min) as i32
    }

    fn dispatch(&mut self, env: &mut Env, key: Key) {
        self.key(env, key);
        self.act(env);
    }

    /// The app went to the background or came back (SDL's application events; lifecycle.rs has the decisions)
    fn edge(&mut self, env: &mut Env, edge: Edge) {
        let now = self.now_ms();
        let vod = self.vod_playing();
        let v = self.life.on_edge(edge, now, vod);
        if v == Visibility::default() {
            return;
        }
        crate::log(&format!("app {}: {v:?}", if edge == Edge::Background { "hidden" } else { "shown" }));
        if v.close_help {
            self.shell.help = None;
        }
        if v.release_ok {
            self.keys.release();
        }
        if v.stop_live
            && let Some(cmd) = self.hub.borrow_mut().release() {
                self.media.send(cmd);
            }
        if edge == Edge::Background && !self.live.status.clip.is_empty() {
            // A preview clip does not play on behind the app (the screen starts it again once the focus moves)
            self.media.send(Cmd::Stop);
        }
        if v.pause_vod && self.live.status.state == "spiller" && !self.live.status.paused {
            self.media.send(Cmd::Pause);
        }
        if v.tick {
            self.hub.borrow_mut().tick_now();
        }
        if edge == Edge::Foreground && session::logged_in() {
            // Watched on the phone meanwhile: DR's positions again
            let _ = env.jobs.run(|_| playstate::sync_watched());
        }
        if v.restart_live {
            let live = &self.live;
            top_of(&mut self.stack, &mut self.sections, self.current).foreground(ctx!(env, live));
        }
        env.redraw_until = env.redraw_until.max(Instant::now() + Duration::from_millis(400));
    }

    /// Hidden for an hour with nothing playing: the screens are built afresh now, so the app opens as a new start
    fn hidden_tick(&mut self, env: &mut Env) {
        let now = self.now_ms();
        if self.life.fresh_due(now, self.player_up()) {
            crate::log("hidden for an hour: fresh start");
            self.fresh_start(env);
        }
    }

    /// Behind a full-screen player for a while the app lets go of its pictures; back, the screens ask for them again
    fn pictures(&mut self, env: &mut Env) {
        let now = self.now_ms();
        match self.release.set(self.player_up(), now) {
            Behind::Up => self.keep_frame = env.images.frame(),
            Behind::Down { released: true } => crate::log("player closed: pictures come back as asked for"),
            Behind::Down { released: false } | Behind::Same => {}
        }
        if crate::vodhold::global().expire(crate::vodhold::now_ms()) {
            // A title Back left was held paused for a minute: nobody came back to it
            crate::log("held title let go");
            self.media.send(Cmd::Stop);
        }
        if self.release.due(now) {
            let freed = env.images.release_before(self.keep_frame);
            crate::log(&format!("behind a player: {} MB of pictures let go, {} MB kept", freed / 1_048_576, env.images.bytes() / 1_048_576));
        }
    }

    /// The internet is back (main.ts `onNetwork`): live data refreshes, what failed to load tries again
    fn network_back(&mut self, env: &mut Env) {
        if !self.channels.waiting() {
            self.channels = env.jobs.run(|net: &Net| dr::channels(net));
        }
        self.hub.borrow_mut().tick_now();
        self.each_view(env, |v, ctx| v.network_back(ctx));
    }

    fn key(&mut self, env: &mut Env, key: Key) {
        // Every start (a title, a zap) is timed from the press that caused it
        crate::starttiming::mark_key();
        let used = self.route(env, key);
        // A held OK nobody uses acts as OK (core/keys.ts: `if (!press(KEY.HOLD)) press(KEY.OK)`)
        if key == Key::Hold && !used {
            self.route(env, Key::Ok);
        }
        self.update_menu();
        env.redraw_until = env.redraw_until.max(Instant::now() + Duration::from_millis(400));
    }

    /// Whether the key was used (main.ts `route`)
    fn route(&mut self, env: &mut Env, key: Key) -> bool {
        if self.route_global(env, key) {
            return true;
        }
        if self.menu_focused {
            return match self.menu.key(key) {
                MenuKey::Select(id) => {
                    self.pick_section(env, id);
                    true
                }
                MenuKey::Leave => {
                    self.leave_menu(env);
                    true
                }
                MenuKey::Used => true,
                MenuKey::Unused => {
                    if key == Key::Back {
                        self.leave_menu(env);
                        true
                    } else {
                        self.number_key(env, key)
                    }
                }
            };
        }
        let stacked = !self.stack.is_empty();
        let (view, live) = (top_of(&mut self.stack, &mut self.sections, self.current), &self.live);
        if key == Key::Ok && view.retry(ctx!(env, live)) {
            return true;
        }
        if view.key(ctx!(env, live), key) {
            return true;
        }
        if key == Key::Up && !stacked && view.at_top() {
            self.menu_focused = true;
            return true;
        }
        if key == Key::Back {
            self.back(env);
            return true;
        }
        self.number_key(env, key)
    }

    /// 1-4 a live channel in list order, 5 the Live section, 8/9 Dokumentar / Nyheder (main.ts numberKey)
    fn number_key(&mut self, env: &mut Env, key: Key) -> bool {
        let Some(action) = key.misc().and_then(|k| keymap::number_key(k, self.live.channels.len())) else { return false };
        match action {
            NumberAction::Channel(i) => self.open_live(env, Some(i)),
            NumberAction::Live => self.open_live(env, None),
            NumberAction::Category { path, title } => {
                self.menu_focused = false;
                self.open_key_page(env, path, title);
            }
        }
        true
    }

    // ---- shell-wide keys (main.ts route, before any screen sees the key) and the key help

    fn route_ctx(&mut self) -> RouteCtx {
        // A player (live or on demand) is a transparent screen on top: the offline screen lies under it
        let live_playing = self.hub.borrow().player_open;
        let vod_playing = !live_playing && self.stack.last().is_some_and(|v| v.transparent());
        RouteCtx {
            colour_keys: self.shell.colour_keys(),
            help_open: self.shell.help.is_some(),
            online: self.shell.online,
            // The full-screen live player is in front (the Live section and the guide are pages, not players)
            playing: live_playing,
            vod_playing,
            panel_open: self.panel.is_open(),
            menu_focused: self.menu_focused,
            logged_in: session::logged_in(),
            channels: self.hub.borrow().data.channels.len(),
        }
    }

    /// What `route` does first: colour keys off (nothing), the key help taking keys, GUIDE, red (fresh start), the
    /// offline screen (Back leaves), and green/yellow from anywhere. false: the key goes on to the menu / screen.
    fn route_global(&mut self, env: &mut Env, key: Key) -> bool {
        let Some(mk) = key.misc() else { return false };
        let ctx = self.route_ctx();
        let head = keymap::route_head(mk, &ctx);
        if head.close_help {
            self.shell.help = None;
        }
        match head.step {
            HeadStep::Used => true,
            HeadStep::OpenHelp => {
                self.open_help();
                true
            }
            HeadStep::FreshStart => {
                self.fresh_start(env);
                true
            }
            HeadStep::ExitApp => {
                self.quit = true;
                true
            }
            HeadStep::Panel => {
                // The panel keeps its own keys; others close it and do what they do (main.ts `route`)
                if self.panel.is_open() {
                    match self.panel.key(key) {
                        PanelKey::Used | PanelKey::Closed => return true,
                        PanelKey::Press(action) => {
                            self.perform_hold(env, action);
                            return true;
                        }
                        PanelKey::Unused => self.panel.close(),
                    }
                }
                self.route_tail(env, mk, &ctx)
            }
        }
    }

    /// `route`'s second half: the keys that go to the search, Mit indhold, the players, the menu and the screens
    fn route_tail(&mut self, env: &mut Env, mk: keymap::Key, ctx: &RouteCtx) -> bool {
        match keymap::route_tail(mk, ctx) {
                Tail::OpenSearch | Tail::OpenSearchVoice => {
                    self.pending_section = None;
                    self.menu_focused = false;
                    self.leave_players(env);
                    self.switch_section(env, "soeg");
                    true
                }
                Tail::OpenMitIndhold => {
                    self.menu_focused = false;
                    self.open_key_page(env, "/mit-indhold", "Mit indhold");
                    true
                }
                // Logged out: the login on top, then on to Mit indhold (`openAccount(openMitIndhold)` in main.ts)
                Tail::LoginThenMitIndhold => {
                    self.pending_section = None;
                    self.menu_focused = false;
                    self.leave_players(env);
                    self.open_account(env, Some(AfterLogin::MitIndhold));
                    true
                }
                _ => false,
        }
    }

    /// A button of the held-OK panel (the panel is closed): what OK, LIST or 0 would do on the tile
    fn perform_hold(&mut self, env: &mut Env, action: HoldAction) {
        match action {
            HoldAction::Open(item) | HoldAction::OpenPage(item) => self.open_page(env, item),
            HoldAction::Play(item) => self.play(env, Box::new(VodPlayerView::new(item, Vec::new()))),
            HoldAction::AddToList(item) => {
                self.hold_actions.list_key(ctx!(env, &self.live), &item);
            }
            HoldAction::RemoveFrom(list, item) => {
                self.hold_actions.remove_now(ctx!(env, &self.live), &item, list);
            }
            HoldAction::Mark(item, mark) => {
                self.hold_actions.mark(ctx!(env, &self.live), std::slice::from_ref(&item), mark, Some(&item.title));
                self.each_view(env, |v, ctx| v.watched_changed(ctx));
            }
            HoldAction::MarkSeason(items, mark) => {
                self.hold_actions.mark(ctx!(env, &self.live), &items, mark, None);
                self.each_view(env, |v, ctx| v.watched_changed(ctx));
            }
        }
    }

    /// GUIDE: the remote and the keys for where the user is
    fn open_help(&mut self) {
        let live_playing = self.hub.borrow().player_open;
        let vod_playing = !live_playing && self.stack.last().is_some_and(|v| v.transparent());
        let (current, menu, online) = (self.current, self.menu_focused, self.shell.online);
        let stack_empty = self.stack.is_empty();
        let has_path = self.top().path().is_some();
        let place = shell::place(live_playing, vod_playing, online, menu, current, stack_empty, has_path);
        let names: Vec<String> = self.live.channels.iter().take(keymap::CHANNEL_KEYS).map(|c| c.title.clone()).collect();
        self.shell.open_help(place, &names);
    }

    /// Red (and the web app's reload): every screen built afresh, Forside with the focus in the menu; the login stays
    fn fresh_start(&mut self, env: &mut Env) {
        self.shell.help = None;
        self.panel.close();
        self.clear_stack(env);
        if let Some(v) = self.sections.get_mut(self.current) {
            v.hide(ctx!(env, &self.live));
        }
        self.sections.clear();
        self.key_page = None;
        self.account_page = None;
        self.after_login = None;
        // The live stream stops and the hub starts afresh (channels come from `live`, schedules and guides are asked again)
        if let Some(cmd) = self.hub.borrow_mut().release() {
            self.media.send(cmd);
        }
        self.hub = LiveHub::shared(Some(crate::api::store::global()));
        self.switch_section(env, "forside");
        self.menu_focused = true;
        self.life.fresh_started(self.now_ms());
    }

    /// Back out of the players (a number key or colour key from a player goes where it goes)
    fn leave_players(&mut self, env: &mut Env) {
        while self.stack.last().is_some_and(|v| v.transparent()) {
            self.back(env);
        }
    }

    /// A page the remote's keys open (8, 9, green): it replaces another of them instead of piling up (`openKeyPage`)
    fn open_key_page(&mut self, env: &mut Env, path: &'static str, title: &str) {
        self.leave_players(env);
        let on_one = self.key_page.filter(|(i, _)| i + 1 == self.stack.len());
        if let Some((_, open)) = on_one {
            if open == path {
                return;
            }
            self.back(env);
        }
        self.push(env, Box::new(PageView::new(path, title)));
        self.key_page = Some((self.stack.len() - 1, path));
    }

    /// The login on top of the current screen, one at a time (an open one comes to the top again); logged in, it
    /// goes back to where the user was and on to `then` (`login_changed`)
    fn open_account(&mut self, env: &mut Env, then: Option<AfterLogin>) {
        self.menu_focused = false;
        if let Some(i) = self.account_page.filter(|&i| i < self.stack.len()) {
            while self.stack.len() > i + 1 {
                self.pop_view(env);
            }
            top_of(&mut self.stack, &mut self.sections, self.current).show(ctx!(env, &self.live));
            self.sync_video();
            if then.is_some() {
                self.after_login = then;
            }
            return;
        }
        self.after_login = then;
        self.push(env, Box::new(AccountView::new()));
        self.account_page = Some(self.stack.len() - 1);
    }

    /// A channel number key, a channel tile: that channel full screen over what is in front (main.ts openPlayer);
    /// None (key 5): the Live section, where the channel playing goes on as the preview
    fn open_live(&mut self, env: &mut Env, channel: Option<usize>) {
        self.menu_focused = false;
        match channel {
            Some(i) => {
                // A player in front (a title on demand, another channel) is left first
                if self.stack.last().is_some_and(|v| v.transparent()) {
                    self.pop_view(env);
                    top_of(&mut self.stack, &mut self.sections, self.current).show(ctx!(env, &self.live));
                }
                self.hub.borrow_mut().handoff = true;
                let view = LivePlayerView::new(self.hub.clone(), i);
                self.push(env, Box::new(view));
            }
            None => {
                if self.current != "live" || !self.stack.is_empty() {
                    self.switch_section(env, "live");
                }
                self.sync_video();
            }
        }
    }

    /// The channel `id` names: its UUID, or the number its path ends in (channel tiles, live events)
    fn channel_index(&self, id: &str) -> Option<usize> {
        crate::api::schedules::channel_index(&self.live.channels, id)
    }

    /// OK on a tile (main.ts openItem)
    fn open_item(&mut self, env: &mut Env, item: Item) {
        self.open_tile(env, item, None);
    }

    /// OK on a tile (`list`: the user's list its row is, if any): a single playable title, or anything in Se videre,
    /// plays at once unless Indstillinger › \"OK på et afsnit\" says to open the page first; everything else opens
    fn open_tile(&mut self, env: &mut Env, item: Item, list: Option<UserList>) {
        if catalog::plays_on_ok(&item, list) && session::settings().ok_plays() {
            self.play(env, Box::new(VodPlayerView::new(item, Vec::new())));
        } else {
            self.open_page(env, item);
        }
    }

    /// What opening an item shows: its list, channel, link or programme page (main.ts `openItem`)
    fn open_page(&mut self, env: &mut Env, item: Item) {
        if let Some(row) = item.list {
            self.push(env, Box::new(GridView::new(*row)));
        } else if item.kind == "channel" || item.path.starts_with("/kanal/") {
            match self.channel_index(&crate::api::schedules::channel_ref(&item.path, &item.id)) {
                Some(i) => self.open_live(env, Some(i)),
                None => self.show_toast("Kanalen findes ikke i listen over live-kanaler."),
            }
        } else if let Some(e) = &item.event {
            let now = unix_ms();
            if now >= e.start - EVENT_EARLY_MS && now < e.end {
                match self.channel_index(&e.channel_id) {
                    Some(i) => self.open_live(env, Some(i)),
                    None => self.show_toast(&format!("\"{}\" sendes nu, men kanalen findes ikke i listen over live-kanaler.", item.title)),
                }
            } else if now >= e.end && !e.vod_id.is_empty() {
                // Over: the recording, by its page (`vod_id` is the recording's path)
                let path = e.vod_id.clone();
                self.recording = env.jobs.run(move |net: &Net| catalog::item_at(net, &path));
            } else if now >= e.end {
                self.show_toast(&format!("\"{}\" er slut, og DR har ikke lagt den ud endnu.", item.title));
            } else {
                self.show_toast("Programsider kommer snart.");
            }
        } else if item.kind == "link" {
            self.push(env, Box::new(PageView::new(&item.path, &item.title)));
        } else if opens_detail(&item) {
            // A page already in front (the player's "Gå til programsiden" from the page it was started on) is not opened twice
            if self.top().path() != Some(item.path.as_str()) {
                self.push(env, Box::new(DetailView::new(&item.path)));
            }
        }
    }

    /// An on-demand player: logged out, the login first (main.ts `playItem`)
    fn play(&mut self, env: &mut Env, player: Box<dyn View>) {
        if session::logged_in() {
            self.push(env, player);
        } else {
            self.open_account(env, None);
        }
    }

    fn show_toast(&mut self, text: &str) {
        self.shell.show_toast(text);
    }

    fn act(&mut self, env: &mut Env) {
        while !env.actions.is_empty() {
            for a in std::mem::take(&mut env.actions) {
                match a {
                    Action::Open(item) => self.open_item(env, item),
                    Action::OpenIn(item, list) => self.open_tile(env, item, list),
                    Action::OpenPage(item) => self.open_page(env, item),
                    Action::Push(v) => self.push(env, v),
                    Action::Back => self.back(env),
                    Action::Zap(i) => self.open_live(env, Some(i)),
                    Action::Toast(t) => self.show_toast(&t),
                    Action::KeyHelp => self.open_help(),
                    Action::Play(v) => self.play(env, v),
                    Action::Login(then) => self.open_account(env, then),
                    Action::Hold(content) => self.panel.open(content),
                    Action::Prefetch(item, list) => {
                        let now = self.now_ms();
                        self.prefetch.soon(item.as_ref(), now);
                        let play = item.as_ref().and_then(|i| prefetch::start_target(i, list, session::settings().ok_plays()));
                        self.start_rest.soon(play, now);
                    }
                    Action::Setting(effect) => match effect {
                        // The Live section is built again as Indstillinger says (the guide or the channel list)
                        Effect::RebuildLive => {
                            self.sections.remove("live");
                        }
                        Effect::Reload => self.rebuild_catalogue(env),
                        Effect::ApplyRemote => self.keys.set_hold_ok(self.shell.remote_kind().hold_ok()),
                        Effect::None => {}
                    },
                }
            }
            self.update_menu();
            env.redraw_until = env.redraw_until.max(Instant::now() + Duration::from_millis(400));
        }
    }

    /// Every screen alive: the stack's and the sections built so far
    fn each_view(&mut self, env: &mut Env, mut call: impl FnMut(&mut dyn View, &mut Ctx)) {
        let live = &self.live;
        for v in &mut self.stack {
            call(&mut **v, ctx!(env, live));
        }
        for v in self.sections.values_mut() {
            call(&mut **v, ctx!(env, live));
        }
    }

    /// Logged in or out: DR sends other pages (the personal rows), so what was fetched is forgotten and Forside is
    /// built again; Live and the screens on the stack stay (main.ts `loginChanged`)
    fn login_changed(&mut self, env: &mut Env) {
        crate::api::cache::cache().clear();
        playstate::playback_cache().clear();
        prefetch::prepared().clear();
        crate::views::search::searcher().clear();
        if session::logged_in() {
            let _ = env.jobs.run(|_| playstate::sync_watched());
        }
        self.rebuild_catalogue(env);
        // Logged in from the login page on top: back to where the user was, and on (`openAccount`'s callback)
        if session::logged_in() && self.account_page.is_some_and(|i| i + 1 == self.stack.len()) {
            self.back(env);
            if self.after_login.take() == Some(AfterLogin::MitIndhold) {
                self.open_key_page(env, "/mit-indhold", "Mit indhold");
            }
        }
    }

    fn rebuild_catalogue(&mut self, env: &mut Env) {
        for id in CATALOGUE {
            if let Some(mut old) = self.sections.remove(id) {
                old.hide(ctx!(env, &self.live));
            }
        }
        if CATALOGUE.contains(&self.current) {
            // (Built at once: Back from a pushed screen finds it)
            let current = self.current;
            self.section(current);
            if self.stack.is_empty()
                && let Some(v) = self.sections.get_mut(current) {
                    v.show(ctx!(env, &self.live));
                }
        }
        env.redraw_until = env.redraw_until.max(Instant::now() + Duration::from_millis(300));
    }

    /// What the account tells: lists changed, watching done, the login changed
    fn personal(&mut self, env: &mut Env) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                PersonalEvent::ListChanged(c) => {
                    let change = session::list_change(&c);
                    self.each_view(env, |v, ctx| v.list_changed(ctx, &change));
                }
                PersonalEvent::RefreshPersonal => {
                    let _ = env.jobs.run(|_| playstate::sync_watched());
                    self.each_view(env, |v, ctx| v.refresh_personal(ctx));
                }
                PersonalEvent::LoginChanged => self.login_changed(env),
            }
            env.redraw_until = env.redraw_until.max(Instant::now() + Duration::from_millis(400));
        }
        if self.login_ended.swap(false, Ordering::SeqCst) {
            self.show_toast(login_text::ENDED);
        }
    }

    /// Once the focus has rested on a tile: its page is fetched into the cache (opening it is then instant), and the
    /// page's backdrop picture is asked for when the TV has the memory (main.ts `onPageAhead`)
    fn prefetching(&mut self, env: &mut Env) {
        let now = self.now_ms();
        if let Some(target) = self.prefetch.poll(now)
            && !self.ahead.waiting() {
                self.ahead = env.jobs.run(move |net: &Net| match target {
                    Target::Page(path) => Ok(catalog::get_page(net, &path).ok().and_then(|p| p.item).map(|it| crate::ui::theme::banner_image(&it))),
                    Target::List(row) => Ok(catalog::get_list_page(net, *row, 1).ok().and(None)),
                });
            }
        if let Some(item) = self.start_rest.poll(now) {
            // The playback info and the HLS playlists of what OK plays (within the memory gate); the newest wins, an
            // older worker that is still running finds it is no longer wanted
            match prefetch::prepared().begin(&item.id, prefetch::memory_available_kb()) {
                Begin::Go(ticket) => {
                    let id = item.id.clone();
                    self.start_job = env.jobs.run(move |net: &Net| {
                        let _ = prefetch::prepare_start_now(net, ticket, &id);
                        Ok(())
                    });
                    crate::log(&format!("prefetch: preparing the start of {}", item.title));
                }
                Begin::Have => {}
                Begin::NoMemory(kb) => crate::log(&format!("prefetch: no start prepared ({kb:?} kB available)")),
            }
        }
        let _ = self.start_job.poll();
        match self.recording.poll() {
            Some(Ok(Some(item))) => self.play(env, Box::new(VodPlayerView::new(item, Vec::new()))),
            Some(Ok(None)) => self.show_toast("Optagelsen findes ikke hos DR."),
            Some(Err(e)) => {
                crate::log(&format!("recording: {e}"));
                self.show_toast("Kunne ikke hente optagelsen.");
            }
            None => {}
        }
        if let Some(Ok(Some(url))) = self.ahead.poll() {
            let available = prefetch::memory_available_kb();
            if prefetch::memory_ok(available) {
                env.images.prefetch(&url);
            } else {
                crate::log(&format!("prefetch: no backdrop ({available:?} kB available)"));
            }
        }
    }

    fn update(&mut self, env: &mut Env) {
        self.personal(env);
        match self.channels.poll() {
            Some(Ok(c)) => {
                self.channels_failed = None;
                crate::log(&format!("channels: {}", c.iter().map(|c| c.title.as_str()).collect::<Vec<_>>().join(", ")));
                self.live.channels = c;
                self.sync_video();
                env.redraw_until = Instant::now() + Duration::from_millis(200);
            }
            Some(Err(e)) => {
                crate::log(&format!("channels: {e}"));
                self.live.error = e;
                self.channels_failed = Some(Instant::now());
            }
            None => {}
        }
        if channels_due(self.channels_failed, self.channels.waiting(), Instant::now()) {
            self.channels = env.jobs.run(|net: &Net| dr::channels(net));
        }
        self.live.status = self.media.status();
        // The network coming and going (the TV's connection manager) and the screensaver's answer (shell.rs)
        for online in self.shell.poll(&self.live.status) {
            crate::log(&format!("network: {}", if online { "online" } else { "offline" }));
            if online {
                self.network_back(env);
            }
            env.redraw_until = Instant::now() + Duration::from_millis(200);
        }
        self.pictures(env);
        self.prefetching(env);
        self.hold_actions.update(ctx!(env, &self.live));
        // In the background only the fresh start happens: the live data and the screens wait (main.ts `tick`)
        if self.life.hidden() {
            self.hidden_tick(env);
            return;
        }
        {
            let hub = self.hub.clone();
            hub.borrow_mut().update(ctx!(env, &self.live));
        }
        if let Some((id, at)) = self.pending_section
            && Instant::now() >= at {
                self.switch_section(env, id);
                self.update_menu();
            }
        top_of(&mut self.stack, &mut self.sections, self.current).update(ctx!(env, &self.live));
        self.act(env);
        let showing = self.shell.toast_text().is_some();
        if self.toast_shown && !showing {
            env.redraw_until = Instant::now() + Duration::from_millis(50);
        }
        self.toast_shown = showing;
    }

    fn draw(&mut self, env: &mut Env) {
        let (view, live) = (top_of(&mut self.stack, &mut self.sections, self.current), &self.live);
        let transparent = view.transparent();
        env.gfx.begin(if transparent { rgba(0, 0, 0, 0) } else { BG });
        env.images.begin_frame();
        view.draw(ctx!(env, live));
        if transparent && self.menu_focused {
            // The menu over the picture: a shade so it reads
            env.gfx.gradient_v(rect(0, 0, W, 200), rgba(0, 0, 0, 255), 0.7, 0.0);
        }
        self.menu.draw(ctx!(env, live), unix_ms());
        // Over the screens: the offline screen (the players show their own message), the key help, the toast
        if !self.shell.online && !self.stack.last().is_some_and(|v| v.transparent()) {
            overlays::draw_offline(&mut env.gfx);
        }
        self.panel.draw(ctx!(env, live));
        if let Some(help) = &self.shell.help {
            keyhelp::draw(&mut env.gfx, help);
        }
        if let Some(text) = self.shell.toast_text() {
            overlays::draw_toast(&mut env.gfx, text);
        }
        env.gfx.present();
    }
}

/// The app's icon next to its binary (<app dir>/bin/kanal-tv), as the menu's logo
fn icon_url() -> String {
    let dir = std::env::current_exe().ok().and_then(|p| p.parent()?.parent().map(|d| d.to_path_buf()));
    dir.map(|d| format!("file://{}/icon-80.png", d.display())).unwrap_or_default()
}

pub fn run() -> Result<(), String> {
    // SDL3 (linked in) or, if it does not start, the TV's SDL2: sdl/mod.rs
    let sdl::Started { sdl, ttf, img, win, ren } = sdl::start(W, H)?;
    let net = Net::new();
    let mut env = Env {
        gfx: Gfx::new(sdl.clone(), ttf, ren),
        images: Images::new(sdl.clone(), img, ren, net.clone(), IMAGE_CAP),
        jobs: Jobs::new(net.clone(), 4),
        actions: Vec::new(),
        redraw_until: Instant::now() + Duration::from_secs(1),
    };
    // A first frame at once
    env.gfx.begin(BG);
    env.gfx.present();
    crate::log("first frame");

    // The video window the media server draws into, full screen under this surface
    // (Without one the screens still work and the log says why video cannot show)
    // SAFETY: the video subsystem is up; the id returned is null (checked) or a NUL-terminated string SDL keeps, copied at once
    let window_id = unsafe {
        let p = (sdl.create_exported_window)(0);
        if p.is_null() {
            crate::log(&format!("SDL_webOSCreateExportedWindow failed, no video: {}", sdl.error()));
            String::new()
        } else {
            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    };
    let full = Rect { x: 0, y: 0, w: W, h: H };
    let window_cstr = CString::new(window_id.clone()).unwrap();
    // SAFETY: the id is a live CString and both rects are locals SDL only reads during the call
    let placed = unsafe { (sdl.set_exported_window)(window_cstr.as_ptr(), &full, &full) };
    crate::log(&format!("video window {window_id} placed: {placed}"));
    let media = Media::spawn(APP_ID.to_string(), window_id, net);
    let mut app = App::new(&mut env, media);

    let mut minute = unix_ms() / 60_000;
    let mut frames = 0u64;
    // Where the video window shows (a view asks with `LiveState::video`: the Live preview box; zero = full screen)
    let mut video_at = [0i32; 4];
    let mut preview = crate::preview::Preview::from_env();
    while !app.quit {
        let mut ev = Event::default();
        let idle = app.life.hidden() || Instant::now() >= env.redraw_until;
        let mut got = if idle {
            // SAFETY: ev is a whole SDL_Event (128 bytes, aligned to 8) for SDL to fill, on the thread that started SDL
            unsafe { (sdl.wait_event_timeout)(&mut ev, app.wait_ms()) }
        } else {
            // SAFETY: as above: ev is a whole SDL_Event, on the thread that started SDL
            unsafe { (sdl.poll_event)(&mut ev) }
        };
        while got != 0 {
            match ev.kind() {
                sdl::QUIT => app.quit = true,
                sdl::KEYDOWN | sdl::KEYUP => {
                    let raw = RawKey { down: ev.kind() == sdl::KEYDOWN, repeat: ev.repeat(), scancode: ev.scancode(), keycode: ev.keycode() };
                    app.raw_key(&mut env, raw);
                }
                kind => {
                    let window = if kind == lifecycle::WINDOWEVENT { ev.window_event() } else { 0 };
                    if kind == lifecycle::WINDOWEVENT || (lifecycle::WILLENTERBACKGROUND..=lifecycle::DIDENTERFOREGROUND).contains(&kind) {
                        // What LG's SDL sends around hiding and showing is not measured yet: every such event is logged
                        crate::log(&format!("sdl event {kind:#x} window {window}"));
                    }
                    if let Some(edge) = lifecycle::edge_of(kind, window) {
                        app.edge(&mut env, edge);
                    }
                }
            }
            // SAFETY: as above: ev is a whole SDL_Event, on the thread that started SDL
            got = unsafe { (sdl.poll_event)(&mut ev) };
        }
        app.key_tick(&mut env);
        if let Some(p) = &mut preview {
            let now = Instant::now();
            if let Some(key) = p.next_key(now) {
                crate::log(&format!("preview: key {key:?}"));
                app.dispatch(&mut env, key);
            }
            env.redraw_until = now + Duration::from_millis(100);
            if p.done(now) {
                env.gfx.snapshot(&p.path);
                app.quit = true;
            }
        }
        app.update(&mut env);
        let want = app.live.video.get();
        if want != video_at {
            video_at = want;
            let dst = if want == [0; 4] { full } else { Rect { x: want[0], y: want[1], w: want[2], h: want[3] } };
            // SAFETY: the id is a live CString and both rects are locals SDL only reads during the call
            let ok = unsafe { (sdl.set_exported_window)(window_cstr.as_ptr(), &full, &dst) };
            crate::log(&format!("video window {} {} {} {}: {ok}", dst.x, dst.y, dst.w, dst.h));
        }
        let busy = env.images.pump();
        let woke = jobs::take_wake();
        let now_minute = unix_ms() / 60_000;
        // Not while hidden: the compositor has the screen, and presenting then costs frames (plx-native measured 60 fps)
        if !app.life.hidden() && (busy || woke || now_minute != minute || Instant::now() < env.redraw_until) {
            minute = now_minute;
            app.draw(&mut env);
            frames += 1;
            if frames.is_multiple_of(600) {
                crate::log(&format!("frames {frames}, images {} ({} MB)", env.images.loaded, env.images.bytes() / 1_048_576));
            }
        }
    }
    crate::log("leaving");
    drop(app);
    // SAFETY: ren and win are the ones sdl::start made, destroyed once, renderer first; nothing is drawn after this (app is
    // gone, and Gfx and Images have no Drop that would touch a texture)
    unsafe {
        (sdl.destroy_renderer)(ren);
        (sdl.destroy_window)(win);
        (sdl.quit)();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_channel_list_is_fetched_again_after_half_a_minute() {
        let t = Instant::now();
        let after = |s| t + Duration::from_secs(s);
        assert!(!channels_due(None, false, after(60)), "it came");
        assert!(!channels_due(Some(t), false, after(29)));
        assert!(channels_due(Some(t), false, after(30)));
        assert!(!channels_due(Some(t), true, after(60)), "under way");
    }
}
