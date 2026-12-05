//! The panel over a Live screen with a programme's whole text and what can be done with it (src/ui/panel.ts, opened by
//! "MERE" / the blue key): its logo and "DR1  ·  13:05 – 13:45  ·  40 min", the title, the text, and buttons (Se
//! live, Se fra start, Afspil, ...). Left/Right between the buttons, OK does one, Back or Blue close it; the screen
//! under it waits (its keys come here first while it is open). The Live section and the Tv-guide each own one.

use crate::live::actions::ProgrammeAction;

use crate::ui::gfx::{Font, black, font, rect, rgba, white};
use crate::ui::theme::*;
use crate::ui::view::{Ctx, Key};
use crate::ui::widgets::{BUTTON_GAP, BUTTON_H, button_width, draw_button};

const BOX_X: i32 = 390;
const BOX_Y: i32 = 156;
const BOX_W: i32 = 1140;
const PAD_X: i32 = 72;
const PAD_TOP: i32 = 60;
const PAD_BOTTOM: i32 = 54;
const HEAD_H: i32 = 54;
const TITLE_GAP: i32 = 21;
const TITLE_LINE: i32 = 60;
const TEXT_GAP: i32 = 21;
const TEXT_LINE: i32 = 45;
/// The text's longest (max-height 270 in the web app: 9 lines)
const TEXT_LINES: usize = 9;
const BUTTONS_GAP: i32 = 39;
const BUTTONS_H: i32 = 75;
const F_META: Font = font(24, true);
const F_TITLE: Font = font(51, true);
const F_BODY: Font = font(30, false);
const F_HINT: Font = font(22, true);
const GROUND: crate::sdl::Color = rgba(0x1c, 0x1c, 0x1e, 255);

/// Where the buttons go: a row and an x from the left of the content, and how many rows there are
#[derive(Debug, PartialEq)]
struct Flow {
    places: Vec<(usize, i32)>,
    rows: usize,
}

/// Buttons of `widths` side by side in `inner`, a new row when the next does not fit; the hint (`hint_w` wide, at the
/// right end of the last row) gets a row of its own when the last row has no room for it
fn flow_buttons(widths: &[i32], inner: i32, gap: i32, hint_w: i32) -> Flow {
    let (mut row, mut x) = (0, 0);
    let mut places = Vec::new();
    for &w in widths {
        if x > 0 && x + w > inner {
            row += 1;
            x = 0;
        }
        places.push((row, x));
        x += w + gap;
    }
    let used = if widths.is_empty() { 0 } else { x - gap };
    let rows = row + 1 + usize::from(used + gap + hint_w > inner);
    Flow { places, rows }
}

/// What a key did to the panel
#[derive(Debug, PartialEq)]
pub enum PanelKey<A = ProgrammeAction> {
    /// Not the panel's key: it closes and the screen does what the key does (number keys, colour keys)
    Unused,
    Used,
    Closed,
    /// OK on a button (the panel closed): the screen performs it
    Press(A),
}

pub use kanal_core::panel::PanelContent;

/// The panel (src/ui/panel.ts): the Live screens' "MERE" panel (`A` = `ProgrammeAction`) and the shell's held-OK panel
pub struct InfoPanel<A = ProgrammeAction> {
    content: Option<PanelContent<A>>,
    index: usize,
    /// The title and text broken into lines, once the first frame knows the fonts
    lines: Option<(Vec<String>, Vec<String>)>,
}

impl<A> Default for InfoPanel<A> {
    fn default() -> Self {
        InfoPanel { content: None, index: 0, lines: None }
    }
}

impl<A: Clone> InfoPanel<A> {
    pub fn open(&mut self, content: impl Into<PanelContent<A>>) {
        self.content = Some(content.into());
        self.index = 0;
        self.lines = None;
    }

    pub fn is_open(&self) -> bool {
        self.content.is_some()
    }

    pub fn close(&mut self) {
        self.content = None;
        self.lines = None;
    }

    pub fn key(&mut self, key: Key) -> PanelKey<A> {
        let Some(c) = &self.content else { return PanelKey::Unused };
        match key {
            Key::Left | Key::Right => {
                let last = c.buttons.len().saturating_sub(1);
                self.index = if key == Key::Left { self.index.saturating_sub(1) } else { (self.index + 1).min(last) };
                PanelKey::Used
            }
            // A held OK does what OK does (panel.ts: `case KEY.OK: case KEY.HOLD`)
            Key::Ok | Key::Hold => {
                let action = c.buttons.get(self.index).map(|b| b.1.clone());
                self.close();
                match action {
                    Some(a) => PanelKey::Press(a),
                    None => PanelKey::Closed,
                }
            }
            Key::Back | Key::Blue => {
                self.close();
                PanelKey::Closed
            }
            Key::Up | Key::Down => PanelKey::Used,
            _ => PanelKey::Unused,
        }
    }

    pub fn draw(&mut self, ctx: &mut Ctx) {
        let Some(c) = &self.content else { return };
        let inner = BOX_W - 2 * PAD_X;
        let (title_lines, text_lines) =
            self.lines.get_or_insert_with(|| (ctx.gfx.wrap(F_TITLE, &c.title, inner, 2), ctx.gfx.wrap(F_BODY, &c.text, inner, TEXT_LINES)));
        // The buttons run on to a second row when they do not fit (the programme page's panel has up to five)
        let widths: Vec<i32> = c.buttons.iter().map(|b| button_width(ctx.gfx, &b.0)).collect();
        let hint = "Tilbage: luk";
        let hw = ctx.gfx.measure(F_HINT, hint);
        let flow = flow_buttons(&widths, inner, BUTTON_GAP, hw);
        let h = PAD_TOP
            + HEAD_H
            + TITLE_GAP
            + title_lines.len() as i32 * TITLE_LINE
            + TEXT_GAP
            + text_lines.len() as i32 * TEXT_LINE
            + BUTTONS_GAP
            + flow.rows as i32 * BUTTONS_H
            + PAD_BOTTOM;
        ctx.gfx.fill(rect(0, 0, W, H), black(0.74));
        ctx.gfx.round_fill(rect(BOX_X, BOX_Y, BOX_W, h), 30, GROUND);
        let x = BOX_X + PAD_X;
        let mut y = BOX_Y + PAD_TOP;
        let mut meta_x = x;
        if !c.logo_url.is_empty() {
            let r = rect(x, y, HEAD_H, HEAD_H);
            if let Some((tex, fade)) = ctx.images.get(&c.logo_url) {
                ctx.gfx.image(tex, r, fade);
            }
            ctx.gfx.round_corners(r, 12, GROUND);
            meta_x += HEAD_H + 18;
        }
        let meta = ctx.gfx.fit(F_META, &c.meta, x + inner - meta_x);
        ctx.gfx.text_in(F_META, &meta, meta_x, y, HEAD_H, white(0.6));
        y += HEAD_H + TITLE_GAP;
        for l in title_lines.iter() {
            ctx.gfx.text_in(F_TITLE, l, x, y, TITLE_LINE, white(1.0));
            y += TITLE_LINE;
        }
        y += TEXT_GAP;
        for l in text_lines.iter() {
            ctx.gfx.text_in(F_BODY, l, x, y, TEXT_LINE, white(0.86));
            y += TEXT_LINE;
        }
        y += BUTTONS_GAP;
        ctx.gfx.text_in(F_HINT, hint, x + inner - hw, y + (flow.rows as i32 - 1) * BUTTONS_H, BUTTONS_H, white(0.5));
        for (i, b) in c.buttons.iter().enumerate() {
            let (row, bx) = flow.places[i];
            draw_button(ctx.gfx, x + bx, y + row as i32 * BUTTONS_H + (BUTTONS_H - BUTTON_H) / 2, &b.0, i == self.index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::actions::{Button, MoreAbout, ProgrammeAction};

    fn about(buttons: &[(&str, usize)]) -> MoreAbout {
        MoreAbout {
            logo_url: String::new(),
            meta: "DR1  ·  i dag".into(),
            title: "Titel".into(),
            text: "Tekst".into(),
            buttons: buttons.iter().map(|(l, i)| Button { label: l.to_string(), action: ProgrammeAction::WatchLive(*i) }).collect(),
        }
    }

    #[test]
    fn buttons_wrap_to_a_new_row_and_the_hint_needs_room() {
        // Three fit in one row, with the hint on the right
        let f = flow_buttons(&[200, 300, 200], 996, 21, 150);
        assert_eq!((f.rows, f.places.as_slice()), (1, [(0, 0), (0, 221), (0, 542)].as_slice()));
        // The programme page's five: a new row where the next one does not fit
        let f = flow_buttons(&[190, 370, 330, 400, 330], 996, 21, 150);
        assert_eq!(f.places, [(0, 0), (0, 211), (0, 602), (1, 0), (1, 421)]);
        assert_eq!(f.rows, 2);
        // A last row too full for the hint: the hint gets a row
        assert_eq!(flow_buttons(&[900], 996, 21, 150).rows, 2);
        // One wider than the row stays on its own row
        assert_eq!(flow_buttons(&[1200, 100], 996, 21, 150).places, [(0, 0), (1, 0)]);
        assert_eq!(flow_buttons(&[], 996, 21, 150).rows, 1);
    }

    #[test]
    fn closed_panel_takes_no_keys() {
        let mut p = InfoPanel::<ProgrammeAction>::default();
        assert_eq!(p.key(Key::Ok), PanelKey::Unused);
        assert!(!p.is_open());
    }

    #[test]
    fn left_right_move_between_buttons_and_ok_presses_one() {
        let mut p = InfoPanel::<ProgrammeAction>::default();
        p.open(about(&[("Se live", 0), ("Se fra start", 1)]));
        assert_eq!(p.key(Key::Left), PanelKey::Used, "stops at the first");
        assert_eq!(p.key(Key::Right), PanelKey::Used);
        assert_eq!(p.key(Key::Right), PanelKey::Used, "stops at the last");
        assert_eq!(p.key(Key::Ok), PanelKey::Press(ProgrammeAction::WatchLive(1)));
        assert!(!p.is_open(), "OK closes it before the action");
    }

    #[test]
    fn ok_without_buttons_just_closes() {
        let mut p = InfoPanel::<ProgrammeAction>::default();
        p.open(about(&[]));
        assert_eq!(p.key(Key::Left), PanelKey::Used);
        assert_eq!(p.key(Key::Ok), PanelKey::Closed);
        assert!(!p.is_open());
    }

    #[test]
    fn back_and_blue_close_and_up_down_stay_in() {
        for k in [Key::Back, Key::Blue] {
            let mut p = InfoPanel::<ProgrammeAction>::default();
            p.open(about(&[("Se live", 0)]));
            assert_eq!(p.key(Key::Up), PanelKey::Used);
            assert_eq!(p.key(Key::Down), PanelKey::Used);
            assert!(p.is_open());
            assert_eq!(p.key(k), PanelKey::Closed);
            assert!(!p.is_open());
        }
    }

    #[test]
    fn a_held_ok_presses_like_ok() {
        let mut p = InfoPanel::<ProgrammeAction>::default();
        p.open(about(&[("Se live", 0)]));
        assert_eq!(p.key(Key::Hold), PanelKey::Press(ProgrammeAction::WatchLive(0)));
    }

    #[test]
    fn other_keys_are_not_its_own() {
        let mut p = InfoPanel::<ProgrammeAction>::default();
        p.open(about(&[("Se live", 0)]));
        assert_eq!(p.key(Key::Digit(2)), PanelKey::Unused);
        assert_eq!(p.key(Key::Red), PanelKey::Unused);
        assert!(p.is_open(), "the screen closes it");
    }

    #[test]
    fn reopening_starts_on_the_first_button() {
        let mut p = InfoPanel::<ProgrammeAction>::default();
        p.open(about(&[("a", 0), ("b", 1)]));
        p.key(Key::Right);
        p.open(about(&[("a", 0), ("b", 1)]));
        assert_eq!(p.key(Key::Ok), PanelKey::Press(ProgrammeAction::WatchLive(0)));
    }
}
