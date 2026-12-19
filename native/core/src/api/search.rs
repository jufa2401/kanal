//! DR's search: series, films and single programmes or episodes. Port of `search`/`searchKept`/`searchUrl` in
//! `src/dr/api/catalog.ts` (with `toItem`'s reduction of DR's raw items) and the response cache of
//! `src/dr/api/cache.ts` (5 minutes, 200 entries, keyed by URL).
//!
//! Blocking: `Searcher::search` does an HTTPS request, so call it from a worker thread, never the UI thread.
//! The search request is not authenticated (the web app uses the plain `getJson` for it); being logged in only
//! changes the `sub`/`segments` parameters.

use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

/// DR's new backend (the same host as `catalog::API`)
pub const API: &str = "https://api.drtv-platform.dr.dk/api";
/// Items in a DR list page, and the most search results asked for per group
pub const LIST_SIZE: usize = 24;
/// How long an answer is kept
pub const PAGE_TTL_MS: u64 = 5 * 60 * 1000;
const MAX_ENTRIES: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Images {
    pub tile: String,
    pub poster: String,
    pub wallpaper: String,
}

/// DR's live sport and events: when, on which channel, and the recording after (ms since the epoch)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveEvent {
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub channel_id: String,
    /// The recording once it is over ("" = none): its page path (`/se/...`), not an id (`catalog::LiveEvent::vod_id`)
    pub vod_id: String,
}

/// An item of DR's catalogue as the web app's `Item` (`toItem`), without the UI-only fields
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchItem {
    pub id: String,
    /// episode | program | movie | season | show | link | channel | event
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub path: String,
    /// /se/... when the item itself is playable
    pub watch_path: String,
    /// seconds, 0 when unknown
    pub duration: f64,
    pub episode_number: u32,
    pub season_number: u32,
    pub year: u32,
    pub images: Images,
    /// Episodes and seasons: their series
    pub show_id: Option<String>,
    pub event: Option<LiveEvent>,
    /// The short preview clip and the trailers' watch paths (catalog::preview_url / trailer_paths)
    pub preview: String,
    pub trailers: Vec<String>,
}

impl SearchItem {
    /// True for what can go on "Min liste" (`listable`)
    pub fn listable(&self) -> bool {
        matches!(self.kind.as_str(), "show" | "season" | "episode" | "program" | "movie")
    }

    /// What "Min liste" keeps for the item (`listId`): the series of an episode or a season
    pub fn list_id(&self) -> &str {
        self.show_id.as_deref().unwrap_or(&self.id)
    }

    /// True when opening it shows its detail page (`opensDetail`; search results are never "Se alle" tiles)
    pub fn opens_detail(&self) -> bool {
        !self.path.is_empty() && self.kind != "link" && self.kind != "channel" && !self.path.starts_with("/kanal/")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResult {
    pub series: Vec<SearchItem>,
    pub movies: Vec<SearchItem>,
    pub playable: Vec<SearchItem>,
}

impl SearchResult {
    pub fn is_empty(&self) -> bool {
        self.series.is_empty() && self.movies.is_empty() && self.playable.is_empty()
    }
}

// ---- JSON reduction

/// JS truthiness of a JSON value
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_none_or(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// JS `String(v)` for the scalar values DR sends
fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        _ => String::new(),
    }
}

fn text(raw: &Value, key: &str) -> String {
    raw.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn number(raw: &Value, key: &str) -> f64 {
    raw.get(key).and_then(Value::as_f64).filter(|f| f.is_finite() && *f > 0.0).unwrap_or(0.0)
}

/// A text DR's editors wrote ("" for none, and for DR's placeholder for one not written: a link item's
/// "LinkItem" — `^[A-Z][A-Za-z]*Item$` on the trimmed text)
fn written(text: &str) -> String {
    let t = text.trim();
    let placeholder = t.len() > 4
        && t.ends_with("Item")
        && t.as_bytes()[0].is_ascii_uppercase()
        && t[..t.len() - 4].bytes().all(|b| b.is_ascii_alphabetic());
    if text.is_empty() || placeholder { String::new() } else { text.to_string() }
}

/// DR's raw item reduced to what the app uses (`toItem`)
pub fn to_item(raw: &Value) -> SearchItem {
    let cf = raw.get("customFields").unwrap_or(&Value::Null);
    let img = raw.get("images").unwrap_or(&Value::Null);
    let kind = text(raw, "type");
    let subtitle = if kind == "link" {
        String::new()
    } else {
        let ctx = text(raw, "contextualTitle");
        if !ctx.is_empty() {
            ctx
        } else {
            cf.get("ExtraDetails").filter(|v| truthy(v)).map(js_string).unwrap_or_default()
        }
    };
    let description = {
        let short = written(&text(raw, "shortDescription"));
        if short.is_empty() { written(&text(raw, "description")) } else { short }
    };
    let mut item = SearchItem {
        id: raw.get("id").map(js_string).unwrap_or_default(),
        kind: kind.clone(),
        title: text(raw, "title"),
        subtitle,
        description,
        path: text(raw, "path"),
        watch_path: text(raw, "watchPath"),
        duration: number(raw, "duration"),
        episode_number: number(raw, "episodeNumber") as u32,
        season_number: number(raw, "seasonNumber") as u32,
        year: number(raw, "releaseYear") as u32,
        images: Images { tile: text(img, "tile"), poster: text(img, "poster"), wallpaper: text(img, "wallpaper") },
        show_id: None,
        event: None,
        preview: super::catalog::preview_url(raw),
        trailers: super::catalog::trailer_paths(raw),
    };
    if let Some(show) = raw.get("showId").filter(|v| truthy(v)) {
        item.show_id = Some(js_string(show));
    }
    let (start, end) = (text(raw, "eventStartDate"), text(raw, "eventEndDate"));
    if kind == "event" && !start.is_empty() && !end.is_empty() {
        // The recording by its page path (DR's ids are UUIDs; the event names its recording only by path)
        let vod_id = super::catalog::recording_path(raw);
        item.event = Some(LiveEvent {
            start: parse_iso_ms(&start),
            end: parse_iso_ms(&end),
            channel_id: cf.get("ChannelId").filter(|v| truthy(v)).map(js_string).unwrap_or_default(),
            vod_id,
        });
    }
    item
}

fn map_items(group: &Value) -> Vec<SearchItem> {
    group.get("items").and_then(Value::as_array).map(|a| a.iter().map(to_item).collect()).unwrap_or_default()
}

/// DR's `/v2/search` answer: `{series:{items}, movies:{items}, playable:{items}}`. Any group may be missing.
/// A body that is not a JSON object (an empty body is `null`) is an error: the web app throws on it too.
pub fn parse_search(body: &str) -> Result<SearchResult, String> {
    let raw: Value = serde_json::from_str(body).map_err(|e| format!("søgesvar: {e}"))?;
    if !raw.is_object() {
        return Err("søgesvar: tomt eller uventet svar".to_string());
    }
    Ok(SearchResult {
        series: map_items(&raw["series"]),
        movies: map_items(&raw["movies"]),
        playable: map_items(&raw["playable"]),
    })
}

/// `Date.parse` of DR's ISO times (one parser for the app: `danish_time::parse_iso`)
pub use crate::danish_time::parse_iso as parse_iso_ms;

// ---- URL

/// JS `encodeURIComponent`
pub use super::http::url_encode as encode_uri_component;

/// DR's search URL for term (`searchUrl`); DR wants a session id with every search
pub fn search_url(term: &str, session: &str, logged_in: bool) -> String {
    format!(
        "{API}/v2/search?term={}&sessionId={session}&include=tv%2Cmovies&group=true&max_results={LIST_SIZE}\
         &device=web_browser&lang=da&geoLocation=dk&sub={}",
        encode_uri_component(term),
        // (Logged out the new backend wants Anonymous2: it refuses Anonymous)
        if logged_in { "Registered&segments=drtv%2Coptedin" } else { "Anonymous2&segments=drtv%2Coptedout" }
    )
}

// ---- cache

/// `cache.ts`: parsed answers kept per URL for a TTL; at most 200, the oldest inserted going first
pub struct TtlCache<T> {
    entries: HashMap<String, (u64, T)>,
    order: VecDeque<String>,
}

impl<T: Clone> TtlCache<T> {
    pub fn new() -> Self {
        TtlCache { entries: HashMap::new(), order: VecDeque::new() }
    }

    /// The answer for url is kept (younger than ttl_ms)
    pub fn is_kept(&self, url: &str, ttl_ms: u64, now_ms: u64) -> bool {
        self.entries.get(url).is_some_and(|(t, _)| now_ms.saturating_sub(*t) < ttl_ms)
    }

    pub fn get(&self, url: &str, ttl_ms: u64, now_ms: u64) -> Option<T> {
        if self.is_kept(url, ttl_ms, now_ms) { self.entries.get(url).map(|(_, v)| v.clone()) } else { None }
    }

    pub fn put(&mut self, url: &str, now_ms: u64, value: T) {
        if !self.entries.contains_key(url) {
            self.order.push_back(url.to_string());
            if self.order.len() > MAX_ENTRIES
                && let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                }
        }
        self.entries.insert(url.to_string(), (now_ms, value));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Forget everything (logging in or out changes what DR sends)
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

impl<T: Clone> Default for TtlCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

// ---- fetching

/// Where the text of a URL comes from: `net::Net` on the TV, a fixture in tests
pub trait Fetch {
    fn text(&self, url: &str) -> Result<String, String>;
}

impl Fetch for crate::net::Net {
    fn text(&self, url: &str) -> Result<String, String> {
        crate::net::Net::text(self, url)
    }
}

fn base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `'kanal-' + time + '-' + random`, one per app run
fn new_session() -> String {
    use std::hash::{BuildHasher, Hasher};
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let random = std::hash::RandomState::new().build_hasher().finish() % 1_000_000_000;
    format!("kanal-{}-{}", base36(ms), base36(random))
}

/// The search client: a session id and the 5-minute answer cache. Share it between threads (`Arc<Searcher>`).
pub struct Searcher {
    session: String,
    cache: Mutex<TtlCache<SearchResult>>,
    started: Instant,
}

impl Searcher {
    pub fn new() -> Self {
        Self::with_session(new_session())
    }

    pub fn with_session(session: String) -> Self {
        Searcher { session, cache: Mutex::new(TtlCache::new()), started: Instant::now() }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    fn clock_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// The answer for term is kept (asked lately): `search` gives it at once
    pub fn is_kept(&self, term: &str, logged_in: bool) -> bool {
        self.is_kept_at(term, logged_in, self.clock_ms())
    }

    pub fn is_kept_at(&self, term: &str, logged_in: bool, now_ms: u64) -> bool {
        let url = search_url(term, &self.session, logged_in);
        self.cache.lock().map(|c| c.is_kept(&url, PAGE_TTL_MS, now_ms)).unwrap_or(false)
    }

    /// DR's search for term (already trimmed, at least two characters). Blocking.
    pub fn search(&self, fetch: &dyn Fetch, term: &str, logged_in: bool) -> Result<SearchResult, String> {
        self.search_at(fetch, term, logged_in, self.clock_ms())
    }

    pub fn search_at(&self, fetch: &dyn Fetch, term: &str, logged_in: bool, now_ms: u64) -> Result<SearchResult, String> {
        let url = search_url(term, &self.session, logged_in);
        if let Some(hit) = self.cache.lock().ok().and_then(|c| c.get(&url, PAGE_TTL_MS, now_ms)) {
            return Ok(hit);
        }
        let result = parse_search(&fetch.text(&url)?)?;
        if let Ok(mut c) = self.cache.lock() {
            c.put(&url, now_ms, result.clone());
        }
        Ok(result)
    }

    /// Forget every answer (login changed)
    pub fn clear(&self) {
        if let Ok(mut c) = self.cache.lock() {
            c.clear();
        }
    }
}

impl Default for Searcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const BODY: &str = r#"{
      "series": {"items": [
        {"id": "a1b2c3d4-0000-4000-8000-000000000123", "type": "show", "title": "Testserie", "path": "/testserie_123",
         "contextualTitle": "4 sæsoner", "shortDescription": "Familiekrønike",
         "images": {"tile": "t.jpg", "poster": "p.jpg"}, "releaseYear": 1978}
      ]},
      "movies": {"items": [
        {"id": "a1b2c3d4-0000-4000-8000-000000000456", "type": "movie", "title": "Testfilm", "duration": 9000.5,
         "customFields": {"ExtraDetails": "Drama"}, "description": "LinkItem"}
      ]},
      "playable": {"items": [
        {"id": "a1b2c3d4-0000-4000-8000-000000000789", "type": "episode", "title": "Afsnit 1", "showId": "a1b2c3d4-0000-4000-8000-000000000123", "episodeNumber": 1, "seasonNumber": 2,
         "watchPath": "/se/testserie_789", "path": "/saeson/testserie_5/afsnit-1"},
        {"id": "e1", "type": "event", "title": "Håndbold", "eventStartDate": "2026-12-03T20:00:00Z",
         "eventEndDate": "2026-12-03T22:00:00+01:00", "vodItemWatchPath": "/se/x_555",
         "customFields": {"ChannelId": "4b2f55f1-0a85-469a-b751-81617f455938"}}
      ]}
    }"#;

    #[test]
    fn parses_groups_and_items() {
        let r = parse_search(BODY).unwrap();
        assert_eq!((r.series.len(), r.movies.len(), r.playable.len()), (1, 1, 2));
        let s = &r.series[0];
        assert_eq!(s.id, "a1b2c3d4-0000-4000-8000-000000000123");
        assert_eq!(s.kind, "show");
        assert_eq!(s.subtitle, "4 sæsoner");
        assert_eq!(s.description, "Familiekrønike");
        assert_eq!(s.images, Images { tile: "t.jpg".into(), poster: "p.jpg".into(), wallpaper: "".into() });
        assert_eq!(s.year, 1978);
        assert!(s.listable() && s.opens_detail());
        let m = &r.movies[0];
        assert_eq!(m.id, "a1b2c3d4-0000-4000-8000-000000000456");
        assert_eq!(m.subtitle, "Drama");
        assert_eq!(m.description, "", "DR's placeholder text is not a description");
        assert_eq!(m.duration, 9000.5);
        let e = &r.playable[0];
        assert_eq!(e.show_id.as_deref(), Some("a1b2c3d4-0000-4000-8000-000000000123"));
        assert_eq!(e.list_id(), "a1b2c3d4-0000-4000-8000-000000000123");
        assert_eq!((e.episode_number, e.season_number), (1, 2));
        assert_eq!(e.watch_path, "/se/testserie_789");
        let ev = r.playable[1].event.as_ref().unwrap();
        assert_eq!(ev.start, Some(1_796_328_000_000));
        assert_eq!(ev.end, Some(1_796_328_000_000 + 60 * 60 * 1000), "22:00+01:00 is 21:00Z");
        assert_eq!(ev.channel_id, "4b2f55f1-0a85-469a-b751-81617f455938");
        assert_eq!(ev.vod_id, "/se/x_555", "the recording's path: the number is no id on the new backend");
        assert!(!r.playable[1].listable());
    }

    #[test]
    fn missing_groups_and_bad_bodies() {
        let r = parse_search("{}").unwrap();
        assert!(r.is_empty());
        let r = parse_search(r#"{"series":{}, "movies":{"items":[]}}"#).unwrap();
        assert!(r.is_empty());
        assert!(parse_search("null").is_err());
        assert!(parse_search("").is_err());
        assert!(parse_search("<html>").is_err());
        assert!(parse_search("[]").is_err());
    }

    #[test]
    fn link_items_have_no_subtitle_and_placeholder_texts_go() {
        let raw: Value = serde_json::from_str(
            r#"{"id":"l1","type":"link","title":"Nyheder","contextualTitle":"DRTV Kategori | Nyheder",
                "shortDescription":"LinkItem","description":" CategoryItem "}"#,
        )
        .unwrap();
        let it = to_item(&raw);
        assert_eq!(it.subtitle, "");
        assert_eq!(it.description, "");
        assert!(!it.opens_detail(), "no path");
        assert_eq!(written("Item"), "Item", "needs a prefix to be a placeholder");
        assert_eq!(written("Real text"), "Real text");
        assert_eq!(written("Hello Item"), "Hello Item");
    }

    #[test]
    fn url_encoding_matches_js() {
        assert_eq!(encode_uri_component("rødgrød med fløde"), "r%C3%B8dgr%C3%B8d%20med%20fl%C3%B8de");
        assert_eq!(encode_uri_component("a&b=c/d?e#f"), "a%26b%3Dc%2Fd%3Fe%23f");
        assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
        assert_eq!(encode_uri_component("å"), "%C3%A5");
    }

    #[test]
    fn search_url_shape() {
        assert_eq!(
            search_url("testord", "kanal-x-y", false),
            "https://api.drtv-platform.dr.dk/api/v2/search?term=testord&sessionId=kanal-x-y\
             &include=tv%2Cmovies&group=true&max_results=24&device=web_browser&lang=da&geoLocation=dk\
             &sub=Anonymous2&segments=drtv%2Coptedout"
        );
        assert!(search_url("ab", "s", true).ends_with("&sub=Registered&segments=drtv%2Coptedin"));
    }

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_ms("1970-01-01"), Some(0));
        assert_eq!(parse_iso_ms("2000-03-01T00:00:00.5Z"), Some(951_868_800_500));
        assert_eq!(parse_iso_ms("2026-12-03T21:00:00+01:00"), Some(1_796_328_000_000));
        assert_eq!(parse_iso_ms("2026-12-03T20:00:00-02:30"), Some(1_796_328_000_000 + 2 * 3_600_000 + 30 * 60_000));
        assert_eq!(parse_iso_ms("1969-12-31T23:59:59Z"), Some(-1000));
        assert_eq!(parse_iso_ms("nonsense"), None);
        assert_eq!(parse_iso_ms("2026-13-01"), None);
    }

    struct Fixture {
        calls: RefCell<Vec<String>>,
        reply: RefCell<Result<String, String>>,
    }

    impl Fetch for Fixture {
        fn text(&self, url: &str) -> Result<String, String> {
            self.calls.borrow_mut().push(url.to_string());
            self.reply.borrow().clone()
        }
    }

    fn fixture(body: &str) -> Fixture {
        Fixture { calls: RefCell::new(vec![]), reply: RefCell::new(Ok(body.to_string())) }
    }

    #[test]
    fn cache_keeps_for_five_minutes() {
        let s = Searcher::with_session("sess".into());
        let f = fixture(BODY);
        assert!(!s.is_kept_at("testserie", false, 0));
        let a = s.search_at(&f, "testserie", false, 1000).unwrap();
        assert!(s.is_kept_at("testserie", false, 1000 + PAGE_TTL_MS - 1));
        let b = s.search_at(&f, "testserie", false, 1000 + PAGE_TTL_MS - 1).unwrap();
        assert_eq!(a, b);
        assert_eq!(f.calls.borrow().len(), 1);
        assert!(f.calls.borrow()[0].contains("term=testserie&sessionId=sess"));
        // Expired: asked again
        assert!(!s.is_kept_at("testserie", false, 1000 + PAGE_TTL_MS));
        s.search_at(&f, "testserie", false, 1000 + PAGE_TTL_MS).unwrap();
        assert_eq!(f.calls.borrow().len(), 2);
        // Logged in is another URL
        s.search_at(&f, "testserie", true, 1000 + PAGE_TTL_MS).unwrap();
        assert_eq!(f.calls.borrow().len(), 3);
        s.clear();
        assert!(!s.is_kept_at("testserie", false, 1000 + PAGE_TTL_MS));
    }

    #[test]
    fn failures_are_not_kept() {
        let s = Searcher::with_session("sess".into());
        let f = fixture(BODY);
        *f.reply.borrow_mut() = Err("offline".into());
        assert_eq!(s.search_at(&f, "ab", false, 0), Err("offline".into()));
        *f.reply.borrow_mut() = Ok("null".into());
        assert!(s.search_at(&f, "ab", false, 1).is_err());
        assert!(!s.is_kept_at("ab", false, 2));
        *f.reply.borrow_mut() = Ok(BODY.into());
        assert!(s.search_at(&f, "ab", false, 3).is_ok());
        assert_eq!(f.calls.borrow().len(), 3);
    }

    #[test]
    fn cache_evicts_oldest_beyond_200() {
        let mut c: TtlCache<u32> = TtlCache::new();
        for i in 0..201 {
            c.put(&format!("u{i}"), 0, i);
        }
        assert_eq!(c.len(), 200);
        assert!(c.get("u0", 10, 1).is_none());
        assert_eq!(c.get("u1", 10, 1), Some(1));
        assert_eq!(c.get("u200", 10, 1), Some(200));
        // Re-putting keeps the entry's place in the order
        c.put("u1", 5, 99);
        assert_eq!(c.len(), 200);
        assert_eq!(c.get("u1", 10, 6), Some(99));
    }

    #[test]
    fn session_ids_look_right() {
        let s = new_session();
        assert!(s.starts_with("kanal-"));
        assert_eq!(s.matches('-').count(), 2);
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
    }
}
