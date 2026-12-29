//! DR's TV login: the OAuth device flow (RFC 8628), port of src/dr/api/auth.ts. The TV shows a code, the user
//! approves it on a phone at dr.dk/aktiver, and the tokens are stored on the TV only. It uses login-legacy.dr.dk
//! (login.dr.dk's certificate chain is not trusted by the TV).
//!
//! A login lasts until the user logs out: tokens are renewed well before they expire (at start, hourly while the
//! app runs, and after a 401). A renewal that fails on the network keeps the session for the next try; only DR
//! refusing the refresh token ends it.
//!
//! DR's catalogue tokens come from DR's new backend (`API`, api.drtv-platform.dr.dk), whose `/authorization/exchange`
//! takes the TV login's OIDC tokens (verified 2026-12-14, issue #1). They are renewed as DR's web app renews them: an
//! OIDC refresh and a new exchange. The new backend's `/authorization/refresh` is not used (not verified there).
//! A saved session from before the move holds the old backend's tokens, which the new one refuses: `Session::api`
//! says which backend a session's tokens are from, and one that is not `API`'s is renewed at once (`renew_if_due`).
//!
//! Everything here blocks: call it from a worker thread. `begin_login` and `keep_alive` start their own
//! threads and talk to the UI through a channel / a callback.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::http::{self, Http, HttpError, Method};
use super::store::{Store, keys};

pub const OIDC: &str = "https://login-legacy.dr.dk/oidc";
/// DR's new backend, which the DR TV web app runs on (issue #1). It knows items by UUID and takes only its own tokens,
/// from its own `/authorization/exchange`; the old backend's (production.dr-massive.com) get 401 there.
pub const API: &str = "https://api.drtv-platform.dr.dk/api";
/// The environment variable with the OAuth client id of DR's TV login. The id is not in the source: it is read when
/// the app starts and, failing that, compiled in from the same variable at build time (the TV app has no environment
/// of its own, so its build must have it set). Without it the app works logged out and the login says so.
pub const CLIENT_ID_ENV: &str = "KANAL_DR_CLIENT_ID";

/// The client id this build uses: the variable at run time first, then the one compiled in; blank counts as unset
pub fn configured_client_id() -> Option<String> {
    pick_client_id(std::env::var(CLIENT_ID_ENV).ok().as_deref(), option_env!("KANAL_DR_CLIENT_ID"))
}

fn pick_client_id(runtime: Option<&str>, built: Option<&str>) -> Option<String> {
    [runtime, built].into_iter().flatten().map(str::trim).find(|id| !id.is_empty()).map(String::from)
}
pub const SCOPE: &str = "openid offline_access profile email roles tracking";
pub const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// DR issues catalogue tokens per device type; this is the TV type
pub const DEVICE: &str = "hbbtv";
/// A token is renewed when half its lifetime, or at most this, is left
pub const RENEW_MAX_MS: i64 = 10 * 60 * 60 * 1000;
pub const KEEP_ALIVE_MS: u64 = 60 * 60 * 1000;
/// RFC 8628: wait 5 s more after each slow_down
pub const SLOW_DOWN_MS: u64 = 5000;
/// account.ts: a code with less left than this is not shown again, a new one is asked for
pub const MIN_LEFT_MS: i64 = 60 * 1000;

/// Danish texts of the login page (views/account.ts)
pub mod text {
    pub const TITLE_LOGIN: &str = "Log ind med din DR-konto";
    pub const TITLE_LOGGED_IN: &str = "Du er logget ind";
    pub const LOGGED_IN: &str = "Du er logget ind med din DR-konto på dette TV. Login gemmes, indtil du logger ud (under logoet øverst til venstre).";
    pub const FETCHING: &str = "Henter en kode …";
    pub const WAITING: &str = "Venter på, at du godkender …";
    pub const NEW_CODE: &str = "Ny kode";
    pub const TRY_AGAIN: &str = "Prøv igen";
    pub const QR_CAPTION: &str = "Eller scan koden med telefonens kamera";
    pub const NO_CODE: &str = "Kunne ikke hente en kode. Tjek netværket.";
    pub const OLD_CODE: &str = "Den gamle kode virker ikke længere. Brug den nye kode.";
    pub const DENIED: &str = "Login blev afvist på dr.dk.";
    pub const NOT_WORKING: &str = "Login virker ikke lige nu.";
    /// Toast when DR ends the login (main.ts)
    pub const ENDED: &str = "DR har afsluttet dit login. Log ind igen fra logoet øverst til venstre.";
    pub const LOGGED_OUT: &str = "Du er logget ud.";
    /// Toast on a play/list action when logged out
    pub const LOGIN_FOR_LIST: &str = "Log ind for at bruge Min liste.";
    pub const LOGIN_TO_PLAY: &str = "Log ind for at afspille";
}

/// The 4 s window in which the second press confirms (logout in the logo's list, 0 to remove a tile)
pub const CONFIRM_MS: i64 = 4000;

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceCode {
    pub device_code: String,
    /// What the user types, e.g. "ABCD-EFGH"
    pub user_code: String,
    /// Where they type it (dr.dk/aktiver)
    pub uri: String,
    /// The same address with the code filled in (for a QR code)
    pub uri_complete: String,
    /// ms since the epoch
    pub expires_at: i64,
    pub interval_ms: u64,
}

impl DeviceCode {
    /// Still worth showing (more than a minute left)
    pub fn usable(&self, now: i64) -> bool {
        self.expires_at - now > MIN_LEFT_MS
    }

    /// "dr.dk/aktiver" for "https://www.dr.dk/aktiver": what the page says to go to
    pub fn site(&self) -> String {
        let rest = self.uri.strip_prefix("https://").or_else(|| self.uri.strip_prefix("http://")).unwrap_or(&self.uri);
        rest.strip_prefix("www.").unwrap_or(rest).to_string()
    }

    /// "Gå til dr.dk/aktiver på din telefon eller computer, og skriv koden:"
    pub fn instruction(&self) -> String {
        format!("Gå til {} på din telefon eller computer, og skriv koden:", self.site())
    }

    /// "Koden gælder i 9:41"
    pub fn countdown(&self, now: i64) -> String {
        format!("Koden gælder i {}", clock(((self.expires_at - now) as f64 / 1000.0).round() as i64))
    }
}

/// time.ts `clock`: 1:05:09 or 5:09
pub fn clock(seconds: i64) -> String {
    let s = seconds.max(0);
    let (hours, min) = (s / 3600, s / 60 % 60);
    if hours > 0 { format!("{hours}:{min:02}:{:02}", s % 60) } else { format!("{min}:{:02}", s % 60) }
}

/// One of DR's catalogue tokens. Serialised as the web app's Token ({value, issued, expires, refreshable}).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub value: String,
    pub issued: i64,
    pub expires: i64,
    pub refreshable: bool,
}

/// The saved login ('session' in the store, same JSON as the web app's)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// Renews the login itself (OIDC)
    pub refresh_token: String,
    /// DR's catalogue tokens: the account, and its profile
    pub account: Option<Token>,
    pub profile: Option<Token>,
    #[serde(default)]
    pub profile_id: String,
    /// The profile's name as DR shows it ('' until known)
    #[serde(default)]
    pub name: String,
    /// The backend the catalogue tokens are from: `API` once they come from its exchange. Missing (''), as in a
    /// session saved before the move to the new backend: the old backend's tokens, renewed at once. (A marker rather
    /// than reading the tokens' JWT `iss`, so tokens need not be decoded.) Not in the web app's session JSON.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api: String,
}

impl Session {
    /// The tokens are the new backend's (`API`): not a session saved before the move
    pub fn on_api(&self) -> bool {
        self.api == API
    }
}

/// Why waiting for the user ended without a login
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginFailure {
    Expired,
    Denied,
    Cancelled,
    Failed,
}

impl LoginFailure {
    /// The web app's word for it
    pub fn as_str(self) -> &'static str {
        match self {
            LoginFailure::Expired => "expired",
            LoginFailure::Denied => "denied",
            LoginFailure::Cancelled => "cancelled",
            LoginFailure::Failed => "failed",
        }
    }

    /// The status line the login page shows (None: nothing to show, e.g. cancelled). `Expired` is not an error
    /// there: a new code is asked for at once and `text::OLD_CODE` shown with it.
    pub fn message(self) -> Option<&'static str> {
        match self {
            LoginFailure::Expired => Some(text::OLD_CODE),
            LoginFailure::Denied => Some(text::DENIED),
            LoginFailure::Failed => Some(text::NOT_WORKING),
            LoginFailure::Cancelled => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollStep {
    Wait,
    Slower,
    Fail(LoginFailure),
}

/// No answer, DR in trouble, or DR asking for fewer requests: the login's code and tokens are still good
fn passes(e: &HttpError) -> bool {
    e.status == 0 || e.status == 429 || e.status >= 500
}

/// What a token-endpoint error means while the code awaits approval. DR answers authorization_pending while
/// waiting, and invalid_grant for a code that can no longer be used (approved with another account, used up),
/// which needs a new code. `"network"` is what a request that got no answer is.
pub fn poll_step(error: &str) -> PollStep {
    match error {
        "authorization_pending" | "network" => PollStep::Wait,
        "slow_down" => PollStep::Slower,
        "expired_token" | "invalid_grant" => PollStep::Fail(LoginFailure::Expired),
        "access_denied" => PollStep::Fail(LoginFailure::Denied),
        _ => PollStep::Fail(LoginFailure::Failed),
    }
}

fn text_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

/// `toDeviceCode`: DR's /device/authorize reply
pub fn to_device_code(raw: &Value, now: i64) -> Option<DeviceCode> {
    let device_code = text_of(raw, "device_code");
    let user_code = text_of(raw, "user_code");
    let uri = text_of(raw, "verification_uri");
    if device_code.is_empty() || user_code.is_empty() {
        return None;
    }
    let complete = text_of(raw, "verification_uri_complete");
    let secs = |key: &str, default: f64| raw[key].as_f64().filter(|n| *n > 0.0).unwrap_or(default);
    Some(DeviceCode {
        device_code,
        user_code,
        uri_complete: if complete.is_empty() { uri.clone() } else { complete },
        uri,
        expires_at: now + (secs("expires_in", 600.0) * 1000.0) as i64,
        interval_ms: (secs("interval", 5.0) * 1000.0) as u64,
    })
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Tokens {
    pub account: Option<Token>,
    pub profile: Option<Token>,
    pub profile_id: String,
}

/// DR's token list (or one token), in either field spelling (PascalCase or camelCase)
pub fn to_tokens(raw: &Value, now: i64) -> Tokens {
    let list: Vec<&Value> = match raw {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Tokens::default();
    for r in list {
        let value = ["Token", "value"].iter().filter_map(|k| r[*k].as_str()).find(|s| !s.is_empty());
        let Some(value) = value else { continue };
        let expires = ["Expires", "expirationDate"].iter().filter_map(|k| r[*k].as_str()).find(|s| !s.is_empty()).and_then(parse_iso_ms);
        let token = Token {
            value: value.to_string(),
            issued: now,
            expires: expires.unwrap_or(now + RENEW_MAX_MS),
            refreshable: r["IsRefreshable"] == true || r["refreshable"] == true,
        };
        let kind = ["TokenType", "type"].iter().filter_map(|k| r[*k].as_str()).find(|s| !s.is_empty()).unwrap_or("");
        if kind == "UserProfile" {
            out.profile = Some(token);
            out.profile_id = ["profileId", "ProfileId"].iter().filter_map(|k| r[*k].as_str()).find(|s| !s.is_empty()).unwrap_or("").to_string();
        } else {
            out.account = Some(token);
        }
    }
    out
}

/// A token is due for renewal when it is missing, or when half its lifetime, or at most RENEW_MAX_MS, is left
pub fn needs_renew(token: Option<&Token>, now: i64) -> bool {
    let Some(t) = token else { return true };
    let margin = RENEW_MAX_MS.min((t.expires - t.issued) / 2);
    t.expires - now < margin
}

/// `Date.parse` of DR's ISO times (one parser for the app: `danish_time::parse_iso`)
pub use crate::danish_time::parse_iso as parse_iso_ms;

/// What the login worker tells the UI
#[derive(Debug, Clone, PartialEq)]
pub enum LoginEvent {
    /// The code to show (and draw `uri_complete` as a QR code)
    Code(DeviceCode),
    /// No code could be had: show this message and "Prøv igen"
    CodeFailed(String),
    /// The wait ended: Ok = logged in (tokens saved), else why not
    Finished(Result<(), LoginFailure>),
}

/// A running login: read `events` (try_recv on each frame). Dropping it, or `cancel`, ends the wait at its next
/// check (the 'wait' number of account.ts).
pub struct LoginHandle {
    pub events: Receiver<LoginEvent>,
    cancel: Arc<AtomicBool>,
}

impl LoginHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl Drop for LoginHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Stops the hourly renewal when dropped
pub struct KeepAlive {
    stop: Arc<AtomicBool>,
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

type Callback = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    store: Arc<Store>,
    http: Arc<dyn Http>,
    session: Mutex<Option<Session>>,
    /// Renewals run one at a time; a caller that waited for another's renewal does not renew again
    renew_lock: Mutex<()>,
    renewals: AtomicU64,
    /// The tokens of an approved login whose exchange has not worked yet, with its device code: DR gives them once, and
    /// the login page may be left and come back to meanwhile. In memory only
    approved: Mutex<Option<(String, Value)>>,
    on_ended: Mutex<Option<Callback>>,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    sleep: Box<dyn Fn(Duration) + Send + Sync>,
    /// DR's OAuth client id (`CLIENT_ID_ENV`); None: logging in and renewing are not possible
    client_id: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The login: cheap to clone (shared state), safe to use from any thread
#[derive(Clone)]
pub struct Auth {
    inner: Arc<Inner>,
}

fn bearer(token: Option<String>) -> Vec<(String, String)> {
    token.map(|t| vec![("Authorization".to_string(), format!("Bearer {t}"))]).unwrap_or_default()
}

impl Auth {
    /// The real thing: the system clock, real sleeps. The saved session is loaded from the store.
    pub fn new(store: Arc<Store>, http: Arc<dyn Http>) -> Auth {
        Auth::with(store, http, Box::new(now_ms), Box::new(std::thread::sleep))
    }

    /// For tests: another clock and sleep
    pub fn with(store: Arc<Store>, http: Arc<dyn Http>, clock: Box<dyn Fn() -> i64 + Send + Sync>, sleep: Box<dyn Fn(Duration) + Send + Sync>) -> Auth {
        #[cfg(not(test))]
        let client_id = configured_client_id();
        #[cfg(test)]
        let client_id = Some(tests::TEST_CLIENT_ID.to_string());
        Auth::with_client_id(store, http, clock, sleep, client_id)
    }

    /// As `with`, with a given client id (None: not configured)
    pub fn with_client_id(
        store: Arc<Store>,
        http: Arc<dyn Http>,
        clock: Box<dyn Fn() -> i64 + Send + Sync>,
        sleep: Box<dyn Fn(Duration) + Send + Sync>,
        client_id: Option<String>,
    ) -> Auth {
        let session = store.load::<Session>(keys::SESSION);
        Auth {
            inner: Arc::new(Inner {
                store,
                http,
                session: Mutex::new(session),
                renew_lock: Mutex::new(()),
                renewals: AtomicU64::new(0),
                approved: Mutex::new(None),
                on_ended: Mutex::new(None),
                clock,
                sleep,
                client_id,
            }),
        }
    }

    /// ms since the epoch by this login's clock
    pub fn now(&self) -> i64 {
        (self.inner.clock)()
    }

    pub fn session(&self) -> Option<Session> {
        lock(&self.inner.session).clone()
    }

    pub fn profile_token(&self) -> Option<String> {
        self.session().and_then(|s| s.profile).map(|t| t.value)
    }

    pub fn account_token(&self) -> Option<String> {
        self.session().and_then(|s| s.account).map(|t| t.value)
    }

    pub fn is_logged_in(&self) -> bool {
        self.profile_token().is_some()
    }

    /// The login for DR's API as headers (none when logged out)
    pub fn auth_headers(&self) -> Vec<(String, String)> {
        bearer(self.profile_token())
    }

    /// The profile's name as DR shows it ('' until known)
    pub fn profile_name(&self) -> String {
        self.session().map(|s| s.name).unwrap_or_default()
    }

    pub fn profile_id(&self) -> String {
        self.session().map(|s| s.profile_id).unwrap_or_default()
    }

    pub fn http(&self) -> &Arc<dyn Http> {
        &self.inner.http
    }

    /// Sets the callback told when DR ends the login (refresh refused); the app shows the login again with
    /// `text::ENDED`. It runs on the thread that found out: pass the news on to the UI thread.
    pub fn on_login_ended(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.inner.on_ended) = Some(Arc::new(callback));
    }

    fn keep(&self, next: Session) {
        self.inner.store.save(keys::SESSION, &next);
        *lock(&self.inner.session) = Some(next);
    }

    pub fn logout(&self) {
        *lock(&self.inner.session) = None;
        self.inner.store.remove(keys::SESSION);
    }

    // ---- requests with the login

    /// GET JSON with the login (`Value::Null` for an empty reply). After a 401 the login is renewed and the
    /// request tried once more.
    pub fn get_with_login(&self, url: &str) -> Result<Value, HttpError> {
        self.with_renew(|| http::get_json(&*self.inner.http, url, &bearer(self.profile_token())))
    }

    /// GET JSON with the account token (DR's video lookups want that one)
    pub fn get_with_account(&self, url: &str) -> Result<Value, HttpError> {
        self.with_renew(|| http::get_json(&*self.inner.http, url, &bearer(self.account_token())))
    }

    /// PUT or DELETE with the login (renewed once after a 401, like get_with_login)
    pub fn send_with_login(&self, method: Method, url: &str) -> Result<(), HttpError> {
        self.with_renew(|| http::send_request(&*self.inner.http, method, url, &bearer(self.profile_token())))
    }

    fn with_renew<T>(&self, request: impl Fn() -> Result<T, HttpError>) -> Result<T, HttpError> {
        match request() {
            Err(e) if e.status == 401 && self.session().is_some() => {
                self.renew();
                request()
            }
            other => other,
        }
    }

    /// Ask DR for the profile's name (after logging in); the name known so far when that fails
    pub fn load_profile_name(&self) -> String {
        let Some(token) = self.profile_token() else { return String::new() };
        if let Ok(profile) = http::get_json(&*self.inner.http, &profile_url(), &bearer(Some(token)))
            && let Some(name) = profile["name"].as_str().filter(|n| !n.is_empty())
        {
            let mut guard = lock(&self.inner.session);
            if let Some(s) = guard.as_mut() {
                s.name = name.to_string();
                self.inner.store.save(keys::SESSION, &*s);
            }
        }
        self.profile_name()
    }

    // ---- logging in

    /// Ask DR for a code to show
    pub fn start_login(&self) -> Result<DeviceCode, HttpError> {
        let Some(client_id) = self.inner.client_id.as_deref() else {
            return Err(HttpError {
                status: 0,
                url: format!("{OIDC}/device/authorize"),
                message: format!("DR login is not configured: {CLIENT_ID_ENV} was not set for this build"),
                body: String::new(),
            });
        };
        // (A new code: an older one's tokens are not wanted any more)
        *lock(&self.inner.approved) = None;
        let raw = http::post_form(&*self.inner.http, &format!("{OIDC}/device/authorize"), &[("client_id", client_id), ("scope", SCOPE)])?;
        to_device_code(&raw, self.now()).ok_or(HttpError { status: 200, url: format!("{OIDC}/device/authorize"), message: "no code".into(), body: String::new() })
    }

    /// Poll until the user has approved the code (or it ran out, or was denied): blocks, checking `cancelled`
    /// at least every 200 ms
    pub fn wait_for_login(&self, code: &DeviceCode, cancelled: &dyn Fn() -> bool) -> Result<(), LoginFailure> {
        let Some(client_id) = self.inner.client_id.as_deref() else { return Err(LoginFailure::Failed) };
        let mut interval = code.interval_ms;
        loop {
            self.nap(interval, cancelled);
            if cancelled() {
                return Err(LoginFailure::Cancelled);
            }
            if self.now() > code.expires_at {
                self.forget_approved(code);
                return Err(LoginFailure::Expired);
            }
            // (Approved already, perhaps before the page was left: DR gives the tokens once)
            let mut tokens = lock(&self.inner.approved).as_ref().filter(|(c, _)| *c == code.device_code).map(|(_, t)| t.clone());
            if tokens.is_none() {
                let reply = http::post_form(
                    &*self.inner.http,
                    &format!("{OIDC}/token"),
                    &[("grant_type", DEVICE_GRANT), ("device_code", &code.device_code), ("client_id", client_id)],
                );
                match reply {
                    Ok(oidc) => {
                        *lock(&self.inner.approved) = Some((code.device_code.clone(), oidc.clone()));
                        tokens = Some(oidc);
                    }
                    Err(e) => {
                        let error = if passes(&e) {
                            "network".to_string()
                        } else {
                            http::error_body(&e).and_then(|b| b["error"].as_str().map(str::to_string)).unwrap_or_default()
                        };
                        match poll_step(&error) {
                            PollStep::Wait => {}
                            PollStep::Slower => interval += SLOW_DOWN_MS,
                            PollStep::Fail(why) => return Err(why),
                        }
                    }
                }
            }
            if let Some(oidc) = &tokens {
                let result = match self.exchange(oidc, false) {
                    Ok(()) if self.is_logged_in() => Ok(()),
                    // (Asked again with the same tokens)
                    Err(e) if passes(&e) => continue,
                    _ => Err(LoginFailure::Failed),
                };
                self.forget_approved(code);
                return result;
            }
        }
    }

    fn forget_approved(&self, code: &DeviceCode) {
        lock(&self.inner.approved).take_if(|(c, _)| *c == code.device_code);
    }

    /// Sleep ms in short steps so a cancel is noticed
    fn nap(&self, ms: u64, cancelled: &dyn Fn() -> bool) {
        let mut left = ms;
        while left > 0 && !cancelled() {
            let step = left.min(200);
            (self.inner.sleep)(Duration::from_millis(step));
            left -= step;
        }
    }

    /// The whole login on a worker thread: a code (`LoginEvent::Code`), then the wait (`LoginEvent::Finished`).
    /// For "Ny kode" drop the handle and begin again.
    pub fn begin_login(&self) -> LoginHandle {
        let (tx, rx): (Sender<LoginEvent>, Receiver<LoginEvent>) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (auth, flag) = (self.clone(), cancel.clone());
        std::thread::spawn(move || {
            let cancelled = || flag.load(Ordering::SeqCst);
            let Ok(code) = auth.start_login() else {
                let _ = tx.send(LoginEvent::CodeFailed(text::NO_CODE.to_string()));
                return;
            };
            if cancelled() || tx.send(LoginEvent::Code(code.clone())).is_err() {
                return;
            }
            let result = auth.wait_for_login(&code, &cancelled);
            let _ = tx.send(LoginEvent::Finished(result));
        });
        LoginHandle { events: rx, cancel }
    }

    /// Waits again for a code that was shown before (the login page left and come back to within the code's
    /// minutes, `DeviceCode::usable`): only `LoginEvent::Finished` comes, the code is not sent again.
    pub fn resume_login(&self, code: DeviceCode) -> LoginHandle {
        let (tx, rx): (Sender<LoginEvent>, Receiver<LoginEvent>) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (auth, flag) = (self.clone(), cancel.clone());
        std::thread::spawn(move || {
            let result = auth.wait_for_login(&code, &|| flag.load(Ordering::SeqCst));
            let _ = tx.send(LoginEvent::Finished(result));
        });
        LoginHandle { events: rx, cancel }
    }

    /// Trade the login's tokens for DR's catalogue tokens on the new backend and keep them. `renewal`: not kept when
    /// the user logged out while DR was answering. No `userProfileId` is sent (the login never picks a profile, and
    /// that field is not verified on the new backend): DR gives the account's own profile, as at the login.
    fn exchange(&self, oidc: &Value, renewal: bool) -> Result<(), HttpError> {
        let body = json!({
            "accessToken": oidc["access_token"],
            "identityToken": oidc["id_token"],
            "scopes": ["Catalog"],
            "device": DEVICE,
        });
        let raw = http::post_json(&*self.inner.http, &format!("{API}/authorization/exchange"), &body, &[])?;
        let tokens = to_tokens(&raw, self.now());
        let before = self.session();
        if renewal && before.is_none() {
            return Ok(());
        }
        let refresh = oidc["refresh_token"].as_str().filter(|r| !r.is_empty()).map(str::to_string).or_else(|| before.as_ref().map(|s| s.refresh_token.clone())).unwrap_or_default();
        // A profile id of the old backend's is not this backend's
        let kept_id = before.as_ref().filter(|s| s.on_api()).map(|s| s.profile_id.clone()).unwrap_or_default();
        let profile_id = if tokens.profile_id.is_empty() { kept_id } else { tokens.profile_id };
        self.keep(Session { refresh_token: refresh, account: tokens.account, profile: tokens.profile, profile_id, name: before.map(|s| s.name).unwrap_or_default(), api: API.to_string() });
        Ok(())
    }

    // ---- staying logged in

    /// Renew at start and every hour while the app runs (on its own thread; ends when the guard is dropped)
    pub fn keep_alive(&self) -> KeepAlive {
        let stop = Arc::new(AtomicBool::new(false));
        let (auth, flag) = (self.clone(), stop.clone());
        std::thread::spawn(move || {
            loop {
                if flag.load(Ordering::SeqCst) {
                    return;
                }
                auth.renew_if_due();
                let mut left = KEEP_ALIVE_MS;
                while left > 0 {
                    if flag.load(Ordering::SeqCst) {
                        return;
                    }
                    let step = left.min(500);
                    (auth.inner.sleep)(Duration::from_millis(step));
                    left -= step;
                }
            }
        });
        KeepAlive { stop }
    }

    /// Renew when a token is due, or the session's tokens are the old backend's (also what the hourly check does).
    /// True when a renewal was tried.
    pub fn renew_if_due(&self) -> bool {
        let Some(s) = self.session() else { return false };
        let now = self.now();
        if !s.on_api() || needs_renew(s.profile.as_ref(), now) || needs_renew(s.account.as_ref(), now) {
            self.renew();
            return true;
        }
        false
    }

    /// Renew now (e.g. after a 401); returns when done or when renewal failed. A caller that arrives while
    /// another thread renews waits for it and does not renew again.
    pub fn renew(&self) {
        if self.session().is_none() {
            return;
        }
        let seen = self.inner.renewals.load(Ordering::SeqCst);
        let _turn = lock(&self.inner.renew_lock);
        if self.inner.renewals.load(Ordering::SeqCst) != seen {
            return;
        }
        self.renew_now();
        self.inner.renewals.fetch_add(1, Ordering::SeqCst);
    }

    /// A fresh login token (OIDC refresh) and a new exchange, as DR's web app renews
    fn renew_now(&self) {
        let Some(s) = self.session() else { return };
        let Some(client_id) = self.inner.client_id.as_deref() else { return };
        let reply = http::post_form(
            &*self.inner.http,
            &format!("{OIDC}/token"),
            &[("grant_type", "refresh_token"), ("refresh_token", &s.refresh_token), ("client_id", client_id)],
        );
        match reply {
            Ok(oidc) => {
                // The old login token may be used up now: the new one is kept also when the exchange fails
                if let Some(fresh) = oidc["refresh_token"].as_str().filter(|r| !r.is_empty())
                    && let Some(s) = self.session()
                    && s.refresh_token != fresh
                {
                    self.keep(Session { refresh_token: fresh.to_string(), ..s });
                }
                if let Err(e) = self.exchange(&oidc, true) {
                    crate::log(&format!("auth: exchange: {}", e.message));
                }
            }
            Err(e) => {
                let invalid = http::error_body(&e).is_some_and(|b| b["error"] == "invalid_grant");
                if invalid {
                    // DR no longer accepts this login (password changed, device removed)
                    self.logout();
                    let callback = lock(&self.inner.on_ended).clone();
                    if let Some(callback) = callback {
                        callback();
                    }
                }
                // Network or DR trouble: keep the session, the next renewal tries again
            }
        }
    }
}

/// The profile (its name), on the new backend
pub fn profile_url() -> String {
    format!("{API}/account/profile?{}", super::account::SHORT_LOGIN)
}

#[cfg(test)]
mod tests {
    use super::super::http::mock::{MockHttp, err};
    use super::*;
    use std::sync::atomic::AtomicI64;

    const T0: i64 = 1_800_000_000_000;
    /// The client id every test Auth gets (the real one is not in the source)
    pub(crate) const TEST_CLIENT_ID: &str = "test-client-id";

    #[test]
    fn the_client_id_comes_from_run_time_then_build_time_and_blank_is_unset() {
        assert_eq!(pick_client_id(Some("run"), Some("built")).as_deref(), Some("run"));
        assert_eq!(pick_client_id(None, Some("built")).as_deref(), Some("built"));
        assert_eq!(pick_client_id(Some("  "), Some(" built ")).as_deref(), Some("built"));
        assert_eq!(pick_client_id(Some(""), None), None);
        assert_eq!(pick_client_id(None, None), None);
    }

    #[test]
    fn without_a_client_id_the_login_says_so_and_asks_dr_nothing() {
        let http = Arc::new(MockHttp::new());
        let auth = Auth::with_client_id(Arc::new(Store::in_memory()), http.clone(), Box::new(|| T0), Box::new(|_| {}), None);
        let e = auth.start_login().unwrap_err();
        assert!(e.message.contains(CLIENT_ID_ENV), "{}", e.message);
        assert!(http.requests().is_empty());
    }

    struct Rig {
        auth: Auth,
        http: Arc<MockHttp>,
        store: Arc<Store>,
        now: Arc<AtomicI64>,
    }

    fn rig_with(store: Arc<Store>) -> Rig {
        rig_paced(store, Duration::ZERO)
    }

    /// `pause`: real time each fake sleep also takes, so a test that cancels a login from the test thread gets in
    /// before the worker's fake clock has run through the code's whole life
    fn rig_paced(store: Arc<Store>, pause: Duration) -> Rig {
        let http = Arc::new(MockHttp::new());
        let now = Arc::new(AtomicI64::new(T0));
        let (c, s) = (now.clone(), now.clone());
        let auth = Auth::with(store.clone(), http.clone(), Box::new(move || c.load(Ordering::SeqCst)), Box::new(move |d| {
            s.fetch_add(d.as_millis() as i64, Ordering::SeqCst);
            if !pause.is_zero() {
                std::thread::sleep(pause);
            }
        }));
        Rig { auth, http, store, now }
    }

    fn rig() -> Rig {
        rig_with(Arc::new(Store::in_memory()))
    }

    fn token(value: &str, issued: i64, life_ms: i64, refreshable: bool) -> Token {
        Token { value: value.into(), issued, expires: issued + life_ms, refreshable }
    }

    fn logged_in(rig: &Rig, refreshable: bool) {
        rig.auth.keep(Session {
            refresh_token: "rt-1".into(),
            account: Some(token("acc-1", T0, 24 * 3_600_000, refreshable)),
            profile: Some(token("prof-1", T0, 24 * 3_600_000, refreshable)),
            profile_id: "pid-1".into(),
            name: "Ada".into(),
            api: API.into(),
        });
    }

    const AUTHORIZE: &str = r#"{"device_code":"dc-123","user_code":"ABCD-EFGH","verification_uri":"https://www.dr.dk/aktiver","verification_uri_complete":"https://www.dr.dk/aktiver?code=ABCD-EFGH","expires_in":600,"interval":5}"#;
    const OIDC_TOKENS: &str = r#"{"access_token":"at","id_token":"idt","refresh_token":"rt-new","expires_in":3600}"#;
    // DR's /authorization/exchange: PascalCase
    const EXCHANGE: &str = r#"[
        {"Token":"acc-tok","TokenType":"UserAccount","Expires":"2027-01-15T10:00:00.000Z","IsRefreshable":true},
        {"Token":"prof-tok","TokenType":"UserProfile","Expires":"2027-01-15T10:00:00.000Z","IsRefreshable":true,"ProfileId":"pid-9"}
    ]"#;

    #[test]
    fn with_a_sealer_the_login_is_sealed_in_the_store() {
        use crate::api::store::testutil::TestSealer;
        let store = Arc::new(Store::in_memory());
        store.use_sealer(Arc::new(TestSealer::default()), None).unwrap();
        let r = rig_with(store.clone());
        logged_in(&r, true);
        assert_eq!(store.load::<Session>(keys::SESSION).unwrap().refresh_token, "rt-1");
        assert!(store.keys().contains(&"session_enc".to_string()) && !store.keys().contains(&"session".to_string()));
        // Logging out removes it
        r.auth.logout();
        assert!(store.keys().is_empty(), "{:?}", store.keys());
    }

    #[test]
    fn device_code_from_dr_reply() {
        let raw: Value = serde_json::from_str(AUTHORIZE).unwrap();
        let c = to_device_code(&raw, T0).unwrap();
        assert_eq!(c.user_code, "ABCD-EFGH");
        assert_eq!(c.uri_complete, "https://www.dr.dk/aktiver?code=ABCD-EFGH");
        assert_eq!((c.expires_at, c.interval_ms), (T0 + 600_000, 5000));
        assert_eq!(c.site(), "dr.dk/aktiver");
        assert_eq!(c.instruction(), "Gå til dr.dk/aktiver på din telefon eller computer, og skriv koden:");
        assert_eq!(c.countdown(T0 + 59_000), "Koden gælder i 9:01");
        assert!(c.usable(T0 + 500_000) && !c.usable(T0 + 545_000));
        // Defaults and fallbacks
        let c = to_device_code(&json!({"device_code": "d", "user_code": "u", "verification_uri": "http://x.dk/a"}), 0).unwrap();
        assert_eq!((c.uri_complete.as_str(), c.expires_at, c.interval_ms, c.site().as_str()), ("http://x.dk/a", 600_000, 5000, "x.dk/a"));
        assert!(to_device_code(&json!({"error": "x"}), 0).is_none());
    }

    #[test]
    fn clock_formats() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65), "1:05");
        assert_eq!(clock(3909), "1:05:09");
        assert_eq!(clock(-5), "0:00");
    }

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_ms("2027-01-15T10:00:00.000Z"), Some(1_800_007_200_000));
        assert_eq!(parse_iso_ms("2027-01-15T11:00:00+01:00"), Some(1_800_007_200_000));
        assert_eq!(parse_iso_ms("2027-01-15T04:30:00-05:30"), Some(1_800_007_200_000));
        assert_eq!(parse_iso_ms("2027-01-15T10:00:00.5Z"), Some(1_800_007_200_500));
        assert_eq!(parse_iso_ms("2000-02-29T12:00Z"), Some(951_825_600_000));
        assert_eq!(parse_iso_ms("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_iso_ms("1969-12-31T23:59:59Z"), Some(-1000));
        for bad in ["", "tomorrow", "2027-13-01T00:00:00Z", "2027-01-15T10:00:00Q", "2027/01/15"] {
            assert_eq!(parse_iso_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn poll_steps() {
        assert_eq!(poll_step("authorization_pending"), PollStep::Wait);
        assert_eq!(poll_step("network"), PollStep::Wait);
        assert_eq!(poll_step("slow_down"), PollStep::Slower);
        assert_eq!(poll_step("expired_token"), PollStep::Fail(LoginFailure::Expired));
        assert_eq!(poll_step("invalid_grant"), PollStep::Fail(LoginFailure::Expired));
        assert_eq!(poll_step("access_denied"), PollStep::Fail(LoginFailure::Denied));
        assert_eq!(poll_step(""), PollStep::Fail(LoginFailure::Failed));
        assert_eq!(poll_step("server_error"), PollStep::Fail(LoginFailure::Failed));
    }

    #[test]
    fn tokens_in_either_spelling() {
        let pascal: Value = serde_json::from_str(EXCHANGE).unwrap();
        let t = to_tokens(&pascal, T0);
        assert_eq!(t.account.as_ref().unwrap().value, "acc-tok");
        assert_eq!(t.profile.as_ref().unwrap().value, "prof-tok");
        assert_eq!(t.profile_id, "pid-9");
        assert_eq!(t.profile.as_ref().unwrap().expires, 1_800_007_200_000);
        assert!(t.profile.as_ref().unwrap().refreshable);
        let camel = json!({"value": "p", "type": "UserProfile", "expirationDate": "2027-01-15T10:00:00Z", "refreshable": true, "profileId": "pid-2"});
        let t = to_tokens(&camel, T0);
        assert_eq!((t.profile.unwrap().value.as_str(), t.profile_id.as_str(), t.account), ("p", "pid-2", None));
        // Missing date: RENEW_MAX_MS from now; no value: skipped; null: nothing
        let t = to_tokens(&json!([{"Token": "a"}, {"Token": ""}, {"type": "UserProfile"}]), T0);
        let a = t.account.unwrap();
        assert_eq!((a.expires, a.refreshable), (T0 + RENEW_MAX_MS, false));
        assert!(t.profile.is_none());
        assert_eq!(to_tokens(&Value::Null, T0), Tokens::default());
    }

    #[test]
    fn renewal_margin() {
        let day = 24 * 3_600_000;
        let t = token("x", T0, day, true);
        // Half a day, capped at 10 h: due when under 10 h are left
        assert!(!needs_renew(Some(&t), T0 + 13 * 3_600_000));
        assert!(needs_renew(Some(&t), T0 + 15 * 3_600_000));
        // A short token is due at half its life
        let short = token("x", T0, 2 * 3_600_000, true);
        assert!(!needs_renew(Some(&short), T0 + 3_600_000 - 1));
        assert!(needs_renew(Some(&short), T0 + 3_600_000 + 1));
        assert!(needs_renew(None, T0));
    }

    #[test]
    fn session_json_is_the_web_apps() {
        let mut s = Session { refresh_token: "r".into(), account: None, profile: Some(token("p", 1, 2, true)), profile_id: "i".into(), name: "N".into(), api: String::new() };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v, json!({"refreshToken": "r", "account": null, "profile": {"value": "p", "issued": 1, "expires": 3, "refreshable": true}, "profileId": "i", "name": "N"}));
        // The backend marker is saved with it
        s.api = API.into();
        assert_eq!(serde_json::to_value(&s).unwrap()["api"], API);
        // A session of the web app, with fields missing, loads (as one of the old backend's)
        let web: Session = serde_json::from_value(json!({"refreshToken": "r", "account": null, "profile": null})).unwrap();
        assert_eq!((web.profile_id.as_str(), web.name.as_str(), web.on_api()), ("", "", false));
    }

    #[test]
    fn login_flow_with_pending_slow_down_and_approval() {
        let r = rig();
        r.http.on(Method::Post, &format!("{OIDC}/device/authorize"), Ok(AUTHORIZE));
        let code = r.auth.start_login().unwrap();
        let req = &r.http.requests()[0];
        assert_eq!(req.body, http::Body::Form(vec![("client_id".into(), TEST_CLIENT_ID.into()), ("scope".into(), SCOPE.into())]));

        let token_url = format!("{OIDC}/token");
        r.http.once(Method::Post, &token_url, Err(err(400, r#"{"error":"authorization_pending"}"#)));
        r.http.once(Method::Post, &token_url, Err(err(400, r#"{"error":"slow_down"}"#)));
        r.http.once(Method::Post, &token_url, Err(HttpError { status: 0, url: String::new(), message: "network error".into(), body: String::new() }));
        r.http.once(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));

        let start = r.now.load(Ordering::SeqCst);
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Ok(()));
        // 4 polls: waits of 5 s, 5 s, 10 s (after slow_down), 10 s
        assert_eq!(r.now.load(Ordering::SeqCst) - start, 30_000);
        assert_eq!(r.http.count(Method::Post, &token_url), 4);
        assert_eq!(r.http.requests()[1].body, http::Body::Form(vec![
            ("grant_type".into(), DEVICE_GRANT.into()), ("device_code".into(), "dc-123".into()), ("client_id".into(), TEST_CLIENT_ID.into())
        ]));

        assert!(r.auth.is_logged_in());
        assert_eq!(r.auth.profile_token().as_deref(), Some("prof-tok"));
        assert_eq!(r.auth.account_token().as_deref(), Some("acc-tok"));
        assert_eq!(r.auth.profile_id(), "pid-9");
        assert!(r.auth.session().unwrap().on_api());
        assert_eq!(r.auth.auth_headers(), vec![("Authorization".to_string(), "Bearer prof-tok".to_string())]);
        let exchange = r.http.requests().into_iter().find(|q| q.url.ends_with("/authorization/exchange")).unwrap();
        let http::Body::Json(body) = exchange.body else { panic!("json body") };
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({"accessToken": "at", "identityToken": "idt", "scopes": ["Catalog"], "device": "hbbtv"}));
        // Saved: a new Auth on the same store is logged in
        let again = rig_with(r.store);
        assert_eq!(again.auth.profile_token().as_deref(), Some("prof-tok"));
        assert_eq!(again.auth.session().unwrap().refresh_token, "rt-new");
    }

    #[test]
    fn a_login_waits_through_trouble_at_dr() {
        let code = DeviceCode { device_code: "d".into(), user_code: "u".into(), uri: "x".into(), uri_complete: "x".into(), expires_at: T0 + 60_000, interval_ms: 5000 };
        let token_url = format!("{OIDC}/token");
        let r = rig();
        r.http.once(Method::Post, &token_url, Err(err(503, "<html>503</html>")));
        r.http.once(Method::Post, &token_url, Err(err(429, "")));
        r.http.once(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Ok(()));
    }

    #[test]
    fn an_approved_login_waits_through_trouble_at_the_exchange() {
        let code = DeviceCode { device_code: "d".into(), user_code: "u".into(), uri: "x".into(), uri_complete: "x".into(), expires_at: T0 + 60_000, interval_ms: 5000 };
        let (token_url, exchange_url) = (format!("{OIDC}/token"), format!("{API}/authorization/exchange"));
        let r = rig();
        // DR gives the login's tokens once: the device code is used up then
        r.http.once(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &token_url, Err(err(400, r#"{"error":"invalid_grant"}"#)));
        for status in [0, 429, 503] {
            r.http.once(Method::Post, &exchange_url, Err(err(status, "")));
        }
        r.http.on(Method::Post, &exchange_url, Ok(EXCHANGE));
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Ok(()));
        let asked: Vec<bool> = r.http.requests().iter().map(|q| q.url == token_url).collect();
        assert_eq!(asked, [true, false, false, false, false], "the tokens are asked for once");
        assert_eq!(r.auth.session().unwrap().refresh_token, "rt-new");
        // DR stays in trouble: until the code's time is up
        let r = rig();
        r.http.on(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &exchange_url, Err(err(503, "")));
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Err(LoginFailure::Expired));
        assert!(!r.auth.is_logged_in());
    }

    #[test]
    fn an_approved_login_survives_leaving_the_page_during_trouble_at_the_exchange() {
        let code = |id: &str| DeviceCode { device_code: id.into(), user_code: "u".into(), uri: "x".into(), uri_complete: "x".into(), expires_at: T0 + 600_000, interval_ms: 5000 };
        let (token_url, exchange_url) = (format!("{OIDC}/token"), format!("{API}/authorization/exchange"));
        let r = rig();
        r.http.once(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &token_url, Err(err(400, r#"{"error":"invalid_grant"}"#)));
        r.http.once(Method::Post, &exchange_url, Err(err(503, "")));
        r.http.on(Method::Post, &exchange_url, Ok(EXCHANGE));
        // The page is left once the exchange has failed
        let http = r.http.clone();
        let left = || http.requests().iter().any(|q| q.url == exchange_url);
        assert_eq!(r.auth.wait_for_login(&code("d"), &left), Err(LoginFailure::Cancelled));
        assert!(!r.auth.is_logged_in());
        // Nothing of it in the store
        assert!(r.store.load::<Session>(keys::SESSION).is_none());
        // Another code has nothing to do with it; back on the page with the same one, the login goes on
        assert_eq!(r.auth.wait_for_login(&code("other"), &|| false), Err(LoginFailure::Expired));
        assert_eq!(r.auth.wait_for_login(&code("d"), &|| false), Ok(()));
        assert!(r.auth.is_logged_in());
        assert!(lock(&r.auth.inner.approved).is_none(), "used up");
    }

    #[test]
    fn a_renewed_login_token_is_kept_when_the_exchange_fails() {
        let r = rig();
        logged_in(&r, true);
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Err(err(503, "")));
        r.auth.renew();
        // The old one may be used up: the next renewal needs the new one, also after a restart
        assert_eq!(r.auth.session().unwrap().refresh_token, "rt-new");
        assert_eq!(r.auth.profile_token().as_deref(), Some("prof-1"));
        assert_eq!(rig_with(r.store).auth.session().unwrap().refresh_token, "rt-new");
    }

    #[test]
    fn login_ends_expired_denied_failed_cancelled() {
        let code = DeviceCode { device_code: "d".into(), user_code: "u".into(), uri: "x".into(), uri_complete: "x".into(), expires_at: T0 + 20_000, interval_ms: 5000 };
        let token_url = format!("{OIDC}/token");
        // Waiting past the code's expiry
        let r = rig();
        r.http.on(Method::Post, &token_url, Err(err(400, r#"{"error":"authorization_pending"}"#)));
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Err(LoginFailure::Expired));
        assert!(!r.auth.is_logged_in());
        for (body, why) in [
            (r#"{"error":"expired_token"}"#, LoginFailure::Expired),
            (r#"{"error":"invalid_grant"}"#, LoginFailure::Expired),
            (r#"{"error":"access_denied"}"#, LoginFailure::Denied),
            (r#"{"error":"server_error"}"#, LoginFailure::Failed),
            ("<html>502</html>", LoginFailure::Failed),
        ] {
            let r = rig();
            r.http.on(Method::Post, &token_url, Err(err(400, body)));
            assert_eq!(r.auth.wait_for_login(&code, &|| false), Err(why), "{body}");
        }
        // Cancelled before the first poll: no request at all
        let r = rig();
        assert_eq!(r.auth.wait_for_login(&code, &|| true), Err(LoginFailure::Cancelled));
        assert!(r.http.requests().is_empty());
        // The exchange failing, or giving no profile token, is a failure
        let r = rig();
        r.http.on(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Err(err(403, "")));
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Err(LoginFailure::Failed));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok("[]"));
        let r = rig();
        r.http.on(Method::Post, &token_url, Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok("[]"));
        assert_eq!(r.auth.wait_for_login(&code, &|| false), Err(LoginFailure::Failed));
        assert!(!r.auth.is_logged_in());
    }

    #[test]
    fn login_messages() {
        assert_eq!(LoginFailure::Denied.message(), Some("Login blev afvist på dr.dk."));
        assert_eq!(LoginFailure::Failed.message(), Some("Login virker ikke lige nu."));
        assert_eq!(LoginFailure::Expired.message(), Some("Den gamle kode virker ikke længere. Brug den nye kode."));
        assert_eq!(LoginFailure::Cancelled.message(), None);
    }

    #[test]
    fn begin_login_runs_on_a_worker_thread_with_a_channel() {
        let r = rig();
        r.http.on(Method::Post, &format!("{OIDC}/device/authorize"), Ok(AUTHORIZE));
        r.http.once(Method::Post, &format!("{OIDC}/token"), Err(err(400, r#"{"error":"authorization_pending"}"#)));
        r.http.once(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));
        let handle = r.auth.begin_login();
        let wait = Duration::from_secs(10);
        match handle.events.recv_timeout(wait).unwrap() {
            LoginEvent::Code(c) => assert_eq!(c.user_code, "ABCD-EFGH"),
            other => panic!("{other:?}"),
        }
        assert_eq!(handle.events.recv_timeout(wait).unwrap(), LoginEvent::Finished(Ok(())));
        assert!(r.auth.is_logged_in());
    }

    #[test]
    fn begin_login_without_a_code_and_cancelled() {
        let r = rig();
        r.http.on(Method::Post, &format!("{OIDC}/device/authorize"), Err(err(503, "")));
        let handle = r.auth.begin_login();
        assert_eq!(handle.events.recv_timeout(Duration::from_secs(10)).unwrap(), LoginEvent::CodeFailed("Kunne ikke hente en kode. Tjek netværket.".into()));

        // (Paced: without it the worker's fake clock runs the code's 600 s out before the cancel below)
        let r = rig_paced(Arc::new(Store::in_memory()), Duration::from_millis(2));
        r.http.on(Method::Post, &format!("{OIDC}/device/authorize"), Ok(AUTHORIZE));
        r.http.on(Method::Post, &format!("{OIDC}/token"), Err(err(400, r#"{"error":"authorization_pending"}"#)));
        let handle = r.auth.begin_login();
        assert!(matches!(handle.events.recv_timeout(Duration::from_secs(10)).unwrap(), LoginEvent::Code(_)));
        handle.cancel();
        assert_eq!(handle.events.recv_timeout(Duration::from_secs(10)).unwrap(), LoginEvent::Finished(Err(LoginFailure::Cancelled)));
    }

    #[test]
    fn resume_login_waits_for_a_shown_code_without_sending_it_again() {
        let r = rig();
        r.http.on(Method::Post, &format!("{OIDC}/device/authorize"), Ok(AUTHORIZE));
        let code = r.auth.start_login().unwrap();
        r.http.once(Method::Post, &format!("{OIDC}/token"), Err(err(400, r#"{"error":"authorization_pending"}"#)));
        r.http.once(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));
        let handle = r.auth.resume_login(code);
        assert_eq!(handle.events.recv_timeout(Duration::from_secs(10)).unwrap(), LoginEvent::Finished(Ok(())));
        assert!(r.auth.is_logged_in());
        // Denied by the user: that is what it ends with
        let r = rig();
        r.http.on(Method::Post, &format!("{OIDC}/device/authorize"), Ok(AUTHORIZE));
        let code = r.auth.start_login().unwrap();
        r.http.on(Method::Post, &format!("{OIDC}/token"), Err(err(400, r#"{"error":"access_denied"}"#)));
        let handle = r.auth.resume_login(code);
        assert_eq!(handle.events.recv_timeout(Duration::from_secs(10)).unwrap(), LoginEvent::Finished(Err(LoginFailure::Denied)));
    }

    #[test]
    fn renewal_is_a_login_refresh_and_a_new_exchange_on_the_new_backend() {
        assert_eq!(API, "https://api.drtv-platform.dr.dk/api");
        let r = rig();
        logged_in(&r, true);
        // Later than half a token's life: due
        r.now.store(T0 + 20 * 3_600_000, Ordering::SeqCst);
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(r#"{"access_token":"at2","id_token":"idt2"}"#));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(r#"[{"Token":"acc-tok","TokenType":"UserAccount","Expires":"2027-06-01T00:00:00Z","IsRefreshable":true},{"Token":"prof-tok","TokenType":"UserProfile","Expires":"2027-06-01T00:00:00Z","IsRefreshable":true,"ProfileId":"pid-9"}]"#));
        assert!(r.auth.renew_if_due());
        assert_eq!(r.auth.profile_token().as_deref(), Some("prof-tok"));
        assert_eq!(r.auth.account_token().as_deref(), Some("acc-tok"));
        // No new refresh token from DR: the old one is kept; the profile's name too
        let s = r.auth.session().unwrap();
        assert_eq!((s.refresh_token.as_str(), s.name.as_str(), s.profile_id.as_str(), s.api.as_str()), ("rt-1", "Ada", "pid-9", API));
        let oidc = r.http.requests().into_iter().find(|q| q.url.ends_with("/oidc/token")).unwrap();
        assert_eq!(oidc.body, http::Body::Form(vec![("grant_type".into(), "refresh_token".into()), ("refresh_token".into(), "rt-1".into()), ("client_id".into(), TEST_CLIENT_ID.into())]));
        // The exchange is the login's, without a profile id; DR's /authorization/refresh is not asked (unverified there)
        let ex = r.http.requests().into_iter().find(|q| q.url.ends_with("/authorization/exchange")).unwrap();
        let http::Body::Json(b) = ex.body else { panic!() };
        assert_eq!(serde_json::from_str::<Value>(&b).unwrap(), json!({"accessToken": "at2", "identityToken": "idt2", "scopes": ["Catalog"], "device": DEVICE}));
        assert_eq!(r.http.requests().iter().filter(|q| q.url.contains("/authorization/refresh")).count(), 0);
        // Not due now; persisted
        assert!(!r.auth.renew_if_due());
        assert_eq!(r.store.load::<Session>(keys::SESSION).unwrap().profile.unwrap().value, "prof-tok");
    }

    #[test]
    fn a_saved_session_of_the_old_backend_is_renewed_on_the_new_one_at_once() {
        // As saved before the move (also by 4783d39, with its "platform" token): no backend marker
        let store = Arc::new(Store::in_memory());
        let fresh = json!({"value": "old", "issued": T0, "expires": T0 + 24 * 3_600_000, "refreshable": true});
        store.save(keys::SESSION, &json!({"refreshToken": "rt-1", "account": fresh, "profile": fresh, "profileId": "old-pid", "name": "Ada", "platform": fresh}));
        let r = rig_with(store);
        assert!(r.auth.is_logged_in());
        assert!(!r.auth.session().unwrap().on_api());
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(r#"[{"Token":"acc-new","TokenType":"UserAccount","Expires":"2027-01-15T10:00:00.000Z","IsRefreshable":true},{"Token":"prof-new","TokenType":"UserProfile","Expires":"2027-01-15T10:00:00.000Z","IsRefreshable":true}]"#));
        // Its tokens are not yet due by time, but are the old backend's: renewed
        assert!(r.auth.renew_if_due());
        let s = r.auth.session().unwrap();
        assert_eq!((s.account.unwrap().value.as_str(), s.profile.unwrap().value.as_str(), s.refresh_token.as_str(), s.name.as_str()), ("acc-new", "prof-new", "rt-new", "Ada"));
        // The old backend's profile id is not kept for the new one
        assert_eq!((s.api.as_str(), s.profile_id.as_str()), (API, ""));
        assert!(!r.auth.renew_if_due());
        assert!(rig_with(r.store).auth.session().unwrap().on_api());
        // The exchange failing (network): the old session stays, and is renewed at the next try
        let r = rig();
        logged_in(&r, true);
        let mut s = r.auth.session().unwrap();
        s.api = String::new();
        r.auth.keep(s);
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Err(err(503, "")));
        assert!(r.auth.renew_if_due());
        assert!(r.auth.is_logged_in() && !r.auth.session().unwrap().on_api());
        assert!(r.auth.renew_if_due());
    }

    #[test]
    fn refresh_refused_by_dr_ends_the_login_but_network_trouble_keeps_it() {
        // invalid_grant: logged out, callback told, store emptied
        let r = rig();
        logged_in(&r, false);
        let told = Arc::new(AtomicBool::new(false));
        let t = told.clone();
        r.auth.on_login_ended(move || t.store(true, Ordering::SeqCst));
        r.http.on(Method::Post, &format!("{OIDC}/token"), Err(err(400, r#"{"error":"invalid_grant"}"#)));
        r.auth.renew();
        assert!(!r.auth.is_logged_in() && told.load(Ordering::SeqCst));
        assert!(r.store.load::<Session>(keys::SESSION).is_none());

        // Network down / DR error: the session stays, nothing told
        for failure in [HttpError { status: 0, url: String::new(), message: "timeout".into(), body: String::new() }, err(503, "<html>"), err(400, r#"{"error":"temporarily_unavailable"}"#)] {
            let r = rig();
            logged_in(&r, false);
            let told = Arc::new(AtomicBool::new(false));
            let t = told.clone();
            r.auth.on_login_ended(move || t.store(true, Ordering::SeqCst));
            r.http.on(Method::Post, &format!("{OIDC}/token"), Err(failure));
            r.auth.renew();
            assert!(r.auth.is_logged_in() && !told.load(Ordering::SeqCst));
            assert_eq!(r.auth.profile_token().as_deref(), Some("prof-1"));
        }
    }

    #[test]
    fn a_failed_exchange_after_the_login_refresh_keeps_the_session() {
        let r = rig();
        logged_in(&r, false);
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(r#"{"access_token":"a","id_token":"i"}"#));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Err(err(500, "")));
        r.auth.renew();
        assert_eq!(r.auth.profile_token().as_deref(), Some("prof-1"));
    }

    #[test]
    fn a_401_renews_once_and_retries() {
        let r = rig();
        logged_in(&r, true);
        let url = format!("{API}/account/profile/watched?x=1");
        let url = url.as_str();
        r.http.once(Method::Get, url, Err(err(401, "")));
        r.http.on(Method::Get, url, Ok(r#"{"a": 1}"#));
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));
        let got = r.auth.get_with_login(url).unwrap();
        assert_eq!(got["a"], 1);
        let gets: Vec<_> = r.http.requests().into_iter().filter(|q| q.method == Method::Get).collect();
        assert_eq!(gets.len(), 2);
        assert_eq!(gets[0].headers, vec![("Authorization".to_string(), "Bearer prof-1".to_string())]);
        assert_eq!(gets[1].headers, vec![("Authorization".to_string(), "Bearer prof-tok".to_string())]);
    }

    #[test]
    fn a_401_when_logged_out_or_a_second_401_is_returned() {
        let r = rig();
        r.http.on(Method::Get, "https://x/", Err(err(401, "")));
        assert_eq!(r.auth.get_with_login("https://x/").unwrap_err().status, 401);
        assert_eq!(r.http.requests().len(), 1);

        let r = rig();
        logged_in(&r, false);
        r.http.on(Method::Get, "https://x/", Err(err(401, "")));
        r.http.on(Method::Post, &format!("{OIDC}/token"), Err(err(500, "")));
        assert_eq!(r.auth.get_with_login("https://x/").unwrap_err().status, 401);
        assert_eq!(r.http.count(Method::Get, "https://x/"), 2);
        // Other errors do not renew
        let r = rig();
        logged_in(&r, false);
        r.http.on(Method::Get, "https://x/", Err(err(504, "")));
        assert_eq!(r.auth.get_with_login("https://x/").unwrap_err().status, 504);
        assert_eq!(r.http.requests().len(), 1);
    }

    #[test]
    fn account_token_and_put_delete_use_the_right_bearer() {
        let r = rig();
        logged_in(&r, false);
        r.http.on(Method::Get, "https://v/", Ok("{}"));
        r.http.on(Method::Put, "https://p/", Ok(""));
        r.http.on(Method::Delete, "https://p/", Ok(""));
        r.auth.get_with_account("https://v/").unwrap();
        r.auth.send_with_login(Method::Put, "https://p/a").unwrap();
        r.auth.send_with_login(Method::Delete, "https://p/a").unwrap();
        let reqs = r.http.requests();
        assert_eq!(reqs[0].headers[0].1, "Bearer acc-1");
        assert_eq!(reqs[1].headers[0].1, "Bearer prof-1");
        assert_eq!((reqs[1].method, reqs[2].method), (Method::Put, Method::Delete));
    }

    #[test]
    fn concurrent_401s_renew_once() {
        let r = rig();
        logged_in(&r, true);
        r.now.store(T0 + 20 * 3_600_000, Ordering::SeqCst);
        r.http.on(Method::Post, &format!("{OIDC}/token"), Ok(OIDC_TOKENS));
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let a = r.auth.clone();
                std::thread::spawn(move || a.renew())
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        // Threads that waited for another's renewal do not renew again (one that came after it finished may)
        assert!((1..=4).contains(&r.http.count(Method::Post, &format!("{OIDC}/token"))));
        assert_eq!(r.auth.profile_token().as_deref(), Some("prof-tok"));
    }

    #[test]
    fn renewal_that_finishes_after_a_logout_does_not_bring_the_session_back() {
        let r = rig();
        logged_in(&r, true);
        r.http.on(Method::Post, &format!("{API}/authorization/exchange"), Ok(EXCHANGE));
        r.auth.logout();
        r.auth.exchange(&serde_json::from_str(OIDC_TOKENS).unwrap(), true).unwrap();
        assert!(!r.auth.is_logged_in());
    }

    #[test]
    fn profile_name_is_asked_and_kept() {
        let r = rig();
        assert_eq!(r.auth.load_profile_name(), "");
        r.auth.keep(Session { refresh_token: "r".into(), account: None, profile: Some(token("p1", T0, 1000, false)), profile_id: String::new(), name: String::new(), api: API.into() });
        r.http.once(Method::Get, &format!("{API}/account/profile"), Ok(r#"{"name":"Ada","id":"x"}"#));
        assert_eq!(r.auth.load_profile_name(), "Ada");
        assert_eq!(r.http.requests()[0].url, "https://api.drtv-platform.dr.dk/api/account/profile?device=web_browser&lang=da&sub=Registered&segments=drtv%2Coptedin&geoLocation=dk");
        assert_eq!(r.http.requests()[0].headers[0].1, "Bearer p1");
        assert_eq!(r.store.load::<Session>(keys::SESSION).unwrap().name, "Ada");
        // On failure the known name stays
        r.http.once(Method::Get, &format!("{API}/account/profile"), Err(err(500, "")));
        assert_eq!(r.auth.load_profile_name(), "Ada");
    }

    #[test]
    fn logout_clears_memory_and_store() {
        let r = rig();
        logged_in(&r, true);
        r.auth.logout();
        assert!(!r.auth.is_logged_in() && r.auth.auth_headers().is_empty() && r.auth.profile_name().is_empty());
        assert!(rig_with(r.store).auth.session().is_none());
    }

    #[test]
    fn keep_alive_thread_stops_when_dropped() {
        let r = rig();
        logged_in(&r, true);
        let guard = r.auth.keep_alive();
        std::thread::sleep(Duration::from_millis(50));
        drop(guard);
        // The test clock ran ahead with the thread's sleeps; the session is still there
        assert!(r.auth.is_logged_in());
    }
}
