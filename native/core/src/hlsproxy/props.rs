//! Property tests of the proxy's pure parts: the playlist rewrite, the addresses it writes (and the server reads
//! back), the byte-range decisions

use super::*;
use proptest::prelude::*;

const BASE: &str = "https://cdn.example.com/dk/encrypted/x/stream_fmp4/master_manifest.m3u8?tok=a+b";
const PORT: u16 = 4711;

// ---- addresses

proptest! {
    /// An address inside an address: whatever the upstream URL holds (`&`, `=`, `+`, `%`, `#`, non-ASCII), the
    /// proxy's query gives it back unchanged
    #[test]
    fn pct_encoding_round_trips(s in any::<String>()) {
        let enc = pct_encode(&s);
        prop_assert!(enc.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)), "{enc}");
        prop_assert_eq!(pct_decode(&enc), s);
    }

    #[test]
    fn playlist_and_segment_addresses_carry_their_upstream(upstream in any::<String>(), key in any::<String>(), seq in any::<u64>(), iv in any::<[u8; 16]>(), first in 0..u64::MAX / 2, len in 0..1u64 << 40) {
        let q = query_of(&playlist_url(PORT, &upstream));
        prop_assert_eq!(&q, &vec![("u".to_string(), upstream.clone())]);
        for iv in [Iv::Sequence(seq), Iv::Explicit(iv)] {
            let url = segment_url(PORT, &upstream, Some((&key, iv)), Some((first, first + len)));
            let q: HashMap<String, String> = query_of(&url).into_iter().collect();
            prop_assert_eq!(q.len(), 4);
            prop_assert_eq!(&q["u"], &upstream);
            prop_assert_eq!(&q["k"], &key);
            prop_assert_eq!(&q["r"], &format!("{first}-{}", first + len));
            match iv {
                Iv::Sequence(n) => prop_assert_eq!(&q["s"], &n.to_string()),
                Iv::Explicit(b) => prop_assert_eq!(parse_iv(&q["iv"]), Some(b)),
            }
        }
        let clear = segment_url(PORT, &upstream, None, None);
        prop_assert_eq!(query_of(&clear), vec![("u".to_string(), upstream)]);
    }

    #[test]
    fn extension_is_short_alphanumeric_lowercase(url in any::<String>()) {
        let e = extension(&url);
        prop_assert!(!e.is_empty() && e.len() <= 5 && e.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()), "{e}");
    }

    #[test]
    fn iv_attribute_parses_what_it_prints(iv in any::<[u8; 16]>(), cut in 0usize..16) {
        prop_assert_eq!(parse_iv(&format!("0x{}", hex(&iv))), Some(iv));
        prop_assert_eq!(parse_iv(&format!("0X{}", hex(&iv).to_uppercase())), Some(iv));
        // Leading zero bytes may be left out: a short IV is a number
        let short = hex(&iv[cut..]);
        let mut padded = [0u8; 16];
        padded[cut..].copy_from_slice(&iv[cut..]);
        prop_assert_eq!(parse_iv(&short), Some(padded));
    }

    #[test]
    fn parse_iv_never_panics(s in any::<String>()) {
        let _ = parse_iv(&s);
    }
}

// ---- ranges

/// The slice a `Span` hands the response, as `serve` cuts it
fn cut(span: &Span, len: usize) -> Option<std::ops::Range<usize>> {
    match span {
        Span::Part(a, b) => Some(*a..*b + 1).filter(|r| r.end <= len),
        _ => None,
    }
}

proptest! {
    /// Any header text at all: never a panic, and a part always lies inside the body
    #[test]
    fn range_header_never_panics_and_stays_inside(h in any::<String>(), len in 0usize..1 << 20) {
        if let Span::Part(a, b) = parse_range(Some(&h), len) {
            prop_assert!(a <= b && b < len, "{a}-{b} of {len}");
        }
    }

    /// The same for headers shaped like a range, so the parser's branches are reached
    #[test]
    fn range_shaped_header_stays_inside(h in "bytes=[0-9]{0,22}-[0-9]{0,22}", len in 0usize..1 << 20) {
        match parse_range(Some(&h), len) {
            Span::Part(a, b) => prop_assert!(a <= b && b < len, "{a}-{b} of {len}"),
            Span::Whole | Span::Unsatisfiable => {}
        }
    }

    #[test]
    fn first_last_range_is_206_clamped_or_416(first in 0usize..5000, last in 0usize..5000, len in 0usize..4000) {
        let span = parse_range(Some(&format!("bytes={first}-{last}")), len);
        if first >= len || last < first {
            prop_assert_eq!(span, Span::Unsatisfiable);
        } else {
            let end = last.min(len - 1);
            prop_assert_eq!(&span, &Span::Part(first, end));
            prop_assert_eq!(cut(&span, len).map(|r| r.len()), Some(end - first + 1));
        }
    }

    #[test]
    fn open_ended_range_runs_to_the_end(first in 0usize..5000, len in 0usize..4000) {
        let span = parse_range(Some(&format!("bytes={first}-")), len);
        if first >= len {
            prop_assert_eq!(span, Span::Unsatisfiable);
        } else {
            prop_assert_eq!(span, Span::Part(first, len - 1));
        }
    }

    #[test]
    fn suffix_range_is_the_last_n_bytes(n in 0usize..5000, len in 0usize..4000) {
        let span = parse_range(Some(&format!("bytes=-{n}")), len);
        if n == 0 || len == 0 {
            prop_assert_eq!(span, Span::Unsatisfiable);
        } else {
            prop_assert_eq!(&span, &Span::Part(len.saturating_sub(n), len - 1));
            prop_assert_eq!(cut(&span, len).map(|r| r.len()), Some(n.min(len)));
        }
    }

    #[test]
    fn several_ranges_or_other_units_are_served_whole(a in 0usize..100, b in 0usize..100, c in 0usize..100, d in 0usize..100, len in 1usize..200) {
        prop_assert_eq!(parse_range(Some(&format!("bytes={a}-{b},{c}-{d}")), len), Span::Whole);
        prop_assert_eq!(parse_range(Some(&format!("items={a}-{b}")), len), Span::Whole);
        prop_assert_eq!(parse_range(None, len), Span::Whole);
    }

    /// Reading a body in the pieces `parse_range` hands out gives the body back
    #[test]
    fn consecutive_ranges_reassemble_the_body(body in proptest::collection::vec(any::<u8>(), 1..300), step in 1usize..64) {
        let len = body.len();
        let mut got = Vec::new();
        let mut at = 0;
        while at < len {
            let span = parse_range(Some(&format!("bytes={at}-{}", at + step - 1)), len);
            let r = cut(&span, len).expect("a satisfiable range");
            prop_assert_eq!(r.start, at);
            got.extend_from_slice(&body[r.clone()]);
            at = r.end;
        }
        prop_assert_eq!(got, body);
    }
}

// ---- media playlists

/// A URI as an upstream playlist might write it: relative, absolute, with a query, with escapes and plus signs
fn uri() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-zA-Z0-9_~.+%=&?:@;,-]{1,24}",
        "[a-z0-9_-]{1,8}/[a-zA-Z0-9_.+-]{1,12}\\.(mp4|m4s|ts|aac)(\\?[a-z_]{1,6}=[A-Za-z0-9%+]{1,12}(&[a-z_]{1,6}=[A-Za-z0-9%+]{1,12})?)?",
        "(\\.\\./){1,2}[a-z0-9_-]{1,8}/[a-z0-9_.-]{1,12}\\.mp4",
        "https?://[a-z]{1,8}\\.example\\.org/[a-z0-9/_-]{1,12}\\.(mp4|ts)(\\?s=[A-Za-z0-9%+]{1,10})?",
        "/[a-z0-9/_-]{1,12}\\.(mp4|ts)",
    ]
    .prop_filter("not a tag; m3u8-rs takes a leading comma of a URI line for the end of EXTINF", |u| !u.starts_with(['#', ',']) && u.bytes().any(|b| b.is_ascii_alphanumeric()))
}

#[derive(Debug, Clone)]
enum KeyTag {
    None,
    Aes { uri: String, iv: Option<String> },
}

#[derive(Debug, Clone)]
struct Range {
    length: u64,
    offset: Option<u64>,
}

#[derive(Debug, Clone)]
struct Seg {
    uri: String,
    key: Option<KeyTag>,
    map: Option<(String, Option<Range>)>,
    /// MAP before KEY in the text (DR's order)
    map_first: bool,
    range: Option<Range>,
}

fn range(max: u64) -> impl Strategy<Value = Range> {
    (1..=max, proptest::option::of(0..=max)).prop_map(|(length, offset)| Range { length, offset })
}

fn key_tag() -> impl Strategy<Value = KeyTag> {
    prop_oneof![
        1 => Just(KeyTag::None),
        4 => (uri(), proptest::option::of("(0[xX])?[0-9a-fA-F]{1,32}")).prop_map(|(uri, iv)| KeyTag::Aes { uri, iv: iv.map(|iv| if iv.starts_with('0') && iv[1..].starts_with(['x', 'X']) { iv } else { format!("0x{iv}") }) }),
    ]
}

fn seg(max_range: u64) -> impl Strategy<Value = Seg> {
    (uri(), proptest::option::weighted(0.3, key_tag()), proptest::option::weighted(0.25, (uri(), proptest::option::of(range(max_range)))), any::<bool>(), proptest::option::weighted(0.4, range(max_range)))
        .prop_map(|(uri, key, map, map_first, range)| Seg { uri, key, map, map_first, range })
}

/// (media sequence, segments, ENDLIST present)
fn playlist(max_range: u64) -> impl Strategy<Value = (u64, Vec<Seg>, bool)> {
    (prop_oneof![Just(0u64), 0..1u64 << 40], proptest::collection::vec(seg(max_range), 1..12), any::<bool>())
}

fn render(seq: u64, segs: &[Seg], end: bool) -> String {
    let mut t = format!("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:{seq}\n");
    for s in segs {
        let key = s.key.as_ref().map(|k| match k {
            KeyTag::None => "#EXT-X-KEY:METHOD=NONE\n".to_string(),
            KeyTag::Aes { uri, iv } => format!("#EXT-X-KEY:METHOD=AES-128,URI=\"{uri}\"{}\n", iv.as_ref().map(|iv| format!(",IV={iv}")).unwrap_or_default()),
        });
        let map = s.map.as_ref().map(|(uri, r)| {
            format!("#EXT-X-MAP:URI=\"{uri}\"{}\n", r.as_ref().map(|r| format!(",BYTERANGE=\"{}{}\"", r.length, r.offset.map(|o| format!("@{o}")).unwrap_or_default())).unwrap_or_default())
        });
        let (a, b) = if s.map_first { (map, key) } else { (key, map) };
        t.push_str(&a.unwrap_or_default());
        t.push_str(&b.unwrap_or_default());
        if let Some(r) = &s.range {
            t.push_str(&format!("#EXT-X-BYTERANGE:{}{}\n", r.length, r.offset.map(|o| format!("@{o}")).unwrap_or_default()));
        }
        t.push_str(&format!("#EXTINF:10.000000,\n{}\n", s.uri));
    }
    if end {
        t.push_str("#EXT-X-ENDLIST\n");
    }
    t
}

fn media_of(text: &str) -> m3u8_rs::MediaPlaylist {
    match hls::parse(text) {
        Ok(Playlist::MediaPlaylist(m)) => m,
        other => panic!("not a media playlist ({other:?}):\n{text}"),
    }
}

fn query(uri: &str) -> HashMap<String, String> {
    query_of(uri).into_iter().collect()
}

/// Where `uri` of a rewritten playlist points: the local proxy's `/s.<ext>` (segments) or `/p.m3u8` address
fn is_proxy_address(uri: &str, kind: char) -> bool {
    uri.starts_with(&format!("http://127.0.0.1:{PORT}/{kind}."))
}

fn checked(seq: u64, segs: &[Seg], end: bool) -> Result<(), TestCaseError> {
    let text = render(seq, segs, end);
    let before = media_of(&text);
    prop_assert_eq!(before.segments.len(), segs.len(), "m3u8-rs misreads the generated playlist:\n{}", text);
    let out = rewrite_media(&text, BASE, PORT).map_err(|e| TestCaseError::fail(format!("{e}\n{text}")))?;
    let after = media_of(&out);

    // The same segments in the same order, no key or byte range left
    prop_assert_eq!(after.segments.len(), segs.len());
    prop_assert_eq!(after.media_sequence, seq);
    prop_assert_eq!(after.end_list, end);
    prop_assert!(!out.contains("EXT-X-KEY"), "{out}");
    prop_assert!(!out.contains("EXT-X-BYTERANGE"), "{out}");
    prop_assert_eq!(before.segments.len(), after.segments.len());

    // The key in force and the byte-range cursor, tracked as the playlist is read
    let mut key: Option<(String, Option<[u8; 16]>)> = None;
    let mut end_of_range = 0u64;
    for (i, (s, got)) in segs.iter().zip(&after.segments).enumerate() {
        prop_assert!(got.key.is_none() && got.byte_range.is_none(), "segment {i}: {got:?}");
        prop_assert_eq!(got.duration, before.segments[i].duration);

        let new_key = s.key.as_ref().map(|k| match k {
            KeyTag::None => None,
            KeyTag::Aes { uri, iv } => Some((resolve(uri, BASE), iv.as_deref().and_then(parse_iv))),
        });
        // An init section is encrypted by a key that comes before it in the text only
        let key_at_map = if s.map_first { key.clone() } else { new_key.clone().unwrap_or_else(|| key.clone()) };
        if let Some(k) = new_key {
            key = k;
        }

        if let Some((map_uri, map_range)) = &s.map {
            let m = got.map.as_ref().ok_or_else(|| TestCaseError::fail(format!("segment {i} lost its MAP:\n{out}")))?;
            prop_assert!(is_proxy_address(&m.uri, 's'), "{}", m.uri);
            prop_assert!(m.byte_range.is_none());
            let q = query(&m.uri);
            prop_assert_eq!(&q["u"], &resolve(map_uri, BASE));
            match key_at_map.as_ref().and_then(|(url, iv)| iv.map(|iv| (url, iv))) {
                Some((url, iv)) => {
                    prop_assert_eq!(&q["k"], url);
                    prop_assert_eq!(parse_iv(&q["iv"]), Some(iv));
                }
                None => prop_assert!(!q.contains_key("k") && !q.contains_key("iv"), "clear init section with a key: {}", m.uri),
            }
            match map_range {
                Some(r) => prop_assert_eq!(&q["r"], &format!("{}-{}", r.offset.unwrap_or(0), r.offset.unwrap_or(0) + r.length - 1)),
                None => prop_assert!(!q.contains_key("r")),
            }
        } else {
            prop_assert!(got.map.is_none());
        }

        prop_assert!(is_proxy_address(&got.uri, 's'), "{}", got.uri);
        let q = query(&got.uri);
        prop_assert_eq!(&q["u"], &resolve(&s.uri, BASE), "segment {}", i);
        match &key {
            Some((url, iv)) => {
                prop_assert_eq!(&q["k"], url);
                match iv {
                    Some(iv) => prop_assert_eq!(parse_iv(&q["iv"]), Some(*iv)),
                    None => prop_assert_eq!(&q["s"], &(seq + i as u64).to_string()),
                }
            }
            None => prop_assert!(!q.contains_key("k") && !q.contains_key("iv") && !q.contains_key("s"), "{}", got.uri),
        }
        match &s.range {
            Some(r) => {
                let first = r.offset.unwrap_or(end_of_range);
                end_of_range = first + r.length;
                prop_assert_eq!(&q["r"], &format!("{first}-{}", end_of_range - 1));
            }
            None => prop_assert!(!q.contains_key("r")),
        }
        // The path ends in the upstream's extension
        let ext = extension(&resolve(&s.uri, BASE));
        prop_assert!(got.uri.starts_with(&format!("http://127.0.0.1:{PORT}/s.{ext}?u=")), "{}", got.uri);
    }
    Ok(())
}

proptest! {
    #[test]
    fn rewritten_media_playlist_keeps_segments_and_drops_keys((seq, segs, end) in playlist(1 << 32)) {
        checked(seq, &segs, end)?;
    }

    /// The rewrite is a fixed point: a rewritten playlist (no keys, no ranges) goes through again, now pointing at
    /// the proxy's proxy addresses; its segments stay the same count
    #[test]
    fn rewrite_twice_keeps_the_segment_count((seq, segs, end) in playlist(1 << 20)) {
        let once = rewrite_media(&render(seq, &segs, end), BASE, PORT).unwrap();
        let twice = rewrite_media(&once, BASE, PORT).unwrap();
        prop_assert_eq!(media_of(&twice).segments.len(), segs.len());
    }

    /// Byte ranges and media sequence as far as a u64 goes (a hostile or broken upstream): an Err or a playlist, never a panic
    #[test]
    fn huge_numbers_do_not_panic(first in any::<u64>(), len in any::<u64>(), second in any::<u64>(), seq in prop_oneof![any::<u64>(), u64::MAX - 3..=u64::MAX]) {
        let text = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:{seq}\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\n#EXT-X-MAP:URI=\"i.mp4\",BYTERANGE=\"{len}@{first}\"\n#EXT-X-BYTERANGE:{len}@{first}\n#EXTINF:10,\na.mp4\n#EXT-X-BYTERANGE:{second}\n#EXTINF:10,\na.mp4\n"
        );
        let _ = rewrite_media(&text, BASE, PORT);
    }

    /// Anything that is not a media playlist is an Err or a rewrite, never a panic
    #[test]
    fn arbitrary_text_does_not_panic(text in any::<String>()) {
        let _ = rewrite_media(&text, BASE, PORT);
        let _ = rewrite_master(&text, BASE, PORT);
    }
}

// ---- master playlists

proptest! {
    #[test]
    fn rewritten_master_points_variants_and_renditions_at_the_proxy(
        variants in proptest::collection::vec((uri(), 1u32..20_000_000, 144u32..2160, any::<bool>()), 1..6),
        audio in proptest::collection::vec(uri(), 0..3),
        subs in proptest::collection::vec(uri(), 0..2),
    ) {
        let mut variants = variants;
        // m3u8-rs reads a playlist without a plain variant as a media playlist
        variants[0].3 = false;
        let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n");
        for (i, u) in audio.iter().enumerate() {
            text.push_str(&format!("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a{i}\",NAME=\"n{i}\",DEFAULT=YES,URI=\"{u}\"\n"));
        }
        for (i, u) in subs.iter().enumerate() {
            text.push_str(&format!("#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s{i}\",NAME=\"t{i}\",URI=\"{u}\"\n"));
        }
        for (u, bw, h, iframe) in &variants {
            if *iframe {
                text.push_str(&format!("#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH={bw},RESOLUTION={}x{h},URI=\"{u}\"\n", h * 16 / 9));
            } else {
                text.push_str(&format!("#EXT-X-STREAM-INF:BANDWIDTH={bw},RESOLUTION={}x{h}\n{u}\n", h * 16 / 9));
            }
        }
        // Only the non-I-frame variants count
        let plain: Vec<_> = variants.iter().filter(|v| !v.3).collect();
        let out = rewrite_master(&text, BASE, PORT).map_err(|e| TestCaseError::fail(format!("{e}\n{text}")))?;
        let Ok(Playlist::MasterPlaylist(m)) = hls::parse(&out) else { return Err(TestCaseError::fail(format!("not a master:\n{out}"))) };
        prop_assert_eq!(m.variants.len(), plain.len());
        for (got, (u, bw, h, _)) in m.variants.iter().zip(&plain) {
            prop_assert!(is_proxy_address(&got.uri, 'p'), "{}", got.uri);
            prop_assert_eq!(&query(&got.uri)["u"], &resolve(u, BASE));
            prop_assert_eq!(got.bandwidth, u64::from(*bw));
            prop_assert_eq!(got.resolution.map(|r| r.height), Some(u64::from(*h)));
        }
        for alt in &m.alternatives {
            let uri = alt.uri.as_deref().unwrap();
            match alt.media_type {
                AlternativeMediaType::Audio => {
                    prop_assert!(is_proxy_address(uri, 'p'), "{uri}");
                    let i: usize = alt.group_id[1..].parse().unwrap();
                    prop_assert_eq!(&query(uri)["u"], &resolve(&audio[i], BASE));
                }
                _ => {
                    // Subtitles keep their absolute upstream address (the app draws them itself)
                    let i: usize = alt.group_id[1..].parse().unwrap();
                    prop_assert_eq!(uri, resolve(&subs[i], BASE));
                }
            }
        }
        prop_assert!(!out.contains("I-FRAME"), "{out}");
    }
}
