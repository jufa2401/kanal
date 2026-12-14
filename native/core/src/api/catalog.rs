//! DR's catalogue (port of src/dr/api/catalog.ts): pages (Forside, categories, Ramasjang), lists (rows loaded on
//! demand, "Se alle" paged) and DR's image URLs (dr.ts imageUrl). Raw JSON is reduced to small structs at once.
//! Anonymous for now: the login variants (DR's non-CDN host, the user's own rows, recommendations) come with the
//! account work, which only needs to swap `api()`/`params()` and fill `get_row_items` for user/recommendation rows.

use super::account::Account;
use super::cache::cache;
use crate::net::Net;
use serde_json::Value;
use std::time::Duration;

pub const API: &str = "https://production-cdn.dr-massive.com/api";
/// Requests with a login go past the CDN
pub const API_LOGIN: &str = "https://production.dr-massive.com/api";
const PARAMS: &str = "device=web_browser&lang=da&ff=idp%2Cldp%2Crpt&geoLocation=dk&isDeviceAbroad=false&sub=Anonymous&segments=drtv%2Coptedout";
const PARAMS_LOGIN: &str = "device=web_browser&lang=da&ff=idp%2Cldp%2Crpt&geoLocation=dk&isDeviceAbroad=false&sub=Registered&segments=drtv%2Coptedin";
/// Personal lists and recommendations time out (504) with the long set above
const SHORT_LOGIN: &str = "device=web_browser&lang=da&sub=Registered&segments=drtv%2Coptedin";
/// A page's first list (A-Å letters) without DR's feature flags (with them it comes as a list detail page)
const SHORT: &str = "device=web_browser&lang=da&sub=Anonymous&segments=drtv%2Coptedout";
pub const PAGE_TTL: Duration = Duration::from_secs(5 * 60);
pub const LIST_SIZE: usize = 24;
/// Tile images: JPEG (the TV's SDL2_image decodes JPEG and PNG; its WebP support is not built in)
/// Artwork format asked of DR's image server: WebP (smaller, as the web app asks) once ui/images.rs has loaded the
/// TV's libwebp, JPEG otherwise (the TV's SDL2_image has no WebP)
static WEBP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_webp(on: bool) {
    WEBP.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether tile artwork is asked as WebP (see `set_webp`)
pub fn webp() -> bool {
    WEBP.load(std::sync::atomic::Ordering::Relaxed)
}

fn tile_format() -> &'static str {
    if webp() { "webp" } else { "jpg" }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Images {
    pub tile: String,
    pub poster: String,
    pub wallpaper: String,
}

/// DR's live sport and events: when, on which channel, and the recording after
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveEvent {
    /// ms since the epoch
    pub start: i64,
    pub end: i64,
    pub channel_id: String,
    /// The recording once it is over ('' = none)
    pub vod_id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub id: String,
    /// episode | program | movie | season | show | link | channel | event | more
    pub kind: String,
    pub title: String,
    /// "Sæson 2, afsnit 4" or DR's extra details line
    pub subtitle: String,
    pub description: String,
    pub path: String,
    /// /se/... when the item itself is playable
    pub watch_path: String,
    /// seconds, 0 when unknown
    pub duration: u32,
    pub episode_number: u32,
    pub season_number: u32,
    pub year: u32,
    pub images: Images,
    /// Only on a "Se alle" tile: the row whose whole list it opens
    pub list: Option<Box<Row>>,
    /// How far the user has watched it (0..1), for "Se videre"
    pub progress: f32,
    /// Finished: a check on the tile (an episode in its season, `series::mark`)
    pub seen: bool,
    /// A short label on the artwork where the user is in a season ("Fortsæt", "Næste", "Spiller nu"; '' for none)
    pub badge: String,
    /// Episodes and seasons: their series
    pub show_id: String,
    pub event: Option<LiveEvent>,
}

/// hero = large top banner, poster = 2:3, landscape = 16:9, category = small cards, text = text links, live = channels
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowKind {
    Hero,
    #[default]
    Landscape,
    Poster,
    Category,
    Text,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// One of DR's lists
    #[default]
    List,
    /// The user's own (Se videre, Min liste)
    User,
    /// DR's recommendations (need a login)
    Recommendation,
    /// The first list on a page of its own (A-Å letters: /a-aa/a; the category pages make these)
    #[allow(dead_code)]
    Page,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserList {
    Continue,
    Bookmarks,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub kind: RowKind,
    pub items: Vec<Item>,
    /// Where the items come from when they were not sent with the page
    pub next: String,
    /// Items in DR's whole list (0 = not one of DR's lists)
    pub size: usize,
    pub source: Source,
    /// Recommendations on a programme page: what they are for (DR's customId)
    pub content_id: String,
    /// DR's path for the next pages of the list (its page=N is replaced)
    pub pages: String,
    /// Source::Page: the page whose first list this is
    pub path: String,
    pub list: Option<UserList>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Season {
    pub id: String,
    pub number: u32,
    pub title: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub path: String,
    pub title: String,
    pub template: String,
    pub rows: Vec<Row>,
    /// Detail pages: the programme, episode or season itself
    pub item: Option<Item>,
    pub show_title: String,
    pub seasons: Vec<Season>,
    pub season_id: String,
    pub episodes: Vec<Item>,
}

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn num(v: &Value) -> u32 {
    v.as_f64().map(|f| f.max(0.0) as u32).unwrap_or(0)
}

/// A text DR's editors wrote ('' for none, and for DR's placeholder for one not written: a link's "LinkItem")
fn written(text: &Value) -> String {
    let t = text.as_str().unwrap_or("");
    let trimmed = t.trim();
    let placeholder = trimmed.len() > 4
        && trimmed.ends_with("Item")
        && trimmed.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && trimmed.chars().all(|c| c.is_ascii_alphabetic());
    if placeholder { String::new() } else { t.to_string() }
}

/// `Date.parse` of DR's ISO times (one parser for the app: `danish_time::parse_iso`)
pub use crate::danish_time::parse_iso as parse_iso_ms;

pub fn to_item(raw: &Value) -> Item {
    let cf = &raw["customFields"];
    let img = &raw["images"];
    let kind = s(&raw["type"]);
    let contextual = s(&raw["contextualTitle"]);
    let mut item = Item {
        id: s(&raw["id"]),
        title: s(&raw["title"]),
        // A link's contextualTitle is an internal editors' label ("DRTV Kategori | Nyheder"), not for viewers
        subtitle: if kind == "link" {
            String::new()
        } else if !contextual.is_empty() {
            contextual
        } else {
            s(&cf["ExtraDetails"])
        },
        description: {
            let short = written(&raw["shortDescription"]);
            if short.is_empty() { written(&raw["description"]) } else { short }
        },
        path: s(&raw["path"]),
        watch_path: s(&raw["watchPath"]),
        duration: num(&raw["duration"]),
        episode_number: num(&raw["episodeNumber"]),
        season_number: num(&raw["seasonNumber"]),
        year: num(&raw["releaseYear"]),
        images: Images { tile: s(&img["tile"]), poster: s(&img["poster"]), wallpaper: s(&img["wallpaper"]) },
        show_id: s(&raw["showId"]),
        kind,
        ..Default::default()
    };
    if item.kind == "event" {
        if let (Some(start), Some(end)) =
            (raw["eventStartDate"].as_str().and_then(parse_iso_ms), raw["eventEndDate"].as_str().and_then(parse_iso_ms))
        {
            let vod = s(&raw["vodItemWatchPath"]);
            let vod_id = vod.rsplit_once('_').map(|(_, id)| id).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
            item.event = Some(LiveEvent { start, end, channel_id: s(&cf["ChannelId"]), vod_id: vod_id.unwrap_or("").to_string() });
        }
    }
    item
}

pub fn row_kind(template: &str) -> RowKind {
    if template.starts_with("DRH") {
        RowKind::Hero
    } else if template.starts_with("DREPG") {
        RowKind::Live
    } else if template.starts_with("TX") {
        RowKind::Text
    } else if template.starts_with('P') {
        RowKind::Poster
    } else if template.starts_with('S') {
        RowKind::Category
    } else {
        RowKind::Landscape
    }
}

fn map_items(list: &Value) -> Vec<Item> {
    list.as_array().map(|a| a.iter().map(to_item).collect()).unwrap_or_default()
}

pub fn to_page(raw: &Value) -> Page {
    let mut rows = Vec::new();
    let main = raw.get("item").filter(|v| v.is_object());
    // An episode's page carries its season, with the series, like a season's page
    let season = main.and_then(|m| m.get("season").filter(|v| v.is_object())).or(main);
    let show = season.and_then(|s| s.get("show").filter(|v| v.is_object()));
    // A programme page's recommendations are for its series (DR's own apps do the same)
    let content_id = match main {
        Some(m) => {
            let sc = show.map(|sh| s(&sh["customId"])).unwrap_or_default();
            if sc.is_empty() { s(&m["customId"]) } else { sc }
        }
        None => String::new(),
    };
    for (i, e) in raw["entries"].as_array().into_iter().flatten().enumerate() {
        let list = &e["list"];
        if !list.is_object() {
            continue;
        }
        let etype = e["type"].as_str().unwrap_or("");
        let template = e["template"].as_str().unwrap_or("");
        let paging = s(&list["paging"]["next"]);
        // Logged in: the user's own lists and DR's recommendations, loaded on demand
        if etype == "UserEntry" || etype == "RecommendationEntry" {
            let user = etype == "UserEntry";
            let list_id = s(&list["id"]);
            rows.push(Row {
                list: match (user, list_id.as_str()) {
                    (true, "ContinueWatching") => Some(UserList::Continue),
                    (true, "Bookmarks") => Some(UserList::Bookmarks),
                    _ => None,
                },
                id: list_id,
                title: s(&e["title"]),
                kind: row_kind(template),
                next: if user { paging.clone() } else { String::new() },
                source: if user { Source::User } else { Source::Recommendation },
                content_id: if user { String::new() } else { content_id.clone() },
                pages: if user { paging } else { String::new() },
                ..Default::default()
            });
            continue;
        }
        // Custom widgets (ads, banners) are skipped
        if etype != "ListEntry" {
            continue;
        }
        let items = map_items(&list["items"]);
        let next = if items.is_empty() { paging.clone() } else { String::new() };
        if items.is_empty() && next.is_empty() {
            continue;
        }
        let kind = row_kind(template);
        let id = s(&list["id"]);
        let title = s(&e["title"]);
        rows.push(Row {
            id: if id.is_empty() { i.to_string() } else { id },
            // DR names its text-link rows internally ("Top text links"): no heading
            title: if kind == RowKind::Text {
                String::new()
            } else if !title.is_empty() {
                title
            } else {
                s(&list["title"])
            },
            kind,
            items,
            next,
            size: list["size"].as_u64().unwrap_or(0) as usize,
            source: Source::List,
            pages: paging,
            ..Default::default()
        });
    }
    let seasons = show
        .and_then(|sh| sh["seasons"]["items"].as_array())
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(k, r)| Season {
                    id: s(&r["id"]),
                    number: match num(&r["seasonNumber"]) {
                        0 => k as u32 + 1,
                        n => n,
                    },
                    title: s(&r["title"]),
                    path: s(&r["path"]),
                })
                .collect()
        })
        .unwrap_or_default();
    Page {
        path: s(&raw["path"]),
        title: s(&raw["title"]),
        template: s(&raw["template"]),
        rows,
        item: main.map(to_item),
        show_title: show.map(|sh| s(&sh["title"])).unwrap_or_default(),
        seasons,
        season_id: season.map(|se| s(&se["id"])).unwrap_or_default(),
        episodes: season.map(|se| map_items(&se["episodes"]["items"])).unwrap_or_default(),
    }
}

/// encodeURIComponent
pub use super::http::url_encode as encode;

/// A page's URL: logged in, from DR's non-CDN host with the registered parameters (the page then carries the
/// user's own rows)
pub fn page_url_as(path: &str, logged_in: bool) -> String {
    let (api, params) = if logged_in { (API_LOGIN, PARAMS_LOGIN) } else { (API, PARAMS) };
    format!("{api}/page?path={}&item_detail_expand=all&list_page_size={LIST_SIZE}&max_list_prefetch=3&{params}", encode(path))
}

pub fn page_url(path: &str) -> String {
    page_url_as(path, crate::session::logged_in())
}

/// With the login when there is one (the token goes to the CDN host as well, as in the web app)
fn load_json(net: &Net, url: &str) -> Result<Value, String> {
    if let Some(s) = crate::session::get().filter(|s| s.auth.is_logged_in()) {
        return s.auth.get_with_login(url).map_err(|e| e.to_string());
    }
    serde_json::from_str(&net.text(url)?).map_err(|e| format!("{url}: {e}"))
}

/// A page by its path ("/", "/kategorier", "/saeson/...", "/program/..."), cached for 5 min
pub fn get_page(net: &Net, path: &str) -> Result<Page, String> {
    cache().cached(&page_url(path), PAGE_TTL, |raw: Value| to_page(&raw), |url| load_json(net, url))
}

/// A page already in the cache (a season whose tab is chosen shows at once)
pub fn page_kept(path: &str) -> bool {
    cache().is_kept(&page_url(path), PAGE_TTL)
}

/// The user's own list (Se videre, Min liste) or DR's recommendations, which need the login
fn account() -> Result<&'static Account, String> {
    crate::session::get().filter(|s| s.auth.is_logged_in()).map(|s| &s.account).ok_or_else(|| "kræver login".to_string())
}

fn get_list(net: &Net, url: &str) -> Result<Vec<Item>, String> {
    cache().cached(url, PAGE_TTL, |raw: Value| map_items(&raw["items"]), |url| load_json(net, url))
}

/// The URL of the items of a row that came without them (DR's lists only; None for the login's rows)
pub fn row_items_url(row: &Row) -> Option<String> {
    match row.source {
        Source::List if !row.next.is_empty() => {
            Some(format!("{API}{}{}device=web_browser", row.next, if row.next.contains('?') { "&" } else { "?" }))
        }
        _ => None,
    }
}

/// The items of a row that came without them. The row may learn its id, size and paging (A-Å pages), so it is
/// handed back along with the items.
pub fn get_row_items(net: &Net, mut row: Row) -> Result<(Row, Vec<Item>), String> {
    match row.source {
        Source::User => user_items(account()?, row),
        Source::Recommendation => recommendation_items(account()?, row),
        Source::Page => {
            let (api, params) = if crate::session::logged_in() { (API_LOGIN, SHORT_LOGIN) } else { (API, SHORT) };
            let url = format!(
                "{api}/page?path={}&item_detail_expand=all&list_page_size={LIST_SIZE}&max_list_prefetch=1&{params}",
                encode(&row.path)
            );
            let page = cache().cached(&url, PAGE_TTL, |raw: Value| to_page(&raw), |url| load_json(net, url))?;
            let Some(list) = page.rows.into_iter().next() else {
                return Ok((row, Vec::new()));
            };
            row.id = list.id.clone();
            row.size = list.size;
            row.pages = list.pages.clone();
            let (_, items) = get_row_items(net, list)?;
            Ok((row, items))
        }
        Source::List => match row_items_url(&row) {
            Some(url) => {
                let items = get_list(net, &url)?;
                Ok((row, items))
            }
            None => {
                let items = row.items.clone();
                Ok((row, items))
            }
        },
    }
}

/// One page of the user's own list by DR's paging path (a row's `next`/`pages`); a row that is none of the two
/// lists is read like "Min liste" (no progress bars)
pub struct UserPage {
    pub size: usize,
    pub items: Vec<Item>,
}

fn user_page(a: &Account, row: &Row, path: &str) -> Result<UserPage, String> {
    use crate::session::{from_account, to_account_list};
    let list = to_account_list(row.list.unwrap_or(UserList::Bookmarks));
    let page = a.user_list(list, path).map_err(|e| e.to_string())?;
    Ok(UserPage { size: page.size, items: page.items.iter().map(from_account).collect() })
}

/// A row of the user's own list: its first page (DR's paging path in `next`); the row learns the list's size
fn user_items(a: &Account, mut row: Row) -> Result<(Row, Vec<Item>), String> {
    let page = user_page(a, &row, &row.next)?;
    row.size = page.size;
    Ok((row, page.items))
}

/// DR's recommendation row; the row's heading may be completed by DR ("Fordi du så: Testprogram")
fn recommendation_items(a: &Account, mut row: Row) -> Result<(Row, Vec<Item>), String> {
    let r = a.recommendations(&row.id, &row.content_id, &row.title).map_err(|e| e.to_string())?;
    row.title = r.title;
    Ok((row, r.items.iter().map(crate::session::from_account).collect()))
}

/// Page `page` (2..) of the user's list by DR's paging path (none: nothing more)
fn user_list_page(a: &Account, row: Row, page: usize) -> Result<(Row, Vec<Item>), String> {
    if row.pages.is_empty() {
        return Ok((row, Vec::new()));
    }
    let got = user_page(a, &row, &replace_page(&row.pages, page))?;
    Ok((row, got.items))
}

/// The URL of page `page` (2..) of a row's whole list: DR's own paging path for the list (keeps its filter and
/// page size), else /lists/<id>
pub fn list_page_url(row: &Row, page: usize) -> String {
    if !row.pages.is_empty() {
        let path = replace_page(&row.pages, page);
        return format!("{API}{path}&device=web_browser&lang=da");
    }
    let params = if crate::session::logged_in() { PARAMS_LOGIN } else { PARAMS };
    format!("{API}/lists/{}?page_size={LIST_SIZE}&page={page}&{params}", row.id)
}

/// DR's paging path with its page=N set to page
fn replace_page(path: &str, page: usize) -> String {
    for sep in ['?', '&'] {
        let key = format!("{sep}page=");
        if let Some(i) = path.find(&key) {
            let start = i + key.len();
            let end = path[start..].find(|c: char| !c.is_ascii_digit()).map(|e| start + e).unwrap_or(path.len());
            if end > start {
                return format!("{}{page}{}", &path[..start], &path[end..]);
            }
        }
    }
    path.to_string()
}

/// One page of a row's whole list ("Se alle", A-Å); page 1 is the row's own items
pub fn get_list_page(net: &Net, row: Row, page: usize) -> Result<(Row, Vec<Item>), String> {
    if page <= 1 {
        return get_row_items(net, row);
    }
    if row.source == Source::User {
        return user_list_page(account()?, row, page);
    }
    let items = get_list(net, &list_page_url(&row, page))?;
    Ok((row, items))
}

/// Rows of DR's lists end with a "Se alle" tile (with the first item's image) that opens the whole list
pub fn with_more(row: &Row, items: Vec<Item>) -> Vec<Item> {
    let kinds = matches!(row.kind, RowKind::Landscape | RowKind::Poster | RowKind::Category);
    if items.is_empty() || row.source == Source::Recommendation || row.size == 0 || !kinds {
        return items;
    }
    let mut whole = row.clone();
    whole.items = items.clone();
    let more = Item {
        id: format!("more-{}", row.id),
        kind: "more".into(),
        title: "Se alle".into(),
        subtitle: format!("{} titler", row.size),
        images: items[0].images.clone(),
        list: Some(Box::new(whole)),
        ..Default::default()
    };
    let mut out = items;
    out.push(more);
    out
}

/// True when opening the item shows its detail page (not a list, channel or link)
pub fn opens_detail(item: &Item) -> bool {
    !item.path.is_empty() && item.list.is_none() && item.kind != "link" && item.kind != "channel" && !item.path.starts_with("/kanal/")
}

/// OK on this tile starts playback at once (the TV app's one-press play) instead of opening its page: a single
/// playable title (an episode, a film or other standalone programme) anywhere, and any title in the user's "Se videre"
/// (`list`: the row it sits in). Series and seasons, links, channels, events and "Se alle" tiles are never played
/// from a tile, and nothing without an id (the player's own page links) is.
pub fn plays_on_ok(item: &Item, list: Option<UserList>) -> bool {
    let single = matches!(item.kind.as_str(), "episode" | "program" | "movie");
    let in_continue = list == Some(UserList::Continue) && !matches!(item.kind.as_str(), "show" | "season" | "link" | "channel" | "event" | "more");
    !item.id.is_empty() && item.list.is_none() && item.event.is_none() && (single || in_continue) && !item.path.starts_with("/kanal/")
}

/// "58 min" / "1 t 29 min" / "1 t" (detail pages, the player)
pub fn format_duration(seconds: u32) -> String {
    if seconds == 0 {
        return String::new();
    }
    let min = (seconds as f64 / 60.0).round() as u32;
    if min < 60 {
        format!("{min} min")
    } else if min % 60 != 0 {
        format!("{} t {} min", min / 60, min % 60)
    } else {
        format!("{} t", min / 60)
    }
}

pub fn next_url(id: &str) -> String {
    format!("{API}/items/{id}/next?{SHORT}")
}

pub fn related_url(id: &str) -> String {
    format!("{API}/items/{id}/related?{SHORT}")
}

/// DR's answer to `next`: `{"next": {item}}`; an empty body, or none, after a film, a single programme or a
/// series' last episode
pub fn parse_next(body: &str) -> Option<Item> {
    let raw: Value = serde_json::from_str(body.trim()).ok()?;
    raw.get("next").filter(|n| n.is_object()).map(to_item)
}

/// What DR plays after an item (the next episode, also into the next season). The web app asks with the profile's
/// token; DR answers the same without one (checked live), so this works logged out. None: nothing comes after.
pub fn get_next(net: &Net, id: &str) -> Result<Option<Item>, String> {
    if let Ok(a) = account() {
        return Ok(a.next(id).map_err(|e| e.to_string())?.map(|n| crate::session::from_account(&n)));
    }
    Ok(parse_next(&net.text(&next_url(id))?))
}

/// DR's "Du vil måske også kunne lide" for an item. DR answers 401 without a login: an Err until the account
/// phase swaps in the login's host and token.
pub fn get_related(net: &Net, id: &str) -> Result<Vec<Item>, String> {
    if let Ok(a) = account() {
        return Ok(a.related(id).map_err(|e| e.to_string())?.iter().map(crate::session::from_account).collect());
    }
    get_list(net, &related_url(id))
}

fn set_param(url: &str, name: &str, value: &str) -> String {
    let key = format!("{name}=");
    let i = url.find(&format!("?{key}")).or_else(|| url.find(&format!("&{key}")));
    match i {
        None => format!("{url}{}{key}{value}", if url.contains('?') { "&" } else { "?" }),
        Some(i) => {
            let start = i + 1 + key.len();
            let end = url[start..].find('&').map(|e| start + e);
            format!("{}{value}{}", &url[..start], end.map(|e| &url[e..]).unwrap_or(""))
        }
    }
}

/// DR's image server resizes: a URL for the size the app draws (screen pixels), in the tile format (WebP or JPEG)
/// unless format is given
pub fn image_url(url: &str, width: i32, height: i32, format: Option<&str>) -> String {
    image_url_as(url, width, height, format.unwrap_or(tile_format()))
}

fn image_url_as(url: &str, width: i32, height: i32, f: &str) -> String {
    if !url.contains("/ResizeImage/") {
        return url.to_string();
    }
    let mut out = set_param(url, "Format", &format!("'{f}'"));
    out = set_param(&out, "Quality", if f == "png" { "85" } else { "75" });
    out = set_param(&out, "Width", &width.to_string());
    out = set_param(&out, "Height", &height.to_string());
    if !out.contains("ResizeAction=") {
        out.push_str("&ResizeAction='fill'&HorizontalAlignment='center'&VerticalAlignment='top'");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw_item(id: u64, title: &str) -> Value {
        json!({"id": id, "type": "program", "title": title, "path": format!("/program/{id}"),
               "images": {"tile": format!("https://img/ResizeImage/{id}?Width=1"), "poster": "p.jpg"}})
    }

    #[test]
    fn item_fields() {
        let it = to_item(&json!({
            "id": 123, "type": "episode", "title": "Afsnit", "contextualTitle": "Sæson 2, afsnit 4",
            "shortDescription": "Kort.", "description": "Lang.", "path": "/se/x_123", "watchPath": "/se/x",
            "duration": 3540, "episodeNumber": 4, "seasonNumber": 2, "releaseYear": 2024, "showId": 99,
            "images": {"tile": "t", "wallpaper": "w"}, "customFields": {"ExtraDetails": "ignored"}
        }));
        assert_eq!(it.id, "123");
        assert_eq!(it.subtitle, "Sæson 2, afsnit 4");
        assert_eq!(it.description, "Kort.");
        assert_eq!((it.duration, it.episode_number, it.season_number, it.year), (3540, 4, 2, 2024));
        assert_eq!(it.show_id, "99");
        assert_eq!(it.images, Images { tile: "t".into(), poster: "".into(), wallpaper: "w".into() });
    }

    #[test]
    fn link_has_no_subtitle_and_placeholder_text_is_dropped() {
        let it = to_item(&json!({"id": "l1", "type": "link", "title": "Nyheder", "contextualTitle": "DRTV Kategori | Nyheder",
                                 "shortDescription": " LinkItem ", "description": "Rigtig tekst"}));
        assert_eq!(it.subtitle, "");
        assert_eq!(it.description, "Rigtig tekst");
        let it = to_item(&json!({"id": 1, "customFields": {"ExtraDetails": "Dansk drama"}}));
        assert_eq!(it.subtitle, "Dansk drama");
    }

    #[test]
    fn event_times() {
        let it = to_item(&json!({"id": 5, "type": "event", "title": "Fodbold",
            "eventStartDate": "2026-12-03T19:00:00Z", "eventEndDate": "2026-12-03T21:00:00.500+01:00",
            "vodItemWatchPath": "/se/fodbold_445566", "customFields": {"ChannelId": 20875}}));
        let e = it.event.unwrap();
        assert_eq!(e.start, 1_796_324_400_000);
        assert_eq!(e.end, 1_796_324_400_000 + 3_600_000 + 500);
        assert_eq!(e.channel_id, "20875");
        assert_eq!(e.vod_id, "445566");
    }

    #[test]
    fn iso_times() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_ms("2000-03-01T00:00:00Z"), Some(951_868_800_000));
        assert_eq!(parse_iso_ms("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.25Z"), Some(250));
        assert_eq!(parse_iso_ms("nonsense"), None);
    }

    #[test]
    fn row_kinds() {
        assert_eq!(row_kind("DRH1"), RowKind::Hero);
        assert_eq!(row_kind("DREPG"), RowKind::Live);
        assert_eq!(row_kind("TX1"), RowKind::Text);
        assert_eq!(row_kind("P2"), RowKind::Poster);
        assert_eq!(row_kind("S1"), RowKind::Category);
        assert_eq!(row_kind("16:9"), RowKind::Landscape);
        assert_eq!(row_kind(""), RowKind::Landscape);
    }

    fn front_page() -> Value {
        json!({
            "path": "/", "title": "Forside", "template": "home",
            "entries": [
                {"type": "ListEntry", "template": "DRH1", "title": "Banner", "list": {"id": 1, "items": [raw_item(10, "Banner A"), raw_item(11, "Banner B")]}},
                {"type": "ListEntry", "template": "16:9", "title": "Nyt", "list": {"id": 2, "size": 40, "items": [raw_item(20, "Et"), raw_item(21, "To")],
                  "paging": {"next": "/lists/2?page=2&page_size=24"}}},
                {"type": "ListEntry", "template": "P1", "list": {"id": 3, "title": "Film", "items": [], "paging": {"next": "/lists/3?page=1"}}},
                {"type": "ListEntry", "template": "S1", "title": "Tom", "list": {"id": 4, "items": []}},
                {"type": "CustomEntry", "template": "ad", "list": {"id": 5, "items": [raw_item(50, "Reklame")]}},
                {"type": "ListEntry", "template": "TX1", "title": "Top text links", "list": {"id": 6, "items": [raw_item(60, "Nyheder")]}},
                {"type": "UserEntry", "template": "16:9", "title": "Se videre", "list": {"id": "ContinueWatching", "paging": {"next": "/account/profile/continue?page=1"}}},
                {"type": "RecommendationEntry", "template": "16:9", "title": "Fordi du så:", "list": {"id": "rec1"}},
                {"type": "ListEntry", "template": "16:9", "title": "Uden liste"}
            ]
        })
    }

    #[test]
    fn page_rows() {
        let p = to_page(&front_page());
        assert_eq!(p.title, "Forside");
        let ids: Vec<&str> = p.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3", "6", "ContinueWatching", "rec1"]);
        assert_eq!(p.rows[0].kind, RowKind::Hero);
        assert_eq!(p.rows[1].size, 40);
        assert_eq!(p.rows[1].next, "");
        assert_eq!(p.rows[1].pages, "/lists/2?page=2&page_size=24");
        // A row without items: its list's title, loaded from next
        assert_eq!(p.rows[2].title, "Film");
        assert_eq!(p.rows[2].kind, RowKind::Poster);
        assert_eq!(p.rows[2].next, "/lists/3?page=1");
        // Text rows: no heading
        assert_eq!(p.rows[3].title, "");
        assert_eq!(p.rows[4].source, Source::User);
        assert_eq!(p.rows[4].list, Some(UserList::Continue));
        assert_eq!(p.rows[5].source, Source::Recommendation);
        assert!(p.item.is_none());
    }

    #[test]
    fn season_page() {
        let p = to_page(&json!({"path": "/saeson/x", "item": {"id": 7, "type": "season", "title": "Sæson 1", "customId": "c7",
            "show": {"title": "Serien", "customId": "show9", "seasons": {"items": [{"id": 7, "title": "Sæson 1", "path": "/saeson/x"}, {"id": 8, "seasonNumber": 5}]}},
            "episodes": {"items": [raw_item(70, "Ep 1")]}},
            "entries": [{"type": "RecommendationEntry", "title": "Mere som dette", "list": {"id": "r"}}]}));
        assert_eq!(p.show_title, "Serien");
        assert_eq!(p.season_id, "7");
        assert_eq!(p.seasons.iter().map(|s| s.number).collect::<Vec<_>>(), [1, 5]);
        assert_eq!(p.episodes.len(), 1);
        assert_eq!(p.rows[0].content_id, "show9");
        assert_eq!(p.item.unwrap().title, "Sæson 1");
    }

    #[test]
    fn urls() {
        let u = page_url("/kategorier/dokumentar");
        assert!(u.starts_with("https://production-cdn.dr-massive.com/api/page?path=%2Fkategorier%2Fdokumentar&item_detail_expand=all&list_page_size=24&max_list_prefetch=3&device=web_browser"));
        assert!(u.ends_with("sub=Anonymous&segments=drtv%2Coptedout"));
        let row = Row { id: "3".into(), next: "/lists/3?page=1".into(), ..Default::default() };
        assert_eq!(row_items_url(&row).unwrap(), format!("{API}/lists/3?page=1&device=web_browser"));
        let row = Row { id: "2".into(), pages: "/lists/2?page=2&page_size=24".into(), ..Default::default() };
        assert_eq!(list_page_url(&row, 3), format!("{API}/lists/2?page=3&page_size=24&device=web_browser&lang=da"));
        let row = Row { id: "9".into(), ..Default::default() };
        assert!(list_page_url(&row, 2).starts_with(&format!("{API}/lists/9?page_size=24&page=2&")));
        assert_eq!(replace_page("/lists/x?param=TitleGroupKey:a&page=12&page_size=24", 2), "/lists/x?param=TitleGroupKey:a&page=2&page_size=24");
        assert_eq!(encode("/a-aa/æ"), "%2Fa-aa%2F%C3%A6");
    }

    #[test]
    fn logged_in_pages_come_from_the_non_cdn_host_with_the_registered_params() {
        let u = page_url_as("/mit-indhold", true);
        assert!(u.starts_with("https://production.dr-massive.com/api/page?path=%2Fmit-indhold&item_detail_expand=all&list_page_size=24&max_list_prefetch=3&device=web_browser"));
        assert!(u.ends_with("sub=Registered&segments=drtv%2Coptedin"));
        assert_eq!(page_url_as("/", false), page_url("/"));
        // Without init there is no login: the user's rows ask for one
        let row = Row { id: "Bookmarks".into(), source: Source::User, list: Some(UserList::Bookmarks), next: "/account/profile/bookmarks/list?page=1".into(), ..Default::default() };
        assert_eq!(get_row_items(&Net::new(), row.clone()).unwrap_err(), "kræver login");
        assert_eq!(get_list_page(&Net::new(), Row { pages: row.next.clone(), ..row }, 2).unwrap_err(), "kræver login");
    }

    /// A logged-in account over scripted replies
    fn logged_in_account() -> (Account, std::sync::Arc<crate::api::http::mock::MockHttp>) {
        use crate::api::auth::{Auth, Session, Token, now_ms};
        use crate::api::store::{Store, keys};
        let store = std::sync::Arc::new(Store::in_memory());
        let now = now_ms();
        let t = |v: &str| Token { value: v.into(), issued: now, expires: now + 48 * 3600_000, refreshable: true };
        store.save(keys::SESSION, &Session { refresh_token: "r".into(), account: Some(t("acc")), profile: Some(t("prof")), profile_id: "p".into(), name: "J".into(), platform: None });
        let http = std::sync::Arc::new(crate::api::http::mock::MockHttp::new());
        (Account::new(Auth::new(store, http.clone())), http)
    }

    #[test]
    fn the_logins_rows_fill_from_the_account() {
        use crate::api::http::Method;
        let (acc, http) = logged_in_account();
        let list = r#"{"size": 31, "items": [
            {"id": 4001, "type": "episode", "title": "Testprogram", "duration": 1000, "path": "/episode/testprogram-4001", "showId": 77, "images": {"tile": "t"}},
            {"id": "4002", "type": "movie", "title": "Film", "duration": 5400}]}"#;
        http.on(Method::Get, "https://production.dr-massive.com/api/account/profile/continue", Ok(list));
        http.on(Method::Get, "https://production.dr-massive.com/api/account/profile/watched", Ok(r#"{"4001": {"position": 250}}"#));
        let row = Row {
            id: "ContinueWatching".into(),
            source: Source::User,
            list: Some(UserList::Continue),
            next: "/account/profile/continue?page=1&sub=Registered".into(),
            pages: "/account/profile/continue?page=1&sub=Registered".into(),
            ..Default::default()
        };
        let (row, items) = user_items(&acc, row).unwrap();
        // The list's size comes with it (it makes the "Se alle" tile), the tiles are catalogue items with progress
        assert_eq!((row.size, items.len()), (31, 2));
        assert_eq!((items[0].id.as_str(), items[0].show_id.as_str(), items[0].duration, items[0].progress), ("4001", "77", 1000, 0.25));
        assert_eq!(with_more(&row, items.clone()).last().unwrap().title, "Se alle");
        // Its asks went to the non-CDN host with the profile token
        let first = &http.requests()[0];
        assert!(first.url.starts_with("https://production.dr-massive.com/api/account/profile/continue?page=1&sub=Registered&page_size=24"));
        assert_eq!(first.headers, [("Authorization".to_string(), "Bearer prof".to_string())]);
        // Later pages follow DR's paging path with page=N
        http.on(Method::Get, "https://production.dr-massive.com/api/account/profile/continue?page=2", Ok(list));
        let (_, more) = user_list_page(&acc, row.clone(), 2).unwrap();
        assert_eq!(more.len(), 2);
        assert!(http.requests().iter().any(|r| r.url.contains("continue?page=2&sub=Registered&page_size=24")));
        // No paging path: nothing more
        assert!(user_list_page(&acc, Row { pages: String::new(), ..row }, 2).unwrap().1.is_empty());
    }

    #[test]
    fn recommendations_complete_their_heading() {
        use crate::api::http::Method;
        let (acc, http) = logged_in_account();
        http.on(Method::Get, "https://production.dr-massive.com/api/recommendations/rec1?item_limit=18&content_id=show9&", Ok(r#"{"title": "Fordi du så: Testprogram", "items": [{"id": 5, "type": "show", "title": "Mere"}]}"#));
        let row = Row { id: "rec1".into(), title: "Fordi du så:".into(), source: Source::Recommendation, content_id: "show9".into(), ..Default::default() };
        let (row, items) = recommendation_items(&acc, row).unwrap();
        assert_eq!((row.title.as_str(), items.len(), items[0].title.as_str()), ("Fordi du så: Testprogram", 1, "Mere"));
    }

    #[test]
    fn more_tile() {
        let p = to_page(&front_page());
        let row = &p.rows[1];
        let items = with_more(row, row.items.clone());
        assert_eq!(items.len(), 3);
        let more = &items[2];
        assert_eq!((more.title.as_str(), more.subtitle.as_str(), more.kind.as_str()), ("Se alle", "40 titler", "more"));
        assert_eq!(more.images, items[0].images);
        assert_eq!(more.list.as_ref().unwrap().id, "2");
        assert!(!opens_detail(more));
        // No size, or a text row: no tile
        assert_eq!(with_more(&p.rows[3], p.rows[3].items.clone()).len(), 1);
        assert_eq!(with_more(&p.rows[0], p.rows[0].items.clone()).len(), 2);
    }

    #[test]
    fn detail_rules() {
        let mut it = to_item(&raw_item(1, "x"));
        assert!(opens_detail(&it));
        it.kind = "channel".into();
        assert!(!opens_detail(&it));
        it.kind = "program".into();
        it.path = "/kanal/dr1_20875".into();
        assert!(!opens_detail(&it));
    }

    #[test]
    fn one_press_play_rules() {
        let it = |kind: &str| Item { id: "7".into(), kind: kind.into(), path: format!("/{kind}/x_7"), ..Default::default() };
        // A single title plays; a series, a season, a link, a channel or an event keeps its page or list
        for kind in ["episode", "program", "movie"] {
            assert!(plays_on_ok(&it(kind), None), "{kind}");
        }
        for kind in ["show", "season", "link", "channel", "event", "more", ""] {
            assert!(!plays_on_ok(&it(kind), None), "{kind}");
            assert!(!plays_on_ok(&it(kind), Some(UserList::Bookmarks)), "{kind} in Min liste");
        }
        // Se videre: any title that can play, not a series, season or link
        assert!(plays_on_ok(&it("episode"), Some(UserList::Continue)));
        assert!(plays_on_ok(&it("link-ish"), Some(UserList::Continue)));
        assert!(!plays_on_ok(&it("show"), Some(UserList::Continue)));
        for kind in ["season", "link", "channel", "event", "more"] {
            assert!(!plays_on_ok(&it(kind), Some(UserList::Continue)), "{kind} in Se videre");
        }
        // Min liste is not Se videre
        assert!(plays_on_ok(&it("movie"), Some(UserList::Bookmarks)));
        assert!(!plays_on_ok(&it("show"), Some(UserList::Bookmarks)));
        // Never without an id, on a "Se alle" tile or a channel's path
        assert!(!plays_on_ok(&Item { id: String::new(), ..it("episode") }, None));
        assert!(!plays_on_ok(&Item { list: Some(Box::default()), ..it("program") }, Some(UserList::Continue)));
        assert!(!plays_on_ok(&Item { path: "/kanal/dr1_20875".into(), ..it("program") }, None));
        let ev = Item { event: Some(LiveEvent { start: 0, end: 1, channel_id: "c".into(), vod_id: String::new() }), ..it("program") };
        assert!(!plays_on_ok(&ev, None));
    }

    #[test]
    fn next_and_related() {
        assert_eq!(next_url("4001"), format!("{API}/items/4001/next?{SHORT}"));
        assert!(related_url("1").contains("/items/1/related?"));
        let it = parse_next(&json!({"sourceItemId": "1", "next": {"id": 2, "type": "episode", "title": "Næste", "path": "/episode/n_2"}}).to_string()).unwrap();
        assert_eq!((it.id.as_str(), it.kind.as_str(), it.title.as_str()), ("2", "episode", "Næste"));
        // The last episode: an empty body, or no "next"
        assert!(parse_next("").is_none() && parse_next("  \n").is_none() && parse_next("{}").is_none() && parse_next("null").is_none());
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "");
        assert_eq!(format_duration(3480), "58 min");
        assert_eq!(format_duration(5340), "1 t 29 min");
        assert_eq!(format_duration(3600), "1 t");
    }

    #[test]
    fn image_urls() {
        let u = image_url("https://asset-images.dr.dk/ResizeImage/abc?Width=100&Format='webp'", 384, 216, None);
        assert_eq!(u, "https://asset-images.dr.dk/ResizeImage/abc?Width=384&Format='jpg'&Quality=75&Height=216&ResizeAction='fill'&HorizontalAlignment='center'&VerticalAlignment='top'");
        assert_eq!(image_url("https://x/plain.jpg", 1, 1, None), "https://x/plain.jpg");
        let u = image_url("https://x/ResizeImage/l?ResizeAction='fit'", 66, 66, Some("png"));
        assert!(u.contains("Format='png'") && u.contains("Quality=85") && !u.contains("HorizontalAlignment"));
        let w = image_url_as("https://asset-images.dr.dk/ResizeImage/abc?Width=100", 384, 216, "webp");
        assert!(w.contains("Format='webp'") && w.contains("Quality=75"));
    }

    /// DR's real front page and a "Se alle" list from the host (network): cargo test --release -- --ignored
    #[test]
    #[ignore]
    fn live_front_page() {
        let net = Net::new();
        let page = get_page(&net, "/").unwrap();
        assert!(page.rows.len() > 5, "rows: {}", page.rows.len());
        assert_eq!(page.rows[0].kind, RowKind::Hero);
        for r in &page.rows {
            println!("{:?} {:?} '{}' items={} size={} next={} pages={}", r.kind, r.source, r.title, r.items.len(), r.size, r.next, r.pages);
        }
        let row = page.rows.iter().find(|r| r.size > LIST_SIZE && r.kind == RowKind::Landscape).expect("a long row").clone();
        let (row, first) = get_list_page(&net, row, 1).unwrap();
        let (_, second) = get_list_page(&net, row.clone(), 2).unwrap();
        println!("'{}': {} + {} items of {}", row.title, first.len(), second.len(), row.size);
        assert!(!second.is_empty() && second[0].id != first[0].id);
        let lazy = page.rows.iter().find(|r| !r.next.is_empty()).cloned();
        if let Some(lazy) = lazy {
            let (_, items) = get_row_items(&net, lazy.clone()).unwrap();
            println!("lazy row '{}': {} items", lazy.title, items.len());
        }
    }
}
