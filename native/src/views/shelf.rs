//! The player's episodes shelf (design in docs/series-nav.md): the season's episodes as a row above the info bar, so the
//! user can get around the series without leaving the picture. Up from the bar raises it (the menu's "Alle afsnit" too);
//! the playing episode is focused and marked "Spiller nu", finished ones carry a check, part-watched ones their bar.
//! Up again reaches the season tabs (Left/Right pick a season, fetched once the focus rests), Down or Back closes,
//! OK plays the focused episode (the playing one: just closes).
//!
//! The player hands it the playing episode's own page (`set_page`): the series' seasons, the season and its episodes.

use crate::api::catalog::{self, Item, Page, Row, RowKind, Season};
use crate::jobs::Pending;
use crate::series::{self, SeasonPick};
use crate::ui::gfx::{black, rect, rgba};
use crate::ui::row::RowView;
use crate::ui::theme::*;
use crate::ui::view::{Ctx, Key};
use crate::ui::widgets::{SEASON_H, draw_season_tabs, measure_season_tabs};
use std::time::{Duration, Instant};

/// The row's top (its heading): its tiles and their titles end above the info bar's first line (y 763 without the
/// description, which the bar leaves out while the shelf is open)
pub const ROW_Y: i32 = 404;
/// The season tabs, above the row
pub const TABS_Y: i32 = ROW_Y - SEASON_H - 27;
/// The shade's top
const SHADE_Y: i32 = TABS_Y - 90;
/// Where the info bar's gradient starts with no description (osd::layout(0, false).top)
const BAR_TOP: i32 = 583;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Tabs,
    Tiles,
}

/// What a key did
#[derive(Debug, PartialEq)]
// Returned once per key press: boxing the item would touch every match
#[allow(clippy::large_enum_variant)]
pub enum ShelfKey {
    /// Handled here
    Used,
    /// Play this episode
    Play(Item),
    /// The shelf closed
    Closed,
    /// Not the shelf's (the player's: ▶/⏸, Blue ...)
    Unused,
}

/// Up/Down between the tabs and the tiles: Up from the tiles reaches the tabs when there are any, Down from the
/// tiles closes. Returns the new zone, or None for closing.
pub fn move_zone(zone: Zone, up: bool, has_tabs: bool) -> Option<Zone> {
    match (zone, up) {
        (Zone::Tiles, true) if has_tabs => Some(Zone::Tabs),
        (Zone::Tiles, true) => Some(Zone::Tiles),
        (Zone::Tiles, false) => None,
        (Zone::Tabs, true) => Some(Zone::Tabs),
        (Zone::Tabs, false) => Some(Zone::Tiles),
    }
}

pub struct Shelf {
    open: bool,
    zone: Zone,
    seasons: Vec<Season>,
    numbers: Vec<u32>,
    tabs: Vec<(i32, i32)>,
    /// The playing episode's season (index into `seasons`)
    playing_season: usize,
    pick: SeasonPick,
    pending: Pending<(usize, Page)>,
    row: Option<RowView>,
    /// The season shown in the row (index into `seasons`; 0 with none)
    shown: usize,
    playing: String,
    base: Instant,
}

impl Default for Shelf {
    fn default() -> Shelf {
        Shelf {
            open: false,
            zone: Zone::Tiles,
            seasons: Vec::new(),
            numbers: Vec::new(),
            tabs: Vec::new(),
            playing_season: 0,
            pick: SeasonPick::default(),
            pending: Pending::none(),
            row: None,
            shown: 0,
            playing: String::new(),
            base: Instant::now(),
        }
    }
}

impl Shelf {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// There is a season to show (more than the one episode playing)
    pub fn has_episodes(&self) -> bool {
        self.row.as_ref().is_some_and(|r| r.items.len() > 1) || self.seasons.len() > 1
    }

    /// The playing episode's page arrived: its series' seasons and its season's episodes
    pub fn set_page(&mut self, ctx: &mut Ctx, page: &Page, playing: &Item) {
        self.playing = playing.id.clone();
        self.seasons = if page.seasons.len() > 1 { page.seasons.clone() } else { Vec::new() };
        self.numbers = self.seasons.iter().map(|s| s.number).collect();
        self.tabs = measure_season_tabs(ctx.gfx, &self.numbers);
        self.playing_season = self.seasons.iter().position(|s| s.id == page.season_id).unwrap_or(0);
        self.pick = SeasonPick { index: self.playing_season, due: None };
        self.shown = self.playing_season;
        self.pending = Pending::none();
        self.show_episodes(ctx, page.episodes.clone());
    }

    /// Another episode of the same season plays: the marks move to it
    pub fn set_playing(&mut self, ctx: &mut Ctx, id: &str) {
        self.playing = id.to_string();
        if let Some(items) = self.row.as_ref().map(|r| r.items.clone()) {
            self.show_episodes(ctx, items);
        }
    }

    fn show_episodes(&mut self, ctx: &mut Ctx, mut items: Vec<Item>) {
        let at = items.iter().position(|e| e.id == self.playing);
        series::mark(&mut items, series::watched, at.map(|i| (i, series::BADGE_PLAYING)));
        // "8 afsnit  ·  5 set" (the tabs, when there are any, name the season)
        let title = series::season_line(None, series::count(&items, series::watched));
        let start = at.or_else(|| series::up_next(&items, series::watched, None).map(|p| p.index())).unwrap_or(0);
        let mut row = RowView::new(Row { id: "shelf".into(), title, kind: RowKind::Landscape, items, ..Default::default() });
        row.set_focus(ctx, start);
        row.set_active(self.open && self.zone == Zone::Tiles);
        self.row = Some(row);
    }

    /// Raises the shelf at the playing episode (its season, marks fresh from the resume store)
    pub fn open(&mut self, ctx: &mut Ctx) {
        self.open = true;
        self.zone = Zone::Tiles;
        if self.shown != self.playing_season && !self.seasons.is_empty() {
            // Last time it was left on another season: back to the playing one
            self.pick = SeasonPick { index: self.playing_season, due: Some(0) };
        } else {
            // (The tab may stand on a season that did not come)
            self.pick = SeasonPick { index: self.playing_season, due: None };
            if let Some(items) = self.row.as_ref().map(|r| r.items.clone()) {
                self.show_episodes(ctx, items);
            }
        }
        self.mark();
        ctx.animate(Duration::from_millis(300));
    }

    pub fn close(&mut self) {
        self.open = false;
        self.mark();
    }

    fn mark(&mut self) {
        let active = self.open && self.zone == Zone::Tiles;
        if let Some(r) = &mut self.row {
            r.set_active(active);
        }
    }

    fn now_ms(&self, ctx: &Ctx) -> u64 {
        ctx.now.saturating_duration_since(self.base).as_millis() as u64
    }

    /// Fetches the season picked on the tabs and shows it
    pub fn update(&mut self, ctx: &mut Ctx) {
        let now = self.now_ms(ctx);
        if let Some(i) = self.pick.poll(now)
            && let Some(s) = self.seasons.get(i) {
                let (path, k) = (s.path.clone(), i);
                self.pending = ctx.jobs.run(move |net| catalog::get_page(net, &path).map(|p| (k, p)));
            }
        match self.pending.poll() {
            Some(Ok((k, page))) if k == self.pick.index => {
                self.shown = k;
                self.show_episodes(ctx, page.episodes);
                self.mark();
                ctx.animate(Duration::from_millis(300));
            }
            Some(Err(e)) => {
                crate::log(&format!("shelf: season: {e}"));
                // (Closed, it opens on the playing season)
                if self.open {
                    self.pick.failed(now);
                }
            }
            _ => {}
        }
        if let Some(r) = &mut self.row {
            r.update(ctx);
        }
    }

    pub fn key(&mut self, ctx: &mut Ctx, key: Key) -> ShelfKey {
        if !self.open {
            return ShelfKey::Unused;
        }
        match key {
            Key::Back => {
                self.close();
                ShelfKey::Closed
            }
            Key::Up | Key::Down => match move_zone(self.zone, key == Key::Up, !self.seasons.is_empty()) {
                Some(z) => {
                    self.zone = z;
                    self.mark();
                    ctx.animate(Duration::from_millis(200));
                    ShelfKey::Used
                }
                None => {
                    self.close();
                    ShelfKey::Closed
                }
            },
            Key::Left | Key::Right => {
                let d = if key == Key::Left { -1 } else { 1 };
                match self.zone {
                    Zone::Tiles => {
                        if let Some(r) = &mut self.row {
                            r.move_by(ctx, d);
                        }
                    }
                    Zone::Tabs => {
                        let target = self.pick.index as i32 + d;
                        let kept = usize::try_from(target).ok().and_then(|i| self.seasons.get(i)).is_some_and(|s| catalog::page_kept(&s.path));
                        let now = self.now_ms(ctx);
                        self.pick.select(target, self.seasons.len(), now, kept);
                    }
                }
                ctx.animate(Duration::from_millis(100));
                ShelfKey::Used
            }
            Key::Ok => match self.zone {
                Zone::Tabs => {
                    self.zone = Zone::Tiles;
                    self.mark();
                    ShelfKey::Used
                }
                Zone::Tiles => match self.row.as_ref().and_then(|r| r.focused().cloned()) {
                    Some(it) if it.id != self.playing && !it.id.is_empty() => {
                        self.close();
                        ShelfKey::Play(it)
                    }
                    _ => {
                        self.close();
                        ShelfKey::Closed
                    }
                },
            },
            _ => ShelfKey::Unused,
        }
    }

    /// What shows, for the player's redraw check
    pub fn sig(&self) -> String {
        format!("{}|{:?}|{}|{}|{}", self.open, self.zone, self.pick.index, self.shown, self.row.as_ref().and_then(|r| r.focused()).map_or("", |i| i.id.as_str()))
    }

    pub fn draw(&mut self, ctx: &mut Ctx) {
        if !self.open {
            return;
        }
        // A shade up to the tabs, joining the info bar's under it
        ctx.gfx.gradient_v(rect(0, SHADE_Y, W, BAR_TOP - SHADE_Y), rgba(0, 0, 0, 255), 0.0, 0.82);
        ctx.gfx.fill(rect(0, BAR_TOP, W, H - BAR_TOP), black(0.82));
        if !self.seasons.is_empty() {
            draw_season_tabs(ctx.gfx, &self.tabs, &self.numbers, self.pick.index, self.zone == Zone::Tabs, TABS_Y);
        }
        if let Some(r) = &mut self.row {
            r.draw(ctx, ROW_Y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::osd;

    #[test]
    fn up_reaches_the_tabs_and_down_closes() {
        assert_eq!(move_zone(Zone::Tiles, true, true), Some(Zone::Tabs));
        // One season: no tabs, Up stays
        assert_eq!(move_zone(Zone::Tiles, true, false), Some(Zone::Tiles));
        assert_eq!(move_zone(Zone::Tabs, true, true), Some(Zone::Tabs));
        assert_eq!(move_zone(Zone::Tabs, false, true), Some(Zone::Tiles));
        assert_eq!(move_zone(Zone::Tiles, false, true), None);
    }

    #[test]
    fn the_row_sits_between_the_tabs_and_the_info_bar() {
        let bar = osd::layout(0, false);
        assert_eq!(bar.top, BAR_TOP);
        // The tiles, their titles and the focused tile's lift end above the bar's first line
        let size = tile_size(RowKind::Landscape);
        let bottom = ROW_Y + size.head + size.h + size.under + 12;
        assert!(bottom <= bar.head_y, "{bottom} > {}", bar.head_y);
        // The focused tile grows 10 %: its top stays clear of the tabs
        let grown = (size.h as f32 * (FOCUS_SCALE - 1.0) / 2.0).ceil() as i32 + RING;
        assert!(TABS_Y + SEASON_H < ROW_Y + size.head - grown);
        const { assert!(SHADE_Y > 0) };
    }
}
