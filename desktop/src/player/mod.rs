//! Video playback behind one trait, so the UI does not care which player draws the frames.
//!
//! Each OS uses its own player (docs/video.md): AVFoundation (AVPlayer + AVPlayerLayer) on macOS, GStreamer
//! (playbin3) on Linux and Windows. GStreamer's picture goes to a [`VideoOut`]: waylandsink on a subsurface of the
//! window on Linux (`wayland_out.rs`), the Windows output in `win_video.rs`. All of them put the video *under* the
//! GPUI window's content: GPUI's window is transparent, the app leaves a hole where the video goes and draws its OSD
//! and subtitles over it.

#[cfg(target_os = "macos")]
mod avf;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod gst;
#[cfg(target_os = "linux")]
mod wayland_out;
/// The Windows video output (a DirectComposition visual between GPUI's surfaces, fed by d3d11videosink; docs/video.md
/// "Windows"); `pub` for app.rs's `win_video::on_ui_surface`
#[cfg(target_os = "windows")]
pub mod win_video;

use gpui_kit::Window;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Loading,
    Playing,
    Paused,
    Buffering,
    Ended,
    Failed,
}

/// How exactly a seek lands
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// At the nearest keyframe before the time (quick). No caller since the keys scrub without seeking (0.8.0); the
    /// backends keep the quick path
    #[allow(dead_code)]
    Fast,
    /// At the time itself (the resume position, a click on the bar, the presses' final target)
    Exact,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    State(PlayState),
    Error(String),
    /// macOS only (GStreamer has no picture in picture)
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Pip(PipEvent),
}

/// Picture in picture (macOS: AVPictureInPictureController)
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq)]
pub enum PipEvent {
    Started,
    Stopped,
    /// The PiP window's "back to the app" button: the player has shown the app's window again
    Restored,
    Failed(String),
}

/// Where the video goes, in logical pixels from the window content's top left (the rest of the window is black
/// under the UI on macOS)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Where a pipeline's picture goes: the platform's video sink and the surface it draws on, under GPUI's UI
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub trait VideoOut {
    /// A video sink for a new pipeline, already set up to draw on this output
    fn make_sink(&mut self) -> Result<gstreamer::Element, String>;
    /// The video's area in the window, logical px (None: no video area; hide it)
    fn set_rect(&mut self, rect: Option<VideoRect>);
    /// The window's content size, logical px, every render
    fn set_window_size(&mut self, w: f32, h: f32);
    /// Called once per poll of the bus (Wayland: commit and flush the holder)
    fn tick(&mut self) {}
    /// The pipeline was stopped (the sink is gone)
    fn stopped(&mut self) {}
}

/// What the player reports about playback quality (None = the backend cannot tell)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub dropped_frames: Option<i64>,
    pub rendered_frames: Option<u64>,
    pub stalls: Option<i64>,
    /// bits per second
    pub indicated_bitrate: Option<f64>,
    pub observed_bitrate: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Frames per second of the video playing now (AVPlayerItemTrack.currentVideoFrameRate)
    pub frame_rate: Option<f32>,
    /// The decoder in use, when the backend knows (GStreamer)
    pub decoder: Option<String>,
}

impl Stats {
    pub fn line(&self) -> String {
        let mut parts = Vec::new();
        if let (Some(w), Some(h)) = (self.width, self.height) {
            parts.push(format!("{w}x{h}"));
        }
        if let Some(f) = self.frame_rate {
            parts.push(format!("{f:.0}fps"));
        }
        if let Some(d) = self.dropped_frames {
            parts.push(format!("dropped={d}"));
        }
        if let Some(r) = self.rendered_frames {
            parts.push(format!("rendered={r}"));
        }
        if let Some(s) = self.stalls {
            parts.push(format!("stalls={s}"));
        }
        if let Some(b) = self.indicated_bitrate {
            parts.push(format!("variant={:.1}Mbit/s", b / 1e6));
        }
        if let Some(b) = self.observed_bitrate {
            parts.push(format!("net={:.1}Mbit/s", b / 1e6));
        }
        if let Some(d) = &self.decoder {
            parts.push(format!("decoder={d}"));
        }
        parts.join(" ")
    }
}

pub trait Player {
    /// Start playing an HLS address
    fn load(&mut self, url: &str) -> Result<(), String>;
    /// Start playing at exactly `start` seconds (an on-demand title's resume position). A backend that cannot seek
    /// before the stream is ready seeks right after loading.
    fn load_at(&mut self, url: &str, start: f64) -> Result<(), String> {
        self.load(url)?;
        if start > 0.0 {
            self.seek(start, Seek::Exact);
        }
        Ok(())
    }
    fn play(&mut self);
    fn pause(&mut self);
    fn seek(&mut self, seconds: f64, how: Seek);
    /// Seconds from the start (for live: of the seekable window)
    fn position(&self) -> Option<f64>;
    /// None for live streams
    fn duration(&self) -> Option<f64>;
    fn state(&self) -> PlayState;
    /// Errors and state changes since the last call
    fn poll_events(&mut self) -> Vec<PlayerEvent>;
    fn set_video_rect(&mut self, rect: VideoRect);
    /// The window's content size in logical pixels, every render (GStreamer: the black holder under the whole window;
    /// AVPlayer's view follows the window itself)
    fn set_window_size(&mut self, _w: f32, _h: f32) {}
    fn stats(&self) -> Stats;
    fn stop(&mut self);
    /// Sound off or on for what is loaded now (a preview clip plays muted); the next load starts with sound again
    fn set_muted(&mut self, _on: bool) {}
    /// The gain of what is loaded now, 0.0-1.0 linear (`Video` says it again after every load)
    fn set_volume(&mut self, _gain: f64) {}
    /// Picture in picture on or off; it starts as soon as the OS allows (a `PipEvent` says how it went)
    fn set_pip(&mut self, _on: bool) -> Result<(), String> {
        Err("Billede i billede findes ikke her".into())
    }
    fn pip_active(&self) -> bool {
        false
    }
}

/// The OS's player, attached under `window`'s content
pub fn create(window: &Window) -> Result<Box<dyn Player>, String> {
    #[cfg(target_os = "macos")]
    return avf::AvPlayer::new(window).map(|p| Box::new(p) as Box<dyn Player>);
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    return gst::GstPlayer::new(window).map(|p| Box::new(p) as Box<dyn Player>);
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = window;
        Err("no video player on this OS".into())
    }
}

/// The address the OS's player plays an AES-128 HLS master from. AVPlayer decrypts DR's AES-128 itself. GStreamer's
/// hlsdemux2 (1.28.9) also decrypts DR's *clear* init section (its `EXT-X-MAP` comes before the `EXT-X-KEY`) with the
/// segment key, rejects it ("Invalid PKCS7 padding") and stalls at Loading, so on Linux and Windows (the same
/// GStreamer) the stream goes through kanal-core's decrypting proxy (127.0.0.1), as on the TV; if it cannot start,
/// the address as it is.
pub fn aes128_url(master: &str) -> String {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    match kanal_core::hlsproxy::url_for(master) {
        Ok(url) => return url,
        Err(e) => eprintln!("kanal: hlsproxy: {e}; playing the address directly"),
    }
    master.to_string()
}

/// Before anything else in `main` (no other thread yet): on Windows, points GStreamer at the runtime bundled beside
/// kanal.exe (`gst::use_bundled_runtime`); nothing elsewhere
pub fn prepare_runtime() {
    #[cfg(target_os = "windows")]
    gst::use_bundled_runtime();
}

/// Turns polled player states into change events (both backends poll their player)
#[derive(Debug, Default)]
pub struct StateTracker {
    last: Option<PlayState>,
    last_error: Option<String>,
}

impl StateTracker {
    pub fn update(&mut self, state: PlayState, error: Option<String>, out: &mut Vec<PlayerEvent>) {
        if let Some(e) = error
            && self.last_error.as_ref() != Some(&e)
        {
            self.last_error = Some(e.clone());
            out.push(PlayerEvent::Error(e));
        }
        if self.last != Some(state) {
            self.last = Some(state);
            out.push(PlayerEvent::State(state));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_reports_changes_once() {
        let mut t = StateTracker::default();
        let mut ev = Vec::new();
        t.update(PlayState::Loading, None, &mut ev);
        t.update(PlayState::Loading, None, &mut ev);
        t.update(PlayState::Playing, None, &mut ev);
        t.update(PlayState::Failed, Some("boom".into()), &mut ev);
        t.update(PlayState::Failed, Some("boom".into()), &mut ev);
        assert_eq!(
            ev,
            vec![
                PlayerEvent::State(PlayState::Loading),
                PlayerEvent::State(PlayState::Playing),
                PlayerEvent::Error("boom".into()),
                PlayerEvent::State(PlayState::Failed)
            ]
        );
    }

    #[test]
    fn stats_line() {
        let s = Stats { width: Some(1920), height: Some(1080), dropped_frames: Some(2), indicated_bitrate: Some(8_604_736.0), ..Default::default() };
        assert_eq!(s.line(), "1920x1080 dropped=2 variant=8.6Mbit/s");
        let f = Stats { width: Some(1920), height: Some(1080), frame_rate: Some(50.0), ..Default::default() };
        assert_eq!(f.line(), "1920x1080 50fps");
    }
}
