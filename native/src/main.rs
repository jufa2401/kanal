//! Kanal on the TV: Bolli DR's web app (src/, TypeScript) in Rust for LG webOS. The UI is drawn with webosbrew's SDL3
//! (linked in; the TV's own SDL2 when SDL3 does not start), LG's fonts and DR's artwork (src/sdl/);
//! live channels play through the TV's media server into an exported video window under the app's surface
//! (media.rs). (Feeding frames to NDL DirectMedia from the app was tried first: its low-delay decoder showed DR's
//! B-frame video choppily, so that player, its TS demuxer and AAC decoder are gone.)
//!
//! Layout: app.rs the shell (menu, sections, view stack, focus, live playback), ui/ the framework (View trait,
//! drawing, images, theme, tiles, rows, menu), views/ the screens. DR's API (ports of src/dr/api/*.ts), the models
//! behind the screens and the store are the `kanal-core` crate (core/), shared with the desktop app.

// The platform-independent code is the `kanal-core` crate; these re-exports keep `crate::api::...` and friends
// as the paths the TV app's modules use
pub use kanal_core::{api, danish_time, hls, hlsproxy, jobs, live, livewatch, marking, mylist, net, osk, playstate, prefetch, qr, scrub, series, session, settings, skip, starttiming, subtitles, thumbs, vod};

mod app;
mod datadir;
mod dr;
mod keys;
// The TV's glibc lacks the libm calls newer Rust emits for f32/f64 min/max (host tests build it too)
mod libm_c23;
mod lifecycle;
mod luna;
mod media;
mod misc;
mod playlog;
mod preview;
mod shell;
mod sdl;
mod ui;
mod views;
mod vodhold;

use std::io::Write;
use std::time::Instant;

const LOG: &str = "/tmp/kanal-tv.log";
const LOG_BEFORE: &str = "/tmp/kanal-tv.previous.log";

pub fn log(line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(LOG) {
        let _ = writeln!(f, "{:>8.3} {line}", started().elapsed().as_secs_f64());
    }
}

fn started() -> &'static Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now)
}

fn main() {
    started();
    kanal_core::set_log_hook(log);
    // --probe: load the TV's libraries and every symbol, no window (a check over SSH that disturbs nothing)
    if std::env::args().any(|a| a == "--probe") {
        println!("{}", sdl::probe());
        // --probe-net: DR's channels and front page over HTTPS from the TV
        if std::env::args().any(|a| a == "--probe-net") {
            let net = net::Net::new();
            match dr::channels(&net) {
                Ok(c) => println!("channels: {}", c.iter().map(|c| c.title.as_str()).collect::<Vec<_>>().join(", ")),
                Err(e) => println!("channels failed: {e}"),
            }
            match api::catalog::get_page(&net, "/") {
                Ok(p) => println!("forside: {} rows: {}", p.rows.len(), p.rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>().join(" | ")),
                Err(e) => println!("forside failed: {e}"),
            }
        }
        return;
    }
    // The last run's log is kept beside this one: a stuck picture is often followed by a restart
    let _ = std::fs::rename(LOG, LOG_BEFORE);
    log(&format!("start {} APPID={:?}", env!("CARGO_PKG_VERSION"), std::env::var("APPID").ok()));
    // Which scrub preview decoder this build has (package.ts reads its tag in the binary)
    log(kanal_core::h264::banner());
    // The media server decodes HEVC and AV1 in hardware (LG's 2020 TVs, webOS 5, the app's target: the CX plays both up
    // to 4K): a master that offers them is played in them (`hls::pick`); DR serves H.264 only today
    kanal_core::hls::set_decodes(kanal_core::hls::Decodes::ALL);
    if let Err(e) = app::run() {
        log(&format!("error: {e}"));
        std::process::exit(1);
    }
    log("exit");
}
