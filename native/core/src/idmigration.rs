//! The store's entries saved before DR's new backend (`api.drtv-platform.dr.dk`), dropped once at the first start
//! of a build that runs on it. The old API's item, season, show, list and channel ids are numbers (`636365`); the
//! new backend's are UUIDs (`a33b651b-f7c8-4082-9001-df9fde8bee44`) and refuses the numbers ("Item was not found.").
//!
//! What the store held with old ids, and why each is dropped rather than mapped:
//! - `resume` (`playstate::RESUME_KEY`): positions by item id. DR keeps the user's positions on the new backend by
//!   UUID (`/account/profile/watched`) and the app refills the store from there when logged in (`sync_watched`).
//!   Logged out there is no playback on the new backend, so a local position has nothing to resume. A numeric key
//!   can never equal a UUID, so kept entries could not mis-resume a title either, but they would only take room.
//! - `seriesAt` (`series::SERIES_KEY`): the season and episode last started per series (show, season, episode
//!   ids). Mapping needs three lookups per series against an old API that is going away (old item → its path →
//!   the new page → UUID), for a hint that only picks the season tab a series page opens on. Dropped: the page
//!   opens on its first season once, and the memory fills again as episodes are started.
//! - `forside` (`keys::FORSIDE`): Forside as DR last sent it, drawn at once at the next start. Its tiles carry old
//!   ids (a press on one would ask the new backend for a number); DR's page replaces it within seconds anyway.
//! - `live` (`keys::LIVE`): Live's channels and schedules, keyed by the old channel ids. Fetched again at start.
//!
//! The rest of the store holds no DR ids: the login (`session`: tokens and DR's profile id, which is not a catalogue
//! id), the settings and the desktop app's own switches. The caches keyed by ids (`api::cache`, the playback cache,
//! `prefetch`'s prepared start, Live's guide cache) live in memory only and start empty at every start.
//!
//! The marker `idScheme` = `"uuid"` says the drop has run: a fresh install gets it at once (nothing to drop), a
//! store that has it is left alone, so what the new backend saves is never dropped.

use crate::api::store::{Store, keys};

/// The store key of the marker (`kanal.v1.idScheme`)
pub const ID_SCHEME_KEY: &str = "idScheme";
/// Its value once the store's ids are the new backend's
pub const ID_SCHEME: &str = "uuid";

/// The keys whose values hold the old API's ids
pub const OLD_ID_KEYS: &[&str] = &[crate::playstate::RESUME_KEY, crate::series::SERIES_KEY, keys::FORSIDE, keys::LIVE];

/// Drops the entries saved with the old API's ids, once (see the top). The keys dropped (empty: none, or already done).
pub fn migrate(store: &Store) -> Vec<&'static str> {
    if store.load::<String>(ID_SCHEME_KEY).as_deref() == Some(ID_SCHEME) {
        return Vec::new();
    }
    let had = store.keys();
    let dropped: Vec<&'static str> = OLD_ID_KEYS.iter().copied().filter(|k| had.iter().any(|h| h == k)).collect();
    for key in &dropped {
        store.remove(key);
    }
    store.save(ID_SCHEME_KEY, &ID_SCHEME);
    if !dropped.is_empty() {
        crate::log(&format!("store: dropped what was saved with the old API's ids ({}); DR's new backend uses UUIDs", dropped.join(", ")));
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::store::testutil::tempdir;
    use crate::playstate::ResumeStore;
    use serde_json::json;
    use std::sync::Arc;

    fn old_store(path: &std::path::Path) {
        let p = crate::api::store::PREFIX;
        let text = json!({
            format!("{p}session"): {"refreshToken": "r", "profileId": "p"},
            format!("{p}quality"): "720",
            format!("{p}theme"): "standard",
            format!("{p}resume"): [["636365", 1200.5, false], ["20875", 10.0, true]],
            format!("{p}seriesAt"): [{"show": "155000", "season": "155001", "episode": "636365"}],
            format!("{p}forside"): {"who": "", "page": {"path": "/", "rows": []}, "items": []},
            format!("{p}live"): {"channels": [{"id": "20875"}], "schedules": {}, "savedAt": 1},
        });
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.to_string()).unwrap();
    }

    #[test]
    fn a_fresh_store_gets_the_marker_and_nothing_else() {
        let store = Store::in_memory();
        assert!(migrate(&store).is_empty());
        assert_eq!(store.keys(), [ID_SCHEME_KEY]);
        assert_eq!(store.load::<String>(ID_SCHEME_KEY).as_deref(), Some(ID_SCHEME));
    }

    #[test]
    fn an_old_store_loses_its_old_ids_and_keeps_the_login_and_settings() {
        let dir = tempdir("idmig-old");
        let path = dir.join("store.json");
        old_store(&path);
        let store = Store::open(&path);
        let mut dropped = migrate(&store);
        dropped.sort();
        assert_eq!(dropped, ["forside", "live", "resume", "seriesAt"]);
        // Written to the file: the next start sees the same
        let again = Store::open(&path);
        let mut kept = again.keys();
        kept.sort();
        assert_eq!(kept, [ID_SCHEME_KEY, "quality", "session", "theme"]);
        assert_eq!(again.load_value("session").unwrap()["refreshToken"], "r");
        assert_eq!(again.load::<String>("quality").as_deref(), Some("720"));
        // What the stores in memory read from it: nothing from before
        assert!(crate::playstate::StoreResume::new(Arc::new(again)).get("636365").is_none());
    }

    #[test]
    fn an_already_migrated_store_is_left_alone() {
        let dir = tempdir("idmig-done");
        let path = dir.join("store.json");
        old_store(&path);
        migrate(&Store::open(&path));
        // What the new backend saves afterwards stays across starts
        let store = Store::open(&path);
        let uuid = "a33b651b-f7c8-4082-9001-df9fde8bee44";
        store.save(crate::playstate::RESUME_KEY, &json!([[uuid, 30.0, false]]));
        store.save(crate::series::SERIES_KEY, &json!([{"show": "s-uuid", "season": "se-uuid", "episode": uuid}]));
        store.save(keys::LIVE, &json!({"channels": [{"id": "4b2f55f1-0a85-469a-b751-81617f455938"}]}));
        let before = std::fs::read_to_string(&path).unwrap();
        for _ in 0..2 {
            let next = Store::open(&path);
            assert!(migrate(&next).is_empty());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "nothing written");
        }
        let s = crate::playstate::StoreResume::new(Arc::new(Store::open(&path)));
        assert_eq!(s.get(uuid).map(|w| w.position), Some(30.0));
        assert_eq!(crate::series::SeriesMemory::new(Arc::new(Store::open(&path))).recall("s-uuid").map(|a| a.episode).as_deref(), Some(uuid));
    }

    #[test]
    fn a_store_with_an_unknown_marker_is_migrated() {
        let store = Store::in_memory();
        store.save(ID_SCHEME_KEY, &"numeric");
        store.save(crate::playstate::RESUME_KEY, &json!([["1", 1.0, false]]));
        assert_eq!(migrate(&store), ["resume"]);
        assert_eq!(store.load::<String>(ID_SCHEME_KEY).as_deref(), Some(ID_SCHEME));
    }

    #[test]
    fn the_app_store_runs_it_at_open() {
        // init_global is process-wide (one store per run): checked through the function it calls
        let dir = tempdir("idmig-global");
        old_store(&dir.join("store.json"));
        let store = crate::api::store::open_app_store(&dir);
        assert!(store.load_value(crate::playstate::RESUME_KEY).is_none());
        assert_eq!(store.load::<String>(ID_SCHEME_KEY).as_deref(), Some(ID_SCHEME));
    }
}
