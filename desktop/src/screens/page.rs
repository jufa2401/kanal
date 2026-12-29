//! A page of rows (src/dr/views/page.ts): Forside, Kategorier, Børn, a link's page, a letter's A-Å page, Mit
//! indhold. The rows that come without items load when the focus comes near; DR's lists end with "Se alle".
//!
//! Forside is kept for the next start (`api::kept`, page.ts `keep`): once the page has been idle for 3 s it is stored
//! with the tiles of its first 8 rows; the next start draws it at once and DR's page then freshens it (the same rows:
//! the rows of stored tiles fetch their own again; other rows: the page is built again once nobody is looking, or at
//! once when the user has not touched it yet).

use kanal_core::api::catalog::{self, Item, Page, RowKind};
use kanal_core::api::kept::{self, KEEP_MS, KEEP_ROWS, Kept};
use kanal_core::clip;
use kanal_core::jobs::Pending;
use kanal_core::panel::OpenWith;
use kanal_core::session;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::clip::Clip;
use super::{AGAIN_MS, Action, Env, RowState, Screen, tile_panel};
use crate::player::VideoRect;
use crate::nav::{GridFocus, Key, Move};
use crate::theme;
use crate::ui::{self, Hole, Scrolls, Ui};

/// Rows below the focus that load ahead
const LOAD_AHEAD: usize = 6;

pub struct PageScreen {
    path: String,
    job: Pending<Page>,
    /// DR did not answer: when it is asked again (the app's clock)
    again_at: Option<u64>,
    status: Option<String>,
    rows: Vec<RowState>,
    focus: GridFocus,
    scrolls: Scrolls,
    page_scroll: ScrollHandle,
    started: bool,
    shown: bool,
    /// The store key the page is kept under for the next start (Forside), and the page stored at the last start until
    /// DR's page is drawn
    keep: Option<&'static str>,
    last_start: Option<Kept>,
    /// DR's page as drawn (what is stored), and a page with other rows waiting to be built
    page: Option<Page>,
    fresh: Option<Page>,
    /// When the page is stored (the app's clock) and what was loaded then (a change moves the time on)
    keep_at: Option<u64>,
    sig: usize,
    /// The user has moved the focus or clicked: the page is not rebuilt under their hands
    touched: bool,
    /// The focused hero tile's preview clip
    clip: Clip,
}

impl PageScreen {
    pub fn new(path: &str) -> PageScreen {
        PageScreen {
            path: path.to_string(),
            job: Pending::none(),
            again_at: None,
            status: Some("Henter …".into()),
            rows: Vec::new(),
            focus: GridFocus::default(),
            scrolls: Scrolls::default(),
            page_scroll: ScrollHandle::new(),
            started: false,
            shown: false,
            keep: None,
            last_start: None,
            page: None,
            fresh: None,
            keep_at: None,
            sig: 0,
            touched: false,
            clip: Clip::default(),
        }
    }

    /// The page is stored under `key` for the next start, which draws it at once
    pub fn keeping(mut self, key: &'static str) -> PageScreen {
        self.keep = Some(key);
        self.last_start = session::store().load_value(key).as_ref().and_then(Kept::from_json).filter(|k| k.who == kept::who() && !k.page.rows.is_empty());
        self
    }

    fn lengths(&self) -> Vec<usize> {
        self.rows.iter().map(|r| r.items.len()).collect()
    }

    fn load(&mut self, env: &mut Env) {
        let path = self.path.clone();
        if self.page.is_none() {
            self.status = Some("Henter …".into());
        }
        self.again_at = None;
        self.job = env.jobs.run(move |net| catalog::get_page(net, &path));
    }

    /// `items`: the tiles stored at the last start for each row (None for a row without), drawn at once
    fn render_page(&mut self, page: Page, items: Option<Vec<Option<Vec<Item>>>>) {
        self.page = Some(page.clone());
        self.rows = page
            .rows
            .into_iter()
            .enumerate()
            .map(|(i, row)| match items.as_ref().and_then(|k| k.get(i).cloned().flatten()) {
                Some(tiles) => RowState::kept(row, tiles),
                None => RowState::new(row),
            })
            .collect();
        self.status = self.rows.is_empty().then(|| "Her er ikke noget lige nu.".to_string());
        let lengths = self.lengths();
        self.focus.clamp(&lengths);
        self.keep_soon(0);
    }

    /// The page stored at the last start, drawn while DR's is not here yet
    fn draw_kept(&mut self) {
        if let Some(k) = self.last_start.take().filter(|_| self.page.is_none()) {
            eprintln!("kanal: page {}: the page kept from the last start", self.path);
            self.render_page(k.page, Some(k.items));
        }
    }

    /// DR's page replaces the one drawn. Same rows (ids and kinds): rows of stored tiles fetch their own again.
    /// Other rows: the page is built again (at once when nobody has touched it, else when it is hidden), keeping the
    /// focus on the same row when it is still there.
    fn freshen(&mut self, page: Page) {
        let Some(had) = &self.page else { return };
        if !kept::same_rows(had, &page) {
            self.fresh = Some(page);
            if !self.shown || !self.touched {
                self.rebuild();
            }
            return;
        }
        for (r, row) in self.rows.iter_mut().zip(&page.rows) {
            r.freshen(row.clone());
        }
        self.page = Some(page);
    }

    fn rebuild(&mut self) {
        let Some(page) = self.fresh.take() else { return };
        let at = self.rows.get(self.focus.row).map(|r| r.row.id.clone());
        self.rows.clear();
        self.page = None;
        self.render_page(page, None);
        if let Some(i) = at.and_then(|id| self.rows.iter().position(|r| r.row.id == id)) {
            self.focus.set(i, 0);
        }
    }

    /// Stored once the page has been idle for KEEP_MS
    fn keep_soon(&mut self, now: u64) {
        if self.keep.is_some() {
            self.keep_at = Some(now + KEEP_MS);
        }
    }

    /// What is loaded of the first rows (a change moves the time the page is stored at)
    fn signature(&self) -> usize {
        self.rows.iter().take(KEEP_ROWS).map(|r| usize::from(r.loaded) + r.items.len()).sum()
    }

    /// The page as it is stored: DR's rows and the tiles of the first KEEP_ROWS that are loaded
    fn snapshot(&self, who: String) -> Option<Kept> {
        let page = self.page.as_ref()?;
        if self.fresh.is_some() {
            return None;
        }
        let items = (0..page.rows.len())
            .map(|i| self.rows.get(i).filter(|r| i < KEEP_ROWS && r.loaded).map(|r| r.items.iter().filter(|it| it.list.is_none()).cloned().collect()))
            .collect();
        Some(Kept { who, page: page.clone(), items })
    }

    fn keep_now(&mut self) {
        let (Some(key), Some(k)) = (self.keep, self.snapshot(kept::who())) else { return };
        let stored = k.items.iter().flatten().map(|i| i.len()).sum::<usize>();
        session::store().save(key, &k.to_json());
        eprintln!("kanal: page {}: kept for the next start ({} rows, {stored} tiles)", self.path, k.page.rows.len());
    }

    fn scroll_to_focus(&mut self) {
        let (r, c) = self.focus.get();
        self.page_scroll.scroll_to_item(r);
        self.scrolls.get(r).scroll_to_item(c);
    }

    fn focused(&self) -> Option<(&RowState, &Item)> {
        let (r, c) = self.focus.get();
        let row = self.rows.get(r)?;
        Some((row, row.items.get(c)?))
    }

    /// The clip of the tile the focus is on: a hero tile's, when Forhåndsvisninger is on
    fn wanted_clip(&self) -> Option<String> {
        let (row, item) = self.focused()?;
        (row.kind() == RowKind::Hero).then(|| clip::of(item, session::settings().previews()).map(str::to_string)).flatten()
    }

    /// The clip follows the focus (at once after a key or the mouse, so it never shows on the tile the focus left)
    fn follow_clip(&mut self, env: &mut Env) -> bool {
        let want = self.wanted_clip();
        self.clip.update(want.as_deref(), env)
    }

    fn open_focused(&mut self, env: &mut Env) {
        if let Some((row, item)) = self.focused() {
            let act = Action::OpenIn(item.clone(), row.row.list);
            env.act(act);
        }
    }
}

impl Screen for PageScreen {
    fn path(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn show(&mut self, env: &mut Env) {
        self.shown = true;
        if !self.started {
            self.started = true;
            self.load(env);
            // The page of the last start at once; DR's replaces it when it comes
            self.draw_kept();
        }
    }

    fn hide(&mut self, env: &mut Env) {
        self.shown = false;
        self.clip.leave(env);
        // A page with other rows than the stored one is built now that nobody sees it
        self.rebuild();
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let mut changed = false;
        match self.job.poll() {
            Some(Ok(mut page)) => {
                eprintln!("kanal: page {}: {} rows", self.path, page.rows.len());
                if self.page.is_some() {
                    self.freshen(page);
                } else {
                    let items = self.last_start.take().map(|k| kept::kept_for(&mut page, &k));
                    self.render_page(page, items);
                }
                changed = true;
            }
            Some(Err(e)) => {
                eprintln!("kanal: page {}: {e}", self.path);
                self.again_at = Some(env.mono_ms + AGAIN_MS);
                if self.page.is_none() {
                    if self.last_start.is_some() {
                        self.draw_kept();
                    } else {
                        self.status = Some("Kunne ikke hente siden. Tryk Enter for at prøve igen.".into());
                    }
                    changed = true;
                }
            }
            None => {}
        }
        if self.again_at.is_some_and(|at| env.mono_ms >= at) {
            self.load(env);
        }
        let near = self.focus.row + LOAD_AHEAD;
        for (i, r) in self.rows.iter_mut().enumerate() {
            if i <= near {
                r.load(env.jobs);
            }
            changed |= r.update();
        }
        if changed {
            let lengths = self.lengths();
            self.focus.clamp(&lengths);
        }
        if self.keep.is_some() {
            let sig = self.signature();
            if sig != self.sig {
                self.sig = sig;
                self.keep_soon(env.mono_ms);
            }
            if self.keep_at.is_some_and(|at| env.mono_ms >= at) {
                self.keep_at = None;
                self.keep_now();
            }
        }
        changed |= self.follow_clip(env);
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        self.touched = true;
        if self.rows.is_empty() {
            if key == Key::Enter && !self.job.waiting() {
                self.load(env);
                return true;
            }
            return false;
        }
        match key {
            Key::Enter => {
                self.open_focused(env);
                true
            }
            Key::Left | Key::Right | Key::Up | Key::Down => match self.focus.key(key, &self.lengths()) {
                Move::Moved => {
                    self.scroll_to_focus();
                    self.follow_clip(env);
                    true
                }
                Move::Edge => true,
                Move::AtTop => false,
            },
            _ => false,
        }
    }

    fn click(&mut self, row: usize, col: usize, _double: bool, env: &mut Env) {
        self.touched = true;
        self.focus.set(row, col);
        self.follow_clip(env);
        self.open_focused(env);
    }

    fn hover(&mut self, row: usize, col: usize, env: &mut Env) -> bool {
        if self.focus.get() == (row, col) {
            return false;
        }
        self.touched = true;
        self.focus.set(row, col);
        self.follow_clip(env);
        true
    }

    fn info(&mut self, at: Option<(usize, usize)>, env: &mut Env) -> bool {
        if let Some((r, c)) = at {
            self.focus.set(r, c);
        }
        self.touched = true;
        let Some((row, item)) = self.focused() else { return false };
        match tile_panel(item, row.row.list, OpenWith::Open) {
            Some(a) => {
                env.act(a);
                true
            }
            None => false,
        }
    }

    fn prefetch_item(&self) -> Option<Item> {
        self.focused().map(|(_, item)| item.clone())
    }

    fn can_focus(&self) -> bool {
        self.lengths().iter().any(|n| *n > 0)
    }

    fn refresh_personal(&mut self) {
        for r in &mut self.rows {
            r.refresh();
        }
    }

    fn video_rect(&self, _vw: f32, _vh: f32) -> Option<VideoRect> {
        self.clip.rect()
    }

    fn clip_playing(&self) -> bool {
        self.clip.on()
    }

    fn tick_ms(&self) -> u64 {
        self.clip.tick_ms().unwrap_or(1000)
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        self.clip.focused = ui.focused;
        let mut page = div().id("page").size_full().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.page_scroll).flex().flex_col().gap(px(28.0)).pt(px(8.0)).pb(px(48.0));
        if let Some(s) = &self.status {
            page = page.child(ui::note(s.clone()));
        }
        let (fr, fc) = self.focus.get();
        let near = rows_near_view(self.page_scroll.top_item(), self.page_scroll.bottom_item(), fr);
        for i in 0..self.rows.len() {
            ui.art = near.contains(&i);
            let scroll = self.scrolls.get(i);
            let r = &self.rows[i];
            if r.items.is_empty() {
                // Keeps the children's indexes equal to the rows' (scrolling to a row)
                page = page.child(div());
                continue;
            }
            // The hero row's name is DR's internal one ("DRTV Hero Monday 06.00"): no heading, as in the web app
            let title = if r.kind() == RowKind::Hero { "" } else { r.row.title.as_str() };
            // The focused hero tile shows its clip through its picture
            ui.hole = (fr == i && self.clip.on()).then(|| Hole { row: fr, col: fc, alpha: self.clip.alpha(), spot: self.clip.spot.clone() });
            page = page.child(ui::strip(ui, title, &r.items, r.kind(), i, (fr == i).then_some(fc), &scroll, "pg"));
            ui.hole = None;
        }
        ui.art = true;
        // (The window under the page is black: with no background of its own the clip shows where the tile lets it)
        div().size_full().when(!self.clip.on(), |d| d.bg(theme::bg())).child(page).into_any_element()
    }
}

/// The rows whose tiles ask for their pictures: the ones on screen (the page's scroll knows them after its first
/// layout), two either side, and the focused row's neighbourhood (keys move the focus before the page scrolls)
fn rows_near_view(top: usize, bottom: usize, focused: usize) -> std::ops::RangeInclusive<usize> {
    const MARGIN: usize = 2;
    let (top, bottom) = if bottom < top { (top, top) } else { (top, bottom) };
    let lo = top.min(focused).saturating_sub(MARGIN);
    let hi = bottom.max(focused + 3) + MARGIN;
    lo..=hi
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob export has its own `test` attribute
    use super::PageScreen;
    use super::rows_near_view;
    use crate::screens::{Env, Live, RowState, Screen, Video};
    use kanal_core::api::catalog::{Item, Page, Row, RowKind, Source, UserList};
    use kanal_core::api::kept::{KEEP_ROWS, Kept};
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;

    fn item(id: &str) -> Item {
        Item { id: id.into(), kind: "episode".into(), title: format!("Titel {id}"), path: format!("/episode/x_{id}"), ..Default::default() }
    }

    /// A DR list that comes without tiles (fetched when the focus is near)
    fn list_row(id: &str) -> Row {
        Row { id: id.into(), title: id.into(), kind: RowKind::Landscape, next: format!("/lists/{id}?page=1"), source: Source::List, ..Default::default() }
    }

    /// A row that came with its tiles
    fn full_row(id: &str, n: usize) -> Row {
        Row { items: (0..n).map(|i| item(&format!("{id}{i}"))).collect(), next: String::new(), ..list_row(id) }
    }

    fn page(rows: Vec<Row>) -> Page {
        Page { rows, ..Default::default() }
    }

    #[test]
    fn a_kept_page_shows_its_stored_tiles_at_once_and_fetches_them_again_when_dr_answers() {
        let mut s = PageScreen::new("/");
        let stored = vec![Some(vec![item("a"), item("b")]), None];
        s.render_page(page(vec![list_row("r1"), list_row("r2")]), Some(stored));
        assert_eq!(s.lengths(), [2, 0], "the stored tiles show, the row without any waits");
        assert!(s.rows[0].stale && s.rows[0].loaded && !s.rows[1].stale);
        // DR's page, the same rows: the stored row loads its own tiles, keeping the stored ones until they come
        s.freshen(page(vec![list_row("r1"), list_row("r2")]));
        assert!(!s.rows[0].loaded && s.rows[0].stale, "asks DR for its tiles again");
        assert_eq!(s.lengths(), [2, 0], "the old tiles stay on screen meanwhile");
    }

    #[test]
    fn dr_with_other_rows_rebuilds_the_page_unless_the_user_is_on_it() {
        let mut s = PageScreen::new("/");
        s.shown = true;
        s.render_page(page(vec![list_row("r1"), full_row("r2", 3)]), None);
        // Nobody has touched it: the new rows come at once
        s.freshen(page(vec![full_row("n1", 2), full_row("n2", 2), full_row("n3", 2)]));
        assert_eq!(s.rows.len(), 3);
        assert!(s.fresh.is_none());
        // The user is on it: the new rows wait until it is hidden
        s.touched = true;
        s.focus.set(1, 1);
        s.freshen(page(vec![full_row("n2", 4), full_row("n1", 2)]));
        assert_eq!(s.rows.len(), 3, "not under the user's hands");
        assert!(s.fresh.is_some());
        s.rebuild();
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.focus.get(), (0, 0), "the focused row n2 moved to the top, the focus follows it");
    }

    #[test]
    fn only_the_first_rows_that_are_loaded_are_stored_and_never_a_se_alle_tile() {
        let mut s = PageScreen::new("/");
        let mut rows: Vec<Row> = (0..10).map(|i| full_row(&format!("r{i}"), 2)).collect();
        rows[1].items.push(Item { kind: "more".into(), list: Some(Box::default()), ..Default::default() });
        s.render_page(page(rows), None);
        let k = s.snapshot("Ada".into()).unwrap();
        assert_eq!(k.who, "Ada");
        assert_eq!(k.items.len(), 10);
        assert!(k.items[..KEEP_ROWS].iter().all(|i| i.is_some()));
        assert!(k.items[KEEP_ROWS..].iter().all(|i| i.is_none()), "the rest load as they come near");
        assert_eq!(k.items[1].as_ref().unwrap().len(), 2, "Se alle is not stored");
        // A page waiting to be built is not stored over the one on screen
        s.fresh = Some(page(vec![]));
        assert!(s.snapshot(String::new()).is_none());
    }

    #[test]
    fn the_stored_page_survives_a_round_trip_through_the_store() {
        let mut s = PageScreen::new("/");
        s.render_page(page(vec![list_row("r1"), full_row("r2", 2)]), Some(vec![Some(vec![item("a")]), None]));
        let json = s.snapshot("Ada".into()).unwrap().to_json();
        let back = Kept::from_json(&json).unwrap();
        let mut again = PageScreen::new("/");
        again.render_page(back.page, Some(back.items));
        assert_eq!(again.lengths(), [1, 2]);
        assert_eq!(again.rows[0].items[0].title, "Titel a");
    }

    #[test]
    fn a_page_and_a_row_that_did_not_come_are_fetched_again() {
        // No workers: every job is lost
        let (jobs, mut video, mut live) = (Jobs::new(Net::new(), 0), Video::default(), Live::default());
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 1000 };
        let mut s = PageScreen::new("/");
        s.load(&mut env);
        // The page of the last start shows; DR's fails
        s.render_page(page(vec![list_row("r1")]), Some(vec![Some(vec![item("a")])]));
        s.update(&mut env);
        assert!(!s.job.waiting() && s.status.is_none());
        env.mono_ms = 31_000;
        s.update(&mut env);
        assert!(s.job.waiting() && s.status.is_none(), "again, the kept page stays");

        let mut r = RowState::new(list_row("r1"));
        r.load(&jobs);
        assert!(r.update(), "failed");
        let now = std::time::Instant::now();
        let later = now + std::time::Duration::from_secs(31);
        assert!(!r.due(now, || true));
        assert!(r.due(later, || false));
        // The login's rows too, but not while logged out: they come with the login
        for source in [Source::User, Source::Recommendation] {
            r.row.source = source;
            assert!(!r.due(now, || true));
            assert!(r.due(later, || true));
            assert!(!r.due(later, || false));
        }
    }

    #[test]
    fn a_tile_opens_in_the_row_it_sits_in() {
        let mut row = full_row("cw", 2);
        row.list = Some(UserList::Continue);
        let mut s = PageScreen::new("/");
        s.render_page(page(vec![row]), None);
        s.focus.set(0, 1);
        let (r, it) = s.focused().unwrap();
        assert_eq!((r.row.list, it.id.as_str()), (Some(UserList::Continue), "cw1"));
        assert_eq!(s.prefetch_item().unwrap().id, "cw1");
    }

    #[test]
    fn only_rows_near_the_view_ask_for_pictures() {
        // Before the first layout the scroll knows nothing: the top rows and the focus
        assert_eq!(rows_near_view(0, 0, 0), 0..=5);
        // Rows 6..9 on screen: two either side
        assert_eq!(rows_near_view(6, 9, 7), 4..=12);
        // Keys moved the focus below the screen: its rows load too
        assert_eq!(rows_near_view(6, 9, 14), 4..=19);
    }
}
