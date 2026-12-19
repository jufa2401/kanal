//! The core of Kanal: everything that is not a screen toolkit, a TV service or a media pipeline. DR's API (ports of
//! `src/dr/api/*.ts`), the models behind the screens (live, guide, search, settings, playback state, key routing),
//! the HLS proxy, the JSON store and the clock in Danish time. Shared by the webOS TV app (`kanal-tv`, SDL3) and
//! the desktop app. See `README.md` for what to call and from which thread.
//!
//! Nothing in here loads SDL, talks to Luna or the TV's media server. What the host provides: a data directory
//! (`session::init`), a log sink (`set_log_hook`) and, optionally, a wake-up for its main loop (`jobs::set_wake_hook`).

#[cfg(any(feature = "hlsproxy", feature = "thumbs"))]
pub mod aes128;
pub mod api;
pub mod clip;
pub mod danish_time;
pub mod fmp4;
/// The scrub preview's H.264 decoder, picked at build time (`h264-source`, `h264-cisco` or none)
#[cfg(feature = "thumbs")]
pub mod h264;
pub mod hls;
#[cfg(feature = "hlsproxy")]
pub mod hlsproxy;
pub mod idmigration;
pub mod iframes;
pub mod jobs;
pub mod lifecycle;
pub mod live;
pub mod livewatch;
pub mod marking;
pub mod misc;
pub mod mylist;
pub mod net;
pub mod osk;
pub mod panel;
pub mod playstate;
pub mod prefetch;
pub mod qr;
pub mod related;
pub mod scrub;
pub mod series;
pub mod session;
pub mod settings;
pub mod skip;
pub mod starttiming;
pub mod subtitles;
#[cfg(feature = "thumbs")]
pub mod thumbs;
pub mod trailer;
pub mod vod;
pub mod vodhold;

use std::sync::OnceLock;

/// The HTTP user agent of every request to DR (`Kanal/<core version>`)
pub const USER_AGENT: &str = concat!("Mozilla/5.0 (Web0S; Linux) Kanal/", env!("CARGO_PKG_VERSION"));

static LOG_HOOK: OnceLock<fn(&str)> = OnceLock::new();

/// Where the core's log lines go (one line each, no newline). Set once at start; later calls are ignored. Without a
/// hook the lines are dropped.
pub fn set_log_hook(hook: fn(&str)) {
    let _ = LOG_HOOK.set(hook);
}

/// A log line from the core (what the TV app's `log()` is for its own code)
pub fn log(line: &str) {
    if let Some(hook) = LOG_HOOK.get() {
        hook(line);
    }
}
