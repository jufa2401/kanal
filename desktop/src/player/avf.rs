//! macOS: AVPlayer drawing into an AVPlayerLayer, in an NSView *below* GPUI's view (both are subviews of the window's
//! contentView; GPUI's window background is transparent). The view fills the window and is black; the player's
//! layer sits in it where the video goes (`set_video_rect`: full window, or the Live screen's preview box).
//! AVFoundation plays DR's HLS natively: live TS, on-demand fMP4 with separate audio renditions and AES-128 keys,
//! adaptive bitrate, hardware decode. Picture in picture is AVKit's AVPictureInPictureController on the same layer.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSAutoresizingMaskOptions, NSView, NSWindowOrderingMode};
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspect, AVPlayer, AVPlayerItemStatus, AVPlayerLayer, AVPlayerTimeControlStatus,
};
use objc2_av_kit::{AVPictureInPictureController, AVPictureInPictureControllerDelegate};
use objc2_core_graphics::CGColor;
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::{NSError, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_quartz_core::{CALayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{PipEvent, PlayState, Player, PlayerEvent, Seek, StateTracker, Stats, VideoRect};

/// How long a PiP request waits for AVKit to allow it (the layer must have shown a frame)
const PIP_WAIT: Duration = Duration::from_secs(5);

struct PipIvars {
    events: RefCell<Vec<PipEvent>>,
    /// The player's view: its window is shown again when PiP hands the video back
    view: Retained<NSView>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and PipDelegate does not implement Drop
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KanalPipDelegate"]
    #[ivars = PipIvars]
    struct PipDelegate;

    unsafe impl NSObjectProtocol for PipDelegate {}

    unsafe impl AVPictureInPictureControllerDelegate for PipDelegate {
        #[unsafe(method(pictureInPictureControllerDidStartPictureInPicture:))]
        fn did_start(&self, _c: &AVPictureInPictureController) {
            self.ivars().events.borrow_mut().push(PipEvent::Started);
        }

        #[unsafe(method(pictureInPictureControllerDidStopPictureInPicture:))]
        fn did_stop(&self, _c: &AVPictureInPictureController) {
            self.ivars().events.borrow_mut().push(PipEvent::Stopped);
        }

        #[unsafe(method(pictureInPictureController:failedToStartPictureInPictureWithError:))]
        fn failed(&self, _c: &AVPictureInPictureController, error: &NSError) {
            self.ivars().events.borrow_mut().push(PipEvent::Failed(error.localizedDescription().to_string()));
        }

        /// The PiP window's button back to the app: the window comes back (unhidden, out of the Dock) first
        #[unsafe(method(pictureInPictureController:restoreUserInterfaceForPictureInPictureStopWithCompletionHandler:))]
        fn restore(&self, _c: &AVPictureInPictureController, done: &DynBlock<dyn Fn(Bool)>) {
            show_window(&self.ivars().view);
            self.ivars().events.borrow_mut().push(PipEvent::Restored);
            done.call((Bool::YES,));
        }
    }
);

impl PipDelegate {
    fn new(mtm: MainThreadMarker, view: Retained<NSView>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PipIvars { events: RefCell::new(Vec::new()), view });
        unsafe { msg_send![super(this), init] }
    }
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    /// `Boolean VTIsHardwareDecodeSupported(CMVideoCodecType)` (a FourCharCode)
    fn VTIsHardwareDecodeSupported(codec_type: u32) -> u8;
}

/// The app unhidden and active, the view's window out of the Dock and in front
fn show_window(view: &NSView) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    app.unhide(None);
    if let Some(w) = view.window() {
        if w.isMiniaturized() {
            w.deminiaturize(None);
        }
        w.makeKeyAndOrderFront(None);
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

pub struct AvPlayer {
    mtm: MainThreadMarker,
    view: Retained<NSView>,
    layer: Retained<AVPlayerLayer>,
    player: Option<Retained<AVPlayer>>,
    tracker: StateTracker,
    /// The rect last placed, with the view's height it was placed in: the layer's y counts from the bottom, so a
    /// window that changes height moves a box that stays put in GPUI's (top-down) terms
    rect: Option<(VideoRect, f64)>,
    /// The window's height as GPUI lays it out this frame (`set_window_size`; 0 until the first): the view's own
    /// bounds can still have the old size while a resize is being laid out
    window_h: f64,
    /// A start position to seek to once the item is ready (then it plays)
    pending_start: Option<f64>,
    /// AVKit's PiP on `layer` (None: the Mac has none)
    pip: Option<(Retained<AVPictureInPictureController>, Retained<PipDelegate>)>,
    /// PiP asked for before AVKit allowed it: started when possible, until then
    pip_wanted: Option<Instant>,
}

fn seconds(t: CMTime) -> Option<f64> {
    let s = unsafe { t.seconds() };
    s.is_finite().then_some(s)
}

/// `seekToTime:` lands on a keyframe (seconds off); zero tolerance lands on the time itself
fn seek_player(p: &AVPlayer, to: f64, how: Seek) {
    unsafe {
        let t = CMTime::with_seconds(to.max(0.0), 600);
        match how {
            Seek::Fast => p.seekToTime(t),
            Seek::Exact => p.seekToTime_toleranceBefore_toleranceAfter(t, kCMTimeZero, kCMTimeZero),
        }
    }
}

impl AvPlayer {
    pub fn new(window: &gpui_kit::Window) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        // What AVPlayer decodes besides H.264, for a variant Kanal pins itself (`hls::pick`; from a master AVPlayer picks
        // its own): HEVC on every Mac this app runs on (Apple silicon), AV1 where VideoToolbox decodes it in hardware
        // (M3 and later; AVFoundation has no software AV1)
        let av1 = unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(*b"av01")) } != 0;
        kanal_core::hls::set_decodes(kanal_core::hls::Decodes { hevc: true, av1 });
        eprintln!("kanal: decodes H.264, HEVC{}", if av1 { ", AV1" } else { " (no AV1 in hardware)" });
        let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return Err("not an AppKit window".into()) };
        // SAFETY: GPUI's AppKit handle is its live NSView (GPUIView) for the window's lifetime
        let gpui_view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
        let content = unsafe { gpui_view.superview() }.ok_or("GPUI's view has no superview")?;

        // A black, layer-hosting view over the whole window; the player's layer goes inside it
        let view = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        let root = CALayer::new();
        let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(None) };
        unsafe {
            root.setBackgroundColor(Some(&CGColor::new_generic_gray(0.0, 1.0)));
            if let Some(g) = AVLayerVideoGravityResizeAspect {
                layer.setVideoGravity(g);
            }
            layer.setBackgroundColor(Some(&CGColor::new_generic_gray(0.0, 1.0)));
        }
        root.addSublayer(&layer);
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        // Below GPUI's view: the OSD and subtitles GPUI draws stay on top of the video
        content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
        // PiP is made at once: AVKit needs a while (the layer showing frames) before it allows starting
        let pip = unsafe { AVPictureInPictureController::isPictureInPictureSupported() }
            .then(|| unsafe { AVPictureInPictureController::initWithPlayerLayer(AVPictureInPictureController::alloc(), &layer) })
            .flatten()
            .map(|c| {
                let d = PipDelegate::new(mtm, view.clone());
                unsafe { c.setDelegate(Some(ProtocolObject::from_ref(&*d))) };
                (c, d)
            });
        if pip.is_none() {
            eprintln!("kanal: no picture in picture on this Mac");
        }
        Ok(AvPlayer {
            mtm,
            view,
            layer,
            player: None,
            tracker: StateTracker::default(),
            rect: None,
            window_h: 0.0,
            pending_start: None,
            pip,
            pip_wanted: None,
        })
    }

    /// A PiP request waiting for AVKit: started once possible, given up after `PIP_WAIT`
    fn start_pip_when_possible(&mut self, out: &mut Vec<PlayerEvent>) {
        let Some(asked) = self.pip_wanted else { return };
        let Some((c, _)) = &self.pip else { return };
        if unsafe { c.isPictureInPicturePossible() } {
            self.pip_wanted = None;
            unsafe { c.startPictureInPicture() };
        } else if asked.elapsed() > PIP_WAIT {
            self.pip_wanted = None;
            out.push(PlayerEvent::Pip(PipEvent::Failed("Billede i billede kan ikke starte lige nu".into())));
        }
    }

    fn error(&self) -> Option<String> {
        let item = unsafe { self.player.as_ref()?.currentItem() }?;
        if unsafe { item.status() } != AVPlayerItemStatus::Failed {
            return None;
        }
        Some(unsafe { item.error() }.map(|e| e.localizedDescription().to_string()).unwrap_or_else(|| "playback failed".into()))
    }

    /// A start position waits for the item to be ready: seek there, then play
    fn start_when_ready(&mut self) {
        let Some(start) = self.pending_start else { return };
        let Some(p) = &self.player else { return };
        let Some(item) = (unsafe { p.currentItem() }) else { return };
        if unsafe { item.status() } == AVPlayerItemStatus::ReadyToPlay {
            self.pending_start = None;
            // The resume position exactly, not the keyframe before it
            seek_player(p, start, Seek::Exact);
            unsafe { p.play() };
        }
    }
}

impl Player for AvPlayer {
    fn load(&mut self, url: &str) -> Result<(), String> {
        self.load_at(url, 0.0)
    }

    fn load_at(&mut self, url: &str, start: f64) -> Result<(), String> {
        let ns_url = NSURL::URLWithString(&NSString::from_str(url)).ok_or_else(|| format!("bad URL {url}"))?;
        let player = unsafe { AVPlayer::playerWithURL(&ns_url, self.mtm) };
        unsafe {
            if let Some(old) = &self.player {
                old.pause();
            }
            self.layer.setPlayer(Some(&player));
        }
        self.pending_start = (start > 0.0).then_some(start);
        if self.pending_start.is_none() {
            unsafe { player.play() };
        }
        self.player = Some(player);
        self.tracker = StateTracker::default();
        Ok(())
    }

    fn play(&mut self) {
        if let Some(p) = &self.player {
            unsafe { p.play() }
        }
    }

    fn pause(&mut self) {
        if let Some(p) = &self.player {
            unsafe { p.pause() }
        }
    }

    fn seek(&mut self, to: f64, how: Seek) {
        if self.pending_start.is_some() {
            self.pending_start = Some(to.max(0.0));
            return;
        }
        if let Some(p) = &self.player {
            seek_player(p, to, how);
        }
    }

    fn position(&self) -> Option<f64> {
        if let Some(s) = self.pending_start {
            return Some(s);
        }
        seconds(unsafe { self.player.as_ref()?.currentTime() })
    }

    fn duration(&self) -> Option<f64> {
        let item = unsafe { self.player.as_ref()?.currentItem() }?;
        seconds(unsafe { item.duration() }) // indefinite (NaN) for live
    }

    fn state(&self) -> PlayState {
        let Some(p) = &self.player else { return PlayState::Loading };
        if self.error().is_some() {
            return PlayState::Failed;
        }
        if self.pending_start.is_some() {
            return PlayState::Loading;
        }
        // In PiP the layer in the window shows nothing (not "ready"), the video plays on in the PiP window
        let ready = unsafe { self.layer.isReadyForDisplay() } || self.pip_active();
        if let (Some(pos), Some(dur)) = (self.position(), self.duration())
            && dur > 0.0
            && pos >= dur - 0.25
        {
            return PlayState::Ended;
        }
        match unsafe { p.timeControlStatus() } {
            AVPlayerTimeControlStatus::Playing if ready => PlayState::Playing,
            AVPlayerTimeControlStatus::Paused => PlayState::Paused,
            _ if ready => PlayState::Buffering,
            _ => PlayState::Loading,
        }
    }

    fn poll_events(&mut self) -> Vec<PlayerEvent> {
        self.start_when_ready();
        let mut out = Vec::new();
        if self.player.is_some() {
            let (state, error) = (self.state(), self.error());
            self.tracker.update(state, error, &mut out);
        }
        self.start_pip_when_possible(&mut out);
        if let Some((_, d)) = &self.pip {
            out.extend(d.ivars().events.borrow_mut().drain(..).map(PlayerEvent::Pip));
        }
        out
    }

    fn set_video_rect(&mut self, r: VideoRect) {
        let h = if self.window_h > 0.0 { self.window_h } else { self.view.bounds().size.height };
        if self.rect == Some((r, h)) {
            return;
        }
        self.rect = Some((r, h));
        // The hosting layer is not flipped: y counts from the bottom
        let y = h - (r.y + r.h) as f64;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setFrame(NSRect::new(NSPoint::new(r.x as f64, y), NSSize::new(r.w as f64, r.h as f64)));
        CATransaction::commit();
    }

    fn set_window_size(&mut self, _w: f32, h: f32) {
        self.window_h = h as f64;
    }

    fn stats(&self) -> Stats {
        let mut s = Stats::default();
        let Some(item) = self.player.as_ref().and_then(|p| unsafe { p.currentItem() }) else { return s };
        let size = unsafe { item.presentationSize() };
        if size.width > 0.0 {
            s.width = Some(size.width as u32);
            s.height = Some(size.height as u32);
        }
        // The video track's rate as it plays (0 until frames come)
        s.frame_rate = unsafe { item.tracks() }.iter().map(|t| unsafe { t.currentVideoFrameRate() }).find(|f| *f > 0.0);
        if let Some(log) = unsafe { item.accessLog() } {
            let events = unsafe { log.events() };
            // One access-log event per variant switch; the counts add up over all of them
            let (mut dropped, mut stalls) = (0i64, 0i64);
            for e in events.iter() {
                dropped += unsafe { e.numberOfDroppedVideoFrames() }.max(0) as i64;
                stalls += unsafe { e.numberOfStalls() }.max(0) as i64;
            }
            s.dropped_frames = Some(dropped);
            s.stalls = Some(stalls);
            if let Some(last) = events.lastObject() {
                s.indicated_bitrate = Some(unsafe { last.indicatedBitrate() });
                s.observed_bitrate = Some(unsafe { last.observedBitrate() });
            }
        }
        s.decoder = Some("AVFoundation/VideoToolbox".into());
        s
    }

    fn stop(&mut self) {
        self.pending_start = None;
        self.pip_wanted = None;
        if let Some(p) = self.player.take() {
            unsafe {
                p.pause();
                self.layer.setPlayer(None);
            }
        }
    }

    fn set_volume(&mut self, gain: f64) {
        if let Some(p) = &self.player {
            unsafe { p.setVolume(gain.clamp(0.0, 1.0) as f32) }
        }
    }

    fn set_muted(&mut self, on: bool) {
        // Each load makes a new AVPlayer, which starts with sound
        if let Some(p) = &self.player {
            unsafe { p.setMuted(on) }
        }
    }

    fn set_pip(&mut self, on: bool) -> Result<(), String> {
        let Some((c, _)) = &self.pip else { return Err("Billede i billede findes ikke på denne Mac".into()) };
        if on {
            if self.player.is_none() {
                return Err("Der afspilles ikke noget".into());
            }
            if !unsafe { c.isPictureInPictureActive() } {
                self.pip_wanted = Some(Instant::now());
                let mut out = Vec::new();
                self.start_pip_when_possible(&mut out);
            }
        } else {
            self.pip_wanted = None;
            if unsafe { c.isPictureInPictureActive() } {
                unsafe { c.stopPictureInPicture() };
            }
        }
        Ok(())
    }

    fn pip_active(&self) -> bool {
        self.pip.as_ref().is_some_and(|(c, _)| unsafe { c.isPictureInPictureActive() })
    }

}

impl Drop for AvPlayer {
    fn drop(&mut self) {
        self.stop();
        self.view.removeFromSuperview();
    }
}
