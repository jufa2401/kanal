//! A catalogue page (src/dr/views/page.ts): Forside, and any page by its path (a link's page). DR's hero row is
//! the top banner, a carousel that moves on by itself while it is on screen (cross-fading to the next image once
//! it has loaded); rows below load as they come near the screen. The focused row's top lands at SCROLL_TOP while
//! the menu slides away; at the top the page rests.
//!
//! Preview clip: once the focus has rested on the banner, a banner with DR's short clip plays it muted and looping in
//! place of its picture (`views/clip.rs`; Indstillinger › Forhåndsvisninger); the carousel waits while it plays.

use crate::api::catalog::{self, Item, Page, RowKind, Source, UserList};
use crate::api::kept::{self, KEEP_MS, KEEP_ROWS, Kept, same_ids};
use crate::jobs::{Pending, ask_due};
use crate::ui::anim::Anim;
use crate::ui::gfx::{black, rect, rgba, scaled, white};
use crate::ui::row::RowView;
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::session::{self, ListChange};
use crate::views::clip::Clip;
use crate::views::holdpanel::{OpenWith, hold_key};
use crate::views::personal::ListActions;
use std::time::{Duration, Instant};

const HERO_ADVANCE: Duration = Duration::from_secs(6);
const HERO_FADE: Duration = Duration::from_millis(500);
const PAGE_SCROLL: Duration = Duration::from_millis(300);
/// Rows starting within this far below the screen fetch their items; images a screen ahead
const LOAD_AHEAD: i32 = 2 * H;
const IMAGE_AHEAD: i32 = H;

/// The status line of a screen whose content loads or failed (src/ui/status.ts)
#[derive(Default)]
pub struct LoadStatus {
    pub text: String,
    pub failed: bool,
}

impl LoadStatus {
    pub fn loading() -> LoadStatus {
        LoadStatus { text: "Henter …".into(), failed: false }
    }

    pub fn draw(&self, ctx: &mut Ctx, y: i32) {
        if self.text.is_empty() {
            return;
        }
        ctx.gfx.text(F_STATUS, &self.text, PAD, y, white(0.6));
        if self.failed {
            ctx.gfx.text(F_HINT, "Tryk OK for at prøve igen", PAD, y + 48, white(0.45));
        }
    }
}

struct Hero {
    items: Vec<Item>,
    index: usize,
    /// The image shown, and the one it fades from
    shown: Option<usize>,
    from: Option<usize>,
    fade: Anim,
    next_at: Instant,
    active: bool,
    /// The shown item's title and text broken into lines (measured once per item)
    lines: Option<(usize, Vec<String>, Vec<String>)>,
    /// Fresh banners from DR, swapped in at the next move (which changes the banner anyway)
    renewed: Option<Vec<Item>>,
}

impl Hero {
    fn new(items: Vec<Item>) -> Hero {
        Hero { items, index: 0, shown: None, from: None, fade: Anim::new(1.0), next_at: Instant::now() + HERO_ADVANCE, active: false, lines: None, renewed: None }
    }

    fn url(&self, i: usize) -> String {
        let n = self.items.len();
        banner_image(&self.items[(i + n) % n])
    }

    /// Fresh banners from DR replace the stored ones from the next move on
    fn renew(&mut self, items: Vec<Item>) {
        self.renewed = (!items.is_empty() && !same_ids(&items, &self.items)).then_some(items);
    }

    fn move_by(&mut self, delta: i32) -> bool {
        if let Some(items) = self.renewed.take() {
            self.index = self.index.min(items.len() - 1);
            self.items = items;
            self.lines = None;
        }
        let n = self.items.len() as i32;
        if n < 2 {
            return false;
        }
        self.index = (self.index as i32 + delta).rem_euclid(n) as usize;
        // After a move by hand the next automatic one waits a full interval
        self.next_at = Instant::now() + HERO_ADVANCE;
        true
    }

    /// The next banner is due (a single one has nowhere to move to: without this every frame tried, and asked for more
    /// frames, for as long as it was on screen)
    fn move_due(&self, now: Instant) -> bool {
        now >= self.next_at && (self.items.len() > 1 || self.renewed.is_some())
    }

    /// Moves on by itself while on screen, once the next image is here
    fn autoplay(&mut self, ctx: &mut Ctx) {
        if self.move_due(Instant::now()) {
            let next = self.url(self.index + 1);
            if ctx.images.get(&next).is_some() {
                self.move_by(1);
                ctx.animate(HERO_FADE + Duration::from_millis(100));
            } else {
                ctx.images.prefetch(&next);
                self.next_at = Instant::now() + Duration::from_secs(1);
            }
        }
    }

    /// The clip of the banner shown, when Forhåndsvisninger is on
    fn clip(&self) -> Option<String> {
        kanal_core::clip::of(&self.items[self.index], session::settings().previews()).map(str::to_string)
    }

    fn draw(&mut self, ctx: &mut Ctx, y: i32, clip: &Clip) {
        let img = rect(0, y, HERO_IMG_W, HERO_IMG_H);
        // A preview clip under the picture: the picture fades out over it
        clip.punch(ctx, img);
        let over = clip.alpha();
        // The wanted image fades in over the shown one once it is here
        let want = self.url(self.index);
        if self.shown != Some(self.index) && ctx.images.get(&want).is_some() {
            self.from = self.shown;
            self.shown = Some(self.index);
            self.fade.jump(0.0);
            self.fade.set(1.0, HERO_FADE);
        }
        if self.fade.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        if let (Some(from), true) = (self.from, self.fade.moving())
            && let Some((tex, _)) = ctx.images.get(&self.url(from)) {
                ctx.gfx.image(tex, img, over);
            }
        if let Some(i) = self.shown
            && let Some((tex, _)) = ctx.images.get(&self.url(i)) {
                ctx.gfx.image(tex, img, self.fade.value() * over);
            }
        // Next and previous ahead, so moving rarely waits
        if self.shown == Some(self.index) && !self.fade.moving() {
            ctx.images.prefetch(&self.url(self.index + 1));
            ctx.images.prefetch(&self.url(self.index + self.items.len() - 1));
        }
        // Shades: the menu's top, the rows' bottom, the text's left
        let black_c = rgba(0, 0, 0, 255);
        ctx.gfx.gradient_v(rect(0, y, W, 165), black_c, 0.55, 0.0);
        ctx.gfx.gradient_v(rect(0, y + 405, W, 435), black_c, 0.0, 1.0);
        ctx.gfx.gradient_h(rect(0, y, 1190, H), black_c, 0.7, 0.0);
        // Text anchored at the bottom: long texts grow upwards, never into the rows
        let item = self.items[self.index].clone();
        if self.lines.as_ref().map(|l| l.0) != Some(self.index) {
            let title = ctx.gfx.wrap(F_HERO_TITLE, &item.title, 900, 2);
            let text = ctx.gfx.wrap(F_HERO_TEXT, &item.description, 900, 3);
            self.lines = Some((self.index, title, text));
        }
        let (_, title, text) = self.lines.clone().unwrap_or_default();
        let bottom = y + HERO_H - 66;
        let button_y = bottom - 72;
        // From the button up: text (18 below the line above it), subtitle (15 below the title), title
        let mut cur = button_y - 33;
        let text_y = cur - text.len() as i32 * 40;
        if !text.is_empty() {
            cur = text_y - 18;
        }
        let sub_y = cur - 32;
        if !item.subtitle.is_empty() {
            cur = sub_y - 15;
        }
        let title_y = cur - title.len() as i32 * 78;
        for (k, line) in title.iter().enumerate() {
            ctx.gfx.text_in(F_HERO_TITLE, line, PAD, title_y + k as i32 * 78, 78, white(1.0));
        }
        if !item.subtitle.is_empty() {
            let sub = ctx.gfx.fit(F_HERO_SUB, &item.subtitle, 900);
            ctx.gfx.text_in(F_HERO_SUB, &sub, PAD, sub_y, 32, white(0.6));
        }
        for (k, line) in text.iter().enumerate() {
            ctx.gfx.text_in(F_HERO_TEXT, line, PAD, text_y + k as i32 * 40, 40, white(0.8));
        }
        let label = "Afspil";
        let bw = ctx.gfx.measure(F_BUTTON, label) + 90;
        let b = scaled(rect(PAD, button_y, bw, 72), if self.active { 1.08 } else { 1.0 });
        let (bg, fg) = if self.active { (white(1.0), rgba(0, 0, 0, 255)) } else { (white(0.16), white(1.0)) };
        ctx.gfx.round_fill(b, 18, bg);
        let lw = ctx.gfx.measure(F_BUTTON, label);
        ctx.gfx.text_in(F_BUTTON, label, b.x + (b.w - lw) / 2, b.y, b.h, fg);
        // Page dots, centred under the banner
        let n = self.items.len() as i32;
        let step = 22;
        let mut x = (W - n * step) / 2 + 6;
        for i in 0..n {
            let c = if i as usize == self.index { if self.active { white(1.0) } else { white(0.75) } } else { white(0.3) };
            ctx.gfx.round_fill(rect(x, y + HERO_H - 24 - 10, 10, 10), 5, c);
            x += step;
        }
    }
}

pub struct PageView {
    path: String,
    title: String,
    pending: Pending<Page>,
    /// When DR did not give the page: it is asked for again after a while (`ask_due`), also behind the page kept from the
    /// last start
    failed_at: Option<Instant>,
    status: LoadStatus,
    hero: Option<Hero>,
    rows: Vec<RowView>,
    /// -1 = the banner, 0.. = rows
    focus: i32,
    has_focus: bool,
    shown: bool,
    offset: Anim,
    /// LIST and 0 on tiles of the user's lists
    actions: ListActions,
    /// The store key the page is kept under for the next start (Forside), and the page stored at the last start until
    /// DR's page is drawn
    keep: Option<&'static str>,
    last_start: Option<Kept>,
    /// DR's page as drawn (what is stored), and a page with other rows waiting to be built once this one is hidden
    page: Option<Page>,
    fresh: Option<Page>,
    /// When the page was last stored or changed, and what it looked like then (the idle time before it is stored)
    keep_at: Option<Instant>,
    sig: usize,
    /// The banner's preview clip
    clip: Clip,
}

impl PageView {
    /// title: a pushed page's heading (a link's title); Forside has none
    pub fn new(path: &str, title: &str) -> PageView {
        PageView {
            path: path.to_string(),
            title: title.to_string(),
            pending: Pending::none(),
            failed_at: None,
            status: LoadStatus::loading(),
            hero: None,
            rows: Vec::new(),
            focus: 0,
            has_focus: true,
            shown: false,
            offset: Anim::new(0.0),
            actions: ListActions::default(),
            keep: None,
            last_start: None,
            page: None,
            fresh: None,
            keep_at: None,
            sig: 0,
            clip: Clip::default(),
        }
    }

    /// The page is stored under `key` for the next start, which draws it at once (page.ts `keep`)
    pub fn keeping(mut self, key: &'static str) -> PageView {
        self.keep = Some(key);
        self.last_start = crate::session::store().load_value(key).as_ref().and_then(Kept::from_json).filter(|k| k.who == kept::who() && !k.page.rows.is_empty());
        self
    }

    fn load(&mut self, ctx: &mut Ctx) {
        let path = self.path.clone();
        self.failed_at = None;
        if self.page.is_none() {
            self.status = LoadStatus::loading();
        }
        self.pending = ctx.jobs.run(move |net| catalog::get_page(net, &path));
    }

    /// `kept`: each row's tiles stored at the last start (None for a row without), drawn at once
    fn render(&mut self, page: Page, kept: Option<Vec<Option<Vec<Item>>>>) {
        self.status = LoadStatus::default();
        self.page = Some(page.clone());
        let mut rows = page.rows.into_iter().enumerate().peekable();
        if let Some((_, first)) = rows.peek()
            && first.kind == RowKind::Hero && !first.items.is_empty() {
                self.hero = Some(Hero::new(rows.next().unwrap().1.items));
            }
        self.rows = rows
            .map(|(i, row)| match kept.as_ref().and_then(|k| k.get(i).cloned().flatten()) {
                Some(items) => RowView::kept(row, items),
                None => RowView::new(row),
            })
            .collect();
        self.focus = self.first_focus();
        if self.rows.is_empty() && self.hero.is_none() {
            self.status.text = "Siden er tom.".into();
        }
        self.layout();
        self.keep_soon();
    }

    /// Draws the page stored at the last start while DR's is not here yet (or failed)
    fn draw_kept(&mut self) {
        if let Some(k) = self.last_start.take().filter(|_| self.page.is_none()) {
            crate::log(&format!("page {}: the page kept from the last start", self.path));
            let items = k.items.clone();
            self.render(k.page, Some(items));
        }
    }

    /// DR's page replaces the stored one. Same rows (ids and kinds): the rows drawn from stored tiles fetch them again,
    /// the banner changes at its next move. Different rows: the page is rebuilt once it is hidden (never in front of the
    /// user), keeping the focus on the same row if it is still there
    fn freshen(&mut self, ctx: &mut Ctx, page: Page) {
        let Some(had) = &self.page else { return };
        if !kept::same_rows(had, &page) {
            self.fresh = Some(page);
            if !self.shown {
                self.rebuild();
            }
            return;
        }
        let start = usize::from(self.hero.is_some());
        if let Some(h) = &mut self.hero {
            h.renew(page.rows[0].items.clone());
        }
        for (i, r) in self.rows.iter_mut().enumerate() {
            r.data = page.rows[i + start].clone();
            if r.stale {
                r.refresh(ctx);
            }
        }
        self.page = Some(page);
    }

    fn rebuild(&mut self) {
        let Some(page) = self.fresh.take() else { return };
        let at = self.rows.get(self.focus.max(0) as usize).filter(|_| self.focus >= 0).map(|r| r.data.id.clone());
        self.hero = None;
        self.rows.clear();
        self.page = None;
        self.render(page, None);
        if let Some(i) = at.and_then(|id| self.rows.iter().position(|r| r.data.id == id)) {
            self.focus = i as i32;
            self.layout();
        }
    }

    /// Stores the page for the next start once it has been idle for KEEP_MS
    fn keep_soon(&mut self) {
        if self.keep.is_some() {
            self.keep_at = Some(Instant::now() + Duration::from_millis(KEEP_MS));
        }
    }

    fn keep_now(&mut self) {
        let (Some(key), Some(page), None) = (self.keep, &self.page, &self.fresh) else { return };
        let start = usize::from(self.hero.is_some());
        let items = (0..page.rows.len())
            .map(|i| {
                let row = i.checked_sub(start).and_then(|j| self.rows.get(j));
                row.filter(|r| i < KEEP_ROWS && r.loaded).map(|r| r.items.iter().filter(|it| it.list.is_none()).cloned().collect())
            })
            .collect();
        let kept = Kept { who: kept::who(), page: page.clone(), items };
        crate::session::store().save(key, &kept.to_json());
    }

    fn first_focus(&self) -> i32 {
        if self.hero.is_some() { -1 } else { 0 }
    }

    fn top(&self) -> i32 {
        if self.hero.is_some() { 0 } else { MENU }
    }

    /// Move to the next row that has (or may still get) items
    fn move_row(&mut self, delta: i32) -> bool {
        let mut i = self.focus + delta;
        while i >= 0 && (i as usize) < self.rows.len() && self.rows[i as usize].empty() {
            i += delta;
        }
        if i < self.first_focus() || i >= self.rows.len() as i32 {
            return false;
        }
        self.focus = i;
        self.layout();
        true
    }

    /// The scroll for the focus: at the top the page rests; further down the focused row's top lands at
    /// SCROLL_TOP; and marks the active row
    fn layout(&mut self) {
        let mut offset = 0;
        if self.menu_hidden() {
            offset = if self.hero.is_some() { HERO_H } else { 0 } - SCROLL_TOP;
            for row in self.rows.iter().take(self.focus.max(0) as usize) {
                if !row.empty() {
                    offset += row_pitch(row.data.kind);
                }
            }
        }
        self.offset.set(offset as f32, PAGE_SCROLL);
        self.mark();
    }

    fn mark(&mut self) {
        let (focus, has) = (self.focus, self.has_focus);
        for (i, r) in self.rows.iter_mut().enumerate() {
            r.set_active(has && focus == i as i32);
        }
        if let Some(h) = &mut self.hero {
            h.active = has && focus == -1;
        }
    }

    /// A collapsed row: focus leaves it if it was there, the rows below move up
    fn relayout(&mut self) {
        if self.focus >= 0 && self.rows.get(self.focus as usize).is_some_and(|r| r.empty()) && (self.move_row(1) || self.move_row(-1)) {
            return;
        }
        self.layout();
    }

    /// The user's list the focused tile is in (Se videre, Min liste), if any
    fn focused_list(&self) -> Option<UserList> {
        self.rows.get(self.focus.max(0) as usize).filter(|_| self.focus >= 0).and_then(|r| r.data.list)
    }

    fn focused_item(&self) -> Option<Item> {
        if self.focus == -1 {
            self.hero.as_ref().map(|h| h.items[h.index].clone())
        } else {
            self.rows.get(self.focus as usize).and_then(|r| r.focused().cloned())
        }
    }
}

impl View for PageView {
    fn show(&mut self, ctx: &mut Ctx) {
        self.shown = true;
        ctx.act(Action::Prefetch(self.focused_item(), self.focused_list()));
        if !self.pending.waiting() && self.rows.is_empty() && self.hero.is_none() && !self.status.failed {
            self.load(ctx);
            // The page of the last start at once; DR's replaces it when it comes
            self.draw_kept();
        }
        if let Some(h) = &mut self.hero {
            h.next_at = Instant::now() + HERO_ADVANCE;
        }
    }

    fn hide(&mut self, ctx: &mut Ctx) {
        self.shown = false;
        self.clip.leave(ctx);
        // A page with other rows than the stored one is built now that nobody sees it
        self.rebuild();
    }

    fn update(&mut self, ctx: &mut Ctx) {
        self.actions.update(ctx);
        match self.pending.poll() {
            Some(Ok(mut page)) => {
                crate::log(&format!("page {}: {} rows", self.path, page.rows.len()));
                if self.page.is_some() {
                    self.freshen(ctx, page);
                } else {
                    let items = self.last_start.take().map(|k| kept::kept_for(&mut page, &k));
                    self.render(page, items);
                }
                ctx.animate(Duration::from_millis(300));
            }
            Some(Err(e)) => {
                crate::log(&format!("page {}: {e}", self.path));
                self.failed_at = Some(ctx.now);
                if self.page.is_none() {
                    if self.last_start.is_some() {
                        self.draw_kept();
                    } else {
                        self.status = LoadStatus { text: "Kunne ikke hente siden.".into(), failed: true };
                    }
                }
                ctx.animate(Duration::from_millis(100));
            }
            None => {}
        }
        if self.failed_at.is_some() && ask_due(self.failed_at, self.pending.waiting(), ctx.now) {
            self.load(ctx);
        }
        let mut changed = false;
        for r in &mut self.rows {
            // (A row that collapsed, or one that was empty at the last start and now has tiles)
            changed |= r.update(ctx);
        }
        if changed {
            self.relayout();
        }
        if self.keep.is_some() {
            // Stored once the page has been idle: what is loaded changed
            let sig: usize = self.rows.iter().take(KEEP_ROWS).map(|r| usize::from(r.loaded) + r.items.len()).sum();
            if sig != self.sig {
                self.sig = sig;
                self.keep_soon();
            }
            if self.keep_at.is_some_and(|at| Instant::now() >= at) {
                self.keep_at = None;
                self.keep_now();
            }
        }
        // Rows near the screen fetch their items
        let offset = self.offset.target() as i32;
        let mut y = self.top() + if self.hero.is_some() { HERO_H } else { 0 } - offset;
        for i in 0..self.rows.len() {
            if self.rows[i].empty() {
                continue;
            }
            if y < H + LOAD_AHEAD && i as i32 >= self.focus - 1 {
                self.rows[i].load(ctx);
            }
            y += row_pitch(self.rows[i].data.kind);
        }
        // The banner's clip once the focus rests on it (the carousel waits while one plays)
        let want = self.hero.as_ref().filter(|_| self.focus == -1).and_then(Hero::clip);
        let at = rect(0, -(self.offset.value() as i32), HERO_IMG_W, HERO_IMG_H);
        self.clip.update(ctx, want.as_deref(), self.shown && self.has_focus, at);
        if self.shown && self.focus == -1
            && let Some(h) = &mut self.hero {
                if self.clip.on() {
                    h.next_at = Instant::now() + HERO_ADVANCE;
                } else {
                    h.autoplay(ctx);
                }
            }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        if self.offset.moving() {
            ctx.animate(Duration::from_millis(30));
        }
        let offset = self.offset.value() as i32;
        if let Some(h) = &mut self.hero
            && offset < HERO_IMG_H {
                h.draw(ctx, -offset, &self.clip);
            }
        if !self.title.is_empty() && self.hero.is_none() {
            let t = self.title.clone();
            ctx.gfx.text(F_PAGE_TITLE, &t, PAD, 36 - offset, white(1.0));
        }
        let mut y = self.top() + if self.hero.is_some() { HERO_H } else { 0 } - offset;
        for i in 0..self.rows.len() {
            if self.rows[i].empty() {
                continue;
            }
            let pitch = row_pitch(self.rows[i].data.kind);
            if y + pitch > 0 && y < H {
                self.rows[i].draw(ctx, y);
            } else if (H..H + IMAGE_AHEAD).contains(&y) {
                self.rows[i].prefetch(ctx);
            }
            y += pitch;
        }
        // Rows scrolled up fade out under the top edge
        if offset > 0 {
            ctx.gfx.fill(rect(0, 0, W, 36), black(1.0));
            ctx.gfx.gradient_v(rect(0, 36, W, 24), rgba(0, 0, 0, 255), 1.0, 0.0);
        }
        let status_y = if self.title.is_empty() { 144 } else { 144 + 24 };
        self.status.draw(ctx, status_y);
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        let used = match key {
            Key::Up => self.move_row(-1),
            Key::Down => self.move_row(1),
            Key::Left | Key::Right => {
                let d = if key == Key::Left { -1 } else { 1 };
                if self.focus == -1 {
                    if let Some(h) = &mut self.hero {
                        h.move_by(d);
                        ctx.animate(Duration::from_millis(100));
                    }
                } else if let Some(r) = self.rows.get_mut(self.focus as usize) {
                    r.move_by(ctx, d);
                }
                true
            }
            Key::Ok => {
                if let Some(item) = self.focused_item() {
                    ctx.act(Action::OpenIn(item, self.focused_list()));
                }
                true
            }
            // 0 on a tile of Se videre / Min liste removes it (asks first)
            Key::Digit(0) => {
                let Some(row) = self.rows.get(self.focus.max(0) as usize).filter(|_| self.focus >= 0) else { return false };
                let (item, list) = (row.focused().cloned(), row.data.list);
                item.is_some_and(|it| self.actions.remove_key(ctx, &it, list))
            }
            Key::List => self.focused_item().is_some_and(|it| self.actions.list_key(ctx, &it)),
            // OK held on a tile of a row: its panel (the banner has none)
            Key::Hold => {
                let held = self.rows.get(self.focus.max(0) as usize).filter(|_| self.focus >= 0).map(|r| (r.focused().cloned(), r.data.list));
                held.is_some_and(|(item, list)| hold_key(ctx, item.as_ref(), list, OpenWith::Open))
            }
            _ => false,
        };
        // The focus moved: what the tile opens is fetched once it rests (page.ts `prefetchSoon`)
        if used && matches!(key, Key::Up | Key::Down | Key::Left | Key::Right) {
            ctx.act(Action::Prefetch(self.focused_item(), self.focused_list()));
        }
        used
    }

    /// One of the user's lists changed (here or elsewhere): the tile comes or goes in its rows, a row that empties
    /// is hidden and one that fills shows
    fn list_changed(&mut self, ctx: &mut Ctx, change: &ListChange) {
        let mut changed = false;
        for r in &mut self.rows {
            if r.data.list == Some(change.list) {
                changed |= if change.index < 0 { r.remove(&change.item.id) } else { r.insert(change.item.clone(), change.index as usize) };
            }
        }
        if changed {
            self.relayout();
            ctx.animate(Duration::from_millis(300));
        }
    }

    /// After watching: "Se videre" and "Se igen" are fetched again, shown or not (Min liste stays as it is). The
    /// tiles that changed are replaced in place; a row that had emptied is shown again until it turns out empty
    fn refresh_personal(&mut self, ctx: &mut Ctx) {
        let mut shown_again = false;
        for r in &mut self.rows {
            if r.data.source != Source::User || r.data.list == Some(UserList::Bookmarks) {
                continue;
            }
            if r.loaded && !r.items.is_empty() {
                r.refresh(ctx);
            } else if r.empty() && r.reset() {
                shown_again = true;
            }
        }
        if shown_again {
            self.relayout();
        }
    }

    fn at_top(&self) -> bool {
        self.focus == self.first_focus()
    }

    fn menu_hidden(&self) -> bool {
        !self.at_top()
    }

    fn set_focused(&mut self, focused: bool) {
        if focused != self.has_focus {
            self.has_focus = focused;
            self.mark();
        }
    }

    fn retry(&mut self, ctx: &mut Ctx) -> bool {
        if !self.status.failed {
            return false;
        }
        self.load(ctx);
        true
    }

    /// (Also behind the page kept from the last start, which OK does not reload: it opens the tile)
    fn network_back(&mut self, ctx: &mut Ctx) {
        if self.failed_at.is_some() {
            self.load(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_banner_has_nowhere_to_move_to() {
        let banner = |id: &str| Item { id: id.into(), ..Default::default() };
        let mut h = Hero::new(vec![banner("a")]);
        let late = h.next_at + HERO_ADVANCE;
        assert!(!h.move_due(late));
        // Unless DR has sent others meanwhile
        h.renew(vec![banner("b"), banner("c")]);
        assert!(h.move_due(late));
        let h = Hero::new(vec![banner("a"), banner("b")]);
        assert!(h.move_due(late) && !h.move_due(h.next_at - HERO_FADE));
    }
}
