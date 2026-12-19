//! "Mere som dette" on a detail page: DR's `/items/{uuid}/related`, shown as one more row under the page's own.
//!
//! DR answers it only with a login (anonymous: 401), so the screens ask only when logged in and hide the row quietly
//! otherwise, and on any failure or an empty answer. The pure parts are here for both apps: which id to ask with,
//! and the row made of the answer.

use crate::api::catalog::{Item, Row, RowKind};

/// The row's title
pub const TITLE: &str = "Mere som dette";
/// The row's id (a page that has a row of this id already, from DR, keeps its own)
pub const ROW_ID: &str = "related";
/// Titles shown at most
pub const MAX: usize = 24;

/// What to ask DR about for a detail page of `item`: a season's series (a season id is not a title DR relates), else the
/// item itself. None: nothing to ask about (no id, or a kind that is no title).
pub fn ask_about(item: &Item) -> Option<String> {
    let id = match item.kind.as_str() {
        "season" if !item.show_id.is_empty() => &item.show_id,
        "episode" | "program" | "movie" | "show" | "season" => &item.id,
        _ => return None,
    };
    (!id.is_empty()).then(|| id.clone())
}

/// The row for DR's answer: without the page's own title and series, each title once, only what opens (no channels,
/// events or links), at most `MAX`. None when nothing is left, or when `existing` (the page's row titles and ids) has
/// a related row already.
pub fn row(page_item: &Item, answer: Vec<Item>, existing: &[(&str, &str)]) -> Option<Row> {
    if existing.iter().any(|(id, title)| *id == ROW_ID || title.eq_ignore_ascii_case(TITLE)) {
        return None;
    }
    let mut seen: Vec<String> = vec![page_item.id.clone(), page_item.show_id.clone()];
    let mut items: Vec<Item> = Vec::new();
    for it in answer {
        let opens = matches!(it.kind.as_str(), "episode" | "program" | "movie" | "season" | "show");
        if !opens || it.id.is_empty() || seen.contains(&it.id) {
            continue;
        }
        seen.push(it.id.clone());
        items.push(it);
        if items.len() == MAX {
            break;
        }
    }
    if items.is_empty() {
        return None;
    }
    // Series and films are posters on DR's pages, single programmes and episodes are landscape
    let posters = items.iter().filter(|i| matches!(i.kind.as_str(), "show" | "movie" | "season")).count();
    let kind = if posters * 2 > items.len() { RowKind::Poster } else { RowKind::Landscape };
    Some(Row { id: ROW_ID.into(), title: TITLE.into(), kind, items, ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: &str) -> Item {
        Item { id: id.into(), kind: kind.into(), title: format!("T {id}"), ..Default::default() }
    }

    #[test]
    fn which_id_is_asked_about() {
        assert_eq!(ask_about(&item("e1", "episode")).as_deref(), Some("e1"));
        assert_eq!(ask_about(&item("s1", "show")).as_deref(), Some("s1"));
        let season = Item { show_id: "show9".into(), ..item("se1", "season") };
        assert_eq!(ask_about(&season).as_deref(), Some("show9"));
        assert_eq!(ask_about(&item("se1", "season")).as_deref(), Some("se1"));
        assert_eq!(ask_about(&item("c1", "channel")), None);
        assert_eq!(ask_about(&item("", "movie")), None);
    }

    #[test]
    fn the_answer_becomes_a_row_without_the_page_itself() {
        let page = Item { show_id: "show1".into(), ..item("ep1", "episode") };
        let answer = vec![item("ep1", "episode"), item("show1", "show"), item("a", "show"), item("a", "show"), item("b", "movie"), item("l", "link"), item("ev", "event"), item("", "show"), item("c", "episode")];
        let row = row(&page, answer, &[("x", "Afsnit")]).unwrap();
        assert_eq!((row.id.as_str(), row.title.as_str()), (ROW_ID, TITLE));
        assert_eq!(row.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(row.kind, RowKind::Poster);
        // Mostly single programmes: landscape
        let row = super::row(&page, vec![item("1", "episode"), item("2", "program"), item("3", "show")], &[]).unwrap();
        assert_eq!(row.kind, RowKind::Landscape);
    }

    #[test]
    fn nothing_left_or_a_related_row_already_there_gives_no_row() {
        let page = item("ep1", "episode");
        assert!(row(&page, Vec::new(), &[]).is_none());
        assert!(row(&page, vec![item("ep1", "episode"), item("l", "link")], &[]).is_none());
        assert!(row(&page, vec![item("a", "show")], &[("", "Mere som dette")]).is_none());
        assert!(row(&page, vec![item("a", "show")], &[(ROW_ID, "x")]).is_none());
    }

    #[test]
    fn at_most_max_titles() {
        let page = item("p", "show");
        let answer: Vec<Item> = (0..40).map(|i| item(&format!("i{i}"), "show")).collect();
        assert_eq!(row(&page, answer, &[]).unwrap().items.len(), MAX);
    }
}
