//! HLS I-frame playlists (`#EXT-X-I-FRAME-STREAM-INF` in a master, `#EXT-X-I-FRAMES-ONLY` media playlists): where
//! the keyframes of a title are, for the scrub preview (`thumbs`). DR's on-demand masters list one per video
//! quality (360p to 1080p); each entry is one keyframe every ~10 s: a byte range of the variant's fMP4 file (clear
//! titles, `#EXT-X-BYTERANGE`) or an address that carries its range itself (Akamai's on-the-fly AES-128 titles,
//! `aka_br=bytes=…`, one encrypted resource per entry, IV = its media sequence number). The init section
//! (`EXT-X-MAP`, `BYTERANGE="800@0"`) holds the decoder setup; it is clear in both kinds. Pure: no I/O.

use crate::hls::{self, parse_iv, resolve, sequence_iv};
use m3u8_rs::{KeyMethod, Playlist};

/// An I-frame stream of a master
#[derive(Debug, Clone, PartialEq)]
pub struct IFrameStream {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub bandwidth: u64,
}

/// The I-frame stream for a preview `min_width` wide: the smallest at least that wide, else the widest there is
/// (DR's smallest is 640x360, ~15 KB a keyframe). Only H.264 ones (or ones that name no codec): the preview decodes
/// with OpenH264, whatever the player decodes. None: the master has none.
pub fn pick_stream(master: &str, base: &str, min_width: u32) -> Option<IFrameStream> {
    let Ok(Playlist::MasterPlaylist(m)) = hls::parse(master) else { return None };
    let mut all: Vec<IFrameStream> = m
        .variants
        .iter()
        .filter(|v| v.is_i_frame && !v.uri.is_empty())
        .filter(|v| hls::Decodes::H264_ONLY.can(v.codecs.as_deref().unwrap_or("")))
        .map(|v| IFrameStream {
            url: resolve(&v.uri, base),
            width: v.resolution.map_or(0, |r| r.width as u32),
            height: v.resolution.map_or(0, |r| r.height as u32),
            bandwidth: v.bandwidth,
        })
        .collect();
    all.sort_by_key(|s| (s.width, s.bandwidth));
    all.iter().find(|s| s.width >= min_width).or(all.last()).cloned()
}

/// An entry's AES-128 key: its address and the IV
#[derive(Debug, Clone, PartialEq)]
pub struct KeyRef {
    pub url: String,
    pub iv: [u8; 16],
}

/// One keyframe
#[derive(Debug, Clone, PartialEq)]
pub struct IFrame {
    /// Where it shows in the title (seconds)
    pub start: f64,
    pub url: String,
    /// first..=last byte, for a `Range` header
    pub range: Option<(u64, u64)>,
    pub key: Option<KeyRef>,
}

/// The keyframes of a title and the init section that sets the decoder up
#[derive(Debug, Clone, PartialEq)]
pub struct IFrameIndex {
    pub init_url: String,
    pub init_range: Option<(u64, u64)>,
    pub frames: Vec<IFrame>,
}

impl IFrameIndex {
    /// The keyframe showing at `seconds`: the last one starting at or before it (the first before the first)
    pub fn at(&self, seconds: f64) -> Option<usize> {
        if self.frames.is_empty() {
            return None;
        }
        let s = if seconds.is_finite() { seconds } else { 0.0 };
        Some(self.frames.partition_point(|f| f.start <= s).saturating_sub(1))
    }
}

fn first_last(r: &m3u8_rs::ByteRange, from: u64) -> (u64, u64) {
    let first = r.offset.unwrap_or(from);
    (first, first.saturating_add(r.length.max(1) - 1))
}

/// An I-frame media playlist (its address is `base`). Err: not one, no init section, no entries, or a key method
/// other than AES-128/NONE (DRM: no preview).
pub fn parse_index(text: &str, base: &str) -> Result<IFrameIndex, String> {
    let Ok(Playlist::MediaPlaylist(media)) = hls::parse(text) else { return Err("not a media playlist".into()) };
    if !media.i_frames_only {
        return Err("not an I-frame playlist".into());
    }
    let mut init: Option<(String, Option<(u64, u64)>)> = None;
    let mut key: Option<(String, Option<[u8; 16]>)> = None;
    let (mut start, mut seq, mut end) = (0.0f64, media.media_sequence, 0u64);
    let mut frames = Vec::with_capacity(media.segments.len());
    for seg in &media.segments {
        if let Some(map) = &seg.map {
            init = Some((resolve(&map.uri, base), map.byte_range.as_ref().map(|r| first_last(r, 0))));
        }
        // `m3u8-rs` reads METHOD=NONE without an IV as an unknown tag
        if seg.unknown_tags.iter().any(|t| t.tag == "X-KEY") {
            key = None;
        }
        if let Some(k) = &seg.key {
            key = match &k.method {
                KeyMethod::None => None,
                KeyMethod::AES128 => {
                    let uri = k.uri.as_deref().filter(|u| !u.is_empty()).ok_or("EXT-X-KEY without URI")?;
                    Some((resolve(uri, base), k.iv.as_deref().and_then(parse_iv)))
                }
                other => return Err(format!("unsupported encryption {other}")),
            };
        }
        let range = seg.byte_range.as_ref().map(|r| {
            let (first, last) = first_last(r, end);
            end = last.saturating_add(1);
            (first, last)
        });
        frames.push(IFrame {
            start,
            url: resolve(&seg.uri, base),
            range,
            key: key.as_ref().map(|(url, iv)| KeyRef { url: url.clone(), iv: iv.unwrap_or_else(|| sequence_iv(seq)) }),
        });
        start += seg.duration.max(0.0) as f64;
        seq = seq.wrapping_add(1);
    }
    let (init_url, init_range) = init.ok_or("no EXT-X-MAP")?;
    if frames.is_empty() {
        return Err("no keyframes".into());
    }
    Ok(IFrameIndex { init_url, init_range, frames })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const MASTER_CLEAR: &str = include_str!("../tests/fixtures/master_clear.m3u8");
    const MASTER_ENCRYPTED: &str = include_str!("../tests/fixtures/master_encrypted.m3u8");
    const CLEAR: &str = include_str!("../tests/fixtures/iframes_clear.m3u8");
    const ENCRYPTED: &str = include_str!("../tests/fixtures/iframes_encrypted.m3u8");
    const BASE: &str = "https://cdn-19.example.invalid/all/clear/none/a1/x/00000000001/stream_fmp4/";

    #[test]
    fn the_smallest_iframe_stream_wide_enough() {
        let base = format!("{BASE}master_manifest.m3u8");
        let s = pick_stream(MASTER_CLEAR, &base, 320).unwrap();
        assert_eq!((s.width, s.height), (640, 360));
        assert!(s.url.starts_with(BASE) && s.url.contains("_iframe.m3u8"), "{}", s.url);
        assert_eq!(pick_stream(MASTER_CLEAR, &base, 900).map(|s| s.width), Some(960));
        // Wider than any: the widest
        assert_eq!(pick_stream(MASTER_CLEAR, &base, 4000).map(|s| s.width), Some(1920));
        let e = pick_stream(MASTER_ENCRYPTED, &base, 320).unwrap();
        assert!(e.url.contains("video_500_iframe.m3u8?aka_me_session_id=TOKEN"), "{}", e.url);
        // A master without I-frame playlists, a media playlist, garbage
        assert_eq!(pick_stream("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n", &base, 320), None);
        assert_eq!(pick_stream(CLEAR, &base, 320), None);
        assert_eq!(pick_stream("nonsense", &base, 320), None);
        // HEVC/AV1 I-frame playlists are skipped: the preview decodes H.264 only
        let mixed = "#EXTM3U\n\
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=20000,CODECS=\"hvc1.2.4.L93.B0\",RESOLUTION=640x360,URI=\"hevc_i.m3u8\"\n\
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=18000,CODECS=\"av01.0.04M.08\",RESOLUTION=640x360,URI=\"av1_i.m3u8\"\n\
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=31646,CODECS=\"avc1.42C01E\",RESOLUTION=640x360,URI=\"avc_i.m3u8\"\n";
        assert!(pick_stream(mixed, &base, 320).unwrap().url.ends_with("/avc_i.m3u8"));
        assert_eq!(pick_stream(&mixed.replace("avc1.42C01E", "hvc1.1"), &base, 320), None);
    }

    #[test]
    fn clear_entries_are_byte_ranges_of_the_variant_file() {
        let url = format!("{BASE}x_video_500_iframe.m3u8");
        let ix = parse_index(CLEAR, &url).unwrap();
        assert_eq!(ix.init_url, format!("{BASE}Testserie_TEST-0001_FullHD_16x9_VideoMain_video_500.mp4"));
        assert_eq!(ix.init_range, Some((0, 799)));
        assert_eq!(ix.frames.len(), 7);
        let f = &ix.frames[1];
        assert_eq!((f.start, f.range, &f.key), (10.0, Some((565071, 565071 + 15066 - 1)), &None));
        assert_eq!(ix.frames[0].range, Some((2892, 2892 + 17525 - 1)));
        assert_eq!(ix.frames[6].start, 60.0);
    }

    #[test]
    fn encrypted_entries_carry_their_key_and_sequence_iv() {
        let ix = parse_index(ENCRYPTED, &format!("{BASE}x_iframe.m3u8")).unwrap();
        assert_eq!(ix.frames.len(), 4);
        assert_eq!(ix.init_range, Some((0, 799)));
        assert!(ix.init_url.contains("aka_me_pasthr=TOKEN"));
        let k = ix.frames[2].key.as_ref().unwrap();
        assert!(k.url.ends_with("serve.key?aka_me_session_id=TOKEN&aka_media_format_type=hls"), "{}", k.url);
        assert_eq!(k.iv, sequence_iv(2));
        // The range travels in the address
        assert_eq!(ix.frames[2].range, None);
        assert!(ix.frames[2].url.contains("aka_br=bytes=1028706-1063828"));
    }

    #[test]
    fn keyframe_at_a_time() {
        let ix = parse_index(CLEAR, BASE).unwrap();
        assert_eq!(ix.at(0.0), Some(0));
        assert_eq!(ix.at(9.99), Some(0));
        assert_eq!(ix.at(10.0), Some(1));
        assert_eq!(ix.at(55.0), Some(5));
        assert_eq!(ix.at(1e9), Some(6));
        assert_eq!(ix.at(-5.0), Some(0));
        assert_eq!(ix.at(f64::NAN), Some(0));
    }

    #[test]
    fn what_gives_no_preview() {
        let not_iframes = "#EXTM3U\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXTINF:10,\ns.mp4\n#EXT-X-ENDLIST\n";
        assert!(parse_index(not_iframes, BASE).is_err());
        let no_map = "#EXTM3U\n#EXT-X-I-FRAMES-ONLY\n#EXTINF:10,\ns.mp4\n#EXT-X-ENDLIST\n";
        assert_eq!(parse_index(no_map, BASE), Err("no EXT-X-MAP".into()));
        let drm = "#EXTM3U\n#EXT-X-I-FRAMES-ONLY\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXTINF:10,\ns.mp4\n#EXT-X-ENDLIST\n";
        assert!(parse_index(drm, BASE).unwrap_err().contains("unsupported"));
        // An explicit IV wins over the sequence; METHOD=NONE ends the key
        let iv = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-I-FRAMES-ONLY\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0x01\n#EXTINF:10,\na.mp4\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:10,\nb.mp4\n#EXT-X-ENDLIST\n";
        let ix = parse_index(iv, BASE).unwrap();
        assert_eq!(ix.frames[0].key.as_ref().unwrap().iv, parse_iv("1").unwrap());
        assert_eq!(ix.frames[1].key, None);
    }

    proptest! {
        #[test]
        fn index_lookup_is_the_last_start_at_or_before(t in -100.0f64..200.0) {
            let ix = parse_index(CLEAR, BASE).unwrap();
            let i = ix.at(t).unwrap();
            prop_assert!(i < ix.frames.len());
            prop_assert!(ix.frames[i].start <= t.max(0.0));
            if i + 1 < ix.frames.len() {
                prop_assert!(ix.frames[i + 1].start > t);
            }
        }

        #[test]
        fn byte_ranges_never_overflow(len in any::<u64>(), off in any::<u64>()) {
            let text = format!("#EXTM3U\n#EXT-X-I-FRAMES-ONLY\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXTINF:10,\n#EXT-X-BYTERANGE:{len}@{off}\ns.mp4\n#EXTINF:10,\n#EXT-X-BYTERANGE:{len}\ns.mp4\n#EXT-X-ENDLIST\n");
            let _ = parse_index(&text, BASE);
        }
    }
}
