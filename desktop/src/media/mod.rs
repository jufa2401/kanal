//! The OS's media controls: the keyboard's media keys, AirPods and Control Center send *remote commands*, and the
//! app tells the system what plays (*Now Playing*: title, programme, artwork, elapsed / duration, live).
//!
//! macOS: `MPRemoteCommandCenter` and `MPNowPlayingInfoCenter` (`mac.rs`). The handlers run on the main thread,
//! queue a [`Remote`] and wake the app's tick, which hands it to the screen in front (`Screen::remote`). Every tick
//! the screen in front says what plays (`Screen::now_playing`); [`MediaSession`] passes it on only when something
//! changed that the system cannot work out itself (it runs the clock on from elapsed + rate), and clears it when
//! nothing plays.
//!
//! Linux: MPRIS through `souvlaki` (`linux.rs`, same model: its D-Bus thread queues a [`Remote`] and wakes the
//! tick). On macOS `souvlaki` is not used: its macOS side has no skip ±10 s commands, no live flag and does not
//! enable or disable the commands per title, which `mac.rs` does. Also on Linux, the display is kept awake
//! (`keepawake`: org.freedesktop.ScreenSaver) while a video plays, and let go on pause, stop or leaving the player
//! (macOS: AVPlayer keeps the display awake itself while it plays video).
//!
//! Windows: the display is kept awake as on Linux (`keepawake`: SetThreadExecutionState, on the main thread that
//! also lets go). No media keys or Now Playing yet: `souvlaki`'s Windows side (SystemMediaTransportControls) needs
//! the window's HWND when it starts, and this session starts before the window exists.
// Windows: nothing sends remote commands yet (above)
#![cfg_attr(target_os = "windows", allow(dead_code))]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;

use std::io::Read;
use std::sync::{Mutex, OnceLock};

use kanal_core::jobs::{Jobs, Pending};

/// What the system's controls ask for
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Remote {
    Play,
    Pause,
    Toggle,
    /// Seconds forward (the skip buttons' interval)
    SkipForward(f64),
    SkipBackward(f64),
    /// The next episode (on demand) or channel (live)
    NextTrack,
    /// The previous episode (on demand) or channel (live)
    PreviousTrack,
}

/// The skip buttons' interval, seconds
pub const SKIP_S: f64 = 10.0;

/// What plays, for the system's Now Playing
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    /// The programme / channel line under the title
    pub programme: String,
    /// DR's picture ('' = none)
    pub artwork_url: String,
    /// Seconds from the start
    pub elapsed: f64,
    /// None for live
    pub duration: Option<f64>,
    pub playing: bool,
    pub live: bool,
    /// The skip buttons work (on demand)
    pub can_skip: bool,
    /// The next-track button works (a next episode, another channel)
    pub has_next: bool,
    /// The previous-track button works (a previous episode, another channel)
    pub has_prev: bool,
}

/// Elapsed may drift this far (seconds) from where the system's clock has it before it is sent again
const DRIFT_S: f64 = 1.5;

/// Whether `new` must go to the system, given what it was last told (`prev`, `prev_at_ms`) and the time now
pub fn needs_push(prev: Option<&NowPlaying>, prev_at_ms: u64, new: &NowPlaying, now_ms: u64) -> bool {
    let Some(p) = prev else { return true };
    let same = |a: &NowPlaying, b: &NowPlaying| NowPlaying { elapsed: 0.0, ..a.clone() } == NowPlaying { elapsed: 0.0, ..b.clone() };
    if !same(p, new) {
        return true;
    }
    if new.live {
        return false;
    }
    // The system runs the clock on at rate 1 while playing
    let rate = if p.playing { 1.0 } else { 0.0 };
    let expected = p.elapsed + rate * now_ms.saturating_sub(prev_at_ms) as f64 / 1000.0;
    (new.elapsed - expected).abs() > DRIFT_S
}

/// Commands from the system's handlers, waiting for the next tick
static QUEUE: Mutex<Vec<Remote>> = Mutex::new(Vec::new());
static WAKE: OnceLock<crate::ui::Wake> = OnceLock::new();

/// A command came in (from the OS's handler or a test): queued, and the app's tick woken
pub fn push(cmd: Remote) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(cmd);
    }
    if let Some(w) = WAKE.get() {
        w();
    }
}

/// The commands since the last call
pub fn drain() -> Vec<Remote> {
    QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}

/// Artwork downloads give up past this size
const ARTWORK_MAX: u64 = 4 * 1024 * 1024;

/// The app's side of Now Playing: what the system was told, and the artwork's download
pub struct MediaSession {
    last: Option<NowPlaying>,
    last_at_ms: u64,
    artwork_url: String,
    artwork: Option<Vec<u8>>,
    artwork_job: Pending<Vec<u8>>,
    #[cfg(target_os = "macos")]
    mac: Option<mac::MacMedia>,
    #[cfg(target_os = "linux")]
    linux: Option<linux::LinuxMedia>,
    /// Linux and Windows: held while a video plays (the display stays on), dropped to let it sleep again
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    awake: Option<keepawake::KeepAwake>,
    /// What `keep_awake` last decided (acted on only when it changes)
    awake_wanted: bool,
}

/// Whether the display should be kept awake: something plays (not paused, not stopped, not left)
pub fn keep_awake(now: Option<&NowPlaying>) -> bool {
    now.is_some_and(|np| np.playing)
}

impl MediaSession {
    /// Registers the command handlers with the OS; `wake` runs the app's tick when one fires
    pub fn start(wake: crate::ui::Wake) -> MediaSession {
        let _ = WAKE.set(wake);
        MediaSession {
            last: None,
            last_at_ms: 0,
            artwork_url: String::new(),
            artwork: None,
            artwork_job: Pending::none(),
            #[cfg(target_os = "macos")]
            mac: mac::MacMedia::new(),
            #[cfg(target_os = "linux")]
            linux: linux::LinuxMedia::new(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            awake: None,
            awake_wanted: false,
        }
    }

    /// Holds or lets go of the display (Linux and Windows; a no-op on macOS)
    fn set_awake(&mut self, wanted: bool) {
        if wanted == self.awake_wanted {
            return;
        }
        self.awake_wanted = wanted;
        // Linux: `gnome-session-inhibit --list` shows "dk.kanal.desktop: Video afspilles (idle)" while playing,
        // nothing once paused (checked on GNOME 51)
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            self.awake = None;
            if wanted {
                let made = keepawake::Builder::default()
                    .display(true)
                    .reason("Video afspilles")
                    .app_name("Kanal")
                    .app_reverse_domain(crate::APP_ID)
                    .create();
                match made {
                    Ok(a) => self.awake = Some(a),
                    Err(e) => eprintln!("kanal: cannot keep the display awake ({e})"),
                }
            }
            eprintln!("kanal: display kept awake: {}", self.awake.is_some());
        }
    }

    /// Every tick: what plays now (None: nothing; the system's Now Playing is cleared)
    pub fn update(&mut self, now: Option<NowPlaying>, now_ms: u64, jobs: &Jobs) {
        let mut artwork_arrived = false;
        if let Some(r) = self.artwork_job.poll() {
            match r {
                Ok(bytes) => {
                    self.artwork = Some(bytes);
                    artwork_arrived = true;
                }
                Err(e) => eprintln!("kanal: now playing artwork: {e}"),
            }
        }
        self.set_awake(keep_awake(now.as_ref()));
        let Some(np) = now else {
            if self.last.take().is_some() {
                eprintln!("kanal: now playing cleared");
                self.artwork_url.clear();
                self.artwork = None;
                self.artwork_job = Pending::none();
                #[cfg(target_os = "macos")]
                if let Some(m) = &self.mac {
                    m.clear();
                }
                #[cfg(target_os = "linux")]
                if let Some(m) = &mut self.linux {
                    m.clear();
                }
            }
            return;
        };
        if np.artwork_url != self.artwork_url {
            self.artwork_url = np.artwork_url.clone();
            self.artwork = None;
            self.artwork_job = Pending::none();
            // (On Linux the desktop loads the address itself)
            if cfg!(target_os = "macos") && !np.artwork_url.is_empty() {
                let url = np.artwork_url.clone();
                self.artwork_job = jobs.run(move |net| {
                    let mut buf = Vec::new();
                    net.reader(&url)?.take(ARTWORK_MAX).read_to_end(&mut buf).map_err(|e| format!("{url}: {e}"))?;
                    Ok(buf)
                });
            }
        }
        if !artwork_arrived && !needs_push(self.last.as_ref(), self.last_at_ms, &np, now_ms) {
            return;
        }
        if self.last.as_ref().is_none_or(|l| l.title != np.title || l.playing != np.playing || artwork_arrived) {
            eprintln!(
                "kanal: now playing \"{}\" / \"{}\" {} at {:.0}s of {} artwork={}",
                np.title,
                np.programme,
                if np.playing { "playing" } else { "paused" },
                np.elapsed,
                np.duration.map_or("live".to_string(), |d| format!("{d:.0}s")),
                self.artwork.as_ref().map_or(0, |a| a.len())
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(m) = &self.mac {
            m.set(&np, self.artwork.as_deref());
        }
        #[cfg(target_os = "linux")]
        if let Some(m) = &mut self.linux {
            m.set(&np);
        }
        self.last = Some(np);
        self.last_at_ms = now_ms;
    }
}

#[cfg(test)]
mod tests {
    use super::{NowPlaying, Remote, drain, keep_awake, needs_push, push};

    #[test]
    fn the_display_is_kept_awake_only_while_something_plays() {
        assert!(keep_awake(Some(&vod(10.0, true))));
        assert!(!keep_awake(Some(&vod(10.0, false))), "paused");
        assert!(!keep_awake(None), "stopped or left the player");
    }

    fn vod(elapsed: f64, playing: bool) -> NowPlaying {
        NowPlaying { title: "Afsnit 1".into(), programme: "Serie".into(), elapsed, duration: Some(3000.0), playing, can_skip: true, ..Default::default() }
    }

    #[test]
    fn pushes_changes_not_the_running_clock() {
        let a = vod(100.0, true);
        assert!(needs_push(None, 0, &a, 0), "the first one always");
        // Playing: 5 s later at 105 s is what the system expects
        assert!(!needs_push(Some(&a), 0, &vod(105.0, true), 5000));
        assert!(!needs_push(Some(&a), 0, &vod(106.0, true), 5000), "a second's drift is fine");
        // A seek
        assert!(needs_push(Some(&a), 0, &vod(160.0, true), 5000));
        // Paused: the clock stands
        let p = vod(100.0, false);
        assert!(!needs_push(Some(&p), 0, &vod(100.0, false), 60_000));
        assert!(needs_push(Some(&a), 0, &vod(105.0, false), 5000), "play state changed");
        // Another title
        assert!(needs_push(Some(&a), 0, &NowPlaying { title: "Afsnit 2".into(), ..vod(105.0, true) }, 5000));
    }

    #[test]
    fn a_previous_button_that_comes_or_goes_is_pushed() {
        let a = vod(100.0, true);
        assert!(needs_push(Some(&a), 0, &NowPlaying { has_prev: true, ..vod(100.0, true) }, 0));
        assert!(!needs_push(Some(&a), 0, &vod(100.0, true), 0));
    }

    #[test]
    fn live_has_no_clock_to_drift() {
        let l = NowPlaying { title: "Nyheder".into(), programme: "DR1".into(), live: true, playing: true, has_next: true, ..Default::default() };
        assert!(!needs_push(Some(&l), 0, &NowPlaying { elapsed: 999.0, ..l.clone() }, 1000));
        assert!(needs_push(Some(&l), 0, &NowPlaying { title: "Vejret".into(), ..l.clone() }, 1000));
    }

    #[test]
    fn commands_queue_until_drained() {
        push(Remote::Toggle);
        push(Remote::SkipForward(10.0));
        let got = drain();
        assert!(got.ends_with(&[Remote::Toggle, Remote::SkipForward(10.0)]));
        assert!(drain().is_empty());
    }
}
