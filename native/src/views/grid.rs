//! "Se alle" (src/dr/views/grid.ts): one of DR's lists in full, as a grid. The list arrives in pages of 24, the
//! next one fetched as focus nears the end; images only for grid rows near the screen. The first grid row rests
//! under the title; further down the focused row's top lands at SCROLL_TOP.

use super::page::LoadStatus;
use crate::api::catalog::{self, Item, LIST_SIZE, Row};
use crate::jobs::Pending;
use crate::ui::anim::Anim;
use crate::ui::gfx::{black, rect, rgba, white};
use crate::ui::theme::*;
use crate::ui::tile::draw_tile;
use crate::session::ListChange;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::views::holdpanel::{OpenWith, hold_key};
use crate::views::personal::ListActions;
use std::collections::HashSet;
use std::time::Duration;

/// Grid rows below the focused one that get images
const IMAGE_ROWS_AHEAD: usize = 3;
/// The next page is fetched when focus is this many grid rows from the end
const PAGE_AHEAD_ROWS: usize = 2;
const LIFT: Duration = Duration::from_millis(200);

pub struct GridView {
    row: Row,
    items: Vec<Item>,
    cols: usize,
    step: i32,
    pitch: i32,
    focus: usize,
    page: usize,
    done: bool,
    pending: Pending<(Row, Vec<Item>)>,
    status: LoadStatus,
    offset: Anim,
    lift: Anim,
    /// LIST and 0 on tiles of the user's lists
    actions: ListActions,
}

/// Columns that fit between the margins
pub fn columns(step: i32) -> usize {
    ((W - 2 * PAD + GAP) / step).max(1) as usize
}

/// Where focus goes from `focus` on key, in a grid of n items and cols columns (None: off the top)
pub fn grid_move(focus: usize, n: usize, cols: usize, key: Key) -> Option<usize> {
    let col = focus % cols;
    Some(match key {
        Key::Left if col > 0 => focus - 1,
        Key::Right if col < cols - 1 && focus + 1 < n => focus + 1,
        Key::Up => {
            if focus < cols {
                return None;
            }
            focus - cols
        }
        // Straight down, or to the last tile when the row below is shorter
        Key::Down => {
            let below = (focus + cols).min(n.saturating_sub(1));
            if below / cols > focus / cols { below } else { focus }
        }
        _ => focus,
    })
}

impl GridView {
    pub fn new(row: Row) -> GridView {
        let step = tile_step(row.kind);
        GridView {
            cols: columns(step),
            step,
            pitch: tile_pitch(row.kind),
            row,
            items: Vec::new(),
            focus: 0,
            page: 0,
            done: false,
            pending: Pending::none(),
            status: LoadStatus::loading(),
            offset: Anim::new(0.0),
            lift: Anim::new(1.0),
            actions: ListActions::default(),
        }
    }

    fn load_more(&mut self, ctx: &mut Ctx) {
        if self.pending.waiting() || self.done {
            return;
        }
        let (row, page) = (self.row.clone(), self.page + 1);
        self.pending = ctx.jobs.run(move |net| catalog::get_list_page(net, row, page));
    }

    fn add(&mut self, items: Vec<Item>) {
        let have: HashSet<String> = self.items.iter().map(|i| i.id.clone()).collect();
        // A page asked again, or one moved by a title added or removed: no repeats
        self.items.extend(items.into_iter().filter(|i| !have.contains(&i.id)));
        self.status = LoadStatus { text: if self.items.is_empty() { "Listen er tom.".into() } else { String::new() }, failed: false };
    }

    fn update_scroll(&mut self, ctx: &mut Ctx) {
        let row = self.focus / self.cols;
        let offset = if row == 0 { 0 } else { GRID_TOP + row as i32 * self.pitch - SCROLL_TOP };
        self.offset.set(offset as f32, Duration::from_millis(300));
        ctx.animate(Duration::from_millis(350));
        if !self.items.is_empty() && row + PAGE_AHEAD_ROWS >= (self.items.len() - 1) / self.cols {
            self.load_more(ctx);
        }
    }
}

impl View for GridView {
    fn show(&mut self, ctx: &mut Ctx) {
        if self.page == 0 && !self.pending.waiting() {
            self.load_more(ctx);
        }
    }

    fn update(&mut self, ctx: &mut Ctx) {
        self.actions.update(ctx);
        match self.pending.poll() {
            Some(Ok((row, items))) => {
                self.page += 1;
                // Known size (DR's lists), or a short page
                self.done = items.is_empty()
                    || if row.size > 0 { self.items.len() + items.len() >= row.size } else { items.len() < LIST_SIZE };
                self.row = row;
                self.add(items);
                ctx.animate(Duration::from_millis(300));
                self.update_scroll(ctx);
            }
            Some(Err(e)) => {
                crate::log(&format!("grid {}: {e}", self.row.id));
                if self.items.is_empty() {
                    self.status = LoadStatus { text: "Kunne ikke hente listen.".into(), failed: true };
                }
                ctx.animate(Duration::from_millis(100));
            }
            None => {}
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        if self.offset.moving() || self.lift.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let off = self.offset.value() as i32;
        let lift = self.lift.value();
        let title = self.row.title.clone();
        ctx.gfx.text(F_PAGE_TITLE, &title, PAD, 36 - off, white(1.0));
        let focus_row = self.focus / self.cols;
        let mut focused = None;
        for i in 0..self.items.len() {
            let r = i / self.cols;
            let x = PAD + (i % self.cols) as i32 * self.step;
            let y = GRID_TOP + r as i32 * self.pitch - off;
            if y + self.pitch < 0 || y > H {
                if r > focus_row && r <= focus_row + IMAGE_ROWS_AHEAD && self.row.kind != catalog::RowKind::Text {
                    ctx.images.prefetch(&tile_image(&self.items[i], self.row.kind));
                }
                continue;
            }
            if i == self.focus {
                focused = Some((x, y));
                continue;
            }
            let item = self.items[i].clone();
            draw_tile(ctx, &item, self.row.kind, x, y, 0.0, 1.0);
        }
        if let Some((x, y)) = focused {
            let item = self.items[self.focus].clone();
            draw_tile(ctx, &item, self.row.kind, x, y, lift, 1.0);
        }
        if off > 0 {
            ctx.gfx.fill(rect(0, 0, W, 36), black(1.0));
            ctx.gfx.gradient_v(rect(0, 36, W, 24), rgba(0, 0, 0, 255), 1.0, 0.0);
        }
        self.status.draw(ctx, GRID_TOP);
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        match key {
            Key::Ok => {
                if let Some(item) = self.items.get(self.focus) {
                    ctx.act(Action::OpenIn(item.clone(), self.row.list));
                }
                true
            }
            Key::Left | Key::Right | Key::Up | Key::Down => {
                let Some(next) = grid_move(self.focus, self.items.len(), self.cols, key) else {
                    return false;
                };
                if next != self.focus {
                    self.focus = next;
                    self.lift.jump(0.0);
                    self.lift.set(1.0, LIFT);
                    self.update_scroll(ctx);
                    ctx.act(Action::Prefetch(self.items.get(self.focus).cloned(), self.row.list));
                }
                true
            }
            Key::Digit(0) => match self.items.get(self.focus).cloned() {
                Some(it) => self.actions.remove_key(ctx, &it, self.row.list),
                None => false,
            },
            Key::List => match self.items.get(self.focus).cloned() {
                Some(it) => self.actions.list_key(ctx, &it),
                None => false,
            },
            Key::Hold => hold_key(ctx, self.items.get(self.focus), self.row.list, OpenWith::Open),
            _ => false,
        }
    }

    /// One of the user's lists changed (here or on another screen): when it is this grid's, the tile comes or goes
    /// and the tiles after it move
    fn list_changed(&mut self, ctx: &mut Ctx, change: &ListChange) {
        if self.row.list != Some(change.list) {
            return;
        }
        let index = self.items.iter().position(|i| i.id == change.item.id);
        if change.index < 0 {
            let Some(i) = index else { return };
            self.items.remove(i);
            let focus = if self.focus > i { self.focus - 1 } else { self.focus };
            self.focus = focus.min(self.items.len().saturating_sub(1));
            if !self.done && self.page > 0 {
                // DR's later pages moved up a place: the last one is asked again (add drops repeats)
                self.page -= 1;
            }
            if self.items.is_empty() {
                self.status = LoadStatus { text: "Listen er tom.".into(), failed: false };
            }
        } else {
            if index.is_some() {
                return;
            }
            let at = (change.index as usize).min(self.items.len());
            self.items.insert(at, change.item.clone());
            if self.items.len() > 1 && self.focus >= at {
                self.focus += 1;
            }
            self.status = LoadStatus::default();
        }
        self.update_scroll(ctx);
    }

    fn at_top(&self) -> bool {
        self.focus < self.cols
    }

    fn menu_hidden(&self) -> bool {
        true
    }

    fn retry(&mut self, ctx: &mut Ctx) -> bool {
        if !self.status.failed {
            return false;
        }
        self.status = LoadStatus::loading();
        self.load_more(ctx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fit_the_margins() {
        assert_eq!(columns(tile_step(catalog::RowKind::Landscape)), 4);
        assert_eq!(columns(tile_step(catalog::RowKind::Poster)), 6);
    }

    #[test]
    fn moves() {
        // 10 items in 4 columns: rows 0-3, 4-7, 8-9
        assert_eq!(grid_move(0, 10, 4, Key::Left), Some(0));
        assert_eq!(grid_move(3, 10, 4, Key::Right), Some(3));
        assert_eq!(grid_move(2, 10, 4, Key::Up), None);
        assert_eq!(grid_move(6, 10, 4, Key::Up), Some(2));
        assert_eq!(grid_move(5, 10, 4, Key::Down), Some(9));
        // The row below is shorter: the last tile
        assert_eq!(grid_move(7, 10, 4, Key::Down), Some(9));
        assert_eq!(grid_move(9, 10, 4, Key::Down), Some(9));
        assert_eq!(grid_move(9, 10, 4, Key::Right), Some(9));
    }
}
