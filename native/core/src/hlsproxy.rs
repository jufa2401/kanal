//! A local decrypting HLS proxy. DR's `drm: PlayReady` versions are plain HLS AES-128 (fMP4, separate audio
//! renditions), and the TV's media server answers those with "AV Type Not Founded" (error 203). The media server is
//! given `http://127.0.0.1:PORT/p.m3u8?u=<master>` instead; this module serves
//!
//! - `/p.<ext>?u=<upstream playlist>`: the playlist with every URI made absolute and pointed back here (variants,
//!   `EXT-X-MEDIA` renditions, `EXT-X-MAP`, segments); `EXT-X-KEY` lines are dropped, the key URL and IV travel in
//!   each segment's address; `EXT-X-BYTERANGE` is dropped too (below); subtitle renditions keep their absolute
//!   upstream address (the app draws subtitles itself); I-frame playlists and session keys are dropped
//! - `/s.<ext>?u=<upstream>&k=<key url>&iv=<32 hex>|s=<media sequence>&r=<first>-<last>`: one segment, fetched
//!   (with a `Range` when `r` is there), decrypted (AES-128-CBC, PKCS7) and served whole with its true length;
//!   `Range` requests of the media server are answered from the decrypted body
//!
//! The path ends in the upstream file's extension (the media server names HLS by `.m3u8`, `media.rs`). Segments are
//! decrypted one at a time (a segment is at most ~11 MB at 1080p), the last few stay cached (`CACHE_BYTES`) for
//! the repeat requests of a player that reads a segment in pieces. Rules as `src/player/vod-engine.ts`: IV = the
//! key line's IV or the segment's media sequence number (16 bytes, big-endian); an init section (`EXT-X-MAP`) is
//! encrypted only when an `EXT-X-KEY` with an IV comes before it (DR's comes after: the init is clear).
//! An encrypted byte-range segment is its own resource (the padding makes its length differ), so its range goes
//! to the upstream and the tag goes away; the same for the init section's `BYTERANGE`.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Cursor};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use m3u8_rs::{AlternativeMediaType, KeyMethod, Playlist};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

use crate::hls::{self, parse_iv, resolve, sequence_iv};

/// Decrypted bytes kept for repeat requests (a segment is at most ~11 MB)
const CACHE_BYTES: usize = 20 * 1024 * 1024;
const CACHE_ENTRIES: usize = 4;
/// The biggest body fetched from upstream (an HLS segment is a few MB; this only stops a runaway)
const MAX_BODY: u64 = 64 * 1024 * 1024;
const MAX_KEYS: usize = 64;

fn log(line: &str) {
    crate::log(&format!("hlsproxy: {line}"));
}

// ---- Addresses

/// Everything but the unreserved characters (A-Z a-z 0-9 - . _ ~) of an address inside an address
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

fn pct_encode(s: &str) -> String {
    utf8_percent_encode(s, UNRESERVED).to_string()
}

/// %XX only: DR's addresses carry a literal `+` that must stay a plus
fn pct_decode(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().into_owned()
}

fn query_of(target: &str) -> Vec<(String, String)> {
    let q = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (k.to_string(), pct_decode(v)),
            None => (p.to_string(), String::new()),
        })
        .collect()
}

/// The extension of an upstream address's file (`mp4`, `m3u8`, `ts`), `bin` when there is none
fn extension(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let file = path.rsplit('/').next().unwrap_or("");
    match file.rsplit_once('.') {
        Some((_, e)) if !e.is_empty() && e.len() <= 5 && e.bytes().all(|c| c.is_ascii_alphanumeric()) => e.to_ascii_lowercase(),
        _ => "bin".to_string(),
    }
}

fn file_name(url: &str) -> &str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').next().unwrap_or(path)
}

fn playlist_url(port: u16, upstream: &str) -> String {
    format!("http://127.0.0.1:{port}/p.m3u8?u={}", pct_encode(upstream))
}

/// How a segment's IV is made
#[derive(Debug, Clone, Copy, PartialEq)]
enum Iv {
    Sequence(u64),
    Explicit([u8; 16]),
}


fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn segment_url(port: u16, upstream: &str, key: Option<(&str, Iv)>, range: Option<(u64, u64)>) -> String {
    let mut url = format!("http://127.0.0.1:{port}/s.{}?u={}", extension(upstream), pct_encode(upstream));
    if let Some((key_url, iv)) = key {
        url.push_str(&format!("&k={}", pct_encode(key_url)));
        match iv {
            Iv::Sequence(n) => url.push_str(&format!("&s={n}")),
            Iv::Explicit(b) => url.push_str(&format!("&iv={}", hex(&b))),
        }
    }
    if let Some((first, last)) = range {
        url.push_str(&format!("&r={first}-{last}"));
    }
    url
}

// ---- Playlists

/// A master playlist for the proxy: variants and audio/video renditions through `/p`, subtitle renditions as the
/// absolute upstream address, I-frame playlists and session keys dropped; everything else stays as parsed
pub fn rewrite_master(text: &str, base: &str, port: u16) -> Result<String, String> {
    let Ok(Playlist::MasterPlaylist(mut master)) = hls::parse(text) else { return Err("not a master playlist".into()) };
    master.variants.retain(|v| !v.is_i_frame);
    for v in &mut master.variants {
        v.uri = playlist_url(port, &resolve(&v.uri, base));
    }
    for alt in &mut master.alternatives {
        let own = matches!(alt.media_type, AlternativeMediaType::Audio | AlternativeMediaType::Video);
        if let Some(uri) = alt.uri.as_mut() {
            let absolute = resolve(uri, base);
            *uri = if own { playlist_url(port, &absolute) } else { absolute };
        }
    }
    master.session_key.clear();
    write(|out| master.write_to(out))
}

fn write(f: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> Result<String, String> {
    let mut out = Vec::new();
    f(&mut out).map_err(|e| e.to_string())?;
    String::from_utf8(out).map_err(|e| e.to_string())
}

struct Key {
    url: String,
    iv: Option<[u8; 16]>,
}

/// The key a `#EXT-X-KEY` sets: None for METHOD=NONE. Err: a method that is not AES-128/NONE
fn key_of(k: &m3u8_rs::Key, base: &str) -> Result<Option<Key>, String> {
    match &k.method {
        KeyMethod::None => Ok(None),
        KeyMethod::AES128 => {
            let uri = k.uri.as_deref().filter(|u| !u.is_empty()).ok_or("EXT-X-KEY without URI")?;
            Ok(Some(Key { url: resolve(uri, base), iv: k.iv.as_deref().and_then(parse_iv) }))
        }
        other => Err(format!("unsupported encryption {other}")),
    }
}

/// `m3u8-rs` hangs `EXT-X-KEY` and `EXT-X-MAP` on the segment after them and does not keep which came first, but the
/// proxy needs it (an init section is encrypted only by a key before it): the order of the two tags in the text,
/// `K` and `M`
fn key_map_order(text: &str) -> VecDeque<char> {
    text.lines()
        .filter_map(|l| match l.trim_start() {
            l if l.starts_with("#EXT-X-KEY:") => Some('K'),
            l if l.starts_with("#EXT-X-MAP:") => Some('M'),
            _ => None,
        })
        .collect()
}

/// A media playlist for the proxy: segments and the init section as `/s` addresses carrying their key and range,
/// `EXT-X-KEY` and `EXT-X-BYTERANGE` lines gone; the other tags stay as parsed. Err: a method that is not
/// AES-128/NONE
pub fn rewrite_media(text: &str, base: &str, port: u16) -> Result<String, String> {
    let Ok(Playlist::MediaPlaylist(mut media)) = hls::parse(text) else { return Err("not a media playlist".into()) };
    let mut order = key_map_order(text);
    let mut key: Option<Key> = None;
    let mut seq = media.media_sequence;
    let mut end = 0u64;
    for seg in &mut media.segments {
        // `m3u8-rs` reads METHOD=NONE without an IV as an unknown tag
        let none = seg.unknown_tags.iter().any(|t| t.tag == "X-KEY");
        seg.unknown_tags.retain(|t| t.tag != "X-KEY");
        let mut change = match seg.key.take() {
            Some(k) => Some(key_of(&k, base)?),
            None if none => Some(None),
            None => None,
        };
        let tags: Vec<char> = (0..usize::from(change.is_some()) + usize::from(seg.map.is_some())).filter_map(|_| order.pop_front()).collect();
        if tags != ['M', 'K'] {
            key = change.take().unwrap_or(key);
        }
        if let Some(map) = seg.map.as_mut() {
            let range = map.byte_range.take().map(|r| {
                let first = r.offset.unwrap_or(0);
                (first, first.saturating_add(r.length.max(1) - 1))
            });
            // An encrypted init section always has its IV on the key line
            let init_key = key.as_ref().and_then(|k| k.iv.map(|iv| (k.url.as_str(), Iv::Explicit(iv))));
            map.uri = segment_url(port, &resolve(&map.uri, base), init_key, range);
        }
        key = change.take().unwrap_or(key);
        let range = seg.byte_range.take().map(|r| {
            let first = r.offset.unwrap_or(end);
            end = first.saturating_add(r.length);
            (first, end.saturating_sub(1).max(first))
        });
        let seg_key = key.as_ref().map(|k| (k.url.as_str(), k.iv.map(Iv::Explicit).unwrap_or(Iv::Sequence(seq))));
        seg.uri = segment_url(port, &resolve(&seg.uri, base), seg_key, range);
        seq = seq.wrapping_add(1);
    }
    // EXTINF as DR writes it (6 decimals)
    m3u8_rs::WRITE_OPT_FLOAT_PRECISION.store(6, std::sync::atomic::Ordering::Relaxed);
    write(|out| media.write_to(out))
}

// ---- Decrypting

/// AES-128-CBC with PKCS7 padding (shared with the scrub previews, `aes128.rs`)
pub use crate::aes128::decrypt;

// ---- Range requests

#[derive(Debug, PartialEq)]
enum Span {
    Whole,
    /// first..=last
    Part(usize, usize),
    Unsatisfiable,
}

/// A `Range` header against a body of `len` bytes (one range; anything else is served whole)
fn parse_range(header: Option<&str>, len: usize) -> Span {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Span::Whole;
    };
    if spec.contains(',') {
        return Span::Whole;
    }
    let Some((a, b)) = spec.split_once('-') else {
        return Span::Whole;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // The last n bytes
        return match b.parse::<usize>() {
            Ok(n) if n > 0 && len > 0 => Span::Part(len.saturating_sub(n), len - 1),
            Ok(_) => Span::Unsatisfiable,
            Err(_) => Span::Whole,
        };
    }
    let Ok(first) = a.parse::<usize>() else { return Span::Whole };
    let last = if b.is_empty() { usize::MAX } else { match b.parse::<usize>() { Ok(l) => l, Err(_) => return Span::Whole } };
    if first >= len || last < first {
        return Span::Unsatisfiable;
    }
    Span::Part(first, last.min(len - 1))
}

// ---- Fetching

struct Fail {
    status: u16,
    message: String,
}

impl Fail {
    fn new(status: u16, message: impl Into<String>) -> Fail {
        Fail { status, message: message.into() }
    }
}

fn upstream_error(url: &str, e: ureq::Error) -> Fail {
    match e {
        ureq::Error::StatusCode(404) => Fail::new(404, format!("{}: 404", file_name(url))),
        ureq::Error::StatusCode(c) => Fail::new(502, format!("{}: upstream {c}", file_name(url))),
        other => Fail::new(502, format!("{}: {other}", file_name(url))),
    }
}

fn make_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .user_agent(crate::USER_AGENT)
        .max_idle_age(Duration::from_secs(60))
        .max_idle_connections_per_host(4)
        .build()
        .into()
}

#[derive(Default)]
struct SegCache {
    entries: VecDeque<(String, Arc<Vec<u8>>)>,
    bytes: usize,
}

impl SegCache {
    fn get(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn put(&mut self, key: String, body: Arc<Vec<u8>>) {
        if body.len() > CACHE_BYTES {
            return;
        }
        self.bytes += body.len();
        self.entries.push_back((key, body));
        while self.entries.len() > CACHE_ENTRIES || self.bytes > CACHE_BYTES {
            if let Some((_, old)) = self.entries.pop_front() {
                self.bytes -= old.len();
            }
        }
    }
}

struct Shared {
    port: u16,
    agent: ureq::Agent,
    keys: Mutex<HashMap<String, [u8; 16]>>,
    cache: Mutex<SegCache>,
}

impl Shared {
    fn fetch(&self, url: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, Fail> {
        let mut req = self.agent.get(url).header("Accept-Encoding", "identity");
        if let Some((first, last)) = range {
            req = req.header("Range", &format!("bytes={first}-{last}"));
        }
        let mut res = req.call().map_err(|e| upstream_error(url, e))?;
        let status = res.status().as_u16();
        let body = res
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| Fail::new(502, format!("{}: {e}", file_name(url))))?;
        match range {
            // An upstream that ignored the range sent the whole file: cut the piece out
            Some((first, last)) if status == 200 => {
                let (first, last) = (first as usize, last as usize);
                if last < body.len() {
                    Ok(body[first..=last].to_vec())
                } else {
                    Err(Fail::new(502, format!("{}: range {first}-{last} not served", file_name(url))))
                }
            }
            _ => Ok(body),
        }
    }

    fn text(&self, url: &str) -> Result<String, Fail> {
        let body = self.fetch(url, None)?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    fn key(&self, url: &str) -> Result<[u8; 16], Fail> {
        if let Some(k) = self.keys.lock().unwrap().get(url) {
            return Ok(*k);
        }
        let raw = self.fetch(url, None)?;
        let key: [u8; 16] = raw.as_slice().try_into().map_err(|_| Fail::new(502, format!("key is {} bytes, not 16", raw.len())))?;
        let mut keys = self.keys.lock().unwrap();
        if keys.len() >= MAX_KEYS {
            keys.clear();
        }
        keys.insert(url.to_string(), key);
        Ok(key)
    }

    /// `/p...`: a playlist
    fn playlist(&self, q: &[(String, String)]) -> Result<(String, Arc<Vec<u8>>, String), Fail> {
        let url = q.iter().find(|(k, _)| k == "u").map(|(_, v)| v.as_str()).ok_or_else(|| Fail::new(400, "no u"))?;
        let text = self.text(url)?;
        let (body, kind) = if hls::is_master(&text) {
            (rewrite_master(&text, url, self.port), "master")
        } else {
            (rewrite_media(&text, url, self.port), "media")
        };
        let body = body.map_err(|e| Fail::new(502, e))?;
        Ok(("application/vnd.apple.mpegurl".into(), Arc::new(body.into_bytes()), format!("{kind} {}", file_name(url))))
    }

    /// `/s...`: one segment, decrypted
    fn segment(&self, target: &str, q: &[(String, String)]) -> Result<(String, Arc<Vec<u8>>, String), Fail> {
        let get = |name: &str| q.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        let url = get("u").ok_or_else(|| Fail::new(400, "no u"))?;
        let range = match get("r").and_then(|r| r.split_once('-')) {
            Some((a, b)) => match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(a), Ok(b)) if b >= a => Some((a, b)),
                _ => return Err(Fail::new(400, "bad r")),
            },
            None => None,
        };
        let note = format!("{}{}{}", file_name(url), range.map(|(a, b)| format!(" {a}-{b}")).unwrap_or_default(), if get("k").is_some() { " aes" } else { "" });
        let ctype = content_type(&extension(url)).to_string();
        let hit = self.cache.lock().unwrap().get(target);
        if let Some(body) = hit {
            return Ok((ctype, body, format!("{note} (cached)")));
        }
        let mut data = self.fetch(url, range)?;
        if let Some(key_url) = get("k") {
            let iv = match (get("iv"), get("s")) {
                (Some(h), _) => parse_iv(h).ok_or_else(|| Fail::new(400, "bad iv"))?,
                (None, Some(s)) => sequence_iv(s.parse().map_err(|_| Fail::new(400, "bad s"))?),
                (None, None) => return Err(Fail::new(400, "no iv")),
            };
            let key = self.key(key_url)?;
            data = decrypt(&key, &iv, data).map_err(|e| Fail::new(502, format!("{}: {e}", file_name(url))))?;
        }
        let body = Arc::new(data);
        self.cache.lock().unwrap().put(target.to_string(), body.clone());
        Ok((ctype, body, note))
    }

    fn route(&self, target: &str) -> Result<(String, Arc<Vec<u8>>, String), Fail> {
        let path = target.split('?').next().unwrap_or(target);
        let q = query_of(target);
        if path == "/p" || path.starts_with("/p.") {
            self.playlist(&q)
        } else if path.starts_with("/s.") {
            self.segment(target, &q)
        } else {
            Err(Fail::new(404, "not found"))
        }
    }
}

fn content_type(ext: &str) -> &'static str {
    match ext {
        "mp4" | "m4s" | "m4v" | "cmfv" => "video/mp4",
        "m4a" | "cmfa" => "audio/mp4",
        "ts" => "video/mp2t",
        "aac" => "audio/aac",
        "vtt" => "text/vtt",
        _ => "application/octet-stream",
    }
}

// ---- The server

/// The part of a decrypted body a response sends, as a reader's source
struct Piece {
    body: Arc<Vec<u8>>,
    from: usize,
    to: usize,
}

impl Piece {
    fn whole(body: Arc<Vec<u8>>) -> Piece {
        let to = body.len();
        Piece { body, from: 0, to }
    }
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.body[self.from..self.to]
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("a header of ASCII")
}

/// One reply: `tiny_http` writes the head and, unless the request was a HEAD, the body, and keeps or closes the
/// connection as the request asks. The length is always sent (never chunked): the media server reads ranges by it.
fn reply(req: Request, status: u16, ctype: &str, extra: Vec<Header>, piece: Piece) -> io::Result<()> {
    let len = piece.to - piece.from;
    let mut res = Response::new(
        StatusCode(status),
        vec![header("Content-Type", ctype), header("Accept-Ranges", "bytes")],
        Cursor::new(piece),
        Some(len),
        None,
    )
    .with_chunked_threshold(usize::MAX);
    for h in extra {
        res.add_header(h);
    }
    req.respond(res)
}

fn serve(shared: &Shared, req: Request) {
    let started = Instant::now();
    let (method, target) = (req.method().clone(), req.url().to_string());
    let range = req.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str().trim().to_string());
    if method != Method::Get && method != Method::Head {
        let body = Piece::whole(Arc::new(b"method not allowed".to_vec()));
        let _ = reply(req, 405, "text/plain", vec![], body);
        return;
    }
    match shared.route(&target) {
        Ok((ctype, body, note)) => {
            let total = body.len();
            let (status, piece, extra) = match parse_range(range.as_deref(), total) {
                Span::Whole => (200, Piece::whole(body), vec![]),
                Span::Part(a, b) => (206, Piece { body, from: a, to: b + 1 }, vec![header("Content-Range", &format!("bytes {a}-{b}/{total}"))]),
                Span::Unsatisfiable => (416, Piece { body, from: 0, to: 0 }, vec![header("Content-Range", &format!("bytes */{total}"))]),
            };
            let sent = piece.to - piece.from;
            let r = reply(req, status, &ctype, extra, piece);
            log(&format!("{method} {note}{} -> {status} {sent}B {}ms{}", range.as_deref().map(|r| format!(" [{r}]")).unwrap_or_default(), started.elapsed().as_millis(), if r.is_err() { " (client gone)" } else { "" }));
        }
        Err(f) => {
            log(&format!("{method} {} -> {} {}", target.split('?').next().unwrap_or(""), f.status, f.message));
            let _ = reply(req, f.status, "text/plain", vec![], Piece::whole(Arc::new(f.message.into_bytes())));
        }
    }
}

pub struct Proxy {
    pub port: u16,
}

impl Proxy {
    /// Binds 127.0.0.1 on a free port and serves it from its own thread, a thread for each request (a segment
    /// takes seconds to fetch and the media server asks for several at once)
    pub fn start() -> io::Result<Proxy> {
        let server = Server::http("127.0.0.1:0").map_err(|e| io::Error::other(e.to_string()))?;
        let port = server.server_addr().to_ip().map(|a| a.port()).ok_or_else(|| io::Error::other("no address"))?;
        let shared = Arc::new(Shared { port, agent: make_agent(), keys: Mutex::new(HashMap::new()), cache: Mutex::new(SegCache::default()) });
        std::thread::Builder::new().name("hlsproxy".into()).spawn(move || {
            for req in server.incoming_requests() {
                let shared = shared.clone();
                let _ = std::thread::Builder::new().name("hlsproxy-req".into()).spawn(move || serve(&shared, req));
            }
        })?;
        log(&format!("listening on 127.0.0.1:{port}"));
        Ok(Proxy { port })
    }

    /// The address the media server loads for an upstream master (or media) playlist
    pub fn url_for(&self, upstream: &str) -> String {
        playlist_url(self.port, upstream)
    }
}

static PROXY: OnceLock<Result<Proxy, String>> = OnceLock::new();

/// The proxy's address for an encrypted HLS master, starting the proxy on the first call. Err: it could not
/// start (the caller plays the address directly)
pub fn url_for(master: &str) -> Result<String, String> {
    match PROXY.get_or_init(|| Proxy::start().map_err(|e| format!("proxy did not start: {e}"))) {
        Ok(p) => Ok(p.url_for(master)),
        Err(e) => Err(e.clone()),
    }
}

#[cfg(test)]
mod props;

#[cfg(test)]
mod tests {
    use super::*;
    use aes::Aes128;
    use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    /// One head line of a raw HTTP exchange (None at the end of the stream)
    fn read_line(reader: &mut impl BufRead) -> Option<String> {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 || !line.ends_with('\n') {
            return None;
        }
        Some(line.trim_end().to_string())
    }

    const KEY: [u8; 16] = *b"0123456789abcdef";

    fn encrypt(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        cbc::Encryptor::<Aes128>::new(key.into(), iv.into()).encrypt_padded_vec::<Pkcs7>(plain)
    }

    fn plain(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    // ---- addresses

    #[test]
    fn percent_coding_keeps_plus_and_slashes() {
        let u = "https://h.net/a/b.m3u8?aka_me_session_id=AAAA%2fnufp+dhJ0%2fg&aka_media_format_type=hls&x=a b";
        let e = pct_encode(u);
        assert!(!e.contains(['&', '+', '?', ' ', '/']));
        assert_eq!(pct_decode(&e), u);
        // A literal plus in the query stays a plus
        assert_eq!(query_of("/s.mp4?u=a%2Bb+c&k=1")[0].1, "a+b+c");
        // A stray % is kept
        assert_eq!(pct_decode("100%"), "100%");
        assert_eq!(pct_decode("%zz%41"), "%zzA");
    }

    #[test]
    fn extensions() {
        assert_eq!(extension("https://h/a/seg.MP4?x=1.2"), "mp4");
        assert_eq!(extension("https://h/a/master_manifest.m3u8"), "m3u8");
        assert_eq!(extension("https://h/a/noext?x=y.z"), "bin");
        assert_eq!(extension("https://h/a.b/c"), "bin");
    }

    #[test]
    fn ivs() {
        assert_eq!(sequence_iv(0x0102_0304_0506), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(parse_iv("0x000102030405060708090A0B0C0D0E0F"), Some([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]));
        assert_eq!(parse_iv("0x5").unwrap()[15], 5);
        assert_eq!(parse_iv("0xzz"), None);
        assert_eq!(parse_iv(""), None);
        assert_eq!(parse_iv(&format!("0x{}", "1".repeat(33))), None);
    }

    // ---- playlists

    const P: u16 = 4242;
    const MASTER_BASE: &str = "https://d.akamaized.net/dk/encrypted/none/13/x/y/stream_fmp4/master_manifest.m3u8";
    const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-INDEPENDENT-SEGMENTS\n\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio_low\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,CHANNELS=\"2\",URI=\"T_audio_128kbps.m3u8?aka_me_session_id=AA%2fB+C&aka_media_format_type=hls\"\n\
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Fremmed\",DEFAULT=YES,LANGUAGE=\"da\",URI=\"../subtitles/Foreign-T/playlist.m3u8?aka_me_session_id=AA%2fB+C\"\n\
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=31646,CODECS=\"avc1.42C01E\",RESOLUTION=640x360,URI=\"T_video_500_iframe.m3u8?aka=1\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=717986,CODECS=\"avc1.42C01E,mp4a.40.2\",RESOLUTION=640x360,AUDIO=\"audio_low\",SUBTITLES=\"subs\"\nT_video_500.m3u8?aka_me_session_id=AA%2fB+C&aka_media_format_type=hls\n\
#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,AUDIO=\"audio_low\",SUBTITLES=\"subs\"\n/abs/T_video_5500.m3u8\n";

    #[test]
    fn master_rewritten() {
        let out = rewrite_master(MASTER, MASTER_BASE, P).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        // Audio rendition: through the proxy, absolute upstream inside, attributes kept
        let audio = lines.iter().find(|l| l.contains("TYPE=AUDIO")).unwrap();
        assert!(audio.starts_with("#EXT-X-MEDIA:"));
        for attr in ["TYPE=AUDIO", "GROUP-ID=\"audio_low\"", "NAME=\"English\"", "LANGUAGE=\"en\"", "DEFAULT=YES", "CHANNELS=\"2\"", "URI=\"http://127.0.0.1:4242/p.m3u8?u="] {
            assert!(audio.contains(attr), "{attr} in {audio}");
        }
        let up = query_of(audio.split("URI=\"").nth(1).unwrap().split('"').next().unwrap());
        assert_eq!(up[0].1, "https://d.akamaized.net/dk/encrypted/none/13/x/y/stream_fmp4/T_audio_128kbps.m3u8?aka_me_session_id=AA%2fB+C&aka_media_format_type=hls");
        // Subtitles: absolute upstream, resolved from the relative ../
        let subs = lines.iter().find(|l| l.contains("TYPE=SUBTITLES")).unwrap();
        assert!(subs.contains("URI=\"https://d.akamaized.net/dk/encrypted/none/13/x/y/subtitles/Foreign-T/playlist.m3u8?aka_me_session_id=AA%2fB+C\""));
        // I-frame playlists are gone
        assert!(!out.contains("I-FRAME"));
        // Variants through the proxy; the stream-inf attributes stay
        let infs: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.starts_with("#EXT-X-STREAM-INF:")).map(|(i, _)| i).collect();
        assert_eq!(infs.len(), 2);
        assert!(lines[infs[0]].contains("AUDIO=\"audio_low\",SUBTITLES=\"subs\""));
        assert!(lines[infs[0] + 1].starts_with("http://127.0.0.1:4242/p.m3u8?u=https%3A%2F%2Fd.akamaized.net%2Fdk%2Fencrypted%2Fnone%2F13%2Fx%2Fy%2Fstream_fmp4%2FT_video_500.m3u8%3Faka_me_session_id%3DAA%252fB%2BC"));
        assert_eq!(query_of(lines[infs[1] + 1])[0].1, "https://d.akamaized.net/abs/T_video_5500.m3u8");
        assert!(out.contains("#EXT-X-VERSION:6") && out.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
        assert!(hls::is_master(MASTER));
    }

    const MEDIA_BASE: &str = "https://d.akamaized.net/s/stream_fmp4/v_5500.m3u8?aka_me_session_id=1";
    // DR's shape: the MAP (a range of the whole file) comes before the KEY, the segments carry their range in the query
    const DR_MEDIA: &str = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-MAP:URI=\"v_5500.mp4?aka_me_pasthr=AA%2fB+C&aka_sign=x%3d\",BYTERANGE=\"803@0\"\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"https://d.akamaized.net/s/stream_fmp4/serve.key?aka_me_session_id=AA%2fB+C\"\n\
#EXTINF:10.000000,\nv_5500.mp4?aka_me_session_id=AA%2fB+C&aka_msn=0&aka_br=bytes=2979-3511157\n\
#EXTINF:10.000000,\nv_5500.mp4?aka_me_session_id=AA%2fB+C&aka_msn=1&aka_br=bytes=3511158-10806905\n#EXT-X-ENDLIST\n";

    fn segment_lines(out: &str) -> Vec<&str> {
        out.lines().filter(|l| l.starts_with("http://")).collect()
    }

    #[test]
    fn media_with_map_before_key_and_sequence_iv() {
        let out = rewrite_media(DR_MEDIA, MEDIA_BASE, P).unwrap();
        assert!(!out.contains("EXT-X-KEY") && !out.contains("BYTERANGE"));
        for tag in ["#EXTM3U", "#EXT-X-VERSION:6", "#EXT-X-PLAYLIST-TYPE:VOD", "#EXT-X-TARGETDURATION:10", "#EXTINF:10.000000,", "#EXT-X-ENDLIST"] {
            assert!(out.lines().any(|l| l == tag), "{tag}");
        }
        // The init section: clear (the KEY comes after it), its range goes to the upstream
        let map = out.lines().find(|l| l.starts_with("#EXT-X-MAP:")).unwrap();
        let map_url = map.strip_prefix("#EXT-X-MAP:URI=\"").unwrap().trim_end_matches('"');
        assert!(map_url.starts_with("http://127.0.0.1:4242/s.mp4?u="));
        let q = query_of(map_url);
        assert_eq!(q[0].1, "https://d.akamaized.net/s/stream_fmp4/v_5500.mp4?aka_me_pasthr=AA%2fB+C&aka_sign=x%3d");
        assert!(q.iter().all(|(k, _)| k != "k" && k != "iv" && k != "s"));
        assert_eq!(q.iter().find(|(k, _)| k == "r").unwrap().1, "0-802");
        // Segments: key and the media sequence as IV, no range
        let segs = segment_lines(&out);
        assert_eq!(segs.len(), 3 - 1);
        for (n, s) in segs.iter().enumerate() {
            let q = query_of(s);
            assert_eq!(q[0].1, format!("https://d.akamaized.net/s/stream_fmp4/v_5500.mp4?aka_me_session_id=AA%2fB+C&aka_msn={n}&aka_br=bytes={}", ["2979-3511157", "3511158-10806905"][n]));
            assert_eq!(q.iter().find(|(k, _)| k == "k").unwrap().1, "https://d.akamaized.net/s/stream_fmp4/serve.key?aka_me_session_id=AA%2fB+C");
            assert_eq!(q.iter().find(|(k, _)| k == "s").unwrap().1, n.to_string());
            assert!(q.iter().all(|(k, _)| k != "r" && k != "iv"));
        }
        // The order: MAP before the first segment
        assert!(out.find("#EXT-X-MAP").unwrap() < out.find("/s.mp4?u=https%3A%2F%2Fd.akamaized.net%2Fs%2Fstream_fmp4%2Fv_5500.mp4%3Faka_me_session_id").unwrap());
    }

    #[test]
    fn media_sequence_start_and_explicit_iv() {
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-KEY:METHOD=AES-128,URI=\"k1.key\",IV=0x000102030405060708090a0b0c0d0e0f\n\
#EXTINF:4,\na.ts\n#EXT-X-KEY:METHOD=AES-128,URI=\"/k2.key\"\n#EXTINF:4,\nb.ts\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\nc.ts\n";
        let out = rewrite_media(text, "https://h.net/dir/m.m3u8", P).unwrap();
        let segs = segment_lines(&out);
        assert_eq!(segs.len(), 3);
        let a = query_of(segs[0]);
        assert!(segs[0].starts_with("http://127.0.0.1:4242/s.ts?u="));
        assert_eq!(a.iter().find(|(k, _)| k == "k").unwrap().1, "https://h.net/dir/k1.key");
        assert_eq!(a.iter().find(|(k, _)| k == "iv").unwrap().1, "000102030405060708090a0b0c0d0e0f");
        assert!(a.iter().all(|(k, _)| k != "s"));
        // Key two: no IV, so the sequence number (8) of the second segment
        let b = query_of(segs[1]);
        assert_eq!(b.iter().find(|(k, _)| k == "k").unwrap().1, "https://h.net/k2.key");
        assert_eq!(b.iter().find(|(k, _)| k == "s").unwrap().1, "8");
        // NONE: served as is (no key)
        let c = query_of(segs[2]);
        assert!(c.iter().all(|(k, _)| k != "k" && k != "s" && k != "iv"));
    }

    #[test]
    fn media_byte_ranges_become_resources() {
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\",IV=0x01\n\
#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"720@0\"\n\
#EXTINF:4,\n#EXT-X-BYTERANGE:1000@720\nf.mp4\n#EXTINF:4,\n#EXT-X-BYTERANGE:2000\nf.mp4\n#EXTINF:4,\n#EXT-X-BYTERANGE:16@9000\nf.mp4\n";
        let out = rewrite_media(text, "https://h.net/m.m3u8", P).unwrap();
        assert!(!out.contains("BYTERANGE"));
        let map = out.lines().find(|l| l.starts_with("#EXT-X-MAP:")).unwrap();
        // The key line (with an IV) is before the MAP: the init section is encrypted with that IV
        let mq = query_of(map.strip_prefix("#EXT-X-MAP:URI=\"").unwrap().trim_end_matches('"'));
        assert_eq!(mq.iter().find(|(k, _)| k == "iv").unwrap().1, "00000000000000000000000000000001");
        assert_eq!(mq.iter().find(|(k, _)| k == "r").unwrap().1, "0-719");
        let ranges: Vec<String> = segment_lines(&out).iter().map(|s| query_of(s).iter().find(|(k, _)| k == "r").unwrap().1.clone()).collect();
        // 720..1719, then the next from the end of that (1720..3719), then an explicit offset
        assert_eq!(ranges, ["720-1719", "1720-3719", "9000-9015"]);
    }

    #[test]
    fn media_key_and_map_order_decides_the_init_encryption() {
        let seg = "#EXTINF:4,\na.mp4\n";
        let key = "#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\",IV=0x0b\n";
        let map = "#EXT-X-MAP:URI=\"init.mp4\"\n";
        let init_query = |text: &str| {
            let out = rewrite_media(text, "https://h.net/m.m3u8", P).unwrap();
            let map = out.lines().find(|l| l.starts_with("#EXT-X-MAP:")).unwrap();
            query_of(map.strip_prefix("#EXT-X-MAP:URI=\"").unwrap().trim_end_matches('"'))
        };
        // The key is first: it covers the init section
        let q = init_query(&format!("#EXTM3U\n{key}{map}{seg}"));
        assert_eq!(q.iter().find(|(k, _)| k == "iv").unwrap().1, "0000000000000000000000000000000b");
        // The map is first: the init section is clear, the segment still has the key
        let text = format!("#EXTM3U\n{map}{key}{seg}");
        assert!(init_query(&text).iter().all(|(k, _)| k != "k" && k != "iv"));
        let out = rewrite_media(&text, "https://h.net/m.m3u8", P).unwrap();
        assert!(query_of(segment_lines(&out)[0]).iter().any(|(k, v)| k == "iv" && v.ends_with('b')));
    }

    #[test]
    fn media_keeps_the_tags_it_does_not_rewrite() {
        let text = "#EXTM3U\r\n#EXT-X-VERSION:6\r\n#EXT-X-TARGETDURATION:4\r\n#EXT-X-MEDIA-SEQUENCE:9\r\n#EXT-X-INDEPENDENT-SEGMENTS\r\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\r\n#EXT-X-CUSTOM:one\r\n#EXTINF:4.004,\r\n#EXT-X-PROGRAM-DATE-TIME:2026-12-03T21:11:09.040Z\r\na.ts?t=1+2%2f3\r\n\
#EXT-X-KEY:METHOD=NONE\r\n#EXT-X-DISCONTINUITY\r\n#EXTINF:4,\r\nb.ts\r\n#EXT-X-ENDLIST\r\n";
        let out = rewrite_media(text, "https://h.net/d/m.m3u8", P).unwrap();
        for tag in ["#EXT-X-VERSION:6", "#EXT-X-TARGETDURATION:4", "#EXT-X-MEDIA-SEQUENCE:9", "#EXT-X-INDEPENDENT-SEGMENTS", "#EXT-X-CUSTOM:one", "#EXTINF:4.004000,", "#EXT-X-DISCONTINUITY", "#EXT-X-ENDLIST"] {
            assert!(out.lines().any(|l| l == tag), "{tag} in {out}");
        }
        assert!(out.contains("#EXT-X-PROGRAM-DATE-TIME:2026-12-03T21:11:09.040"));
        // No key lines of the upstream (NONE included) are left, and the NONE segment carries no key
        assert!(!out.contains("EXT-X-KEY"));
        let segs = segment_lines(&out);
        let a = query_of(segs[0]);
        assert_eq!(a[0].1, "https://h.net/d/a.ts?t=1+2%2f3");
        assert_eq!(a.iter().find(|(k, _)| k == "s").unwrap().1, "9");
        assert!(query_of(segs[1]).iter().all(|(k, _)| k != "k" && k != "s"));
    }

    #[test]
    fn master_keeps_unknown_tags_and_session_data() {
        let text = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-CUSTOM-MASTER:x\n#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"k\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=640x360,VIDEO-RANGE=SDR\nv.m3u8?a=b+c\n";
        let out = rewrite_master(text, "https://h.net/m.m3u8", P).unwrap();
        assert!(out.lines().any(|l| l == "#EXT-X-CUSTOM-MASTER:x"));
        assert!(!out.contains("SESSION-KEY"));
        let inf = out.lines().find(|l| l.starts_with("#EXT-X-STREAM-INF:")).unwrap();
        assert!(inf.contains("VIDEO-RANGE=SDR") && inf.contains("BANDWIDTH=1000"));
        assert_eq!(query_of(segment_lines(&out)[0])[0].1, "https://h.net/v.m3u8?a=b+c");
    }

    #[test]
    fn media_unsupported_method_is_refused() {
        assert!(rewrite_media("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\n#EXTINF:4,\na.ts\n", "https://h/m.m3u8", P).is_err());
        assert!(rewrite_media("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128\n#EXTINF:4,\na.ts\n", "https://h/m.m3u8", P).is_err());
        // CRLF playlists
        let out = rewrite_media("#EXTM3U\r\n#EXTINF:4,\r\na.ts\r\n", "https://h/m.m3u8", P).unwrap();
        assert!(!out.contains('\r') && segment_lines(&out).len() == 1);
    }

    // ---- decrypting

    #[test]
    fn aes_round_trip() {
        let iv = sequence_iv(3);
        for n in [0usize, 1, 15, 16, 17, 1000, 65536] {
            let p = plain(n, 7);
            let enc = encrypt(&KEY, &iv, &p);
            assert_eq!(enc.len() % 16, 0);
            assert!(enc.len() > p.len());
            assert_eq!(decrypt(&KEY, &iv, enc).unwrap(), p, "{n} bytes");
        }
    }

    #[test]
    fn aes_failures() {
        let iv = sequence_iv(0);
        let enc = encrypt(&KEY, &iv, &plain(100, 1));
        assert!(decrypt(&KEY, &iv, enc[..enc.len() - 1].to_vec()).is_err());
        assert!(decrypt(&KEY, &iv, vec![]).is_err());
        // A wrong key breaks the padding or garbles the bytes
        let p = plain(100, 1);
        assert!(decrypt(b"fedcba9876543210", &iv, enc.clone()).map(|d| d != p).unwrap_or(true));
        assert!(decrypt(b"fedcba9876543211", &iv, enc.clone()).map(|d| d != p).unwrap_or(true));
        // A wrong IV garbles only the first block: the padding still unpads
        let wrong = decrypt(&KEY, &sequence_iv(1), enc).unwrap();
        assert_eq!(wrong.len(), 100);
        assert_ne!(wrong[..16], plain(100, 1)[..16]);
        assert_eq!(wrong[16..], plain(100, 1)[16..]);
    }

    // ---- ranges

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), Span::Whole);
        assert_eq!(parse_range(Some("bytes=0-"), 100), Span::Part(0, 99));
        assert_eq!(parse_range(Some("bytes=10-19"), 100), Span::Part(10, 19));
        assert_eq!(parse_range(Some("bytes=90-500"), 100), Span::Part(90, 99));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Span::Part(90, 99));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Span::Part(0, 99));
        assert_eq!(parse_range(Some("bytes=100-"), 100), Span::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=20-10"), 100), Span::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), Span::Whole);
        assert_eq!(parse_range(Some("items=0-1"), 100), Span::Whole);
        assert_eq!(parse_range(Some("bytes=x-"), 100), Span::Whole);
    }

    #[test]
    fn cache_is_capped() {
        let mut c = SegCache::default();
        for i in 0..10 {
            c.put(format!("k{i}"), Arc::new(vec![0u8; 1024]));
        }
        assert_eq!(c.entries.len(), CACHE_ENTRIES);
        assert!(c.get("k9").is_some() && c.get("k0").is_none());
        c.put("big".into(), Arc::new(vec![0u8; CACHE_BYTES + 1]));
        assert!(c.get("big").is_none());
        let mut c = SegCache::default();
        for i in 0..3 {
            c.put(format!("m{i}"), Arc::new(vec![0u8; CACHE_BYTES / 2 + 1]));
        }
        assert_eq!(c.entries.len(), 1);
        assert!(c.bytes <= CACHE_BYTES);
    }

    // ---- end to end: the proxy on 127.0.0.1 against a tiny upstream

    type Routes = HashMap<String, (String, Vec<u8>)>;

    /// A one-request-per-connection HTTP server (with Range) over fixed routes; returns its port and the targets asked
    fn upstream(routes: Routes) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let log = hits.clone();
        let routes = Arc::new(routes);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (routes, log) = (routes.clone(), log.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut w = stream;
                    let Some(first) = read_line(&mut reader) else { return };
                    let target = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut range = None;
                    while let Some(l) = read_line(&mut reader) {
                        if l.is_empty() {
                            break;
                        }
                        if let Some(v) = l.to_ascii_lowercase().strip_prefix("range:") {
                            range = Some(v.trim().to_string());
                        }
                    }
                    log.lock().unwrap().push(format!("{target}{}", range.as_deref().map(|r| format!(" {r}")).unwrap_or_default()));
                    let path = target.split('?').next().unwrap().to_string();
                    let reply = match routes.get(&path) {
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_bytes().to_vec(),
                        Some((ct, body)) => match parse_range(range.as_deref(), body.len()) {
                            Span::Part(a, b) => {
                                let mut r = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\nConnection: close\r\n\r\n", b - a + 1, body.len()).into_bytes();
                                r.extend_from_slice(&body[a..=b]);
                                r
                            }
                            _ => {
                                let mut r = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
                                r.extend_from_slice(body);
                                r
                            }
                        },
                    };
                    let _ = w.write_all(&reply);
                });
            }
        });
        (port, hits)
    }

    /// A raw HTTP client: (status, headers lowercased, body) of one reply on `conn`
    fn read_reply(reader: &mut BufReader<TcpStream>, head_only: bool) -> (u16, HashMap<String, String>, Vec<u8>) {
        let status: u16 = read_line(reader).unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
        let mut headers = HashMap::new();
        loop {
            let l = read_line(reader).unwrap();
            if l.is_empty() {
                break;
            }
            let (k, v) = l.split_once(':').unwrap();
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
        let mut body = Vec::new();
        if !head_only {
            body.resize(headers["content-length"].parse().unwrap(), 0);
            reader.read_exact(&mut body).unwrap();
        }
        (status, headers, body)
    }

    fn request(port: u16, method: &str, target: &str, range: Option<&str>) -> (u16, HashMap<String, String>, Vec<u8>) {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut w = s.try_clone().unwrap();
        let r = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
        write!(w, "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n{r}Connection: close\r\n\r\n").unwrap();
        read_reply(&mut BufReader::new(s), method == "HEAD")
    }

    fn path_of(url: &str) -> &str {
        &url[url.find("://").unwrap() + 3 + url[url.find("://").unwrap() + 3..].find('/').unwrap()..]
    }

    #[test]
    fn end_to_end_encrypted_fmp4() {
        let init = b"\x00\x00\x00\x18ftypiso5 the init section, clear".to_vec();
        let mut whole = vec![0xEEu8; 40]; // bytes before the init section's range (to prove the Range is sent)
        whole.splice(10..10, init.iter().copied());
        let seg0 = [b"\x00\x00\x0c\x1cmoof".to_vec(), plain(50_001, 1)].concat();
        let seg1 = [b"\x00\x00\x0c\x1cmoof".to_vec(), plain(4_096, 2)].concat(); // a whole number of blocks: a full padding block
        let seg2 = [b"\x00\x00\x0c\x1cmoof".to_vec(), plain(9, 3)].concat();
        let mut routes = Routes::new();
        routes.insert("/s/master.m3u8".into(), ("application/vnd.apple.mpegurl".into(), b"#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"a\",DEFAULT=YES,URI=\"audio.m3u8?s=1\"\n#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"t\",NAME=\"t\",URI=\"../sub/p.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=640x360,AUDIO=\"a\",SUBTITLES=\"t\"\nvideo.m3u8?s=1\n".to_vec()));
        routes.insert("/s/audio.m3u8".into(), ("application/vnd.apple.mpegurl".into(), b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"whole.mp4\",BYTERANGE=\"34@10\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"serve.key\"\n#EXTINF:4,\nseg2.mp4\n#EXT-X-ENDLIST\n".to_vec()));
        let video = format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"whole.mp4?x=1+2\",BYTERANGE=\"{}@10\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"serve.key\"\n#EXTINF:4,\nseg0.mp4?aka_br=bytes=1-2+3\n#EXTINF:4,\nseg1.mp4\n#EXT-X-KEY:METHOD=AES-128,URI=\"serve.key\",IV=0x0000000000000000000000000000000b\n#EXTINF:4,\nseg2e.mp4\n#EXT-X-ENDLIST\n", init.len());
        routes.insert("/s/video.m3u8".into(), ("application/vnd.apple.mpegurl".into(), video.into_bytes()));
        routes.insert("/s/serve.key".into(), ("application/octet-stream".into(), KEY.to_vec()));
        routes.insert("/s/whole.mp4".into(), ("video/mp4".into(), whole));
        routes.insert("/s/seg0.mp4".into(), ("video/mp4".into(), encrypt(&KEY, &sequence_iv(0), &seg0)));
        routes.insert("/s/seg1.mp4".into(), ("video/mp4".into(), encrypt(&KEY, &sequence_iv(1), &seg1)));
        routes.insert("/s/seg2.mp4".into(), ("video/mp4".into(), encrypt(&KEY, &sequence_iv(0), &seg2)));
        routes.insert("/s/seg2e.mp4".into(), ("video/mp4".into(), encrypt(&KEY, &parse_iv("0xb").unwrap(), &seg2)));
        let (up, hits) = upstream(routes);
        let proxy = Proxy::start().unwrap();
        let master_url = proxy.url_for(&format!("http://127.0.0.1:{up}/s/master.m3u8"));
        assert!(master_url.starts_with(&format!("http://127.0.0.1:{}/p.m3u8?u=", proxy.port)));

        // Master
        let (st, h, body) = request(proxy.port, "GET", path_of(&master_url), None);
        assert_eq!((st, h["content-type"].as_str()), (200, "application/vnd.apple.mpegurl"));
        let master = String::from_utf8(body).unwrap();
        let lines: Vec<&str> = master.lines().collect();
        let video_pl = lines.iter().position(|l| l.starts_with("#EXT-X-STREAM-INF")).map(|i| lines[i + 1]).unwrap();
        let audio_pl = master.lines().find(|l| l.contains("TYPE=AUDIO")).unwrap().split("URI=\"").nth(1).unwrap().split('"').next().unwrap();
        assert!(master.contains(&format!("URI=\"http://127.0.0.1:{up}/sub/p.m3u8\"")));

        // Video playlist, segments, init
        let (st, _, body) = request(proxy.port, "GET", path_of(video_pl), None);
        assert_eq!(st, 200);
        let vtext = String::from_utf8(body).unwrap();
        assert!(!vtext.contains("EXT-X-KEY"));
        let map = vtext.lines().find(|l| l.starts_with("#EXT-X-MAP:")).unwrap().strip_prefix("#EXT-X-MAP:URI=\"").unwrap().trim_end_matches('"').to_string();
        let segs: Vec<String> = segment_lines(&vtext).iter().map(|s| s.to_string()).collect();
        assert_eq!(segs.len(), 3);
        let (st, h, got) = request(proxy.port, "GET", path_of(&map), None);
        assert_eq!((st, h["content-type"].as_str()), (200, "video/mp4"));
        assert_eq!(got, init);
        assert!(hits.lock().unwrap().iter().any(|t| t == &format!("/s/whole.mp4?x=1+2 bytes=10-{}", 9 + init.len())), "{:?}", hits.lock().unwrap());
        for (url, want) in segs.iter().zip([&seg0, &seg1, &seg2]) {
            let (st, h, got) = request(proxy.port, "GET", path_of(url), None);
            assert_eq!(st, 200, "{url}");
            assert_eq!(h["content-length"], want.len().to_string());
            assert_eq!(h["content-type"], "video/mp4");
            assert_eq!(h["accept-ranges"], "bytes");
            assert_eq!(&got, want);
        }
        // The upstream got the segment's query exactly (plus and all)
        assert!(hits.lock().unwrap().iter().any(|t| t == "/s/seg0.mp4?aka_br=bytes=1-2+3"));

        // Range from the media server, answered from the decrypted body (cached: no new upstream fetch)
        let before = hits.lock().unwrap().len();
        let (st, h, got) = request(proxy.port, "GET", path_of(&segs[0]), Some("bytes=0-"));
        assert_eq!((st, got.len()), (206, seg0.len()));
        assert_eq!(h["content-range"], format!("bytes 0-{}/{}", seg0.len() - 1, seg0.len()));
        let (st, h, got) = request(proxy.port, "GET", path_of(&segs[0]), Some("bytes=4-11"));
        assert_eq!((st, &got[..], h["content-range"].as_str()), (206, &seg0[4..12], format!("bytes 4-11/{}", seg0.len()).as_str()));
        assert_eq!(&got[..4], b"moof");
        let (st, _, got) = request(proxy.port, "GET", path_of(&segs[0]), Some("bytes=-5"));
        assert_eq!((st, &got[..]), (206, &seg0[seg0.len() - 5..]));
        let (st, h, _) = request(proxy.port, "GET", path_of(&segs[0]), Some(&format!("bytes={}-", seg0.len())));
        assert_eq!((st, h["content-range"].as_str()), (416, format!("bytes */{}", seg0.len()).as_str()));
        let (st, h, body) = request(proxy.port, "HEAD", path_of(&segs[0]), None);
        assert_eq!((st, h["content-length"].as_str(), body.len()), (200, seg0.len().to_string().as_str(), 0));
        assert_eq!(hits.lock().unwrap().len(), before, "repeat reads come from the cache");

        // Audio rendition: init from the same file, sequence IV 0
        let (st, _, body) = request(proxy.port, "GET", path_of(audio_pl), None);
        assert_eq!(st, 200);
        let atext = String::from_utf8(body).unwrap();
        let amap = atext.lines().find(|l| l.starts_with("#EXT-X-MAP:")).unwrap().strip_prefix("#EXT-X-MAP:URI=\"").unwrap().trim_end_matches('"').to_string();
        assert_eq!(request(proxy.port, "GET", path_of(&amap), None).2, init[..34].to_vec());
        assert_eq!(request(proxy.port, "GET", path_of(segment_lines(&atext)[0]), None).2, seg2);

        // Errors: a missing segment, a missing playlist, bad paths, a POST
        let missing = segs[0].replace("seg0.mp4", "nope.mp4");
        assert_eq!(request(proxy.port, "GET", path_of(&missing), None).0, 404);
        assert_eq!(request(proxy.port, "GET", "/p.m3u8?u=http%3A%2F%2F127.0.0.1%3A1%2Fx.m3u8", None).0, 502);
        assert_eq!(request(proxy.port, "GET", "/nothing", None).0, 404);
        assert_eq!(request(proxy.port, "GET", "/s.mp4", None).0, 400);
        assert_eq!(request(proxy.port, "POST", path_of(&segs[0]), None).0, 405);
    }

    #[test]
    fn end_to_end_keep_alive_and_bad_key() {
        let mut routes = Routes::new();
        routes.insert("/m.m3u8".into(), ("application/vnd.apple.mpegurl".into(), b"#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"short.key\"\n#EXTINF:4,\ns.ts\n#EXT-X-KEY:METHOD=AES-128,URI=\"good.key\"\n#EXTINF:4,\nt.ts\n".to_vec()));
        routes.insert("/short.key".into(), ("application/octet-stream".into(), vec![1, 2, 3]));
        routes.insert("/good.key".into(), ("application/octet-stream".into(), KEY.to_vec()));
        routes.insert("/s.ts".into(), ("video/mp2t".into(), vec![0u8; 32]));
        routes.insert("/t.ts".into(), ("video/mp2t".into(), encrypt(&KEY, &sequence_iv(1), b"ts bytes")));
        let (up, _) = upstream(routes);
        let proxy = Proxy::start().unwrap();
        let (st, _, body) = request(proxy.port, "GET", path_of(&proxy.url_for(&format!("http://127.0.0.1:{up}/m.m3u8"))), None);
        assert_eq!(st, 200);
        let text = String::from_utf8(body).unwrap();
        let segs = segment_lines(&text);
        assert!(segs[0].contains("/s.ts?") && segs[1].contains("/s.ts?"));
        // A key that is not 16 bytes: 502, and the connection stays usable for the next request
        let s = TcpStream::connect(("127.0.0.1", proxy.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        write!(w, "GET {} HTTP/1.1\r\nHost: x\r\n\r\n", path_of(segs[0])).unwrap();
        let (st, _, body) = read_reply(&mut r, false);
        assert_eq!(st, 502);
        assert!(String::from_utf8_lossy(&body).contains("not 16"), "{body:?}");
        write!(w, "GET {} HTTP/1.1\r\nHost: x\r\n\r\n", path_of(segs[1])).unwrap();
        let (st, _, body) = read_reply(&mut r, false);
        assert_eq!((st, &body[..]), (200, &b"ts bytes"[..]));
    }

    /// A real DR title with AES-128 HLS (the kind that failed on the TV): needs the network and a Danish IP, and its
    /// master URL in `KANAL_LIVE_ENCRYPTED_MASTER` (from the app's log; none is kept in the repository)
    #[test]
    #[ignore]
    fn live_encrypted_dr_stream_decrypts_to_fmp4() {
        let master = std::env::var("KANAL_LIVE_ENCRYPTED_MASTER").expect("set KANAL_LIVE_ENCRYPTED_MASTER to a master_manifest.m3u8 URL");
        let master = master.as_str();
        let proxy = Proxy::start().unwrap();
        let (st, _, body) = request(proxy.port, "GET", path_of(&proxy.url_for(master)), None);
        assert_eq!(st, 200);
        let text = String::from_utf8(body).unwrap();
        println!("{text}");
        let video = text.lines().filter(|l| l.starts_with("http://127.0.0.1")).next_back().unwrap().to_string();
        let (st, _, body) = request(proxy.port, "GET", path_of(&video), None);
        assert_eq!(st, 200);
        let vtext = String::from_utf8(body).unwrap();
        let map = vtext.lines().find(|l| l.starts_with("#EXT-X-MAP:")).unwrap().strip_prefix("#EXT-X-MAP:URI=\"").unwrap().trim_end_matches('"');
        let (st, _, init) = request(proxy.port, "GET", path_of(map), None);
        assert_eq!(st, 200);
        assert_eq!(&init[4..8], b"ftyp", "init section");
        let first = segment_lines(&vtext)[0];
        let (st, _, seg) = request(proxy.port, "GET", path_of(first), None);
        assert_eq!(st, 200);
        let kind = &seg[4..8];
        assert!([&b"moof"[..], &b"styp"[..], &b"sidx"[..]].contains(&kind), "first box {:?}", String::from_utf8_lossy(kind));
        println!("init {} B, first segment {} B, first box {}", init.len(), seg.len(), String::from_utf8_lossy(kind));
    }
}
