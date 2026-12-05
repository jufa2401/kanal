//! Fetching ahead (src/dr/api/catalog.ts `prefetchSoon`, main.ts `onPageAhead` / `prepareItem`, vod-player.ts
//! `prepareStart`): once the focus has rested on a tile for PREFETCH_MS, what it opens is fetched in the background (its
//! detail page, a link's page, a list's first page) so opening it is instant; the page's backdrop picture is fetched too.
//!
//! A tile that OK plays at once (one-press play) gets its start prepared the same way once the focus has rested on it
//! (`StartRest`, `PreparedStart`; vod-player.ts `prepareStart`): the playback info is fetched (and kept by the
//! playback cache) and, for an HLS title, the master and variant playlists too, so pressing OK pays neither. One
//! prepared start is kept: the newest preparation wins, and one that finished too late is ignored.
//! One timer for the whole app: only one screen has focus. The picture is fetched only when the TV has memory to spare
//! (it showed ~330 MB available with swap in use; a 1080p backdrop is 6.5 MB as a texture).

use crate::api::catalog::{Item, Row, UserList, opens_detail, plays_on_ok};
use crate::api::playback::{self, Encryption, Failure, Http, PlaybackCache, Session, StreamKind, Wishes};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Focus must rest this long on a tile before its page is fetched (catalog.ts `PREFETCH_MS`)
pub const PREFETCH_MS: u64 = 400;
/// The backdrop picture is fetched ahead only with at least this much memory available (kB)
pub const MIN_AVAILABLE_KB: u64 = 160 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A detail page or a link's page
    Page(String),
    /// A "Se alle" tile: the list's first page
    List(Box<Row>),
}

/// What the item opens, if there is something to fetch for it
pub fn target(item: &Item) -> Option<Target> {
    if let Some(list) = &item.list {
        return Some(Target::List(list.clone()));
    }
    if opens_detail(item) || (item.kind == "link" && !item.path.is_empty()) {
        return Some(Target::Page(item.path.clone()));
    }
    None
}

/// The one timer: `soon` restarts it (None clears it), `poll` says once when it is due
#[derive(Debug, Default)]
pub struct PrefetchSoon {
    pending: Option<(Target, u64)>,
}

impl PrefetchSoon {
    pub fn soon(&mut self, item: Option<&Item>, now_ms: u64) {
        self.pending = item.and_then(target).map(|t| (t, now_ms + PREFETCH_MS));
    }

    pub fn poll(&mut self, now_ms: u64) -> Option<Target> {
        match &self.pending {
            Some((_, due)) if now_ms >= *due => self.pending.take().map(|(t, _)| t),
            _ => None,
        }
    }
}

// ---- preparing a start

/// What one press of OK on this tile plays, if it plays (Indstillinger › "OK på et afsnit" says play, and the tile is
/// a single title or anything in Se videre: `plays_on_ok`)
pub fn start_target(item: &Item, list: Option<UserList>, ok_plays: bool) -> Option<Item> {
    (ok_plays && plays_on_ok(item, list)).then(|| item.clone())
}

/// The one timer of the tile whose start is prepared: `soon` restarts it (None clears it), `poll` says once when the
/// focus has rested PREFETCH_MS
#[derive(Debug, Default)]
pub struct StartRest {
    pending: Option<(Item, u64)>,
}

impl StartRest {
    pub fn soon(&mut self, item: Option<Item>, now_ms: u64) {
        self.pending = item.map(|i| (i, now_ms + PREFETCH_MS));
    }

    pub fn poll(&mut self, now_ms: u64) -> Option<Item> {
        match &self.pending {
            Some((_, due)) if now_ms >= *due => self.pending.take().map(|(i, _)| i),
            _ => None,
        }
    }
}

/// How long a prepared start is good for: as long as DR's playback info is kept (the playback cache's 2 minutes)
pub const START_TTL: Duration = playback::VIDEOS_TTL;

/// The result of the HLS check of a master: what `check_hls` said (only what a retry would not change is kept)
pub type HlsCheck = Result<Encryption, Failure>;

/// Proof of one preparation: only the newest one's result is kept
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

/// What `PreparedStart::begin` says
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Begin {
    /// Prepare it: the worker reports with this ticket
    Go(Ticket),
    /// This title is prepared or being prepared already
    Have,
    /// Not enough memory for it (kB available)
    NoMemory(Option<u64>),
}

#[derive(Debug)]
struct Slot {
    ticket: u64,
    id: String,
    at: Instant,
    ready: bool,
    /// The master's address, the quality it was checked for, and the check
    hls: Option<(String, u32, HlsCheck)>,
}

impl Slot {
    fn fresh(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) < START_TTL
    }
}

/// The one prepared start: at most one title is kept, the newest wins
#[derive(Debug, Default)]
pub struct PreparedStart {
    slot: Mutex<Option<Slot>>,
    counter: Mutex<u64>,
}

impl PreparedStart {
    pub fn begin(&self, id: &str, available_kb: Option<u64>) -> Begin {
        self.begin_at(id, available_kb, Instant::now())
    }

    fn begin_at(&self, id: &str, available_kb: Option<u64>, now: Instant) -> Begin {
        let mut slot = self.slot.lock().unwrap();
        if slot.as_ref().is_some_and(|s| s.id == id && s.fresh(now)) {
            return Begin::Have;
        }
        if !memory_ok(available_kb) {
            return Begin::NoMemory(available_kb);
        }
        let mut counter = self.counter.lock().unwrap();
        *counter += 1;
        *slot = Some(Slot { ticket: *counter, id: id.to_string(), at: now, ready: false, hls: None });
        Begin::Go(Ticket(*counter))
    }

    /// Whether this ticket is still the newest preparation (a worker stops when it is not)
    pub fn is_current(&self, t: Ticket) -> bool {
        self.slot.lock().unwrap().as_ref().is_some_and(|s| s.ticket == t.0)
    }

    /// The worker is done: the start is ready to use. False (and nothing kept) when a newer preparation took over
    pub fn finish(&self, t: Ticket, hls: Option<(String, u32, HlsCheck)>) -> bool {
        let mut slot = self.slot.lock().unwrap();
        match slot.as_mut().filter(|s| s.ticket == t.0) {
            Some(s) => {
                s.ready = true;
                s.hls = hls;
                true
            }
            None => false,
        }
    }

    /// The worker failed: the title is not kept as prepared (a later rest tries again)
    pub fn abandon(&self, t: Ticket) {
        let mut slot = self.slot.lock().unwrap();
        if slot.as_ref().is_some_and(|s| s.ticket == t.0) {
            *slot = None;
        }
    }

    /// A start of this title has what it needs ready (the start-timing line says `prepared`)
    pub fn ready(&self, id: &str) -> bool {
        self.ready_at(id, Instant::now())
    }

    fn ready_at(&self, id: &str, now: Instant) -> bool {
        self.slot.lock().unwrap().as_ref().is_some_and(|s| s.ready && s.id == id && s.fresh(now))
    }

    /// The HLS check already made for this master at this quality, if the prepared start has it
    pub fn hls(&self, master: &str, max_height: u32) -> Option<HlsCheck> {
        let now = Instant::now();
        let slot = self.slot.lock().unwrap();
        let s = slot.as_ref().filter(|s| s.ready && s.fresh(now))?;
        s.hls.as_ref().filter(|(url, h, _)| url == master && *h == max_height).map(|(_, _, c)| c.clone())
    }

    /// Forget the prepared start (logging in or out changes what DR sends)
    pub fn clear(&self) {
        *self.slot.lock().unwrap() = None;
    }
}

/// The app's one prepared start
pub fn prepared() -> &'static PreparedStart {
    static START: OnceLock<PreparedStart> = OnceLock::new();
    START.get_or_init(PreparedStart::default)
}

/// The work of one preparation (blocks: a worker runs it): the playback info goes into `cache`, and for an HLS title
/// its master and variant playlists are fetched and checked, which opens the connection to DR's CDN and does the DRM
/// check that Afspil / OK would do. Stops where `ticket` is no longer the newest. True when the start is ready.
pub fn prepare_start(http: &dyn Http, session: &dyn Session, cache: &PlaybackCache, wishes: &Wishes, store: &PreparedStart, ticket: Ticket, id: &str) -> bool {
    let Ok(pb) = cache.get(http, session, id) else {
        store.abandon(ticket);
        return false;
    };
    let mut hls = None;
    if let Ok(choice) = playback::choose(&pb, wishes) {
        if let Some(s) = choice.streams.first().filter(|s| s.kind == StreamKind::Hls) {
            if !store.is_current(ticket) {
                return false;
            }
            let height = wishes.quality.max_height();
            let check = playback::check_hls(http, &s.url, height);
            // A lookup that failed is not kept: the start does it again
            if check.as_ref().is_ok() || check.as_ref().is_err_and(|f| !f.retryable) {
                hls = Some((s.url.clone(), height, check));
            }
        }
    }
    store.finish(ticket, hls)
}

/// `prepare_start` with the app's login, playback cache, wishes and prepared start
pub fn prepare_start_now(http: &dyn Http, ticket: Ticket, id: &str) -> bool {
    prepare_start(http, &crate::session::LoginSession, crate::playstate::playback_cache(), &crate::playstate::wishes(), prepared(), ticket, id)
}

/// `MemAvailable` of /proc/meminfo, in kB
pub fn parse_available_kb(meminfo: &str) -> Option<u64> {
    meminfo.lines().find_map(|l| l.strip_prefix("MemAvailable:")).and_then(|r| r.trim().trim_end_matches("kB").trim().parse().ok())
}

/// Whether there is memory for pictures fetched ahead (unknown: yes, the picture cache has its own cap)
pub fn memory_ok(available_kb: Option<u64>) -> bool {
    available_kb.is_none_or(|kb| kb >= MIN_AVAILABLE_KB)
}

pub fn memory_available_kb() -> Option<u64> {
    parse_available_kb(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &str, path: &str) -> Item {
        Item { id: "1".into(), kind: kind.into(), path: path.into(), ..Default::default() }
    }

    #[test]
    fn a_programme_a_link_and_a_se_alle_tile_have_something_to_fetch() {
        assert_eq!(target(&item("episode", "/saeson/x/episode/1")), Some(Target::Page("/saeson/x/episode/1".into())));
        assert_eq!(target(&item("link", "/kategorier/dokumentar")), Some(Target::Page("/kategorier/dokumentar".into())));
        let all = Item { list: Some(Box::new(Row { id: "r".into(), ..Default::default() })), ..item("more", "") };
        assert!(matches!(target(&all), Some(Target::List(r)) if r.id == "r"));
        // Channels, a link without a path, a programme without a page
        assert_eq!(target(&item("channel", "/kanal/20875")), None);
        assert_eq!(target(&item("link", "")), None);
        assert_eq!(target(&item("episode", "")), None);
    }

    #[test]
    fn focus_must_rest_for_400_ms_and_the_timer_is_one() {
        let mut p = PrefetchSoon::default();
        p.soon(Some(&item("episode", "/a")), 1000);
        assert_eq!(p.poll(1399), None);
        // A move restarts it and replaces the target
        p.soon(Some(&item("episode", "/b")), 1300);
        assert_eq!(p.poll(1500), None);
        assert_eq!(p.poll(1700), Some(Target::Page("/b".into())));
        assert_eq!(p.poll(2000), None, "once");
        // Nothing to fetch (or None) clears a pending one
        p.soon(Some(&item("episode", "/c")), 3000);
        p.soon(None, 3100);
        assert_eq!(p.poll(4000), None);
        p.soon(Some(&item("episode", "/c")), 5000);
        p.soon(Some(&item("channel", "/kanal/1")), 5100);
        assert_eq!(p.poll(6000), None);
    }

    #[test]
    fn memory_is_read_from_meminfo() {
        let text = "MemTotal:        1800000 kB\nMemFree:           50000 kB\nMemAvailable:     337920 kB\nSwapTotal: 1 kB\n";
        assert_eq!(parse_available_kb(text), Some(337_920));
        assert_eq!(parse_available_kb("MemTotal: 1 kB\n"), None);
        assert!(memory_ok(Some(337_920)));
        assert!(!memory_ok(Some(100 * 1024)));
        assert!(memory_ok(None), "unknown: the picture cache has its own cap");
    }

    // ---- a start prepared on a tile

    fn continue_item(kind: &str) -> Item {
        Item { id: "9".into(), kind: kind.into(), path: "/p/x".into(), ..Default::default() }
    }

    #[test]
    fn only_a_tile_that_ok_plays_is_prepared() {
        // A single title anywhere, anything in Se videre; and only when the setting says OK plays
        assert_eq!(start_target(&item("episode", "/e/1"), None, true).map(|i| i.id), Some("1".into()));
        assert!(start_target(&item("movie", "/m/1"), None, true).is_some());
        assert!(start_target(&item("episode", "/e/1"), None, false).is_none(), "the setting says open the page");
        assert!(start_target(&item("show", "/serie/1"), None, true).is_none());
        assert!(start_target(&item("show", "/serie/1"), Some(UserList::Bookmarks), true).is_none());
        // Se videre: the resume tile, whatever its kind but a series, season, link, channel
        assert!(start_target(&continue_item("show"), Some(UserList::Continue), true).is_none());
        assert!(start_target(&continue_item("program"), Some(UserList::Continue), true).is_some());
        assert!(start_target(&continue_item("episode"), Some(UserList::Continue), false).is_none());
        // Not a title: channels, links, "Se alle", no id
        assert!(start_target(&item("channel", "/kanal/1"), None, true).is_none());
        assert!(start_target(&item("link", "/k/x"), None, true).is_none());
        let all = Item { list: Some(Box::default()), ..item("program", "") };
        assert!(start_target(&all, None, true).is_none());
        assert!(start_target(&Item { id: String::new(), ..item("episode", "/e/1") }, None, true).is_none());
    }

    #[test]
    fn the_start_rests_400_ms_and_a_move_restarts_it() {
        let mut r = StartRest::default();
        r.soon(Some(item("episode", "/a")), 1000);
        assert!(r.poll(1399).is_none());
        // A move to another tile restarts the wait and replaces the tile
        r.soon(Some(Item { id: "2".into(), ..item("episode", "/b") }), 1300);
        assert!(r.poll(1500).is_none());
        assert_eq!(r.poll(1700).map(|i| i.id), Some("2".into()));
        assert!(r.poll(2000).is_none(), "once");
        // Onto a tile that is not prepared (None): nothing is pending
        r.soon(Some(item("episode", "/c")), 3000);
        r.soon(None, 3100);
        assert!(r.poll(4000).is_none());
    }

    #[test]
    fn one_start_is_kept_and_the_newest_wins() {
        let s = PreparedStart::default();
        let Begin::Go(a) = s.begin("a", None) else { panic!("a is prepared") };
        assert!(s.is_current(a));
        assert!(!s.ready("a"), "not before the worker is done");
        // The same title again while it is being prepared: nothing more to do
        assert_eq!(s.begin("a", None), Begin::Have);
        // Another title takes over; the first worker's result is ignored
        let Begin::Go(b) = s.begin("b", None) else { panic!("b is prepared") };
        assert!(!s.is_current(a));
        assert!(!s.finish(a, Some(("m".into(), 1080, Ok(Encryption::None)))), "stale");
        assert!(!s.ready("a") && !s.ready("b"));
        assert!(s.hls("m", 1080).is_none());
        assert!(s.finish(b, None));
        assert!(s.ready("b") && !s.ready("a"), "one kept: b");
        assert_eq!(s.begin("b", None), Begin::Have);
        // Back to a: it is prepared again and b is gone
        let Begin::Go(a2) = s.begin("a", None) else { panic!("a again") };
        assert!(!s.ready("b"));
        assert!(!s.finish(a, None), "the first ticket of a is still stale");
        assert!(s.finish(a2, None) && s.ready("a"));
    }

    #[test]
    fn a_failed_preparation_is_tried_again_and_the_memory_gate_holds() {
        let s = PreparedStart::default();
        let Begin::Go(t) = s.begin("a", Some(400 * 1024)) else { panic!() };
        s.abandon(t);
        assert!(!s.ready("a") && !s.is_current(t));
        assert!(matches!(s.begin("a", None), Begin::Go(_)), "a later rest tries again");
        // Too little memory: nothing is prepared, and what is kept stays
        let Begin::Go(t) = s.begin("b", None) else { panic!() };
        s.finish(t, None);
        assert_eq!(s.begin("c", Some(100 * 1024)), Begin::NoMemory(Some(100 * 1024)));
        assert!(s.ready("b"));
        assert_eq!(s.begin("c", Some(MIN_AVAILABLE_KB)), Begin::Go(Ticket(4)));
        // An old one is not prepared: it is done again after the playback info's 2 minutes
        let s = PreparedStart::default();
        let t0 = Instant::now();
        let Begin::Go(t) = s.begin_at("a", None, t0) else { panic!() };
        s.finish(t, None);
        assert!(s.ready_at("a", t0 + START_TTL - Duration::from_secs(1)));
        assert!(!s.ready_at("a", t0 + START_TTL));
        assert!(matches!(s.begin_at("a", None, t0 + START_TTL), Begin::Go(_)));
    }

    /// Answers by URL, counts what was asked
    struct Fake {
        pages: std::collections::HashMap<String, String>,
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl Http for Fake {
        fn get(&self, url: &str, _: Option<&str>) -> Result<String, crate::api::playback::HttpError> {
            self.asked.borrow_mut().push(url.to_string());
            self.pages.get(url).cloned().ok_or(crate::api::playback::HttpError { status: 404, message: "404".into() })
        }
        fn send(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), crate::api::playback::HttpError> {
            Ok(())
        }
    }

    const MASTER: &str = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Dansk\",URI=\"a192.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=6455710,RESOLUTION=1920x1080,AUDIO=\"a\"\nv5500.m3u8\n";

    fn fake(playback_for: &[&str]) -> Fake {
        let video = serde_json::json!([{"accessService": "StandardVideo", "format": "video/hls", "containerFormat": "FMP4", "url": "https://h.net/a/master.m3u8", "drm": "None"}]);
        let mut pages = std::collections::HashMap::new();
        for id in playback_for {
            pages.insert(crate::api::playback::videos_url(id, false), video.to_string());
        }
        pages.insert("https://h.net/a/master.m3u8".into(), MASTER.into());
        pages.insert("https://h.net/a/v5500.m3u8".into(), "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://k/1\"\n#EXTINF:6,\ns.m4s\n".into());
        pages.insert("https://h.net/a/a192.m3u8".into(), "#EXTM3U\n".into());
        Fake { pages, asked: Default::default() }
    }

    fn run(http: &Fake, store: &PreparedStart, cache: &PlaybackCache, id: &str, begin: Begin) -> bool {
        let Begin::Go(t) = begin else { panic!("{id} is to be prepared") };
        prepare_start(http, &crate::api::playback::NoLogin, cache, &Wishes::default(), store, t, id)
    }

    #[test]
    fn a_prepared_start_has_the_playback_info_and_the_hls_check() {
        let (http, store, cache) = (fake(&["7"]), PreparedStart::default(), PlaybackCache::default());
        assert!(run(&http, &store, &cache, "7", store.begin("7", None)));
        // The playback info, the master, the picked variant and its audio were asked
        assert_eq!(http.asked.borrow().len(), 4);
        assert!(store.ready("7"));
        assert_eq!(store.hls("https://h.net/a/master.m3u8", 1080), Some(Ok(Encryption::Aes128)));
        // Another quality (or master) was not checked
        assert_eq!(store.hls("https://h.net/a/master.m3u8", 720), None);
        assert_eq!(store.hls("https://h.net/other.m3u8", 1080), None);
        // OK then asks DR nothing for the playback info
        let before = http.asked.borrow().len();
        cache.get(&http, &crate::api::playback::NoLogin, "7").unwrap();
        assert_eq!(http.asked.borrow().len(), before);
    }

    #[test]
    fn a_stale_worker_stops_and_keeps_nothing() {
        let (http, store, cache) = (fake(&["7", "8"]), PreparedStart::default(), PlaybackCache::default());
        let first = store.begin("7", None);
        // The focus moved on before the first worker got to the playlists
        let second = store.begin("8", None);
        assert!(!run(&http, &store, &cache, "7", first));
        assert_eq!(http.asked.borrow().len(), 1, "only the playback info: no playlists for a title that is not wanted");
        assert!(!store.ready("7"));
        assert!(run(&http, &store, &cache, "8", second));
        assert!(store.ready("8") && !store.ready("7"));
    }

    #[test]
    fn a_title_that_cannot_be_fetched_is_not_prepared() {
        let (http, store, cache) = (fake(&[]), PreparedStart::default(), PlaybackCache::default());
        assert!(!run(&http, &store, &cache, "7", store.begin("7", None)));
        assert!(!store.ready("7"));
        // A playlist that fails to load is the start's to retry: the title is prepared, the check is not kept
        let mut http = fake(&["7"]);
        http.pages.remove("https://h.net/a/v5500.m3u8");
        let (store, cache) = (PreparedStart::default(), PlaybackCache::default());
        assert!(run(&http, &store, &cache, "7", store.begin("7", None)));
        assert!(store.ready("7"));
        assert_eq!(store.hls("https://h.net/a/master.m3u8", 1080), None);
    }
}
