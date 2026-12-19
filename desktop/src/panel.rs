//! The info panel (the TV's views/live_panel.rs and held-OK panel, src/ui/panel.ts): a programme's text and what can
//! be done with it, over the screen. Opened by a right-click or a long press on a tile, the i key, "MERE" on Live and
//! the guide's programmes. What it holds is core's `PanelContent`; its buttons do a [`PanelAct`], which the app turns
//! into the same actions OK on a tile would be. Left/Right or the mouse pick a button, Enter / a click does it, Esc,
//! i or a click outside closes it.

use kanal_core::live::actions::ProgrammeAction;
use kanal_core::panel::{HoldAction, PanelContent};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::KanalApp;
use crate::nav::Key;
use crate::screens::{Action, programme_action};
use crate::theme;
use crate::ui::Images;

/// What a button of the panel does
#[derive(Debug, Clone, PartialEq)]
// Returned once per button press: boxing the tile's item would touch every match
#[allow(clippy::large_enum_variant)]
pub enum PanelAct {
    /// A tile's panel (Åbn, Afspil, Åbn programside, Tilføj til / Fjern fra Min liste)
    Hold(HoldAction),
    /// A programme's panel on Live and in the guide (Se live, Se fra start, Afspil)
    Programme(ProgrammeAction),
}

fn map<A, B>(c: PanelContent<A>, f: impl Fn(A) -> B) -> PanelContent<B> {
    PanelContent { logo_url: c.logo_url, meta: c.meta, title: c.title, text: c.text, buttons: c.buttons.into_iter().map(|(l, a)| (l, f(a))).collect() }
}

pub fn from_hold(c: PanelContent<HoldAction>) -> PanelContent<PanelAct> {
    map(c, PanelAct::Hold)
}

pub fn from_programme(c: PanelContent<ProgrammeAction>) -> PanelContent<PanelAct> {
    map(c, PanelAct::Programme)
}

/// The action a pressed button asks the app for
pub fn into_action(a: PanelAct) -> Action {
    match a {
        // Åbn is the page itself, never a play (the tile's own click does that)
        PanelAct::Hold(HoldAction::Open(item) | HoldAction::OpenPage(item)) => Action::OpenPage(item),
        PanelAct::Hold(HoldAction::Play(item)) => Action::PlayVod { item, playlist: Vec::new(), from: None },
        PanelAct::Hold(HoldAction::AddToList(item)) => Action::AddToList(item),
        PanelAct::Hold(HoldAction::RemoveFrom(list, item)) => Action::RemoveFromList(list, item),
        PanelAct::Hold(HoldAction::Mark(item, mark)) => Action::Mark { title: Some(item.title.clone()), items: vec![item], mark },
        PanelAct::Hold(HoldAction::MarkSeason(items, mark)) => Action::Mark { items, mark, title: None },
        PanelAct::Programme(p) => programme_action(p),
    }
}

/// What a key did to the panel
#[derive(Debug, PartialEq)]
// Returned once per key press: boxing the action would touch every match
#[allow(clippy::large_enum_variant)]
pub enum PanelKey {
    Used,
    Closed,
    /// A button was pressed (the panel is closed)
    Press(PanelAct),
}

pub struct PanelState {
    content: PanelContent<PanelAct>,
    index: usize,
}

impl PanelState {
    pub fn new(content: PanelContent<PanelAct>) -> PanelState {
        PanelState { content, index: 0 }
    }

    #[cfg(test)]
    pub fn index(&self) -> usize {
        self.index
    }

    /// The button at `i`'s action (a click)
    pub fn button(&self, i: usize) -> Option<PanelAct> {
        self.content.buttons.get(i).map(|b| b.1.clone())
    }

    /// Every key goes to the panel while it is open (the screen under it waits)
    pub fn key(&mut self, key: Key) -> PanelKey {
        match key {
            Key::Left | Key::Right => {
                let last = self.content.buttons.len().saturating_sub(1);
                self.index = if key == Key::Left { self.index.saturating_sub(1) } else { (self.index + 1).min(last) };
                PanelKey::Used
            }
            Key::Enter | Key::Space => match self.button(self.index) {
                Some(a) => PanelKey::Press(a),
                None => PanelKey::Closed,
            },
            Key::Back | Key::Delete => PanelKey::Closed,
            Key::Up | Key::Down => PanelKey::Used,
        }
    }

    pub fn hover(&mut self, i: usize) -> bool {
        if i >= self.content.buttons.len() || i == self.index {
            return false;
        }
        self.index = i;
        true
    }

    pub fn render(&self, images: &mut Images, cx: &mut Context<KanalApp>) -> AnyElement {
        let c = &self.content;
        let logo = images.get(&c.logo_url);
        let buttons: Vec<AnyElement> = c
            .buttons
            .iter()
            .enumerate()
            .map(|(i, (label, _))| {
                let lit = i == self.index;
                div()
                    .id(SharedString::from(format!("panel-button-{i}")))
                    .cursor_pointer()
                    .px(px(26.0))
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .rounded(px(22.0))
                    .text_size(px(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if lit { theme::white(1.0) } else { theme::white(0.14) })
                    .text_color(if lit { theme::black(1.0) } else { theme::white(0.9) })
                    .hover(|d| d.bg(theme::white(0.3)))
                    .child(label.clone())
                    .on_click(cx.listener(move |app, _, window, cx| app.panel_press(i, window, cx)))
                    .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                        if *hovered {
                            app.panel_hover(i, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let card = div()
            .occlude()
            .w(px(720.0))
            .max_w_full()
            .p(px(40.0))
            .rounded(px(24.0))
            .bg(theme::tile_bg())
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.0))
                    .when_some(logo, |d, l| d.child(img(l).flex_none().w(px(44.0)).h(px(44.0)).rounded(px(10.0)).object_fit(ObjectFit::Contain)))
                    .child(div().text_size(px(16.0)).text_color(theme::white(0.6)).child(c.meta.clone())),
            )
            .child(div().text_size(px(30.0)).line_height(px(36.0)).font_weight(FontWeight::BOLD).line_clamp(2).child(c.title.clone()))
            .child(div().text_size(px(17.0)).line_height(px(25.0)).text_color(theme::white(0.86)).line_clamp(9).child(c.text.clone()))
            .child(
                div()
                    .pt(px(12.0))
                    .flex()
                    // The programme page's panel has up to five buttons: they run on to a second row
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.0))
                    .children(buttons)
                    .child(div().flex_1())
                    .child(div().text_size(px(14.0)).text_color(theme::white(0.5)).child("Esc: luk")),
            );
        div()
            .id("panel-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::black(0.74))
            .flex()
            .items_center()
            .justify_center()
            .px(px(40.0))
            .on_click(cx.listener(|app, _, _, cx| app.panel_close(cx)))
            .child(card)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob export has its own `test` attribute
    use super::{Action, PanelAct, PanelKey, PanelState, from_hold, into_action};
    use crate::nav::Key;
    use kanal_core::api::catalog::{Item, UserList};
    use kanal_core::live::actions::ProgrammeAction;
    use kanal_core::marking::Mark;
    use kanal_core::panel::{HoldAction, OpenWith, PanelContent, hold_content};

    fn item() -> Item {
        Item { id: "7".into(), kind: "episode".into(), title: "Testprogram".into(), description: "Nyheder.".into(), path: "/episode/d_7".into(), ..Default::default() }
    }

    fn state() -> PanelState {
        let c = hold_content(&item(), Some(UserList::Bookmarks), OpenWith::Open).unwrap();
        PanelState::new(from_hold(c))
    }

    #[test]
    fn left_right_move_between_buttons_and_enter_presses_one() {
        let mut p = state();
        // Åbn, Fjern fra Min liste
        assert_eq!(p.content.buttons.len(), 2);
        assert_eq!(p.key(Key::Left), PanelKey::Used, "stops at the first");
        assert_eq!(p.key(Key::Right), PanelKey::Used);
        assert_eq!(p.key(Key::Right), PanelKey::Used, "stops at the last");
        assert_eq!(p.index(), 1);
        assert!(matches!(p.key(Key::Enter), PanelKey::Press(PanelAct::Hold(HoldAction::RemoveFrom(UserList::Bookmarks, i))) if i.id == "7"));
    }

    #[test]
    fn esc_and_backspace_close_and_up_down_stay_in() {
        let mut p = state();
        assert_eq!(p.key(Key::Up), PanelKey::Used);
        assert_eq!(p.key(Key::Down), PanelKey::Used);
        assert_eq!(p.key(Key::Back), PanelKey::Closed);
        assert_eq!(p.key(Key::Delete), PanelKey::Closed);
        let empty = PanelContent { logo_url: String::new(), meta: String::new(), title: "t".into(), text: "x".into(), buttons: Vec::new() };
        assert_eq!(PanelState::new(empty).key(Key::Enter), PanelKey::Closed, "nothing to press");
    }

    #[test]
    fn hovering_a_button_moves_the_choice() {
        let mut p = state();
        assert!(p.hover(1));
        assert!(!p.hover(1) && !p.hover(9));
        assert_eq!(p.index(), 1);
        assert!(matches!(p.button(0), Some(PanelAct::Hold(HoldAction::Open(_)))));
    }

    #[test]
    fn the_buttons_become_the_actions_ok_would_be() {
        let it = item();
        assert!(matches!(into_action(PanelAct::Hold(HoldAction::Open(it.clone()))), Action::OpenPage(i) if i.id == "7"));
        assert!(matches!(into_action(PanelAct::Hold(HoldAction::OpenPage(it.clone()))), Action::OpenPage(_)));
        assert!(matches!(into_action(PanelAct::Hold(HoldAction::Play(it.clone()))), Action::PlayVod { from: None, .. }));
        assert!(matches!(into_action(PanelAct::Hold(HoldAction::AddToList(it.clone()))), Action::AddToList(_)));
        assert!(matches!(into_action(PanelAct::Hold(HoldAction::RemoveFrom(UserList::Continue, it))), Action::RemoveFromList(UserList::Continue, _)));
        assert!(matches!(into_action(PanelAct::Programme(ProgrammeAction::WatchLive(2))), Action::PlayLive(2)));
        // Markér som set: the title, with its name for the toast; a season's has none
        let Action::Mark { items, mark, title } = into_action(PanelAct::Hold(HoldAction::Mark(item(), Mark::Seen))) else { panic!() };
        assert_eq!((items.len(), mark, title.as_deref()), (1, Mark::Seen, Some("Testprogram")));
        let Action::Mark { items, mark, title } = into_action(PanelAct::Hold(HoldAction::MarkSeason(vec![item(), item()], Mark::Unseen))) else { panic!() };
        assert_eq!((items.len(), mark, title), (2, Mark::Unseen, None));
    }
}
