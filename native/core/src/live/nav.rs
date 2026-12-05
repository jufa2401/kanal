//! The Live screen's focus model (`views/live.ts`): the channel list, the "MERE" link under the preview text and
//! the shelf of earlier and coming programmes below it, with their key handling, the debounce that starts the
//! preview once focus rests, and the shelf's contents and scrolling. No drawing: the UI reads the state
//! ([`LiveNav::focus`], [`LiveNav::zone`], [`LiveNav::shelf_view`], [`LiveState::rows`], [`LiveState::preview`]) and
//! performs the effects keys return.
//!
//! Typical frame loop: `if nav.poll_preview(now) { let o = nav.preview_now(&state, now); ... }`.

use crate::api::schedules::Programme;
use crate::live::Key;
use crate::live::state::{LiveState, PREVIEW_MS};

/// Rows in view in the channel list (it scrolls to keep the focus in view)
pub const VISIBLE_ROWS: usize = 5;
/// The shelf's tiles at most, and the tiles in view
pub const SHELF_MAX: usize = 12;
pub const SHELF_SHOWN: usize = 3;
/// Tile width plus gap, as the theme draws them (three fill the column), in layout units (1280-based)
pub const SHELF_STEP: i32 = 179;
/// Room around the tiles inside the shelf's clip, for the focused tile's lift and ring
pub const SHELF_EDGE: i32 = 12;

/// Where the focus is: the channel list, the description's "MERE", or a shelf tile
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    List,
    More,
    Shelf,
}

/// What the player should do for the preview
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewCmd {
    /// Stop the preview stream (also: the focused channel is off air, which has no preview)
    Stop,
    /// Play this channel (index in the channel list) small in the preview box, with sound
    Play(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreviewOutcome {
    pub command: Option<PreviewCmd>,
    /// Fetch this channel's guide (`api::schedules::fetch_guide`, cached) on a worker, then `LiveState::set_guide`
    /// and, if it was new, `LiveNav::guide_arrived`
    pub guide_for: Option<String>,
}

/// What a key asks the UI to do
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavEffect {
    /// OK on a channel: play it full screen
    Play(usize),
    /// OK on a shelf tile: `actions::pick_programme(channel_index, &p, …)`
    Programme(usize, Programme),
    /// "MERE" or the blue key: `actions::more_about(channel_index, &p, …)` in the info panel
    More(usize, Programme),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyOutcome {
    pub handled: bool,
    pub effect: Option<NavEffect>,
}

fn handled() -> KeyOutcome {
    KeyOutcome { handled: true, effect: None }
}

fn with(effect: NavEffect) -> KeyOutcome {
    KeyOutcome { handled: true, effect: Some(effect) }
}

/// One shelf tile as it is drawn now
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfTile {
    pub programme: Programme,
    /// x in layout units inside the strip (`index * SHELF_STEP`)
    pub x: i32,
    /// In view (the others fade out)
    pub visible: bool,
    pub focused: bool,
    /// Its picture is wanted now (in view and one tile each side)
    pub load_image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfView {
    pub tiles: Vec<ShelfTile>,
    /// The strip's x offset (`-first * SHELF_STEP`); animate it when the user moved (`slide`), jump on a fresh fill
    pub strip_x: i32,
    /// "Tidligere" shows while earlier programmes are in view
    pub earlier_head: bool,
    /// "Næste" over the first upcoming tile in view, at this x (`SHELF_EDGE + …`)
    pub next_head: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct LiveNav {
    zone: Zone,
    focus: usize,
    has_focus: bool,
    shown: bool,
    /// The channel ids the list was built for
    channel_key: String,
    /// When the preview is due (ms): focus must rest [`PREVIEW_MS`] before the channel in the preview switches
    preview_due: Option<i64>,
    /// The preview's picture runs (the thumbnail fades away)
    preview_running: bool,
    /// The focused channel was on air at the last look (its preview plays)
    focus_on_air: bool,
    shelf_entries: Vec<Programme>,
    shelf_earlier: usize,
    shelf_first: usize,
    shelf_focus: usize,
    /// Up from the shelf to "MERE": Down goes back to the same tile
    shelf_kept: bool,
    /// The shelf has the focused channel's programmes (filled once focus rested)
    shelf_ready: bool,
    more_shown: bool,
    description_cut: bool,
    /// The last move was the user's (the shelf strip slides)
    slide: bool,
}

impl Default for LiveNav {
    fn default() -> LiveNav {
        LiveNav::new()
    }
}

impl LiveNav {
    pub fn new() -> LiveNav {
        LiveNav {
            zone: Zone::List,
            focus: 0,
            has_focus: true,
            shown: false,
            channel_key: String::new(),
            preview_due: None,
            preview_running: false,
            focus_on_air: true,
            shelf_entries: Vec::new(),
            shelf_earlier: 0,
            shelf_first: 0,
            shelf_focus: 0,
            shelf_kept: false,
            shelf_ready: false,
            more_shown: false,
            description_cut: false,
            slide: false,
        }
    }

    // ---- state for drawing

    /// The focused channel's index
    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn zone(&self) -> Zone {
        self.zone
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// The row at `i` draws as focused
    pub fn row_focused(&self, i: usize) -> bool {
        i == self.focus && self.has_focus && self.zone == Zone::List
    }

    /// The "MERE" link draws as focused
    pub fn more_focused(&self) -> bool {
        self.zone == Zone::More
    }

    /// "MERE" shows (the description is cut short, once focus rested)
    pub fn more_shown(&self) -> bool {
        self.more_shown
    }

    /// The first row in view: the list scrolls so the focused row is the last in view at most
    pub fn first_visible_row(&self) -> usize {
        self.focus.saturating_sub(VISIBLE_ROWS - 1)
    }

    /// The preview's picture runs (the programme's thumbnail covers the box until then)
    pub fn preview_running(&self) -> bool {
        self.preview_running
    }

    /// Whether the shelf shows (it is hidden while focus moves, and filled once it rests)
    pub fn shelf_ready(&self) -> bool {
        self.shelf_ready
    }

    pub fn shelf_view(&self) -> ShelfView {
        let first = self.shelf_first as i64;
        let n = self.shelf_entries.len();
        let tiles = self
            .shelf_entries
            .iter()
            .enumerate()
            .map(|(i, p)| ShelfTile {
                programme: p.clone(),
                x: i as i32 * SHELF_STEP,
                visible: i >= self.shelf_first && i < self.shelf_first + SHELF_SHOWN,
                focused: self.zone == Zone::Shelf && i == self.shelf_focus,
                load_image: !p.image.is_empty() && i as i64 >= first - 1 && i <= self.shelf_first + SHELF_SHOWN,
            })
            .collect();
        let next = self.shelf_first.max(self.shelf_earlier);
        ShelfView {
            tiles,
            strip_x: -(self.shelf_first as i32) * SHELF_STEP,
            earlier_head: self.shelf_first < self.shelf_earlier,
            next_head: (next < n.min(self.shelf_first + SHELF_SHOWN))
                .then(|| SHELF_EDGE + (next as i32 - self.shelf_first as i32) * SHELF_STEP),
        }
    }

    /// The last shelf move came from a key (animate the strip), not from a fill
    pub fn shelf_slides(&self) -> bool {
        self.slide
    }

    // ---- data and visibility

    /// The UI measured whether the focused channel's description is cut short at its box (the web app reads
    /// `scrollHeight > clientHeight + 2`). Call after the text changes (see `LiveState::preview`), before `refresh`.
    pub fn set_description_cut(&mut self, cut: bool) {
        self.description_cut = cut;
    }

    /// New channels or schedules: the list is rebuilt when the channels changed (the focus stays on its row, within
    /// range), then texts refresh. Returns the guide to fetch, if any (see [`PreviewOutcome::guide_for`]).
    pub fn set_data(&mut self, state: &LiveState, now_ms: i64) -> Option<String> {
        let key = state.channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(",");
        if key != self.channel_key {
            self.focus = self.focus.min(state.channels.len().saturating_sub(1));
            self.channel_key = key;
            self.preview_soon(now_ms);
        }
        self.refresh(state, now_ms)
    }

    /// Every half minute, and when the screen shows (hidden, nothing needs it): the shelf and the on-air check.
    /// Returns the guide to fetch, if any. Row texts and progress come from [`LiveState::rows`].
    pub fn refresh(&mut self, state: &LiveState, now_ms: i64) -> Option<String> {
        if !self.shown {
            return None;
        }
        let mut guide_for = None;
        let focused = state.channels.get(self.focus);
        if self.shelf_ready {
            if let Some(c) = focused {
                self.check_more();
                // The guide is asked again only once its cache has run out
                guide_for = Some(c.id.clone());
                self.fill_shelf(state, now_ms);
            }
        }
        // DRTV Ekstra's event starting or ending under the focus
        if let Some(c) = focused {
            if state.on_air(c, now_ms) != self.focus_on_air {
                self.preview_soon(now_ms);
            }
        }
        guide_for
    }

    /// The screen shows. Returns the guide to fetch, if any.
    pub fn show(&mut self, state: &LiveState, now_ms: i64) -> Option<String> {
        self.shown = true;
        let g = self.refresh(state, now_ms);
        // Delayed: passing over the Live tab must not start a stream
        self.preview_soon(now_ms);
        g
    }

    /// The screen hides: stop the preview. The shelf keeps its focus: back from a programme started there, it is
    /// where it was.
    pub fn hide(&mut self) -> PreviewCmd {
        self.shown = false;
        self.preview_due = None;
        PreviewCmd::Stop
    }

    /// The menu takes the focus (false) or gives it back
    pub fn set_focused(&mut self, focused: bool) {
        if focused != self.has_focus {
            self.has_focus = focused;
            // The menu takes the focus: back down, it is on the channels again
            if !focused && self.zone != Zone::List {
                self.set_zone(Zone::List, None);
            }
        }
    }

    /// A guide arrived for a channel (`LiveState::set_guide` said it is new): the shelf shows it at once when it is
    /// the focused channel's (in the shelf, focus stays on its programme)
    pub fn guide_arrived(&mut self, state: &LiveState, channel_id: &str, now_ms: i64) {
        if self.shown && state.channels.get(self.focus).is_some_and(|c| c.id == channel_id) {
            self.fill_shelf(state, now_ms);
        }
    }

    // ---- focus and the preview

    /// Focus to channel `index` (clamped). The shelf hides and refills once focus rests (the preview timer).
    pub fn set_focus(&mut self, state: &LiveState, index: usize, now_ms: i64) {
        if state.channels.is_empty() {
            return;
        }
        let next = index.min(state.channels.len() - 1);
        if self.zone != Zone::List {
            self.set_zone(Zone::List, None);
        }
        self.focus = next;
        // Filled once focus rests on a channel, not on every key press
        self.shelf_ready = false;
        self.show_more(false);
        self.preview_soon(now_ms);
    }

    /// Focus moved: the thumbnail fades in now, the channel follows under it (running over the channels plays only
    /// the one focus stops at)
    pub fn preview_soon(&mut self, now_ms: i64) {
        self.preview_running = false;
        self.preview_due = self.shown.then_some(now_ms + PREVIEW_MS);
    }

    /// True once when the preview is due: then call [`preview_now`](Self::preview_now)
    pub fn poll_preview(&mut self, now_ms: i64) -> bool {
        match self.preview_due {
            Some(t) if now_ms >= t => {
                self.preview_due = None;
                true
            }
            _ => false,
        }
    }

    /// The preview's picture runs (or the channel gave up: false); from the player's report for channel `index`.
    /// Ignored for a channel that no longer has the focus.
    pub fn set_preview_running(&mut self, index: usize, running: bool) {
        if self.shown && self.focus == index {
            self.preview_running = running;
        }
    }

    /// The focused channel in the preview; the thumbnail stays until its picture runs. Also fills the shelf. Does
    /// nothing while hidden. (Not in the background either: the caller checks that.)
    pub fn preview_now(&mut self, state: &LiveState, now_ms: i64) -> PreviewOutcome {
        self.preview_due = None;
        if !self.shown || state.channels.is_empty() {
            return PreviewOutcome::default();
        }
        let index = self.focus.min(state.channels.len() - 1);
        let c = &state.channels[index];
        let guide_for = Some(c.id.clone());
        // Before the shelf's writes: the text was laid out with the key's frame already
        self.check_more();
        self.fill_shelf(state, now_ms);
        self.focus_on_air = state.on_air(c, now_ms);
        self.preview_running = false;
        let command = if self.focus_on_air { PreviewCmd::Play(index) } else { PreviewCmd::Stop };
        PreviewOutcome { command: Some(command), guide_for }
    }

    // ---- keys

    pub fn on_key(&mut self, state: &LiveState, key: Key, now_ms: i64) -> KeyOutcome {
        if matches!(key, Key::Blue | Key::Hold) {
            let p = self.ask_more(state, now_ms);
            // HOLD with nothing to show is not handled here, so it acts as OK
            let h = p.is_some() || key == Key::Blue;
            return KeyOutcome { handled: h, effect: p.map(|p| NavEffect::More(self.focus, p)) };
        }
        match self.zone {
            Zone::Shelf => self.shelf_key(state, key, now_ms),
            Zone::More => self.more_key(state, key, now_ms),
            Zone::List => self.list_key(state, key, now_ms),
        }
    }

    fn list_key(&mut self, state: &LiveState, key: Key, now_ms: i64) -> KeyOutcome {
        match key {
            Key::Right => {
                if self.more_shown {
                    self.set_zone(Zone::More, None);
                } else {
                    self.enter_shelf();
                }
                handled()
            }
            // Not handled from the top: the menu above takes it
            Key::Up if self.focus == 0 => KeyOutcome::default(),
            Key::Up => {
                self.set_focus(state, self.focus - 1, now_ms);
                handled()
            }
            Key::Down => {
                self.set_focus(state, self.focus + 1, now_ms);
                handled()
            }
            Key::Ok if !state.channels.is_empty() => with(NavEffect::Play(self.focus)),
            Key::Ok => handled(),
            _ => KeyOutcome::default(),
        }
    }

    /// On "MERE": OK opens the whole text, Right or Down go into the shelf, Left, Up or Back back to the channels
    fn more_key(&mut self, state: &LiveState, key: Key, now_ms: i64) -> KeyOutcome {
        match key {
            Key::Ok => match self.ask_more(state, now_ms) {
                Some(p) => with(NavEffect::More(self.focus, p)),
                None => handled(),
            },
            Key::Right | Key::Down => {
                self.enter_shelf();
                handled()
            }
            Key::Left | Key::Up | Key::Back => {
                self.set_zone(Zone::List, None);
                handled()
            }
            _ => KeyOutcome::default(),
        }
    }

    fn shelf_key(&mut self, state: &LiveState, key: Key, now_ms: i64) -> KeyOutcome {
        match key {
            Key::Left => {
                if self.shelf_focus > 0 {
                    self.move_shelf(self.shelf_focus - 1);
                } else {
                    self.leave_shelf(state, now_ms);
                }
                handled()
            }
            Key::Right => {
                let last = self.shelf_entries.len().saturating_sub(1);
                self.move_shelf((self.shelf_focus + 1).min(last));
                handled()
            }
            Key::Ok => match self.shelf_entries.get(self.shelf_focus).cloned() {
                Some(p) => with(NavEffect::Programme(self.focus, p)),
                None => handled(),
            },
            Key::Up => {
                if self.more_shown {
                    // Up to "MERE"; the shelf stays as it was, for Down again
                    self.set_zone(Zone::More, None);
                } else {
                    self.leave_shelf(state, now_ms);
                }
                handled()
            }
            Key::Down | Key::Back => {
                self.leave_shelf(state, now_ms);
                handled()
            }
            _ => KeyOutcome::default(),
        }
    }

    // ---- zones and the shelf

    fn set_zone(&mut self, zone: Zone, tile: Option<usize>) {
        self.shelf_kept = zone == Zone::More && self.zone == Zone::Shelf;
        self.zone = zone;
        if zone == Zone::Shelf {
            self.move_shelf(tile.unwrap_or(0));
        }
    }

    /// The whole text of what has the focus: a shelf tile's programme, else the one on now
    fn ask_more(&self, state: &LiveState, now_ms: i64) -> Option<Programme> {
        if self.zone == Zone::Shelf {
            return self.shelf_entries.get(self.shelf_focus).cloned();
        }
        let c = state.channels.get(self.focus)?;
        state.now_next(c, now_ms).now.cloned()
    }

    /// "MERE" when the description is cut short (the UI measured), once focus rested
    fn check_more(&mut self) {
        self.show_more(self.description_cut);
    }

    fn show_more(&mut self, on: bool) {
        self.more_shown = on;
        if !on && self.zone == Zone::More {
            self.set_zone(Zone::List, None);
        }
    }

    fn enter_shelf(&mut self) {
        if self.shelf_ready && !self.shelf_entries.is_empty() {
            let tile = if self.shelf_kept { self.shelf_focus.min(self.shelf_entries.len() - 1) } else { self.shelf_first };
            self.set_zone(Zone::Shelf, Some(tile));
        }
    }

    /// Focus on shelf tile `index`, scrolled into view
    fn move_shelf(&mut self, index: usize) {
        self.shelf_focus = index;
        if index < self.shelf_first {
            self.scroll_shelf(index, true);
        } else if index >= self.shelf_first + SHELF_SHOWN {
            self.scroll_shelf(index + 1 - SHELF_SHOWN, true);
        }
    }

    /// Focus back on the channel list; the shelf returns to its start
    fn leave_shelf(&mut self, state: &LiveState, now_ms: i64) {
        self.set_zone(Zone::List, None);
        self.fill_shelf(state, now_ms);
    }

    fn scroll_shelf(&mut self, first: usize, slide: bool) {
        self.shelf_first = first;
        self.slide = slide;
    }

    /// The focused channel's programmes before the running one (on demand by now) and the ones coming; a tile
    /// changes only when its programme does
    fn fill_shelf(&mut self, state: &LiveState, now_ms: i64) {
        let list: &[Programme] = state.channels.get(self.focus).map_or(&[], |c| state.programmes_for(c));
        let mut earlier: Vec<Programme> = Vec::new();
        let mut coming: Vec<Programme> = Vec::new();
        for p in list {
            if p.end <= now_ms && !p.item_id.is_empty() {
                earlier.push(p.clone());
            } else if p.start > now_ms {
                coming.push(p.clone());
            }
        }
        if earlier.len() > SHELF_MAX / 2 {
            earlier.drain(..earlier.len() - SHELF_MAX / 2);
        }
        // In the shelf, or up on "MERE" from it: the tile left keeps its programme
        let keep = self.zone == Zone::Shelf || self.shelf_kept;
        let focused = if keep { self.shelf_entries.get(self.shelf_focus).cloned() } else { None };
        self.shelf_earlier = earlier.len();
        self.shelf_entries = earlier;
        self.shelf_entries.extend(coming);
        self.shelf_entries.truncate(SHELF_MAX);
        self.shelf_ready = true;
        let n = self.shelf_entries.len();
        if !keep {
            // Start at the latest earlier programme, older ones to its left; with few upcoming ones, more
            // earlier ones fill the view
            let first = (self.shelf_earlier as i64 - 1).min(n as i64 - SHELF_SHOWN as i64).max(0);
            self.scroll_shelf(first as usize, false);
            return;
        }
        if n == 0 {
            if self.zone == Zone::Shelf {
                self.leave_shelf(state, now_ms);
            }
            self.shelf_kept = false;
            return;
        }
        // In the shelf: focus stays on its programme and in view (if it has started and left the list, on the tile
        // at its place)
        let mut at = self.shelf_focus.min(n - 1);
        if let Some(f) = &focused {
            if let Some(j) = self.shelf_entries.iter().position(|p| p.id == f.id) {
                at = j;
            }
        }
        self.shelf_focus = at;
        let first = (at as i64).min((self.shelf_first as i64).max(at as i64 - SHELF_SHOWN as i64 + 1));
        self.scroll_shelf(first as usize, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::Channel;
    use crate::api::schedules::tests::iso;
    use std::sync::Arc;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn p(id: &str, start_min: i64, end_min: i64, item: &str) -> Programme {
        Programme {
            id: id.into(),
            start: T0 + start_min * MIN,
            end: T0 + end_min * MIN,
            title: id.into(),
            item_id: item.into(),
            image: if id.starts_with('x') { String::new() } else { format!("https://x/{id}.jpg") },
            ..Default::default()
        }
    }

    fn ch(id: &str, off_air: &str) -> Channel {
        Channel { id: id.into(), title: format!("Kanal {id}"), off_air: off_air.into(), ..Default::default() }
    }

    /// Channel "1": 8 earlier programmes (e0..e7, all with items), one on now (n), 8 coming (c0..c7). Channel "2": only n2.
    fn state() -> LiveState {
        let mut one = Vec::new();
        for i in 0..8 {
            one.push(p(&format!("e{i}"), -90 + i * 10, -80 + i * 10, "1"));
        }
        one.push(p("n", -5, 25, "1"));
        for i in 0..8 {
            one.push(p(&format!("c{i}"), 25 + i * 10, 35 + i * 10, ""));
        }
        let mut s = LiveState::with(vec![ch("1", ""), ch("2", ""), ch("3", "Intet")], Default::default());
        s.schedules.insert("1".into(), one);
        s.schedules.insert("2".into(), vec![p("n2", 0, 30, "5")]);
        s
    }

    fn ids(nav: &LiveNav) -> Vec<String> {
        nav.shelf_view().tiles.iter().map(|t| t.programme.id.clone()).collect()
    }

    /// Shown and rested: the shelf is filled
    fn rested(s: &LiveState) -> LiveNav {
        let mut nav = LiveNav::new();
        nav.set_data(s, T0);
        nav.show(s, T0);
        assert!(!nav.poll_preview(T0 + PREVIEW_MS - 1));
        assert!(nav.poll_preview(T0 + PREVIEW_MS));
        nav.preview_now(s, T0 + PREVIEW_MS);
        nav
    }

    #[test]
    fn preview_waits_for_focus_to_rest() {
        let s = state();
        let mut nav = LiveNav::new();
        assert_eq!(nav.set_data(&s, T0), None, "hidden: nothing to do");
        assert!(!nav.poll_preview(T0 + 10_000), "hidden: no preview is scheduled");
        nav.show(&s, T0);
        assert!(!nav.poll_preview(T0 + 149));
        assert!(nav.poll_preview(T0 + 150));
        assert!(!nav.poll_preview(T0 + 151), "once");
        // Running over the channels restarts the delay each time
        nav.set_focus(&s, 1, T0 + 1000);
        nav.set_focus(&s, 2, T0 + 1100);
        assert!(!nav.poll_preview(T0 + 1249));
        assert!(nav.poll_preview(T0 + 1250));
        // Hiding cancels it
        nav.set_focus(&s, 0, T0 + 2000);
        assert_eq!(nav.hide(), PreviewCmd::Stop);
        assert!(!nav.poll_preview(T0 + 5000));
    }

    #[test]
    fn preview_now_plays_or_stops_by_on_air() {
        let s = state();
        let mut nav = rested(&s);
        nav.set_focus(&s, 0, T0);
        let o = nav.preview_now(&s, T0);
        assert_eq!(o.command, Some(PreviewCmd::Play(0)));
        assert_eq!(o.guide_for.as_deref(), Some("1"));
        // Channel 3 has an off-air text and nothing scheduled: no preview
        nav.set_focus(&s, 2, T0);
        assert_eq!(nav.preview_now(&s, T0).command, Some(PreviewCmd::Stop));
        // Hidden: nothing
        nav.hide();
        assert_eq!(nav.preview_now(&s, T0), PreviewOutcome::default());
    }

    #[test]
    fn running_flag_follows_the_player_for_the_focused_channel_only() {
        let s = state();
        let mut nav = rested(&s);
        nav.set_preview_running(0, true);
        assert!(nav.preview_running());
        nav.set_preview_running(1, false);
        assert!(nav.preview_running(), "another channel's report is ignored");
        nav.set_focus(&s, 1, T0);
        assert!(!nav.preview_running(), "moving focus brings the thumbnail back");
        nav.set_preview_running(0, true);
        assert!(!nav.preview_running());
    }

    #[test]
    fn event_starting_under_the_focus_restarts_the_preview() {
        let mut s = state();
        let mut nav = rested(&s);
        nav.set_focus(&s, 2, T0 + 1000);
        nav.preview_now(&s, T0 + 1200); // off air: focus_on_air = false
        assert!(!nav.poll_preview(T0 + 100_000));
        s.schedules.insert("3".into(), vec![p("event", -1, 60, "")]);
        nav.refresh(&s, T0 + 30_000);
        assert!(nav.poll_preview(T0 + 30_150), "the event began: preview again");
        let o = nav.preview_now(&s, T0 + 30_150);
        assert_eq!(o.command, Some(PreviewCmd::Play(2)));
    }

    #[test]
    fn list_keys() {
        let s = state();
        let mut nav = rested(&s);
        assert!(!nav.on_key(&s, Key::Up, T0).handled, "from the top: the menu takes it");
        assert!(nav.on_key(&s, Key::Down, T0).handled);
        assert_eq!(nav.focus(), 1);
        assert_eq!(nav.on_key(&s, Key::Ok, T0).effect, Some(NavEffect::Play(1)));
        nav.on_key(&s, Key::Down, T0);
        nav.on_key(&s, Key::Down, T0);
        assert_eq!(nav.focus(), 2, "stops at the last channel");
        assert!(nav.on_key(&s, Key::Up, T0).handled);
        assert_eq!(nav.focus(), 1);
        assert!(!nav.on_key(&s, Key::Left, T0).handled);
        assert!(!nav.on_key(&s, Key::Back, T0).handled);
        assert!(nav.row_focused(1) && !nav.row_focused(0));
        nav.set_focused(false);
        assert!(!nav.row_focused(1));
    }

    #[test]
    fn row_scrolling_keeps_five_in_view() {
        assert_eq!(LiveNav::new().first_visible_row(), 0);
        let mut nav = LiveNav::new();
        let mut s = state();
        s.channels = (0..9).map(|i| ch(&i.to_string(), "")).collect();
        nav.set_data(&s, T0);
        for (i, want) in [(0, 0), (4, 0), (5, 1), (8, 4)] {
            nav.set_focus(&s, i, T0);
            assert_eq!(nav.first_visible_row(), want, "focus {i}");
        }
        nav.set_focus(&s, 99, T0);
        assert_eq!(nav.focus(), 8, "clamped");
    }

    #[test]
    fn shelf_fills_with_earlier_then_coming_and_starts_at_the_latest_earlier() {
        let s = state();
        let nav = rested(&s);
        // 8 earlier: the last 6 (e2..e7); then 8 coming, cut to 12 in all: e2..e7, c0..c5
        assert_eq!(ids(&nav), ["e2", "e3", "e4", "e5", "e6", "e7", "c0", "c1", "c2", "c3", "c4", "c5"]);
        let v = nav.shelf_view();
        // Starts at the latest earlier one (index 5), so e7 is the first in view
        assert_eq!(v.strip_x, -5 * SHELF_STEP);
        assert_eq!(v.tiles.iter().filter(|t| t.visible).map(|t| t.programme.id.as_str()).collect::<Vec<_>>(), ["e7", "c0", "c1"]);
        assert!(v.earlier_head, "e7 (earlier) is in view: Tidligere shows");
        assert_eq!(v.next_head, Some(SHELF_EDGE + SHELF_STEP), "Næste over c0, the second tile in view");
        assert!(!nav.shelf_slides());
        // A running programme is neither earlier nor coming
        assert!(!ids(&nav).contains(&"n".to_string()));
    }

    #[test]
    fn earlier_programmes_need_an_on_demand_item() {
        let mut s = state();
        for q in s.schedules.get_mut("1").unwrap().iter_mut().filter(|q| q.id.starts_with('e')) {
            q.item_id.clear();
        }
        let nav = rested(&s);
        assert_eq!(ids(&nav).first().map(String::as_str), Some("c0"));
        assert_eq!(nav.shelf_view().strip_x, 0);
        // No earlier ones: starts at 0, Næste over the first tile
        assert_eq!(nav.shelf_view().next_head, Some(SHELF_EDGE));
    }

    #[test]
    fn few_upcoming_programmes_show_more_earlier_ones() {
        let mut s = state();
        let list = s.schedules.get_mut("1").unwrap();
        list.retain(|q| !q.id.starts_with('c') || q.id == "c0");
        let nav = rested(&s);
        // e2..e7 + c0 = 7 tiles: first = min(earlier-1 = 5, n-3 = 4) = 4
        assert_eq!(ids(&nav).len(), 7);
        assert_eq!(nav.shelf_view().strip_x, -4 * SHELF_STEP);
        assert!(nav.shelf_view().earlier_head, "tiles before 'Næste' show Tidligere");
        let heads = nav.shelf_view();
        assert_eq!(heads.next_head, Some(SHELF_EDGE + 2 * SHELF_STEP), "Næste over c0 at the third tile in view");
    }

    #[test]
    fn images_load_for_the_view_and_one_tile_each_side() {
        let s = state();
        let nav = rested(&s);
        let v = nav.shelf_view();
        // first = 5: indexes 4..=8 are wanted
        let wanted: Vec<usize> = v.tiles.iter().enumerate().filter(|(_, t)| t.load_image).map(|(i, _)| i).collect();
        assert_eq!(wanted, [4, 5, 6, 7, 8]);
        // A programme without a picture never loads one
        let mut s2 = state();
        s2.schedules.get_mut("1").unwrap().iter_mut().for_each(|q| q.image.clear());
        assert!(rested(&s2).shelf_view().tiles.iter().all(|t| !t.load_image));
    }

    #[test]
    fn right_goes_into_the_shelf_and_moves_with_scrolling() {
        let s = state();
        let mut nav = rested(&s);
        assert!(nav.on_key(&s, Key::Right, T0).handled);
        assert_eq!(nav.zone(), Zone::Shelf);
        // Enters at the first tile in view
        assert!(nav.shelf_view().tiles[5].focused);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Right, T0);
        assert!(nav.shelf_view().tiles[7].focused);
        assert_eq!(nav.shelf_view().strip_x, -5 * SHELF_STEP, "still in view (5, 6, 7)");
        nav.on_key(&s, Key::Right, T0);
        assert_eq!(nav.shelf_view().strip_x, -6 * SHELF_STEP, "8 scrolls the strip");
        assert!(nav.shelf_slides());
        // Left past the first in view scrolls back
        for _ in 0..3 {
            nav.on_key(&s, Key::Left, T0);
        }
        assert!(nav.shelf_view().tiles[5].focused);
        nav.on_key(&s, Key::Left, T0);
        nav.on_key(&s, Key::Left, T0);
        assert_eq!(nav.shelf_view().strip_x, -3 * SHELF_STEP);
        // Right stops at the last
        for _ in 0..20 {
            nav.on_key(&s, Key::Right, T0);
        }
        assert!(nav.shelf_view().tiles[11].focused);
        assert_eq!(nav.shelf_view().strip_x, -9 * SHELF_STEP);
    }

    #[test]
    fn ok_on_a_shelf_tile_picks_its_programme() {
        let s = state();
        let mut nav = rested(&s);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Right, T0);
        match nav.on_key(&s, Key::Ok, T0).effect {
            Some(NavEffect::Programme(0, pr)) => assert_eq!(pr.id, "c0"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn leaving_the_shelf_resets_it() {
        let s = state();
        let mut nav = rested(&s);
        nav.on_key(&s, Key::Right, T0);
        for _ in 0..6 {
            nav.on_key(&s, Key::Right, T0);
        }
        assert_ne!(nav.shelf_view().strip_x, -5 * SHELF_STEP);
        for key in [Key::Down, Key::Back] {
            nav.on_key(&s, Key::Right, T0);
            assert_eq!(nav.zone(), Zone::Shelf);
            assert!(nav.on_key(&s, key, T0).handled);
            assert_eq!(nav.zone(), Zone::List);
            assert_eq!(nav.shelf_view().strip_x, -5 * SHELF_STEP, "back at its start");
        }
        // Left from the first tile leaves too
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Left, T0);
        nav.on_key(&s, Key::Left, T0);
        assert_eq!(nav.zone(), Zone::Shelf, "e6 is to the left of e7");
        for _ in 0..8 {
            nav.on_key(&s, Key::Left, T0);
        }
        assert_eq!(nav.zone(), Zone::List);
        // Up leaves when there is no MERE
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Up, T0);
        assert_eq!(nav.zone(), Zone::List);
    }

    #[test]
    fn more_link_flow() {
        let s = state();
        let mut nav = rested(&s);
        // Not cut: no MERE; Right goes to the shelf
        assert!(!nav.more_shown());
        nav.set_description_cut(true);
        nav.refresh(&s, T0 + 1);
        assert!(nav.more_shown());
        nav.on_key(&s, Key::Right, T0);
        assert_eq!(nav.zone(), Zone::More);
        assert!(nav.more_focused() && !nav.row_focused(0));
        // OK on MERE: the running programme's text
        match nav.on_key(&s, Key::Ok, T0).effect {
            Some(NavEffect::More(0, pr)) => assert_eq!(pr.id, "n"),
            other => panic!("{other:?}"),
        }
        // Right/Down into the shelf, Up back to MERE and Down to the same tile
        nav.on_key(&s, Key::Right, T0);
        assert_eq!(nav.zone(), Zone::Shelf);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Up, T0);
        assert_eq!(nav.zone(), Zone::More);
        nav.on_key(&s, Key::Down, T0);
        assert_eq!(nav.zone(), Zone::Shelf);
        assert!(nav.shelf_view().tiles[6].focused, "the same tile as left");
        // Up from the shelf with MERE showing: MERE; Left from MERE: the list
        nav.on_key(&s, Key::Up, T0);
        nav.on_key(&s, Key::Left, T0);
        assert_eq!(nav.zone(), Zone::List);
        // Back from MERE too
        nav.on_key(&s, Key::Right, T0);
        assert!(nav.on_key(&s, Key::Back, T0).handled);
        assert_eq!(nav.zone(), Zone::List);
        // The text no longer cut: MERE goes, and focus on it returns to the list
        nav.on_key(&s, Key::Right, T0);
        nav.set_description_cut(false);
        nav.refresh(&s, T0 + 2);
        assert_eq!(nav.zone(), Zone::List);
        assert!(!nav.more_shown());
    }

    #[test]
    fn blue_and_hold_show_more_of_what_has_focus() {
        let s = state();
        let mut nav = rested(&s);
        match nav.on_key(&s, Key::Blue, T0).effect {
            Some(NavEffect::More(0, pr)) => assert_eq!(pr.id, "n"),
            other => panic!("{other:?}"),
        }
        nav.on_key(&s, Key::Right, T0);
        match nav.on_key(&s, Key::Hold, T0).effect {
            Some(NavEffect::More(0, pr)) => assert_eq!(pr.id, "e7", "the shelf tile in focus"),
            other => panic!("{other:?}"),
        }
        // Nothing on: blue is still taken, HOLD is not (it acts as OK)
        let mut nav = rested(&s);
        nav.set_focus(&s, 2, T0);
        assert_eq!(nav.on_key(&s, Key::Blue, T0), KeyOutcome { handled: true, effect: None });
        assert_eq!(nav.on_key(&s, Key::Hold, T0), KeyOutcome { handled: false, effect: None });
    }

    #[test]
    fn menu_taking_the_focus_returns_to_the_list() {
        let s = state();
        let mut nav = rested(&s);
        nav.on_key(&s, Key::Right, T0);
        assert_eq!(nav.zone(), Zone::Shelf);
        nav.set_focused(false);
        assert_eq!(nav.zone(), Zone::List);
        nav.set_focused(true);
        assert!(nav.row_focused(0));
    }

    #[test]
    fn focus_move_hides_the_shelf_until_rested() {
        let s = state();
        let mut nav = rested(&s);
        assert!(nav.shelf_ready());
        nav.on_key(&s, Key::Down, T0);
        assert!(!nav.shelf_ready());
        assert!(nav.poll_preview(T0 + 150));
        nav.preview_now(&s, T0 + 150);
        assert!(nav.shelf_ready());
        assert!(ids(&nav).is_empty(), "channel 2 has nothing but the running programme");
    }

    #[test]
    fn right_with_an_empty_shelf_does_nothing() {
        let s = state();
        let mut nav = rested(&s);
        nav.set_focus(&s, 1, T0);
        nav.preview_now(&s, T0 + 150);
        assert!(nav.on_key(&s, Key::Right, T0).handled);
        assert_eq!(nav.zone(), Zone::List);
        // And before the shelf is filled
        nav.set_focus(&s, 0, T0);
        nav.on_key(&s, Key::Right, T0);
        assert_eq!(nav.zone(), Zone::List);
    }

    #[test]
    fn shelf_focus_follows_its_programme_when_the_list_changes() {
        let s = state();
        let mut nav = rested(&s);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Right, T0); // c1 at index 7
        assert!(nav.shelf_view().tiles[7].focused);
        // Ten minutes on: c0 (25-35 min) is running, no longer in the shelf; n is earlier now (has an item)
        nav.refresh(&s, T0 + 30 * MIN);
        let v = nav.shelf_view();
        let focused: Vec<&str> = v.tiles.iter().filter(|t| t.focused).map(|t| t.programme.id.as_str()).collect();
        assert_eq!(focused, ["c1"], "still on its programme, wherever it sits now");
        // Stays in view
        let at = v.tiles.iter().position(|t| t.focused).unwrap();
        assert!(v.tiles[at].visible);
    }

    #[test]
    fn shelf_focus_whose_programme_vanished_stays_at_its_place() {
        let mut s = state();
        let mut nav = rested(&s);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Right, T0);
        nav.on_key(&s, Key::Right, T0);
        // The focused programme is dropped from DR's list
        s.schedules.get_mut("1").unwrap().retain(|q| q.id != "c1");
        nav.refresh(&s, T0 + 1000);
        let v = nav.shelf_view();
        assert_eq!(v.tiles.iter().position(|t| t.focused), Some(7), "the tile at its place");
        assert_eq!(v.tiles[7].programme.id, "c2");
    }

    #[test]
    fn the_shelf_emptying_under_the_focus_leaves_it() {
        let mut s = state();
        let mut nav = rested(&s);
        nav.on_key(&s, Key::Right, T0);
        assert_eq!(nav.zone(), Zone::Shelf);
        s.schedules.get_mut("1").unwrap().clear();
        nav.refresh(&s, T0 + 1000);
        assert_eq!(nav.zone(), Zone::List);
        assert!(ids(&nav).is_empty());
    }

    #[test]
    fn a_fetched_guide_replaces_the_schedule_hours_in_the_shelf() {
        let mut s = state();
        let mut nav = rested(&s);
        let before = ids(&nav);
        let guide = Arc::new(vec![p("g0", 40, 50, ""), p("g1", 50, 60, "")]);
        assert!(s.set_guide("1", guide));
        nav.guide_arrived(&s, "1", T0 + 1000);
        assert_eq!(ids(&nav), ["g0", "g1"]);
        assert_ne!(before, ids(&nav));
        // A guide for another channel changes nothing
        let other = Arc::new(vec![p("z", 40, 50, "")]);
        s.set_guide("2", other);
        nav.guide_arrived(&s, "2", T0 + 1000);
        assert_eq!(ids(&nav), ["g0", "g1"]);
    }

    #[test]
    fn data_with_other_channels_keeps_the_focus_in_range() {
        let s = state();
        let mut nav = rested(&s);
        nav.set_focus(&s, 2, T0);
        let mut fewer = state();
        fewer.channels.truncate(2);
        nav.set_data(&fewer, T0 + 1);
        assert_eq!(nav.focus(), 1);
        assert!(nav.poll_preview(T0 + 151), "a new list schedules the preview");
        // The same channels again: nothing scheduled
        nav.set_data(&fewer, T0 + 10_000);
        assert!(!nav.poll_preview(T0 + 20_000));
    }

    #[test]
    fn refresh_asks_for_the_guide_only_once_the_shelf_is_ready() {
        let s = state();
        let mut nav = LiveNav::new();
        nav.set_data(&s, T0);
        assert_eq!(nav.show(&s, T0), None);
        nav.preview_now(&s, T0 + 150);
        assert_eq!(nav.refresh(&s, T0 + 30_000).as_deref(), Some("1"));
        // Danish clock does not matter here, but the ISO helper does: sanity
        assert_eq!(iso("2026-12-03T09:10:00Z"), 1_796_289_000_000);
    }
}
