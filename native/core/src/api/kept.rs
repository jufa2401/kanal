//! A page kept for the next start (page.ts `Kept`, `keptFor`, `keepNow`): Forside is stored as DR sent it plus the tiles
//! of its first rows, so the next start draws it at once and DR's page then replaces it (`views/page.rs`). Stored under the
//! web app's key `forside` ({who, page, items}); `who` is the profile it belongs to (another login: not used).

use super::catalog::{Images, Item, LiveEvent, Page, Row, RowKind, Source, UserList};
use serde_json::{Value, json};

/// A page stored keeps the tiles of its first KEEP_ROWS rows (the rest load as they come near)
pub const KEEP_ROWS: usize = 8;
/// It is saved once the page has been idle for this long (ms)
pub const KEEP_MS: u64 = 3000;

/// What was kept: DR's page, each row's tiles (None: not loaded) and the profile it belongs to
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Kept {
    pub who: String,
    pub page: Page,
    pub items: Vec<Option<Vec<Item>>>,
}

/// Who the page belongs to: '' logged out, else the profile's name
pub fn who() -> String {
    match crate::session::get() {
        Some(s) if s.auth.is_logged_in() => {
            let n = s.auth.profile_name();
            if n.is_empty() { "-".into() } else { n }
        }
        _ => String::new(),
    }
}

/// For each row of `page` that came without tiles: the tiles the same list had at the last start (and its size)
pub fn kept_for(page: &mut Page, kept: &Kept) -> Vec<Option<Vec<Item>>> {
    page.rows
        .iter_mut()
        .map(|row| {
            if !row.items.is_empty() {
                return None;
            }
            for (j, had) in kept.page.rows.iter().enumerate() {
                if had.id == row.id && had.kind == row.kind {
                    if let Some(items) = kept.items.get(j).cloned().flatten() {
                        if row.size == 0 {
                            row.size = had.size;
                        }
                        return Some(items);
                    }
                }
            }
            None
        })
        .collect()
}

/// The same items in the same order (catalog.ts `sameIds`)
pub fn same_ids(a: &[Item], b: &[Item]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id)
}

/// The two pages have the same rows (ids and kinds): a fresh page can be put in place without rebuilding
pub fn same_rows(a: &Page, b: &Page) -> bool {
    a.rows.len() == b.rows.len() && a.rows.iter().zip(&b.rows).all(|(x, y)| x.id == y.id && x.kind == y.kind)
}

// ---- JSON

fn kind_name(k: RowKind) -> &'static str {
    match k {
        RowKind::Hero => "hero",
        RowKind::Landscape => "landscape",
        RowKind::Poster => "poster",
        RowKind::Category => "category",
        RowKind::Text => "text",
        RowKind::Live => "live",
    }
}

fn kind_of(s: &str) -> RowKind {
    match s {
        "hero" => RowKind::Hero,
        "poster" => RowKind::Poster,
        "category" => RowKind::Category,
        "text" => RowKind::Text,
        "live" => RowKind::Live,
        _ => RowKind::Landscape,
    }
}

fn source_name(s: Source) -> &'static str {
    match s {
        Source::List => "list",
        Source::User => "user",
        Source::Recommendation => "recommendation",
        Source::Page => "page",
    }
}

fn source_of(s: &str) -> Source {
    match s {
        "user" => Source::User,
        "recommendation" => Source::Recommendation,
        "page" => Source::Page,
        _ => Source::List,
    }
}

fn user_list_name(l: Option<UserList>) -> &'static str {
    match l {
        Some(UserList::Continue) => "continue",
        Some(UserList::Bookmarks) => "bookmarks",
        None => "",
    }
}

fn user_list_of(s: &str) -> Option<UserList> {
    match s {
        "continue" => Some(UserList::Continue),
        "bookmarks" => Some(UserList::Bookmarks),
        _ => None,
    }
}

pub fn item_to_json(it: &Item) -> Value {
    let mut v = json!({
        "id": it.id, "type": it.kind, "title": it.title, "subtitle": it.subtitle, "description": it.description,
        "path": it.path, "watchPath": it.watch_path, "duration": it.duration, "episodeNumber": it.episode_number,
        "seasonNumber": it.season_number, "year": it.year,
        "images": { "tile": it.images.tile, "poster": it.images.poster, "wallpaper": it.images.wallpaper },
        "progress": it.progress, "showId": it.show_id, "preview": it.preview, "trailers": it.trailers,
    });
    if let Some(e) = &it.event {
        v["event"] = json!({ "start": e.start, "end": e.end, "channelId": e.channel_id, "vodId": e.vod_id });
    }
    v
}

fn st(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn n32(v: &Value, k: &str) -> u32 {
    v[k].as_u64().unwrap_or(0) as u32
}

pub fn item_from_json(v: &Value) -> Option<Item> {
    if !v.is_object() {
        return None;
    }
    Some(Item {
        id: st(v, "id"),
        kind: st(v, "type"),
        title: st(v, "title"),
        subtitle: st(v, "subtitle"),
        description: st(v, "description"),
        path: st(v, "path"),
        watch_path: st(v, "watchPath"),
        duration: n32(v, "duration"),
        episode_number: n32(v, "episodeNumber"),
        season_number: n32(v, "seasonNumber"),
        year: n32(v, "year"),
        images: Images { tile: st(&v["images"], "tile"), poster: st(&v["images"], "poster"), wallpaper: st(&v["images"], "wallpaper") },
        list: None,
        progress: v["progress"].as_f64().unwrap_or(0.0) as f32,
        seen: false,
        badge: String::new(),
        show_id: st(v, "showId"),
        event: v.get("event").filter(|e| e.is_object()).map(|e| LiveEvent {
            start: e["start"].as_i64().unwrap_or(0),
            end: e["end"].as_i64().unwrap_or(0),
            channel_id: st(e, "channelId"),
            vod_id: st(e, "vodId"),
        }),
        preview: st(v, "preview"),
        trailers: v["trailers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
    })
}

fn row_to_json(r: &Row) -> Value {
    json!({
        "id": r.id, "title": r.title, "kind": kind_name(r.kind), "items": r.items.iter().filter(|i| i.list.is_none()).map(item_to_json).collect::<Vec<_>>(),
        "next": r.next, "size": r.size, "source": source_name(r.source), "contentId": r.content_id, "pages": r.pages,
        "path": r.path, "list": user_list_name(r.list),
    })
}

fn row_from_json(v: &Value) -> Option<Row> {
    if !v.is_object() {
        return None;
    }
    Some(Row {
        id: st(v, "id"),
        title: st(v, "title"),
        kind: kind_of(v["kind"].as_str().unwrap_or("")),
        items: v["items"].as_array().map(|a| a.iter().filter_map(item_from_json).collect()).unwrap_or_default(),
        next: st(v, "next"),
        size: v["size"].as_u64().unwrap_or(0) as usize,
        source: source_of(v["source"].as_str().unwrap_or("")),
        content_id: st(v, "contentId"),
        pages: st(v, "pages"),
        path: st(v, "path"),
        list: user_list_of(v["list"].as_str().unwrap_or("")),
    })
}

impl Kept {
    pub fn to_json(&self) -> Value {
        json!({
            "who": self.who,
            "page": { "path": self.page.path, "title": self.page.title, "template": self.page.template,
                      "rows": self.page.rows.iter().map(row_to_json).collect::<Vec<_>>() },
            "items": self.items.iter().map(|i| match i {
                Some(list) => Value::Array(list.iter().map(item_to_json).collect()),
                None => Value::Null,
            }).collect::<Vec<_>>(),
        })
    }

    /// None for anything that is not a kept page (an old or damaged store entry is simply not used)
    pub fn from_json(v: &Value) -> Option<Kept> {
        let page = v.get("page").filter(|p| p.is_object())?;
        let rows: Vec<Row> = page["rows"].as_array()?.iter().map(row_from_json).collect::<Option<_>>()?;
        let items: Vec<Option<Vec<Item>>> = v["items"]
            .as_array()?
            .iter()
            .map(|i| i.as_array().map(|a| a.iter().filter_map(item_from_json).collect()))
            .collect();
        Some(Kept {
            who: st(v, "who"),
            page: Page { path: st(page, "path"), title: st(page, "title"), template: st(page, "template"), rows, ..Default::default() },
            items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            kind: "episode".into(),
            title: format!("T{id}"),
            path: format!("/p/{id}"),
            duration: 1800,
            images: Images { tile: "t.jpg".into(), ..Default::default() },
            progress: 0.5,
            event: Some(LiveEvent { start: 1, end: 2, channel_id: "c".into(), vod_id: "v".into() }),
            ..Default::default()
        }
    }

    fn row(id: &str, kind: RowKind, items: Vec<Item>) -> Row {
        Row { id: id.into(), title: id.into(), kind, items, size: 24, next: "/lists/x".into(), source: Source::User, list: Some(UserList::Continue), ..Default::default() }
    }

    fn kept() -> Kept {
        Kept {
            who: "Mads".into(),
            page: Page { path: "/".into(), rows: vec![row("hero", RowKind::Hero, vec![item("h")]), row("a", RowKind::Landscape, vec![]), row("b", RowKind::Poster, vec![])], ..Default::default() },
            items: vec![None, Some(vec![item("1"), item("2")]), Some(vec![])],
        }
    }

    #[test]
    fn a_kept_page_survives_json() {
        let k = kept();
        let back = Kept::from_json(&serde_json::from_str(&k.to_json().to_string()).unwrap()).unwrap();
        assert_eq!(back, k);
    }

    #[test]
    fn damaged_entries_are_not_used() {
        assert!(Kept::from_json(&json!(null)).is_none());
        assert!(Kept::from_json(&json!({"who": "x"})).is_none());
        assert!(Kept::from_json(&json!({"page": {"rows": 3}, "items": []})).is_none());
        assert!(Kept::from_json(&json!({"page": {"rows": []}})).is_none());
    }

    #[test]
    fn se_alle_tiles_are_not_stored() {
        let mut r = row("a", RowKind::Landscape, vec![item("1")]);
        r.items.push(Item { id: "more-a".into(), list: Some(Box::default()), ..Default::default() });
        assert_eq!(row_to_json(&r)["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn rows_that_came_without_tiles_get_the_kept_ones() {
        let k = kept();
        let mut page = Page { rows: vec![row("hero", RowKind::Hero, vec![item("h2")]), row("a", RowKind::Landscape, vec![]), row("b", RowKind::Poster, vec![]), row("c", RowKind::Landscape, vec![])], ..Default::default() };
        page.rows[1].size = 0;
        let got = kept_for(&mut page, &k);
        assert_eq!(got[0], None, "the hero came with its tiles");
        assert_eq!(got[1].as_ref().map(|v| v.len()), Some(2));
        assert_eq!(page.rows[1].size, 24, "the size of the stored row");
        assert_eq!(got[2], Some(vec![]), "empty at the last start stays empty until DR says otherwise");
        assert_eq!(got[3], None, "a new row");
        // The same id with another kind is another row
        let mut other = Page { rows: vec![row("a", RowKind::Poster, vec![])], ..Default::default() };
        assert_eq!(kept_for(&mut other, &k), vec![None]);
    }

    #[test]
    fn same_rows_compares_ids_and_kinds() {
        let a = kept().page;
        let mut b = a.clone();
        assert!(same_rows(&a, &b));
        b.rows[1].kind = RowKind::Poster;
        assert!(!same_rows(&a, &b));
        b.rows.pop();
        assert!(!same_rows(&a, &b));
    }
}
