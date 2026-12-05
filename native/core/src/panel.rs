//! What an info panel shows and what its buttons do, for both apps (the TV's `views/live_panel.rs` and held-OK panel,
//! the desktop's panel): a programme's logo, meta line, title, text and buttons (src/ui/panel.ts), and the held-OK /
//! right-click panel of a tile (src/dr/ui/actions.ts `holdKey`): Åbn (open it; none on its own page), Tilføj til Min
//! liste, Markér som set / ikke set (on the programme page only: `marking`), Fjern fra <liste>. A tile that OK plays at once (a single title, anything in Se videre) has Afspil and Åbn
//! programside instead of Åbn. Not a programme (a channel, a link, "Se alle"): no panel. No drawing, no keys.

use crate::api::account::listable;
use crate::api::catalog::{Item, UserList, plays_on_ok};
use crate::marking::{self, Mark};
use crate::series::{self, Count};
use crate::vod::Watched;
use crate::live::actions::{MoreAbout, NO_TEXT, ProgrammeAction};
use crate::session::{to_account, to_account_list};

/// What a panel shows: a logo, "DR1  ·  13:05 – 13:45  ·  40 min", a title, a text and buttons that each do an `A`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelContent<A> {
    pub logo_url: String,
    pub meta: String,
    pub title: String,
    pub text: String,
    pub buttons: Vec<(String, A)>,
}

impl From<MoreAbout> for PanelContent<ProgrammeAction> {
    fn from(m: MoreAbout) -> Self {
        PanelContent { logo_url: m.logo_url, meta: m.meta, title: m.title, text: m.text, buttons: m.buttons.into_iter().map(|b| (b.label, b.action)).collect() }
    }
}

/// What a button of the held-OK panel does (performed by the shell)
#[derive(Debug, Clone, PartialEq)]
pub enum HoldAction {
    /// Åbn: what OK does on the tile
    Open(Item),
    /// An episode plays (as OK does on the detail page's episodes)
    Play(Item),
    /// Åbn programside: the page of a title that OK plays
    OpenPage(Item),
    AddToList(Item),
    RemoveFrom(UserList, Item),
    /// Markér som set / ikke set: the title (an episode of the page, or the page's own single title)
    Mark(Item, Mark),
    /// Markér sæsonen som set / ikke set: every episode of the season shown
    MarkSeason(Vec<Item>, Mark),
}

/// What the panel's first button does
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OpenWith<'a> {
    /// No button: it is open already (the programme's own page)
    Nothing,
    /// "Åbn"
    Open,
    /// "Afspil"
    Play,
    /// OK plays the tile: "Afspil", and "Åbn programside" so the page is still reachable
    PlayAndPage,
    Label(&'a str),
}

pub const PAGE_LABEL: &str = "Åbn programside";

/// The first button of a tile's panel: where OK plays the tile (`ok_plays`: Indstillinger says so), the panel offers
/// Afspil and the page; a title without a page of its own has only Afspil. Else as asked.
pub fn tile_open<'a>(open: OpenWith<'a>, item: &Item, list: Option<UserList>, ok_plays: bool) -> OpenWith<'a> {
    if open != OpenWith::Open || !ok_plays || !plays_on_ok(item, list) {
        return open;
    }
    if item.path.is_empty() { OpenWith::Play } else { OpenWith::PlayAndPage }
}

/// `holdKey`: the panel for `item` in a row of `list` (None: not one of the user's lists); None when it is not a programme
pub fn hold_content(item: &Item, list: Option<UserList>, open: OpenWith) -> Option<PanelContent<HoldAction>> {
    hold_content_with(item, list, open, Vec::new())
}

/// The buttons that mark `item` as seen or not (none when it is not a title that plays), from where the user is in it
pub fn marking_buttons(item: &Item, w: Option<&Watched>) -> Vec<(String, HoldAction)> {
    if !marking::markable(item) {
        return Vec::new();
    }
    marking::offers(w, item.duration as f64).into_iter().map(|m| (m.label().to_string(), HoldAction::Mark(item.clone(), m))).collect()
}

/// The buttons that mark a season's `episodes` as seen or not, from how many are finished
pub fn season_marking_buttons(episodes: &[Item], watched: impl Fn(&str) -> Option<Watched>) -> Vec<(String, HoldAction)> {
    let c: Count = series::count(episodes, watched);
    marking::season_offers(c).into_iter().map(|m| (m.season_label().to_string(), HoldAction::MarkSeason(episodes.to_vec(), m))).collect()
}

/// `hold_content` with `extra` buttons (the programme page's Markér ...) between Tilføj til Min liste and Fjern fra
pub fn hold_content_with(item: &Item, list: Option<UserList>, open: OpenWith, extra: Vec<(String, HoldAction)>) -> Option<PanelContent<HoldAction>> {
    if !listable(&to_account(item), item.list.is_some()) {
        return None;
    }
    let mut buttons: Vec<(String, HoldAction)> = Vec::new();
    match open {
        OpenWith::Nothing => {}
        OpenWith::Open => buttons.push(("Åbn".into(), HoldAction::Open(item.clone()))),
        OpenWith::Play => buttons.push(("Afspil".into(), HoldAction::Play(item.clone()))),
        OpenWith::PlayAndPage => {
            buttons.push(("Afspil".into(), HoldAction::Play(item.clone())));
            buttons.push((PAGE_LABEL.into(), HoldAction::OpenPage(item.clone())));
        }
        OpenWith::Label(l) => buttons.push((l.into(), HoldAction::Open(item.clone()))),
    }
    if list != Some(UserList::Bookmarks) {
        buttons.push(("Tilføj til Min liste".into(), HoldAction::AddToList(item.clone())));
    }
    buttons.extend(extra);
    if let Some(l) = list {
        buttons.push((format!("Fjern fra {}", to_account_list(l).name()), HoldAction::RemoveFrom(l, item.clone())));
    }
    // DR's subtitle is often the end of the title already
    let sub = if !item.subtitle.is_empty() && !item.title.contains(&item.subtitle) { item.subtitle.clone() } else { String::new() };
    let year = if item.year > 0 { item.year.to_string() } else { String::new() };
    let meta = [sub, year].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
    Some(PanelContent {
        logo_url: String::new(),
        meta,
        title: item.title.clone(),
        text: if item.description.is_empty() { NO_TEXT.to_string() } else { item.description.clone() },
        buttons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &str) -> Item {
        Item { id: "7".into(), kind: kind.into(), title: "Testprogram".into(), subtitle: "Sæson 2".into(), year: 2024, description: "Nyheder.".into(), ..Default::default() }
    }

    fn labels(c: &PanelContent<HoldAction>) -> Vec<&str> {
        c.buttons.iter().map(|b| b.0.as_str()).collect()
    }

    #[test]
    fn a_tile_in_a_dr_row_gets_open_and_add() {
        let c = hold_content(&item("episode"), None, OpenWith::Open).unwrap();
        assert_eq!(labels(&c), ["Åbn", "Tilføj til Min liste"]);
        assert_eq!((c.title.as_str(), c.meta.as_str(), c.text.as_str()), ("Testprogram", "Sæson 2  ·  2024", "Nyheder."));
    }

    #[test]
    fn the_users_lists_add_a_remove_button_and_min_liste_has_no_add() {
        let c = hold_content(&item("program"), Some(UserList::Continue), OpenWith::Open).unwrap();
        assert_eq!(labels(&c), ["Åbn", "Tilføj til Min liste", "Fjern fra Se videre"]);
        let c = hold_content(&item("program"), Some(UserList::Bookmarks), OpenWith::Open).unwrap();
        assert_eq!(labels(&c), ["Åbn", "Fjern fra Min liste"]);
        assert!(matches!(&c.buttons[1].1, HoldAction::RemoveFrom(UserList::Bookmarks, i) if i.id == "7"));
    }

    #[test]
    fn the_programmes_own_page_has_no_open_button_and_an_episode_plays() {
        assert_eq!(labels(&hold_content(&item("show"), None, OpenWith::Nothing).unwrap()), ["Tilføj til Min liste"]);
        let c = hold_content(&item("episode"), None, OpenWith::Play).unwrap();
        assert_eq!(labels(&c), ["Afspil", "Tilføj til Min liste"]);
        assert!(matches!(c.buttons[0].1, HoldAction::Play(_)));
    }

    #[test]
    fn a_tile_that_ok_plays_has_play_and_the_page() {
        let it = Item { path: "/episode/testprogram_7".into(), ..item("episode") };
        let open = tile_open(OpenWith::Open, &it, None, true);
        assert_eq!(open, OpenWith::PlayAndPage);
        let c = hold_content(&it, None, open).unwrap();
        assert_eq!(labels(&c), ["Afspil", "Åbn programside", "Tilføj til Min liste"]);
        assert!(matches!(&c.buttons[0].1, HoldAction::Play(i) if i.id == "7"));
        assert!(matches!(&c.buttons[1].1, HoldAction::OpenPage(i) if i.id == "7"));
        // Anything in Se videre, with Fjern fra last
        let c = hold_content(&item("program"), Some(UserList::Continue), tile_open(OpenWith::Open, &Item { path: "/p/x".into(), ..item("program") }, Some(UserList::Continue), true)).unwrap();
        assert_eq!(labels(&c), ["Afspil", "Åbn programside", "Tilføj til Min liste", "Fjern fra Se videre"]);
    }

    #[test]
    fn the_panel_is_as_before_where_ok_does_not_play() {
        let ep = Item { path: "/episode/x_7".into(), ..item("episode") };
        // The setting says open the page
        assert_eq!(tile_open(OpenWith::Open, &ep, None, false), OpenWith::Open);
        // A series, and a title that is a button of the detail page's own episodes, keep what they asked
        let show = Item { path: "/serie/x_7".into(), ..item("show") };
        assert_eq!(tile_open(OpenWith::Open, &show, None, true), OpenWith::Open);
        assert_eq!(tile_open(OpenWith::Play, &ep, None, true), OpenWith::Play);
        assert_eq!(tile_open(OpenWith::Nothing, &ep, None, true), OpenWith::Nothing);
        // No page of its own: nothing to open
        assert_eq!(tile_open(OpenWith::Open, &item("episode"), None, true), OpenWith::Play);
    }

    fn ep(id: &str, n: u32) -> Item {
        Item { id: id.into(), kind: "episode".into(), episode_number: n, duration: 2700, ..Default::default() }
    }

    #[test]
    fn the_programme_page_adds_marking_between_add_and_remove() {
        let w = Watched { position: 600.0, is_fully_watched: false };
        let extra = marking_buttons(&ep("7", 1), Some(&w));
        let c = hold_content_with(&item("episode"), Some(UserList::Continue), OpenWith::Play, extra).unwrap();
        assert_eq!(labels(&c), ["Afspil", "Tilføj til Min liste", "Markér som set", "Markér som ikke set", "Fjern fra Se videre"]);
        assert!(matches!(&c.buttons[2].1, HoldAction::Mark(i, Mark::Seen) if i.id == "7"));
        assert!(matches!(&c.buttons[3].1, HoldAction::Mark(_, Mark::Unseen)));
        // Not started: only seen; finished: only not seen
        assert_eq!(marking_buttons(&ep("7", 1), None).len(), 1);
        let done = Watched { position: 0.0, is_fully_watched: true };
        let b = marking_buttons(&ep("7", 1), Some(&done));
        assert_eq!(b.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["Markér som ikke set"]);
        // Without them the panel is as before
        assert_eq!(labels(&hold_content_with(&item("episode"), None, OpenWith::Play, Vec::new()).unwrap()), ["Afspil", "Tilføj til Min liste"]);
    }

    #[test]
    fn a_season_or_a_series_has_no_title_marking_but_the_season_has_its_own() {
        assert!(marking_buttons(&item("season"), None).is_empty());
        assert!(marking_buttons(&item("show"), None).is_empty());
        let eps = vec![ep("a", 1), ep("b", 2)];
        let none = |_: &str| None;
        let b = season_marking_buttons(&eps, none);
        assert_eq!(b.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["Markér sæsonen som set"]);
        assert!(matches!(&b[0].1, HoldAction::MarkSeason(v, Mark::Seen) if v.len() == 2));
        let some = |id: &str| (id == "a").then_some(Watched { position: 0.0, is_fully_watched: true });
        let b = season_marking_buttons(&eps, some);
        assert_eq!(b.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["Markér sæsonen som set", "Markér sæsonen som ikke set"]);
        let c = hold_content_with(&item("season"), None, OpenWith::Nothing, b).unwrap();
        assert_eq!(labels(&c), ["Tilføj til Min liste", "Markér sæsonen som set", "Markér sæsonen som ikke set"]);
        assert!(season_marking_buttons(&[], none).is_empty());
    }

    #[test]
    fn what_is_not_a_programme_has_no_panel() {
        for kind in ["link", "channel", "event", "more"] {
            assert!(hold_content(&item(kind), None, OpenWith::Open).is_none(), "{kind}");
        }
        let all = Item { list: Some(Box::default()), ..item("program") };
        assert!(hold_content(&all, None, OpenWith::Open).is_none());
    }

    #[test]
    fn meta_skips_a_subtitle_the_title_has_and_text_falls_back() {
        let it = Item { title: "Rejsen til Sæson 2".into(), subtitle: "Sæson 2".into(), description: String::new(), ..item("episode") };
        let c = hold_content(&it, None, OpenWith::Open).unwrap();
        assert_eq!(c.meta, "2024");
        assert_eq!(c.text, NO_TEXT);
        let bare = Item { subtitle: String::new(), year: 0, ..item("episode") };
        assert_eq!(hold_content(&bare, None, OpenWith::Open).unwrap().meta, "");
    }
}
