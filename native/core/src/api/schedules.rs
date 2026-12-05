//! DR's public catalogue API for live TV (no login): the live channels and their schedules.
//! Port of `src/dr/api/dr.ts`. Replies are reduced right away to the fields the app uses.
//!
//! Threading: every call here blocks on the network. Run them on a worker thread, never on the UI thread.
//! [`Net`] and [`GuideCache`] are cheap to clone and `Send + Sync`; give each worker a clone.
//! Time (`now_ms`) is always a parameter, so nothing in here reads the clock and tests need no network.

use crate::danish_time::{HOUR_MS, clock_from_local_iso, parse_iso, utc_date, utc_hour};
use crate::net::Net;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const API: &str = "https://production-cdn.dr-massive.com/api";
const COMMON: &str = "device=web_browser&lang=da";
/// DR's "Se live tv" list: every live channel with its stream URLs
const LIVE_LIST_ID: &str = "155156";
/// DRTV Ekstra, DR's channel for events (sport, royal occasions). It is on air only while DR schedules something
/// (otherwise its stream is a grey waiting picture) and in DR's list only then, so the app adds it last.
pub const EVENT_CHANNEL_ID: &str = "192100";
/// A channel's guide for the Live screen's shelf is refetched after this long
pub const GUIDE_TTL_MS: i64 = 30 * 60 * 1000;
/// Hours of programmes the Live shelf and the guide fetch back and ahead (the same, so both share cached guides)
pub const GUIDE_HOURS: i64 = 6;
const CACHE_MAX_ENTRIES: usize = 200;

/// The web app lays out in 1280x720 units; the native canvas is 1920x1080
pub const LAYOUT_SCALE: f64 = 1.5;

/// A layout size (1280-wide units, as `src/` writes them) as pixels of the 1920x1080 canvas, which is also the
/// size of picture to request (`px()` in dom.ts)
pub fn px(size: i32) -> i32 {
    (size as f64 * LAYOUT_SCALE + 0.5).floor() as i32
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Channel {
    pub id: String,
    pub title: String,
    pub color: String,
    pub hls: String,
    pub hls_backup: String,
    pub hls_subtitles: String,
    /// DR1syn's: the subtitles read aloud and synstolkning
    pub hls_syn: String,
    pub logo: String,
    /// The channel's own picture, for when no programme runs (TVA Live between bulletins)
    pub image: String,
    /// Set for a channel on air only while a programme is scheduled (DRTV Ekstra): what DR says when none is
    /// ('' = always on air)
    pub off_air: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Programme {
    pub id: String,
    pub channel_id: String,
    /// Instants, ms since the epoch
    pub start: i64,
    pub end: i64,
    /// "21:55" Danish local time, as DR writes it
    pub start_clock: String,
    pub end_clock: String,
    pub title: String,
    pub description: String,
    pub image: String,
    /// The programme as an on-demand item ("Se fra start"), '' when DR gives none
    pub item_id: String,
    /// Its page in DR's catalogue ("/episode/…"), '' when DR gives none
    pub path: String,
}

/// Programmes per channel id, sorted by start
pub type Schedules = HashMap<String, Vec<Programme>>;

/// Something that fetches a URL as text (the real [`Net`], or a fake in tests)
pub trait Fetch: Sync {
    fn text(&self, url: &str) -> Result<String, String>;
}

impl Fetch for Net {
    fn text(&self, url: &str) -> Result<String, String> {
        Net::text(self, url)
    }
}

// ---- JSON helpers

/// A JSON string, or a number as decimal text (DR sends ids as either), else ''
fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// A stream URL DR gave ('' for none and for DR's "na")
fn usable(v: Option<&Value>) -> String {
    let s = text_of(v);
    if s == "na" { String::new() } else { s }
}

// ---- images

/// The format of a picture from DR's image service
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Webp,
    Png,
    Jpg,
}

impl ImageFormat {
    fn name(self) -> &'static str {
        match self {
            ImageFormat::Webp => "webp",
            ImageFormat::Png => "png",
            ImageFormat::Jpg => "jpg",
        }
    }
}

/// What the web app asks tiles in: lossy WebP, or JPEG where the TV's SDL2_image cannot decode WebP. Follows
/// `catalog::set_webp` (set once ui/images.rs has the TV's libwebp), so artwork has one format across the app.
pub fn tile_format() -> ImageFormat {
    format_for(crate::api::catalog::webp())
}

fn format_for(webp: bool) -> ImageFormat {
    if webp { ImageFormat::Webp } else { ImageFormat::Jpg }
}

fn set_param(url: &str, name: &str, value: &str) -> String {
    let key = format!("{name}=");
    let at = url.find(&format!("?{key}")).or_else(|| url.find(&format!("&{key}")));
    match at {
        None => format!("{url}{}{key}{value}", if url.contains('?') { '&' } else { '?' }),
        Some(i) => {
            let start = i + 1 + key.len();
            let end = url[start..].find('&').map(|e| start + e);
            format!("{}{value}{}", &url[..start], end.map_or("", |e| &url[e..]))
        }
    }
}

/// An image-service URL at a given size (pixels). DR's own URLs ask for lossless PNG at up to 3200 px; tiles get
/// lossy WebP at exactly the drawn size. Logos keep PNG because they need transparency. A URL that is not from the
/// image service ("/ResizeImage/") is returned unchanged.
pub fn image_url(url: &str, width: i32, height: i32, format: ImageFormat) -> String {
    if url.is_empty() || !url.contains("/ResizeImage/") {
        return url.to_string();
    }
    let mut out = set_param(url, "Format", &format!("'{}'", format.name()));
    out = set_param(&out, "Quality", if format == ImageFormat::Png { "85" } else { "75" });
    out = set_param(&out, "Width", &width.to_string());
    out = set_param(&out, "Height", &height.to_string());
    if !out.contains("ResizeAction=") {
        out.push_str("&ResizeAction='fill'&HorizontalAlignment='center'&VerticalAlignment='top'");
    }
    out
}

/// A picture of a programme or channel at a layout size (1280-based units; see [`px`])
pub fn tile_image_url(url: &str, layout_w: i32, layout_h: i32) -> String {
    image_url(url, px(layout_w), px(layout_h), tile_format())
}

/// A channel's logo, square at `layout_size` layout units, with its transparency
pub fn logo_url(c: &Channel, layout_size: i32) -> String {
    image_url(&c.logo, px(layout_size), px(layout_size), ImageFormat::Png)
}

// ---- parsing

/// A channel from DR's list item; None for anything that is not a channel with a stream
pub fn to_channel(raw: &Value) -> Option<Channel> {
    let cf = raw.get("customFields");
    let field = |k: &str| cf.and_then(|c| c.get(k));
    let hls = usable(field("hlsURL"));
    if raw.get("type").and_then(Value::as_str) != Some("channel") || hls.is_empty() {
        return None;
    }
    let id = text_of(raw.get("id"));
    let images = raw.get("images");
    let image = |k: &str| text_of(images.and_then(|i| i.get(k)));
    let colour = text_of(field("channelHexColour"));
    let no_schedule = text_of(field("noScheduleTitle_max39char"));
    Some(Channel {
        off_air: if id == EVENT_CHANNEL_ID {
            if no_schedule.is_empty() { "Ingen udsendelse lige nu".to_string() } else { no_schedule }
        } else {
            String::new()
        },
        id,
        title: raw.get("title").and_then(Value::as_str).unwrap_or("?").to_string(),
        color: if colour.is_empty() { "#444444".to_string() } else { colour },
        hls,
        hls_backup: usable(field("hlsAlternativeURL")),
        hls_subtitles: usable(field("hlsWithSubtitlesURL")),
        hls_syn: usable(field("hlsSynURL")),
        logo: image("logo"),
        image: image("tile"),
    })
}

/// A programme from a schedule entry; None when its times cannot be read
pub fn to_programme(raw: &Value) -> Option<Programme> {
    let item = raw.get("item");
    let field = |k: &str| text_of(item.and_then(|i| i.get(k)));
    let short = field("shortDescription");
    Some(Programme {
        id: text_of(raw.get("id")),
        channel_id: text_of(raw.get("channelId")),
        start: parse_iso(raw.get("startDate")?.as_str()?)?,
        end: parse_iso(raw.get("endDate")?.as_str()?)?,
        start_clock: clock_from_local_iso(raw.get("startTimeInDefaultTimeZone").and_then(Value::as_str)),
        end_clock: clock_from_local_iso(raw.get("endTimeInDefaultTimeZone").and_then(Value::as_str)),
        title: field("title"),
        description: if short.is_empty() { field("description") } else { short },
        image: text_of(item.and_then(|i| i.get("images")).and_then(|i| i.get("tile"))),
        item_id: field("id"),
        path: field("path"),
    })
}

/// DR's list reply (`{items: [...]}`) as channels, `extra` (the event channel's own item) appended when the list
/// does not have it
pub fn parse_channels(list: &str, extra: Option<&str>) -> Result<Vec<Channel>, String> {
    let json: Value = serde_json::from_str(list).map_err(|e| format!("channels: {e}"))?;
    let mut raws: Vec<Value> = json
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| "channels: no items in DR's list".to_string())?;
    if let Some(event) = extra.and_then(|t| serde_json::from_str::<Value>(t).ok()) {
        if !raws.iter().any(|r| text_of(r.get("id")) == EVENT_CHANNEL_ID) {
            raws.push(event);
        }
    }
    Ok(raws.iter().filter_map(to_channel).collect())
}

/// DR's schedules reply (`[{channelId, schedules: [...]}]`) as programmes per channel id, each sorted by start
pub fn parse_schedules(text: &str) -> Result<Schedules, String> {
    let json: Value = serde_json::from_str(text).map_err(|e| format!("schedules: {e}"))?;
    let blocks = json.as_array().ok_or_else(|| "schedules: not a list".to_string())?;
    let mut out = Schedules::new();
    for block in blocks {
        let mut list: Vec<Programme> =
            block.get("schedules").and_then(Value::as_array).into_iter().flatten().filter_map(to_programme).collect();
        list.sort_by_key(|p| p.start);
        out.insert(text_of(block.get("channelId")), list);
    }
    Ok(out)
}

// ---- fetching

pub fn channels_url() -> String {
    format!("{API}/lists/{LIVE_LIST_ID}?page_size=24&sub=Anonymous&{COMMON}")
}

pub fn event_channel_url() -> String {
    format!("{API}/items/{EVENT_CHANNEL_ID}?sub=Anonymous&{COMMON}")
}

/// `/schedules?` for the channels from `from_ms`'s UTC date and hour, for `hours` hours
pub fn schedule_url(channel_ids: &[String], from_ms: i64, hours: i64) -> String {
    format!(
        "{API}/schedules?channels={}&date={}&hour={}&duration={hours}&{COMMON}",
        channel_ids.join("%2C"),
        utc_date(from_ms),
        utc_hour(from_ms)
    )
}

/// DR's live channels, then DRTV Ekstra when DR's list does not have it (its failure is ignored). May be empty.
pub fn fetch_channels<F: Fetch>(f: &F) -> Result<Vec<Channel>, String> {
    let (list_url, event_url) = (channels_url(), event_channel_url());
    let (list, event) = std::thread::scope(|s| {
        let event = s.spawn(|| f.text(&event_url).ok());
        (f.text(&list_url), event.join().ok().flatten())
    });
    parse_channels(&list?, event.as_deref())
}

/// The channel list with at least one channel (an empty list is an error): what the native app needs to start
pub fn channels(net: &Net) -> Result<Vec<Channel>, String> {
    let out = fetch_channels(net)?;
    if out.is_empty() {
        return Err("DR returned no live channels".into());
    }
    Ok(out)
}

/// Programmes per channel id starting from `from_ms`'s hour for `hours`, sorted by start
pub fn fetch_schedules<F: Fetch>(f: &F, channel_ids: &[String], from_ms: i64, hours: i64) -> Result<Schedules, String> {
    parse_schedules(&f.text(&schedule_url(channel_ids, from_ms, hours))?)
}

/// DR's guide only gives programmes that start in the hours asked for: one still running from before them (DR2's
/// five-hour news block) is kept from the last schedules
pub fn keep_running(fresh: &mut Schedules, last: &Schedules, now_ms: i64) {
    for (id, list) in fresh.iter_mut() {
        let first = list.first().map_or(i64::MAX, |p| p.start);
        let mut before: Vec<Programme> = last
            .get(id)
            .into_iter()
            .flatten()
            .filter(|p| p.end > now_ms && p.start < first)
            .cloned()
            .collect();
        if !before.is_empty() {
            before.append(list);
            *list = before;
        }
    }
}

/// Fetched guides kept for [`GUIDE_TTL_MS`] by URL (the parsed result, not the raw JSON), at most 200. Clones share
/// the cache. Callers tell whether a guide changed by comparing the `Arc`s with [`Arc::ptr_eq`].
#[derive(Clone, Default)]
pub struct GuideCache {
    inner: Arc<Mutex<CacheInner>>,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<String, (i64, Arc<Vec<Programme>>)>,
    order: VecDeque<String>,
}

impl GuideCache {
    pub fn new() -> GuideCache {
        GuideCache::default()
    }

    fn get(&self, url: &str, ttl_ms: i64, now_ms: i64) -> Option<Arc<Vec<Programme>>> {
        let inner = self.inner.lock().ok()?;
        inner.entries.get(url).filter(|(at, _)| now_ms - at < ttl_ms).map(|(_, v)| v.clone())
    }

    fn put(&self, url: &str, now_ms: i64, value: Arc<Vec<Programme>>) {
        if let Ok(mut inner) = self.inner.lock() {
            if inner.entries.insert(url.to_string(), (now_ms, value)).is_none() {
                inner.order.push_back(url.to_string());
                if inner.order.len() > CACHE_MAX_ENTRIES {
                    if let Some(old) = inner.order.pop_front() {
                        inner.entries.remove(&old);
                    }
                }
            }
        }
    }

    /// Forget everything (logging in or out changes what DR sends)
    pub fn clear(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.entries.clear();
            inner.order.clear();
        }
    }
}

/// One channel's programmes from `hours` before `now_ms`'s hour to `hours` after it (the earlier ones mostly on
/// demand by now), for the Live screen's shelf and the guide; asked once per cache lifetime
pub fn fetch_guide<F: Fetch>(
    f: &F,
    cache: &GuideCache,
    channel_id: &str,
    now_ms: i64,
    hours: i64,
) -> Result<Arc<Vec<Programme>>, String> {
    let from = now_ms.div_euclid(HOUR_MS) * HOUR_MS - hours * HOUR_MS;
    let url = schedule_url(&[channel_id.to_string()], from, 2 * hours + 1);
    if let Some(hit) = cache.get(&url, GUIDE_TTL_MS, now_ms) {
        return Ok(hit);
    }
    let mut blocks = parse_schedules(&f.text(&url)?)?;
    let list = Arc::new(blocks.remove(channel_id).unwrap_or_default());
    cache.put(&url, now_ms, list.clone());
    Ok(list)
}

// ---- reading schedules

/// "21:55 – 22:40"
pub fn time_range(p: &Programme) -> String {
    format!("{} – {}", p.start_clock, p.end_clock)
}

/// "Næste 22:40  Title"
pub fn next_line(p: &Programme) -> String {
    format!("Næste {}  {}", p.start_clock, p.title)
}

/// The programme on air at a moment and the one after it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NowNext<'a> {
    pub now: Option<&'a Programme>,
    pub next: Option<&'a Programme>,
}

/// The programme on air at `now_ms` and the one after it; `list` is sorted by start
pub fn now_and_next(list: Option<&[Programme]>, now_ms: i64) -> NowNext<'_> {
    let mut result = NowNext::default();
    let Some(list) = list else { return result };
    for (i, p) in list.iter().enumerate() {
        if p.start <= now_ms && now_ms < p.end {
            result.now = Some(p);
            result.next = list.get(i + 1);
            return result;
        }
        if p.start > now_ms {
            result.next = Some(p);
            return result;
        }
    }
    result
}

/// False while a channel that only runs scheduled programmes has none on
pub fn on_air(c: &Channel, list: Option<&[Programme]>, now_ms: i64) -> bool {
    c.off_air.is_empty() || now_and_next(list, now_ms).now.is_some()
}

// ---- saved state (the web app's `live` key: same field names, so a saved copy is readable by either)

impl Channel {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "title": self.title, "color": self.color, "hls": self.hls, "hlsBackup": self.hls_backup,
            "hlsSubtitles": self.hls_subtitles, "hlsSyn": self.hls_syn, "logo": self.logo, "image": self.image,
            "offAir": self.off_air
        })
    }

    pub fn from_json(v: &Value) -> Option<Channel> {
        let s = |k: &str| text_of(v.get(k));
        let id = s("id");
        if id.is_empty() {
            return None;
        }
        Some(Channel {
            id,
            title: s("title"),
            color: s("color"),
            hls: s("hls"),
            hls_backup: s("hlsBackup"),
            hls_subtitles: s("hlsSubtitles"),
            hls_syn: s("hlsSyn"),
            logo: s("logo"),
            image: s("image"),
            off_air: s("offAir"),
        })
    }
}

impl Programme {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "channelId": self.channel_id, "start": self.start, "end": self.end,
            "startClock": self.start_clock, "endClock": self.end_clock, "title": self.title,
            "description": self.description, "image": self.image, "itemId": self.item_id, "path": self.path
        })
    }

    pub fn from_json(v: &Value) -> Option<Programme> {
        let s = |k: &str| text_of(v.get(k));
        Some(Programme {
            id: s("id"),
            channel_id: s("channelId"),
            start: v.get("start")?.as_f64()? as i64,
            end: v.get("end")?.as_f64()? as i64,
            start_clock: s("startClock"),
            end_clock: s("endClock"),
            title: s("title"),
            description: s("description"),
            image: s("image"),
            item_id: s("itemId"),
            path: s("path"),
        })
    }
}

pub fn schedules_to_json(s: &Schedules) -> Value {
    Value::Object(s.iter().map(|(id, l)| (id.clone(), Value::Array(l.iter().map(Programme::to_json).collect()))).collect())
}

pub fn schedules_from_json(v: &Value) -> Schedules {
    v.as_object()
        .map(|o| {
            o.iter()
                .map(|(id, l)| (id.clone(), l.as_array().into_iter().flatten().filter_map(Programme::from_json).collect()))
                .collect()
        })
        .unwrap_or_default()
}

/// Sample data and a fake network for tests; public (feature `test-util`) so the TV app's tests can use them
#[cfg(any(test, feature = "test-util"))]
#[allow(dead_code)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A synthetic list reply: DR1 with all streams, DR2, a channel without stream, a non-channel, TVA with "na"
    pub const LIST: &str = r##"{"items":[
      {"id":"20875","type":"channel","title":"DR1","images":{"logo":"https://x.example/api/ResizeImage/$value?Format='png'&Width=100&ImageId='1'","tile":"https://x.example/t1.jpg"},
       "customFields":{"hlsURL":"https://live.example/dr1/master.m3u8","hlsAlternativeURL":"https://live.example/dr1/alt.m3u8","hlsWithSubtitlesURL":"https://live.example/dr1/sub.m3u8","hlsSynURL":"na","channelHexColour":"#e30613"}},
      {"id":20876,"type":"channel","title":"DR2","images":{},"customFields":{"hlsURL":"https://live.example/dr2/master.m3u8","hlsAlternativeURL":"na"}},
      {"id":"1","type":"channel","title":"Dead","customFields":{"hlsURL":"na"}},
      {"id":"2","type":"episode","title":"Not a channel","customFields":{"hlsURL":"https://x"}},
      {"id":"3","type":"channel","title":"NoFields"}
    ]}"##;

    pub const EVENT: &str = r#"{"id":"192100","type":"channel","title":"DRTV Ekstra","customFields":{"hlsURL":"https://live.example/ekstra/master.m3u8","noScheduleTitle_max39char":"Intet lige nu"}}"#;

    /// Two channels' schedules for 2026-12-03, deliberately out of order for DR1
    pub const SCHEDULES: &str = r#"[
      {"channelId":"20875","schedules":[
        {"id":"b","channelId":"20875","startDate":"2026-12-03T10:10:00Z","endDate":"2026-12-03T11:00:00Z",
         "startTimeInDefaultTimeZone":"2026-12-03T11:10:00+01:00","endTimeInDefaultTimeZone":"2026-12-03T12:00:00+01:00",
         "item":{"id":627447,"path":"/episode/b_627447","title":"Sporløs UK","description":"Long description","images":{"tile":"https://x.example/b.jpg"}}},
        {"id":"a","channelId":"20875","startDate":"2026-12-03T09:10:00Z","endDate":"2026-12-03T10:10:00Z",
         "startTimeInDefaultTimeZone":"2026-12-03T10:10:00+01:00","endTimeInDefaultTimeZone":"2026-12-03T11:10:00+01:00",
         "item":{"id":"637628","path":"/episode/a_637628","title":"Husdrømme","shortDescription":"Short","description":"Long"}}
      ]},
      {"channelId":20876,"schedules":[
        {"id":"c","channelId":20876,"startDate":"2026-12-03T08:00:00Z","endDate":"2026-12-03T13:00:00Z",
         "startTimeInDefaultTimeZone":"2026-12-03T09:00:00+01:00","endTimeInDefaultTimeZone":"2026-12-03T14:00:00+01:00","item":{"title":"Nyhedsblok"}},
        {"id":"bad","channelId":20876,"startDate":"garbage","endDate":"2026-12-03T13:00:00Z"}
      ]}
    ]"#;

    pub fn iso(s: &str) -> i64 {
        parse_iso(s).unwrap()
    }

    pub fn sample_schedules() -> Schedules {
        parse_schedules(SCHEDULES).unwrap()
    }

    pub fn sample_channels() -> Vec<Channel> {
        parse_channels(LIST, Some(EVENT)).unwrap()
    }

    /// Fake network: serves per-substring replies and counts calls
    pub struct Fake {
        pub replies: Vec<(String, Result<String, String>)>,
        pub calls: AtomicUsize,
    }

    impl Fake {
        pub fn new(replies: Vec<(&str, Result<&str, &str>)>) -> Fake {
            Fake {
                replies: replies
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.map(str::to_string).map_err(str::to_string)))
                    .collect(),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl Fetch for Fake {
        fn text(&self, url: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.replies
                .iter()
                .find(|(k, _)| url.contains(k.as_str()))
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| Err(format!("no reply for {url}")))
        }
    }

    #[test]
    fn channels_parse_like_the_web_app() {
        let list = parse_channels(LIST, None).unwrap();
        assert_eq!(list.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["20875", "20876"]);
        let dr1 = &list[0];
        assert_eq!(dr1.title, "DR1");
        assert_eq!(dr1.color, "#e30613");
        assert_eq!(dr1.hls_backup, "https://live.example/dr1/alt.m3u8");
        assert_eq!(dr1.hls_subtitles, "https://live.example/dr1/sub.m3u8");
        assert_eq!(dr1.hls_syn, "", "DR's \"na\" is no stream");
        assert_eq!(dr1.image, "https://x.example/t1.jpg");
        assert_eq!(dr1.off_air, "");
        let dr2 = &list[1];
        assert_eq!(dr2.id, "20876", "numeric ids become text");
        assert_eq!(dr2.color, "#444444");
        assert_eq!(dr2.hls_backup, "");
        assert_eq!(dr2.logo, "");
    }

    #[test]
    fn event_channel_is_added_last_once() {
        let list = sample_channels();
        assert_eq!(list.len(), 3);
        let ekstra = list.last().unwrap();
        assert_eq!(ekstra.id, EVENT_CHANNEL_ID);
        assert_eq!(ekstra.off_air, "Intet lige nu");
        // Already in DR's list: not added twice
        let with = LIST.replacen("\"items\":[", &format!("\"items\":[{EVENT},"), 1);
        let list = parse_channels(&with, Some(EVENT)).unwrap();
        assert_eq!(list.iter().filter(|c| c.id == EVENT_CHANNEL_ID).count(), 1);
        // Without noScheduleTitle: the default
        let bare = r#"{"id":"192100","type":"channel","title":"E","customFields":{"hlsURL":"https://h"}}"#;
        assert_eq!(parse_channels(LIST, Some(bare)).unwrap().last().unwrap().off_air, "Ingen udsendelse lige nu");
        // A broken extra reply is ignored
        assert_eq!(parse_channels(LIST, Some("not json")).unwrap().len(), 2);
    }

    #[test]
    fn bad_channel_lists_are_errors() {
        assert!(parse_channels("nope", None).is_err());
        assert!(parse_channels("{}", None).is_err());
        assert_eq!(parse_channels("{\"items\":[]}", None).unwrap().len(), 0);
    }

    #[test]
    fn schedules_parse_and_sort() {
        let s = sample_schedules();
        let dr1 = &s["20875"];
        assert_eq!(dr1.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a", "b"], "sorted by start");
        let a = &dr1[0];
        assert_eq!(a.start, iso("2026-12-03T09:10:00Z"));
        assert_eq!(a.end, iso("2026-12-03T10:10:00Z"));
        assert_eq!((a.start_clock.as_str(), a.end_clock.as_str()), ("10:10", "11:10"));
        assert_eq!(a.description, "Short", "shortDescription first");
        assert_eq!(a.item_id, "637628");
        assert_eq!(a.path, "/episode/a_637628");
        let b = &dr1[1];
        assert_eq!(b.description, "Long description");
        assert_eq!(b.item_id, "627447", "numeric item ids become text");
        assert_eq!(b.image, "https://x.example/b.jpg");
        // Numeric channelId key; a programme with unreadable times is dropped
        let dr2 = &s["20876"];
        assert_eq!(dr2.len(), 1);
        assert_eq!((dr2[0].title.as_str(), dr2[0].item_id.as_str(), dr2[0].path.as_str()), ("Nyhedsblok", "", ""));
        assert_eq!(dr2[0].channel_id, "20876");
    }

    #[test]
    fn schedule_url_matches_the_ts() {
        let from = iso("2026-12-03T07:30:00Z");
        assert_eq!(
            schedule_url(&["20875".into(), "20876".into()], from, 6),
            "https://production-cdn.dr-massive.com/api/schedules?channels=20875%2C20876&date=2026-12-03&hour=7&duration=6&device=web_browser&lang=da"
        );
    }

    #[test]
    fn schedule_url_date_uses_utc_across_danish_midnight() {
        // 00:30 on 4 Dec in Denmark is still 3 Dec 23:30 UTC
        let from = iso("2026-12-03T23:30:00Z");
        let u = schedule_url(&["1".into()], from, 2);
        assert!(u.contains("date=2026-12-03&hour=23&"), "{u}");
    }

    #[test]
    fn now_next_and_on_air() {
        let s = sample_schedules();
        let list = Some(s["20875"].as_slice());
        let at = |t: &str| now_and_next(list, iso(t));
        let before = at("2026-12-03T08:00:00Z");
        assert!(before.now.is_none());
        assert_eq!(before.next.unwrap().id, "a");
        let during = at("2026-12-03T09:10:00Z");
        assert_eq!(during.now.unwrap().id, "a", "start is inclusive");
        assert_eq!(during.next.unwrap().id, "b");
        let boundary = at("2026-12-03T10:10:00Z");
        assert_eq!(boundary.now.unwrap().id, "b", "end is exclusive");
        assert!(boundary.next.is_none());
        let after = at("2026-12-03T12:00:00Z");
        assert!(after.now.is_none() && after.next.is_none());
        assert_eq!(now_and_next(None, 0), NowNext::default());

        let dr1 = &sample_channels()[0];
        let ekstra = sample_channels().pop().unwrap();
        assert!(on_air(dr1, None, 0), "an ordinary channel is always on air");
        assert!(!on_air(&ekstra, None, 0));
        let ek = vec![Programme { start: 10, end: 20, ..Default::default() }];
        assert!(on_air(&ekstra, Some(&ek), 15));
        assert!(!on_air(&ekstra, Some(&ek), 25));
    }

    #[test]
    fn keep_running_keeps_a_programme_from_before_the_window() {
        let last = sample_schedules();
        let now = iso("2026-12-03T10:00:00Z");
        // A fresh reply that starts after DR2's news block began
        let late = Programme { id: "z".into(), channel_id: "20876".into(), start: iso("2026-12-03T13:00:00Z"), end: iso("2026-12-03T14:00:00Z"), ..Default::default() };
        let mut fresh: Schedules = [("20876".to_string(), vec![late.clone()]), ("20875".to_string(), vec![])].into();
        keep_running(&mut fresh, &last, now);
        assert_eq!(fresh["20876"].iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "z"]);
        // 20875 had nothing fresh: both of its running/coming programmes that end after now are kept (first = MAX)
        assert_eq!(fresh["20875"].iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        // Already ended: dropped
        let mut fresh: Schedules = [("20876".to_string(), vec![late])].into();
        keep_running(&mut fresh, &last, iso("2026-12-03T13:30:00Z"));
        assert_eq!(fresh["20876"].len(), 1);
        // A programme the fresh list starts with is not duplicated
        let mut fresh = sample_schedules();
        keep_running(&mut fresh, &last, now);
        assert_eq!(fresh["20876"].len(), 1);
        assert_eq!(fresh["20875"].len(), 2);
    }

    #[test]
    fn fetch_channels_with_and_without_the_event_channel() {
        let net = Fake::new(vec![("/lists/155156", Ok(LIST)), ("/items/192100", Ok(EVENT))]);
        let list = fetch_channels(&net).unwrap();
        assert_eq!(list.len(), 3);
        let net = Fake::new(vec![("/lists/155156", Ok(LIST)), ("/items/192100", Err("404"))]);
        assert_eq!(fetch_channels(&net).unwrap().len(), 2);
        let net = Fake::new(vec![("/lists/155156", Err("offline")), ("/items/192100", Ok(EVENT))]);
        assert_eq!(fetch_channels(&net).unwrap_err(), "offline");
    }

    #[test]
    fn guide_is_cached_per_url_for_half_an_hour() {
        let net = Fake::new(vec![("/schedules", Ok(SCHEDULES))]);
        let cache = GuideCache::new();
        let now = iso("2026-12-03T09:30:00Z");
        let a = fetch_guide(&net, &cache, "20875", now, GUIDE_HOURS).unwrap();
        assert_eq!(a.len(), 2);
        let b = fetch_guide(&net, &cache, "20875", now + 29 * 60_000, GUIDE_HOURS).unwrap();
        assert!(Arc::ptr_eq(&a, &b), "same hour, within the TTL: the kept list");
        assert_eq!(net.calls.load(Ordering::SeqCst), 1);
        // 31 minutes on, still the same hour? 09:30 + 31 = 10:01: another hour, so another URL
        let c = fetch_guide(&net, &cache, "20875", now + 31 * 60_000, GUIDE_HOURS).unwrap();
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);
        // Clones share the cache; clear() empties it
        let other = cache.clone();
        let d = fetch_guide(&net, &other, "20875", now + 31 * 60_000, GUIDE_HOURS).unwrap();
        assert!(Arc::ptr_eq(&c, &d));
        cache.clear();
        fetch_guide(&net, &cache, "20875", now, GUIDE_HOURS).unwrap();
        assert_eq!(net.calls.load(Ordering::SeqCst), 3);
        // A channel DR has no block for: empty
        let none = fetch_guide(&net, &cache, "999", now, GUIDE_HOURS).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn guide_request_covers_hours_before_and_after() {
        let net = Fake::new(vec![("/schedules", Ok("[]"))]);
        let cache = GuideCache::new();
        // 09:30 UTC: from 03:00 UTC (6 h back from 09:00), 13 hours
        let now = iso("2026-12-03T09:30:00Z");
        fetch_guide(&net, &cache, "20875", now, 6).unwrap();
        let hit = cache.get(&schedule_url(&["20875".into()], iso("2026-12-03T03:00:00Z"), 13), GUIDE_TTL_MS, now);
        assert!(hit.is_some());
    }

    #[test]
    fn guide_errors_are_not_cached() {
        let net = Fake::new(vec![("/schedules", Err("boom"))]);
        let cache = GuideCache::new();
        let now = iso("2026-12-03T09:30:00Z");
        assert!(fetch_guide(&net, &cache, "1", now, 6).is_err());
        assert!(fetch_guide(&net, &cache, "1", now, 6).is_err());
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn cache_evicts_the_oldest_beyond_200() {
        let cache = GuideCache::new();
        for i in 0..205 {
            cache.put(&format!("u{i}"), 0, Arc::new(vec![]));
        }
        assert!(cache.get("u0", 10, 1).is_none());
        assert!(cache.get("u4", 10, 1).is_none());
        assert!(cache.get("u5", 10, 1).is_some());
        assert!(cache.get("u204", 10, 1).is_some());
    }

    #[test]
    fn image_urls() {
        let dr = "https://prod95-static.dr-massive.com/api/shain/v1/dataservice/ResizeImage/$value?Format='jpg'&Quality=85&ImageId='83005390'&EntityType='LinearSchedule'&Width=1920&Height=1080";
        let out = image_url(dr, 520, 293, ImageFormat::Webp);
        assert!(out.contains("Format='webp'&Quality=75&ImageId='83005390'"), "{out}");
        assert!(out.contains("Width=520&Height=293"), "{out}");
        assert!(out.ends_with("&ResizeAction='fill'&HorizontalAlignment='center'&VerticalAlignment='top'"), "{out}");
        assert_eq!(image_url(dr, 1, 1, ImageFormat::Png).matches("Quality=85").count(), 1);
        // Not the image service: unchanged; empty stays empty
        assert_eq!(image_url("https://x.example/a.jpg", 10, 10, ImageFormat::Webp), "https://x.example/a.jpg");
        assert_eq!(image_url("", 10, 10, ImageFormat::Webp), "");
        // Missing params are appended; existing ResizeAction kept
        let bare = "https://h/ResizeImage/$value?ImageId='1'&ResizeAction='fit'";
        let out = image_url(bare, 5, 6, ImageFormat::Jpg);
        assert_eq!(out, "https://h/ResizeImage/$value?ImageId='1'&ResizeAction='fit'&Format='jpg'&Quality=75&Width=5&Height=6");
        // The first param after '?'
        let first = "https://h/ResizeImage/$value?Width=3&X=1";
        assert!(image_url(first, 7, 8, ImageFormat::Png).contains("?Width=7&X=1"));
    }

    #[test]
    fn tile_format_follows_the_catalog_webp_flag() {
        assert_eq!(format_for(true), ImageFormat::Webp);
        assert_eq!(format_for(false), ImageFormat::Jpg);
        // The one the app asks now is the catalog's own flag, whatever other tests set it to
        let dr = "https://h/ResizeImage/$value?ImageId='1'";
        let want = if crate::api::catalog::webp() { "Format='webp'" } else { "Format='jpg'" };
        assert!(tile_image_url(dr, 10, 10).contains(want));
    }

    #[test]
    fn px_scales_layout_units() {
        assert_eq!(px(68), 102);
        assert_eq!(px(1), 2); // 1.5 rounds half up
        assert_eq!(px(520), 780);
        let c = &sample_channels()[0];
        let u = logo_url(c, 44);
        assert!(u.contains("Format='png'") && u.contains("Quality=85") && u.contains("Width=66&") && u.ends_with("Height=66&ResizeAction='fill'&HorizontalAlignment='center'&VerticalAlignment='top'"), "{u}");
    }

    #[test]
    fn labels() {
        let p = &sample_schedules()["20875"][0];
        assert_eq!(time_range(p), "10:10 – 11:10");
        assert_eq!(next_line(p), "Næste 10:10  Husdrømme");
    }

    #[test]
    fn saved_state_round_trips() {
        let channels = sample_channels();
        for c in &channels {
            assert_eq!(Channel::from_json(&c.to_json()).as_ref(), Some(c));
        }
        let s = sample_schedules();
        assert_eq!(schedules_from_json(&schedules_to_json(&s)), s);
        // The web app's key names
        let j = channels[0].to_json();
        assert_eq!(j["hlsSubtitles"], "https://live.example/dr1/sub.m3u8");
        assert!(schedules_to_json(&s)["20875"][0]["itemId"].is_string());
        assert!(Channel::from_json(&json!({})).is_none());
    }
}
