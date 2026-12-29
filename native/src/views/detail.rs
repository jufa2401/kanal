//! Detail page for a programme, film, episode or season (src/dr/views/detail.ts). A season shows its series
//! title, season tabs and its episodes as a row; an episode shows its own title and its season the same way, the
//! row starting at it. The page's own rows follow below. Up/Down move between zones (buttons, seasons, each row),
//! Left/Right within one. Resting focus fetches ahead: on Afspil or an episode, the playback info (so OK starts
//! at once); on the season tabs, the page of the season chosen (once the focus rests).
//!
//! Where the user is (`series.rs`, design in docs/series-nav.md): a season page opens on the season last watched in
//! the series (and moves on to the next one when it is finished), Afspil continues there ("Fortsæt afsnit 5  ·  12 min
//! tilbage", "Afspil afsnit 6"), the episodes row starts at that episode with a badge on it, finished episodes carry a
//! check and the meta line counts them. Back from the player all of it is worked out again.
//!
//! Min liste: a button next to Afspil shows whether the page's title is on Min liste (a plus and "Min liste", or a
//! check and "På Min liste": core's `mylist`) and OK on it adds or removes; LIST does the same on the page's own title
//! and adds the focused tile of a row. The held OK's panel (an episode, the buttons) also offers Markér som set / ikke
//! set (core's `marking`; on a season's Afspil, the season). Not yet: "Log ind for at afspille" (playing needs no
//! login here).
//!
//! Trailer: when DR lists a trailer for the title (core's `trailer`), a "Trailer" button comes last in the row; OK
//! looks its page up on a worker and plays it in the on-demand player, which keeps no position for it. Without one
//! there is no button.
//!
//! Preview clip: while the focus is on the buttons (the backdrop in view), a title with DR's short clip plays it
//! muted and looping in place of the backdrop once the focus has rested there (`views/clip.rs`; Indstillinger ›
//! Forhåndsvisninger).

use crate::api::catalog::{self, Item, Page, Row, RowKind, Season, format_duration};
use crate::jobs::Pending;
use crate::mylist::{self, ListButton, Press, Toggled};
use crate::prefetch::{self, Begin};
use crate::series::{self, SeasonPick, UpNext};
use crate::ui::anim::Anim;
use crate::ui::gfx::{black, rect, rgba, white};
use crate::ui::row::RowView;
use crate::views::clip::Clip;
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::ui::widgets::{BUTTON_H, ButtonRow, draw_season_tabs, measure_season_tabs};
use crate::session;
use crate::views::holdpanel::{OpenWith, hold_key, hold_key_with, marking_buttons, season_marking_buttons};
use crate::views::page::LoadStatus;
use crate::views::personal::{ListActions, ListPlan, plan_list_key};
use crate::api::auth::text as login_text;
use crate::views::player::VodPlayerView;
use kanal_core::related;
use kanal_core::trailer;
use std::time::{Duration, Instant};

/// A start is got ready once the focus rests this long on Afspil or an episode
pub const PREPARE_MS: u64 = 500;
const SCROLL: Duration = Duration::from_millis(300);

// The web app's detail layout x 1.5 (bolli.css .bd-detail-*)
const INFO_X: i32 = PAD;
const INFO_Y: i32 = 138;
const INFO_W: i32 = 960;
const TITLE_LINE: i32 = 84;
const TITLE_LINES: usize = 2;
const META_GAP: i32 = 18;
const META_H: i32 = 34;
const TEXT_GAP: i32 = 21;
const TEXT_LINE: i32 = 40;
const TEXT_LINES: usize = 3;
const BUTTONS_GAP: i32 = 42;
const SEASONS_Y: i32 = 618;
const ROWS_Y: i32 = 684;
const BACKDROP_H: i32 = 840;

/// Up/Down moves between these, top to bottom
#[derive(Clone, Copy, Debug, PartialEq)]
enum Zone {
    Buttons,
    Seasons,
    Episodes,
    /// One of the page's own rows (index into `rows`)
    Row(usize),
}

/// The zones that exist, top to bottom
fn zones(has_seasons: bool, has_episodes: bool, shown_rows: &[usize]) -> Vec<Zone> {
    let mut out = vec![Zone::Buttons];
    if has_seasons {
        out.push(Zone::Seasons);
    }
    if has_episodes {
        out.push(Zone::Episodes);
    }
    out.extend(shown_rows.iter().map(|&i| Zone::Row(i)));
    out
}

/// The zone `delta` from `current`; None past either end
fn move_zone(zones: &[Zone], current: Zone, delta: i32) -> Option<Zone> {
    let at = zones.iter().position(|z| *z == current).unwrap_or(0) as i32;
    let next = at + delta;
    (next >= 0 && (next as usize) < zones.len()).then(|| zones[next as usize])
}

/// Where the info block's parts go: (title, meta, text, buttons) tops, bottom of the buttons
#[derive(Debug, PartialEq)]
struct InfoLayout {
    title_y: i32,
    meta_y: i32,
    text_y: i32,
    buttons_y: i32,
}

fn info_layout(title_lines: usize, text_lines: usize, has_meta: bool) -> InfoLayout {
    let title_y = INFO_Y;
    let meta_y = title_y + title_lines as i32 * TITLE_LINE + META_GAP;
    let text_y = meta_y + if has_meta { META_H } else { 0 } + TEXT_GAP;
    let buttons_y = text_y + text_lines as i32 * TEXT_LINE + BUTTONS_GAP;
    InfoLayout { title_y, meta_y, text_y, buttons_y }
}

fn is_season(item: &Item) -> bool {
    item.kind == "season" || item.kind == "show"
}

/// "Sæson 2  ·  8 sæsoner  ·  10 afsnit  ·  2024" for a season; "subtitle  ·  58 min  ·  2024" otherwise
fn meta_line(page: &Page, item: &Item, season: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if season {
        parts.push(format!("Sæson {}", if item.season_number == 0 { 1 } else { item.season_number }));
        if page.seasons.len() > 1 {
            parts.push(format!("{} sæsoner", page.seasons.len()));
        }
        parts.push(format!("{} afsnit", page.episodes.len()));
    } else {
        if !item.subtitle.is_empty() {
            parts.push(item.subtitle.clone());
        }
        if item.duration > 0 {
            parts.push(format_duration(item.duration));
        }
    }
    if item.year > 0 {
        parts.push(item.year.to_string());
    }
    parts.join("  ·  ")
}

/// What Afspil says: "Afspil", or for a season "Afspil afsnit 1"
fn play_label(season: bool, first: &Item) -> String {
    if season { format!("Afspil afsnit {}", if first.episode_number == 0 { 1 } else { first.episode_number }) } else { "Afspil".into() }
}

/// The episode a season's row starts at (`at`: its id; '' or unknown: the first)
fn episode_start(episodes: &[Item], at: &str) -> usize {
    episodes.iter().position(|e| e.id == at).unwrap_or(0)
}

/// How far the row's rows above the focused one lift the page (rows are `pitches` tall); 0 when the focus is above
fn lift(pitches: &[i32], focused: Option<usize>) -> i32 {
    focused.map(|f| pitches[..f.min(pitches.len())].iter().sum()).unwrap_or(0)
}

/// Gets a start ready once the focus has rested PREPARE_MS (the clock is the caller's, ms)
#[derive(Debug, Default)]
struct PrepareTimer {
    due: Option<u64>,
}

impl PrepareTimer {
    /// A key: starts the wait over
    fn touch(&mut self, now: u64) {
        self.due = Some(now + PREPARE_MS);
    }

    fn cancel(&mut self) {
        self.due = None;
    }

    /// True once, when the wait is over
    fn poll(&mut self, now: u64) -> bool {
        match self.due {
            Some(d) if now >= d => {
                self.due = None;
                true
            }
            _ => false,
        }
    }
}

pub struct DetailView {
    path: String,
    pending: Pending<Page>,
    status: LoadStatus,
    base: Instant,
    item: Option<Item>,
    season: bool,
    title_lines: Vec<String>,
    meta: String,
    text_lines: Vec<String>,
    buttons: ButtonRow,
    /// What Afspil plays
    play_target: Option<Item>,
    seasons: Vec<Season>,
    season_tabs: Vec<(i32, i32)>,
    pick: SeasonPick,
    season_pending: Pending<(usize, Page)>,
    episodes: Option<RowView>,
    /// The page's own rows, under the episodes; they show once they turn out to have items
    rows: Vec<RowView>,
    /// DR's "Mere som dette" for the page's title (asked when logged in; the row joins `rows` when it has titles)
    related: Pending<Vec<Item>>,
    zone: Zone,
    has_focus: bool,
    offset: Anim,
    prepare: PrepareTimer,
    prepare_job: Pending<()>,
    prefetch_seasons: Vec<Pending<()>>,
    /// The tab whose neighbours were asked for (once each time the focus comes to rest there, whatever DR answered)
    prefetched: Option<usize>,
    started: bool,
    /// LIST, and the button next to Afspil: put it on Min liste
    actions: ListActions,
    /// The button that adds to / removes from Min liste (None: the page's item cannot go there)
    list_button: Option<usize>,
    /// Whether the page's item is on Min liste, and DR's answers to asking and to a press
    list: Option<ListButton>,
    list_check: Pending<Option<bool>>,
    list_toggle: Pending<Toggled>,
    /// What the page calls the title, for the removal's toast
    list_title: String,
    /// The Trailer button (None: DR lists no trailer for the title) and the trailer's page being looked up
    trailer_button: Option<usize>,
    trailer_job: Pending<Option<Item>>,
    /// The title's preview clip over the backdrop
    clip: Clip,
    /// Where the user is in the season shown (None: no episodes)
    plan: Option<UpNext>,
    /// The page chose the season by itself (the one last watched, the next after a finished one); the user moving
    /// over the tabs ends that
    auto_season: bool,
}

impl DetailView {
    pub fn new(path: &str) -> DetailView {
        DetailView {
            path: path.to_string(),
            pending: Pending::none(),
            status: LoadStatus::loading(),
            base: Instant::now(),
            item: None,
            season: false,
            title_lines: Vec::new(),
            meta: String::new(),
            text_lines: Vec::new(),
            buttons: ButtonRow::new(),
            play_target: None,
            seasons: Vec::new(),
            season_tabs: Vec::new(),
            pick: SeasonPick::default(),
            season_pending: Pending::none(),
            episodes: None,
            rows: Vec::new(),
            related: Pending::none(),
            zone: Zone::Buttons,
            has_focus: true,
            offset: Anim::new(0.0),
            prepare: PrepareTimer::default(),
            prepare_job: Pending::none(),
            prefetch_seasons: Vec::new(),
            prefetched: None,
            started: false,
            actions: ListActions::default(),
            list_button: None,
            list: None,
            list_check: Pending::none(),
            list_toggle: Pending::none(),
            list_title: String::new(),
            trailer_button: None,
            trailer_job: Pending::none(),
            clip: Clip::default(),
            plan: None,
            auto_season: true,
        }
    }

    /// What LIST acts on: the focused tile of an episode or page row, else the page's own item
    fn list_target(&self) -> Option<Item> {
        match self.zone {
            Zone::Episodes => self.episodes.as_ref().and_then(|e| e.focused().cloned()),
            Zone::Row(i) => self.rows.get(i).and_then(|r| r.focused().cloned()),
            _ => self.item.clone(),
        }
    }

    fn now_ms(&self, ctx: &Ctx) -> u64 {
        ctx.now.saturating_duration_since(self.base).as_millis() as u64
    }

    fn load(&mut self, ctx: &mut Ctx) {
        let path = self.path.clone();
        self.status = LoadStatus::loading();
        self.pending = ctx.jobs.run(move |net| catalog::get_page(net, &path));
    }

    fn render(&mut self, ctx: &mut Ctx, page: Page) {
        let Some(item) = page.item.clone() else {
            self.status = LoadStatus { text: "Programmet findes ikke længere.".into(), failed: false };
            return;
        };
        self.status = LoadStatus::default();
        self.season = is_season(&item);
        let title = if self.season && !page.show_title.is_empty() { page.show_title.clone() } else { item.title.clone() };
        self.title_lines = ctx.gfx.wrap(F_DETAIL_TITLE, &title, INFO_W, TITLE_LINES);
        self.meta = meta_line(&page, &item, self.season);
        self.text_lines = ctx.gfx.wrap(F_HERO_TEXT, &item.description, INFO_W, TEXT_LINES);
        let first = if self.season { page.episodes.first().cloned() } else { Some(item.clone()) };
        self.buttons = ButtonRow::new();
        if let Some(first) = &first {
            self.buttons.add(&play_label(self.season, first));
        }
        self.list_title = title;
        let listable = plan_list_key(&item, true) != ListPlan::Ignore;
        self.list = listable.then(|| ListButton::new(&item));
        self.list_button = self.list.as_ref().map(|b| {
            self.buttons.add_icon(b.label(), b.icon(), mylist::widest_label());
            usize::from(first.is_some())
        });
        self.trailer_button = trailer::button_index(&item, self.buttons.len());
        if self.trailer_button.is_some() {
            self.buttons.add(trailer::LABEL);
        }
        self.play_target = first;
        if page.seasons.len() > 1 {
            let numbers: Vec<u32> = page.seasons.iter().map(|s| s.number).collect();
            self.season_tabs = measure_season_tabs(ctx.gfx, &numbers);
            self.pick.index = page.seasons.iter().position(|s| s.id == page.season_id).unwrap_or(0);
            self.seasons = page.seasons.clone();
        }
        self.item = Some(item.clone());
        if !page.episodes.is_empty() {
            // An episode's page: the row starts at it; a season's: where the user is
            self.set_episodes(ctx, page.episodes.clone(), if self.season { "" } else { &item.id });
        }
        self.rows = page.rows.iter().cloned().map(RowView::new).collect();
        self.ask_related(ctx, &item);
        // A series page opens on the season the user was last in
        if self.season {
            self.follow_memory(ctx);
        }
        self.mark();
        self.refresh_marks(ctx);
        self.check_list(ctx);
        self.prepare.touch(self.now_ms(ctx));
        ctx.animate(Duration::from_millis(300));
    }

    /// "Mere som dette": DR's related titles, only with a login (DR answers 401 without one: no row, no message)
    fn ask_related(&mut self, ctx: &mut Ctx, item: &Item) {
        self.related = Pending::none();
        if !session::logged_in() {
            return;
        }
        if let Some(id) = related::ask_about(item) {
            self.related = ctx.jobs.run(move |net| catalog::get_related(net, &id));
        }
    }

    /// DR's answer: one more row under the page's own, or nothing (also on a failure, which only the log shows)
    fn on_related(&mut self, ctx: &mut Ctx, answer: Result<Vec<Item>, String>) {
        let (Some(item), Ok(items)) = (self.item.as_ref(), answer.as_ref().map_err(|e| crate::log(&format!("detail {}: related: {e}", self.path)))) else { return };
        let existing: Vec<(&str, &str)> = self.rows.iter().map(|r| (r.data.id.as_str(), r.data.title.as_str())).collect();
        let Some(row) = related::row(item, items.clone(), &existing) else { return };
        crate::log(&format!("detail {}: related, {} titles", self.path, row.items.len()));
        self.rows.push(RowView::new(row));
        self.mark();
        ctx.animate(Duration::from_millis(300));
    }

    /// Asks DR whether the page's item is on Min liste (a worker; logged out: a plus and nothing to ask)
    fn check_list(&mut self, ctx: &mut Ctx) {
        let (Some(item), Some(b)) = (self.item.clone(), self.list.as_mut()) else { return };
        let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) else {
            b.logged_out();
            self.sync_list_button();
            return;
        };
        let account = s.account.clone();
        b.checking();
        self.list_check = ctx.jobs.run(move |_| Ok(mylist::check_job(&account, &item)));
    }

    /// The Min liste button's icon and text from its state (the focus stays on it)
    fn sync_list_button(&mut self) {
        if let (Some(i), Some(b)) = (self.list_button, &self.list) {
            self.buttons.set_icon(i, b.label(), b.icon());
        }
    }

    /// OK on the Min liste button, or LIST on the page's own title: switches at once, DR is asked in the background
    /// (a failed one turns the button back, with its toast). Logged out: the login hint.
    fn press_list(&mut self, ctx: &mut Ctx) {
        let (Some(item), Some(b)) = (self.item.clone(), self.list.as_mut()) else { return };
        match b.press(session::logged_in()) {
            Press::Login => ctx.toast(login_text::LOGIN_FOR_LIST),
            Press::Wait => {}
            Press::Add | Press::Remove => {
                let Some(s) = session::get() else { return };
                let account = s.account.clone();
                if b.is_on() {
                    self.list_toggle = ctx.jobs.run(move |_| Ok(mylist::add_job(&account, &item)));
                } else {
                    let title = self.list_title.clone();
                    self.list_toggle = ctx.jobs.run(move |_| Ok(mylist::remove_job(&account, &item, &title)));
                }
            }
        }
        self.sync_list_button();
        ctx.animate(Duration::from_millis(100));
    }

    /// The episodes' bars, checks, badge and Afspil from where the user is now (the page was opened, the player closed,
    /// something was marked seen, DR's positions arrived); the row moves to it unless the focus is on it
    fn refresh_marks(&mut self, ctx: &mut Ctx) {
        if let Some(mut items) = self.episodes.as_ref().map(|e| e.items.clone()) {
            self.plan = self.mark_episodes(&mut items);
            let on_row = self.zone == Zone::Episodes;
            if let Some(e) = &mut self.episodes {
                e.items = items;
                if let (Some(plan), false) = (self.plan, on_row) {
                    e.set_focus(ctx, plan.index());
                }
            }
        }
        self.update_play();
        if self.season && self.episodes.is_some() {
            self.follow_memory(ctx);
        }
        ctx.animate(Duration::from_millis(100));
    }

    /// at: the episode the row starts at ('' = where the user is in the season)
    fn set_episodes(&mut self, ctx: &mut Ctx, episodes: Vec<Item>, at: &str) {
        let mut row = RowView::new(Row { id: "episodes".into(), title: "Afsnit".into(), kind: RowKind::Landscape, items: episodes, ..Default::default() });
        self.plan = self.mark_episodes(&mut row.items);
        let start = if at.is_empty() { self.plan.map_or(0, |p| p.index()) } else { episode_start(&row.items, at) };
        row.set_focus(ctx, start);
        row.set_active(self.has_focus && self.zone == Zone::Episodes);
        self.episodes = Some(row);
        self.update_play();
        // A finished season, opened by itself: on to the next one (once)
        if self.season && self.auto_season && matches!(self.plan, Some(UpNext::Done(_))) && self.pick.index + 1 < self.seasons.len() {
            self.auto_season = false;
            self.select_season(ctx, self.pick.index as i32 + 1);
        }
    }

    /// The episodes' bars, checks and the badge where the user is; returns where that is
    fn mark_episodes(&self, items: &mut [Item]) -> Option<UpNext> {
        let show = self.item.as_ref().map(|i| i.show_id.as_str()).unwrap_or("");
        let last = series::memory().recall(show).map(|a| a.episode);
        let plan = series::up_next(items, series::watched, last.as_deref());
        series::mark(items, series::watched, plan.map(|p| (p.index(), p.badge())).filter(|(_, b)| !b.is_empty()));
        plan
    }

    /// Afspil and the meta line from where the user is: a season plays the episode to continue, a single title says
    /// whether it continues or plays again
    fn update_play(&mut self) {
        let Some(item) = self.item.clone() else { return };
        if self.season {
            let Some(row) = &self.episodes else { return };
            if let Some(plan) = self.plan {
                self.play_target = row.items.get(plan.index()).cloned();
                self.buttons.relabel(0, &series::play_label(&plan, &row.items));
            }
            let number = self.seasons.get(self.pick.index).map_or(item.season_number, |s| s.number);
            let c = series::count(&row.items, series::watched);
            self.meta = series::season_meta(number, self.seasons.len(), c, item.year);
        } else if self.play_target.is_some() && self.list_button != Some(0) {
            let w = series::watched(&item.id);
            self.buttons.relabel(0, &series::title_label(w.as_ref(), item.duration));
        }
    }

    /// The season the user was last in, when the page shows another (the page opened, or Back from the player after
    /// it went on into the next season); not while the user is on the tabs
    fn follow_memory(&mut self, ctx: &mut Ctx) {
        if !self.auto_season || self.zone == Zone::Seasons || self.seasons.is_empty() {
            return;
        }
        let show = self.item.as_ref().map(|i| i.show_id.clone()).unwrap_or_default();
        let shown = self.seasons.get(self.pick.index).map(|s| s.id.clone()).unwrap_or_default();
        if let Some(i) = series::opening_season(&self.seasons, &shown, series::memory().recall(&show).as_ref()) {
            self.select_season(ctx, i as i32);
        }
    }

    fn shown_rows(&self) -> Vec<usize> {
        self.rows.iter().enumerate().filter(|(_, r)| r.loaded && !r.items.is_empty()).map(|(i, _)| i).collect()
    }

    fn zone_list(&self) -> Vec<Zone> {
        zones(!self.seasons.is_empty(), self.episodes.is_some(), &self.shown_rows())
    }

    /// The rows shown, top to bottom, with their heights
    fn row_pitches(&self) -> Vec<(Zone, i32)> {
        let mut out = Vec::new();
        if let Some(e) = &self.episodes {
            out.push((Zone::Episodes, row_pitch(e.data.kind)));
        }
        for i in self.shown_rows() {
            out.push((Zone::Row(i), row_pitch(self.rows[i].data.kind)));
        }
        out
    }

    /// Marks the active zone and scrolls the rows above the focused one away, so it stays in view
    fn mark(&mut self) {
        let (zone, has) = (self.zone, self.has_focus);
        self.buttons.set_active(has && zone == Zone::Buttons);
        if let Some(e) = &mut self.episodes {
            e.set_active(has && zone == Zone::Episodes);
        }
        for (i, r) in self.rows.iter_mut().enumerate() {
            r.set_active(has && zone == Zone::Row(i));
        }
        let pitches = self.row_pitches();
        let at = pitches.iter().position(|(z, _)| *z == zone);
        let heights: Vec<i32> = pitches.iter().map(|(_, h)| *h).collect();
        self.offset.set(lift(&heights, at) as f32, SCROLL);
    }

    fn move_to(&mut self, ctx: &mut Ctx, delta: i32) -> bool {
        match move_zone(&self.zone_list(), self.zone, delta) {
            Some(z) => {
                self.zone = z;
                self.mark();
                ctx.animate(SCROLL + Duration::from_millis(50));
                true
            }
            // Down at the bottom is used (nothing more); Up at the top goes to the shell
            None => delta > 0,
        }
    }

    fn play(&self, ctx: &mut Ctx, item: Item) {
        let playlist = self.episodes.as_ref().map(|e| e.items.clone()).unwrap_or_default();
        ctx.act(Action::Play(Box::new(VodPlayerView::new(item, playlist))));
    }

    /// OK on Trailer: its page is looked up on a worker; it plays when found (`update`)
    fn press_trailer(&mut self, ctx: &mut Ctx) {
        let Some(path) = self.item.as_ref().and_then(|i| trailer::first(i)).map(str::to_string) else { return };
        if !self.trailer_job.waiting() {
            self.trailer_job = ctx.jobs.run(move |net| trailer::resolve(net, &path));
        }
    }

    fn select_season(&mut self, ctx: &mut Ctx, index: i32) {
        let kept = usize::try_from(index).ok().and_then(|i| self.seasons.get(i)).is_some_and(|s| catalog::page_kept(&s.path));
        let now = self.now_ms(ctx);
        if self.pick.select(index, self.seasons.len(), now, kept) {
            ctx.animate(Duration::from_millis(100));
        }
    }

    /// What the focus rests on in one of the page's rows: its page is fetched ahead (detail.ts `prefetchSoon`; not for
    /// the buttons and the episodes, which play)
    fn prefetch_target(&self) -> Option<Item> {
        match self.zone {
            Zone::Row(i) => self.rows.get(i).and_then(|r| r.focused().cloned()),
            _ => None,
        }
    }

    /// What the focus rests on gets ready: the playback info for Afspil or an episode
    fn prepare_now(&mut self, ctx: &mut Ctx) {
        let target = match self.zone {
            Zone::Buttons => self.play_target.clone(),
            Zone::Episodes => self.episodes.as_ref().and_then(|e| e.focused().cloned()),
            _ => None,
        };
        if let Some(item) = target.filter(|i| !i.id.is_empty()) {
            // The same one prepared start as a tile's (prefetch.rs): the playback info (cached 2 min) and, for an HLS
            // title, its playlists and key: the connection to DR's CDN is open and the DRM check done when Afspil is
            // pressed (vod-player.ts `prepareStart`). The newest wins
            match prefetch::prepared().begin(&item.id, prefetch::memory_available_kb()) {
                Begin::Go(ticket) => {
                    self.prepare_job = ctx.jobs.run(move |net| {
                        prefetch::prepare_start_now(net, ticket, &item.id);
                        Ok(())
                    });
                }
                Begin::Have => {}
                Begin::NoMemory(kb) => crate::log(&format!("prefetch: no start prepared ({kb:?} kB available)")),
            }
        }
    }
}

impl View for DetailView {
    fn show(&mut self, ctx: &mut Ctx) {
        if !self.started {
            self.started = true;
            self.load(ctx);
        }
        // Back from the player: the bars, checks, badge and Afspil show where the user is now; the row moves to it
        // unless the focus is on it. And Min liste may have changed meanwhile.
        if self.item.is_some() {
            self.refresh_marks(ctx);
            self.check_list(ctx);
        }
    }

    fn hide(&mut self, ctx: &mut Ctx) {
        self.clip.leave(ctx);
        self.prepare.cancel();
        // A trailer still being looked up does not start after the user has gone elsewhere
        self.trailer_job = Pending::none();
    }

    fn update(&mut self, ctx: &mut Ctx) {
        self.actions.update(ctx);
        // The backdrop's clip while the focus rests on the buttons
        let want = self
            .item
            .as_ref()
            .filter(|_| self.zone == Zone::Buttons)
            .and_then(|it| kanal_core::clip::of(it, crate::session::settings().previews()).map(str::to_string));
        let focused = self.has_focus;
        self.clip.update(ctx, want.as_deref(), focused, rect(0, 0, W, BACKDROP_H));
        if let Some(answer) = self.list_check.poll()
            && let (Ok(Some(on)), Some(b)) = (answer, self.list.as_mut())
                && b.known(on) {
                    self.sync_list_button();
                    ctx.animate(Duration::from_millis(100));
                }
        if let Some(answer) = self.list_toggle.poll()
            && let Some(b) = self.list.as_mut() {
                // (A job that failed outright: back to what the button was)
                let toggled = answer.unwrap_or_else(|_| Toggled { on: !b.is_on(), toast: kanal_core::misc::toasts::TOAST_ADD_FAILED.to_string() });
                b.done(&toggled);
                if !toggled.toast.is_empty() {
                    ctx.toast(&toggled.toast);
                }
                self.sync_list_button();
                ctx.animate(Duration::from_millis(100));
            }
        if let Some(answer) = self.related.poll() {
            self.on_related(ctx, answer);
        }
        match self.trailer_job.poll() {
            Some(Ok(Some(t))) => ctx.act(Action::Play(Box::new(VodPlayerView::new(t, Vec::new())))),
            Some(Ok(None)) => ctx.toast("Traileren findes ikke hos DR."),
            Some(Err(e)) => {
                crate::log(&format!("trailer: {e}"));
                ctx.toast("Kunne ikke hente traileren.");
            }
            None => {}
        }
        match self.pending.poll() {
            Some(Ok(page)) => {
                crate::log(&format!("detail {}: {} episodes, {} rows", self.path, page.episodes.len(), page.rows.len()));
                self.render(ctx, page);
            }
            Some(Err(e)) => {
                crate::log(&format!("detail {}: {e}", self.path));
                self.status = LoadStatus { text: "Kunne ikke hente programmet.".into(), failed: true };
                ctx.animate(Duration::from_millis(100));
            }
            None => {}
        }
        let now = self.now_ms(ctx);
        if let Some(i) = self.pick.poll(now)
            && let Some(s) = self.seasons.get(i) {
                let (path, k) = (s.path.clone(), i);
                self.season_pending = ctx.jobs.run(move |net| catalog::get_page(net, &path).map(|p| (k, p)));
            }
        match self.season_pending.poll() {
            // Only the season the tabs still rest on
            Some(Ok((k, page))) if k == self.pick.index => {
                self.set_episodes(ctx, page.episodes, "");
                self.mark();
                ctx.animate(Duration::from_millis(300));
            }
            Some(Err(e)) => {
                crate::log(&format!("detail {}: season: {e}", self.path));
                self.pick.failed(now);
            }
            _ => {}
        }
        if self.prepare.poll(now) {
            self.prepare_now(ctx);
        }
        let _ = self.prepare_job.poll();
        self.prefetch_seasons.retain_mut(|p| p.poll().is_none() && p.waiting());
        let mut changed = false;
        for r in &mut self.rows {
            r.load(ctx);
            changed |= r.update(ctx);
        }
        if changed {
            // A row that turned out to have items shows; the zone it replaced stays valid
            if !self.zone_list().contains(&self.zone) {
                self.zone = Zone::Buttons;
            }
            self.mark();
            ctx.animate(Duration::from_millis(300));
        }
        if let Some(e) = &mut self.episodes {
            e.update(ctx);
        }
        // The season tabs' neighbours fetched ahead once the focus rests on them
        if self.zone == Zone::Seasons && self.pick.due.is_none() && self.prefetched != Some(self.pick.index) {
            self.prefetched = Some(self.pick.index);
            for i in [self.pick.index.wrapping_sub(1), self.pick.index + 1] {
                if let Some(s) = self.seasons.get(i) {
                    let path = s.path.clone();
                    if !catalog::page_kept(&path) {
                        self.prefetch_seasons.push(ctx.jobs.run(move |net| catalog::get_page(net, &path).map(|_| ())));
                    }
                }
            }
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        if self.offset.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        if let Some(item) = &self.item {
            let url = banner_image(item);
            // A preview clip under the backdrop: the picture fades out over it
            self.clip.punch(ctx, rect(0, 0, W, BACKDROP_H));
            if let Some((tex, fade)) = ctx.images.get(&url) {
                ctx.gfx.image(tex, rect(0, 0, W, BACKDROP_H), fade * self.clip.alpha());
            }
        }
        // The shade: dark on the left for the text, dark below for the rows
        let b = rgba(0, 0, 0, 255);
        ctx.gfx.gradient_h(rect(0, 0, W * 55 / 100, H), b, 0.82, 0.35);
        ctx.gfx.gradient_h(rect(W * 55 / 100, 0, W * 25 / 100, H), b, 0.35, 0.0);
        ctx.gfx.gradient_v(rect(0, H * 35 / 100, W, H * 37 / 100), b, 0.0, 0.92);
        ctx.gfx.fill(rect(0, H * 72 / 100, W, H - H * 72 / 100), black(0.92));
        self.status.draw(ctx, 144);
        if self.item.is_none() {
            return;
        }
        let off = self.offset.value().round() as i32;
        let l = info_layout(self.title_lines.len(), self.text_lines.len(), !self.meta.is_empty());
        if l.buttons_y + BUTTON_H - off > 0 {
            for (k, line) in self.title_lines.iter().enumerate() {
                ctx.gfx.text_in(F_DETAIL_TITLE, line, INFO_X, l.title_y + k as i32 * TITLE_LINE - off, TITLE_LINE, white(1.0));
            }
            ctx.gfx.text_in(F_HERO_SUB, &self.meta, INFO_X, l.meta_y - off, META_H, white(0.6));
            for (k, line) in self.text_lines.iter().enumerate() {
                ctx.gfx.text_in(F_HERO_TEXT, line, INFO_X, l.text_y + k as i32 * TEXT_LINE - off, TEXT_LINE, white(0.82));
            }
            self.buttons.draw(ctx, INFO_X, l.buttons_y - off);
        }
        if !self.seasons.is_empty() {
            self.draw_seasons(ctx, SEASONS_Y - off);
        }
        let mut y = ROWS_Y - off;
        let order = self.row_pitches();
        for (zone, pitch) in order {
            let row = match zone {
                Zone::Episodes => self.episodes.as_mut(),
                Zone::Row(i) => self.rows.get_mut(i),
                _ => None,
            };
            if let Some(r) = row {
                if y + pitch > 0 && y < H {
                    r.draw(ctx, y);
                } else if (H..2 * H).contains(&y) {
                    r.prefetch(ctx);
                }
            }
            y += pitch;
        }
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        let now = self.now_ms(ctx);
        // Restarted before the key is handled (a key that opens another screen clears it in hide()); OK starts or opens
        if key == Key::Ok {
            self.prepare.cancel();
        } else {
            self.prepare.touch(now);
        }
        match key {
            Key::Up | Key::Down => {
                let moved = self.move_to(ctx, if key == Key::Up { -1 } else { 1 });
                if moved {
                    ctx.act(Action::Prefetch(self.prefetch_target(), None));
                }
                moved
            }
            Key::Left | Key::Right => {
                let d = if key == Key::Left { -1 } else { 1 };
                match self.zone {
                    Zone::Buttons => self.buttons.move_by(d),
                    Zone::Seasons => {
                        self.auto_season = false;
                        self.select_season(ctx, self.pick.index as i32 + d);
                    }
                    Zone::Episodes => {
                        if let Some(e) = &mut self.episodes {
                            e.move_by(ctx, d);
                        }
                    }
                    Zone::Row(i) => {
                        if let Some(r) = self.rows.get_mut(i) {
                            r.move_by(ctx, d);
                        }
                    }
                }
                ctx.animate(Duration::from_millis(100));
                ctx.act(Action::Prefetch(self.prefetch_target(), None));
                true
            }
            Key::Ok => {
                match self.zone {
                    Zone::Buttons => {
                        if self.list_button == Some(self.buttons.index()) {
                            self.press_list(ctx);
                        } else if self.trailer_button == Some(self.buttons.index()) {
                            self.press_trailer(ctx);
                        } else if let Some(t) = self.play_target.clone() {
                            self.play(ctx, t);
                        }
                    }
                    // An episode plays; anything else opens its own page
                    Zone::Episodes => {
                        if let Some(it) = self.episodes.as_ref().and_then(|e| e.focused().cloned()) {
                            self.play(ctx, it);
                        }
                    }
                    Zone::Row(i) => {
                        if let Some(it) = self.rows.get(i).and_then(|r| r.focused().cloned()) {
                            ctx.act(Action::Open(it));
                        }
                    }
                    Zone::Seasons => {}
                }
                true
            }
            // The page's own title (the buttons, the tabs): the button's toggle; a tile of a row: added to Min liste
            Key::List if self.list.is_some() && !matches!(self.zone, Zone::Episodes | Zone::Row(_)) => {
                self.press_list(ctx);
                true
            }
            Key::List => self.list_target().is_some_and(|it| self.actions.list_key(ctx, &it)),
            // A tile: its panel (an episode plays, as OK does); the buttons: the programme's own (no Åbn: it is open)
            Key::Hold => match self.zone {
                Zone::Episodes => {
                    let it = self.episodes.as_ref().and_then(|e| e.focused().cloned());
                    let extra = it.as_ref().map(|i| marking_buttons(i, series::watched(&i.id).as_ref())).unwrap_or_default();
                    hold_key_with(ctx, it.as_ref(), None, OpenWith::Play, extra)
                }
                Zone::Row(i) => {
                    let it = self.rows.get(i).and_then(|r| r.focused().cloned());
                    hold_key(ctx, it.as_ref(), None, OpenWith::Open)
                }
                Zone::Buttons | Zone::Seasons => {
                    let extra = self.page_marking();
                    hold_key_with(ctx, self.item.as_ref(), None, OpenWith::Nothing, extra)
                }
            },
            _ => false,
        }
    }

    fn list_changed(&mut self, ctx: &mut Ctx, change: &crate::session::ListChange) {
        let Some(b) = self.list.as_mut() else { return };
        if b.heard(change.list, &change.item.id, change.index) {
            self.sync_list_button();
            ctx.animate(Duration::from_millis(100));
        }
    }

    fn refresh_personal(&mut self, ctx: &mut Ctx) {
        // DR's positions came in (watching, a mark): the marks again; the list may have changed in a way no event told
        if self.item.is_some() {
            self.refresh_marks(ctx);
            self.check_list(ctx);
        }
    }

    fn watched_changed(&mut self, ctx: &mut Ctx) {
        if self.item.is_some() {
            self.refresh_marks(ctx);
        }
    }

    fn set_focused(&mut self, focused: bool) {
        if focused != self.has_focus {
            self.has_focus = focused;
            self.mark();
        }
    }

    fn path(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn retry(&mut self, ctx: &mut Ctx) -> bool {
        if !self.status.failed {
            return false;
        }
        self.load(ctx);
        true
    }
}

impl DetailView {
    /// The held OK's Markér buttons for the buttons zone: on a season, its Afspil marks the season; on a single title,
    /// any button marks the title (the page's own)
    fn page_marking(&self) -> Vec<(String, crate::views::holdpanel::HoldAction)> {
        if self.zone != Zone::Buttons {
            return Vec::new();
        }
        if self.season {
            let at = Some(self.buttons.index());
            let on_play = self.list_button != at && self.trailer_button != at;
            return match (&self.episodes, on_play) {
                (Some(e), true) => season_marking_buttons(&e.items, series::watched),
                _ => Vec::new(),
            };
        }
        self.item.as_ref().map(|i| marking_buttons(i, series::watched(&i.id).as_ref())).unwrap_or_default()
    }

    fn draw_seasons(&self, ctx: &mut Ctx, y: i32) {
        let numbers: Vec<u32> = self.seasons.iter().map(|s| s.number).collect();
        draw_season_tabs(ctx.gfx, &self.season_tabs, &numbers, self.pick.index, self.has_focus && self.zone == Zone::Seasons, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: &str, n: u32) -> Item {
        Item { id: id.into(), kind: "episode".into(), episode_number: n, ..Default::default() }
    }

    #[test]
    fn zones_top_to_bottom_and_moves() {
        let z = zones(true, true, &[0, 2]);
        assert_eq!(z, [Zone::Buttons, Zone::Seasons, Zone::Episodes, Zone::Row(0), Zone::Row(2)]);
        assert_eq!(move_zone(&z, Zone::Buttons, 1), Some(Zone::Seasons));
        assert_eq!(move_zone(&z, Zone::Episodes, 1), Some(Zone::Row(0)));
        assert_eq!(move_zone(&z, Zone::Row(2), 1), None);
        assert_eq!(move_zone(&z, Zone::Buttons, -1), None);
        // No seasons (a film): the buttons, then its rows
        assert_eq!(zones(false, false, &[1]), [Zone::Buttons, Zone::Row(1)]);
        // A zone that vanished (a row that came up empty) counts from the top
        assert_eq!(move_zone(&[Zone::Buttons, Zone::Episodes], Zone::Row(0), 1), Some(Zone::Episodes));
    }

    #[test]
    fn info_stacks_under_the_title() {
        let l = info_layout(1, 3, true);
        assert_eq!(l, InfoLayout { title_y: 138, meta_y: 138 + 84 + 18, text_y: 240 + 34 + 21, buttons_y: 295 + 120 + 42 });
        // A two-line title and no text push the rest by their lines
        let l = info_layout(2, 0, true);
        assert_eq!((l.meta_y, l.text_y, l.buttons_y), (324, 379, 421));
        // The longest block (2 + 3 lines) ends above the season tabs
        let l = info_layout(2, 3, true);
        assert!(l.buttons_y + BUTTON_H <= SEASONS_Y, "{}", l.buttons_y + BUTTON_H);
    }

    #[test]
    fn meta_lines_like_the_web_app() {
        let season = Item { kind: "season".into(), season_number: 2, year: 2024, ..Default::default() };
        let page = Page {
            seasons: vec![Season::default(), Season::default(), Season::default()],
            episodes: vec![ep("1", 1), ep("2", 2)],
            ..Default::default()
        };
        assert_eq!(meta_line(&page, &season, true), "Sæson 2  ·  3 sæsoner  ·  2 afsnit  ·  2024");
        // One season: no count of seasons; season 0 reads as 1
        let one = Page { episodes: vec![ep("1", 1)], ..Default::default() };
        assert_eq!(meta_line(&one, &Item { kind: "season".into(), ..Default::default() }, true), "Sæson 1  ·  1 afsnit");
        let film = Item { subtitle: "Dansk drama".into(), duration: 5340, year: 2019, ..Default::default() };
        assert_eq!(meta_line(&Page::default(), &film, false), "Dansk drama  ·  1 t 29 min  ·  2019");
        assert_eq!(meta_line(&Page::default(), &Item::default(), false), "");
    }

    #[test]
    fn play_button_label() {
        assert_eq!(play_label(false, &ep("1", 4)), "Afspil");
        assert_eq!(play_label(true, &ep("1", 4)), "Afspil afsnit 4");
        assert_eq!(play_label(true, &ep("1", 0)), "Afspil afsnit 1");
    }

    #[test]
    fn episode_row_starts_at_the_open_episode() {
        let eps = vec![ep("a", 1), ep("b", 2), ep("c", 3)];
        assert_eq!(episode_start(&eps, "c"), 2);
        assert_eq!(episode_start(&eps, "b"), 1);
        // A season page ('' as `at`), or an id not in the list: the first
        assert_eq!(episode_start(&eps, ""), 0);
        assert_eq!(episode_start(&eps, "zzz"), 0);
        assert_eq!(episode_start(&[], "a"), 0);
    }

    #[test]
    fn rows_above_the_focus_scroll_away() {
        let pitches = [375, 519, 375];
        assert_eq!(lift(&pitches, None), 0);
        assert_eq!(lift(&pitches, Some(0)), 0);
        assert_eq!(lift(&pitches, Some(1)), 375);
        assert_eq!(lift(&pitches, Some(2)), 375 + 519);
    }

    #[test]
    fn a_start_is_prepared_when_the_focus_rests() {
        let mut t = PrepareTimer::default();
        assert!(!t.poll(10_000));
        t.touch(1000);
        assert!(!t.poll(1499));
        // Another key: the wait starts over
        t.touch(1400);
        assert!(!t.poll(1899));
        assert!(t.poll(1900));
        // Once
        assert!(!t.poll(2000));
        // OK cancels
        t.touch(3000);
        t.cancel();
        assert!(!t.poll(9000));
    }
}
