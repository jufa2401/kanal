//! The players' menu (src/player/menu.ts; Down while watching), after tvOS's audio and subtitle menu: groups under
//! small headings, a check mark at the chosen option of a group, and actions. Up/Down move between the lines that
//! can be chosen, OK picks one (the caller acts, and may keep the menu open: the check marks are refreshed with
//! `set_chosen`), Back, Left or Right close it. `T` identifies what a line does.

use super::gfx::{black, rect, rgba, scaled, white};
use super::theme::*;
use super::view::{Ctx, Key};
use super::widgets::draw_check;

/// The panel sits above the info bar on the right (bolli.css .player-menu: right 56, bottom 214, width 470)
const PANEL_W: i32 = 705;
const PANEL_RIGHT: i32 = 84;
const PANEL_BOTTOM: i32 = 321;
const PANEL_TOP_MIN: i32 = 60;
const PAD_TOP: i32 = 15;
const PAD_BOTTOM: i32 = 18;
const HEADING_H: i32 = 60;
const ITEM_H: i32 = 69;
const NOTE_H: i32 = 51;
const SIDE: i32 = 18;
const RADIUS: i32 = 39;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry<T> {
    /// A heading over a group (not focusable)
    Heading(String),
    /// A small line of text in a group (not focusable)
    #[allow(dead_code)] // the live player's "why an option is missing"
    Note(String),
    /// A line that can be chosen; `chosen`: the option of its group that is in use (gets the check mark)
    Item { label: String, chosen: bool, id: T },
}

impl<T> Entry<T> {
    pub fn heading(text: &str) -> Entry<T> {
        Entry::Heading(text.to_string())
    }

    pub fn item(label: &str, chosen: bool, id: T) -> Entry<T> {
        Entry::Item { label: label.to_string(), chosen, id }
    }

    fn height(&self) -> i32 {
        match self {
            Entry::Heading(_) => HEADING_H,
            Entry::Note(_) => NOTE_H,
            Entry::Item { .. } => ITEM_H,
        }
    }
}

/// What a key did to the menu
#[derive(Debug, PartialEq)]
pub enum PmKey<T> {
    /// Not a menu key
    Unused,
    /// Moved
    Used,
    /// Closed (Back, Left, Right)
    Closed,
    /// OK on a line: the caller acts and closes the menu if the action wants that
    Pick(T),
}

pub struct PlayerMenu<T> {
    entries: Vec<Entry<T>>,
    /// Index into `entries` of the focused line; None = closed
    index: Option<usize>,
}

impl<T> Default for PlayerMenu<T> {
    fn default() -> Self {
        PlayerMenu { entries: Vec::new(), index: None }
    }
}

impl<T: Copy + PartialEq> PlayerMenu<T> {
    pub fn is_open(&self) -> bool {
        self.index.is_some()
    }

    /// Opens with the focus on the chosen option of the first group, else the first line that can be chosen
    pub fn show(&mut self, entries: Vec<Entry<T>>) {
        self.entries = entries;
        let chosen = self.entries.iter().position(|e| matches!(e, Entry::Item { chosen: true, .. }));
        self.index = chosen.or_else(|| self.step(None, 1));
    }

    pub fn close(&mut self) {
        self.index = None;
    }

    pub fn focused(&self) -> Option<T> {
        match self.entries.get(self.index?) {
            Some(Entry::Item { id, .. }) => Some(*id),
            _ => None,
        }
    }

    /// Moves the check marks (after a pick that keeps the menu open): `f` says whether an option is the one in
    /// use now (None: leave that line as it is)
    pub fn set_chosen(&mut self, f: impl Fn(T) -> Option<bool>) {
        for e in &mut self.entries {
            if let Entry::Item { chosen, id, .. } = e {
                if let Some(c) = f(*id) {
                    *chosen = c;
                }
            }
        }
    }

    /// The next line from `from` in `direction` that can be chosen
    fn step(&self, from: Option<usize>, direction: i32) -> Option<usize> {
        let mut k = from.map(|i| i as i32).unwrap_or(if direction > 0 { -1 } else { self.entries.len() as i32 }) + direction;
        while k >= 0 && (k as usize) < self.entries.len() {
            if matches!(self.entries[k as usize], Entry::Item { .. }) {
                return Some(k as usize);
            }
            k += direction;
        }
        None
    }

    pub fn key(&mut self, key: Key) -> PmKey<T> {
        let Some(i) = self.index else { return PmKey::Unused };
        match key {
            Key::Up | Key::Down => {
                if let Some(n) = self.step(Some(i), if key == Key::Up { -1 } else { 1 }) {
                    self.index = Some(n);
                }
                PmKey::Used
            }
            Key::Ok => match self.focused() {
                Some(id) => PmKey::Pick(id),
                None => PmKey::Used,
            },
            Key::Back | Key::Left | Key::Right => {
                self.close();
                PmKey::Closed
            }
            _ => PmKey::Unused,
        }
    }

    /// Each entry's top within the panel (below the top padding), and the panel's content height
    fn offsets(&self) -> (Vec<i32>, i32) {
        let mut ys = Vec::new();
        let mut y = PAD_TOP;
        for e in &self.entries {
            ys.push(y);
            y += e.height();
        }
        (ys, y + PAD_BOTTOM)
    }

    /// The panel's height and how far its lines are scrolled up (a long menu keeps the focused line in view)
    pub fn panel(&self, screen_h: i32) -> (i32, i32) {
        let (ys, total) = self.offsets();
        let avail = screen_h - PANEL_BOTTOM - PANEL_TOP_MIN;
        if total <= avail {
            return (total, 0);
        }
        let scroll = match self.index {
            Some(i) => {
                let bottom = ys[i] + self.entries[i].height() + PAD_BOTTOM;
                (bottom - avail).clamp(0, total - avail)
            }
            None => 0,
        };
        (avail, scroll)
    }

    pub fn draw(&self, ctx: &mut Ctx) {
        if !self.is_open() {
            return;
        }
        let (ys, _) = self.offsets();
        let (h, scroll) = self.panel(H);
        let panel = rect(W - PANEL_RIGHT - PANEL_W, H - PANEL_BOTTOM - h, PANEL_W, h);
        ctx.gfx.round_fill(panel, RADIUS, rgba(30, 30, 32, 240));
        for (k, e) in self.entries.iter().enumerate() {
            let y = panel.y + ys[k] - scroll;
            // Lines scrolled out of the panel are not drawn
            if y < panel.y || y + e.height() > panel.y + h {
                continue;
            }
            match e {
                Entry::Heading(t) => {
                    ctx.gfx.text_in(F_PM_HEADING, t, panel.x + 42, y + 21, 30, white(0.45));
                }
                Entry::Note(t) => {
                    let t = ctx.gfx.fit(F_PM_HEADING, t, PANEL_W - 90);
                    ctx.gfx.text_in(F_PM_HEADING, &t, panel.x + 45, y + 9, 30, white(0.45));
                }
                Entry::Item { label, chosen, .. } => {
                    let focused = self.index == Some(k);
                    let font = if *chosen { F_PM_ITEM_CHOSEN } else { F_PM_ITEM };
                    let fg = if focused { black(1.0) } else { white(0.9) };
                    let line = rect(panel.x + SIDE, y, PANEL_W - 2 * SIDE, ITEM_H);
                    let line = if focused { scaled(line, 1.03) } else { line };
                    if focused {
                        ctx.gfx.round_fill(line, 21, white(1.0));
                    }
                    if *chosen {
                        draw_check(ctx.gfx, line.x + 33, y + (ITEM_H - 21) / 2, fg);
                    }
                    let text = ctx.gfx.fit(font, label, line.w - 72 - 27);
                    ctx.gfx.text_in(font, &text, line.x + 72, y, ITEM_H, fg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Id {
        Off,
        Foreign,
        Restart,
        Page,
    }

    fn entries() -> Vec<Entry<Id>> {
        vec![
            Entry::heading("Undertekster"),
            Entry::item("Fra", false, Id::Off),
            Entry::item("Kun fremmedsprog", true, Id::Foreign),
            Entry::heading("Afspilning"),
            Entry::item("Start forfra", false, Id::Restart),
            Entry::item("Gå til programsiden", false, Id::Page),
        ]
    }

    #[test]
    fn opens_on_the_chosen_option_else_the_first_line() {
        let mut m = PlayerMenu::default();
        assert!(!m.is_open() && m.key(Key::Down) == PmKey::Unused);
        m.show(entries());
        assert_eq!(m.focused(), Some(Id::Foreign));
        let mut none = entries();
        none[2] = Entry::item("Kun fremmedsprog", false, Id::Foreign);
        m.show(none);
        assert_eq!(m.focused(), Some(Id::Off));
    }

    #[test]
    fn up_and_down_skip_headings_and_stop_at_the_ends() {
        let mut m = PlayerMenu::default();
        m.show(entries());
        assert_eq!(m.key(Key::Down), PmKey::Used);
        assert_eq!(m.focused(), Some(Id::Restart));
        m.key(Key::Down);
        m.key(Key::Down);
        assert_eq!(m.focused(), Some(Id::Page));
        m.key(Key::Up);
        m.key(Key::Up);
        assert_eq!(m.focused(), Some(Id::Foreign));
        m.key(Key::Up);
        m.key(Key::Up);
        assert_eq!(m.focused(), Some(Id::Off));
    }

    #[test]
    fn ok_picks_and_back_left_right_close() {
        let mut m = PlayerMenu::default();
        m.show(entries());
        assert_eq!(m.key(Key::Ok), PmKey::Pick(Id::Foreign));
        assert!(m.is_open());
        assert_eq!(m.key(Key::Digit(3)), PmKey::Unused);
        for k in [Key::Back, Key::Left, Key::Right] {
            m.show(entries());
            assert_eq!(m.key(k), PmKey::Closed);
            assert!(!m.is_open());
        }
    }

    #[test]
    fn check_marks_move_with_set_chosen() {
        let mut m = PlayerMenu::default();
        m.show(entries());
        m.set_chosen(|id| match id {
            Id::Off | Id::Foreign => Some(id == Id::Off),
            _ => None,
        });
        assert_eq!(m.entries[1], Entry::item("Fra", true, Id::Off));
        assert_eq!(m.entries[2], Entry::item("Kun fremmedsprog", false, Id::Foreign));
        assert_eq!(m.entries[4], Entry::item("Start forfra", false, Id::Restart));
    }

    #[test]
    fn panel_fits_or_scrolls_to_the_focus() {
        let mut m = PlayerMenu::default();
        m.show(entries());
        // 2 headings + 4 lines + paddings
        assert_eq!(m.panel(1080), (2 * 60 + 4 * 69 + 15 + 18, 0));
        // A long menu: as high as the room above the bar allows, the focused last line in view
        let mut long: Vec<Entry<u8>> = vec![Entry::heading("Alle")];
        for i in 0..12u8 {
            long.push(Entry::item("Valg", false, i));
        }
        let mut m = PlayerMenu::default();
        m.show(long);
        let avail = 1080 - 321 - 60;
        assert_eq!(m.panel(1080), (avail, 0));
        for _ in 0..11 {
            m.key(Key::Down);
        }
        let (h, scroll) = m.panel(1080);
        assert_eq!(h, avail);
        let (ys, total) = m.offsets();
        // The focused (last) line ends inside the panel, above the bottom padding
        assert_eq!(ys[12] + 69 - scroll + 18, avail);
        assert_eq!(scroll, total - avail);
    }
}
