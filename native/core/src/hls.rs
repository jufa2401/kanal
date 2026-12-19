//! HLS playlists, on `m3u8-rs`: parsing (a master's variants, a media playlist's keys and segments) and the
//! relative-URL resolution (`url`). DR's live channels are HLS v3 MPEG-TS; its on-demand streams are fMP4.

use std::sync::atomic::{AtomicU8, Ordering};

use m3u8_rs::Playlist;
use url::Url;

/// A variant's video codec, from its CODECS attribute (RFC 6381 names). DR serves H.264 (`avc1`) only today; HEVC and
/// AV1 are taken when a master offers them and this device decodes them (`Decodes`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    /// Another video codec (VP9, MPEG-4 part 2, …): not played
    Other,
}

impl Codec {
    /// The video codec a CODECS list names; None when it names none (no CODECS, or audio and text only)
    pub fn of(codecs: &str) -> Option<Codec> {
        codecs.split(',').find_map(|c| {
            let fourcc = c.trim().split('.').next().unwrap_or("").to_ascii_lowercase();
            match fourcc.as_str() {
                "avc1" | "avc3" => Some(Codec::H264),
                // Dolby Vision's dvh1/dvhe are HEVC with its metadata (the base layer plays as HEVC)
                "hvc1" | "hev1" | "dvh1" | "dvhe" => Some(Codec::Hevc),
                "av01" | "dav1" => Some(Codec::Av1),
                "vp09" | "vp08" | "mp4v" | "dva1" | "dvav" => Some(Codec::Other),
                _ => None,
            }
        })
    }

    /// Picture per bit: at the same height the more efficient codec needs less bandwidth (fewer stalls)
    fn efficiency(self) -> u8 {
        match self {
            Codec::Av1 => 3,
            Codec::Hevc => 2,
            Codec::H264 | Codec::Other => 1,
        }
    }
}

/// The video codecs this device decodes besides H.264 (which every player of Kanal decodes)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decodes {
    pub hevc: bool,
    pub av1: bool,
}

impl Decodes {
    pub const H264_ONLY: Decodes = Decodes { hevc: false, av1: false };
    pub const ALL: Decodes = Decodes { hevc: true, av1: true };

    /// Whether a variant with this CODECS plays here. A list that names no video codec counts as H.264
    pub fn can(self, codecs: &str) -> bool {
        match Codec::of(codecs) {
            None | Some(Codec::H264) => true,
            Some(Codec::Hevc) => self.hevc,
            Some(Codec::Av1) => self.av1,
            Some(Codec::Other) => false,
        }
    }

    fn bits(self) -> u8 {
        u8::from(self.hevc) | u8::from(self.av1) << 1
    }

    fn from_bits(b: u8) -> Decodes {
        Decodes { hevc: b & 1 != 0, av1: b & 2 != 0 }
    }
}

/// What this device decodes (`set_decodes` at start; H.264 only until then)
static DECODES: AtomicU8 = AtomicU8::new(0);

/// Says once at start which codecs the app's player decodes (the TV's media server, the desktop's decoders)
pub fn set_decodes(d: Decodes) {
    DECODES.store(d.bits(), Ordering::Relaxed);
}

pub fn decodes() -> Decodes {
    Decodes::from_bits(DECODES.load(Ordering::Relaxed))
}

/// How a variant ranks among those of one height: the more efficient codec, then the most bandwidth
pub fn rank_key(height: u32, codecs: &str, bandwidth: u64) -> (u32, u8, u64) {
    (height, Codec::of(codecs).map_or(1, Codec::efficiency), bandwidth)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub url: String,
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub frame_rate: f32,
    /// The CODECS attribute ('' = not said)
    pub codecs: String,
}

/// A playlist, master or media. `m3u8-rs` insists on `#EXTM3U` as the first line; the players of DR's streams do
/// not, so it is put in front when it is missing. Err: not a playlist `m3u8-rs` can read
pub fn parse(text: &str) -> Result<Playlist, String> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let owned;
    let text = if text.starts_with("#EXTM3U") {
        text
    } else {
        owned = format!("#EXTM3U\n{text}");
        &owned
    };
    m3u8_rs::parse_playlist_res(text.as_bytes()).map_err(|_| "not a playlist".to_string())
}

/// Whether the text is a master playlist (variants and renditions) rather than a media playlist
pub fn is_master(text: &str) -> bool {
    matches!(parse(text), Ok(Playlist::MasterPlaylist(_)))
}

/// url against the playlist it is in (RFC 3986: `../` and `./` segments removed, a query kept as it is); a url
/// that cannot be joined (no usable base) stays as it was
pub fn resolve(url: &str, base: &str) -> String {
    Url::parse(base).and_then(|b| b.join(url)).map_or_else(|_| url.to_string(), String::from)
}

/// The IV of an AES-128 segment without an IV attribute: its media sequence number, 16 bytes big-endian
pub fn sequence_iv(seq: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..].copy_from_slice(&seq.to_be_bytes());
    iv
}

/// An IV attribute: `0x` and up to 32 hex digits (a short one is a number: zeros in front)
pub fn parse_iv(text: &str) -> Option<[u8; 16]> {
    let digits = text.trim().trim_start_matches("0x").trim_start_matches("0X");
    if digits.is_empty() || digits.len() > 32 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let padded = format!("{digits:0>32}");
    let mut iv = [0u8; 16];
    for (i, b) in iv.iter_mut().enumerate() {
        *b = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(iv)
}

/// The variants of a master playlist (I-frame playlists left out), their urls against `base`
pub fn parse_master(text: &str, base: &str) -> Vec<Variant> {
    let Ok(Playlist::MasterPlaylist(master)) = parse(text) else { return Vec::new() };
    master
        .variants
        .iter()
        .filter(|v| !v.is_i_frame)
        .map(|v| Variant {
            url: resolve(&v.uri, base),
            bandwidth: v.bandwidth,
            width: v.resolution.map_or(0, |r| r.width as u32),
            height: v.resolution.map_or(0, |r| r.height as u32),
            frame_rate: v.frame_rate.unwrap_or(0.0) as f32,
            codecs: v.codecs.clone().unwrap_or_default(),
        })
        .collect()
}

/// The best variant up to max_height that this device decodes (`decodes`): the highest, of those the most efficient
/// codec, of those the most bandwidth; else the lowest. When it decodes none of them, all count (the player says no)
pub fn pick(variants: &[Variant], max_height: u32) -> Option<&Variant> {
    pick_for(variants, max_height, decodes())
}

pub fn pick_for(variants: &[Variant], max_height: u32, can: Decodes) -> Option<&Variant> {
    let any = variants.iter().any(|v| can.can(&v.codecs));
    let pool = || variants.iter().filter(move |v| !any || can.can(&v.codecs));
    pool()
        .filter(|v| v.height <= max_height)
        .max_by_key(|v| rank_key(v.height, &v.codecs, v.bandwidth))
        .or_else(|| pool().min_by_key(|v| v.bandwidth))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:3\n\
#EXT-X-STREAM-INF:BANDWIDTH=767784,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=640x360,FRAME-RATE=25.000\n1.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=6050368,CODECS=\"avc1.640029,mp4a.40.2\",RESOLUTION=1280x720,FRAME-RATE=50.000\n5.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=8604736,CODECS=\"avc1.64002a,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=50.000\n6.m3u8\n";

    #[test]
    fn master_variants_and_pick() {
        let v = parse_master(MASTER, "https://x.net/hls/live/1/dr1/master.m3u8?t=1");
        assert_eq!(v.len(), 3);
        assert_eq!(v[2].url, "https://x.net/hls/live/1/dr1/6.m3u8");
        assert_eq!((v[2].width, v[2].height, v[2].frame_rate), (1920, 1080, 50.0));
        assert_eq!(pick(&v, 1080).unwrap().height, 1080);
        assert_eq!(pick(&v, 720).unwrap().bandwidth, 6050368);
        assert_eq!(pick(&v, 100).unwrap().height, 360);
    }

    const MIXED: &str = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=8604736,CODECS=\"avc1.64002a,mp4a.40.2\",RESOLUTION=1920x1080\nh264.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=5200000,CODECS=\"hvc1.2.4.L123.B0,mp4a.40.2\",RESOLUTION=1920x1080\nhevc.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=4100000,CODECS=\"av01.0.08M.08,mp4a.40.2\",RESOLUTION=1920x1080\nav1.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"hvc1.2.4.L150.B0,mp4a.40.2\",RESOLUTION=3840x2160\nuhd.m3u8\n";

    #[test]
    fn codecs_are_told_apart_by_their_video_entry() {
        assert_eq!(Codec::of("avc1.640029,mp4a.40.2"), Some(Codec::H264));
        assert_eq!(Codec::of("mp4a.40.2, hev1.1.6.L93.B0"), Some(Codec::Hevc));
        assert_eq!(Codec::of("dvh1.05.06,ec-3"), Some(Codec::Hevc));
        assert_eq!(Codec::of("AV01.0.08M.08"), Some(Codec::Av1));
        assert_eq!(Codec::of("vp09.00.10.08"), Some(Codec::Other));
        assert_eq!(Codec::of("mp4a.40.2"), None);
        assert_eq!(Codec::of(""), None);
        assert!(Decodes::H264_ONLY.can("") && Decodes::H264_ONLY.can("mp4a.40.2") && !Decodes::H264_ONLY.can("hvc1.1"));
        assert!(Decodes::ALL.can("av01.0.08M.08") && !Decodes::ALL.can("vp09.00.10.08"));
    }

    #[test]
    fn the_most_efficient_codec_it_decodes_wins_at_a_height() {
        let v = parse_master(MIXED, "https://x.net/m.m3u8");
        assert_eq!(v[1].codecs, "hvc1.2.4.L123.B0,mp4a.40.2");
        let url = |d, h| pick_for(&v, h, d).unwrap().url.rsplit('/').next().unwrap().to_string();
        assert_eq!(url(Decodes::ALL, 1080), "av1.m3u8");
        assert_eq!(url(Decodes { hevc: true, av1: false }, 1080), "hevc.m3u8");
        assert_eq!(url(Decodes::H264_ONLY, 1080), "h264.m3u8");
        assert_eq!(url(Decodes::ALL, 2160), "uhd.m3u8");
        // UHD is HEVC only: an H.264 device stays at 1080p, also when it wishes for more
        assert_eq!(url(Decodes::H264_ONLY, 2160), "h264.m3u8");
        // Below every height: the lowest it decodes
        assert_eq!(url(Decodes::H264_ONLY, 100), "h264.m3u8");
        assert_eq!(url(Decodes::ALL, 100), "av1.m3u8");
    }

    #[test]
    fn a_master_it_decodes_nothing_of_still_gives_a_variant() {
        let v = parse_master("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"vp09.00.10.08\",RESOLUTION=640x360\nvp9.m3u8\n", "https://x.net/m.m3u8");
        assert!(pick_for(&v, 1080, Decodes::ALL).is_some());
    }

    #[test]
    fn decodes_is_h264_until_the_app_says_more() {
        // `set_decodes` is process-wide, so the tests here pass a Decodes; this checks how it is stored
        assert_eq!(Decodes::from_bits(Decodes::ALL.bits()), Decodes::ALL);
        assert_eq!(Decodes::from_bits(Decodes { hevc: true, av1: false }.bits()), Decodes { hevc: true, av1: false });
        assert_eq!(Decodes::from_bits(0), Decodes::H264_ONLY);
    }

    #[test]
    fn playlists_without_extm3u_and_the_master_check() {
        assert!(is_master(MASTER));
        assert!(!is_master("#EXT-X-TARGETDURATION:7\n#EXTINF:6,\na.ts\n"));
        assert!(parse("#EXT-X-TARGETDURATION:7\n#EXTINF:6,\na.ts\n").is_ok());
        assert!(parse("\u{feff}#EXTM3U\r\n#EXTINF:6,\r\na.ts\r\n").is_ok());
        assert!(parse_master("<html>no</html>", "https://x.net/m.m3u8").is_empty());
    }

    #[test]
    fn i_frame_playlists_are_not_variants() {
        let text = "#EXTM3U\n#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=31646,RESOLUTION=640x360,URI=\"i.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=717986,RESOLUTION=640x360\nv.m3u8\n";
        let v = parse_master(text, "https://x.net/a/m.m3u8");
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].url.as_str(), v[0].height, v[0].frame_rate), ("https://x.net/a/v.m3u8", 360, 0.0));
    }

    #[test]
    fn resolve_absolute_path() {
        assert_eq!(resolve("/b/c.ts", "https://h.net/a/x.m3u8"), "https://h.net/b/c.ts");
    }

    #[test]
    fn resolving_removes_dot_segments_and_keeps_queries_exact() {
        let base = "https://h.net/a/b/m.m3u8?x=1";
        assert_eq!(resolve("../sub/p.m3u8?q=../x", base), "https://h.net/a/sub/p.m3u8?q=../x");
        assert_eq!(resolve("./c/../d.mp4", base), "https://h.net/a/b/d.mp4");
        assert_eq!(resolve("../../../../x.mp4", base), "https://h.net/x.mp4");
        assert_eq!(resolve("https://o.net/p/../q.mp4", base), "https://o.net/q.mp4");
        assert_eq!(resolve("s.mp4", base), "https://h.net/a/b/s.mp4");
        assert_eq!(resolve("..", base), "https://h.net/a/");
        // DR's session tokens: a literal plus, %2f and = survive byte for byte
        assert_eq!(
            resolve("v.m3u8?aka_me_session_id=AA%2fB+C&aka_br=bytes=1-2", base),
            "https://h.net/a/b/v.m3u8?aka_me_session_id=AA%2fB+C&aka_br=bytes=1-2"
        );
        assert_eq!(resolve("a.ts", "not a url"), "a.ts");
    }
}
