//! Trailers on a programme's page: a "Trailer" button after the page's own buttons when DR lists one for the title
//! (`Item::trailers`, watch paths). DR lists none on its titles as of December 2026, so the button is data-driven and
//! simply not there without one. OK resolves the first trailer's page on a worker (`resolve`) and plays it in the
//! normal on-demand player, marked as a trailer: a trailer is not something the user watches on, so its position is
//! neither kept nor sent to DR (Se videre and the title's own resume position stay as they were).

use crate::api::catalog::{self, Item};
use crate::net::Net;

pub const LABEL: &str = "Trailer";
/// The kind a resolved trailer plays as (`keeps_position` reads it)
pub const KIND: &str = "trailer";

/// The trailer the button plays: the title's first (None: no button)
pub fn first(item: &Item) -> Option<&str> {
    item.trailers.iter().map(String::as_str).find(|p| !p.is_empty())
}

/// Where the Trailer button goes on a page whose own buttons number `buttons` (last, so Afspil and Min liste keep
/// their places); None when the title has no trailer
pub fn button_index(item: &Item, buttons: usize) -> Option<usize> {
    first(item).map(|_| buttons)
}

/// A trailer's watch path to the item the player plays (on a worker): None when DR has no page for it
pub fn resolve(net: &Net, path: &str) -> Result<Option<Item>, String> {
    catalog::item_at(net, path).map(|found| found.map(as_trailer))
}

/// An item as a trailer plays: from the start, marked so the player keeps no position for it
pub fn as_trailer(mut item: Item) -> Item {
    item.kind = KIND.into();
    item.progress = 0.0;
    item.seen = false;
    item.badge.clear();
    item
}

/// Whether the player keeps this title's position (the resume store, DR's Se videre): not for a trailer
pub fn keeps_position(item: &Item) -> bool {
    item.kind != KIND
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_is_there_only_with_a_trailer_and_comes_last() {
        let none = Item::default();
        assert_eq!(first(&none), None);
        assert_eq!(button_index(&none, 2), None);
        let blank = Item { trailers: vec![String::new()], ..Default::default() };
        assert_eq!(button_index(&blank, 2), None, "an empty path is no trailer");
        let film = Item { trailers: vec!["".into(), "/se/film-trailer_2".into(), "/se/film-teaser_3".into()], ..Default::default() };
        assert_eq!(first(&film), Some("/se/film-trailer_2"));
        // After Afspil and Min liste; alone when the page has no other button
        assert_eq!(button_index(&film, 2), Some(2));
        assert_eq!(button_index(&film, 0), Some(0));
        assert_eq!(LABEL, "Trailer");
    }

    #[test]
    fn a_trailer_plays_from_the_start_and_keeps_no_position() {
        let found = Item { id: "t1".into(), kind: "program".into(), progress: 0.4, seen: true, badge: "Fortsæt".into(), ..Default::default() };
        assert!(keeps_position(&found));
        let t = as_trailer(found);
        assert_eq!((t.id.as_str(), t.kind.as_str(), t.progress, t.seen, t.badge.as_str()), ("t1", KIND, 0.0, false, ""));
        assert!(!keeps_position(&t));
        assert!(keeps_position(&Item { kind: "episode".into(), ..Default::default() }));
    }
}
