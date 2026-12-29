//! Detail page for a programme, film, episode or season (src/dr/views/detail.ts, the TV's views/detail.rs). A season
//! shows its series title, season tabs and its episodes as a row; an episode shows its own title and its season the
//! same way, the row starting at it. The page's own rows follow below. Afspil plays the title (a season: its first
//! episode); an episode tile plays that episode with its season as the playlist (next episode).
//!
//! Where the user is (core `series.rs`, design in native/docs/series-nav.md): a series page opens on the season last
//! watched (and moves on after a finished one), Afspil continues there ("Fortsæt afsnit 5  ·  12 min tilbage"), the
//! episodes row starts at that episode with a badge, finished episodes carry a check and the meta line counts them.
//!
//! Min liste: the button next to Afspil shows whether the title is on Min liste (a plus and "Min liste", or a check and
//! "På Min liste": core's `mylist`) and a click or Enter adds or removes. The info panel (right-click, a held click, i)
//! of an episode and of the buttons also offers Markér som set / ikke set (core's `marking`; a season's Afspil: the season).
//!
//! Trailer: when DR lists one for the title (core's `trailer`), a "Trailer" button comes last; it looks the trailer's
//! page up on a worker and plays it in the player, which keeps no position for it. Without one there is no button.
//! Preview clip: a title with DR's short clip plays it muted over the backdrop once the focus has rested on the buttons
//! (`clip.rs`; Indstillinger › Forhåndsvisninger).

use kanal_core::api::account;
use kanal_core::api::catalog::{self, Item, Page, RowKind, Season, UserList, format_duration};
use kanal_core::related;
use kanal_core::jobs::Pending;
use kanal_core::mylist::{self, ListButton, Press, Toggled};
use kanal_core::panel::{HoldAction, OpenWith, marking_buttons, season_marking_buttons};
use kanal_core::series::{self, UpNext};
use kanal_core::{clip, playstate, session, trailer};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::clip::Clip;
use super::{AGAIN_MS, Action, Env, RowState, Screen, tile_panel, tile_panel_with};
use crate::player::VideoRect;
use crate::nav::{GridFocus, Key, Move};
use crate::theme;
use crate::ui::{self, Scrolls, Ui};

/// A season is fetched once the focus rests on its tab
const SEASON_MS: u64 = 300;
/// What the focus rests on gets its playback info fetched ahead once it has rested this long
const PREPARE_MS: u64 = 400;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Zone {
    Buttons,
    Seasons,
    Episodes,
    /// One of the page's own rows (index into `rows`)
    Row(usize),
}

fn zones(has_seasons: bool, has_episodes: bool, rows: usize) -> Vec<Zone> {
    let mut out = vec![Zone::Buttons];
    if has_seasons {
        out.push(Zone::Seasons);
    }
    if has_episodes {
        out.push(Zone::Episodes);
    }
    out.extend((0..rows).map(Zone::Row));
    out
}

/// The backdrop's size in the window (logical px): across the top right, 72 % of the width
fn backdrop_size(vw: f32) -> (f32, f32) {
    (vw * 0.72, vw * 0.72 * 9.0 / 16.0)
}

/// The page's backdrop picture as the page asks for it at this window width ("" for none); the prefetch asks for the same
/// address, so the picture is there when the page opens
pub fn backdrop_url(item: &Item, vw: f32) -> String {
    let src = if !item.images.wallpaper.is_empty() { &item.images.wallpaper } else { &item.images.tile };
    if src.is_empty() {
        return String::new();
    }
    let (bw, bh) = backdrop_size(vw);
    catalog::image_url(src, (bw * 2.0) as i32, (bh * 2.0) as i32, None)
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

pub struct DetailScreen {
    path: String,
    job: Pending<Page>,
    status: Option<String>,
    /// DR did not answer: when the page is asked for again (the app's clock)
    again_at: Option<u64>,
    item: Option<Item>,
    season: bool,
    title: String,
    meta: String,
    buttons: Vec<String>,
    play_target: Option<Item>,
    list_button: Option<usize>,
    /// Whether the page's title is on Min liste, DR's answers to asking and to a press, and what the page calls the title
    list: Option<ListButton>,
    list_check: Pending<Option<bool>>,
    list_toggle: Pending<Toggled>,
    list_title: String,
    /// Ask DR again whether it is on Min liste (the page is shown again, the lists changed)
    list_recheck: bool,
    seasons: Vec<Season>,
    season_index: usize,
    season_due: Option<u64>,
    season_job: Pending<(usize, Page)>,
    episodes: Vec<Item>,
    rows: Vec<RowState>,
    /// DR's "Mere som dette" for the page's title (asked when logged in; the row joins `rows` when it has titles)
    related: Pending<Vec<Item>>,
    focus: GridFocus,
    scrolls: Scrolls,
    page_scroll: ScrollHandle,
    /// The title the focus rests on (Afspil or an episode) and when its playback info is fetched ahead; the id last done
    prepare: Option<(String, u64)>,
    prepared: String,
    prepare_job: Pending<()>,
    started: bool,
    /// Afspil at once when the page is here (the command line's --play-path)
    autoplay: bool,
    /// Where the user is in the season shown
    plan: Option<UpNext>,
    /// The page chose the season by itself (the one last watched, the next after a finished one); the user picking a
    /// tab ends that
    auto_season: bool,
    /// The Trailer button (None: DR lists no trailer for the title) and the trailer's page being looked up
    trailer_button: Option<usize>,
    trailer_job: Pending<Option<Item>>,
    /// The title's preview clip over the backdrop
    clip: Clip,
}

impl DetailScreen {
    pub fn new(path: &str) -> DetailScreen {
        DetailScreen {
            path: path.to_string(),
            job: Pending::none(),
            status: Some("Henter …".into()),
            again_at: None,
            item: None,
            season: false,
            title: String::new(),
            meta: String::new(),
            buttons: Vec::new(),
            play_target: None,
            list_button: None,
            list: None,
            list_check: Pending::none(),
            list_toggle: Pending::none(),
            list_title: String::new(),
            list_recheck: false,
            seasons: Vec::new(),
            season_index: 0,
            season_due: None,
            season_job: Pending::none(),
            episodes: Vec::new(),
            rows: Vec::new(),
            related: Pending::none(),
            focus: GridFocus::default(),
            scrolls: Scrolls::default(),
            page_scroll: ScrollHandle::new(),
            prepare: None,
            prepared: String::new(),
            prepare_job: Pending::none(),
            started: false,
            autoplay: false,
            plan: None,
            auto_season: true,
            trailer_button: None,
            trailer_job: Pending::none(),
            clip: Clip::default(),
        }
    }

    /// Plays the page's title once it is here
    pub fn autoplay(mut self) -> DetailScreen {
        self.autoplay = true;
        self
    }

    fn zone_list(&self) -> Vec<Zone> {
        zones(self.seasons.len() > 1, !self.episodes.is_empty(), self.rows.len())
    }

    /// The focus model's rows: one per zone
    fn lengths(&self) -> Vec<usize> {
        self.zone_list()
            .iter()
            .map(|z| match z {
                Zone::Buttons => self.buttons.len(),
                Zone::Seasons => self.seasons.len(),
                Zone::Episodes => self.episodes.len(),
                Zone::Row(i) => self.rows.get(*i).filter(|r| r.loaded).map_or(0, |r| r.items.len()),
            })
            .collect()
    }

    fn zone_at(&self, row: usize) -> Option<Zone> {
        self.zone_list().get(row).copied()
    }

    fn render_page(&mut self, page: Page) {
        let Some(item) = page.item.clone() else {
            self.status = Some("Programmet findes ikke længere.".into());
            return;
        };
        self.status = None;
        self.season = is_season(&item);
        self.title = if self.season && !page.show_title.is_empty() { page.show_title.clone() } else { item.title.clone() };
        self.meta = meta_line(&page, &item, self.season);
        let first = if self.season { page.episodes.first().cloned() } else { Some(item.clone()) };
        self.buttons.clear();
        if let Some(first) = &first {
            self.buttons.push(play_label(self.season, first));
        }
        self.list_title = self.title.clone();
        self.list = account::listable(&session::to_account(&item), false).then(|| ListButton::new(&item));
        self.list_recheck = self.list.is_some();
        self.list_button = self.list.as_ref().map(|b| {
            self.buttons.push(b.label().into());
            self.buttons.len() - 1
        });
        self.trailer_button = trailer::button_index(&item, self.buttons.len());
        if self.trailer_button.is_some() {
            self.buttons.push(trailer::LABEL.into());
        }
        self.play_target = first;
        if page.seasons.len() > 1 {
            self.season_index = page.seasons.iter().position(|s| s.id == page.season_id).unwrap_or(0);
            self.seasons = page.seasons.clone();
        }
        self.item = Some(item.clone());
        // (Before the episodes: their row remembers the column it starts at)
        self.focus = GridFocus::default();
        // An episode's page: the row starts at it; a season's: where the user is
        self.set_episodes(page.episodes.clone(), if self.season { "" } else { &item.id });
        self.rows = page.rows.into_iter().map(RowState::new).collect();
        if self.season {
            self.follow_memory();
        }
        self.update_play();
        let lengths = self.lengths();
        self.focus.clamp(&lengths);
    }

    /// The episodes' bars, checks and the badge where the user is; returns where that is
    fn mark_episodes(&self, items: &mut [Item]) -> Option<UpNext> {
        let show = self.item.as_ref().map(|i| i.show_id.as_str()).unwrap_or("");
        let last = series::memory().recall(show).map(|a| a.episode);
        let plan = series::up_next(items, series::watched, last.as_deref());
        series::mark(items, series::watched, plan.map(|p| (p.index(), p.badge())).filter(|(_, b)| !b.is_empty()));
        plan
    }

    /// Afspil and the meta line from where the user is
    /// "Mere som dette": DR's related titles, only with a login (DR answers 401 without one: no row, no message)
    fn ask_related(&mut self, env: &mut Env) {
        self.related = Pending::none();
        if !session::logged_in() {
            return;
        }
        if let Some(id) = self.item.as_ref().and_then(related::ask_about) {
            self.related = env.jobs.run(move |net| catalog::get_related(net, &id));
        }
    }

    /// DR's answer: one more row under the page's own, or nothing (also on a failure, which only the log shows)
    fn on_related(&mut self, answer: Result<Vec<Item>, String>) -> bool {
        let items = match answer {
            Ok(items) => items,
            Err(e) => {
                eprintln!("kanal: detail {}: related: {e}", self.path);
                return false;
            }
        };
        let Some(item) = self.item.as_ref() else { return false };
        let existing: Vec<(&str, &str)> = self.rows.iter().map(|r| (r.row.id.as_str(), r.row.title.as_str())).collect();
        let Some(row) = related::row(item, items, &existing) else { return false };
        eprintln!("kanal: detail {}: related, {} titles", self.path, row.items.len());
        let items = row.items.clone();
        let mut state = RowState::kept(row, items);
        state.stale = false;
        self.rows.push(state);
        true
    }

    fn update_play(&mut self) {
        let Some(item) = self.item.clone() else { return };
        let play_button = self.play_target.is_some() && self.list_button != Some(0);
        if self.season {
            if let Some(plan) = self.plan {
                self.play_target = self.episodes.get(plan.index()).cloned();
                if play_button && let Some(b) = self.buttons.first_mut() {
                    *b = series::play_label(&plan, &self.episodes);
                }
            }
            let number = self.seasons.get(self.season_index).map_or(item.season_number, |s| s.number);
            let c = series::count(&self.episodes, series::watched);
            self.meta = series::season_meta(number, self.seasons.len(), c, item.year);
        } else if play_button && let Some(b) = self.buttons.first_mut() {
            *b = series::title_label(series::watched(&item.id).as_ref(), item.duration);
        }
    }

    /// The season the user was last in, when the page shows another (opened, or back from the player after it went
    /// on into the next season); not once the user picked a tab
    fn follow_memory(&mut self) {
        if !self.auto_season || self.seasons.is_empty() {
            return;
        }
        let show = self.item.as_ref().map(|i| i.show_id.clone()).unwrap_or_default();
        let shown = self.seasons.get(self.season_index).map(|s| s.id.clone()).unwrap_or_default();
        if let Some(i) = series::opening_season(&self.seasons, &shown, series::memory().recall(&show).as_ref()) {
            self.pick_season(i, 0, true);
        }
    }

    fn set_episodes(&mut self, mut episodes: Vec<Item>, at: &str) {
        self.plan = self.mark_episodes(&mut episodes);
        let start = if at.is_empty() { self.plan.map_or(0, |p| p.index()) } else { episode_start(&episodes, at) };
        self.episodes = episodes;
        self.update_play();
        // A finished season, opened by itself: on to the next one (once)
        if self.season && self.auto_season && matches!(self.plan, Some(UpNext::Done(_))) && self.season_index + 1 < self.seasons.len() {
            self.auto_season = false;
            self.pick_season(self.season_index + 1, 0, true);
        }
        if let Some(row) = self.zone_list().iter().position(|z| *z == Zone::Episodes) {
            // The row starts at the open episode (keeping the focus where it is)
            let here = self.focus.get();
            self.focus.set(row, start);
            if here.0 != row {
                self.focus.set(here.0, here.1);
            }
            self.scrolls.get(row).scroll_to_item(start);
        }
    }

    fn activate(&mut self, env: &mut Env) {
        let (r, c) = self.focus.get();
        match self.zone_at(r) {
            Some(Zone::Buttons) => {
                if Some(c) == self.list_button {
                    self.press_list(env);
                } else if Some(c) == self.trailer_button {
                    self.press_trailer(env);
                } else if let Some(item) = self.play_target.clone() {
                    env.act(Action::PlayVod { item, playlist: self.episodes.clone(), from: None });
                }
            }
            Some(Zone::Seasons) => {
                self.auto_season = false;
                self.pick_season(c, env.mono_ms, true);
            }
            Some(Zone::Episodes) => {
                if let Some(item) = self.episodes.get(c).cloned() {
                    env.act(Action::PlayVod { item, playlist: self.episodes.clone(), from: None });
                }
            }
            Some(Zone::Row(i)) => {
                if let Some(row) = self.rows.get(i)
                    && let Some(item) = row.items.get(c)
                {
                    env.act(Action::OpenIn(item.clone(), row.row.list));
                }
            }
            None => {}
        }
    }

    /// Trailer: its page is looked up on a worker; it plays when found (`update`)
    fn press_trailer(&mut self, env: &mut Env) {
        let Some(path) = self.item.as_ref().and_then(|i| trailer::first(i)).map(str::to_string) else { return };
        if !self.trailer_job.waiting() {
            self.trailer_job = env.jobs.run(move |net| trailer::resolve(net, &path));
        }
    }

    /// The page's clip while the focus is on the buttons (the backdrop is in view), when Forhåndsvisninger is on
    fn wanted_clip(&self) -> Option<String> {
        let item = self.item.as_ref()?;
        (self.zone_at(self.focus.get().0) == Some(Zone::Buttons)).then(|| clip::of(item, session::settings().previews()).map(str::to_string)).flatten()
    }

    /// The clip follows the focus (at once after a key or the mouse)
    fn follow_clip(&mut self, env: &mut Env) -> bool {
        let want = self.wanted_clip();
        self.clip.update(want.as_deref(), env)
    }

    /// The title the focus rests on, if it plays: Afspil's, or the focused episode
    fn playable_focus(&self) -> Option<&Item> {
        let (r, c) = self.focus.get();
        match self.zone_at(r)? {
            Zone::Buttons => self.play_target.as_ref(),
            Zone::Episodes => self.episodes.get(c),
            _ => None,
        }
    }

    /// The playback info of what the focus has rested on is fetched ahead (logged in only: DR asks for the login)
    fn prepare_ahead(&mut self, env: &mut Env) {
        let id = self.playable_focus().map(|i| i.id.clone()).filter(|id| !id.is_empty() && session::logged_in());
        let waiting_for = self.prepare.as_ref().map(|(i, _)| i.clone());
        self.prepare = match id {
            Some(id) if waiting_for.as_deref() == Some(id.as_str()) => self.prepare.take(),
            Some(id) if id == self.prepared => None,
            Some(id) => Some((id, env.mono_ms + PREPARE_MS)),
            None => None,
        };
        if let Some((id, due)) = self.prepare.clone()
            && env.mono_ms >= due
            && !self.prepare_job.waiting()
        {
            self.prepare = None;
            self.prepared = id.clone();
            self.prepare_job = env.jobs.run(move |net| {
                // Cached 2 minutes: Afspil then starts without asking DR again
                let _ = playstate::playback_cache().get(net, &kanal_core::session::LoginSession, &id);
                Ok(())
            });
        }
    }

    /// Asks DR whether the page's title is on Min liste (a worker; logged out: a plus, nothing to ask)
    fn check_list(&mut self, env: &mut Env) {
        let (Some(item), Some(b)) = (self.item.clone(), self.list.as_mut()) else { return };
        let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) else {
            b.logged_out();
            self.sync_list_button();
            return;
        };
        let account = s.account.clone();
        b.checking();
        self.list_check = env.jobs.run(move |_| Ok(mylist::check_job(&account, &item)));
    }

    /// The button's text from its state (the icon is drawn from the state when the page renders)
    fn sync_list_button(&mut self) {
        if let (Some(i), Some(b)) = (self.list_button, &self.list)
            && let Some(l) = self.buttons.get_mut(i)
        {
            *l = b.label().into();
        }
    }

    /// Enter or a click on the Min liste button: switches at once, DR is asked in the background (a failure turns the
    /// button back, with its toast). Logged out: the login hint.
    fn press_list(&mut self, env: &mut Env) {
        let (Some(item), Some(b)) = (self.item.clone(), self.list.as_mut()) else { return };
        match b.press(session::logged_in()) {
            Press::Login => env.toast(kanal_core::api::auth::text::LOGIN_FOR_LIST),
            Press::Wait => {}
            Press::Add | Press::Remove => {
                let Some(s) = session::get() else { return };
                let account = s.account.clone();
                if b.is_on() {
                    self.list_toggle = env.jobs.run(move |_| Ok(mylist::add_job(&account, &item)));
                } else {
                    let title = self.list_title.clone();
                    self.list_toggle = env.jobs.run(move |_| Ok(mylist::remove_job(&account, &item, &title)));
                }
            }
        }
        self.sync_list_button();
    }

    /// The episodes' bars, checks, badge and Afspil from where the user is now (the page was shown again, something was
    /// marked seen, DR's positions arrived); the row moves to it unless the focus is on it
    fn refresh_marks(&mut self) {
        if !self.episodes.is_empty() {
            let mut items = std::mem::take(&mut self.episodes);
            self.plan = self.mark_episodes(&mut items);
            self.episodes = items;
            self.update_play();
            let zones = self.zone_list();
            if let (Some(plan), Some(er)) = (self.plan, zones.iter().position(|z| *z == Zone::Episodes))
                && self.focus.get().0 != er
            {
                let here = self.focus.get();
                self.focus.set(er, plan.index());
                self.focus.set(here.0, here.1);
                self.scrolls.get(er).scroll_to_item(plan.index());
            }
            if self.season {
                self.follow_memory();
            }
        } else {
            self.update_play();
        }
    }

    /// The info panel's Markér buttons for the buttons row: on a season, Afspil marks the season; on a single title,
    /// any button marks the title (the page's own)
    fn page_marking(&self, col: usize) -> Vec<(String, HoldAction)> {
        if self.season {
            let on_play = Some(col) != self.list_button && Some(col) != self.trailer_button;
            return if on_play { season_marking_buttons(&self.episodes, series::watched) } else { Vec::new() };
        }
        self.item.as_ref().map(|i| marking_buttons(i, series::watched(&i.id).as_ref())).unwrap_or_default()
    }

    fn load(&mut self, env: &mut Env) {
        self.again_at = None;
        let path = self.path.clone();
        self.job = env.jobs.run(move |net| catalog::get_page(net, &path));
    }

    fn pick_season(&mut self, index: usize, now: u64, at_once: bool) {
        if index == self.season_index && !at_once {
            return;
        }
        self.season_index = index;
        let kept = self.seasons.get(index).is_some_and(|s| catalog::page_kept(&s.path));
        self.season_due = Some(now + if kept || at_once { 0 } else { SEASON_MS });
    }
}

impl Screen for DetailScreen {
    fn path(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn show(&mut self, env: &mut Env) {
        if !self.started {
            self.started = true;
            self.load(env);
        }
        // Back from the player: the bars, checks, badge and Afspil show where the user is now; the row moves to it
        // unless the focus is on it. And Min liste may have changed meanwhile.
        if self.item.is_some() {
            self.refresh_marks();
            self.check_list(env);
        }
    }

    /// Hidden under another screen (a player): the clip stops, a trailer being looked up does not start later
    fn hide(&mut self, env: &mut Env) {
        self.clip.leave(env);
        self.trailer_job = Pending::none();
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let mut changed = false;
        match self.trailer_job.poll() {
            Some(Ok(Some(item))) => env.act(Action::PlayVod { item, playlist: Vec::new(), from: Some(0.0) }),
            Some(Ok(None)) => env.toast("Traileren findes ikke hos DR."),
            Some(Err(e)) => {
                eprintln!("kanal: trailer: {e}");
                env.toast("Kunne ikke hente traileren.");
            }
            None => {}
        }
        match self.job.poll() {
            Some(Ok(page)) => {
                eprintln!("kanal: detail {}: {} episodes, {} rows", self.path, page.episodes.len(), page.rows.len());
                self.render_page(page);
                self.ask_related(env);
                if std::mem::take(&mut self.autoplay)
                    && let Some(item) = self.play_target.clone()
                {
                    env.act(Action::PlayVod { item, playlist: self.episodes.clone(), from: None });
                }
                changed = true;
            }
            Some(Err(e)) => {
                eprintln!("kanal: detail {}: {e}", self.path);
                self.status = Some("Kunne ikke hente programmet. Tryk Enter for at prøve igen.".into());
                self.again_at = Some(env.mono_ms + AGAIN_MS);
                changed = true;
            }
            None => {}
        }
        if self.again_at.is_some_and(|at| env.mono_ms >= at) {
            self.load(env);
        }
        if let Some(due) = self.season_due
            && env.mono_ms >= due
        {
            self.season_due = None;
            if let Some(s) = self.seasons.get(self.season_index) {
                let (path, k) = (s.path.clone(), self.season_index);
                self.season_job = env.jobs.run(move |net| catalog::get_page(net, &path).map(|p| (k, p)));
            }
        }
        match self.season_job.poll() {
            Some(Ok((k, page))) if k == self.season_index => {
                self.set_episodes(page.episodes, "");
                changed = true;
            }
            Some(Err(e)) => {
                eprintln!("kanal: detail {}: season: {e}", self.path);
                // Its tab would stand over another season's episodes: asked for again, unless another tab was picked
                self.season_due = self.season_due.or(Some(env.mono_ms + AGAIN_MS));
            }
            _ => {}
        }
        if std::mem::take(&mut self.list_recheck) && self.item.is_some() {
            self.check_list(env);
        }
        if let Some(answer) = self.list_check.poll()
            && let (Ok(Some(on)), Some(b)) = (answer, self.list.as_mut())
            && b.known(on)
        {
            self.sync_list_button();
            changed = true;
        }
        if let Some(answer) = self.list_toggle.poll()
            && let Some(b) = self.list.as_mut()
        {
            // (A job that failed outright: back to what the button was)
            let toggled = answer.unwrap_or_else(|_| Toggled { on: !b.is_on(), toast: kanal_core::misc::toasts::TOAST_ADD_FAILED.to_string() });
            b.done(&toggled);
            if !toggled.toast.is_empty() {
                env.toast(toggled.toast);
            }
            self.sync_list_button();
            changed = true;
        }
        if let Some(answer) = self.related.poll() {
            changed |= self.on_related(answer);
        }
        for r in &mut self.rows {
            r.load(env.jobs);
            changed |= r.update();
        }
        self.prepare_ahead(env);
        let _ = self.prepare_job.poll();
        changed |= self.follow_clip(env);
        if changed {
            let lengths = self.lengths();
            self.focus.clamp(&lengths);
        }
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        match key {
            Key::Enter if self.again_at.is_some() => {
                self.load(env);
                true
            }
            Key::Enter => {
                self.activate(env);
                true
            }
            Key::Left | Key::Right | Key::Up | Key::Down => match self.focus.key(key, &self.lengths()) {
                Move::Moved => {
                    let (r, c) = self.focus.get();
                    self.page_scroll.scroll_to_item(r);
                    self.scrolls.get(r).scroll_to_item(c);
                    if self.zone_at(r) == Some(Zone::Seasons) && matches!(key, Key::Left | Key::Right) {
                        self.auto_season = false;
                        self.pick_season(c, env.mono_ms, false);
                    }
                    self.follow_clip(env);
                    true
                }
                Move::Edge => true,
                // A pushed page: nothing above
                Move::AtTop => true,
            },
            _ => false,
        }
    }

    fn click(&mut self, row: usize, col: usize, _double: bool, env: &mut Env) {
        self.focus.set(row, col);
        self.follow_clip(env);
        self.activate(env);
    }

    fn hover(&mut self, row: usize, col: usize, env: &mut Env) -> bool {
        if self.focus.get() == (row, col) {
            return false;
        }
        self.focus.set(row, col);
        self.follow_clip(env);
        true
    }

    /// The tile's panel (an episode plays, as OK does); the buttons and tabs: the programme's own (no Åbn: it is open)
    fn info(&mut self, at: Option<(usize, usize)>, env: &mut Env) -> bool {
        if let Some((r, c)) = at {
            self.focus.set(r, c);
        }
        let (r, c) = self.focus.get();
        let panel = match self.zone_at(r) {
            Some(Zone::Episodes) => self.episodes.get(c).and_then(|it| tile_panel_with(it, None, OpenWith::Play, marking_buttons(it, series::watched(&it.id).as_ref()))),
            Some(Zone::Row(i)) => self.rows.get(i).and_then(|row| row.items.get(c).and_then(|it| tile_panel(it, row.row.list, OpenWith::Open))),
            Some(Zone::Buttons) => self.item.as_ref().and_then(|it| tile_panel_with(it, None, OpenWith::Nothing, self.page_marking(c))),
            Some(Zone::Seasons) => self.item.as_ref().and_then(|it| tile_panel(it, None, OpenWith::Nothing)),
            None => None,
        };
        match panel {
            Some(a) => {
                env.act(a);
                true
            }
            None => false,
        }
    }

    /// What the focus rests on in one of the page's rows (not the buttons and the episodes, which play)
    fn prefetch_item(&self) -> Option<Item> {
        let (r, c) = self.focus.get();
        match self.zone_at(r)? {
            Zone::Row(i) => self.rows.get(i).and_then(|row| row.items.get(c)).cloned(),
            _ => None,
        }
    }

    fn tick_ms(&self) -> u64 {
        let own = if self.season_due.is_some() || self.prepare.is_some() { 100 } else { 1000 };
        self.clip.tick_ms().map_or(own, |c| c.min(own))
    }

    fn video_rect(&self, _vw: f32, _vh: f32) -> Option<VideoRect> {
        self.clip.rect()
    }

    fn clip_playing(&self) -> bool {
        self.clip.on()
    }

    fn refresh_personal(&mut self) {
        for r in &mut self.rows {
            r.refresh();
        }
        // DR's positions came in (watching, a mark), and the list may have changed: the marks again, and ask DR again
        if self.item.is_some() {
            self.refresh_marks();
            self.list_recheck = true;
        }
    }

    fn list_changed(&mut self, list: UserList, item_id: &str, index: i64) {
        if let Some(b) = self.list.as_mut()
            && b.heard(list, item_id, index)
        {
            self.sync_list_button();
        }
    }

    fn watched_changed(&mut self) {
        if self.item.is_some() {
            self.refresh_marks();
        }
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        self.clip.focused = ui.focused;
        let Some(item) = self.item.clone() else {
            return div().size_full().bg(theme::bg()).child(ui::note(self.status.clone().unwrap_or_default())).into_any_element();
        };
        let (fr, fc) = self.focus.get();
        let zones = self.zone_list();
        let row_of = |z: Zone| zones.iter().position(|x| *x == z);
        // The backdrop: the wallpaper across the top right, faded into the page
        let (bw, bh) = backdrop_size(ui.vw);
        let backdrop = ui.image(&backdrop_url(&item, ui.vw));
        let clip_on = self.clip.on();
        let buttons_row = row_of(Zone::Buttons).unwrap_or(0);
        let list = self.list.clone().zip(self.list_button);
        let buttons: Vec<AnyElement> = self
            .buttons
            .clone()
            .iter()
            .enumerate()
            .map(|(c, label)| match &list {
                // Min liste: the plus, or the check once it is there; the width is the wider text's either way
                Some((b, at)) if *at == c => ui::icon_button(ui, format!("btn-{c}"), b.label(), b.icon(), mylist::widest_label(), (fr, fc) == (buttons_row, c), buttons_row, c),
                _ => ui::button(ui, format!("btn-{c}"), label, (fr, fc) == (buttons_row, c), buttons_row, c),
            })
            .collect();
        let hero = div()
            .relative()
            .w_full()
            .min_h(px((bh * 0.82).max(380.0)))
            .when(backdrop.is_some() || clip_on, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(px(bw))
                        .h(px(bh))
                        // The clip plays here, under the picture, which fades out over it
                        .when(clip_on, |d| d.child(ui::clip_spot(self.clip.spot.clone())))
                        .when_some(backdrop, |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover).opacity(self.clip.alpha())))
                        .child(div().absolute().inset_0().bg(linear_gradient(90.0, linear_color_stop(theme::black(1.0), 0.0), linear_color_stop(theme::black(0.0), 0.6))))
                        .child(div().absolute().inset_0().bg(linear_gradient(180.0, linear_color_stop(theme::black(0.0), 0.5), linear_color_stop(theme::black(1.0), 1.0)))),
                )
            })
            .child(
                div()
                    .relative()
                    .pl(theme::PAD)
                    .pt(px(70.0))
                    .w(px((ui.vw * 0.55).max(520.0)))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(div().text_size(px(46.0)).line_height(px(54.0)).font_weight(FontWeight::BOLD).line_clamp(2).child(self.title.clone()))
                    .when(!self.meta.is_empty(), |d| d.child(div().text_size(px(18.0)).text_color(theme::white(0.7)).child(self.meta.clone())))
                    .when(self.season && item.title != self.title, |d| d.child(div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(item.title.clone())))
                    .child(div().text_size(px(19.0)).line_height(px(27.0)).text_color(theme::white(0.85)).line_clamp(4).child(item.description))
                    .child(div().pt(px(14.0)).flex().gap(px(12.0)).children(buttons)),
            );
        let mut page = div().id("detail").size_full().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.page_scroll).flex().flex_col().gap(px(26.0)).pb(px(48.0)).child(hero);
        if let Some(sr) = row_of(Zone::Seasons) {
            let selected = self.season_index;
            let tabs: Vec<AnyElement> = self
                .seasons
                .clone()
                .iter()
                .enumerate()
                .map(|(c, s)| {
                    let focused = (fr, fc) == (sr, c) && ui.focused;
                    ui.hit(format!("season-{c}"), sr, c)
                        .flex_none()
                        .px(px(18.0))
                        .h(px(36.0))
                        .flex()
                        .items_center()
                        .rounded(px(18.0))
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(if focused { theme::white(1.0) } else if c == selected { theme::white(0.22) } else { theme::white(0.08) })
                        .text_color(if focused { theme::black(1.0) } else { theme::white(if c == selected { 1.0 } else { 0.7 }) })
                        .child(format!("Sæson {}", s.number))
                        .into_any_element()
                })
                .collect();
            let scroll = self.scrolls.get(sr);
            page = page.child(div().id("seasons").overflow_x_scroll().restrict_scroll_to_axis().track_scroll(&scroll).flex().gap(px(10.0)).px(theme::PAD).children(tabs));
        }
        if let Some(er) = row_of(Zone::Episodes) {
            let scroll = self.scrolls.get(er);
            page = page.child(ui::strip(ui, "Afsnit", &self.episodes, RowKind::Landscape, er, (fr == er).then_some(fc), &scroll, "ep"));
        }
        for i in 0..self.rows.len() {
            let zr = row_of(Zone::Row(i)).unwrap_or(0);
            let scroll = self.scrolls.get(zr);
            let r = &self.rows[i];
            if !r.loaded || r.items.is_empty() {
                page = page.child(div());
                continue;
            }
            page = page.child(ui::strip(ui, &r.row.title, &r.items, r.kind(), zr, (fr == zr).then_some(fc), &scroll, "dr"));
        }
        // (The window under the page is black: with no background of its own the clip shows under the backdrop)
        div().size_full().when(!clip_on, |d| d.bg(theme::bg())).child(page).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob export has its own `test` attribute
    use super::{DetailScreen, Zone, backdrop_url, episode_start, meta_line, play_label, zones};
    use crate::nav::Key;
    use crate::screens::{AGAIN_MS, Env, Live, Screen, Video};
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;
    use kanal_core::trailer;
    use kanal_core::api::catalog::{Item, Page, Season};
    use kanal_core::marking::{self, Mark};
    use kanal_core::mylist::ListButton;
    use kanal_core::panel::HoldAction;

    #[test]
    fn a_page_or_a_season_dr_did_not_give_is_asked_for_again() {
        // Without workers every job is lost at once
        let (jobs, mut video, mut live) = (Jobs::new(Net::new(), 0), Video::default(), Live::default());
        macro_rules! env {
            ($at:expr) => {
                &mut Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: $at }
            };
        }
        let mut d = DetailScreen::new("/x");
        d.show(env!(0));
        d.update(env!(100));
        assert_eq!(d.again_at, Some(100 + AGAIN_MS));
        assert!(!d.job.waiting() && d.status.as_deref().unwrap_or("").starts_with("Kunne ikke"));
        d.update(env!(99 + AGAIN_MS));
        assert!(!d.job.waiting());
        d.update(env!(100 + AGAIN_MS));
        assert!(d.job.waiting() && d.again_at.is_none());
        d.update(env!(200 + AGAIN_MS));
        assert!(!d.job.waiting() && d.key(Key::Enter, env!(300 + AGAIN_MS)) && d.job.waiting(), "Enter asks at once");
        // A season's tab: again later, but not when another one was picked meanwhile
        let mut d = DetailScreen::new("/x");
        d.seasons = vec![Season::default(), Season { path: "/s/2".into(), ..Default::default() }];
        d.pick_season(1, 1000, true);
        d.update(env!(1000));
        assert_eq!(d.season_due, Some(1000 + AGAIN_MS));
        d.update(env!(1000 + AGAIN_MS));
        assert_eq!(d.season_due, Some(1000 + 2 * AGAIN_MS));
        d.season_job = jobs.run(|_| Err("no answer".into()));
        d.season_due = Some(5);
        d.update(env!(1));
        assert_eq!(d.season_due, Some(5));
    }

    #[test]
    fn zones_top_to_bottom() {
        assert_eq!(zones(true, true, 2), vec![Zone::Buttons, Zone::Seasons, Zone::Episodes, Zone::Row(0), Zone::Row(1)]);
        assert_eq!(zones(false, false, 0), vec![Zone::Buttons]);
    }

    #[test]
    fn the_backdrop_is_the_wallpaper_else_the_tile_at_the_pages_size() {
        use kanal_core::api::catalog::Images;
        let wall = "https://x/ResizeImage/w?Width=1";
        let item = Item { images: Images { tile: "https://x/ResizeImage/t?Width=1".into(), wallpaper: wall.into(), ..Default::default() }, ..Default::default() };
        let url = backdrop_url(&item, 1280.0);
        assert!(url.contains("/w?") && url.contains("Width=1843"), "{url}");
        let tile_only = Item { images: Images { tile: "https://x/ResizeImage/t?Width=1".into(), ..Default::default() }, ..Default::default() };
        assert!(backdrop_url(&tile_only, 1280.0).contains("/t?"));
        assert_eq!(backdrop_url(&Item::default(), 1280.0), "");
        // Another window width asks for another size
        assert_ne!(backdrop_url(&item, 1920.0), url);
    }

    #[test]
    fn labels_and_meta() {
        let ep = Item { episode_number: 3, ..Default::default() };
        assert_eq!(play_label(true, &ep), "Afspil afsnit 3");
        assert_eq!(play_label(false, &ep), "Afspil");
        let film = Item { subtitle: "Dansk drama".into(), duration: 5400, year: 2024, ..Default::default() };
        assert_eq!(meta_line(&Page::default(), &film, false), "Dansk drama  ·  1 t 30 min  ·  2024");
        let page = Page { seasons: vec![Season::default(), Season::default()], episodes: vec![Item::default(); 8], ..Default::default() };
        let season = Item { season_number: 2, ..Default::default() };
        assert_eq!(meta_line(&page, &season, true), "Sæson 2  ·  2 sæsoner  ·  8 afsnit");
        let eps = [Item { id: "a".into(), ..Default::default() }, Item { id: "b".into(), ..Default::default() }];
        assert_eq!(episode_start(&eps, "b"), 1);
        assert_eq!(episode_start(&eps, ""), 0);
    }

    #[test]
    fn a_trailer_button_comes_last_only_when_dr_lists_a_trailer() {
        let film = Item { id: "trailer-test-film".into(), kind: "movie".into(), title: "Film".into(), path: "/film".into(), ..Default::default() };
        let mut page = DetailScreen::new("/film");
        page.render_page(Page { item: Some(film.clone()), ..Default::default() });
        assert!(!page.buttons.iter().any(|b| b == trailer::LABEL), "{:?}", page.buttons);
        assert_eq!(page.trailer_button, None);
        let with = Item { trailers: vec!["/se/film-trailer_2".into()], ..film };
        let mut page = DetailScreen::new("/film");
        page.render_page(Page { item: Some(with), ..Default::default() });
        assert_eq!(page.buttons.last().map(String::as_str), Some("Trailer"));
        assert_eq!(page.trailer_button, Some(page.buttons.len() - 1));
        assert_ne!(page.trailer_button, page.list_button);
        // The panel of the Trailer button marks the film (a single title: any button does)
        assert_eq!(labels(&page.page_marking(page.buttons.len() - 1)), ["Markér som set"]);
    }

    fn labels(b: &[(String, HoldAction)]) -> Vec<&str> {
        b.iter().map(|b| b.0.as_str()).collect()
    }

    #[test]
    fn the_panel_of_the_buttons_marks_the_title_or_the_season() {
        // A single title: any button marks it
        let film = Item { id: "mylist-test-film".into(), kind: "movie".into(), duration: 5400, ..Default::default() };
        let mut page = DetailScreen::new("/film");
        page.item = Some(film.clone());
        page.list = Some(ListButton::new(&film));
        page.list_button = Some(1);
        assert_eq!(labels(&page.page_marking(0)), ["Markér som set"]);
        assert_eq!(labels(&page.page_marking(1)), ["Markér som set"]);
        // Seen: the other way round, and the label of Afspil follows
        marking::apply(kanal_core::playstate::resume(), std::slice::from_ref(&film), Mark::Seen);
        assert_eq!(labels(&page.page_marking(0)), ["Markér som ikke set"]);
        marking::apply(kanal_core::playstate::resume(), std::slice::from_ref(&film), Mark::Unseen);
        assert_eq!(labels(&page.page_marking(0)), ["Markér som set"]);

        // A season: Afspil marks the season, the Min liste button nothing
        let season = Item { id: "mylist-test-season".into(), kind: "season".into(), ..Default::default() };
        let ep = |id: &str| Item { id: id.into(), kind: "episode".into(), duration: 1800, ..Default::default() };
        let mut page = DetailScreen::new("/serie");
        page.item = Some(season);
        page.season = true;
        page.episodes = vec![ep("mylist-test-e1"), ep("mylist-test-e2")];
        page.list_button = Some(1);
        assert_eq!(labels(&page.page_marking(0)), ["Markér sæsonen som set"]);
        assert!(page.page_marking(1).is_empty());
        marking::apply(kanal_core::playstate::resume(), &page.episodes[..1], Mark::Seen);
        assert_eq!(labels(&page.page_marking(0)), ["Markér sæsonen som set", "Markér sæsonen som ikke set"]);
        // The page works its marks out again from the store
        page.refresh_marks();
        assert!(page.episodes[0].seen && !page.episodes[1].seen);
    }
}
