//! Small widgets shared by screens: a row of buttons (src/ui/buttons.ts), the progress bar with a marker (the
//! player's, osd.ts) and a check mark (the player menu's). Sizes are the web app's x 1.5 (see ui/theme.rs).

use super::gfx::{Gfx, black, rect, scaled, white};
use super::theme::*;
use super::view::Ctx;
use crate::mylist::Icon;
use crate::sdl::{Color, Rect};

pub const BUTTON_H: i32 = 72;
pub const BUTTON_GAP: i32 = 21;
const BUTTON_PAD: i32 = 90;
const BUTTON_RADIUS: i32 = 18;

pub fn button_width(gfx: &mut Gfx, label: &str) -> i32 {
    gfx.measure(F_BUTTON, label) + BUTTON_PAD
}

/// The icon of a button (a shape drawn next to the label): the size of the check mark's box, and the gap to the text
pub const ICON: i32 = 21;
const ICON_GAP: i32 = 18;

/// A button's icon: where it is drawn in a 21 x 21 box at x, y
pub fn draw_icon(gfx: &mut Gfx, icon: Icon, x: i32, y: i32, c: Color) {
    match icon {
        Icon::Check => draw_check(gfx, x, y, c),
        Icon::Plus => {
            // Two bars crossing in the middle of the box, as thick as the check's strokes
            gfx.round_fill(rect(x, y + ICON / 2 - 2, ICON, 5), 2, c);
            gfx.round_fill(rect(x + ICON / 2 - 2, y, 5, ICON), 2, c);
        }
    }
}

/// Where an icon button's icon and text start, from the button's left edge: the icon and the text of the widest label
/// are centred as one block, the text left-aligned to it, so a shorter label does not move the icon
fn icon_block(button_w: i32, widest_text_w: i32) -> (i32, i32) {
    let block = ICON + ICON_GAP + widest_text_w;
    let start = (button_w - block) / 2;
    (start, start + ICON + ICON_GAP)
}

/// One button with its top-left at x, y: dim; the focused one white, black text and a little bigger.
/// Returns its width.
pub fn draw_button(gfx: &mut Gfx, x: i32, y: i32, label: &str, focused: bool) -> i32 {
    draw_icon_button(gfx, x, y, label, None, focused)
}

/// `draw_button` with an icon before the text (`icon`: the icon and the widest label the button ever has, which fixes
/// its width, so the button keeps its size when the label changes)
pub fn draw_icon_button(gfx: &mut Gfx, x: i32, y: i32, label: &str, icon: Option<(Icon, &str)>, focused: bool) -> i32 {
    let widest = icon.map_or(label, |(_, w)| w);
    let text_w = gfx.measure(F_BUTTON, widest).max(gfx.measure(F_BUTTON, label));
    let w = text_w + BUTTON_PAD + if icon.is_some() { ICON + ICON_GAP } else { 0 };
    let r = scaled(rect(x, y, w, BUTTON_H), if focused { 1.08 } else { 1.0 });
    let (bg, fg) = if focused { (white(1.0), black(1.0)) } else { (white(0.16), white(1.0)) };
    gfx.round_fill(r, BUTTON_RADIUS, bg);
    match icon {
        Some((icon, _)) => {
            let (icon_x, text_x) = icon_block(r.w, text_w);
            draw_icon(gfx, icon, r.x + icon_x, r.y + (r.h - ICON) / 2, fg);
            gfx.text_in(F_BUTTON, label, r.x + text_x, r.y, r.h, fg);
        }
        None => {
            let tw = gfx.measure(F_BUTTON, label);
            gfx.text_in(F_BUTTON, label, r.x + (r.w - tw) / 2, r.y, r.h, fg);
        }
    }
    w
}

/// A row of buttons that takes the focus as one unit: Left/Right move between them, OK presses the focused one;
/// the focus mark shows only while the row is active
#[derive(Debug, Default)]
pub struct ButtonRow {
    labels: Vec<String>,
    /// A button's icon and the widest label it ever has (Min liste: a plus or a check)
    icons: Vec<Option<(Icon, String)>>,
    index: usize,
    active: bool,
}

impl ButtonRow {
    pub fn new() -> ButtonRow {
        ButtonRow::default()
    }

    pub fn add(&mut self, label: &str) {
        self.labels.push(label.to_string());
        self.icons.push(None);
    }

    /// A button with an icon before its text; `widest`: the longest label it will have, which sets its width
    pub fn add_icon(&mut self, label: &str, icon: Icon, widest: &str) {
        self.labels.push(label.to_string());
        self.icons.push(Some((icon, widest.to_string())));
    }

    /// An icon button's new icon and text (the focus stays)
    pub fn set_icon(&mut self, index: usize, label: &str, icon: Icon) {
        self.relabel(index, label);
        if let Some(Some((i, _))) = self.icons.get_mut(index) {
            *i = icon;
        }
    }

    #[cfg(test)]
    pub fn icon(&self, index: usize) -> Option<Icon> {
        self.icons.get(index).and_then(|i| i.as_ref().map(|(i, _)| *i))
    }

    /// A button's new text (Afspil turning into "Fortsæt afsnit 5"); the focus stays
    pub fn relabel(&mut self, index: usize, label: &str) {
        if let Some(l) = self.labels.get_mut(index) {
            *l = label.to_string();
        }
    }

    #[cfg(test)]
    pub fn label(&self, index: usize) -> Option<&str> {
        self.labels.get(index).map(String::as_str)
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// How many buttons there are
    pub fn len(&self) -> usize {
        self.labels.len()
    }

    /// The focused button
    pub fn index(&self) -> usize {
        self.index
    }

    /// Left/Right: stops at the ends
    pub fn move_by(&mut self, delta: i32) {
        if !self.labels.is_empty() {
            self.index = (self.index as i32 + delta).clamp(0, self.labels.len() as i32 - 1) as usize;
        }
    }

    pub fn draw(&self, ctx: &mut Ctx, x: i32, y: i32) {
        let mut x = x;
        for (i, l) in self.labels.iter().enumerate() {
            let icon = self.icons.get(i).and_then(|i| i.as_ref()).map(|(icon, widest)| (*icon, widest.as_str()));
            x += draw_icon_button(ctx.gfx, x, y, l, icon, self.active && i == self.index) + BUTTON_GAP;
        }
    }
}

/// The filled width of a bar of width w at share 0..1
pub fn bar_fill(w: i32, share: f32) -> i32 {
    (w as f32 * share.clamp(0.0, 1.0)).round() as i32
}

/// A progress bar in r: the track, the filled part and, for a pending seek, a round marker at `marker` (0..1)
pub fn draw_bar(gfx: &mut Gfx, r: Rect, share: f32, marker: Option<f32>) {
    gfx.round_fill(r, r.h / 2, white(0.25));
    let w = bar_fill(r.w, share);
    if w > 0 {
        gfx.round_fill(rect(r.x, r.y, w.max(r.h), r.h), r.h / 2, white(1.0));
    }
    if let Some(m) = marker {
        let d = 22;
        let x = r.x + bar_fill(r.w, m) - d / 2;
        gfx.round_fill(rect(x, r.y + (r.h - d) / 2, d, d), d / 2, white(1.0));
    }
}

// ---- season tabs (the detail page's, the player's episodes shelf)

pub const SEASON_H: i32 = 51;
const SEASON_PAD: i32 = 27;
const SEASON_GAP: i32 = 12;

/// The season tabs' left edges and widths from the text widths, from x = PAD
pub fn season_tabs(text_widths: &[i32]) -> Vec<(i32, i32)> {
    let mut x = PAD;
    text_widths
        .iter()
        .map(|w| {
            let tab = (x, w + 2 * SEASON_PAD);
            x += tab.1 + SEASON_GAP;
            tab
        })
        .collect()
}

/// How far the tabs are scrolled left so the selected one is in view (a series with 19 seasons has more tabs than
/// the screen holds; the web app lets them run off the edge): its right edge stops at the right margin
pub fn tabs_scroll(tabs: &[(i32, i32)], selected: usize) -> i32 {
    tabs.get(selected).map(|(x, w)| (x + w - (W - PAD)).max(0)).unwrap_or(0)
}

/// "Sæson 2"
pub fn season_label(number: u32) -> String {
    format!("Sæson {number}")
}

/// The tabs for these season numbers, measured
pub fn measure_season_tabs(gfx: &mut Gfx, numbers: &[u32]) -> Vec<(i32, i32)> {
    let widths: Vec<i32> = numbers.iter().map(|n| gfx.measure(F_SEASON, &season_label(*n))).collect();
    season_tabs(&widths)
}

/// Draws the tabs at y: the selected one lit, white with black text when the focus is on the tabs
pub fn draw_season_tabs(gfx: &mut Gfx, tabs: &[(i32, i32)], numbers: &[u32], selected: usize, focused: bool, y: i32) {
    let scroll = tabs_scroll(tabs, selected);
    for (i, ((x, w), n)) in tabs.iter().zip(numbers).enumerate() {
        let label = season_label(*n);
        let sel = i == selected;
        let lit = sel && focused;
        let r = scaled(rect(x - scroll, y, *w, SEASON_H), if lit { 1.08 } else { 1.0 });
        let (bg, fg) = if lit {
            (white(1.0), black(1.0))
        } else if sel {
            (white(0.16), white(1.0))
        } else {
            (black(0.0), white(0.6))
        };
        gfx.round_fill(r, SEASON_H / 2, bg);
        let tw = gfx.measure(F_SEASON, &label);
        gfx.text_in(F_SEASON, &label, r.x + (r.w - tw) / 2, r.y, r.h, fg);
    }
}

/// A check mark (two strokes, as the web app draws it with borders) in a 21 x 21 box at x, y
pub fn draw_check(gfx: &mut Gfx, x: i32, y: i32, c: Color) {
    let dot = |gfx: &mut Gfx, px: i32, py: i32| gfx.round_fill(rect(px - 2, py - 2, 5, 5), 2, c);
    // Short stroke down to the corner, long stroke up from it
    for k in 0..=7 {
        dot(gfx, x + 1 + k, y + 11 + k);
    }
    for k in 0..=13 {
        dot(gfx, x + 8 + k, y + 18 - k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_stop_at_the_ends() {
        let mut b = ButtonRow::new();
        b.move_by(1);
        b.add("Afspil");
        b.add("Start forfra");
        b.move_by(-1);
        assert_eq!(b.index, 0);
        b.move_by(1);
        b.move_by(1);
        assert_eq!(b.index, 1);
        b.move_by(-5);
        assert_eq!(b.index, 0);
    }

    #[test]
    fn an_icon_button_changes_icon_and_text_and_keeps_the_focus() {
        let mut b = ButtonRow::new();
        b.add("Afspil");
        b.add_icon("Min liste", Icon::Plus, "På Min liste");
        b.move_by(1);
        assert_eq!((b.icon(0), b.icon(1)), (None, Some(Icon::Plus)));
        b.set_icon(1, "På Min liste", Icon::Check);
        // A button without an icon only changes its text
        b.set_icon(0, "Se igen", Icon::Check);
        assert_eq!((b.label(1), b.icon(1), b.index()), (Some("På Min liste"), Some(Icon::Check), 1));
        assert_eq!((b.label(0), b.icon(0)), (Some("Se igen"), None));
        b.set_icon(9, "x", Icon::Plus);
    }

    #[test]
    fn the_icon_stays_put_whatever_the_label() {
        // The block of icon, gap and the widest text is centred; the text starts after the icon
        let (icon_x, text_x) = icon_block(300, 150);
        assert_eq!((icon_x, text_x), ((300 - (ICON + ICON_GAP + 150)) / 2, (300 - (ICON + ICON_GAP + 150)) / 2 + ICON + ICON_GAP));
        // The same for a button as wide as its widest text plus padding and icon
        let w = 150 + BUTTON_PAD + ICON + ICON_GAP;
        let (icon_x, text_x) = icon_block(w, 150);
        assert_eq!((icon_x, text_x - icon_x), (BUTTON_PAD / 2, ICON + ICON_GAP));
    }

    #[test]
    fn season_tabs_run_left_to_right() {
        let t = season_tabs(&[100, 120, 100]);
        assert_eq!(t, [(84, 154), (84 + 154 + 12, 174), (84 + 154 + 12 + 174 + 12, 154)]);
        assert!(season_tabs(&[]).is_empty());
    }

    #[test]
    fn many_season_tabs_scroll_the_selected_one_into_view() {
        // 19 tabs of 161 px + 12 gap from x = 84
        let tabs = season_tabs(&[107; 19]);
        assert_eq!(tabs_scroll(&tabs, 0), 0);
        // The last one that fits (right edge <= 1836) needs no scroll
        let fits = tabs.iter().rposition(|(x, w)| x + w <= 1920 - 84).unwrap();
        assert_eq!(tabs_scroll(&tabs, fits), 0);
        let last = tabs.len() - 1;
        let (x, w) = tabs[last];
        assert_eq!(x + w - tabs_scroll(&tabs, last), 1920 - 84);
        assert_eq!(tabs_scroll(&tabs, fits + 1), tabs[fits + 1].0 + tabs[fits + 1].1 - 1836);
        assert_eq!(tabs_scroll(&[], 3), 0);
    }

    #[test]
    fn a_button_changes_its_text_and_keeps_the_focus() {
        let mut b = ButtonRow::new();
        b.add("Afspil afsnit 1");
        b.add("Tilføj til Min liste");
        b.move_by(1);
        b.relabel(0, "Fortsæt afsnit 5");
        b.relabel(7, "nothing");
        assert_eq!((b.label(0), b.index()), (Some("Fortsæt afsnit 5"), 1));
    }

    #[test]
    fn bar_fill_is_the_share_of_the_width() {
        assert_eq!(bar_fill(1500, 0.0), 0);
        assert_eq!(bar_fill(1500, 0.5), 750);
        assert_eq!(bar_fill(1500, 1.0), 1500);
        // Out of range shares are held to the bar
        assert_eq!(bar_fill(1500, -0.2), 0);
        assert_eq!(bar_fill(1500, 1.7), 1500);
        assert_eq!(bar_fill(1500, 0.2073), 311);
    }
}
