//! A whole list as a grid (src/dr/views/grid.ts): "Se alle" on a row, Min liste and Se videre from Konto. DR's
//! pages of the list load as the focus comes near the end.

use std::collections::HashSet;

use kanal_core::api::catalog::{self, Item, LIST_SIZE, Row, RowKind, UserList};
use kanal_core::jobs::Pending;
use gpui_kit::prelude::*;
use gpui_kit::*;

use kanal_core::panel::OpenWith;

use super::{AGAIN_MS, Action, Env, Screen, tile_panel};
use crate::nav::{GridFocus, Key, Move};
use crate::theme;
use crate::ui::{self, Ui};

pub struct GridScreen {
    row: Row,
    items: Vec<Item>,
    /// The next page of DR's list to ask for (0: no more), and not before (the app's clock: the last try failed)
    next_page: usize,
    again_at: u64,
    job: Pending<(Row, Vec<Item>)>,
    status: Option<String>,
    cols: usize,
    focus: GridFocus,
    scroll: ScrollHandle,
}

/// How many tiles fit in a line of the window
pub fn columns(vw: f32, tile_w: f32) -> usize {
    let room = vw - 2.0 * theme::PAD_F + theme::TILE_GAP_F;
    ((room / (tile_w + 6.0 + theme::TILE_GAP_F)).floor() as usize).max(1)
}

/// Lines of `cols` out of `n` items
pub fn line_lengths(n: usize, cols: usize) -> Vec<usize> {
    (0..n.div_ceil(cols)).map(|r| (n - r * cols).min(cols)).collect()
}

impl GridScreen {
    pub fn new(mut row: Row) -> GridScreen {
        // A grid shows tiles: text rows (A-Å) and the hero row's banners as landscape tiles
        if matches!(row.kind, RowKind::Text | RowKind::Hero | RowKind::Live) {
            row.kind = RowKind::Landscape;
        }
        GridScreen {
            row,
            items: Vec::new(),
            next_page: 1,
            again_at: 0,
            job: Pending::none(),
            status: Some("Henter …".into()),
            cols: 4,
            focus: GridFocus::default(),
            scroll: ScrollHandle::new(),
        }
    }

    fn ask(&mut self, env: &mut Env) {
        if self.next_page == 0 || self.job.waiting() || env.mono_ms < self.again_at {
            return;
        }
        let (row, page) = (self.row.clone(), self.next_page);
        self.job = env.jobs.run(move |net| catalog::get_list_page(net, row, page));
    }

    fn add(&mut self, items: Vec<Item>) {
        // A page asked again, or one moved by a title that left: no repeats
        let have: HashSet<String> = self.items.iter().map(|i| i.id.clone()).collect();
        self.items.extend(items.into_iter().filter(|i| i.kind != "more" && !have.contains(&i.id)));
    }

    fn index(&self) -> usize {
        self.focus.row * self.cols + self.focus.col
    }

    fn set_index(&mut self, i: usize) {
        let i = i.min(self.items.len().saturating_sub(1));
        self.focus.set(i / self.cols, i % self.cols);
    }

    fn open(&mut self, env: &mut Env) {
        if let Some(item) = self.items.get(self.index()) {
            env.act(Action::OpenIn(item.clone(), self.row.list));
        }
    }
}

impl Screen for GridScreen {
    fn show(&mut self, env: &mut Env) {
        if self.items.is_empty() {
            self.ask(env);
        }
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let changed = match self.job.poll() {
            Some(Ok((row, items))) => {
                let got = items.len();
                // The list learns its size from its first page
                self.row = Row { kind: self.row.kind, ..row };
                self.add(items);
                let more = if self.row.size > 0 { self.items.len() < self.row.size } else { got >= LIST_SIZE };
                self.next_page = if more && got > 0 { self.next_page + 1 } else { 0 };
                self.status = self.items.is_empty().then(|| "Listen er tom.".to_string());
                true
            }
            Some(Err(e)) => {
                eprintln!("kanal: grid {}: {e}", self.row.title);
                if self.items.is_empty() {
                    self.status = Some("Kunne ikke hente listen.".into());
                }
                self.again_at = env.mono_ms + AGAIN_MS;
                true
            }
            None => false,
        };
        // Near the end: the next page
        let lines = self.items.len().div_ceil(self.cols);
        if self.focus.row + 3 >= lines {
            self.ask(env);
        }
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        match key {
            Key::Enter => {
                self.open(env);
                true
            }
            Key::Left | Key::Right | Key::Up | Key::Down => {
                let lengths = line_lengths(self.items.len(), self.cols);
                match self.focus.key(key, &lengths) {
                    Move::Moved => {
                        self.scroll.scroll_to_item(self.focus.row);
                        true
                    }
                    Move::Edge => true,
                    Move::AtTop => false,
                }
            }
            _ => false,
        }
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
        true
    }

    fn info(&mut self, at: Option<(usize, usize)>, env: &mut Env) -> bool {
        if let Some((r, c)) = at {
            self.focus.set(r, c);
        }
        match self.items.get(self.index()).and_then(|item| tile_panel(item, self.row.list, OpenWith::Open)) {
            Some(a) => {
                env.act(a);
                true
            }
            None => false,
        }
    }

    /// A title taken off the list this grid shows leaves it, and the tiles after it move up
    fn list_changed(&mut self, list: UserList, item_id: &str, index: i64) {
        if self.row.list != Some(list) || index >= 0 {
            return;
        }
        let Some(i) = self.items.iter().position(|it| it.id == item_id) else { return };
        let at = self.index();
        self.items.remove(i);
        self.set_index(if at > i { at - 1 } else { at });
        self.row.size = self.row.size.saturating_sub(1);
        if self.next_page > 1 {
            // DR's later pages moved up a place: the last one again (`add` drops the repeats)
            self.next_page -= 1;
        }
        if self.items.is_empty() {
            self.status = Some("Listen er tom.".into());
        }
    }

    fn prefetch_item(&self) -> Option<Item> {
        self.items.get(self.index()).cloned()
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        let kind = self.row.kind;
        let (tw, _) = ui::tile_size(kind);
        let cols = columns(ui.vw, tw);
        if cols != self.cols {
            // The window changed width: the same tile keeps the focus
            let i = self.index();
            self.cols = cols;
            self.set_index(i);
        }
        let mut lines = div().id("grid").flex_1().min_h_0().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll).flex().flex_col().gap(px(26.0)).px(theme::PAD).pb(px(48.0));
        let (fr, fc) = self.focus.get();
        for (r, chunk) in self.items.chunks(self.cols).enumerate() {
            let tiles: Vec<AnyElement> = chunk.iter().enumerate().map(|(c, it)| ui::tile(ui, it, kind, (r, c) == (fr, fc), format!("grid-{r}-{c}"), r, c)).collect();
            lines = lines.child(div().flex().gap(theme::TILE_GAP).children(tiles));
        }
        let count = if self.row.size > 0 { format!("{} titler", self.row.size) } else { String::new() };
        div()
            .size_full()
            .bg(theme::bg())
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(16.0))
                    .px(theme::PAD)
                    .pb(px(16.0))
                    .child(div().text_size(px(30.0)).font_weight(FontWeight::BOLD).child(self.row.title.clone()))
                    .child(div().text_size(px(16.0)).text_color(theme::white(0.55)).pb(px(5.0)).child(count)),
            )
            .when_some(self.status.clone(), |d, s| d.child(ui::note(s)))
            .child(lines)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{GridScreen, columns, line_lengths};
    use crate::screens::{Env, Live, Screen, Video};
    use kanal_core::api::catalog::{Item, Row, UserList};
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;

    fn item(i: usize) -> Item {
        Item { id: format!("t{i}"), ..Default::default() }
    }

    #[test]
    fn a_page_that_did_not_come_is_asked_for_again_after_half_a_minute() {
        // No workers: every job is lost
        let (jobs, mut video, mut live) = (Jobs::new(Net::new(), 0), Video::default(), Live::default());
        let mut s = GridScreen::new(Row { size: 40, ..Default::default() });
        s.items = (0..8).map(item).collect();
        s.next_page = 2;
        let mut env = Env { jobs: &jobs, video: &mut video, live: &mut live, actions: Vec::new(), now_ms: 0, mono_ms: 1000 };
        s.update(&mut env);
        assert!(s.job.waiting());
        assert!(s.update(&mut env), "failed");
        assert!(!s.job.waiting(), "not at once");
        env.mono_ms = 31_000;
        s.update(&mut env);
        assert!(s.job.waiting());
        assert_eq!(s.next_page, 2);
    }

    #[test]
    fn a_title_taken_off_min_liste_leaves_its_grid() {
        let mut s = GridScreen::new(Row { size: 40, list: Some(UserList::Bookmarks), ..Default::default() });
        s.items = (0..8).map(item).collect();
        s.next_page = 2;
        s.set_index(5);
        s.list_changed(UserList::Continue, "t1", -1);
        assert_eq!(s.items.len(), 8, "another list");
        s.list_changed(UserList::Bookmarks, "t1", -1);
        assert_eq!((s.items.len(), s.items[s.index()].id.as_str(), s.row.size), (7, "t5", 39));
        // DR's pages moved up a place: the last one again, without repeats
        assert_eq!(s.next_page, 1);
        s.add((4..10).map(item).collect());
        assert_eq!(s.items.iter().filter(|i| i.id == "t6").count(), 1);
        assert_eq!(s.items.len(), 9);
        for i in 0..10 {
            s.list_changed(UserList::Bookmarks, &format!("t{i}"), -1);
        }
        assert_eq!((s.index(), s.status.as_deref()), (0, Some("Listen er tom.")));
    }

    #[test]
    fn columns_fit_the_window() {
        // 1280 wide: 1168 px of room for 262-px tiles with 24-px gaps
        assert_eq!(columns(1280.0, 256.0), 4);
        assert_eq!(columns(1920.0, 256.0), 6);
        assert_eq!(columns(300.0, 256.0), 1);
        assert_eq!(line_lengths(10, 4), vec![4, 4, 2]);
        assert_eq!(line_lengths(0, 4), Vec::<usize>::new());
    }
}
