//! HLS playlists, on `m3u8-rs`: parsing (a master's variants, a media playlist's keys and segments) and the
//! relative-URL resolution (`url`). DR's live channels are HLS v3 MPEG-TS; its on-demand streams are fMP4.

use m3u8_rs::Playlist;
use url::Url;

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub url: String,
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub frame_rate: f32,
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
        })
        .collect()
}

/// The best variant up to max_height (most bandwidth among the highest), else the lowest
pub fn pick(variants: &[Variant], max_height: u32) -> Option<&Variant> {
    variants
        .iter()
        .filter(|v| v.height <= max_height)
        .max_by(|a, b| (a.height, a.bandwidth).cmp(&(b.height, b.bandwidth)))
        .or_else(|| variants.iter().min_by_key(|v| v.bandwidth))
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
