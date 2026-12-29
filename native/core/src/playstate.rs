//! What the on-demand player remembers between titles: the user's wishes (subtitles, access service, quality)
//! and where each title was left (resume position, watched), plus the playback cache.
//!
//! The wishes are the saved settings (`settings.rs`, the web app's keys `subtitles`, `access`, `choiceLatest`,
//! `quality`), so the player menus and Indstillinger change the same thing. The resume positions are kept in the
//! store (key `resume`, the 300 latest titles) and, logged in, filled from DR's `/account/profile/watched`
//! (`sync_watched`, on a worker); positions are reported to DR with the login (`report_to_dr`).

use crate::api::account::PersonalEvent;
use crate::api::playback::{Access, Latest, PlaybackCache, Wishes};
use crate::api::store::Store;
use crate::net::Net;
use crate::session;
use crate::settings::{self, Settings};
use crate::vod::{END_MARGIN_S, Watched};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The store key of the resume positions (not one of the web app's: it keeps them at DR only)
pub const RESUME_KEY: &str = "resume";
/// Titles kept
const RESUME_MAX: usize = 300;

/// Where each title was left, by DR's item id
pub trait ResumeStore: Send + Sync {
    fn get(&self, id: &str) -> Option<Watched>;
    fn put(&self, id: &str, w: Watched);
    /// Many at once (DR's map, `sync_watched`): one write. A mark the user made (`mark`) is not overwritten until
    /// DR's entry agrees with it or `MARK_HOLD` has passed.
    fn merge(&self, entries: Vec<(String, Watched)>) {
        for (id, w) in entries {
            self.put(&id, w);
        }
    }
    /// DR's map with each entry's `lastWatchedDate` (Unix ms): the newer of DR's and the local value is kept (see
    /// `StoreResume::merge_stamped_at`). Returns how many local values were newer. Default: DR's entries, as `merge`.
    fn merge_stamped(&self, entries: Vec<(String, Watched, Option<i64>)>) -> usize {
        self.merge(entries.into_iter().map(|(id, w, _)| (id, w)).collect());
        0
    }
    /// Markér som set / ikke set: kept at once, and held against DR's older map (`merge`)
    fn mark(&self, entries: Vec<(String, Watched)>) {
        for (id, w) in entries {
            self.put(&id, w);
        }
    }
    /// A mark DR did not take: back to what it was (`before`; None: no entry), no longer held
    fn revert(&self, id: &str, before: Option<Watched>) {
        self.put(id, before.unwrap_or_default());
    }
    /// A mark DR can't be told (no length to report): held for the rest of the run, not only `MARK_HOLD`
    fn hold(&self, _id: &str) {}
}

/// How long a mark is held against DR's map when DR does not agree yet (a sync in flight, DR's older state)
pub const MARK_HOLD: Duration = Duration::from_secs(600);

/// A mark held against DR's map: until DR agrees or `until` (None: for the run)
struct Held {
    mark: Watched,
    until: Option<Instant>,
}

/// Whether DR's entry says the same as the user's mark: seen = DR's fully watched flag; not seen = not fully
/// watched and at the start
fn agrees(mark: &Watched, dr: &Watched) -> bool {
    if mark.is_fully_watched { dr.is_fully_watched } else { !dr.is_fully_watched && dr.position < 1.0 }
}

/// How an entry is saved: `[id, position, fully watched, stamp]`, oldest first. The stamp is when the value was true
/// (Unix ms: this device's clock for what the player or a mark wrote, DR's `lastWatchedDate` for what DR sent; 0 =
/// unknown, also the three-element entries of builds before 0.12.0).
#[derive(Serialize, Deserialize)]
struct Saved(String, f64, bool, #[serde(default)] i64);

/// Now, in Unix ms
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Default)]
struct Kept {
    map: HashMap<String, Watched>,
    /// When each value was true (`Saved`); no entry = unknown
    stamps: HashMap<String, i64>,
    /// Oldest first
    order: VecDeque<String>,
}

impl Kept {
    fn remove(&mut self, id: &str) -> bool {
        self.order.retain(|k| k != id);
        self.stamps.remove(id);
        self.map.remove(id).is_some()
    }

    /// `put`, and the value is true as of `ms`
    fn put_at(&mut self, id: &str, w: Watched, ms: i64) {
        self.put(id, w);
        self.stamps.insert(id.to_string(), ms);
    }

    fn put(&mut self, id: &str, w: Watched) {
        self.insert(id, w);
        self.trim();
    }

    /// As the newest, without letting an old one go (`trim`)
    fn insert(&mut self, id: &str, w: Watched) {
        self.order.retain(|k| k != id);
        self.order.push_back(id.to_string());
        self.map.insert(id.to_string(), w);
    }

    fn trim(&mut self) {
        while self.order.len() > RESUME_MAX {
            if let Some(old) = self.order.pop_front() {
                self.stamps.remove(&old);
                self.map.remove(&old);
            }
        }
    }

    /// Oldest first by the values' dates, the held marks last
    fn sort(&mut self, held: &HashMap<String, Held>) {
        let stamps = &self.stamps;
        self.order.make_contiguous().sort_by_key(|id| (held.contains_key(id), stamps.get(id).copied().unwrap_or(0)));
    }
}

/// The resume positions in memory, written through to the store
pub struct StoreResume {
    store: Arc<Store>,
    kept: Mutex<Kept>,
    /// The user's marks DR has not confirmed yet (in memory only)
    held: Mutex<HashMap<String, Held>>,
}

impl StoreResume {
    pub fn new(store: Arc<Store>) -> StoreResume {
        let mut kept = Kept::default();
        for Saved(id, position, fully, stamp) in store.load::<Vec<Saved>>(RESUME_KEY).unwrap_or_default() {
            kept.put_at(&id, Watched { position, is_fully_watched: fully }, stamp);
        }
        StoreResume { store, kept: Mutex::new(kept), held: Mutex::new(HashMap::new()) }
    }

    /// `merge` at `now`: DR's entries, except over a held mark DR does not agree with yet
    pub fn merge_at(&self, entries: Vec<(String, Watched)>, now: Instant) {
        self.merge_stamped_at(entries.into_iter().map(|(id, w)| (id, w, None)).collect(), now);
    }

    /// DR's entries with their `lastWatchedDate`, at `now`: not over a held mark DR does not agree with yet, and not
    /// over a local value that is newer than DR's (a position reported while offline, or DR's map lagging behind).
    /// Without a date on DR's side its entry wins, as it did before 0.12.0. Oldest first, so the newest `RESUME_MAX`
    /// are the ones kept when DR's history is longer. Returns how many differing local values were kept as newer.
    pub fn merge_stamped_at(&self, mut entries: Vec<(String, Watched, Option<i64>)>, now: Instant) -> usize {
        entries.sort_by_key(|e| e.2.unwrap_or(0));
        let mut held = self.held.lock().unwrap();
        let mut kept = self.kept.lock().unwrap();
        let (mut changed, mut newer_here) = (false, 0);
        for (id, w, dr_at) in entries {
            if let Some(h) = held.get(&id) {
                if agrees(&h.mark, &w) || h.until.is_some_and(|u| now >= u) {
                    held.remove(&id);
                } else {
                    continue;
                }
            }
            let here = kept.stamps.get(&id).copied().unwrap_or(0);
            if dr_at.is_some_and(|t| here > t) && kept.map.contains_key(&id) {
                if kept.map.get(&id) != Some(&w) {
                    newer_here += 1;
                }
                continue;
            }
            let at = dr_at.unwrap_or(0);
            if kept.map.get(&id) != Some(&w) || here != at {
                kept.insert(&id, w);
                kept.stamps.insert(id, at);
                changed = true;
            }
        }
        if changed {
            // Only now, by date: DR's long history must not push out what is newer here
            kept.sort(&held);
            kept.trim();
            self.save(&kept);
        }
        newer_here
    }

    fn save(&self, kept: &Kept) {
        let all: Vec<Saved> = kept.order.iter().filter_map(|id| kept.map.get(id).map(|w| Saved(id.clone(), w.position, w.is_fully_watched, kept.stamps.get(id).copied().unwrap_or(0)))).collect();
        self.store.save(RESUME_KEY, &all);
    }
}

impl ResumeStore for StoreResume {
    fn get(&self, id: &str) -> Option<Watched> {
        self.kept.lock().unwrap().map.get(id).cloned()
    }

    fn put(&self, id: &str, w: Watched) {
        let mut kept = self.kept.lock().unwrap();
        if kept.map.get(id) == Some(&w) {
            return;
        }
        kept.put_at(id, w, now_ms());
        self.save(&kept);
    }

    fn merge(&self, entries: Vec<(String, Watched)>) {
        self.merge_at(entries, Instant::now());
    }

    fn merge_stamped(&self, entries: Vec<(String, Watched, Option<i64>)>) -> usize {
        self.merge_stamped_at(entries, Instant::now())
    }

    fn mark(&self, entries: Vec<(String, Watched)>) {
        let until = Some(Instant::now() + MARK_HOLD);
        let mut held = self.held.lock().unwrap();
        let mut kept = self.kept.lock().unwrap();
        for (id, w) in entries {
            held.insert(id.clone(), Held { mark: w.clone(), until });
            kept.put_at(&id, w, now_ms());
        }
        self.save(&kept);
    }

    fn revert(&self, id: &str, before: Option<Watched>) {
        self.held.lock().unwrap().remove(id);
        let mut kept = self.kept.lock().unwrap();
        let changed = match before {
            Some(w) if kept.map.get(id) != Some(&w) => {
                kept.put(id, w);
                true
            }
            Some(_) => false,
            None => kept.remove(id),
        };
        if changed {
            self.save(&kept);
        }
    }

    fn hold(&self, id: &str) {
        if let Some(h) = self.held.lock().unwrap().get_mut(id) {
            h.until = None;
        }
    }
}

pub fn resume() -> &'static dyn ResumeStore {
    static STORE: OnceLock<StoreResume> = OnceLock::new();
    STORE.get_or_init(|| StoreResume::new(session::store()))
}

/// What the store says after the title stood at `position_s` of `duration_s` (0: unknown): watched once it has
/// ended or is within the last minute (the same margin `vod::start_from` does not resume into). DR marks a title
/// fully watched itself from the position it is sent; this is the local copy of that.
pub fn watched_after(position_s: f64, duration_s: f64, ended: bool) -> Watched {
    let near_end = duration_s > 0.0 && position_s > duration_s - END_MARGIN_S;
    Watched { position: position_s, is_fully_watched: ended || near_end }
}

// ---- the wishes

fn wishes_of(s: &Settings) -> Wishes {
    Wishes::from_saved(Some(s.wished_subtitles().as_str()), Some(s.wished_access().as_str()), Some(s.chosen_last().as_str()), Some(s.wished_quality().as_str()))
}

/// Saves what `new` has changed from `old`; the latest choice of subtitles and access is saved last (it is what
/// `choiceLatest` ends as)
fn save_wishes(s: &Settings, old: &Wishes, new: &Wishes) {
    if new.quality != old.quality {
        s.wish_quality(settings::Quality::parse(new.quality.key()).unwrap_or(settings::Quality::Auto));
    }
    let moved = new.latest != old.latest;
    let subtitles = new.subtitles != old.subtitles || (moved && new.latest == Latest::Subtitles);
    let access = new.access != old.access || (moved && new.latest == Latest::Access);
    let save_subtitles = |s: &Settings| s.wish_subtitles(settings::Subtitles::parse(new.subtitles.key()).unwrap_or(settings::Subtitles::Foreign));
    let save_access = |s: &Settings| s.wish_access(settings::Access::parse(new.access.key()).unwrap_or(settings::Access::Off));
    if new.latest == Latest::Subtitles {
        if access {
            save_access(s);
        }
        if subtitles {
            save_subtitles(s);
        }
    } else {
        if subtitles {
            save_subtitles(s);
        }
        if access {
            save_access(s);
        }
    }
}

/// The user's wishes, as saved
pub fn wishes() -> Wishes {
    wishes_of(&session::settings())
}

/// The same wishes in the live player's own types (`live::player::Wishes`), for the Live screen
pub fn live_wishes() -> crate::live::player::Wishes {
    use crate::live::player as live;
    let w = wishes();
    live::Wishes {
        subtitles: match w.subtitles {
            crate::api::playback::Subtitles::Off => live::Subtitles::Off,
            crate::api::playback::Subtitles::Foreign => live::Subtitles::Foreign,
            crate::api::playback::Subtitles::All => live::Subtitles::All,
        },
        access: match w.access {
            Access::Off => live::Access::Off,
            Access::Spoken => live::Access::Spoken,
            Access::Described => live::Access::Described,
            Access::Signed => live::Access::Signed,
            Access::Syn => live::Access::Syn,
        },
        latest: match w.latest {
            Latest::Subtitles => live::Latest::Subtitles,
            Latest::Access => live::Latest::Access,
        },
        quality_height: w.quality.max_height(),
    }
}

/// Changes the wishes (a player menu's choice) and saves them
pub fn change_wishes(f: impl FnOnce(&mut Wishes)) {
    let s = session::settings();
    let old = wishes_of(&s);
    let mut new = old;
    f(&mut new);
    save_wishes(&s, &old, &new);
}

/// DR's stream lookups, kept 2 minutes
pub fn playback_cache() -> &'static PlaybackCache {
    static CACHE: OnceLock<PlaybackCache> = OnceLock::new();
    CACHE.get_or_init(PlaybackCache::default)
}

// ---- DR's side

static INFLIGHT: AtomicUsize = AtomicUsize::new(0);
static REPORTED: AtomicBool = AtomicBool::new(false);

/// Sends the position to DR with the login (blocks: run it on a worker). Logged out there is no profile to send
/// it to.
pub fn report_to_dr(_net: &Net, id: &str, seconds: u64) -> Result<(), String> {
    let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) else { return Err("ikke logget ind".into()) };
    INFLIGHT.fetch_add(1, Ordering::SeqCst);
    let r = s.account.report_position(id, seconds as f64).map_err(|e| e.message);
    if r.is_ok() {
        REPORTED.store(true, Ordering::SeqCst);
    }
    INFLIGHT.fetch_sub(1, Ordering::SeqCst);
    r
}

/// main.ts `refreshPersonalAfter`: the player closed; once its last report is answered, "Se videre" is fetched
/// again on every screen (`PersonalEvent::RefreshPersonal`). Nothing reported (logged out): nothing changes.
pub fn player_closed() {
    let Some(s) = session::get() else { return };
    let account = s.account.clone();
    std::thread::spawn(move || {
        // (The player's last report is a job that may not have started yet)
        std::thread::sleep(Duration::from_millis(250));
        let until = Instant::now() + Duration::from_secs(15);
        while INFLIGHT.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        if REPORTED.swap(false, Ordering::SeqCst) {
            account.notify(PersonalEvent::RefreshPersonal);
        }
    });
}

/// Logged in: DR's watched positions into the resume store (blocks: a worker)
pub fn sync_watched() -> Result<usize, String> {
    let Some(s) = session::get().filter(|s| s.auth.is_logged_in()) else { return Ok(0) };
    let watched = s.account.watched().map_err(|e| e.message)?;
    let n = watched.len();
    let local_newer = resume().merge_stamped(
        watched.into_iter().map(|(id, w)| (id, Watched { position: w.position, is_fully_watched: w.fully_watched }, w.last_watched_ms)).collect(),
    );
    crate::log(&format!("resume: DR's watched map, {n} titles{}", if local_newer > 0 { format!(", {local_newer} newer here kept") } else { String::new() }));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::playback::{Quality, Subtitles};

    /// The tests that change the process's one set of wishes run one at a time
    static GLOBAL: Mutex<()> = Mutex::new(());

    fn w(position: f64, fully: bool) -> Watched {
        Watched { position, is_fully_watched: fully }
    }

    #[test]
    fn watched_threshold() {
        // Mid-title: resumable
        assert_eq!(watched_after(600.0, 3000.0, false), w(600.0, false));
        // Within the last minute, or ended: watched
        assert!(watched_after(2950.0, 3000.0, false).is_fully_watched);
        assert!(!watched_after(2940.0, 3000.0, false).is_fully_watched);
        assert!(watched_after(10.0, 3000.0, true).is_fully_watched);
        // Unknown length: only the end counts
        assert!(!watched_after(5000.0, 0.0, false).is_fully_watched);
    }

    #[test]
    fn resume_store_keeps_the_latest_and_survives_a_restart() {
        let dir = crate::api::store::testutil::tempdir("resume");
        let path = dir.join("store.json");
        let s = StoreResume::new(Arc::new(Store::open(&path)));
        assert!(s.get("1").is_none());
        s.put("1", w(90.0, false));
        s.put("1", w(120.0, false));
        s.put("2", w(5.0, true));
        assert_eq!(s.get("1").unwrap().position, 120.0);
        // Opened again: the same
        let again = StoreResume::new(Arc::new(Store::open(&path)));
        assert_eq!(again.get("1"), Some(w(120.0, false)));
        assert_eq!(again.get("2"), Some(w(5.0, true)));
        assert!(again.get("3").is_none());
    }

    #[test]
    fn only_the_latest_titles_are_kept_and_a_merge_is_one_write() {
        let store = Arc::new(Store::in_memory());
        let s = StoreResume::new(store.clone());
        s.merge((0..RESUME_MAX + 20).map(|i| (i.to_string(), w(i as f64, false))).collect());
        assert!(s.get("0").is_none() && s.get("19").is_none());
        assert!(s.get("20").is_some() && s.get(&(RESUME_MAX + 19).to_string()).is_some());
        assert_eq!(store.load::<Vec<Saved>>(RESUME_KEY).unwrap().len(), RESUME_MAX);
        // Putting an old title again makes it the newest
        s.put("20", w(1.0, false));
        s.put("x", w(2.0, false));
        assert!(s.get("20").is_some() && s.get("21").is_none());
    }

    #[test]
    fn wishes_are_the_saved_settings() {
        let settings = Settings::new(Arc::new(Store::in_memory()));
        assert_eq!(wishes_of(&settings), Wishes::default());
        let old = wishes_of(&settings);
        let mut new = old;
        new.wish_subtitles(Subtitles::All);
        new.wish_quality(Quality::P720);
        save_wishes(&settings, &old, &new);
        assert_eq!(wishes_of(&settings), new);
        assert_eq!((settings.wished_quality(), settings.chosen_last()), (settings::Quality::P720, settings::ChoiceKind::Subtitles));
        // Choosing the same access again still makes it the latest choice
        let old = wishes_of(&settings);
        let mut new = old;
        new.wish_access(Access::Off);
        save_wishes(&settings, &old, &new);
        assert_eq!(settings.chosen_last(), settings::ChoiceKind::Access);
        assert_eq!(settings.wished_subtitles(), settings::Subtitles::All);
        // Both changed, access last: it wins
        let old = wishes_of(&settings);
        let mut new = old;
        new.wish_subtitles(Subtitles::Off);
        new.wish_access(Access::Described);
        save_wishes(&settings, &old, &new);
        assert_eq!((settings.wished_subtitles(), settings.wished_access(), settings.chosen_last()), (settings::Subtitles::Off, settings::Access::Described, settings::ChoiceKind::Access));
    }

    #[test]
    fn the_global_wishes_follow_the_settings() {
        let _one = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        // (Before init the settings are in memory, shared by the process)
        change_wishes(|w| w.wish_subtitles(Subtitles::All));
        change_wishes(|w| w.wish_access(Access::Described));
        let got = wishes();
        assert_eq!((got.subtitles, got.access), (Subtitles::All, Access::Described));
        change_wishes(|w| *w = Wishes::default());
        assert_eq!(wishes(), Wishes::default());
    }

    #[test]
    fn the_live_player_gets_the_same_wishes() {
        let _one = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        use crate::live::player as live;
        let settings = Settings::new(Arc::new(Store::in_memory()));
        settings.wish_quality(settings::Quality::P540);
        settings.wish_subtitles(settings::Subtitles::All);
        settings.wish_access(settings::Access::Syn);
        // (The global ones follow the process's in-memory settings: set the same there)
        change_wishes(|w| *w = wishes_of(&settings));
        let l = live_wishes();
        assert_eq!((l.subtitles, l.access, l.latest, l.quality_height), (live::Subtitles::All, live::Access::Syn, live::Latest::Access, 540));
        change_wishes(|w| *w = Wishes::default());
    }

    #[test]
    fn logged_out_nothing_is_reported() {
        assert!(report_to_dr(&Net::new(), "1", 10).is_err());
        assert_eq!(sync_watched(), Ok(0));
    }

    #[test]
    fn a_sync_in_flight_does_not_undo_a_mark() {
        use crate::api::catalog::Item;
        use crate::marking::{Mark, apply};
        let s = StoreResume::new(Arc::new(Store::in_memory()));
        let ep = |id: &str| Item { id: id.into(), kind: "episode".into(), duration: 1800, ..Default::default() };
        s.put("a", w(600.0, false));
        s.put("b", w(1800.0, true));
        apply(&s, &[ep("a")], Mark::Seen);
        apply(&s, &[ep("b")], Mark::Unseen);
        // DR's map from before the marks (a GET already in flight, or DR's older state): the marks stay
        s.merge(vec![("a".into(), w(600.0, false)), ("b".into(), w(1800.0, true)), ("c".into(), w(60.0, false))]);
        assert_eq!(s.get("a"), Some(w(1800.0, true)));
        assert_eq!(s.get("b"), Some(w(0.0, false)));
        assert_eq!(s.get("c"), Some(w(60.0, false)), "the rest of the map is merged");
    }

    #[test]
    fn a_mark_gives_way_once_dr_agrees_or_the_hold_runs_out() {
        let s = StoreResume::new(Arc::new(Store::in_memory()));
        let t0 = Instant::now();
        s.mark(vec![("a".into(), w(1800.0, true)), ("b".into(), w(0.0, false))]);
        // DR agrees about a: its value is taken and a is free again
        s.merge_at(vec![("a".into(), w(1795.0, true))], t0);
        assert_eq!(s.get("a"), Some(w(1795.0, true)));
        s.merge_at(vec![("a".into(), w(300.0, false))], t0);
        assert_eq!(s.get("a"), Some(w(300.0, false)), "no longer held");
        // b: DR still says watched; held until MARK_HOLD has passed
        s.merge_at(vec![("b".into(), w(1800.0, true))], t0 + MARK_HOLD - Duration::from_secs(1));
        assert_eq!(s.get("b"), Some(w(0.0, false)));
        s.merge_at(vec![("b".into(), w(1800.0, true))], t0 + MARK_HOLD + Duration::from_secs(1));
        assert_eq!(s.get("b"), Some(w(1800.0, true)));
        // A mark DR can't be told is held for the run
        s.mark(vec![("f".into(), w(0.0, true))]);
        s.hold("f");
        s.merge_at(vec![("f".into(), w(120.0, false))], t0 + MARK_HOLD * 10);
        assert_eq!(s.get("f"), Some(w(0.0, true)));
        // Reverted (DR refused it): back to what it was, and not held
        s.put("g", w(500.0, false));
        s.mark(vec![("g".into(), w(1800.0, true))]);
        s.revert("g", Some(w(500.0, false)));
        assert_eq!(s.get("g"), Some(w(500.0, false)));
        s.mark(vec![("h".into(), w(1800.0, true))]);
        s.revert("h", None);
        assert_eq!(s.get("h"), None);
        s.merge_at(vec![("g".into(), w(700.0, false))], t0);
        assert_eq!(s.get("g"), Some(w(700.0, false)));
    }

    #[test]
    fn newer_of_local_and_dr() {
        let s = StoreResume::new(Arc::new(Store::in_memory()));
        let now = now_ms();
        let t0 = Instant::now();
        s.put("here", w(900.0, false));
        s.put("there", w(100.0, false));
        s.put("old", w(50.0, false));
        let kept = s.merge_stamped_at(
            vec![
                // DR saw it before the local position: local stays
                ("here".into(), w(300.0, false), Some(now - 60_000)),
                // DR saw it after (the phone): DR wins
                ("there".into(), w(2000.0, false), Some(now + 60_000)),
                // No date from DR: it wins, as before
                ("old".into(), w(75.0, false), None),
                ("new".into(), w(10.0, true), Some(now)),
            ],
            t0,
        );
        assert_eq!(kept, 1);
        assert_eq!(s.get("here"), Some(w(900.0, false)));
        assert_eq!(s.get("there"), Some(w(2000.0, false)));
        assert_eq!(s.get("old"), Some(w(75.0, false)));
        assert_eq!(s.get("new"), Some(w(10.0, true)));
        // A value taken from DR carries DR's date: a later DR entry replaces it
        assert_eq!(s.merge_stamped_at(vec![("there".into(), w(2100.0, false), Some(now + 90_000))], t0), 0);
        assert_eq!(s.get("there"), Some(w(2100.0, false)));
    }

    #[test]
    fn merge_keeps_the_newest_of_a_long_history() {
        let s = StoreResume::new(Arc::new(Store::in_memory()));
        let entries: Vec<(String, Watched, Option<i64>)> = (0..RESUME_MAX as i64 + 20).rev().map(|i| (format!("t{i:04}"), w(i as f64, false), Some(1_000 + i))).collect();
        s.merge_stamped_at(entries, Instant::now());
        assert_eq!(s.get("t0000"), None);
        assert_eq!(s.get("t0019"), None);
        assert!(s.get("t0020").is_some());
        assert!(s.get(&format!("t{:04}", RESUME_MAX + 19)).is_some());
    }

    #[test]
    fn a_long_history_from_dr_does_not_push_out_newer_positions_and_marks() {
        let s = StoreResume::new(Arc::new(Store::in_memory()));
        s.put("x", w(500.0, false));
        s.mark(vec![("m".into(), w(0.0, true))]);
        let mut entries: Vec<(String, Watched, Option<i64>)> = (0..RESUME_MAX as i64 + 20).map(|i| (format!("t{i:04}"), w(i as f64, false), Some(1_000 + i))).collect();
        entries.push(("x".into(), w(10.0, false), Some(5_000)));
        entries.push(("m".into(), w(10.0, false), Some(6_000)));
        s.merge_stamped_at(entries, Instant::now());
        assert_eq!(s.get("x"), Some(w(500.0, false)));
        assert_eq!(s.get("m"), Some(w(0.0, true)));
        assert_eq!(s.kept.lock().unwrap().order.len(), RESUME_MAX);
        // The next position takes the place of the oldest, not of these
        s.put("y", w(1.0, false));
        assert!(s.get("x").is_some() && s.get("m").is_some() && s.get("t0022").is_none());
    }

    #[test]
    fn saved_positions_keep_their_dates_and_old_entries_load() {
        let store = Arc::new(Store::in_memory());
        let s = StoreResume::new(store.clone());
        s.merge_stamped_at(vec![("a".into(), w(5.0, false), Some(777))], Instant::now());
        let again = StoreResume::new(store.clone());
        assert_eq!(again.get("a"), Some(w(5.0, false)));
        assert_eq!(again.kept.lock().unwrap().stamps.get("a"), Some(&777));
        // A store written before 0.12.0: three elements, no date
        store.save(RESUME_KEY, &serde_json::json!([["x", 12.5, false], ["y", 1.0, true]]));
        let old = StoreResume::new(store);
        assert_eq!((old.get("x"), old.get("y")), (Some(w(12.5, false)), Some(w(1.0, true))));
        assert_eq!(old.kept.lock().unwrap().stamps.get("x"), Some(&0));
    }
}
