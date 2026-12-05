//! Tv-guide model (`views/guide.ts`): every channel's programmes along a time axis. Up/Down change channel
//! (keeping the time), Left/Right move to the programme before or after; the 2.5-hour window follows the focus.
//! No drawing: the UI reads [`Guide::rows`], [`Guide::window_start`], [`Guide::info`] and friends, and performs the
//! effects keys return. All sizes are in layout units (1280x720, as `guide.ts`); multiply by
//! `api::schedules::LAYOUT_SCALE` (1.5) for the 1920x1080 canvas.
//!
//! The time axis is UTC milliseconds; the half-hour grid is the same in Danish time (its offset is a whole number of
//! half hours), and the marks are written in Danish time (`danish_clock`), so DST days read right: on the day clocks
//! change the axis simply has no 02:xx mark (spring) or two of them (autumn).
//!
//! Frame loop: `if guide.poll_preview(now) { let o = guide.preview_now(&state, now); ... }`; every half minute
//! `guide.update(&state, now)`; when channels or schedules change `guide.update` too; when a channel's guide arrives
//! (`LiveState::set_guide` says it is new) `guide.update` again.

use crate::api::schedules::{Programme, tile_image_url};
use crate::danish_time::{HOUR_MS, MIN_MS, danish_clock};
use crate::live::Key;
use crate::live::nav::PreviewCmd;
use crate::live::state::{LiveState, PREVIEW_MS, programme_when};

pub const HALF_HOUR_MS: i64 = 30 * MIN_MS;
/// Hours of programmes the guide fetches back and ahead (the same as the Live shelf, sharing cached guides)
pub const GUIDE_HOURS: i64 = crate::api::schedules::GUIDE_HOURS;
/// The plane's length: GUIDE_HOURS back and ahead
pub const PLANE_MS: i64 = 2 * GUIDE_HOURS * HOUR_MS;
/// Width of a minute, and the window's length in minutes (the grid is 1052 wide)
pub const PX_PER_MIN: i64 = 7;
pub const WINDOW_MIN: i64 = 150;
/// The rows: top below the hour marks, and pitch (height plus gap); logos sit 2 lower (52 in 56)
pub const ROWS_TOP: i32 = 30;
pub const LOGO_TOP: i32 = 32;
pub const ROW_PITCH: i32 = 68;
/// A cell's text inset (the CSS padding); narrower cells show no text
pub const CELL_PAD: i32 = 10;
pub const CELL_TEXT_MIN: i32 = 40;
/// Smallest cell width, and the gap between cells
pub const CELL_MIN_WIDTH: i32 = 8;
pub const CELL_GAP: i32 = 6;

/// A cell as it is laid out on the plane
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellBox {
    pub left: i32,
    pub width: i32,
    /// The title shows (not in cells narrower than 40)
    pub show_title: bool,
}

/// What a key asks the UI to do
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuideEffect {
    /// OK: `actions::pick_programme(row, &p, …)`
    Programme(usize, Programme),
    /// Blue key: `actions::more_about(row, &p, …)`
    More(usize, Programme),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuideKey {
    pub handled: bool,
    pub effect: Option<GuideEffect>,
}

/// The text above the grid for the focused programme
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuideInfo {
    /// "DR1  ·  Nu" while it is on, else the channel's name
    pub channel: String,
    pub title: String,
    /// "13:05 – 13:45  ·  40 min" / "i dag kl. 20:45 – 21:30  ·  45 min", '' for a placeholder
    pub time: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct GuideRow {
    pub channel_id: String,
    pub channel_title: String,
    /// The channel's own picture, for the preview when no programme has one
    pub channel_image: String,
    /// The list the row was built from (the channel's guide, else the Live data's); a change rebuilds the row
    source: Vec<Programme>,
    /// The cells' programmes (DRTV Ekstra with nothing on: one placeholder across the plane)
    pub programmes: Vec<Programme>,
    /// The cell marked as on now (None: none)
    pub now_at: Option<usize>,
}

/// A cell whose title is moved to the window's edge: a programme that began before the window keeps its title in view
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pinned {
    pub row: usize,
    pub cell: usize,
    /// The cell's left padding: `CELL_PAD` plus how far the window has moved into the cell
    pub padding_left: i32,
}

/// What an update did
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Update {
    /// The cells were rebuilt (redraw all); otherwise only marks and texts changed
    pub rebuilt: bool,
    /// The focused cell changed
    pub focus_moved: bool,
}

/// The preview box after a rest: what picture to show, and whether to play the channel small
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuidePreview {
    /// The programme's picture, else the channel's (416x234 layout units); '' for none
    pub image_url: String,
    pub command: Option<PreviewCmd>,
}

#[derive(Debug, Clone, Default)]
pub struct Guide {
    rows: Vec<GuideRow>,
    /// Where the plane's x = 0 is in time
    origin: i64,
    /// 0 until first built
    window_start: i64,
    row: usize,
    cell: usize,
    /// The focused time (kept when Up/Down change channel); None: now, following the clock (initially, and on a
    /// programme on now)
    aim: Option<i64>,
    /// The preview was asked to play (the focused programme is on now and the channel on air)
    previewing: bool,
    shown: bool,
    has_focus: bool,
    preview_due: Option<i64>,
    preview_running: bool,
}

/// px from the plane's start for a time (Math.round: halves up)
fn x_at(origin: i64, ms: i64) -> i32 {
    ((ms - origin) as f64 / MIN_MS as f64 * PX_PER_MIN as f64 + 0.5).floor() as i32
}

/// The plane's start: the half hour GUIDE_HOURS back
pub fn origin_for(now_ms: i64) -> i64 {
    (now_ms - GUIDE_HOURS * HOUR_MS).div_euclid(HALF_HOUR_MS) * HALF_HOUR_MS
}

/// The cell of a list covering `t`, else the first after it, else the last
fn cell_at(list: &[Programme], t: i64) -> usize {
    list.iter().position(|p| p.end > t).unwrap_or(list.len().saturating_sub(1))
}

impl Guide {
    pub fn new() -> Guide {
        Guide { has_focus: true, ..Guide::default() }
    }

    // ---- state for drawing

    /// The focused channel row
    pub fn focus(&self) -> usize {
        self.row
    }

    pub fn focused_cell(&self) -> usize {
        self.cell
    }

    pub fn rows(&self) -> &[GuideRow] {
        &self.rows
    }

    pub fn origin(&self) -> i64 {
        self.origin
    }

    pub fn window_start(&self) -> i64 {
        self.window_start
    }

    /// The plane's x offset for the window: move the plane to `-x(window_start)` (animate or jump)
    pub fn plane_offset(&self) -> i32 {
        -self.x(self.window_start)
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn at_top(&self) -> bool {
        self.row == 0
    }

    pub fn preview_running(&self) -> bool {
        self.preview_running
    }

    /// Whether the preview was asked to play, as of the last [`preview_now`](Self::preview_now)
    pub fn previewing(&self) -> bool {
        self.previewing
    }

    /// The focus mark shows on the focused cell (the menu does not have the focus)
    pub fn cell_focused(&self, row: usize, cell: usize) -> bool {
        self.has_focus && row == self.row && cell == self.cell
    }

    /// px from the plane's start for a time
    pub fn x(&self, ms: i64) -> i32 {
        x_at(self.origin, ms)
    }

    /// The now line's x
    pub fn now_line_x(&self, now_ms: i64) -> i32 {
        self.x(now_ms)
    }

    /// The now line's height: down through all rows
    pub fn now_line_height(&self) -> i32 {
        ROWS_TOP + self.rows.len() as i32 * ROW_PITCH
    }

    /// Top of row `i`'s cells and of its logo
    pub fn row_top(i: usize) -> i32 {
        ROWS_TOP + i as i32 * ROW_PITCH
    }

    pub fn logo_top(i: usize) -> i32 {
        LOGO_TOP + i as i32 * ROW_PITCH
    }

    /// The half-hour marks along the top of the plane: (x, "hh:mm" Danish)
    pub fn head_marks(&self) -> Vec<(i32, String)> {
        (0..PLANE_MS / HALF_HOUR_MS)
            .map(|k| self.origin + k * HALF_HOUR_MS)
            .map(|t| (self.x(t), danish_clock(t)))
            .collect()
    }

    /// Where a programme's cell sits and whether its title fits
    pub fn cell_box(&self, p: &Programme) -> CellBox {
        let left = self.x(p.start).max(0);
        let width = (self.x(p.end) - left - CELL_GAP).max(CELL_MIN_WIDTH);
        CellBox { left, width, show_title: width >= CELL_TEXT_MIN }
    }

    /// The cells whose title is padded to the window's edge (programmes that began before the window)
    pub fn pinned(&self) -> Vec<Pinned> {
        let mut out = Vec::new();
        for (i, r) in self.rows.iter().enumerate() {
            let at = cell_at(&r.programmes, self.window_start);
            if let Some(p) = r.programmes.get(at) {
                // Not when too little of it is left in the window for its title
                if p.start < self.window_start && self.x(p.end) - self.x(self.window_start) - CELL_GAP >= CELL_TEXT_MIN {
                    out.push(Pinned { row: i, cell: at, padding_left: CELL_PAD + self.x(self.window_start) - self.x(p.start).max(0) });
                }
            }
        }
        out
    }

    pub fn focused_programme(&self) -> Option<&Programme> {
        self.rows.get(self.row).and_then(|r| r.programmes.get(self.cell))
    }

    /// The focused programme's text above the grid
    pub fn info(&self, now_ms: i64) -> GuideInfo {
        let Some(r) = self.rows.get(self.row) else { return GuideInfo::default() };
        // A channel without programmes: its name only
        let p = r.programmes.get(self.cell);
        let on = p.is_some_and(|p| p.start <= now_ms && now_ms < p.end);
        let real = p.is_some_and(|p| !p.start_clock.is_empty());
        GuideInfo {
            channel: format!("{}{}", r.channel_title, if on && real { "  ·  Nu" } else { "" }),
            title: p.map(|p| p.title.clone()).unwrap_or_default(),
            time: p.filter(|_| real).map(|p| programme_when(p, now_ms)).unwrap_or_default(),
            text: p.map(|p| p.description.clone()).unwrap_or_default(),
        }
    }

    // ---- data and visibility

    /// The guide shows: rebuilt if needed, focus on the focused channel at now
    pub fn show(&mut self, state: &LiveState, now_ms: i64) -> Update {
        self.shown = true;
        let u = self.update(state, now_ms);
        self.preview_soon(now_ms);
        u
    }

    /// Hidden: stop the preview
    pub fn hide(&mut self) -> PreviewCmd {
        self.shown = false;
        self.preview_due = None;
        PreviewCmd::Stop
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.has_focus = focused;
    }

    /// Call every half minute, and when channels, schedules or a channel's guide changed (and on show). Rebuilds when
    /// a row's programmes changed or the plane's start moved; otherwise moves the marks and the focus with the clock.
    /// While hidden it does nothing (show() brings it up to date).
    pub fn update(&mut self, state: &LiveState, now_ms: i64) -> Update {
        if !self.shown {
            return Update::default();
        }
        let channels = &state.channels;
        let mut rebuild = origin_for(now_ms) != self.origin || channels.len() != self.rows.len();
        for (i, c) in channels.iter().enumerate() {
            if rebuild {
                break;
            }
            rebuild = self.rows[i].channel_id != c.id || self.rows[i].source != state.programmes_for(c);
        }
        if rebuild { self.build(state, now_ms) } else { self.refresh(state, now_ms) }
    }

    /// Builds the rows; the focus stays on its channel and time (the preview continues when it is the same programme)
    fn build(&mut self, state: &LiveState, now_ms: i64) -> Update {
        let was = self.focused_programme().cloned();
        self.origin = origin_for(now_ms);
        if self.window_start == 0 {
            self.window_start = (now_ms - HALF_HOUR_MS).div_euclid(HALF_HOUR_MS) * HALF_HOUR_MS;
        }
        self.rows = state
            .channels
            .iter()
            .map(|c| {
                let source = state.programmes_for(c).to_vec();
                let mut programmes = source.clone();
                if programmes.is_empty() && !c.off_air.is_empty() {
                    // DRTV Ekstra with nothing on: one cell saying so, across the plane
                    programmes.push(Programme {
                        id: format!("off-{}", c.id),
                        channel_id: c.id.clone(),
                        start: self.origin,
                        end: self.origin + PLANE_MS,
                        title: c.off_air.clone(),
                        ..Default::default()
                    });
                }
                GuideRow {
                    channel_id: c.id.clone(),
                    channel_title: c.title.clone(),
                    channel_image: c.image.clone(),
                    source,
                    programmes,
                    now_at: None,
                }
            })
            .collect();
        self.mark_now(now_ms);
        self.row = self.row.min(self.rows.len().saturating_sub(1));
        self.cell = self.rows.get(self.row).map_or(0, |r| cell_at(&r.programmes, self.aim_at(now_ms)));
        let is = self.focused_programme();
        let same = matches!((&was, is), (Some(w), Some(i)) if w.id == i.id && w.channel_id == i.channel_id);
        let keep = same && self.wants_preview(state, now_ms) == self.previewing;
        self.focus_moved(now_ms, keep);
        Update { rebuilt: true, focus_moved: true }
    }

    /// Every half minute: moves the marks and the focus with the clock (when it is at now); the preview when the
    /// focused programme began or ended
    fn refresh(&mut self, state: &LiveState, now_ms: i64) -> Update {
        self.mark_now(now_ms);
        let at = self.rows.get(self.row).map_or(0, |r| cell_at(&r.programmes, self.aim_at(now_ms)));
        if at != self.cell {
            self.cell = at;
            self.focus_moved(now_ms, false);
            return Update { rebuilt: false, focus_moved: true };
        }
        if self.wants_preview(state, now_ms) != self.previewing {
            self.preview_soon(now_ms);
        }
        Update::default()
    }

    /// The time the focus is at
    fn aim_at(&self, now_ms: i64) -> i64 {
        self.aim.unwrap_or(now_ms)
    }

    /// Whether the preview plays: the focused programme is on now and its channel on air
    fn wants_preview(&self, state: &LiveState, now_ms: i64) -> bool {
        match (self.focused_programme(), state.channels.get(self.row)) {
            (Some(p), Some(c)) => p.start <= now_ms && now_ms < p.end && state.on_air(c, now_ms),
            _ => false,
        }
    }

    /// Marks each row's programme on now (a placeholder is never "now")
    fn mark_now(&mut self, now_ms: i64) {
        for r in &mut self.rows {
            let mut at = None;
            let mut j = r.now_at.unwrap_or(0);
            while j < r.programmes.len() && r.programmes[j].start <= now_ms {
                if now_ms < r.programmes[j].end && !r.programmes[j].start_clock.is_empty() {
                    at = Some(j);
                    break;
                }
                j += 1;
            }
            r.now_at = at;
        }
    }

    /// After a focus move: the window follows the focus (it only moves when the focused programme leaves it), and
    /// the preview is scheduled (`keep_preview`: the same programme as before a rebuild)
    fn focus_moved(&mut self, now_ms: i64, keep_preview: bool) {
        if let Some(p) = self.focused_programme() {
            let (start, end) = (p.start, p.end);
            let window_end = self.window_start + WINDOW_MIN * MIN_MS;
            if start < self.window_start && end <= self.window_start + HALF_HOUR_MS {
                self.window_start = start.div_euclid(HALF_HOUR_MS) * HALF_HOUR_MS;
            } else if start >= window_end - HALF_HOUR_MS {
                self.window_start = start.div_euclid(HALF_HOUR_MS) * HALF_HOUR_MS - HALF_HOUR_MS;
            }
        }
        if !keep_preview {
            self.preview_soon(now_ms);
        }
    }

    // ---- focus and keys

    /// Focus to channel row `index` (clamped), at the same time. Before the rows are built it is just remembered
    /// (the guide starts on this channel).
    pub fn set_focus(&mut self, index: usize, now_ms: i64) -> Update {
        if self.rows.is_empty() {
            self.row = index;
            return Update::default();
        }
        let next = index.min(self.rows.len() - 1);
        if next == self.row {
            return Update::default();
        }
        self.row = next;
        self.cell = cell_at(&self.rows[next].programmes, self.aim_at(now_ms));
        self.focus_moved(now_ms, false);
        Update { rebuilt: false, focus_moved: true }
    }

    pub fn on_key(&mut self, key: Key, now_ms: i64) -> GuideKey {
        let p = self.focused_programme().cloned();
        let handled = |effect| GuideKey { handled: true, effect };
        match key {
            Key::Up => {
                if self.row == 0 {
                    return GuideKey::default();
                }
                self.set_focus(self.row - 1, now_ms);
                handled(None)
            }
            Key::Down => {
                self.set_focus(self.row + 1, now_ms);
                handled(None)
            }
            Key::Left | Key::Right => {
                let len = self.rows.get(self.row).map_or(0, |r| r.programmes.len());
                if len > 0 {
                    let next = if key == Key::Left { self.cell.saturating_sub(1) } else { (self.cell + 1).min(len - 1) };
                    if next != self.cell {
                        self.cell = next;
                        let q = &self.rows[self.row].programmes[next];
                        // On now: the focus follows the clock again
                        self.aim = if q.start <= now_ms && now_ms < q.end { None } else { Some(q.start) };
                        self.focus_moved(now_ms, false);
                    }
                }
                handled(None)
            }
            Key::Ok => handled(p.map(|p| GuideEffect::Programme(self.row, p))),
            Key::Blue | Key::Hold => {
                // A held OK on nothing is not handled here, so it acts as OK
                let h = p.is_some() || key == Key::Blue;
                GuideKey { handled: h, effect: p.map(|p| GuideEffect::More(self.row, p)) }
            }
            _ => GuideKey::default(),
        }
    }

    // ---- the preview

    /// Schedules the preview for when the focus rests (the channel plays when the focused programme is on now)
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

    /// The preview picture, and play the channel small when the focused programme is on now and the channel on air
    /// (else stop). Only while shown (and, for the caller, not in the background).
    pub fn preview_now(&mut self, state: &LiveState, now_ms: i64) -> GuidePreview {
        self.preview_due = None;
        if !self.shown {
            return GuidePreview::default();
        }
        let Some(r) = self.rows.get(self.row) else { return GuidePreview::default() };
        let image = self.focused_programme().map(|p| p.image.as_str()).filter(|i| !i.is_empty()).unwrap_or(&r.channel_image);
        let image_url = if image.is_empty() { String::new() } else { tile_image_url(image, 416, 234) };
        self.previewing = self.wants_preview(state, now_ms);
        self.preview_running = false;
        let command = if self.previewing { PreviewCmd::Play(self.row) } else { PreviewCmd::Stop };
        GuidePreview { image_url, command: Some(command) }
    }

    /// The player's report that the preview's picture runs (or gave up); ignored for another row
    pub fn set_preview_running(&mut self, index: usize, running: bool) {
        if self.shown && self.row == index {
            self.preview_running = running;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::Channel;
    use crate::api::schedules::tests::iso;
    use crate::danish_time::{from_danish_local, parse_iso};
    use std::sync::Arc;

    const MIN: i64 = MIN_MS;

    fn t(s: &str) -> i64 {
        iso(s)
    }

    fn p(id: &str, ch: &str, start: i64, end: i64) -> Programme {
        Programme {
            id: id.into(),
            channel_id: ch.into(),
            start,
            end,
            start_clock: danish_clock(start),
            end_clock: danish_clock(end),
            title: id.into(),
            description: format!("om {id}"),
            image: if id.starts_with('n') { String::new() } else { format!("https://x/{id}.jpg") },
            ..Default::default()
        }
    }

    fn ch(id: &str, off_air: &str) -> Channel {
        Channel { id: id.into(), title: format!("K{id}"), image: format!("https://x/ch{id}.jpg"), off_air: off_air.into(), ..Default::default() }
    }

    /// 10:00 UTC (11:00 CET). A: 09:00-10:30 a0, 10:30-11:00 a1, 11:00-12:00 a2, 12:00-14:00 a3; also 06:00-09:00 a_old.
    /// B: 09:30-10:15 b0, 10:15-10:45 b1, 10:45-11:30 b2. C (off air text): nothing.
    fn state(now: i64) -> LiveState {
        let h = |hh: i64, mm: i64| (now.div_euclid(HOUR_MS) * HOUR_MS) + (hh - 10) * HOUR_MS + mm * MIN;
        let mut s = LiveState::with(vec![ch("A", ""), ch("B", ""), ch("C", "Intet")], Default::default());
        s.schedules.insert(
            "A".into(),
            vec![
                p("a_old", "A", h(6, 0), h(9, 0)),
                p("a0", "A", h(9, 0), h(10, 30)),
                p("a1", "A", h(10, 30), h(11, 0)),
                p("a2", "A", h(11, 0), h(12, 0)),
                p("a3", "A", h(12, 0), h(14, 0)),
            ],
        );
        s.schedules.insert("B".into(), vec![p("b0", "B", h(9, 30), h(10, 15)), p("b1", "B", h(10, 15), h(10, 45)), p("b2", "B", h(10, 45), h(11, 30))]);
        s
    }

    const NOW: i64 = 1_796_292_000_000; // 2026-12-03T10:00:00Z
    fn shown() -> (Guide, LiveState) {
        let s = state(NOW);
        let mut g = Guide::new();
        g.show(&s, NOW);
        (g, s)
    }

    #[test]
    fn now_constant_is_ten_utc() {
        assert_eq!(NOW, t("2026-12-03T10:00:00Z"));
    }

    #[test]
    fn origin_is_the_half_hour_six_hours_back() {
        assert_eq!(origin_for(t("2026-12-03T10:00:00Z")), t("2026-12-03T04:00:00Z"));
        assert_eq!(origin_for(t("2026-12-03T10:29:59Z")), t("2026-12-03T04:00:00Z"));
        assert_eq!(origin_for(t("2026-12-03T10:30:00Z")), t("2026-12-03T04:30:00Z"));
        assert_eq!(origin_for(t("2026-12-03T10:30:01Z")), t("2026-12-03T04:30:00Z"));
    }

    #[test]
    fn x_is_seven_pixels_a_minute_rounded_half_up() {
        let (g, _) = shown();
        assert_eq!(g.x(g.origin()), 0);
        assert_eq!(g.x(g.origin() + 90 * MIN), 630);
        assert_eq!(g.x(g.origin() + 30_000), 4, "3.5 rounds up");
        assert_eq!(g.x(g.origin() + 29_999), 3);
        assert_eq!(g.x(NOW), 6 * 60 * 7);
        assert_eq!(g.now_line_x(NOW), 2520);
        assert_eq!(g.x(g.origin() - MIN), -7);
    }

    #[test]
    fn head_marks_are_half_hours_in_danish_time() {
        let (g, _) = shown();
        let marks = g.head_marks();
        assert_eq!(marks.len(), 24);
        assert_eq!(marks[0], (0, "05:00".to_string()), "04:00 UTC is 05:00 in Denmark in winter");
        assert_eq!(marks[1], (210, "05:30".to_string()));
        assert_eq!(marks[23].1, "16:30");
    }

    #[test]
    fn head_marks_on_the_spring_forward_day_skip_two_oclock() {
        // 2026-03-29: 01:00 UTC is when clocks go 02:00 -> 03:00. Now 08:00 UTC: origin 02:00 UTC = 04:00 CEST.
        // Take now = 05:00 UTC so the plane starts at 23:00 UTC on the 28th and crosses the change.
        let now = t("2026-03-29T05:00:00Z");
        let mut g = Guide::new();
        g.show(&state(now), now);
        let labels: Vec<String> = g.head_marks().into_iter().map(|m| m.1).collect();
        let at = labels.iter().position(|l| l == "01:30").unwrap();
        assert_eq!(labels[at + 1], "03:00", "no 02:xx mark: {labels:?}");
        assert!(!labels.iter().any(|l| l.starts_with("02:")), "{labels:?}");
        // Still evenly spaced in px: marks are 210 apart
        let xs: Vec<i32> = g.head_marks().into_iter().map(|m| m.0).collect();
        assert!(xs.windows(2).all(|w| w[1] - w[0] == 210));
    }

    #[test]
    fn head_marks_on_the_fall_back_day_repeat_two_oclock() {
        // 2026-10-25: 01:00 UTC is when clocks go 03:00 -> 02:00. Now 04:00 UTC: plane 22:00 UTC (24th) to 10:00 UTC
        let now = t("2026-10-25T04:00:00Z");
        let mut g = Guide::new();
        g.show(&state(now), now);
        let labels: Vec<String> = g.head_marks().into_iter().map(|m| m.1).collect();
        assert_eq!(labels.iter().filter(|l| *l == "02:00").count(), 2, "{labels:?}");
        assert_eq!(labels.iter().filter(|l| *l == "02:30").count(), 2, "{labels:?}");
        assert_eq!(labels[0], "00:00");
    }

    #[test]
    fn programmes_across_the_change_keep_their_true_length_on_the_plane() {
        // A programme 00:30-04:00 local on the spring day is 2.5 hours (150 min), not 3.5
        let start = from_danish_local(2026, 3, 29, 0, 30);
        let end = from_danish_local(2026, 3, 29, 4, 0);
        assert_eq!(end - start, 150 * MIN);
        let now = start + 10 * MIN;
        let mut s = LiveState::with(vec![ch("A", "")], Default::default());
        s.schedules.insert("A".into(), vec![p("night", "A", start, end)]);
        let mut g = Guide::new();
        g.show(&s, now);
        let b = g.cell_box(&g.rows()[0].programmes[0]);
        assert_eq!(b.left + b.width + CELL_GAP, g.x(end).max(0));
        assert_eq!(g.x(end) - g.x(start), 150 * 7);
    }

    #[test]
    fn cell_boxes() {
        let (g, _) = shown();
        let a0 = &g.rows()[0].programmes[1]; // 09:00-10:30 UTC, origin 04:00
        let b = g.cell_box(a0);
        assert_eq!(b.left, 5 * 60 * 7);
        assert_eq!(b.width, 90 * 7 - 6);
        assert!(b.show_title);
        // Began before the plane: starts at 0
        let early = p("e", "A", g.origin() - 60 * MIN, g.origin() + 30 * MIN);
        let b = g.cell_box(&early);
        assert_eq!((b.left, b.width), (0, 30 * 7 - 6));
        // Short: no title; very short: minimum width
        let short = p("s", "A", NOW, NOW + 6 * MIN);
        let b = g.cell_box(&short);
        assert_eq!(b.width, 42 - 6);
        assert!(!b.show_title);
        let tiny = p("t", "A", NOW, NOW + MIN);
        assert_eq!(g.cell_box(&tiny).width, CELL_MIN_WIDTH);
        let edge = p("w", "A", NOW, NOW + 7 * MIN + 0); // 49 - 6 = 43 >= 40
        assert!(g.cell_box(&edge).show_title);
        let edge2 = p("w2", "A", NOW, NOW + 6 * MIN + 30_000); // 45.5 -> 46 - 6 = 40
        assert!(g.cell_box(&edge2).show_title);
    }

    #[test]
    fn first_build_focuses_what_is_on_now_and_places_the_window() {
        let (g, _) = shown();
        assert_eq!(g.focus(), 0);
        assert_eq!(g.focused_cell(), 1);
        assert_eq!(g.focused_programme().unwrap().id, "a0");
        // The window starts at the half hour before now: 09:30 UTC; a0 (from 09:00) began before it but runs on
        assert_eq!(g.window_start(), t("2026-12-03T09:30:00Z"));
        assert_eq!(g.plane_offset(), -(5 * 60 + 30) * 7);
        assert_eq!(g.now_line_height(), ROWS_TOP + 3 * ROW_PITCH);
        assert_eq!(Guide::row_top(2), 30 + 136);
        assert_eq!(Guide::logo_top(1), 32 + 68);
        assert_eq!(g.rows().iter().map(|r| r.now_at).collect::<Vec<_>>(), [Some(1), Some(0), None], "the placeholder is never now");
        assert!(g.cell_focused(0, 1) && !g.cell_focused(0, 0));
    }

    #[test]
    fn pinned_titles_for_programmes_that_began_before_the_window() {
        let (g, _) = shown();
        let pins = g.pinned();
        // a0 began 09:00, window at 09:30: 30 min = 210 px in; the placeholder across the plane too; b0 starts at the window
        assert_eq!(pins.len(), 2);
        assert_eq!(pins[0], Pinned { row: 0, cell: 1, padding_left: CELL_PAD + 210 });
        assert_eq!(pins[1].row, 2);
        assert_eq!(pins[1].padding_left, CELL_PAD + g.x(g.window_start()));
    }

    #[test]
    fn pin_is_skipped_when_little_of_the_cell_is_left() {
        let mut s = state(NOW);
        // A programme 09:00-09:35 (5 min = 35 px - 6 = 29 < 40 left after the window's 09:30)
        s.schedules.insert("A".into(), vec![p("x1", "A", t("2026-12-03T09:00:00Z"), t("2026-12-03T09:35:00Z")), p("x2", "A", t("2026-12-03T09:35:00Z"), t("2026-12-03T12:00:00Z"))]);
        let mut g = Guide::new();
        g.show(&s, NOW);
        assert!(g.pinned().iter().all(|p| p.row != 0));
    }

    #[test]
    fn placeholder_for_a_scheduled_only_channel_with_nothing_on() {
        let (g, _) = shown();
        let c = &g.rows()[2];
        assert_eq!(c.programmes.len(), 1);
        assert_eq!(c.programmes[0].id, "off-C");
        assert_eq!(c.programmes[0].title, "Intet");
        assert_eq!((c.programmes[0].start, c.programmes[0].end), (g.origin(), g.origin() + PLANE_MS));
        // Not for an ordinary channel
        let mut s = state(NOW);
        s.schedules.clear();
        let mut g = Guide::new();
        g.show(&s, NOW);
        assert!(g.rows()[0].programmes.is_empty());
        assert_eq!(g.rows()[2].programmes.len(), 1);
        assert_eq!(g.focused_programme(), g.rows()[0].programmes.first());
    }

    #[test]
    fn left_and_right_walk_the_programmes_and_follow_the_window() {
        let (mut g, _) = shown();
        // Right to a1 (10:30): not on now, so the focus is aimed at its start
        let k = g.on_key(Key::Right, NOW);
        assert!(k.handled && k.effect.is_none());
        assert_eq!(g.focused_programme().unwrap().id, "a1");
        assert_eq!(g.window_start(), t("2026-12-03T09:30:00Z"), "still in the window");
        g.on_key(Key::Right, NOW); // a2 11:00
        assert_eq!(g.window_start(), t("2026-12-03T09:30:00Z"));
        g.on_key(Key::Right, NOW); // a3 12:00 >= window end 12:00 - 30 min
        assert_eq!(g.focused_programme().unwrap().id, "a3");
        assert_eq!(g.window_start(), t("2026-12-03T11:30:00Z"));
        // Right at the end: stays, handled
        let k = g.on_key(Key::Right, NOW);
        assert!(k.handled);
        assert_eq!(g.focused_programme().unwrap().id, "a3");
        // Down keeps the time (12:00): B has nothing then, so its last programme
        g.on_key(Key::Down, NOW);
        assert_eq!((g.focus(), g.focused_programme().unwrap().id.as_str()), (1, "b2"));
        // Up again: back at 12:00 on A
        g.on_key(Key::Up, NOW);
        assert_eq!(g.focused_programme().unwrap().id, "a3");
        // Left to a2, a1, a0: a0 is on now, so the focus follows the clock again
        g.on_key(Key::Left, NOW);
        assert_eq!(g.focused_programme().unwrap().id, "a2");
        g.on_key(Key::Left, NOW);
        g.on_key(Key::Left, NOW);
        assert_eq!(g.focused_programme().unwrap().id, "a0");
        g.on_key(Key::Down, NOW);
        assert_eq!(g.focused_programme().unwrap().id, "b0", "at now: the programme on now in B");
    }

    #[test]
    fn up_and_down_keep_the_time_not_the_cell() {
        let (mut g, _) = shown();
        g.on_key(Key::Right, NOW); // a1 from 10:30
        g.on_key(Key::Down, NOW);
        assert_eq!(g.focused_programme().unwrap().id, "b1", "10:30 falls in b1 (10:15-10:45)");
        g.on_key(Key::Down, NOW);
        assert_eq!(g.focused_programme().unwrap().id, "off-C");
        let k = g.on_key(Key::Down, NOW);
        assert!(k.handled, "Down at the last channel is handled and stays");
        assert_eq!(g.focus(), 2);
    }

    #[test]
    fn going_back_moves_the_window_back() {
        let (mut g, _) = shown();
        g.on_key(Key::Left, NOW); // a_old 06:00-09:00: ended before the window began + 30 min
        assert_eq!(g.focused_programme().unwrap().id, "a_old");
        assert_eq!(g.window_start(), t("2026-12-03T06:00:00Z"));
        let k = g.on_key(Key::Left, NOW);
        assert!(k.handled, "at the first programme: handled, no move");
        assert_eq!(g.focused_programme().unwrap().id, "a_old");
    }

    #[test]
    fn up_from_the_top_is_left_to_the_menu() {
        let (mut g, _) = shown();
        assert!(g.at_top());
        assert_eq!(g.on_key(Key::Up, NOW), GuideKey::default());
        assert_eq!(g.on_key(Key::Back, NOW), GuideKey::default());
        assert_eq!(g.on_key(Key::ChUp, NOW), GuideKey::default());
    }

    #[test]
    fn ok_blue_and_hold() {
        let (mut g, _) = shown();
        match g.on_key(Key::Ok, NOW).effect {
            Some(GuideEffect::Programme(0, p)) => assert_eq!(p.id, "a0"),
            other => panic!("{other:?}"),
        }
        match g.on_key(Key::Blue, NOW).effect {
            Some(GuideEffect::More(0, p)) => assert_eq!(p.id, "a0"),
            other => panic!("{other:?}"),
        }
        assert!(g.on_key(Key::Hold, NOW).handled);
        // No rows: OK and Down are taken, blue is taken, HOLD is not (acts as OK), Up is the menu's
        let mut empty = Guide::new();
        assert!(!empty.on_key(Key::Up, NOW).handled);
        assert_eq!(empty.on_key(Key::Ok, NOW), GuideKey { handled: true, effect: None });
        assert_eq!(empty.on_key(Key::Blue, NOW), GuideKey { handled: true, effect: None });
        assert_eq!(empty.on_key(Key::Hold, NOW), GuideKey { handled: false, effect: None });
        assert!(empty.on_key(Key::Left, NOW).handled);
        assert!(empty.on_key(Key::Down, NOW).handled);
    }

    #[test]
    fn info_text_above_the_grid() {
        let (mut g, _) = shown();
        let i = g.info(NOW);
        assert_eq!(i.channel, "KA  ·  Nu");
        assert_eq!(i.title, "a0");
        assert_eq!(i.time, "10:00 – 11:30  ·  1 t 30 min");
        assert_eq!(i.text, "om a0");
        g.on_key(Key::Right, NOW);
        g.on_key(Key::Right, NOW); // a2: 11:00Z = 12:00 local, 1 h
        let i = g.info(NOW);
        assert_eq!(i.channel, "KA");
        assert_eq!(i.time, "i dag kl. 12:00 – 13:00  ·  1 t");
        // The placeholder: name and its text only
        g.set_focus(2, NOW);
        assert_eq!(g.info(NOW), GuideInfo { channel: "KC".into(), title: "Intet".into(), time: String::new(), text: String::new() });
        assert_eq!(Guide::new().info(NOW), GuideInfo::default());
    }

    #[test]
    fn the_clock_moves_the_focus_when_it_follows_now() {
        let (mut g, s) = shown();
        g.set_focus(1, NOW); // B: b0 on now
        assert_eq!(g.focused_programme().unwrap().id, "b0");
        // 10:14:59: same programme, same half hour: nothing
        assert_eq!(g.update(&s, NOW + 14 * MIN + 59_000), Update::default());
        // 10:15: b1 begins; the plane's origin has not moved yet (04:15 floors to 04:00)
        let u = g.update(&s, NOW + 15 * MIN);
        assert_eq!(u, Update { rebuilt: false, focus_moved: true });
        assert_eq!(g.focused_programme().unwrap().id, "b1");
        assert_eq!(g.rows()[1].now_at, Some(1));
        // 10:30: the plane's origin moves: a rebuild, on the same channel and programme (b1 until 10:45)
        let u = g.update(&s, NOW + 30 * MIN);
        assert!(u.rebuilt);
        assert_eq!(g.origin(), t("2026-12-03T04:30:00Z"));
        assert_eq!((g.focus(), g.focused_programme().unwrap().id.as_str()), (1, "b1"));
    }

    #[test]
    fn an_aimed_focus_does_not_follow_the_clock() {
        let (mut g, s) = shown();
        g.on_key(Key::Right, NOW); // a1, aimed at 10:30
        g.update(&s, NOW + 40 * MIN);
        assert_eq!(g.focused_programme().unwrap().id, "a1");
    }

    #[test]
    fn rebuilds_only_when_programmes_change() {
        let (mut g, mut s) = shown();
        let before = g.rows().len();
        // The same programmes in a fetched guide: no rebuild
        let same = Arc::new(s.schedules["A"].clone());
        s.set_guide("A", same);
        assert_eq!(g.update(&s, NOW + MIN), Update::default());
        // A different list: rebuild, focus stays on its channel (and time)
        g.set_focus(1, NOW);
        let new = Arc::new(vec![p("g0", "A", t("2026-12-03T08:00:00Z"), t("2026-12-03T20:00:00Z"))]);
        s.set_guide("A", new);
        let u = g.update(&s, NOW + MIN);
        assert!(u.rebuilt);
        assert_eq!(g.focus(), 1);
        assert_eq!(g.rows()[0].programmes[0].id, "g0");
        assert_eq!(g.rows().len(), before);
        // More channels: rebuild
        s.channels.push(ch("D", ""));
        assert!(g.update(&s, NOW + MIN).rebuilt);
        assert_eq!(g.rows().len(), 4);
    }

    #[test]
    fn focus_before_the_rows_exist_is_remembered() {
        let s = state(NOW);
        let mut g = Guide::new();
        g.set_focus(2, NOW);
        g.show(&s, NOW);
        assert_eq!(g.focus(), 2);
        let mut g = Guide::new();
        g.set_focus(99, NOW);
        g.show(&s, NOW);
        assert_eq!(g.focus(), 2, "clamped when the rows come");
    }

    #[test]
    fn hidden_guide_does_nothing() {
        let s = state(NOW);
        let mut g = Guide::new();
        assert_eq!(g.update(&s, NOW), Update::default());
        assert!(g.rows().is_empty());
        g.show(&s, NOW);
        assert_eq!(g.hide(), PreviewCmd::Stop);
        assert!(!g.poll_preview(NOW + 10_000));
        assert_eq!(g.preview_now(&s, NOW), GuidePreview::default());
    }

    #[test]
    fn preview_plays_only_for_a_programme_on_now_on_an_air_channel() {
        let (mut g, s) = shown();
        assert!(!g.poll_preview(NOW + PREVIEW_MS - 1));
        assert!(g.poll_preview(NOW + PREVIEW_MS));
        let o = g.preview_now(&s, NOW + PREVIEW_MS);
        assert_eq!(o.command, Some(PreviewCmd::Play(0)));
        assert_eq!(o.image_url, "https://x/a0.jpg");
        assert!(g.previewing());
        g.set_preview_running(0, true);
        assert!(g.preview_running());
        g.set_preview_running(1, false);
        assert!(g.preview_running());
        // Moving to a programme later today: its picture, no playing
        g.on_key(Key::Right, NOW);
        assert!(!g.preview_running());
        let o = g.preview_now(&s, NOW + 1000);
        assert_eq!((o.command, o.image_url.as_str()), (Some(PreviewCmd::Stop), "https://x/a1.jpg"));
        assert!(!g.previewing());
        // The off-air channel with its placeholder: the channel's picture, stopped
        g.set_focus(2, NOW);
        let o = g.preview_now(&s, NOW + 2000);
        assert_eq!((o.command, o.image_url.as_str()), (Some(PreviewCmd::Stop), "https://x/chC.jpg"));
        // A programme without a picture falls back to the channel's too
        let mut s2 = state(NOW);
        s2.schedules.get_mut("B").unwrap()[0].image.clear();
        let mut g2 = Guide::new();
        g2.show(&s2, NOW);
        g2.set_focus(1, NOW);
        assert_eq!(g2.preview_now(&s2, NOW).image_url, "https://x/chB.jpg");
    }

    #[test]
    fn preview_is_rescheduled_when_the_focused_programme_begins_or_ends() {
        let (mut g, s) = shown();
        g.set_focus(1, NOW);
        g.poll_preview(NOW + 1000);
        g.preview_now(&s, NOW + 1000);
        assert!(g.previewing());
        // Same programme, nothing due
        g.update(&s, NOW + 5 * MIN);
        assert!(!g.poll_preview(NOW + 5 * MIN + 1000));
        // b0 ends 10:15: the cell moves (focus follows the clock), so the preview is due again
        let u = g.update(&s, NOW + 15 * MIN);
        assert!(u.focus_moved);
        assert!(g.poll_preview(NOW + 15 * MIN + PREVIEW_MS));
    }

    #[test]
    fn rebuild_keeps_a_running_preview_for_the_same_programme() {
        let (mut g, s) = shown();
        g.poll_preview(NOW + 1000);
        g.preview_now(&s, NOW + 1000);
        assert!(g.previewing());
        // Half an hour on: origin moves, rebuild, a0 still (until 10:30 exactly: not yet) on now
        g.update(&s, NOW + 29 * MIN);
        let u = g.update(&s, NOW + 30 * MIN);
        assert!(u.rebuilt, "origin moved at 10:30");
        // a0 ended at 10:30 so this is a different programme: the preview is due
        assert!(g.poll_preview(NOW + 31 * MIN));
    }

    #[test]
    fn cell_marks_follow_the_clock() {
        let (mut g, s) = shown();
        assert_eq!(g.rows()[0].now_at, Some(1));
        g.update(&s, NOW + 31 * MIN);
        assert_eq!(g.rows()[0].now_at, Some(2));
        g.update(&s, NOW + 5 * HOUR_MS);
        assert_eq!(g.rows()[0].now_at, None, "after the last programme");
        assert_eq!(g.rows()[1].now_at, None);
    }

    #[test]
    fn works_with_programme_times_parsed_from_dr() {
        // Round trip through the real parser: a spring-day schedule with the clock change inside a programme
        let json = r#"[{"channelId":"A","schedules":[{"id":"n","channelId":"A","startDate":"2026-03-29T00:30:00Z","endDate":"2026-03-29T02:00:00Z",
          "startTimeInDefaultTimeZone":"2026-03-29T01:30:00+01:00","endTimeInDefaultTimeZone":"2026-03-29T04:00:00+02:00","item":{"title":"Natradio"}}]}]"#;
        let sched = crate::api::schedules::parse_schedules(json).unwrap();
        let now = parse_iso("2026-03-29T00:45:00Z").unwrap();
        let s = LiveState::with(vec![ch("A", "")], sched);
        let mut g = Guide::new();
        g.show(&s, now);
        let i = g.info(now);
        assert_eq!(i.time, "01:30 – 04:00  ·  1 t 30 min", "clocks as DR writes them, length from the instants");
    }
}

