//! Søg (src/dr/views/search.ts): the typed text, an on-screen keyboard for the remote's arrows and OK (number keys
//! type digits), and the results below as rows: series, films, programmes and episodes. Before two characters are
//! typed the row is A-Å: a letter opens all titles starting with it. DR is asked once typing pauses (the search runs
//! on a worker; a late answer for older text is ignored). The brain is `misc::search_model::SearchModel`; this file
//! draws it, runs its searches and turns its outcomes into shell actions.
//!
//! Layout (bolli.css `.bd-search*`, 1280x720 x 1.5): the query 138..210, the keyboard 231..489 (three lines of 78,
//! 12 apart; a key unit is 105 + 12), the status line 516..558, the rows from 570. With focus in the results the
//! whole content scrolls up so the focused row's top lands at SCROLL_TOP (the keyboard goes off the top).

use crate::api::catalog::{Images, Item, LiveEvent, Row, RowKind, Source};
use crate::api::search::{SearchItem, SearchResult, Searcher};
use crate::jobs::Pending;
use crate::misc::search_model::{Ask, Focus, KeyOutcome, Letter, ResultItem, ResultRow, RowStyle, SearchModel};
use crate::session::logged_in;
use crate::ui::anim::Anim;
use crate::ui::gfx::{Font, black, font, rect, scaled, white};
use crate::ui::row::RowView;
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::views::holdpanel::{OpenWith, hold_key};
use crate::views::personal::ListActions;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// `.bd-search-query`: 34 px bold in a 48 px line
const F_QUERY: Font = font(51, true);
/// `.bd-key`: 20 px, weight 600
const F_KEY: Font = font(30, true);
const QUERY_Y: i32 = 138;
const QUERY_H: i32 = 72;
const KEYBOARD_Y: i32 = 231;
const KEY_H: i32 = 78;
const LINE_PITCH: i32 = KEY_H + 12;
/// A key is 105 wide, 12 from the next: a unit of the keyboard's lines
const KEY_UNIT: i32 = 117;
const KEY_GAP: i32 = 12;
const KEY_RADIUS: i32 = 18;
const STATUS_Y: i32 = 516;
const STATUS_H: i32 = 42;
/// Where the first result row starts (status bottom + the rows' own 12)
const ROWS_Y: i32 = 570;
const SCROLL: Duration = Duration::from_millis(300);
const KEY_LIFT: Duration = Duration::from_millis(150);

/// The search client of the app: DR's session id and the 5-minute answer cache (clear it when the login changes)
pub fn searcher() -> Arc<Searcher> {
    static SEARCHER: OnceLock<Arc<Searcher>> = OnceLock::new();
    SEARCHER.get_or_init(|| Arc::new(Searcher::new())).clone()
}

/// The catalogue item the tiles and `App::open_item` work with (`From<SearchItem> for catalog::Item`: the fields
/// line up with `toItem`). An event whose times DR sent unreadable gets times that never come, so it opens as
/// "not yet" instead of as live.
pub fn item_of(s: &SearchItem) -> Item {
    Item {
        id: s.id.clone(),
        kind: s.kind.clone(),
        title: s.title.clone(),
        subtitle: s.subtitle.clone(),
        description: s.description.clone(),
        path: s.path.clone(),
        watch_path: s.watch_path.clone(),
        duration: s.duration.max(0.0) as u32,
        episode_number: s.episode_number,
        season_number: s.season_number,
        year: s.year,
        images: Images { tile: s.images.tile.clone(), poster: s.images.poster.clone(), wallpaper: s.images.wallpaper.clone() },
        list: None,
        progress: 0.0,
        seen: false,
        badge: String::new(),
        show_id: s.show_id.clone().unwrap_or_default(),
        event: s.event.as_ref().map(|e| LiveEvent {
            start: e.start.unwrap_or(i64::MAX),
            end: e.end.unwrap_or(i64::MAX),
            channel_id: e.channel_id.clone(),
            vod_id: e.vod_id.clone(),
        }),
        preview: s.preview.clone(),
        trailers: s.trailers.clone(),
    }
}

/// A letter of A-Å as the tile `letterRows` + `makeItem(type: 'more')` make: opening it opens the page `/a-aa/<letter>`
/// as a grid of posters
pub fn letter_item(l: &Letter) -> Item {
    let row = Row {
        id: l.id.clone(),
        title: l.title.clone(),
        kind: RowKind::Poster,
        source: Source::Page,
        path: l.path.clone(),
        ..Default::default()
    };
    Item { id: l.id.clone(), kind: "more".into(), title: l.title.clone(), list: Some(Box::new(row)), ..Default::default() }
}

fn item_of_result(r: &ResultItem) -> Item {
    match r {
        ResultItem::Letter(l) => letter_item(l),
        ResultItem::Item(i) => item_of(i),
    }
}

/// A result row as the row widget shows it (all its items at hand, no "Se alle" tile: `size` 0)
fn row_of(r: &ResultRow) -> Row {
    Row {
        id: r.id.clone(),
        title: r.title.clone(),
        kind: if r.style == RowStyle::Text { RowKind::Text } else { RowKind::Landscape },
        items: r.items.iter().map(item_of_result).collect(),
        ..Default::default()
    }
}

/// What the shown rows are, for telling whether the model's rows are the ones on screen
fn signature(rows: &[&ResultRow]) -> Vec<(String, Vec<String>)> {
    rows.iter().map(|r| (r.id.clone(), r.items.iter().map(|i| i.id().to_string()).collect())).collect()
}

/// How far the content scrolls up with focus on row `focus` of rows of these kinds: the rows before it and the
/// content above the rows, less where the focused row's top should land (0 with focus in the keyboard)
pub fn scroll_offset(kinds: &[RowKind], focus: Option<usize>) -> i32 {
    match focus {
        None => 0,
        Some(i) => ROWS_Y + kinds.iter().take(i).map(|&k| row_pitch(k)).sum::<i32>() - SCROLL_TOP,
    }
}

pub struct SearchView {
    model: SearchModel,
    searcher: Arc<Searcher>,
    rows: Vec<RowView>,
    shown: Vec<(String, Vec<String>)>,
    /// The search on its worker, and what it was asked for
    pending: Option<(Ask, Pending<SearchResult>)>,
    offset: Anim,
    /// The focused key's lift (1.1 x), restarted when focus moves
    lift: Anim,
    last_focus: (Focus, (usize, usize)),
    clock: Instant,
    /// LIST on a result: Min liste (the account's, as on the tiles of the other screens)
    actions: ListActions,
}

impl SearchView {
    pub fn new() -> SearchView {
        let model = SearchModel::new(false);
        let mut v = SearchView {
            last_focus: (model.focus(), model.osk().focus()),
            model,
            searcher: searcher(),
            rows: Vec::new(),
            shown: Vec::new(),
            pending: None,
            offset: Anim::new(0.0),
            lift: Anim::new(1.0),
            clock: Instant::now(),
            actions: ListActions::default(),
        };
        v.sync();
        v
    }

    fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    /// Rows, their focus marks and the scroll follow the model
    fn sync(&mut self) {
        let want = signature(&self.model.rows());
        if want != self.shown {
            self.rows = self.model.rows().iter().map(|r| RowView::new(row_of(r))).collect();
            self.shown = want;
        }
        let focus = match self.model.focus() {
            Focus::Results(i) => Some(i),
            Focus::Keyboard => None,
        };
        let marked = if self.model.has_focus() { focus } else { None };
        for (i, row) in self.rows.iter_mut().enumerate() {
            row.set_active(Some(i) == marked);
        }
        let kinds: Vec<RowKind> = self.rows.iter().map(|r| r.data.kind).collect();
        self.offset.set(scroll_offset(&kinds, focus) as f32, SCROLL);
    }

    fn draw_key(ctx: &mut Ctx, x: i32, y: i32, w: i32, label: &str, focus: f32, focused: bool) {
        let r = scaled(rect(x, y, w, KEY_H), 1.0 + 0.1 * focus);
        let (bg, fg) = if focused { (white(1.0), black(1.0)) } else { (white(0.1), white(0.85)) };
        ctx.gfx.round_fill(r, KEY_RADIUS, bg);
        let tw = ctx.gfx.measure(F_KEY, label);
        ctx.gfx.text_in(F_KEY, label, r.x + (r.w - tw) / 2, r.y, r.h, fg);
    }
}

impl View for SearchView {
    fn update(&mut self, ctx: &mut Ctx) {
        self.actions.update(ctx);
        if let Some((ask, p)) = &mut self.pending {
            if let Some(answer) = p.poll() {
                let ask = ask.clone();
                self.pending = None;
                if let Err(e) = &answer {
                    crate::log(&format!("search \"{}\": {e}", ask.term));
                }
                if self.model.deliver(&ask, answer) {
                    self.sync();
                    ctx.animate(Duration::from_millis(300));
                }
            }
        }
        let now = self.now_ms();
        if let Some(ask) = self.model.poll(now) {
            let (s, term, li) = (self.searcher.clone(), ask.term.clone(), logged_in());
            // A search still on its way is for older text: its answer would be ignored, so it is let go
            self.pending = Some((ask, ctx.jobs.run(move |net| s.search(net, &term, li))));
            ctx.animate(Duration::from_millis(100));
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        let here = (self.model.focus(), self.model.osk().focus());
        if here != self.last_focus {
            self.last_focus = here;
            self.lift.jump(0.0);
            self.lift.set(1.0, KEY_LIFT);
        }
        if self.offset.moving() || self.lift.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let off = self.offset.value() as i32;

        let (text, empty) = self.model.query_display();
        let text = ctx.gfx.fit(F_QUERY, text, W - 2 * PAD);
        ctx.gfx.text_in(F_QUERY, &text, PAD, QUERY_Y - off, QUERY_H, white(if empty { 0.4 } else { 1.0 }));

        if KEYBOARD_Y + 3 * LINE_PITCH - off > 0 {
            let on = (self.model.has_focus() && self.model.focus() == Focus::Keyboard).then(|| self.model.osk().focus());
            let lift = self.lift.value();
            let mut focused = None;
            for (l, line) in self.model.osk().lines().iter().enumerate() {
                for (k, key) in line.iter().enumerate() {
                    let x = PAD + key.start as i32 * KEY_UNIT;
                    let w = key.units as i32 * KEY_UNIT - KEY_GAP;
                    let y = KEYBOARD_Y + l as i32 * LINE_PITCH - off;
                    if on == Some((l, k)) {
                        // The focused key last: it lifts over its neighbours
                        focused = Some((x, y, w, key.label.clone()));
                    } else {
                        Self::draw_key(ctx, x, y, w, &key.label, 0.0, false);
                    }
                }
            }
            if let Some((x, y, w, label)) = focused {
                Self::draw_key(ctx, x, y, w, &label, lift, true);
            }
        }

        let status = self.model.status().to_string();
        ctx.gfx.text_in(F_STATUS, &status, PAD, STATUS_Y - off, STATUS_H, white(0.6));

        let mut y = ROWS_Y - off;
        for row in self.rows.iter_mut() {
            let pitch = row_pitch(row.data.kind);
            if y < H && y + pitch > 0 {
                row.prefetch(ctx);
                row.draw(ctx, y);
            }
            y += pitch;
        }
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        let Some(mk) = key.misc() else { return false };
        // OK held on a programme: its panel (search.ts `holdKey`)
        if key == Key::Hold {
            if let Some(ResultItem::Item(it)) = self.model.focused_item() {
                let item = item_of(it);
                return hold_key(ctx, Some(&item), None, OpenWith::Open);
            }
        }
        let (now, searcher, li) = (self.now_ms(), self.searcher.clone(), logged_in());
        let kept = move |t: &str| searcher.is_kept(t, li);
        match self.model.on_key(mk, now, &kept) {
            KeyOutcome::Unused => return false,
            KeyOutcome::Handled => {}
            KeyOutcome::RowMoved => {
                if let Focus::Results(i) = self.model.focus() {
                    self.rows[i].move_by(ctx, if key == Key::Left { -1 } else { 1 });
                    ctx.act(Action::Prefetch(self.rows[i].focused().cloned(), None));
                }
            }
            KeyOutcome::Open(r) => ctx.act(Action::Open(item_of_result(&r))),
            // Logged out it toasts the login hint; logged in, DR is asked on a worker and the answer is a toast
            KeyOutcome::AddToList(item) => {
                self.actions.list_key(ctx, &item_of(&item));
            }
            KeyOutcome::Toast(t) => ctx.toast(&t),
            // The TV cannot listen (SearchModel::new(false)), so this does not come
            KeyOutcome::Listen => {}
        }
        self.sync();
        true
    }

    fn at_top(&self) -> bool {
        self.model.at_top()
    }

    fn menu_hidden(&self) -> bool {
        self.model.menu_hidden()
    }

    fn set_focused(&mut self, focused: bool) {
        if focused != self.model.has_focus() {
            self.model.set_focused(focused);
            self.sync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::search::{Images as SImages, LiveEvent as SEvent};
    use crate::misc::search_model::letters;

    #[test]
    fn a_search_item_becomes_the_catalogue_item() {
        let s = SearchItem {
            id: "123".into(),
            kind: "episode".into(),
            title: "Testserie".into(),
            subtitle: "Sæson 1, afsnit 2".into(),
            path: "/se/testserie-1_2".into(),
            duration: 3185.4,
            episode_number: 2,
            season_number: 1,
            year: 1978,
            images: SImages { tile: "t".into(), poster: "p".into(), wallpaper: "w".into() },
            show_id: Some("99".into()),
            ..Default::default()
        };
        let i = item_of(&s);
        assert_eq!((i.id.as_str(), i.kind.as_str(), i.title.as_str(), i.path.as_str()), ("123", "episode", "Testserie", "/se/testserie-1_2"));
        assert_eq!((i.duration, i.episode_number, i.season_number, i.year), (3185, 2, 1, 1978));
        assert_eq!((i.images.tile.as_str(), i.images.poster.as_str(), i.images.wallpaper.as_str()), ("t", "p", "w"));
        assert_eq!(i.show_id, "99");
        assert!(i.list.is_none() && i.event.is_none() && i.progress == 0.0);
        // No series: ''
        assert_eq!(item_of(&SearchItem::default()).show_id, "");
    }

    #[test]
    fn an_event_keeps_its_times_and_unreadable_ones_never_come() {
        let ev = SEvent { start: Some(10), end: Some(20), channel_id: "20875".into(), vod_id: "555".into() };
        let e = item_of(&SearchItem { event: Some(ev), ..Default::default() }).event.unwrap();
        assert_eq!((e.start, e.end, e.channel_id.as_str(), e.vod_id.as_str()), (10, 20, "20875", "555"));
        let bad = item_of(&SearchItem { event: Some(SEvent::default()), ..Default::default() }).event.unwrap();
        assert_eq!((bad.start, bad.end), (i64::MAX, i64::MAX));
    }

    #[test]
    fn a_letter_opens_its_page_as_a_grid_of_posters() {
        let item = letter_item(&letters()[26]);
        assert_eq!((item.id.as_str(), item.title.as_str(), item.kind.as_str()), ("letter-Æ", "Æ", "more"));
        let row = item.list.expect("opens a list");
        assert_eq!((row.kind, row.source, row.path.as_str()), (RowKind::Poster, Source::Page, "/a-aa/æ"));
        assert!(row.items.is_empty());
    }

    #[test]
    fn the_first_view_shows_the_letters_as_one_text_row() {
        let v = SearchView::new();
        assert_eq!(v.rows.len(), 1);
        assert_eq!(v.rows[0].data.kind, RowKind::Text);
        assert_eq!(v.rows[0].items.len(), 30);
        // No "Se alle" tile after the letters
        assert!(v.rows[0].items.iter().all(|i| i.kind == "more" && i.id != "more-a-aa"));
        assert!(v.at_top() && !v.menu_hidden());
        assert_eq!(v.offset.target(), 0.0);
    }

    #[test]
    fn rows_are_rebuilt_only_when_what_they_show_changes() {
        let mut v = SearchView::new();
        let before = v.shown.clone();
        v.sync();
        assert_eq!(v.shown, before);
        // Down from the keyboard's last line reaches the letters (the one row), which scrolls the content up
        for _ in 0..3 {
            v.model.on_key(crate::misc::keymap::Key::Down, 0, &|_| false);
        }
        v.sync();
        assert!(v.menu_hidden());
        assert_eq!(v.offset.target() as i32, scroll_offset(&[RowKind::Text], Some(0)));
    }

    #[test]
    fn the_scroll_lands_the_focused_row_at_the_top() {
        let kinds = [RowKind::Landscape, RowKind::Landscape, RowKind::Landscape];
        assert_eq!(scroll_offset(&kinds, None), 0);
        assert_eq!(scroll_offset(&kinds, Some(0)), 570 - 60);
        assert_eq!(scroll_offset(&kinds, Some(1)), 570 - 60 + 375);
        assert_eq!(scroll_offset(&kinds, Some(2)), 570 - 60 + 750);
        assert_eq!(scroll_offset(&[RowKind::Text, RowKind::Landscape], Some(1)), 570 - 60 + 141);
    }

    #[test]
    fn the_layout_is_the_web_layout_times_one_and_a_half() {
        // .bd-search-query margin 92 + 48 high, keyboard +14, lines 52 + 8, status +18 (collapsed with the line's 8), rows +8
        assert_eq!(QUERY_Y, 92 * 3 / 2);
        assert_eq!(KEYBOARD_Y, (92 + 48 + 14) * 3 / 2);
        assert_eq!(LINE_PITCH, 60 * 3 / 2);
        assert_eq!(STATUS_Y, (92 + 48 + 14 + 52 * 3 + 8 * 2 + 18) * 3 / 2);
        assert_eq!(ROWS_Y, STATUS_Y + STATUS_H + 12);
        // A 1-unit key is 70 wide + 8, a Mellemrum of 3 units 226
        assert_eq!(KEY_UNIT, 78 * 3 / 2);
        assert_eq!(3 * KEY_UNIT - KEY_GAP, 226 * 3 / 2);
    }
}
