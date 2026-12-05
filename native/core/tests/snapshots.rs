//! Snapshots of what the DR parsers make of synthetic answers in DR's format (made-up titles, ids and text, same fields
//! and shapes as DR's anonymous API), from `tests/fixtures/`. A changed snapshot means a parser changed: read the diff,
//! then fix the parser or accept it (`cargo insta review`). See `tests/fixtures/README.md`.

use std::collections::BTreeMap;

use kanal_core::api::{account, catalog, playback, schedules, search};
use kanal_core::{hls, subtitles};
use insta::assert_debug_snapshot;
use serde_json::Value;

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn json(name: &str) -> Value {
    serde_json::from_str(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Every item object of a page's rows, as the account module's own parser reads them too
fn raw_items(page: &Value) -> Vec<Value> {
    page["entries"].as_array().unwrap().iter().flat_map(|e| e["list"]["items"].as_array().cloned().unwrap_or_default()).collect()
}

const ENCRYPTED_MASTER: &str = "https://cdn-20.example.invalid/dk/encrypted/none/b2/0000000000000000000000b2/00000000002/stream_fmp4/master_manifest.m3u8";
const CLEAR_MASTER: &str = "https://cdn-19.example.invalid/all/clear/none/a1/0000000000000000000000a1/00000000001/stream_fmp4/master_manifest.m3u8";

// ---- api/catalog.rs

#[test]
fn catalog_page_home_rows() {
    assert_debug_snapshot!("catalog_page_home", catalog::to_page(&json("page_home.json")));
}

#[test]
fn catalog_page_series_seasons_and_episodes() {
    assert_debug_snapshot!("catalog_page_series", catalog::to_page(&json("page_series.json")));
}

#[test]
fn catalog_page_episode_with_its_season() {
    assert_debug_snapshot!("catalog_page_episode", catalog::to_page(&json("page_episode.json")));
}

#[test]
fn catalog_next_episode() {
    assert_debug_snapshot!("catalog_next", catalog::parse_next(&fixture("next.json")));
}

// ---- api/account.rs (the login's own item parser reads the same items)

#[test]
fn account_items_from_home_page() {
    let items: Vec<account::Item> = raw_items(&json("page_home.json")).iter().map(account::to_item).collect();
    assert_debug_snapshot!("account_items_home", items);
}

#[test]
fn account_items_agree_with_catalog_on_ids_and_titles() {
    // Two ports of `toItem` (the TV's and the account's): the fields both have must not drift apart
    for raw in raw_items(&json("page_home.json")).iter().chain(raw_items(&json("page_episode.json")).iter()) {
        let (a, c) = (account::to_item(raw), catalog::to_item(raw));
        assert_eq!((a.id, a.kind, a.title, a.path, a.watch_path), (c.id, c.kind, c.title, c.path, c.watch_path));
        assert_eq!((a.subtitle, a.description, a.year), (c.subtitle, c.description, c.year));
        assert_eq!((a.episode_number, a.season_number), (c.episode_number, c.season_number));
        assert_eq!(a.duration, f64::from(c.duration));
    }
}

// ---- api/schedules.rs

#[test]
fn schedules_channels_with_event_channel() {
    let channels = schedules::parse_channels(&fixture("channels.json"), Some(&fixture("event_channel.json"))).unwrap();
    assert_debug_snapshot!("schedules_channels", channels);
}

#[test]
fn schedules_programmes_per_channel() {
    let parsed = schedules::parse_schedules(&fixture("schedules.json")).unwrap();
    let sorted: BTreeMap<_, _> = parsed.into_iter().collect();
    assert_debug_snapshot!("schedules_programmes", sorted);
}

// ---- api/search.rs

#[test]
fn search_groups() {
    assert_debug_snapshot!("search_testserie", search::parse_search(&fixture("search.json")).unwrap());
}

// ---- api/playback.rs

#[test]
fn playback_encrypted_title() {
    let p = playback::to_playback(&json("videos_encrypted.json"));
    assert!(p.standard.hls_encrypted && p.spoken.hls_encrypted);
    assert_debug_snapshot!("playback_encrypted", (&p, playback::streams(&p.standard, false)));
}

#[test]
fn playback_clear_title_with_danish_subtitles() {
    let p = playback::to_playback(&json("videos_clear.json"));
    assert!(!p.standard.hls_encrypted);
    assert_debug_snapshot!("playback_clear", (&p, playback::streams(&p.standard, false)));
}

#[test]
fn playback_unencrypted_version_wins_over_encrypted_one() {
    // DR lists the PlayReady-labelled version first for some titles: the clear one of the same service is used
    let mut both = json("videos_encrypted.json").as_array().unwrap().clone();
    both.extend(json("videos_clear.json").as_array().unwrap().clone());
    let p = playback::to_playback(&Value::Array(both));
    assert!(!p.standard.hls_encrypted);
    assert!(p.standard.hls.contains("/clear/"), "{p:?}");
    assert!(p.spoken.hls_encrypted);
    assert_debug_snapshot!("playback_clear_wins", p);
}

#[test]
fn playback_master_encrypted_variants_and_audio() {
    let m = playback::parse_master(&fixture("master_encrypted.m3u8"), ENCRYPTED_MASTER);
    let audio: BTreeMap<_, _> = m.audio.iter().collect();
    let picks: Vec<_> = [360, 720, 1080, 2160].iter().map(|&h| (h, playback::pick_variant(&m.variants, h).map(|v| v.height))).collect();
    assert_debug_snapshot!("playback_master_encrypted", (&m.variants, audio, picks));
}

#[test]
fn playback_master_clear_variants() {
    let m = playback::parse_master(&fixture("master_clear.m3u8"), CLEAR_MASTER);
    assert_debug_snapshot!("playback_master_clear", (&m.variants, m.audio.iter().collect::<BTreeMap<_, _>>()));
}

#[test]
fn playback_encryption_of_media_playlists() {
    assert_debug_snapshot!(
        "playback_encryption",
        (playback::playlist_encryption(&fixture("media_encrypted.m3u8")), playback::playlist_encryption(&fixture("master_clear.m3u8")))
    );
}

// ---- hls.rs

#[test]
fn hls_master_variants_leave_out_iframe_playlists() {
    let v = hls::parse_master(&fixture("master_encrypted.m3u8"), ENCRYPTED_MASTER);
    assert_debug_snapshot!("hls_master_encrypted", (&v, hls::pick(&v, 720)));
    assert!(hls::is_master(&fixture("master_clear.m3u8")));
    assert!(!hls::is_master(&fixture("media_encrypted.m3u8")));
}

#[test]
fn hls_variant_urls_resolve_against_the_master() {
    // The clear master has bare file names, the encrypted one carries a query: both end up absolute
    for (file, base) in [("master_clear.m3u8", CLEAR_MASTER), ("master_encrypted.m3u8", ENCRYPTED_MASTER)] {
        for v in hls::parse_master(&fixture(file), base) {
            assert!(v.url.starts_with(base.rsplit_once('/').unwrap().0), "{}", v.url);
        }
    }
}

#[test]
fn hls_media_playlist_keys_and_segments() {
    let m3u8_rs::Playlist::MediaPlaylist(media) = hls::parse(&fixture("media_encrypted.m3u8")).unwrap() else { panic!("not a media playlist") };
    let segments: Vec<_> = media.segments.iter().map(|s| (s.duration, s.uri.as_str(), s.key.as_ref().map(|k| (k.method.to_string(), k.uri.clone())), s.map.as_ref().map(|m| (m.uri.clone(), m.byte_range.as_ref().map(|b| (b.length, b.offset)))))).collect();
    assert_debug_snapshot!("hls_media_encrypted", (media.target_duration, media.end_list, segments));
}

// ---- subtitles.rs

#[test]
fn subtitles_foreign_webvtt() {
    let cues = subtitles::parse_vtt(&fixture("subtitles_foreign.vtt"));
    assert_debug_snapshot!("subtitles_foreign_cues", &cues);
    let track = subtitles::SubtitleTrack::new(&cues);
    let at: Vec<_> = [0.0, 44.88, 50.0, 51.3, 52.0, 59.4, 1000.0].iter().map(|&t| (t, track.text_at(t))).collect();
    assert_debug_snapshot!("subtitles_foreign_track", at);
}

#[test]
fn subtitles_danish_webvtt() {
    assert_debug_snapshot!("subtitles_danish_cues", subtitles::parse_vtt(&fixture("subtitles_danish.vtt")));
}
