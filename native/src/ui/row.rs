//! A horizontal row of tiles (src/dr/ui/row.ts): items fetched when the row first comes near the screen, focus
//! wrapping around like a carousel, the strip scrolled so the focused tile has the one before it in view (a tile
//! always starts at the margin; at the end the row stops once the last tile is in), tiles scrolled past the left
//! margin fade out. Images are asked for the tiles in view and fetched ahead for the next screenful.

use super::anim::Anim;
use super::gfx::white;
use super::theme::*;
use super::tile::{draw_tile_f, tile_width};
use super::view::Ctx;
use crate::api::catalog::{self, Item, Row, with_more};
use crate::jobs::Pending;
use std::time::{Duration, Instant};

const SCROLL: Duration = Duration::from_millis(250);
const LIFT: Duration = Duration::from_millis(200);
/// A failed row is fetched again after this long (on a key press on the page)
const RETRY: Duration = Duration::from_secs(30);

pub struct RowView {
    pub data: Row,
    pub items: Vec<Item>,
    pub loaded: bool,
    loading: Pending<(Row, Vec<Item>)>,
    /// The items fetched again (the user's lists after watching), shown when they differ
    refreshing: Pending<(Row, Vec<Item>)>,
    /// The tiles changed under the strip: scroll to the focus at the next draw
    rescroll: bool,
    pub failed_at: Option<Instant>,
    /// Drawn from the tiles stored at the last start: the page fetches them again (`PageView::freshen`)
    pub stale: bool,
    focus: usize,
    active: bool,
    /// Tiles' left edges and widths from the strip's start (measured once: pills are as wide as their text)
    lefts: Vec<i32>,
    widths: Vec<i32>,
    offset: Anim,
    lift: Anim,
}

impl RowView {
    pub fn new(data: Row) -> RowView {
        let mut row = RowView {
            items: Vec::new(),
            loaded: false,
            loading: Pending::none(),
            refreshing: Pending::none(),
            rescroll: false,
            failed_at: None,
            stale: false,
            focus: 0,
            active: false,
            lefts: Vec::new(),
            widths: Vec::new(),
            offset: Anim::new(0.0),
            lift: Anim::new(0.0),
            data,
        };
        if !row.data.items.is_empty() {
            let items = with_more(&row.data, row.data.items.clone());
            row.take(items);
        }
        row
    }

    /// A row drawn at once with the tiles it had at the last start (page.ts `keptFor`); empty: hidden until DR says
    /// otherwise
    pub fn kept(data: Row, items: Vec<Item>) -> RowView {
        let mut row = RowView::new(data);
        let items = with_more(&row.data, items);
        row.take(items);
        row.stale = true;
        row
    }

    fn take(&mut self, items: Vec<Item>) {
        self.items = items;
        self.lefts.clear();
        self.widths.clear();
        self.focus = 0;
        self.offset.jump(0.0);
        self.loaded = true;
    }

    /// Fetched and found empty (or failed): the page collapses it
    pub fn empty(&self) -> bool {
        (self.loaded && self.items.is_empty()) || (self.failed_at.is_some() && !self.loaded)
    }

    pub fn focused(&self) -> Option<&Item> {
        self.items.get(self.focus)
    }

    /// Start fetching the items (once; again after a failure once RETRY has passed)
    pub fn load(&mut self, ctx: &mut Ctx) {
        if self.loaded || self.loading.waiting() || self.failed_at.is_some_and(|t| t.elapsed() < RETRY) {
            return;
        }
        let row = self.data.clone();
        self.loading = ctx.jobs.run(move |net| catalog::get_row_items(net, row));
    }

    /// Fetch the items again and show them if they changed (row.ts `refresh`: the user's own lists after
    /// watching); a row not loaded yet loads as usual
    pub fn refresh(&mut self, ctx: &mut Ctx) {
        if !self.loaded || self.loading.waiting() || self.refreshing.waiting() {
            return;
        }
        self.stale = false;
        let row = self.data.clone();
        self.refreshing = ctx.jobs.run(move |net| catalog::get_row_items(net, row));
    }

    /// Back to not loaded, to be loaded again (a row that emptied and was hidden, when something new is watched);
    /// false while it loads
    pub fn reset(&mut self) -> bool {
        if self.loading.waiting() {
            return false;
        }
        self.items.clear();
        self.lefts.clear();
        self.widths.clear();
        self.focus = 0;
        self.offset.jump(0.0);
        self.loaded = false;
        self.failed_at = None;
        self.refreshing = Pending::none();
        true
    }

    /// Show the refetched items if they differ, the focus kept on the same title when it is still there
    fn put(&mut self, items: Vec<Item>) -> bool {
        let same = items.len() == self.items.len() && items.iter().zip(&self.items).all(|(a, b)| a.id == b.id && a.progress == b.progress);
        if same {
            return false;
        }
        let kept = self.focused().map(|i| i.id.clone()).and_then(|id| items.iter().position(|i| i.id == id));
        let at = kept.unwrap_or_else(|| self.focus.min(items.len().saturating_sub(1)));
        self.take(items);
        self.focus = at;
        self.rescroll = at > 0;
        true
    }

    /// Take title `id`'s tile out (it left the user's list), the focus on the same tile (or the same place when
    /// it was this one); false: not here. When only "Se alle" is left it goes too, and the row is empty.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(i) = self.items.iter().position(|it| it.id == id && it.list.is_none()) else { return false };
        self.items.remove(i);
        if self.items.len() == 1 && self.items[0].list.is_some() {
            self.items.clear();
        }
        let focus = if self.focus > i { self.focus - 1 } else { self.focus };
        self.focus = focus.min(self.items.len().saturating_sub(1));
        self.lefts.clear();
        self.widths.clear();
        self.rescroll = true;
        true
    }

    /// Put `item`'s tile in at `index` (it joined the user's list), before a "Se alle" tile, the focus on the same
    /// tile; false: there already, or not loaded yet (it then loads the list afresh)
    pub fn insert(&mut self, item: Item, index: usize) -> bool {
        if !self.loaded {
            return false;
        }
        let mut end = self.items.len();
        for (k, it) in self.items.iter().enumerate() {
            if it.list.is_some() {
                end = k;
            } else if it.id == item.id {
                return false;
            }
        }
        let at = index.min(end);
        self.items.insert(at, item);
        if self.items.len() > 1 && self.focus >= at {
            self.focus += 1;
        }
        self.focus = self.focus.min(self.items.len() - 1);
        self.lefts.clear();
        self.widths.clear();
        self.rescroll = true;
        true
    }

    /// Poll the fetch; true when the row changed (loaded or failed)
    pub fn update(&mut self, ctx: &mut Ctx) -> bool {
        if let Some(Ok((row, items))) = self.refreshing.poll() {
            self.data = row;
            let items = with_more(&self.data, items);
            if self.put(items) {
                ctx.animate(Duration::from_millis(300));
                return true;
            }
        }
        match self.loading.poll() {
            Some(Ok((row, items))) => {
                self.data = row;
                let items = with_more(&self.data, items);
                self.take(items);
                self.failed_at = None;
                ctx.animate(Duration::from_millis(300));
                true
            }
            Some(Err(e)) => {
                crate::log(&format!("row {} ({}): {e}", self.data.id, self.data.title));
                self.failed_at = Some(Instant::now());
                true
            }
            None => false,
        }
    }

    /// Focus tile `index` at once, the strip scrolled to it without animation (a season's row starts at its episode)
    pub fn set_focus(&mut self, ctx: &mut Ctx, index: usize) {
        if index < self.items.len() {
            self.focus = index;
            self.measure(ctx);
            self.offset.jump(self.scroll_for(index) as f32);
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if active != self.active {
            self.active = active;
            self.lift.jump(0.0);
            if active {
                self.lift.set(1.0, LIFT);
            }
        }
    }

    /// Move focus by delta, wrapping around at the ends
    pub fn move_by(&mut self, ctx: &mut Ctx, delta: i32) -> bool {
        let n = self.items.len() as i32;
        if n < 2 {
            return false;
        }
        self.focus = (self.focus as i32 + delta).rem_euclid(n) as usize;
        self.measure(ctx);
        self.offset.set(self.scroll_for(self.focus) as f32, SCROLL);
        self.lift.jump(0.0);
        self.lift.set(1.0, LIFT);
        ctx.animate(SCROLL + Duration::from_millis(50));
        true
    }

    fn measure(&mut self, ctx: &mut Ctx) {
        if self.lefts.len() == self.items.len() {
            return;
        }
        self.lefts.clear();
        self.widths.clear();
        let mut x = 0;
        for i in 0..self.items.len() {
            let w = tile_width(ctx, &self.items[i], self.data.kind);
            self.lefts.push(x);
            self.widths.push(w);
            x += w + GAP;
        }
    }

    /// The strip's scroll that keeps tile `focus` in view with the one before it
    fn scroll_for(&self, focus: usize) -> i32 {
        scroll_for(&self.lefts, &self.widths, focus)
    }

    /// Ask for the images of the tiles in view (draw does that) and those a screen further on
    pub fn prefetch(&mut self, ctx: &mut Ctx) {
        if self.data.kind == crate::api::catalog::RowKind::Text {
            return;
        }
        self.measure(ctx);
        let off = self.offset.target() as i32;
        for (i, item) in self.items.iter().enumerate() {
            if self.lefts[i] + self.widths[i] >= off && self.lefts[i] < off + 2 * W {
                ctx.images.prefetch(&tile_image(item, self.data.kind));
            }
        }
    }

    /// Draw at y (the top of the row's heading); focused: the page's focus is on this row
    pub fn draw(&mut self, ctx: &mut Ctx, y: i32) {
        self.measure(ctx);
        if self.rescroll {
            self.rescroll = false;
            if !self.items.is_empty() {
                self.offset.jump(self.scroll_for(self.focus) as f32);
            }
        }
        let size = tile_size(self.data.kind);
        if !self.data.title.is_empty() {
            let c = if self.active { white(1.0) } else { white(0.75) };
            let title = self.data.title.clone();
            ctx.gfx.text_in(F_ROW, &title, PAD, y, 42, c);
        }
        if self.offset.moving() || self.lift.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let off = self.offset.value();
        let lift = self.lift.value();
        let top = y + size.head;
        let mut focused_at = None;
        for i in 0..self.items.len() {
            let left = self.lefts[i] as f32;
            let x = PAD as f32 + left - off;
            if x > W as f32 || x + (self.widths[i] as f32) < 0.0 {
                continue;
            }
            // Past the left margin: fades out over half a tile
            let alpha = if left >= off - 1.0 { 1.0 } else { (1.0 - (off - left) / (self.widths[i] as f32 * 0.5)).max(0.0) };
            if self.active && i == self.focus {
                focused_at = Some((x, alpha));
                continue;
            }
            let item = self.items[i].clone();
            // At its sub-pixel scroll position (SDL3; SDL2 cuts it to whole pixels as before)
            draw_tile_f(ctx, &item, self.data.kind, x, top as f32, 0.0, alpha);
        }
        // The focused tile last: it lifts over its neighbours
        if let Some((x, alpha)) = focused_at {
            let item = self.items[self.focus].clone();
            draw_tile_f(ctx, &item, self.data.kind, x, top as f32, lift, alpha);
        }
        if !self.loaded && self.items.is_empty() {
            // Not fetched yet: placeholders where the tiles will be
            let mut x = PAD;
            while x < W {
                ctx.gfx.round_fill(super::gfx::rect(x, top, size.w, size.h), TILE_RADIUS, TILE_BG);
                x += size.w + GAP;
            }
        }
    }
}

/// The strip's scroll for focus: the tile before the focused one starts at the margin, but the strip stops once
/// its last tile is in (row.ts scroll())
pub fn scroll_for(lefts: &[i32], widths: &[i32], focus: usize) -> i32 {
    if lefts.is_empty() {
        return 0;
    }
    let room = W - 2 * PAD;
    let max = lefts[lefts.len() - 1] + widths[widths.len() - 1] - lefts[0] - room;
    let mut first = focus.saturating_sub(1);
    while first > 0 && lefts[first - 1] - lefts[0] >= max {
        first -= 1;
    }
    lefts[first] - lefts[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_of(ids: &[&str], size: usize) -> RowView {
        let items = ids.iter().map(|id| Item { id: id.to_string(), kind: "program".into(), ..Default::default() }).collect();
        RowView::new(Row { id: "Bookmarks".into(), items, size, ..Default::default() })
    }

    fn ids(r: &RowView) -> Vec<&str> {
        r.items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn a_title_leaving_the_list_takes_its_tile_and_the_focus_stays_put() {
        let mut r = row_of(&["a", "b", "c", "d"], 0);
        r.focus = 2;
        assert!(r.remove("b"));
        assert_eq!((ids(&r), r.focus), (vec!["a", "c", "d"], 1));
        // The focused one itself: the same place (the next tile)
        assert!(r.remove("c"));
        assert_eq!((ids(&r), r.focus), (vec!["a", "d"], 1));
        assert!(r.remove("d"));
        assert_eq!((ids(&r), r.focus), (vec!["a"], 0));
        assert!(!r.remove("zz"));
        assert!(r.remove("a") && r.empty());
    }

    #[test]
    fn only_se_alle_left_empties_the_row() {
        let mut r = row_of(&["a", "b"], 30);
        assert_eq!(r.items.len(), 3);
        assert!(r.remove("a") && r.remove("b"));
        assert!(r.items.is_empty() && r.empty());
        // The "Se alle" tile itself is never removed by id
        let mut r = row_of(&["a"], 30);
        assert!(!r.remove("more-Bookmarks") || r.items.len() == 1);
    }

    #[test]
    fn a_title_joining_the_list_goes_in_before_se_alle() {
        let mut r = row_of(&["a", "b"], 30);
        r.focus = 1;
        let new = Item { id: "n".into(), kind: "show".into(), ..Default::default() };
        assert!(r.insert(new.clone(), 0));
        assert_eq!((ids(&r), r.focus), (vec!["n", "a", "b", "more-Bookmarks"], 2));
        // There already: no
        assert!(!r.insert(new.clone(), 1));
        // Past the end: before "Se alle"
        let x = Item { id: "x".into(), ..new.clone() };
        assert!(r.insert(x, 99));
        assert_eq!(ids(&r), ["n", "a", "b", "x", "more-Bookmarks"]);
        // Not loaded: it loads the list afresh instead
        let mut unloaded = RowView::new(Row { id: "Bookmarks".into(), next: "/x".into(), ..Default::default() });
        assert!(!unloaded.insert(new, 0));
        // An emptied row takes a title again
        let mut e = row_of(&["a"], 0);
        e.remove("a");
        assert!(e.insert(Item { id: "q".into(), ..Default::default() }, 0) && !e.empty());
    }

    #[test]
    fn refetched_items_replace_the_tiles_only_when_they_differ() {
        let mut r = row_of(&["a", "b", "c"], 0);
        r.focus = 1;
        let same: Vec<Item> = r.items.clone();
        assert!(!r.put(same));
        let mut moved = r.items.clone();
        moved.rotate_right(1);
        moved[1].progress = 0.4;
        assert!(r.put(moved));
        // Focus follows the title ("b" is at index 2 now)
        assert_eq!((r.focus, r.items[r.focus].id.as_str()), (2, "b"));
        // Gone: the same place, held to the end
        assert!(r.put(vec![Item { id: "z".into(), ..Default::default() }]));
        assert_eq!(r.focus, 0);
        // Reset: back to unloaded
        assert!(r.reset() && !r.loaded && r.items.is_empty() && !r.empty());
    }

    #[test]
    fn scrolls_like_the_web_row() {
        // 10 landscape tiles: 384 wide, 420 apart; the room is 1752 (four and a bit tiles)
        let lefts: Vec<i32> = (0..10).map(|i| i * 420).collect();
        let widths = vec![384; 10];
        assert_eq!(scroll_for(&lefts, &widths, 0), 0);
        assert_eq!(scroll_for(&lefts, &widths, 1), 0);
        assert_eq!(scroll_for(&lefts, &widths, 2), 420);
        assert_eq!(scroll_for(&lefts, &widths, 5), 1680);
        // The end: the last tile's right edge (4164) minus the room (1752) = 2412; stops at the first tile left
        // of the one that reaches it
        assert_eq!(scroll_for(&lefts, &widths, 9), 2520);
        // A short row never scrolls
        assert_eq!(scroll_for(&lefts[..3], &widths[..3], 2), 0);
    }
}
