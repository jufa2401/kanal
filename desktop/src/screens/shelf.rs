//! The player's episodes shelf (the TV's views/shelf.rs; design in native/docs/series-nav.md): the season's episodes as
//! a strip at the top of the info bar, so the user gets around the series without leaving the picture. Up with the bar
//! showing (or the bar's "Afsnit" button, or the menu's "Alle afsnit") raises it at the playing episode, marked
//! "Spiller nu"; finished ones carry a check, part-watched ones their bar. Up again reaches the season tabs (Left/Right
//! pick a season, fetched once the keys rest), Down or Esc closes, Enter or a click plays an episode.

use gpui_kit::prelude::*;
use gpui_kit::*;
use kanal_core::api::catalog::{self, Item, Page, RowKind, Season};
use kanal_core::jobs::{Jobs, Pending};
use kanal_core::series::{self, SeasonPick};

use crate::nav::Key;
use crate::theme;
use crate::ui::{self, Ui};

/// Click targets in the player's numbering (rows 0-3 are the player's own)
pub const HIT_TABS: usize = 4;
pub const HIT_TILES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(Default)]
pub enum Zone {
    Tabs,
    #[default]
    Tiles,
}

#[derive(Debug, PartialEq)]
// Returned once per key press: boxing the item would touch every match
#[allow(clippy::large_enum_variant)]
pub enum ShelfKey {
    Used,
    Play(Item),
    Closed,
    /// The player's (Space, or the shelf is closed)
    Unused,
}

/// Up/Down between the tabs and the tiles; None: Down from the tiles closes
pub fn move_zone(zone: Zone, up: bool, has_tabs: bool) -> Option<Zone> {
    match (zone, up) {
        (Zone::Tiles, true) if has_tabs => Some(Zone::Tabs),
        (Zone::Tiles, true) | (Zone::Tabs, true) => Some(zone),
        (Zone::Tiles, false) => None,
        (Zone::Tabs, false) => Some(Zone::Tiles),
    }
}

pub struct Shelf {
    pub open: bool,
    pub zone: Zone,
    seasons: Vec<Season>,
    playing_season: usize,
    pick: SeasonPick,
    job: Pending<(usize, Page)>,
    /// The season the strip shows (index into `seasons`)
    shown: usize,
    pub items: Vec<Item>,
    pub col: usize,
    playing: String,
    title: String,
    scroll: ScrollHandle,
}


impl Default for Shelf {
    fn default() -> Shelf {
        Shelf {
            open: false,
            zone: Zone::Tiles,
            seasons: Vec::new(),
            playing_season: 0,
            pick: SeasonPick::default(),
            job: Pending::none(),
            shown: 0,
            items: Vec::new(),
            col: 0,
            playing: String::new(),
            title: String::new(),
            scroll: ScrollHandle::new(),
        }
    }
}

impl Shelf {
    /// There is more of the series than the episode playing
    pub fn has_episodes(&self) -> bool {
        self.items.len() > 1 || self.seasons.len() > 1
    }

    /// The playing episode's own page: its series' seasons and its season's episodes
    pub fn set_page(&mut self, page: &Page, playing: &Item) {
        self.playing = playing.id.clone();
        self.seasons = if page.seasons.len() > 1 { page.seasons.clone() } else { Vec::new() };
        self.playing_season = self.seasons.iter().position(|s| s.id == page.season_id).unwrap_or(0);
        self.pick = SeasonPick { index: self.playing_season, due: None };
        self.shown = self.playing_season;
        self.job = Pending::none();
        self.show(page.episodes.clone());
    }

    /// Another episode of the same season plays
    pub fn set_playing(&mut self, id: &str) {
        self.playing = id.to_string();
        let items = std::mem::take(&mut self.items);
        self.show(items);
    }

    fn show(&mut self, mut items: Vec<Item>) {
        let at = items.iter().position(|e| e.id == self.playing);
        series::mark(&mut items, series::watched, at.map(|i| (i, series::BADGE_PLAYING)));
        // The tabs name the season: the heading counts ("10 afsnit  ·  3 set")
        self.title = series::season_line(None, series::count(&items, series::watched));
        self.col = at.or_else(|| series::up_next(&items, series::watched, None).map(|p| p.index())).unwrap_or(0);
        self.items = items;
        self.scroll.scroll_to_item(self.col);
    }

    pub fn open(&mut self) {
        self.open = true;
        self.zone = Zone::Tiles;
        if self.shown != self.playing_season && !self.seasons.is_empty() {
            // Left on another season last time: back to the playing one
            self.pick = SeasonPick { index: self.playing_season, due: Some(0) };
        } else {
            // (The tab may stand on a season that did not come)
            self.pick = SeasonPick { index: self.playing_season, due: None };
            let items = std::mem::take(&mut self.items);
            self.show(items);
        }
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    /// Fetches the season picked on the tabs; true when the strip changed
    pub fn update(&mut self, jobs: &Jobs, now: u64) -> bool {
        if let Some(i) = self.pick.poll(now)
            && let Some(s) = self.seasons.get(i)
        {
            let (path, k) = (s.path.clone(), i);
            self.job = jobs.run(move |net| catalog::get_page(net, &path).map(|p| (k, p)));
        }
        match self.job.poll() {
            Some(Ok((k, page))) if k == self.pick.index => {
                self.shown = k;
                self.show(page.episodes);
                return true;
            }
            Some(Err(e)) => {
                eprintln!("kanal: shelf: season: {e}");
                // (Closed, it opens on the playing season)
                if self.open {
                    self.pick.failed(now);
                }
            }
            _ => {}
        }
        false
    }

    /// A season is being fetched (the player ticks faster)
    pub fn busy(&self) -> bool {
        self.pick.due.is_some() || self.job.waiting()
    }

    fn pick_season(&mut self, index: i32, now: u64) {
        let kept = usize::try_from(index).ok().and_then(|i| self.seasons.get(i)).is_some_and(|s| catalog::page_kept(&s.path));
        self.pick.select(index, self.seasons.len(), now, kept);
    }

    fn play_focused(&mut self) -> ShelfKey {
        self.close();
        match self.items.get(self.col) {
            Some(it) if it.id != self.playing && !it.id.is_empty() => ShelfKey::Play(it.clone()),
            _ => ShelfKey::Closed,
        }
    }

    pub fn key(&mut self, key: Key, now: u64) -> ShelfKey {
        if !self.open {
            return ShelfKey::Unused;
        }
        match key {
            Key::Back | Key::Delete => {
                self.close();
                ShelfKey::Closed
            }
            Key::Up | Key::Down => match move_zone(self.zone, key == Key::Up, !self.seasons.is_empty()) {
                Some(z) => {
                    self.zone = z;
                    ShelfKey::Used
                }
                None => {
                    self.close();
                    ShelfKey::Closed
                }
            },
            Key::Left | Key::Right => {
                let d: i32 = if key == Key::Left { -1 } else { 1 };
                match self.zone {
                    Zone::Tiles => {
                        if !self.items.is_empty() {
                            self.col = (self.col as i32 + d).clamp(0, self.items.len() as i32 - 1) as usize;
                            self.scroll.scroll_to_item(self.col);
                        }
                    }
                    Zone::Tabs => self.pick_season(self.pick.index as i32 + d, now),
                }
                ShelfKey::Used
            }
            Key::Enter => match self.zone {
                Zone::Tabs => {
                    self.zone = Zone::Tiles;
                    ShelfKey::Used
                }
                Zone::Tiles => self.play_focused(),
            },
            Key::Space => ShelfKey::Unused,
        }
    }

    /// A click on a tile plays it
    pub fn click_tile(&mut self, col: usize) -> ShelfKey {
        self.col = col.min(self.items.len().saturating_sub(1));
        self.zone = Zone::Tiles;
        self.play_focused()
    }

    pub fn click_tab(&mut self, index: usize, now: u64) {
        self.zone = Zone::Tabs;
        self.pick_season(index as i32, now);
    }

    /// The mouse over a tile focuses it; true when that changed
    pub fn hover_tile(&mut self, col: usize) -> bool {
        if self.zone == Zone::Tiles && self.col == col {
            return false;
        }
        self.zone = Zone::Tiles;
        self.col = col;
        true
    }

    /// What shows, for the player's redraw check
    pub fn sig(&self) -> String {
        format!("{}|{:?}|{}|{}|{}|{}", self.open, self.zone, self.pick.index, self.shown, self.col, self.items.len())
    }

    /// The tabs and the strip (the player puts it at the top of its info bar)
    pub fn render(&self, ui: &mut Ui) -> AnyElement {
        let mut out = div().id("shelf").flex().flex_col().gap(px(12.0)).pb(px(14.0));
        if !self.seasons.is_empty() {
            let tabs: Vec<AnyElement> = self
                .seasons
                .iter()
                .enumerate()
                .map(|(c, s)| {
                    let selected = c == self.pick.index;
                    let lit = selected && self.zone == Zone::Tabs;
                    ui.hit(format!("shelf-season-{c}"), HIT_TABS, c)
                        .flex_none()
                        .px(px(18.0))
                        .h(px(36.0))
                        .flex()
                        .items_center()
                        .rounded(px(18.0))
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(if lit { theme::white(1.0) } else if selected { theme::white(0.22) } else { theme::white(0.08) })
                        .text_color(if lit { theme::black(1.0) } else { theme::white(if selected { 1.0 } else { 0.7 }) })
                        .hover(|d| d.bg(theme::white(0.3)))
                        .child(format!("Sæson {}", s.number))
                        .into_any_element()
                })
                .collect();
            out = out.child(div().id("shelf-tabs").overflow_x_scroll().restrict_scroll_to_axis().flex().gap(px(10.0)).px(theme::PAD).children(tabs));
        }
        let focus = (self.zone == Zone::Tiles).then_some(self.col);
        out.child(ui::strip(ui, &self.title, &self.items, RowKind::Landscape, HIT_TILES, focus, &self.scroll, "shelf")).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Shelf, ShelfKey, Zone, move_zone};
    use crate::nav::Key;
    use kanal_core::api::catalog::{Item, Page, Season};
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;

    fn ep(id: &str, n: u32) -> Item {
        Item { id: id.into(), kind: "episode".into(), episode_number: n, ..Default::default() }
    }

    fn page(seasons: usize) -> Page {
        Page {
            seasons: (0..seasons).map(|i| Season { id: format!("s{i}"), number: i as u32 + 1, path: format!("/saeson/s{i}"), ..Default::default() }).collect(),
            season_id: "s0".into(),
            episodes: vec![ep("a", 1), ep("b", 2), ep("c", 3)],
            ..Default::default()
        }
    }

    #[test]
    fn up_reaches_the_tabs_and_down_closes() {
        assert_eq!(move_zone(Zone::Tiles, true, true), Some(Zone::Tabs));
        assert_eq!(move_zone(Zone::Tiles, true, false), Some(Zone::Tiles));
        assert_eq!(move_zone(Zone::Tabs, false, true), Some(Zone::Tiles));
        assert_eq!(move_zone(Zone::Tiles, false, true), None);
    }

    #[test]
    fn opens_at_the_playing_episode_and_plays_another() {
        let mut s = Shelf::default();
        assert!(!s.has_episodes());
        s.set_page(&page(1), &ep("b", 2));
        assert!(s.has_episodes());
        // Closed: keys are the player's
        assert_eq!(s.key(Key::Left, 0), ShelfKey::Unused);
        s.open();
        assert_eq!((s.col, s.items[1].badge.as_str()), (1, "Spiller nu"));
        // One season: no tabs, Up stays on the tiles
        assert_eq!(s.key(Key::Up, 0), ShelfKey::Used);
        assert_eq!(s.zone, Zone::Tiles);
        assert_eq!(s.key(Key::Right, 0), ShelfKey::Used);
        assert_eq!(s.key(Key::Right, 0), ShelfKey::Used, "stops at the end");
        assert_eq!(s.col, 2);
        assert_eq!(s.key(Key::Space, 0), ShelfKey::Unused, "Space still pauses");
        assert_eq!(s.key(Key::Enter, 0), ShelfKey::Play(s.items[2].clone()));
        assert!(!s.open);
        // Enter on the playing one only closes
        s.open();
        assert_eq!(s.key(Key::Enter, 0), ShelfKey::Closed);
        s.open();
        assert_eq!(s.key(Key::Down, 0), ShelfKey::Closed);
        s.open();
        assert_eq!(s.key(Key::Back, 0), ShelfKey::Closed);
        // The next episode plays: the badge moves
        s.set_playing("c");
        assert_eq!((s.items[1].badge.as_str(), s.items[2].badge.as_str(), s.col), ("", "Spiller nu", 2));
        assert_eq!(s.click_tile(0), ShelfKey::Play(s.items[0].clone()));
    }

    #[test]
    fn opened_again_after_a_season_that_did_not_come_it_is_on_the_playing_one() {
        // No workers: the season's page never comes
        let jobs = Jobs::new(Net::new(), 0);
        let mut s = Shelf::default();
        s.set_page(&page(3), &ep("a", 1));
        s.open();
        s.click_tab(2, 0);
        assert!(!s.update(&jobs, 1000));
        s.close();
        s.open();
        assert_eq!((s.pick.index, s.shown), (0, 0), "the tab lit is the season on the strip");
    }

    #[test]
    fn a_season_that_did_not_come_is_asked_for_again() {
        // No workers: every job is lost
        let jobs = Jobs::new(Net::new(), 0);
        let mut s = Shelf::default();
        s.set_page(&page(3), &ep("a", 1));
        s.open();
        s.click_tab(2, 0);
        s.update(&jobs, 1000);
        s.update(&jobs, 1000);
        assert_eq!((s.job.waiting(), s.pick.due), (false, Some(31_000)), "failed: again later");
        // Not over and over for a shelf that is closed
        s.close();
        s.update(&jobs, 31_000);
        s.update(&jobs, 31_000);
        assert_eq!((s.job.waiting(), s.pick.due), (false, None));
    }

    #[test]
    fn the_tabs_pick_a_season_once_the_keys_rest() {
        let mut s = Shelf::default();
        s.set_page(&page(3), &ep("a", 1));
        s.open();
        assert_eq!(s.key(Key::Up, 0), ShelfKey::Used);
        assert_eq!(s.zone, Zone::Tabs);
        assert_eq!(s.key(Key::Right, 1000), ShelfKey::Used);
        assert_eq!(s.key(Key::Right, 1100), ShelfKey::Used);
        assert!(s.busy());
        // Past the last tab: nothing
        assert_eq!(s.key(Key::Right, 1150), ShelfKey::Used);
        assert_eq!(s.pick.index, 2);
        assert_eq!(s.key(Key::Enter, 1200), ShelfKey::Used);
        assert_eq!(s.zone, Zone::Tiles);
    }
}
