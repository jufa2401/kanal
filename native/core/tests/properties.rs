//! Property tests of the parsers that read what DR sends (and so must survive what DR may send): subtitles, ISO
//! times, URL encoding, and the JSON parsers on arbitrary JSON. The HLS proxy's own properties are in
//! `src/hlsproxy/props.rs` (they need its private functions).

use kanal_core::api::{account, catalog, http, playback, schedules, search};
use kanal_core::danish_time::{self, DAY_MS, HOUR_MS, MIN_MS};
use kanal_core::{fmp4, hls, iframes, subtitles};
use percent_encoding::percent_decode_str;
use proptest::prelude::*;
use serde_json::{Map, Number, Value};

// ---- subtitles

#[derive(Debug, Clone)]
struct GenCue {
    start_ms: u64,
    len_ms: u64,
    lines: Vec<String>,
}

fn stamp(ms: u64, comma: bool, with_hours: bool) -> String {
    let (h, m, s, f) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    let dot = if comma { ',' } else { '.' };
    if with_hours || h > 0 { format!("{h:02}:{m:02}:{s:02}{dot}{f:03}") } else { format!("{m:02}:{s:02}{dot}{f:03}") }
}

fn gen_cue() -> impl Strategy<Value = GenCue> {
    // Few distinct starts, so equal starts (file order must be kept) and overlaps are common
    let start = prop_oneof![(0u64..40).prop_map(|k| k * 500), 0u64..4_000_000];
    (start, 1u64..6_000, proptest::collection::vec("[A-Za-zæøåÆØÅ0-9 .,!?'-]{1,30}", 1..4)).prop_map(|(start_ms, len_ms, lines)| GenCue {
        start_ms,
        len_ms,
        // A line of only spaces would be dropped as blank, and the text is trimmed
        lines: lines.into_iter().map(|l| format!("x{}", l.trim())).collect(),
    })
}

/// A WebVTT file for the cues, with the variations real files have: BOM, line ends, cue ids, settings, tags
fn render(cues: &[GenCue], eol: &str, bom: bool, ids: bool, comma: bool) -> String {
    let mut t = String::new();
    if bom {
        t.push('\u{feff}');
    }
    t.push_str(&format!("WEBVTT{eol}{eol}"));
    for (i, c) in cues.iter().enumerate() {
        if ids {
            t.push_str(&format!("cue-{i}{eol}"));
        }
        let settings = if i % 3 == 0 { " align:start position:10%" } else { "" };
        t.push_str(&format!("{} --> {}{settings}{eol}", stamp(c.start_ms, comma, i % 2 == 0), stamp(c.start_ms + c.len_ms, comma, i % 2 == 1)));
        for l in &c.lines {
            t.push_str(&format!("<i>{l}</i>{eol}"));
        }
        t.push_str(eol);
    }
    t
}

fn secs(ms: u64) -> f64 {
    ms as f64 / 1000.0
}

proptest! {
    #[test]
    fn parse_vtt_never_panics_on_arbitrary_text(text in any::<String>()) {
        let cues = subtitles::parse_vtt(&text);
        let _ = subtitles::SubtitleTrack::new(&cues);
        let _ = subtitles::clean_text(&text);
    }

    /// Text made of timing lines, so the time parser sees every digit count and separator
    #[test]
    fn parse_vtt_never_panics_on_timing_shaped_text(
        lines in proptest::collection::vec(
            prop_oneof![
                "[0-9]{0,22}(:[0-9]{0,4}){0,3}([.,][0-9]{0,6})? --> [0-9]{0,22}(:[0-9]{0,4}){0,3}([.,][0-9]{0,6})?( [a-z]+:[0-9%a-z]+)*",
                "[ -~]{0,20}",
                "[&<>#x0-9a-zA-Z;]{0,20}",
                Just(String::new()),
            ],
            0..20,
        ),
        eol in prop_oneof![Just("\n"), Just("\r\n"), Just("\r")],
    ) {
        let text = format!("WEBVTT{eol}{}", lines.join(eol));
        let cues = subtitles::parse_vtt(&text);
        for c in &cues {
            prop_assert!(c.start.is_finite() && c.end.is_finite() && c.start >= 0.0 && c.end > c.start, "{c:?}");
        }
        let _ = subtitles::SubtitleTrack::new(&cues);
    }

    /// Cues come out in start order, cues of equal start in file order, none lost, times and text as written
    #[test]
    fn cue_order_is_start_order_and_stable(
        cues in proptest::collection::vec(gen_cue(), 0..25),
        eol in prop_oneof![Just("\n"), Just("\r\n"), Just("\r")],
        bom in any::<bool>(), ids in any::<bool>(), comma in any::<bool>(),
    ) {
        let parsed = subtitles::parse_vtt(&render(&cues, eol, bom, ids, comma));
        let mut expected = cues;
        expected.sort_by_key(|c| c.start_ms);
        prop_assert_eq!(parsed.len(), expected.len());
        for (p, e) in parsed.iter().zip(&expected) {
            prop_assert_eq!(p.start, secs(e.start_ms));
            prop_assert_eq!(p.end, secs(e.start_ms + e.len_ms));
            prop_assert_eq!(&p.text, &e.lines.join("\n"));
        }
        for w in parsed.windows(2) {
            prop_assert!(w[0].start <= w[1].start);
        }
    }

    /// `text_at` is "the texts of the cues visible now, in cue order", for any order of lookups (the track
    /// remembers the previous lookup)
    #[test]
    fn track_shows_the_visible_cues(
        cues in proptest::collection::vec(gen_cue(), 0..20),
        probes in proptest::collection::vec(prop_oneof![0u64..60_000, 0u64..4_100_000, 0u64..40 * 500 + 7_000], 1..60),
    ) {
        let parsed = subtitles::parse_vtt(&render(&cues, "\n", false, false, false));
        let track = subtitles::SubtitleTrack::new(&parsed);
        prop_assert_eq!(track.is_empty(), parsed.is_empty());
        for ms in probes {
            let t = secs(ms);
            let visible: Vec<&str> = parsed.iter().filter(|c| c.start <= t && t < c.end).map(|c| c.text.as_str()).collect();
            let expected = if visible.is_empty() { None } else { Some(visible.join("\n")) };
            prop_assert_eq!(track.text_at(t), expected.as_deref(), "at {}", t);
            prop_assert_eq!(track.text_at_ms(ms), expected.as_deref(), "at {} ms", ms);
        }
        prop_assert_eq!(track.text_at(f64::NAN), None);
        prop_assert_eq!(track.text_at(-1.0), None);
    }

    #[test]
    fn track_lookup_never_panics_on_odd_times(cues in proptest::collection::vec(gen_cue(), 0..10), t in any::<f64>()) {
        let track = subtitles::SubtitleTrack::new(&subtitles::parse_vtt(&render(&cues, "\n", false, false, false)));
        let _ = track.text_at(t);
    }
}

// ---- time

fn iso_shaped() -> impl Strategy<Value = String> {
    "[0-9]{4}-[0-9]{2}-[0-9]{2}(T[0-9]{2}:[0-9]{2}(:[0-9]{2}([.,][0-9]{1,12})?)?(Z|z|[+-][0-9]{2}(:?[0-9]{2})?)?)?"
}

fn rfc3339(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).unwrap().to_string()
}

proptest! {
    #[test]
    fn parse_iso_never_panics(s in any::<String>(), shaped in iso_shaped()) {
        let _ = danish_time::parse_iso(&s);
        let _ = danish_time::parse_iso(&shaped);
        let _ = danish_time::clock_from_local_iso(Some(&s));
        let _ = danish_time::clock_from_local_iso(Some(&shaped));
    }

    #[test]
    fn parse_iso_reads_what_jiff_writes(ms in -62_135_596_800_000i64..253_402_300_799_000) {
        // "2026-12-03T09:10:00.123Z", with a fraction only when there is one
        prop_assert_eq!(danish_time::parse_iso(&rfc3339(ms)), Some(ms));
    }

    #[test]
    fn parse_iso_reads_offsets(ms in 0i64..4_102_444_800_000, off_min in -14 * 60i32..=14 * 60) {
        // The same instant written in another zone: local civil time + "+hh:mm"
        let local = rfc3339(ms + i64::from(off_min) * MIN_MS);
        let sign = if off_min < 0 { '-' } else { '+' };
        let written = format!("{}{sign}{:02}:{:02}", local.trim_end_matches('Z'), off_min.abs() / 60, off_min.abs() % 60);
        prop_assert_eq!(danish_time::parse_iso(&written), Some(ms), "{}", written);
    }

    /// A fraction longer than milliseconds is cut, not rounded (up to 9 digits: jiff's limit; DR sends 7 at most)
    #[test]
    fn parse_iso_cuts_fractions_to_ms(ms in 0i64..4_102_444_800_000, extra in "[0-9]{1,6}") {
        let whole = rfc3339(ms - ms.rem_euclid(1000));
        let frac = format!("{:03}{extra}", ms.rem_euclid(1000));
        let written = format!("{}.{frac}Z", whole.trim_end_matches('Z').split('.').next().unwrap());
        prop_assert_eq!(danish_time::parse_iso(&written), Some(ms), "{}", written);
    }

    #[test]
    fn a_date_alone_is_utc_midnight(ms in 0i64..4_102_444_800_000) {
        let day = ms - ms.rem_euclid(DAY_MS);
        let date = rfc3339(day)[..10].to_string();
        prop_assert_eq!(danish_time::parse_iso(&date), Some(day));
    }

    #[test]
    fn danish_clock_helpers_never_panic(ms in any::<i64>(), now in any::<i64>()) {
        let t = danish_time::danish_time(ms);
        prop_assert!((1..=12).contains(&t.month) && (1..=31).contains(&t.day) && t.hour < 24 && t.minute < 60 && t.second < 61 && t.weekday < 7, "{t:?}");
        let _ = danish_time::danish_clock(ms);
        let _ = danish_time::danish_day_start(ms);
        let _ = danish_time::utc_date(ms);
        prop_assert!(danish_time::utc_hour(ms) < 24);
        let _ = danish_time::danish_when(ms, now);
    }

    /// The Danish wall clock of an instant, turned back into an instant, is that instant (to the minute); in the
    /// repeated autumn hour it is the first of the two
    #[test]
    fn danish_local_time_round_trips(ms in 0i64..4_102_444_800_000) {
        let t = danish_time::danish_time(ms);
        let back = danish_time::from_danish_local(t.year, t.month, t.day, t.hour, t.minute);
        prop_assert!(back <= ms && ms - back < HOUR_MS + MIN_MS, "{ms} -> {t:?} -> {back}");
        let again = danish_time::danish_time(back);
        prop_assert_eq!((again.year, again.month, again.day, again.hour, again.minute), (t.year, t.month, t.day, t.hour, t.minute));
        prop_assert_eq!(danish_time::danish_clock(ms), format!("{:02}:{:02}", t.hour, t.minute));
    }

    #[test]
    fn danish_day_start_is_midnight_within_25_hours(ms in 0i64..4_102_444_800_000) {
        let start = danish_time::danish_day_start(ms);
        let t = danish_time::danish_time(start);
        prop_assert_eq!((t.hour, t.minute, t.second), (0, 0, 0));
        prop_assert!(start <= ms && ms - start < 25 * HOUR_MS, "{start} {ms}");
        let day = danish_time::danish_time(ms);
        prop_assert_eq!((t.year, t.month, t.day), (day.year, day.month, day.day));
    }

    #[test]
    fn utc_date_and_hour_agree_with_jiff(ms in -62_135_596_800_000i64..253_402_300_799_000) {
        let r = rfc3339(ms);
        prop_assert_eq!(danish_time::utc_date(ms), r[..10].to_string());
        prop_assert_eq!(danish_time::utc_hour(ms), r[11..13].parse::<u32>().unwrap());
    }

    #[test]
    fn progress_stays_between_zero_and_one(start in -1i64 << 50..1 << 50, end in -1i64 << 50..1 << 50, now in -1i64 << 50..1 << 50) {
        let p = danish_time::progress(start, end, now);
        prop_assert!((0.0..=1.0).contains(&p), "{p}");
    }
}

// ---- URL encoding

proptest! {
    #[test]
    fn url_encode_round_trips_and_is_url_safe(s in any::<String>()) {
        let enc = http::url_encode(&s);
        // encodeURIComponent's alphabet
        prop_assert!(enc.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.!~*'()%".contains(&b)), "{enc}");
        prop_assert_eq!(percent_decode_str(&enc).decode_utf8().unwrap(), s.as_str());
    }

    #[test]
    fn form_encoding_keeps_every_field(fields in proptest::collection::vec((any::<String>(), any::<String>()), 0..5)) {
        let body = http::form_encode(&fields);
        let back: Vec<(String, String)> = body
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap();
                (percent_decode_str(k).decode_utf8().unwrap().into_owned(), percent_decode_str(v).decode_utf8().unwrap().into_owned())
            })
            .collect();
        prop_assert_eq!(back, fields);
    }

    #[test]
    fn page_and_search_urls_carry_their_argument_intact(path in any::<String>(), term in any::<String>()) {
        let page = catalog::page_url_as(&path, false);
        let q = page.split_once("path=").unwrap().1.split('&').next().unwrap();
        prop_assert_eq!(percent_decode_str(q).decode_utf8().unwrap(), path.as_str());
        let url = search::search_url(&term, "sess", false);
        let t = url.split_once("term=").unwrap().1.split('&').next().unwrap();
        prop_assert_eq!(percent_decode_str(t).decode_utf8().unwrap(), term.as_str());
    }

    #[test]
    fn hls_text_parsers_never_panic(text in any::<String>(), base in any::<String>()) {
        let _ = hls::parse(&text);
        let _ = hls::is_master(&text);
        let _ = hls::resolve(&text, &base);
        let v = hls::parse_master(&text, &base);
        let _ = hls::pick(&v, 720);
        let m = playback::parse_master(&text, &base);
        let _ = playback::pick_variant(&m.variants, 720);
        let _ = playback::playlist_encryption(&text);
    }
}

// ---- fragmented MP4 (the scrub preview's keyframes)

/// A box's size field when it is not the right one: the 32-bit number, and the 64-bit one after it
type BoxSize = Option<(u32, Option<u64>)>;

/// A box: its size field right, too small, too large or 64-bit
fn mp4_box() -> impl Strategy<Value = Vec<u8>> {
    let kind = prop_oneof![Just(*b"moof"), Just(*b"traf"), Just(*b"tfhd"), Just(*b"trun"), Just(*b"mdat"), Just(*b"avcC"), any::<[u8; 4]>()];
    let size = prop_oneof![4 => Just(None), 1 => any::<u32>().prop_map(|n| Some((n, None))), 1 => prop_oneof![any::<u64>(), Just(u64::MAX)].prop_map(|n| Some((1, Some(n))))];
    let leaf = (kind.clone(), size.clone(), proptest::collection::vec(any::<u8>(), 0..40));
    let make = |(kind, size, body): ([u8; 4], BoxSize, Vec<u8>)| {
        let (n, long) = size.unwrap_or((body.len() as u32 + 8, None));
        let mut b = n.to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(long.iter().flat_map(|l| l.to_be_bytes()));
        b.extend(body);
        b
    };
    leaf.prop_map(make).prop_recursive(3, 24, 4, move |inner| (kind.clone(), size.clone(), proptest::collection::vec(inner, 0..4).prop_map(|v| v.concat())).prop_map(make))
}

proptest! {
    #[test]
    fn mp4_parsers_never_panic(boxes in proptest::collection::vec(mp4_box(), 0..4), junk in proptest::collection::vec(any::<u8>(), 0..60)) {
        for data in [boxes.concat(), junk] {
            let _ = fmp4::first_sample(&data);
            if let Some(cfg) = fmp4::avc_config(&data) {
                let _ = fmp4::annex_b(&cfg, &data);
            }
        }
    }

    #[test]
    fn iframe_playlists_never_panic(ranges in proptest::collection::vec((any::<u64>(), proptest::option::of(any::<u64>())), 1..5), seq in any::<u64>(), at in any::<f64>()) {
        let mut text = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:{seq}\n#EXT-X-I-FRAMES-ONLY\n#EXT-X-MAP:URI=\"i.mp4\",BYTERANGE=\"800@0\"\n");
        for (n, o) in &ranges {
            text += &format!("#EXTINF:10.0,\n#EXT-X-BYTERANGE:{n}{}\nv.mp4\n", o.map(|o| format!("@{o}")).unwrap_or_default());
        }
        if let Ok(index) = iframes::parse_index(&text, "https://x/a.m3u8") {
            prop_assert!(index.at(at).is_some_and(|i| i < ranges.len()));
        }
    }
}

// ---- DR's JSON, whatever it holds

/// Keys DR's answers use (so arbitrary JSON reaches the parsers' branches) and a few it does not
const KEYS: &[&str] = &[
    "id", "type", "title", "path", "watchPath", "customId", "customFields", "ExtraDetails", "ChannelId", "images", "tile", "poster", "wallpaper",
    "logo", "square", "custom", "items", "list", "entries", "template", "paging", "next", "size", "total", "item", "season", "show", "seasons",
    "episodes", "showId", "duration", "episodeNumber", "seasonNumber", "releaseYear", "shortDescription", "description", "contextualTitle",
    "eventStartDate", "eventEndDate", "vodItemWatchPath", "hlsURL", "hlsAlternativeURL", "hlsWithSubtitlesURL", "hlsSynURL", "channelHexColour",
    "noScheduleTitle_max39char", "schedules", "channelId", "startDate", "endDate", "startTimeInDefaultTimeZone", "endTimeInDefaultTimeZone",
    "series", "movies", "playable", "url", "accessService", "format", "containerFormat", "drm", "subtitles", "link", "language", "x",
];

const WORDS: &[&str] = &[
    "channel", "event", "episode", "link", "season", "show", "ListEntry", "UserEntry", "RecommendationEntry", "StandardVideo", "SpokenSubtitles",
    "video/hls", "video/mp4", "TS", "None", "PlayReady", "DRH6", "DREPG5", "TX1", "P1", "ForeignLanguageSubtitles", "text/vtt",
    "https://x.example/a_12345", "2026-12-03T09:10:00Z", "2026-12-03T10:10:00+01:00", "/lists/1?page=1",
];

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| Value::Number(n.into())),
        any::<u64>().prop_map(|n| Value::Number(n.into())),
        any::<f64>().prop_filter_map("finite", |f| Number::from_f64(f).map(Value::Number)),
        any::<String>().prop_map(Value::String),
        proptest::sample::select(WORDS).prop_map(|s| Value::String(s.to_string())),
    ];
    leaf.prop_recursive(5, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            proptest::collection::vec((prop_oneof![4 => proptest::sample::select(KEYS), 1 => Just("y")], inner), 0..7)
                .prop_map(|kv| Value::Object(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Map<_, _>>())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn parsers_never_panic_on_arbitrary_json(v in json_value()) {
        let page = catalog::to_page(&v);
        let _ = catalog::to_item(&v);
        let _ = account::to_item(&v);
        let _ = search::to_item(&v);
        let _ = playback::to_playback(&v);
        let _ = schedules::to_channel(&v);
        let _ = schedules::to_programme(&v);
        let _ = schedules::schedules_from_json(&v);
        let _ = schedules::Channel::from_json(&v);
        let _ = schedules::Programme::from_json(&v);
        // What a page makes of it is usable
        for row in &page.rows {
            for item in &row.items {
                let _ = catalog::opens_detail(item);
                let _ = catalog::format_duration(item.duration);
            }
        }
    }

    #[test]
    fn text_parsers_never_panic_on_arbitrary_json_text(v in json_value(), junk in any::<String>()) {
        let text = v.to_string();
        let _ = catalog::parse_next(&text);
        let _ = search::parse_search(&text);
        let _ = schedules::parse_schedules(&text);
        let _ = schedules::parse_channels(&text, Some(&text));
        for t in [junk.as_str(), text.get(..text.len() / 2).unwrap_or("")] {
            let _ = catalog::parse_next(t);
            let _ = search::parse_search(t);
            let _ = schedules::parse_schedules(t);
            let _ = schedules::parse_channels(t, None);
        }
    }

    /// A schedule of programmes, written out and read back, is the same
    #[test]
    fn schedules_json_round_trips(v in json_value()) {
        let parsed = schedules::schedules_from_json(&v);
        let again = schedules::schedules_from_json(&schedules::schedules_to_json(&parsed));
        prop_assert_eq!(parsed, again);
    }
}
