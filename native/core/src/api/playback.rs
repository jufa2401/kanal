//! The streams of a programme or episode, and the user's choices among them (ports of `src/dr/api/playback.ts`
//! and `src/dr/player/choices.ts`, plus the stream selection of `src/dr/player/vod-player.ts`).
//!
//! DR's `GET /account/items/{id}/videos` (account token, device hbbtv, HD-1080) lists the versions of a title:
//!  - HLS v6 with fMP4 segments and audio as a separate track, up to 1080p50 (`Version::hls`)
//!  - a progressive MP4 (`mp4`)
//!  - for some titles also SpokenSubtitles (subtitles read aloud), AudioDescription (synstolkning) and
//!    SignLanguage (tegnsprog) versions
//!  - a programme still on air: HLS v3 with TS segments from the channel's live archive (`ts`)
//!  - WebVTT subtitle files: foreign-language parts only, and Danish for everything
//! Some versions are HLS only with AES-128 encrypted segments; an unencrypted version is taken first if DR has
//! both. Without a login the same list is available from `/items/{id}/videos?...sub=Anonymous` (an addition to
//! the web app, which requires a login; verified to answer without a token).
//!
//! Threading: everything that takes an `Http` blocks on the network: call it from a worker thread, never the
//! UI thread. The pure functions (parsing, choosing) are cheap.

use crate::hls;
use m3u8_rs::{AlternativeMediaType, KeyMethod, Playlist};
use crate::net::Net;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const API: &str = "https://production.dr-massive.com/api";
const VIDEOS: &str = "delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Registered&lang=da";
const VIDEOS_ANONYMOUS: &str = "delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Anonymous&lang=da";
/// Stream addresses are good for a while; a new play asks again after this
pub const VIDEOS_TTL: Duration = Duration::from_secs(2 * 60);

/// Message for a title with no stream this player can play
pub const ONLY_DR: &str = "Denne titel kan kun ses i DR's egen app.";
pub const FAIL_FETCH: &str = "Kunne ikke hente programmet";
pub const FAIL_PLAY: &str = "Programmet kan ikke afspilles lige nu";
pub const FAIL_STALLED: &str = "Programmet står stille";

// ---- HTTP with a login

#[derive(Debug, Clone, PartialEq)]
pub struct HttpError {
    /// 0: no answer (network)
    pub status: u16,
    pub message: String,
}

/// What the API calls need from the network layer. `Net` implements it; tests use a fake.
pub trait Http {
    fn get(&self, url: &str, bearer: Option<&str>) -> Result<String, HttpError>;
    /// A request without body (PUT/DELETE), the reply's body ignored
    fn send(&self, method: &str, url: &str, bearer: Option<&str>) -> Result<(), HttpError>;
}

fn http_error(url: &str, e: ureq::Error) -> HttpError {
    match e {
        ureq::Error::StatusCode(code) => HttpError { status: code, message: format!("{url}: HTTP {code}") },
        e => HttpError { status: 0, message: format!("{url}: {e}") },
    }
}

impl Http for Net {
    fn get(&self, url: &str, bearer: Option<&str>) -> Result<String, HttpError> {
        let mut req = self.agent.get(url);
        if let Some(t) = bearer {
            req = req.header("Authorization", &format!("Bearer {t}"));
        }
        let mut res = req.call().map_err(|e| http_error(url, e))?;
        res.body_mut().with_config().limit(8 * 1024 * 1024).read_to_string().map_err(|e| http_error(url, e))
    }

    fn send(&self, method: &str, url: &str, bearer: Option<&str>) -> Result<(), HttpError> {
        let auth = bearer.map(|t| format!("Bearer {t}"));
        let result = match method {
            "DELETE" => {
                let mut req = self.agent.delete(url);
                if let Some(a) = &auth {
                    req = req.header("Authorization", a);
                }
                req.call().map(|_| ())
            }
            _ => {
                let mut req = self.agent.put(url);
                if let Some(a) = &auth {
                    req = req.header("Authorization", a);
                }
                req.send_empty().map(|_| ())
            }
        };
        result.map_err(|e| http_error(url, e))
    }
}

/// The login, as the account module provides it (`api/auth.ts`: `accountToken`, `profileToken`, `renew`)
pub trait Session {
    /// DR's video lookups want the account token
    fn account_token(&self) -> Option<String>;
    /// Position reports and the user's lists want the profile token
    fn profile_token(&self) -> Option<String>;
    /// Renews the login after a 401; false when it could not
    fn renew(&self) -> bool;
    /// The account token of DR's new platform (`auth::PLATFORM_API`); None: look streams up on the old API only
    fn platform_token(&self) -> Option<String> {
        None
    }
}

/// Not logged in
pub struct NoLogin;

impl Session for NoLogin {
    fn account_token(&self) -> Option<String> {
        None
    }
    fn profile_token(&self) -> Option<String> {
        None
    }
    fn renew(&self) -> bool {
        false
    }
}

/// A request with the login; after a 401 the login is renewed and the request tried once more
fn with_renew<T>(session: &dyn Session, mut request: impl FnMut() -> Result<T, HttpError>) -> Result<T, HttpError> {
    match request() {
        Err(e) if e.status == 401 && session.renew() => request(),
        other => other,
    }
}

// ---- the streams of a title

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleKind {
    /// Only where something else than Danish is spoken
    Foreign,
    /// Everything
    All,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Subtitle {
    pub kind: SubtitleKind,
    pub url: String,
}

/// One of DR's versions of a title (standard, subtitles read aloud, ...); '' = DR has no such stream
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Version {
    /// HLS with fMP4 segments, audio as a separate track
    pub hls: String,
    pub mp4: String,
    /// HLS with TS segments: the live archive of a programme still on air
    pub ts: String,
    /// The `hls` address is of an encrypted version (AES-128 segments; DR had no unencrypted one)
    pub hls_encrypted: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playback {
    pub standard: Version,
    /// The subtitles read aloud
    pub spoken: Version,
    /// Synstolkning: the picture described
    pub described: Version,
    /// Tegnsprog: with a sign language interpreter
    pub signed: Version,
    pub subtitles: Vec<Subtitle>,
}

/// An encrypted version (DR's `drm` field is anything but "None")
fn labelled(v: &Value) -> bool {
    v["drm"].as_str().is_some_and(|d| !d.is_empty() && d != "None")
}

/// The reply of `/videos` as DR sends it: a JSON array of versions. Anything else gives an empty `Playback`.
pub fn to_playback(raw: &Value) -> Playback {
    let mut out = Playback::default();
    let list: Vec<&Value> = raw.as_array().map(|a| a.iter().collect()).unwrap_or_default();
    // Unencrypted versions first, then encrypted ones
    let all = list.iter().filter(|v| !labelled(v)).chain(list.iter().filter(|v| labelled(v)));
    for v in all {
        let Some(url) = v["url"].as_str().filter(|u| !u.is_empty()) else { continue };
        let service = v["accessService"].as_str().unwrap_or("");
        let format = v["format"].as_str().unwrap_or("");
        let version = match service {
            "StandardVideo" => Some(&mut out.standard),
            "SpokenSubtitles" => Some(&mut out.spoken),
            "AudioDescription" => Some(&mut out.described),
            "SignLanguage" => Some(&mut out.signed),
            _ => None,
        };
        if let Some(version) = version {
            if format == "video/hls" && v["containerFormat"].as_str() == Some("TS") {
                if version.ts.is_empty() {
                    version.ts = url.to_string();
                }
            } else if format == "video/hls" && version.hls.is_empty() {
                version.hls = url.to_string();
                version.hls_encrypted = labelled(v);
            } else if format == "video/mp4" && version.mp4.is_empty() {
                version.mp4 = url.to_string();
            }
        }
        if service == "StandardVideo" && out.subtitles.is_empty() {
            for s in v["subtitles"].as_array().into_iter().flatten() {
                let link = s["link"].as_str().unwrap_or("");
                if !link.is_empty() && s["format"].as_str().unwrap_or("").contains("vtt") {
                    let kind = if s["language"].as_str() == Some("ForeignLanguageSubtitles") { SubtitleKind::Foreign } else { SubtitleKind::All };
                    out.subtitles.push(Subtitle { kind, url: link.to_string() });
                }
            }
        }
    }
    out
}

pub fn videos_url(item_id: &str, logged_in: bool) -> String {
    if logged_in {
        format!("{API}/account/items/{item_id}/videos?{VIDEOS}")
    } else {
        format!("{API}/items/{item_id}/videos?{VIDEOS_ANONYMOUS}")
    }
}

const PLATFORM_VIDEOS: &str = "delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Registered&lang=da&geoLocation=dk";

/// The item's watch path on the old API (`/se/<slug>_<id>`), which the new platform's pages share
pub fn old_item_url(item_id: &str) -> String {
    format!("{}/items/{item_id}?device=web_browser&lang=da", crate::api::catalog::API)
}

/// The new platform's page of a watch path: its first entry's item carries the UUID
pub fn platform_page_url(watch_path: &str) -> String {
    format!("{}/page?device=hbbtv&lang=da&geoLocation=dk&sub=Anonymous2&path={}", crate::api::auth::PLATFORM_API, crate::api::http::url_encode(watch_path))
}

pub fn platform_videos_url(uuid: &str) -> String {
    format!("{}/account/items/{uuid}/videos?{PLATFORM_VIDEOS}", crate::api::auth::PLATFORM_API)
}

fn get_json(http: &dyn Http, url: &str) -> Result<Value, HttpError> {
    let text = http.get(url, None)?;
    serde_json::from_str(&text).map_err(|e| HttpError { status: 0, message: format!("{url}: {e}") })
}

/// The new platform's UUID of an old item id (numeric ids map for good: kept for the app's life). Two lookups the
/// first time: the item's watch path on the old API, then that path's page on the new one; the two must agree on
/// the programme (`customId`, DR's production urn), so a re-used path never plays another title. Blocks.
pub fn platform_id(http: &dyn Http, item_id: &str) -> Result<String, HttpError> {
    static IDS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    if let Some(uuid) = IDS.lock().unwrap().as_ref().and_then(|m| m.get(item_id)) {
        return Ok(uuid.clone());
    }
    let missing = |what: &str| HttpError { status: 404, message: format!("{item_id}: {what}") };
    let old = get_json(http, &old_item_url(item_id))?;
    let path = ["watchPath", "path"].iter().filter_map(|k| old[*k].as_str()).find(|p| !p.is_empty()).ok_or_else(|| missing("no path on the old API"))?;
    let page = get_json(http, &platform_page_url(path))?;
    let item = &page["entries"][0]["item"];
    let uuid = item["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(|| missing("no item on the new platform's page"))?;
    let (was, is) = (old["customId"].as_str().unwrap_or(""), item["customId"].as_str().unwrap_or(""));
    if !was.is_empty() && !is.is_empty() && was != is {
        return Err(missing(&format!("the new platform's page is of another programme ({is}, not {was})")));
    }
    IDS.lock().unwrap().get_or_insert_with(HashMap::new).insert(item_id.to_string(), uuid.to_string());
    Ok(uuid.to_string())
}

/// The streams of an item on DR's new platform, with its token. Blocks.
pub fn fetch_platform_playback(http: &dyn Http, session: &dyn Session, item_id: &str) -> Result<Playback, HttpError> {
    let uuid = platform_id(http, item_id)?;
    let url = platform_videos_url(&uuid);
    let text = with_renew(session, || http.get(&url, session.platform_token().as_deref()))?;
    let json: Value = serde_json::from_str(&text).map_err(|e| HttpError { status: 0, message: format!("{url}: {e}") })?;
    Ok(to_playback(&json))
}

impl Playback {
    /// No version has a stream
    pub fn is_empty(&self) -> bool {
        [&self.standard, &self.spoken, &self.described, &self.signed].iter().all(|v| v.hls.is_empty() && v.mp4.is_empty() && v.ts.is_empty())
    }
}

/// Playback info for an item id. With the new platform's token, from there first (the old API's addresses are gone
/// for some titles); that failing or empty, or without the token: the old API, with the account token when logged
/// in, else anonymously. Blocks.
pub fn fetch_playback(http: &dyn Http, session: &dyn Session, item_id: &str) -> Result<Playback, HttpError> {
    if session.platform_token().is_some() {
        match fetch_platform_playback(http, session, item_id) {
            Ok(p) if !p.is_empty() => return Ok(p),
            Ok(_) => crate::log(&format!("playback {item_id}: the new platform lists no stream, asking the old API")),
            Err(e) => crate::log(&format!("playback {item_id}: new platform: {}, asking the old API", e.message)),
        }
    }
    let url = videos_url(item_id, session.account_token().is_some());
    let text = with_renew(session, || http.get(&url, session.account_token().as_deref()))?;
    let json: Value = serde_json::from_str(&text).map_err(|e| HttpError { status: 0, message: format!("{url}: {e}") })?;
    Ok(to_playback(&json))
}

/// `fetch_playback` with the web app's 2 minute cache (a new play of the same title within it asks DR nothing)
#[derive(Default)]
pub struct PlaybackCache {
    entries: Mutex<HashMap<String, (Instant, Playback)>>,
}

impl PlaybackCache {
    pub fn get(&self, http: &dyn Http, session: &dyn Session, item_id: &str) -> Result<Playback, HttpError> {
        let key = format!("{}{}", videos_url(item_id, session.account_token().is_some()), if session.platform_token().is_some() { "#platform" } else { "" });
        if let Some((at, p)) = self.entries.lock().unwrap().get(&key) {
            if at.elapsed() < VIDEOS_TTL {
                return Ok(p.clone());
            }
        }
        let p = fetch_playback(http, session, item_id)?;
        let mut entries = self.entries.lock().unwrap();
        if entries.len() > 50 {
            entries.retain(|_, (at, _)| at.elapsed() < VIDEOS_TTL);
        }
        entries.insert(key, (Instant::now(), p.clone()));
        Ok(p)
    }

    /// Logging in or out changes what DR sends
    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }
}

/// Reports the watched position to DR (whole seconds), so "Se videre" and resuming work on every device.
/// Needs the profile token; the caller drops its cached watched/continue-watching lists afterwards
/// (`forget('/account/profile/watched')`, `forget('continue-watching')` in the web app). Blocks.
pub fn report_position(http: &dyn Http, session: &dyn Session, item_id: &str, seconds: f64) -> Result<(), HttpError> {
    let Some(_) = session.profile_token() else {
        return Err(HttpError { status: 401, message: "ikke logget ind".into() });
    };
    let url = report_url(item_id, seconds);
    with_renew(session, || http.send("PUT", &url, session.profile_token().as_deref()))
}

pub fn report_url(item_id: &str, seconds: f64) -> String {
    format!(
        "{API}/account/profile/watched/{item_id}?position={}&segments=drtv%2Coptedin&lang=da&device=web_browser&sub=Registered",
        seconds.max(0.0).floor() as u64
    )
}

/// A subtitle file's cues. Blocks.
pub fn load_track(http: &dyn Http, url: &str) -> Result<crate::subtitles::SubtitleTrack, HttpError> {
    let text = http.get(url, None)?;
    Ok(crate::subtitles::SubtitleTrack::new(&crate::subtitles::parse_vtt(&text)))
}

// ---- the user's choices (choices.ts)

/// foreign: only where another language than Danish is spoken; all: Danish for everything
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subtitles {
    Off,
    Foreign,
    All,
}

/// DR's access services, one at a time: the subtitles read aloud, synstolkning, tegnsprog, or syn: DR1syn/DR2syn's
/// mix on live (the subtitles read aloud where foreign languages are spoken, synstolkning on Danish programmes)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Off,
    Spoken,
    Described,
    Signed,
    Syn,
}

/// auto: the best DR has up to 1080p, a step lower while the network cannot keep up (on demand); else at most
/// that picture height
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Auto,
    P1080,
    P720,
    P540,
}

impl Subtitles {
    /// The key the web app saves
    pub fn key(self) -> &'static str {
        match self {
            Subtitles::Off => "off",
            Subtitles::Foreign => "foreign",
            Subtitles::All => "all",
        }
    }
    pub fn from_key(s: &str) -> Option<Subtitles> {
        [Subtitles::Off, Subtitles::Foreign, Subtitles::All].into_iter().find(|c| c.key() == s)
    }
    pub fn label(self) -> &'static str {
        match self {
            Subtitles::Off => "Fra",
            Subtitles::Foreign => "Kun fremmedsprog",
            Subtitles::All => "Alle (dansk)",
        }
    }
    /// What shows instead when a wish is not there, best first. Live has no "off" (foreign languages are
    /// subtitled in the picture).
    fn next(self) -> &'static [Subtitles] {
        match self {
            Subtitles::Off => &[Subtitles::Off, Subtitles::Foreign],
            Subtitles::Foreign => &[Subtitles::Foreign, Subtitles::Off],
            Subtitles::All => &[Subtitles::All, Subtitles::Foreign, Subtitles::Off],
        }
    }
}

impl Access {
    pub fn key(self) -> &'static str {
        match self {
            Access::Off => "off",
            Access::Spoken => "spoken",
            Access::Described => "described",
            Access::Signed => "signed",
            Access::Syn => "syn",
        }
    }
    pub fn from_key(s: &str) -> Option<Access> {
        [Access::Off, Access::Spoken, Access::Described, Access::Signed, Access::Syn].into_iter().find(|c| c.key() == s)
    }
    /// DR's own names
    pub fn label(self) -> &'static str {
        match self {
            Access::Off => "Fra",
            Access::Spoken => "Oplæste undertekster",
            Access::Described => "Synstolkning",
            Access::Signed => "Tegnsprogstolkning",
            Access::Syn => "Oplæste undertekster og synstolkning",
        }
    }
    /// DR1syn's mix on demand: synstolkning where the title has it, else the subtitles read aloud
    fn next(self) -> &'static [Access] {
        match self {
            Access::Off => &[Access::Off],
            Access::Spoken => &[Access::Spoken, Access::Syn],
            Access::Described => &[Access::Described, Access::Syn],
            Access::Signed => &[Access::Signed],
            Access::Syn => &[Access::Syn, Access::Described, Access::Spoken],
        }
    }
}

impl Quality {
    pub fn key(self) -> &'static str {
        match self {
            Quality::Auto => "auto",
            Quality::P1080 => "1080",
            Quality::P720 => "720",
            Quality::P540 => "540",
        }
    }
    pub fn from_key(s: &str) -> Option<Quality> {
        [Quality::Auto, Quality::P1080, Quality::P720, Quality::P540].into_iter().find(|c| c.key() == s)
    }
    /// The highest picture height the wished quality plays
    pub fn max_height(self) -> u32 {
        match self {
            Quality::Auto | Quality::P1080 => 1080,
            Quality::P720 => 720,
            Quality::P540 => 540,
        }
    }
}

/// The user's latest wishes, shared by both players: the latest choice, made in either, applies from then on,
/// also to the next title (the caller saves them: keys "subtitles", "access", "choiceLatest", "quality")
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wishes {
    pub subtitles: Subtitles,
    pub access: Access,
    /// Which of the two was chosen last: it wins where a player cannot do both
    pub latest: Latest,
    pub quality: Quality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Latest {
    Subtitles,
    Access,
}

impl Default for Wishes {
    fn default() -> Wishes {
        Wishes { subtitles: Subtitles::Foreign, access: Access::Off, latest: Latest::Access, quality: Quality::Auto }
    }
}

impl Wishes {
    /// From the saved keys (None or unknown: the default)
    pub fn from_saved(subtitles: Option<&str>, access: Option<&str>, latest: Option<&str>, quality: Option<&str>) -> Wishes {
        let d = Wishes::default();
        Wishes {
            subtitles: subtitles.and_then(Subtitles::from_key).unwrap_or(d.subtitles),
            access: access.and_then(Access::from_key).unwrap_or(d.access),
            latest: match latest {
                Some("subtitles") => Latest::Subtitles,
                Some("access") => Latest::Access,
                _ => d.latest,
            },
            quality: quality.and_then(Quality::from_key).unwrap_or(d.quality),
        }
    }
    pub fn wish_subtitles(&mut self, choice: Subtitles) {
        self.subtitles = choice;
        self.latest = Latest::Subtitles;
    }
    pub fn wish_access(&mut self, choice: Access) {
        self.access = choice;
        self.latest = Latest::Access;
    }
    pub fn wish_quality(&mut self, choice: Quality) {
        self.quality = choice;
    }
}

fn closest<T: PartialEq + Copy>(order: &[T], options: &[T]) -> Option<T> {
    order.iter().copied().find(|c| options.contains(c))
}

/// The subtitles to show among the options (never empty: the first option when nothing fits)
pub fn subtitles_for(wish: Subtitles, options: &[Subtitles]) -> Subtitles {
    closest(wish.next(), options).or_else(|| options.first().copied()).unwrap_or(Subtitles::Off)
}

/// The access service to play among the options ('off' when none fits)
pub fn access_for(wish: Access, options: &[Access]) -> Access {
    closest(wish.next(), options).unwrap_or(Access::Off)
}

// ---- choosing what plays (vod-player.ts)

/// Playable: HLS, or an MP4, or the live archive
pub fn playable(v: &Version) -> bool {
    !(v.mp4.is_empty() && v.hls.is_empty() && v.ts.is_empty())
}

/// DR's version of the title for an access service ('off' and 'syn': the standard one)
pub fn version_for(p: &Playback, access: Access) -> &Version {
    match access {
        Access::Spoken => &p.spoken,
        Access::Described => &p.described,
        Access::Signed => &p.signed,
        _ => &p.standard,
    }
}

/// 'off' plus the access services DR has the title with
pub fn access_options(p: &Playback) -> Vec<Access> {
    let mut out = vec![Access::Off];
    if playable(&p.spoken) {
        out.push(Access::Spoken);
    }
    if playable(&p.described) {
        out.push(Access::Described);
    }
    if playable(&p.signed) {
        out.push(Access::Signed);
    }
    out
}

/// 'off' plus the subtitle kinds DR has for the title
pub fn subtitle_options(p: &Playback) -> Vec<Subtitles> {
    let mut out = vec![Subtitles::Off];
    for s in &p.subtitles {
        out.push(match s.kind {
            SubtitleKind::Foreign => Subtitles::Foreign,
            SubtitleKind::All => Subtitles::All,
        });
    }
    out
}

/// The subtitle file for a choice
pub fn subtitle_file(p: &Playback, choice: Subtitles) -> Option<&Subtitle> {
    p.subtitles.iter().find(|s| match (s.kind, choice) {
        (SubtitleKind::Foreign, Subtitles::Foreign) | (SubtitleKind::All, Subtitles::All) => true,
        _ => false,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// HLS with fMP4 segments and separate audio: hand the master to the media server as it is
    Hls,
    Mp4,
    /// HLS with TS segments (the live archive): play the variant for the quality (`ts_variant`) and always set
    /// the start position (a growing playlist may begin at its end)
    Ts,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub url: String,
    pub kind: StreamKind,
    /// Encrypted HLS (AES-128)
    pub encrypted: bool,
}

/// The streams of a version, best first: HLS (up to 1080p50), the MP4, the live archive. `skip_hls`: the HLS
/// failed (the player's `mp4Only`): the MP4 comes first, if the version has one. The UI tries them in order,
/// moving on when the media server reports an error.
pub fn streams(v: &Version, skip_hls: bool) -> Vec<Stream> {
    let mut out = Vec::new();
    if !v.hls.is_empty() && !(skip_hls && !v.mp4.is_empty()) {
        out.push(Stream { url: v.hls.clone(), kind: StreamKind::Hls, encrypted: v.hls_encrypted });
    }
    if !v.mp4.is_empty() {
        out.push(Stream { url: v.mp4.clone(), kind: StreamKind::Mp4, encrypted: false });
    }
    if !v.ts.is_empty() {
        out.push(Stream { url: v.ts.clone(), kind: StreamKind::Ts, encrypted: false });
    }
    out
}

/// Why a title does not play
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    /// Danish, for the info bar
    pub message: String,
    /// OK retries from the last position (false when a retry would not help)
    pub retryable: bool,
}

impl Failure {
    pub fn only_dr() -> Failure {
        Failure { message: ONLY_DR.into(), retryable: false }
    }
    pub fn fetch() -> Failure {
        Failure { message: FAIL_FETCH.into(), retryable: true }
    }
    pub fn play() -> Failure {
        Failure { message: FAIL_PLAY.into(), retryable: true }
    }
    pub fn stalled() -> Failure {
        Failure { message: FAIL_STALLED.into(), retryable: true }
    }
}

/// What a title plays with, for the user's wishes
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// The access service in use (the wish where the title has it)
    pub access: Access,
    /// Streams to try, best first (never empty)
    pub streams: Vec<Stream>,
    /// The subtitles to show (the wish where the title has them)
    pub subtitles: Subtitles,
    pub subtitle_options: Vec<Subtitles>,
    pub access_options: Vec<Access>,
}

/// Resolves a title to what plays: Err(`Failure::only_dr`) when DR's standard version has no stream at all (the
/// web app's check before it starts), else the streams of the version for the wished access service.
pub fn choose(p: &Playback, wishes: &Wishes) -> Result<Choice, Failure> {
    if !playable(&p.standard) {
        return Err(Failure::only_dr());
    }
    let access_options = access_options(p);
    let access = access_for(wishes.access, &access_options);
    let subtitle_options = subtitle_options(p);
    Ok(Choice {
        access,
        streams: streams(version_for(p, access), false),
        subtitles: subtitles_for(wishes.subtitles, &subtitle_options),
        subtitle_options,
        access_options,
    })
}

/// The version for the wished access service, for preparing a start (`wishedVersion`)
pub fn wished_version<'a>(p: &'a Playback, wishes: &Wishes) -> &'a Version {
    version_for(p, access_for(wishes.access, &access_options(p)))
}

// ---- HLS masters (vod-engine.ts / hls.ts): variant choice and the encryption check

#[derive(Debug, Clone, PartialEq)]
pub struct VodVariant {
    pub url: String,
    pub bandwidth: u64,
    pub height: u32,
    /// Frames per second, rounded (0 = not said)
    pub frame_rate: u32,
    pub codecs: String,
    /// Its audio group ('' = audio in the video segments)
    pub audio: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VodMaster {
    pub variants: Vec<VodVariant>,
    /// Audio group -> the playlist of its default rendition
    pub audio: HashMap<String, String>,
}

pub fn parse_master(text: &str, base: &str) -> VodMaster {
    let mut out = VodMaster::default();
    let Ok(Playlist::MasterPlaylist(master)) = hls::parse(text) else { return out };
    for alt in &master.alternatives {
        if let Some(uri) = alt.uri.as_deref().filter(|u| !u.is_empty())
            && alt.media_type == AlternativeMediaType::Audio
            && (alt.default || !out.audio.contains_key(&alt.group_id))
        {
            out.audio.insert(alt.group_id.clone(), hls::resolve(uri, base));
        }
    }
    for v in master.variants.iter().filter(|v| !v.is_i_frame) {
        out.variants.push(VodVariant {
            url: hls::resolve(&v.uri, base),
            bandwidth: v.bandwidth,
            height: v.resolution.map_or(0, |r| r.height as u32),
            frame_rate: v.frame_rate.map_or(0, |f| f.round() as u32),
            codecs: v.codecs.clone().unwrap_or_default(),
            audio: v.audio.clone().unwrap_or_default(),
        });
    }
    out
}

/// The best variant up to max_height (most bandwidth among the highest), the lowest when all are higher
pub fn pick_variant(variants: &[VodVariant], max_height: u32) -> Option<&VodVariant> {
    let mut best: Option<&VodVariant> = None;
    let mut lowest: Option<&VodVariant> = None;
    for v in variants {
        if lowest.is_none_or(|l| v.bandwidth < l.bandwidth) {
            lowest = Some(v);
        }
        if v.height <= max_height && best.is_none_or(|b| v.height > b.height || (v.height == b.height && v.bandwidth > b.bandwidth)) {
            best = Some(v);
        }
    }
    best.or(lowest)
}

/// The variant of a live-archive (TS) master to play for the quality (the web app's `bestStream`)
pub fn ts_variant(master_text: &str, base: &str, max_height: u32) -> Option<VodVariant> {
    pick_variant(&parse_master(master_text, base).variants, max_height).cloned()
}

/// How a media playlist's segments are encrypted
#[derive(Debug, Clone, PartialEq)]
pub enum Encryption {
    None,
    /// AES-128 with the key from EXT-X-KEY: not playable by the media server (fMP4); `hlsproxy` decrypts it
    Aes128,
    /// Another method (SAMPLE-AES, a DRM system): not playable
    Unsupported(String),
}

pub fn playlist_encryption(text: &str) -> Encryption {
    let Ok(Playlist::MediaPlaylist(media)) = hls::parse(text) else { return Encryption::None };
    let mut found = Encryption::None;
    for key in media.segments.iter().filter_map(|s| s.key.as_ref()) {
        match &key.method {
            KeyMethod::None => {}
            KeyMethod::AES128 => found = Encryption::Aes128,
            other => return Encryption::Unsupported(other.to_string()),
        }
    }
    found
}

/// The check before handing an HLS title to the media server: fetches the playlists the quality would play (the
/// picked variant's and its audio's) and fails with `Failure::only_dr` when their encryption is not AES-128.
/// A network failure is `Failure::fetch`. Blocks; DR's stream hosts need no login.
pub fn check_hls(http: &dyn Http, master_url: &str, max_height: u32) -> Result<Encryption, Failure> {
    let text = http.get(master_url, None).map_err(|_| Failure::fetch())?;
    let master = parse_master(&text, master_url);
    let Some(variant) = pick_variant(&master.variants, max_height) else {
        return Err(Failure::play());
    };
    let mut urls = vec![variant.url.clone()];
    if let Some(audio) = master.audio.get(&variant.audio) {
        urls.push(audio.clone());
    }
    let mut found = Encryption::None;
    for url in urls {
        let media = http.get(&url, None).map_err(|_| Failure::fetch())?;
        match playlist_encryption(&media) {
            Encryption::Unsupported(_) => return Err(Failure::only_dr()),
            Encryption::Aes128 => found = Encryption::Aes128,
            Encryption::None => {}
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn video(service: &str, format: &str, container: &str, url: &str, drm: &str) -> Value {
        json!({"accessService": service, "format": format, "containerFormat": container, "url": url, "drm": drm})
    }

    #[test]
    fn standard_hls_and_subtitles() {
        let mut std = video("StandardVideo", "video/hls", "FMP4", "https://x/h.m3u8", "None");
        std["subtitles"] = json!([
            {"format": "text/vtt;charset=utf-8", "language": "DanishLanguageSubtitles", "link": "https://x/da.vtt"},
            {"format": "text/vtt", "language": "ForeignLanguageSubtitles", "link": "https://x/fo.vtt"},
            {"format": "application/ttml+xml", "language": "DanishLanguageSubtitles", "link": "https://x/da.ttml"},
            {"format": "text/vtt", "language": "DanishLanguageSubtitles", "link": ""}
        ]);
        let p = to_playback(&json!([std, video("AudioDescription", "video/hls", "FMP4", "https://x/ad.m3u8", "None")]));
        assert_eq!(p.standard.hls, "https://x/h.m3u8");
        assert!(!p.standard.hls_encrypted);
        assert_eq!(p.described.hls, "https://x/ad.m3u8");
        assert_eq!(
            p.subtitles,
            vec![
                Subtitle { kind: SubtitleKind::All, url: "https://x/da.vtt".into() },
                Subtitle { kind: SubtitleKind::Foreign, url: "https://x/fo.vtt".into() }
            ]
        );
        assert_eq!(access_options(&p), vec![Access::Off, Access::Described]);
        assert_eq!(subtitle_options(&p), vec![Subtitles::Off, Subtitles::All, Subtitles::Foreign]);
    }

    #[test]
    fn unencrypted_first_and_subtitles_from_first_standard_only() {
        let mut enc = video("StandardVideo", "video/hls", "FMP4", "https://x/enc.m3u8", "Aes128");
        enc["subtitles"] = json!([{"format": "text/vtt", "language": "Danish", "link": "https://x/enc.vtt"}]);
        let mut clear = video("StandardVideo", "video/hls", "FMP4", "https://x/clear.m3u8", "None");
        clear["subtitles"] = json!([{"format": "text/vtt", "language": "Danish", "link": "https://x/clear.vtt"}]);
        // Encrypted listed first by DR, but the unencrypted one wins
        let p = to_playback(&json!([enc, clear]));
        assert_eq!(p.standard.hls, "https://x/clear.m3u8");
        assert!(!p.standard.hls_encrypted);
        assert_eq!(p.subtitles.len(), 1);
        assert_eq!(p.subtitles[0].url, "https://x/clear.vtt");
        // Only an encrypted one: taken, flagged
        let p = to_playback(&json!([video("StandardVideo", "video/hls", "FMP4", "https://x/enc.m3u8", "Aes128")]));
        assert_eq!(p.standard.hls, "https://x/enc.m3u8");
        assert!(p.standard.hls_encrypted);
    }

    #[test]
    fn mp4_ts_and_first_wins() {
        let p = to_playback(&json!([
            video("StandardVideo", "video/mp4", "", "https://x/a.mp4", "None"),
            video("StandardVideo", "video/mp4", "", "https://x/b.mp4", "None"),
            video("StandardVideo", "video/hls", "TS", "https://x/archive.m3u8", "None"),
            video("StandardVideo", "video/hls", "FMP4", "https://x/h.m3u8", "None"),
            video("SignLanguage", "video/mp4", "", "https://x/sign.mp4", "None"),
            video("Other", "video/mp4", "", "https://x/other.mp4", "None"),
            {"accessService": "StandardVideo", "format": "video/mp4"}
        ]));
        assert_eq!(p.standard, Version { hls: "https://x/h.m3u8".into(), mp4: "https://x/a.mp4".into(), ts: "https://x/archive.m3u8".into(), hls_encrypted: false });
        assert_eq!(p.signed.mp4, "https://x/sign.mp4");
        assert!(!playable(&p.spoken));
        assert_eq!(access_options(&p), vec![Access::Off, Access::Signed]);
    }

    #[test]
    fn garbage_gives_empty_playback() {
        assert_eq!(to_playback(&json!(null)), Playback::default());
        assert_eq!(to_playback(&json!({"code": 4})), Playback::default());
        assert_eq!(choose(&Playback::default(), &Wishes::default()), Err(Failure::only_dr()));
    }

    #[test]
    fn stream_order_and_fallback() {
        let v = Version { hls: "h".into(), mp4: "m".into(), ts: "t".into(), hls_encrypted: true };
        let kinds = |s: Vec<Stream>| s.into_iter().map(|s| s.url).collect::<Vec<_>>();
        assert_eq!(kinds(streams(&v, false)), ["h", "m", "t"]);
        assert_eq!(kinds(streams(&v, true)), ["m", "t"]);
        // No MP4 to fall back on: the HLS stays
        let only_hls = Version { hls: "h".into(), ..Default::default() };
        assert_eq!(kinds(streams(&only_hls, true)), ["h"]);
        assert!(streams(&v, false)[0].encrypted);
        assert_eq!(streams(&v, false)[2].kind, StreamKind::Ts);
    }

    #[test]
    fn choose_follows_wishes() {
        let p = to_playback(&json!([
            video("StandardVideo", "video/hls", "FMP4", "https://x/s.m3u8", "None"),
            video("AudioDescription", "video/mp4", "", "https://x/d.mp4", "None"),
        ]));
        let mut w = Wishes::default();
        let c = choose(&p, &w).unwrap();
        assert_eq!((c.access, c.streams[0].url.as_str()), (Access::Off, "https://x/s.m3u8"));
        w.wish_access(Access::Described);
        let c = choose(&p, &w).unwrap();
        assert_eq!((c.access, c.streams[0].url.as_str()), (Access::Described, "https://x/d.mp4"));
        // Spoken is not there: syn is not either: off
        w.wish_access(Access::Spoken);
        assert_eq!(choose(&p, &w).unwrap().access, Access::Off);
        // Syn falls back to synstolkning
        w.wish_access(Access::Syn);
        assert_eq!(choose(&p, &w).unwrap().access, Access::Described);
    }

    #[test]
    fn wish_fallbacks() {
        use Subtitles::*;
        assert_eq!(subtitles_for(All, &[Off, Foreign]), Foreign);
        assert_eq!(subtitles_for(All, &[Off]), Off);
        assert_eq!(subtitles_for(Foreign, &[Off, All]), Off);
        assert_eq!(subtitles_for(Off, &[Foreign, All]), Foreign);
        // Nothing fits: the first option
        assert_eq!(subtitles_for(Off, &[All]), All);
        assert_eq!(access_for(Access::Signed, &[Access::Off, Access::Spoken]), Access::Off);
        assert_eq!(access_for(Access::Spoken, &[Access::Off, Access::Spoken]), Access::Spoken);
    }

    #[test]
    fn wishes_saved_and_latest() {
        let d = Wishes::default();
        assert_eq!((d.subtitles, d.access, d.latest, d.quality), (Subtitles::Foreign, Access::Off, Latest::Access, Quality::Auto));
        let mut w = Wishes::from_saved(Some("all"), Some("junk"), Some("subtitles"), Some("720"));
        assert_eq!((w.subtitles, w.access, w.latest, w.quality), (Subtitles::All, Access::Off, Latest::Subtitles, Quality::P720));
        w.wish_access(Access::Signed);
        assert_eq!(w.latest, Latest::Access);
        w.wish_subtitles(Subtitles::Off);
        assert_eq!(w.latest, Latest::Subtitles);
        assert_eq!(Quality::Auto.max_height(), 1080);
        assert_eq!(Quality::P540.max_height(), 540);
        assert_eq!(Access::Spoken.label(), "Oplæste undertekster");
        assert_eq!(Subtitles::Foreign.label(), "Kun fremmedsprog");
        for a in [Access::Off, Access::Spoken, Access::Described, Access::Signed, Access::Syn] {
            assert_eq!(Access::from_key(a.key()), Some(a));
        }
    }

    #[test]
    fn subtitle_file_for_choice() {
        let p = Playback {
            subtitles: vec![Subtitle { kind: SubtitleKind::Foreign, url: "f".into() }, Subtitle { kind: SubtitleKind::All, url: "a".into() }],
            ..Default::default()
        };
        assert_eq!(subtitle_file(&p, Subtitles::All).unwrap().url, "a");
        assert_eq!(subtitle_file(&p, Subtitles::Foreign).unwrap().url, "f");
        assert!(subtitle_file(&p, Subtitles::Off).is_none());
    }

    const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:6\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio_low\",NAME=\"Dansk\",LANGUAGE=\"da\",DEFAULT=YES,URI=\"a128.m3u8\"\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio_medium\",NAME=\"Dansk\",LANGUAGE=\"da\",DEFAULT=YES,URI=\"a192.m3u8\"\n\
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Dansk\",URI=\"s.m3u8\"\n\
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,RESOLUTION=1920x1080,URI=\"i.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=712551,FRAME-RATE=25.000,CODECS=\"avc1.42C01E,mp4a.40.2\",RESOLUTION=640x360,AUDIO=\"audio_low\"\nv500.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=4192958,FRAME-RATE=50.000,CODECS=\"avc1.640029,mp4a.40.2\",RESOLUTION=1280x720,AUDIO=\"audio_medium\"\nv3500.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=6455710,FRAME-RATE=50.000,CODECS=\"avc1.640029,mp4a.40.2\",RESOLUTION=1920x1080,AUDIO=\"audio_medium\"\nv5500.m3u8\n";

    #[test]
    fn master_variants_audio_and_pick() {
        let base = "https://h.net/a/master.m3u8?token=1";
        let m = parse_master(MASTER, base);
        assert_eq!(m.variants.len(), 3);
        assert_eq!(m.variants[2].url, "https://h.net/a/v5500.m3u8");
        assert_eq!((m.variants[1].height, m.variants[1].frame_rate, m.variants[1].audio.as_str()), (720, 50, "audio_medium"));
        assert_eq!(m.audio["audio_medium"], "https://h.net/a/a192.m3u8");
        assert!(!m.audio.contains_key("subs"));
        assert_eq!(pick_variant(&m.variants, 1080).unwrap().height, 1080);
        assert_eq!(pick_variant(&m.variants, 720).unwrap().height, 720);
        assert_eq!(pick_variant(&m.variants, 100).unwrap().height, 360);
        assert!(pick_variant(&[], 1080).is_none());
        assert_eq!(ts_variant(MASTER, base, 540).unwrap().url, "https://h.net/a/v500.m3u8");
    }

    #[test]
    fn encryption_methods() {
        // (m3u8-rs hangs a key on the segment after it: every key line here is followed by one)
        let pl = |keys: &str| format!("#EXTM3U\n#EXT-X-TARGETDURATION:6\n{keys}#EXTINF:6,\na.ts\n");
        assert_eq!(playlist_encryption("#EXTM3U\n#EXTINF:6,\na.ts\n"), Encryption::None);
        assert_eq!(playlist_encryption(&pl("#EXT-X-KEY:METHOD=NONE\n")), Encryption::None);
        assert_eq!(playlist_encryption(&pl("#EXT-X-KEY:METHOD=AES-128,URI=\"https://k/1\",IV=0x01\n")), Encryption::Aes128);
        assert_eq!(playlist_encryption(&pl("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\n")), Encryption::Unsupported("SAMPLE-AES".into()));
        assert_eq!(
            playlist_encryption(&format!("{}#EXT-X-KEY:METHOD=ISO-23001-7,URI=\"k\"\n#EXTINF:6,\nb.ts\n", pl("#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n"))),
            Encryption::Unsupported("ISO-23001-7".into())
        );
        // A playlist without the #EXTM3U line is still read
        assert_eq!(playlist_encryption("#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:6,\na.ts\n"), Encryption::Aes128);
    }

    /// Answers by URL, remembers what was asked
    struct Fake {
        pages: HashMap<String, Result<String, u16>>,
        asked: RefCell<Vec<(String, Option<String>)>>,
        puts: RefCell<Vec<(String, Option<String>)>>,
        /// 401 on the first GET with the old token
        stale: RefCell<bool>,
    }

    impl Fake {
        fn new(pages: &[(&str, &str)]) -> Fake {
            Fake {
                pages: pages.iter().map(|(u, b)| (u.to_string(), Ok(b.to_string()))).collect(),
                asked: Default::default(),
                puts: Default::default(),
                stale: RefCell::new(false),
            }
        }
    }

    impl Http for Fake {
        fn get(&self, url: &str, bearer: Option<&str>) -> Result<String, HttpError> {
            self.asked.borrow_mut().push((url.to_string(), bearer.map(|s| s.to_string())));
            if *self.stale.borrow() && bearer == Some("old") {
                return Err(HttpError { status: 401, message: "401".into() });
            }
            match self.pages.get(url) {
                Some(Ok(b)) => Ok(b.clone()),
                Some(Err(c)) => Err(HttpError { status: *c, message: format!("HTTP {c}") }),
                None => Err(HttpError { status: 404, message: "404".into() }),
            }
        }
        fn send(&self, method: &str, url: &str, bearer: Option<&str>) -> Result<(), HttpError> {
            assert_eq!(method, "PUT");
            self.puts.borrow_mut().push((url.to_string(), bearer.map(|s| s.to_string())));
            if *self.stale.borrow() && bearer == Some("old") {
                return Err(HttpError { status: 401, message: "401".into() });
            }
            Ok(())
        }
    }

    struct Login {
        token: RefCell<String>,
        renewed: RefCell<u32>,
    }

    impl Session for Login {
        fn account_token(&self) -> Option<String> {
            Some(self.token.borrow().clone())
        }
        fn profile_token(&self) -> Option<String> {
            Some(self.token.borrow().clone())
        }
        fn renew(&self) -> bool {
            *self.renewed.borrow_mut() += 1;
            *self.token.borrow_mut() = "new".into();
            true
        }
    }

    const VIDEOS_JSON: &str = r#"[{"accessService":"StandardVideo","format":"video/hls","containerFormat":"FMP4","url":"https://x/h.m3u8","drm":"None"}]"#;

    #[test]
    fn fetch_anonymous_and_logged_in_urls() {
        let anon = videos_url("123", false);
        assert_eq!(anon, "https://production.dr-massive.com/api/items/123/videos?delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Anonymous&lang=da");
        let logged = videos_url("123", true);
        assert!(logged.starts_with("https://production.dr-massive.com/api/account/items/123/videos?delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Registered"));
        let http = Fake::new(&[(&anon, VIDEOS_JSON)]);
        let p = fetch_playback(&http, &NoLogin, "123").unwrap();
        assert_eq!(p.standard.hls, "https://x/h.m3u8");
        assert_eq!(http.asked.borrow()[0].1, None);
    }

    /// Different account and profile tokens, to see which one a call sends
    struct TwoTokens;

    impl Session for TwoTokens {
        fn account_token(&self) -> Option<String> {
            Some("ACC".into())
        }
        fn profile_token(&self) -> Option<String> {
            Some("PROF".into())
        }
        fn renew(&self) -> bool {
            false
        }
    }

    #[test]
    fn logged_in_lookup_is_the_web_apps_with_the_account_token_logged_out_is_anonymous() {
        // playback.ts: GET /account/items/{id}/videos?<VIDEOS> with the ACCOUNT token
        let logged = "https://production.dr-massive.com/api/account/items/7/videos?delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Registered&lang=da";
        let anon = "https://production.dr-massive.com/api/items/7/videos?delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Anonymous&lang=da";
        let http = Fake::new(&[(logged, VIDEOS_JSON), (anon, VIDEOS_JSON)]);
        fetch_playback(&http, &TwoTokens, "7").unwrap();
        fetch_playback(&http, &NoLogin, "7").unwrap();
        let asked = http.asked.borrow();
        assert_eq!(asked[0], (logged.to_string(), Some("ACC".to_string())));
        assert_eq!(asked[1], (anon.to_string(), None));
        drop(asked);
        // The position report is the profile's: the profile token
        report_position(&http, &TwoTokens, "7", 10.0).unwrap();
        assert_eq!(http.puts.borrow()[0].1.as_deref(), Some("PROF"));
        // A logged-in and a logged-out look are kept apart in the 2 minute cache
        let cache = PlaybackCache::default();
        cache.get(&http, &NoLogin, "7").unwrap();
        cache.get(&http, &TwoTokens, "7").unwrap();
        cache.get(&http, &TwoTokens, "7").unwrap();
        let urls: Vec<_> = http.asked.borrow().iter().skip(2).map(|a| a.0.clone()).collect();
        assert_eq!(urls, [anon, logged]);
    }

    /// Logged in with a token of the new platform too
    struct Platform;

    impl Session for Platform {
        fn account_token(&self) -> Option<String> {
            Some("ACC".into())
        }
        fn profile_token(&self) -> Option<String> {
            Some("PROF".into())
        }
        fn renew(&self) -> bool {
            false
        }
        fn platform_token(&self) -> Option<String> {
            Some("PLAT".into())
        }
    }

    const NEW_VIDEOS_JSON: &str = r#"[{"accessService":"StandardVideo","format":"video/hls","containerFormat":"FMP4","url":"https://new/h.m3u8","drm":"None"}]"#;

    /// The old API's item and the new platform's page of its watch path (`custom`: the page's programme urn)
    fn platform_pages(id: &str, custom: &str) -> Vec<(String, String)> {
        let path = format!("/se/titel_{id}");
        vec![
            (old_item_url(id), format!(r#"{{"id":"{id}","path":"/episode/titel_{id}","watchPath":"{path}","customId":"urn:x:{id}"}}"#)),
            (platform_page_url(&path), format!(r#"{{"entries":[{{"item":{{"id":"uuid-{id}","customId":"{custom}"}}}}]}}"#)),
            (platform_videos_url(&format!("uuid-{id}")), NEW_VIDEOS_JSON.into()),
            (videos_url(id, true), VIDEOS_JSON.into()),
        ]
    }

    fn fake_of(pages: &[(String, String)]) -> Fake {
        Fake::new(&pages.iter().map(|(u, b)| (u.as_str(), b.as_str())).collect::<Vec<_>>())
    }

    #[test]
    fn with_the_new_platforms_token_streams_come_from_there_by_uuid() {
        assert_eq!(platform_page_url("/se/a_1"), "https://api.drtv-platform.dr.dk/api/page?device=hbbtv&lang=da&geoLocation=dk&sub=Anonymous2&path=%2Fse%2Fa_1");
        assert_eq!(platform_videos_url("u"), "https://api.drtv-platform.dr.dk/api/account/items/u/videos?delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Registered&lang=da&geoLocation=dk");
        let http = fake_of(&platform_pages("9101", "urn:x:9101"));
        let p = fetch_playback(&http, &Platform, "9101").unwrap();
        assert_eq!(p.standard.hls, "https://new/h.m3u8");
        let asked = http.asked.borrow().clone();
        assert_eq!(asked.last().unwrap(), &(platform_videos_url("uuid-9101"), Some("PLAT".to_string())));
        // The id's UUID is kept: the next lookup asks only for the videos
        fetch_playback(&http, &Platform, "9101").unwrap();
        assert_eq!(http.asked.borrow().len(), asked.len() + 1);
        // Without the token: the old API, as before
        let http = fake_of(&platform_pages("9102", "urn:x:9102"));
        assert_eq!(fetch_playback(&http, &TwoTokens, "9102").unwrap().standard.hls, "https://x/h.m3u8");
        assert_eq!(http.asked.borrow().len(), 1);
    }

    #[test]
    fn the_old_api_is_asked_when_the_new_platform_fails_or_has_another_programme() {
        // The new platform's page is of another programme: not played from there
        let http = fake_of(&platform_pages("9103", "urn:x:other"));
        assert_eq!(fetch_playback(&http, &Platform, "9103").unwrap().standard.hls, "https://x/h.m3u8");
        // Its videos failing
        let mut pages = platform_pages("9104", "urn:x:9104");
        pages.retain(|(u, _)| *u != platform_videos_url("uuid-9104"));
        assert_eq!(fetch_playback(&fake_of(&pages), &Platform, "9104").unwrap().standard.hls, "https://x/h.m3u8");
        // Listing nothing
        let mut pages = platform_pages("9105", "urn:x:9105");
        pages[2].1 = "[]".into();
        assert_eq!(fetch_playback(&fake_of(&pages), &Platform, "9105").unwrap().standard.hls, "https://x/h.m3u8");
    }

    #[test]
    fn fetch_renews_once_after_401() {
        let url = videos_url("9", true);
        let http = Fake::new(&[(&url, VIDEOS_JSON)]);
        *http.stale.borrow_mut() = true;
        let login = Login { token: RefCell::new("old".into()), renewed: RefCell::new(0) };
        let p = fetch_playback(&http, &login, "9").unwrap();
        assert_eq!(p.standard.hls, "https://x/h.m3u8");
        assert_eq!(*login.renewed.borrow(), 1);
        let asked: Vec<_> = http.asked.borrow().iter().map(|a| a.1.clone().unwrap()).collect();
        assert_eq!(asked, ["old", "new"]);
    }

    #[test]
    fn fetch_errors() {
        let url = videos_url("1", false);
        let bad = Fake::new(&[(&url, "not json")]);
        assert!(fetch_playback(&bad, &NoLogin, "1").is_err());
        let missing = Fake::new(&[]);
        assert_eq!(fetch_playback(&missing, &NoLogin, "1").unwrap_err().status, 404);
    }

    #[test]
    fn cache_keeps_for_ttl() {
        let url = videos_url("5", false);
        let http = Fake::new(&[(&url, VIDEOS_JSON)]);
        let cache = PlaybackCache::default();
        cache.get(&http, &NoLogin, "5").unwrap();
        cache.get(&http, &NoLogin, "5").unwrap();
        assert_eq!(http.asked.borrow().len(), 1);
        cache.clear();
        cache.get(&http, &NoLogin, "5").unwrap();
        assert_eq!(http.asked.borrow().len(), 2);
    }

    #[test]
    fn report_position_url_and_login() {
        assert_eq!(
            report_url("77", 123.9),
            "https://production.dr-massive.com/api/account/profile/watched/77?position=123&segments=drtv%2Coptedin&lang=da&device=web_browser&sub=Registered"
        );
        let http = Fake::new(&[]);
        assert_eq!(report_position(&http, &NoLogin, "77", 5.0).unwrap_err().status, 401);
        assert!(http.puts.borrow().is_empty());
        *http.stale.borrow_mut() = true;
        let login = Login { token: RefCell::new("old".into()), renewed: RefCell::new(0) };
        report_position(&http, &login, "77", 61.2).unwrap();
        let puts = http.puts.borrow();
        assert_eq!(puts.len(), 2);
        assert!(puts[1].0.contains("position=61"));
        assert_eq!(puts[1].1.as_deref(), Some("new"));
    }

    #[test]
    fn check_hls_flags_unsupported_encryption() {
        let base = "https://h.net/a/master.m3u8";
        let ok_media = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://k/1\"\n#EXTINF:6,\ns.m4s\n";
        let http = Fake::new(&[(base, MASTER), ("https://h.net/a/v5500.m3u8", ok_media), ("https://h.net/a/a192.m3u8", "#EXTM3U\n")]);
        assert_eq!(check_hls(&http, base, 1080), Ok(Encryption::Aes128));
        // The audio playlist is checked too
        let drm_audio = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://k\"\n#EXTINF:6,\ns.m4s\n";
        let http = Fake::new(&[(base, MASTER), ("https://h.net/a/v5500.m3u8", "#EXTM3U\n"), ("https://h.net/a/a192.m3u8", drm_audio)]);
        assert_eq!(check_hls(&http, base, 1080), Err(Failure::only_dr()));
        assert_eq!(Failure::only_dr().message, "Denne titel kan kun ses i DR's egen app.");
        // A playlist that cannot be fetched
        let http = Fake::new(&[(base, MASTER)]);
        assert_eq!(check_hls(&http, base, 1080), Err(Failure::fetch()));
        // A master with no variants
        let http = Fake::new(&[(base, "#EXTM3U\n")]);
        assert_eq!(check_hls(&http, base, 1080), Err(Failure::play()));
    }

    #[test]
    fn load_track_parses_vtt() {
        let http = Fake::new(&[("https://x/a.vtt", "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHej\n")]);
        let t = load_track(&http, "https://x/a.vtt").unwrap();
        assert_eq!(t.text_at(1.5), Some("Hej"));
    }
}
