//! Søg (src/dr/views/search.ts, the TV's views/search.rs) on core's `SearchModel`: what is typed goes into the query
//! (the desktop has a keyboard: no on-screen keyboard), DR is asked 150 ms after the typing rests, the answers come
//! as rows (Serier, Film, Programmer og afsnit). Before two characters: the letters A-Å, each opening all titles
//! with it. Backspace deletes; with an empty query it goes back like Esc.

use std::sync::{Arc, OnceLock};

use kanal_core::api::catalog::{Images, Item, LiveEvent, Row, RowKind, Source};
use kanal_core::api::search::{SearchItem, SearchResult, Searcher};
use kanal_core::jobs::Pending;
use kanal_core::misc::search_model::{Ask, Letter, ResultItem, RowStyle, SearchModel};
use kanal_core::panel::OpenWith;
use kanal_core::session;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Action, Env, Screen, tile_panel};
use crate::nav::{GridFocus, Key, Move};
use crate::theme;
use crate::ui::{self, Scrolls, Ui};

/// One searcher for the app (its answers are kept 5 minutes; cleared on login change)
pub fn searcher() -> Arc<Searcher> {
    static SEARCHER: OnceLock<Arc<Searcher>> = OnceLock::new();
    SEARCHER.get_or_init(|| Arc::new(Searcher::new())).clone()
}

/// A search result as a catalogue item (the TV's `item_of`)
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

/// A letter of A-Å: opening it opens the page `/a-aa/<letter>` as a grid of posters
pub fn letter_item(l: &Letter) -> Item {
    let row = Row { id: l.id.clone(), title: l.title.clone(), kind: RowKind::Poster, source: Source::Page, path: l.path.clone(), ..Default::default() };
    Item { id: l.id.clone(), kind: "more".into(), title: l.title.clone(), list: Some(Box::new(row)), ..Default::default() }
}

fn item_of_result(r: &ResultItem) -> Item {
    match r {
        ResultItem::Letter(l) => letter_item(l),
        ResultItem::Item(i) => item_of(i),
    }
}

pub struct SearchScreen {
    model: SearchModel,
    asked: Option<(Ask, Pending<SearchResult>)>,
    /// The rows as items (rebuilt when the model's rows change)
    rows: Vec<(String, RowKind, Vec<Item>)>,
    focus: GridFocus,
    /// Text was typed whose answer is not here: the rows are those of the text before it, and Enter opens none of
    /// them unless the focus was moved to it since
    typing: bool,
    scrolls: Scrolls,
    scroll: ScrollHandle,
}

impl SearchScreen {
    pub fn new() -> SearchScreen {
        let mut s = SearchScreen { model: SearchModel::new(false), asked: None, rows: Vec::new(), focus: GridFocus::default(), typing: false, scrolls: Scrolls::default(), scroll: ScrollHandle::new() };
        s.sync_rows();
        s
    }

    fn sync_rows(&mut self) {
        let ids = |rows: &[(String, RowKind, Vec<Item>)]| rows.iter().map(|r| r.2.iter().map(|i| i.id.clone()).collect()).collect::<Vec<Vec<_>>>();
        let before = ids(&self.rows);
        self.rows = self
            .model
            .rows()
            .iter()
            .map(|r| (r.title.clone(), if r.style == RowStyle::Text { RowKind::Text } else { RowKind::Landscape }, r.items.iter().map(item_of_result).collect()))
            .collect();
        // The same titles: the focus stays
        if ids(&self.rows) != before {
            self.focus = GridFocus::default();
        }
    }

    fn lengths(&self) -> Vec<usize> {
        self.rows.iter().map(|r| r.2.len()).collect()
    }

    fn set_text(&mut self, text: String, env: &Env) {
        let s = searcher();
        let logged_in = session::logged_in();
        self.model.set_text(text, env.mono_ms, &|t| s.is_kept(t, logged_in));
        // Letters again (fewer than two characters)
        self.sync_rows();
        self.focus = GridFocus::default();
        self.typing = self.model.next_due().is_some();
    }

    fn answered(&mut self, ask: &Ask, answer: Result<SearchResult, String>) -> bool {
        let found = answer.is_ok();
        let new = self.model.deliver(ask, answer);
        if new {
            // (Failed: the rows are still the older text's)
            self.typing &= !found;
            self.sync_rows();
        }
        new
    }

    fn open(&mut self, env: &mut Env) {
        let (r, c) = self.focus.get();
        if let Some(item) = self.rows.get(r).and_then(|row| row.2.get(c)) {
            env.act(Action::OpenIn(item.clone(), None));
        }
    }
}

impl Screen for SearchScreen {
    fn update(&mut self, env: &mut Env) -> bool {
        let mut changed = false;
        if let Some(ask) = self.model.poll(env.mono_ms) {
            let (term, s, logged_in) = (ask.term.clone(), searcher(), session::logged_in());
            self.asked = Some((ask, env.jobs.run(move |net| s.search(net, &term, logged_in))));
            changed = true;
        }
        if let Some((ask, job)) = &mut self.asked
            && let Some(answer) = job.poll()
        {
            let ask = ask.clone();
            self.asked = None;
            changed |= self.answered(&ask, answer);
        }
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        match key {
            Key::Delete if !self.model.text().is_empty() => {
                let mut t = self.model.text().to_string();
                t.pop();
                self.set_text(t, env);
                true
            }
            Key::Enter => {
                if !self.typing {
                    self.open(env);
                }
                true
            }
            Key::Left | Key::Right | Key::Up | Key::Down => match self.focus.key(key, &self.lengths()) {
                Move::Moved => {
                    self.typing = false;
                    let (r, c) = self.focus.get();
                    self.scroll.scroll_to_item(r);
                    self.scrolls.get(r).scroll_to_item(c);
                    true
                }
                Move::Edge => true,
                Move::AtTop => false,
            },
            _ => false,
        }
    }

    fn typed(&mut self, text: &str, env: &mut Env) -> bool {
        if text.chars().any(|c| c.is_control()) {
            return false;
        }
        let t = format!("{}{text}", self.model.text());
        self.set_text(t, env);
        true
    }

    fn click(&mut self, row: usize, col: usize, _double: bool, env: &mut Env) {
        self.focus.set(row, col);
        self.open(env);
    }

    fn hover(&mut self, row: usize, col: usize, _env: &mut Env) -> bool {
        if self.focus.get() == (row, col) {
            return false;
        }
        self.focus.set(row, col);
        self.typing = false;
        true
    }

    /// Right-click or a long press on a result (the i key types into the query here)
    fn info(&mut self, at: Option<(usize, usize)>, env: &mut Env) -> bool {
        if let Some((r, c)) = at {
            self.focus.set(r, c);
        }
        let (r, c) = self.focus.get();
        match self.rows.get(r).and_then(|row| row.2.get(c)).and_then(|item| tile_panel(item, None, OpenWith::Open)) {
            Some(a) => {
                env.act(a);
                true
            }
            None => false,
        }
    }

    fn prefetch_item(&self) -> Option<Item> {
        let (r, c) = self.focus.get();
        self.rows.get(r).and_then(|row| row.2.get(c)).cloned()
    }

    fn tick_ms(&self) -> u64 {
        if self.model.next_due().is_some() || self.asked.is_some() { 50 } else { 1000 }
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        let (query, placeholder) = self.model.query_display();
        let field = div()
            .mx(theme::PAD)
            .mt(px(12.0))
            .h(px(56.0))
            .px(px(22.0))
            .rounded(px(28.0))
            .bg(theme::white(0.1))
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(24.0))
            .child(div().text_color(theme::white(if placeholder { 0.45 } else { 1.0 })).child(query.to_string()))
            .child(div().w(px(2.0)).h(px(28.0)).bg(theme::white(0.8)));
        let status = self.model.status().to_string();
        let (fr, fc) = self.focus.get();
        let mut list = div().id("results").flex_1().min_h_0().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll).flex().flex_col().gap(px(24.0)).pb(px(40.0));
        for i in 0..self.rows.len() {
            let scroll = self.scrolls.get(i);
            let (title, kind, items) = &self.rows[i];
            list = list.child(ui::strip(ui, title, items, *kind, i, (fr == i).then_some(fc), &scroll, "sr"));
        }
        div()
            .size_full()
            .bg(theme::bg())
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(field)
            .when(!status.is_empty(), |d| d.child(div().px(theme::PAD).text_size(px(17.0)).text_color(theme::white(0.6)).child(status)))
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Action, Env, Live, Screen};
    use super::{letter_item, SearchScreen};
    use crate::nav::Key;
    use crate::screens::Video;
    use kanal_core::api::catalog::{RowKind, Source};
    use kanal_core::api::search::{SearchItem, SearchResult};
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;
    use kanal_core::misc::search_model::letters;

    fn found(ids: &[&str]) -> Result<SearchResult, String> {
        Ok(SearchResult { series: ids.iter().map(|id| SearchItem { id: id.to_string(), kind: "show".into(), title: id.to_string(), ..Default::default() }).collect(), ..Default::default() })
    }

    /// Enter right after typing: the rows on screen belong to the text before it
    #[test]
    fn enter_waits_for_the_answer_to_what_is_typed() {
        let jobs = Jobs::new(Net::new(), 0);
        let (mut video, mut live) = (Video::default(), Live::default());
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 1000 };
        let mut s = SearchScreen::new();
        let opened = |env: &mut Env| std::mem::take(&mut env.actions).into_iter().map(|a| match a { Action::OpenIn(i, _) => i.id, _ => "?".into() }).collect::<Vec<_>>();
        // The letters still show
        s.typed("matador", &mut env);
        assert!(s.key(Key::Enter, &mut env));
        assert!(opened(&mut env).is_empty(), "the letter A");
        env.mono_ms = 2000;
        let ask = s.model.poll(env.mono_ms).unwrap();
        s.key(Key::Enter, &mut env);
        assert!(opened(&mut env).is_empty(), "under way");
        assert!(s.answered(&ask, found(&["matador", "b"])));
        s.key(Key::Enter, &mut env);
        assert_eq!(opened(&mut env), ["matador"]);
        // A row chosen with the arrows opens though new text is being searched
        s.typed("x", &mut env);
        s.key(Key::Right, &mut env);
        s.key(Key::Enter, &mut env);
        assert_eq!(opened(&mut env), ["b"]);
        // A failed search answers nothing: the rows are still the older text's
        s.typed("y", &mut env);
        let ask = s.model.poll(3000).unwrap();
        assert!(s.answered(&ask, Err("offline".into())));
        s.key(Key::Enter, &mut env);
        assert!(opened(&mut env).is_empty(), "failed");
        s.key(Key::Right, &mut env);
        s.key(Key::Enter, &mut env);
        assert_eq!(opened(&mut env), ["b"]);
        // A failure, or the same titles again, leaves the focus where it is
        s.model.poll(3000);
        let ask = s.model.poll(33_000).unwrap();
        assert!(s.answered(&ask, Err("offline".into())));
        assert_eq!(s.focus.get(), (0, 1));
        s.model.poll(33_000);
        let ask = s.model.poll(70_000).unwrap();
        assert!(s.answered(&ask, found(&["matador", "b"])));
        assert_eq!(s.focus.get(), (0, 1));
    }

    #[test]
    fn letters_open_poster_grids_of_their_page() {
        let item = letter_item(&letters()[26]);
        let row = item.list.unwrap();
        assert_eq!((row.kind, row.source, row.path.as_str(), item.kind.as_str()), (RowKind::Poster, Source::Page, "/a-aa/æ", "more"));
    }

    #[test]
    fn the_first_rows_are_the_letters() {
        let s = SearchScreen::new();
        assert_eq!(s.rows.len(), 1);
        assert_eq!((s.rows[0].1, s.rows[0].2.len()), (RowKind::Text, 30));
    }
}
