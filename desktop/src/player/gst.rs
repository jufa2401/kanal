//! Linux (Wayland): GStreamer playbin3 (hlsdemux2, hardware decoders preferred) drawing with waylandsink into a
//! subsurface tree that sits *below* GPUI's window surface, on GPUI's own wl_display.
//!
//! waylandsink embeds by creating a subsurface of the surface it is given, and Wayland stacks a new subsurface
//! above its parent, which would cover GPUI's OSD. So the app makes its own "holder" subsurface (a black buffer
//! the size of the window, as macOS's black view) placed below GPUI's surface and gives *that* to waylandsink,
//! with the video area as the sink's render rectangle: the whole video subtree then composites under the UI,
//! GPUI's transparent pixels show it, and what GPUI leaves unpainted elsewhere is black, not the desktop. Frames go decoder -> compositor
//! (dmabuf or shm) with no copy through the app.
//!
//! Run on a Linux PC (CachyOS, GNOME 51 Wayland, NVIDIA 580, GStreamer 1.28.9): DR1 1080p50 and AES-128 on demand
//! (through core's proxy: `super::aes128_url`) play with nvh264dec, 0 dropped frames (docs/video.md "Linux").

use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};

use gstreamer as gst;
use gstreamer::glib;
use gstreamer::prelude::*;
use gstreamer_video::prelude::*;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry, wl_shm,
    wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

use crate::decoder::{self, HwRank};
use super::{PlayState, Player, PlayerEvent, Seek, StateTracker, Stats, VideoRect};

#[link(name = "gstwayland-1.0")]
unsafe extern "C" {
    fn gst_wl_display_handle_context_new(display: *mut c_void) -> *mut gst::ffi::GstContext;
}

/// Hardware decoders that playbin3 should pick over libav when present (NVIDIA NVDEC, VA-API)
const HW_DECODERS: &[&str] = &["nvh264dec", "nvh265dec", "nvav1dec", "vah264dec", "vah265dec", "vaav1dec"];

struct WlState;

impl Dispatch<WlRegistry, GlobalListContents> for WlState {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(WlState: ignore WlCompositor);
delegate_noop!(WlState: ignore WlSubcompositor);
delegate_noop!(WlState: ignore WlSurface);
delegate_noop!(WlState: ignore WlSubsurface);
delegate_noop!(WlState: ignore WlRegion);
delegate_noop!(WlState: ignore WlShm);
delegate_noop!(WlState: ignore WlShmPool);
delegate_noop!(WlState: ignore WlBuffer);

/// The holder subsurface under GPUI's surface
struct Holder {
    conn: Connection,
    queue: EventQueue<WlState>,
    compositor: WlCompositor,
    shm: WlShm,
    surface: WlSurface,
    sub: WlSubsurface,
    buffer: Option<WlBuffer>,
    size: (i32, i32),
}

impl Holder {
    fn new(display: *mut c_void, parent: *mut c_void) -> Result<Self, String> {
        // SAFETY: GPUI's wl_display lives as long as the app; the backend only borrows it
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<WlState>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals.bind(&qh, 4..=6, ()).map_err(|e| format!("wl_compositor: {e}"))?;
        let subcompositor: WlSubcompositor = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("wl_subcompositor: {e}"))?;
        let shm: WlShm = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("wl_shm: {e}"))?;
        // SAFETY: GPUI's window handle is its live wl_surface proxy
        let parent_id = unsafe { ObjectId::from_ptr(WlSurface::interface(), parent.cast()) }.map_err(|e| format!("GPUI surface: {e:?}"))?;
        let parent = WlSurface::from_id(&conn, parent_id).map_err(|e| format!("GPUI surface: {e:?}"))?;

        let surface = compositor.create_surface(&qh, ());
        let sub = subcompositor.get_subsurface(&surface, &parent, &qh, ());
        sub.place_below(&parent);
        sub.set_desync();
        // Clicks and keys go to GPUI, never to the video
        let region = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let mut h = Holder { conn, queue, compositor, shm, surface, sub, buffer: None, size: (0, 0) };
        h.flush();
        Ok(h)
    }

    /// A black buffer the size of the window (the letterbox colour, and it maps the tree), at the window's top left
    fn resize(&mut self, win: VideoRect) -> Result<(), String> {
        let (w, h) = (win.w.round().max(1.0) as i32, win.h.round().max(1.0) as i32);
        self.sub.set_position(0, 0);
        if (w, h) != self.size {
            let bytes = w * h * 4;
            // A fresh memfd reads as zeros: XRGB 0 is black, so no mapping is needed
            let fd = unsafe { libc::memfd_create(c"kanal-video-holder".as_ptr(), libc::MFD_CLOEXEC) };
            if fd < 0 {
                return Err("memfd_create failed".into());
            }
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            if unsafe { libc::ftruncate(fd.as_raw_fd(), bytes as libc::off_t) } != 0 {
                return Err("ftruncate failed".into());
            }
            let qh = self.queue.handle();
            let pool = self.shm.create_pool(fd.as_fd(), bytes, &qh, ());
            let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &qh, ());
            pool.destroy();
            self.surface.attach(Some(&buffer), 0, 0);
            self.surface.damage_buffer(0, 0, w, h);
            if let Some(old) = self.buffer.replace(buffer) {
                old.destroy();
            }
            self.size = (w, h);
        }
        self.surface.commit();
        self.flush();
        Ok(())
    }

    /// Applies what waylandsink queued on the holder: `set_render_rectangle` moves the sink's area subsurface with
    /// `wl_subsurface.set_position`, which is the *parent's* (the holder's) state and takes effect only when the
    /// holder commits. Without this the video stayed at the holder's top left (the Live box drawn over the channel
    /// list) until the window was next resized.
    fn commit(&mut self) {
        self.surface.commit();
        self.flush();
    }

    fn flush(&mut self) {
        let _ = self.queue.dispatch_pending(&mut WlState);
        let _ = self.conn.flush();
    }

    fn ptr(&self) -> usize {
        self.surface.id().as_ptr() as usize
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
        if let Some(b) = self.buffer.take() {
            b.destroy();
        }
        let _ = &self.compositor;
        let _ = self.conn.flush();
    }
}

pub struct GstPlayer {
    display: *mut c_void,
    holder: Holder,
    pipeline: Option<gst::Element>,
    sink: Option<gst::Element>,
    tracker: StateTracker,
    state: PlayState,
    error: Option<String>,
    rect: Option<VideoRect>,
    /// The whole window (the holder's size): also the sink's render rectangle until the screen gives one
    /// (waylandsink fails its first frame with "Window has no size set" without a rectangle, and a title can load
    /// before the next render passes its video rect)
    window_rect: VideoRect,
    /// The decoder of the current pipeline is reported to `decoder::note`
    decoder_noted: bool,
    /// The app wants the picture to run (not paused by the user)
    target_playing: bool,
    /// The pipeline is paused by `poll_events` because its buffer ran low; it goes on at 100 %
    buffering_paused: bool,
    /// The source is live in GStreamer's sense (NO_PREROLL; an HLS stream is not): buffering is not paused for
    is_live: bool,
    /// Sound off (a preview clip). Said again each time the pipeline reaches Playing: playbin3's mute is the
    /// PulseAudio/PipeWire stream's mute, which the sound server remembers per app (module-stream-restore), so a
    /// muted preview would otherwise start every later stream of Kanal muted
    muted: bool,
    /// The gain (`set_volume`), said again with the mute when the pipeline reaches Playing (the sound server restores
    /// the app's last stream volume as well)
    gain: f64,
    /// A flushing seek runs (until ASYNC_DONE): the pipeline passes through PAUSED, which is not the user's pause
    seeking: bool,
}

impl GstPlayer {
    pub fn new(window: &gpui_kit::Window) -> Result<Self, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        // Which hardware decoders this machine has, for the Videoafkodning row
        decoder::set_available(HW_DECODERS.iter().filter(|n| gst::ElementFactory::find(n).is_some()).map(|n| n.to_string()).collect());
        // Which of HEVC and AV1 a decoder here takes (hardware or software), for a variant Kanal pins itself
        // (`hls::pick`; from a master hlsdemux2 picks its own)
        let decoders = gst::ElementFactory::factories_with_type(
            gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
            gst::Rank::MARGINAL,
        );
        let takes = |media: &str| {
            let caps = gst::Caps::builder(media).build();
            decoders.iter().filter(|f| f.can_sink_any_caps(&caps)).map(|f| f.name().to_string()).collect::<Vec<_>>()
        };
        let (hevc, av1) = (takes("video/x-h265"), takes("video/x-av1"));
        kanal_core::hls::set_decodes(kanal_core::hls::Decodes { hevc: !hevc.is_empty(), av1: !av1.is_empty() });
        eprintln!("kanal: decoders: HEVC [{}], AV1 [{}]", hevc.join(" "), av1.join(" "));
        let wh = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::Wayland(w) = wh.as_raw() else { return Err("not a Wayland window".into()) };
        let dh = HasDisplayHandle::display_handle(window).map_err(|e| e.to_string())?;
        let RawDisplayHandle::Wayland(d) = dh.as_raw() else { return Err("not a Wayland display".into()) };
        let display = d.display.as_ptr();
        let mut holder = Holder::new(display, w.surface.as_ptr())?;
        let vs = window.viewport_size();
        let window_rect = VideoRect { x: 0.0, y: 0.0, w: f32::from(vs.width).max(1.0), h: f32::from(vs.height).max(1.0) };
        holder.resize(window_rect)?;
        Ok(GstPlayer {
            display,
            holder,
            pipeline: None,
            sink: None,
            tracker: StateTracker::default(),
            state: PlayState::Loading,
            error: None,
            rect: None,
            window_rect,
            decoder_noted: false,
            target_playing: false,
            buffering_paused: false,
            is_live: false,
            muted: false,
            gain: 1.0,
            seeking: false,
        })
    }

    /// The hardware decoders' ranks for the next pipeline (`decoder::hw_rank`: the Videoafkodning setting, overridden
    /// by KANAL_HWDEC). The ranks live in GStreamer's registry, which is global, so every pipeline sets them again and
    /// a change in Indstillinger applies from the next video. nvh264dec's own rank (PRIMARY + 1) already beats avdec's,
    /// so a decoder not wanted is taken out of autoplugging (NONE), not merely left at its rank.
    fn apply_decoder_ranks() {
        let (mode, env) = (decoder::mode(), decoder::env_override());
        let mut log = Vec::new();
        for name in HW_DECODERS {
            if let Some(f) = gst::ElementFactory::find(name) {
                let rank = decoder::hw_rank(name, mode, env.as_deref());
                f.set_rank(match rank {
                    HwRank::Prefer => gst::Rank::PRIMARY + 10,
                    HwRank::Never => gst::Rank::NONE,
                });
                log.push(format!("{name}={}", if rank == HwRank::Prefer { "prefer" } else { "never" }));
            }
        }
        eprintln!("kanal: video decoder setting={} KANAL_HWDEC={} ranks: {}", mode.value(), env.as_deref().unwrap_or("-"), log.join(" "));
    }

    fn make_pipeline(&self, url: &str) -> Result<(gst::Element, gst::Element), String> {
        Self::apply_decoder_ranks();
        let playbin = gst::ElementFactory::make("playbin3").property("uri", url).build().map_err(|e| format!("playbin3: {e}"))?;
        // No `text`: the app draws DR's WebVTT itself (GPUI, over the video); with it playbin3 links the HLS subtitle
        // rendition into a subtitleoverlay and burns the same lines into the picture a second time
        playbin.set_property_from_str("flags", "video+audio+soft-volume+deinterlace+soft-colorbalance");
        let sink = gst::ElementFactory::make("waylandsink").build().map_err(|e| format!("waylandsink: {e}"))?;
        tight_buffers_only(&sink);
        // Share GPUI's wl_display, so the holder surface is valid for the sink
        let ctx: gst::Context = unsafe { glib::translate::from_glib_full(gst_wl_display_handle_context_new(self.display)) };
        sink.set_context(&ctx);
        let overlay = sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>().ok_or("waylandsink is not a VideoOverlay")?;
        // SAFETY: the holder outlives the pipeline (stop() runs before the holder drops)
        unsafe { overlay.set_window_handle(self.holder.ptr()) };
        let (x, y, w, h) = surface_rect(self.rect.unwrap_or(self.window_rect));
        let _ = overlay.set_render_rectangle(x, y, w, h);
        playbin.set_property("video-sink", &sink);
        // hlsdemux2 retries a failed download at once, 3 times (retry-backoff-factor 0): a CDN hiccup of a second or
        // two fails the stream, and a live channel reloads. Backing off 0.5, 1, 2, 4, 4 s rides out ~11 s, which a live
        // window of DR's (3 × 6 s) still covers
        if let Some(bin) = playbin.downcast_ref::<gst::Bin>() {
            bin.connect_deep_element_added(|_, _, e| {
                if e.factory().is_some_and(|f| f.name() == "hlsdemux2") {
                    tune_hlsdemux(e);
                }
            });
        }
        if let Ok(a) = std::env::var("KANAL_AUDIO_SINK") {
            // e.g. "fakesink sync=true" for a headless test without an audio server
            let audio = gst::parse::bin_from_description(&a, true).map_err(|e| format!("audio sink {a}: {e}"))?;
            playbin.set_property("audio-sink", &audio);
        }
        Ok((playbin, sink))
    }

    fn decoder(&self) -> Option<String> {
        let bin = self.pipeline.as_ref()?.downcast_ref::<gst::Bin>()?;
        bin.iterate_recurse().into_iter().flatten().find_map(|e| {
            let f = e.factory()?;
            f.klass().contains("Decoder/Video").then(|| f.name().to_string())
        })
    }
}

impl Player for GstPlayer {
    fn load(&mut self, url: &str) -> Result<(), String> {
        self.stop();
        let (pipeline, sink) = self.make_pipeline(url)?;
        self.muted = false;
        pipeline.set_property("mute", false);
        pipeline.set_property("volume", self.gain);
        // The render rectangle's position (see `Holder::commit`)
        self.holder.commit();
        let started = pipeline.set_state(gst::State::Playing).map_err(|e| format!("cannot play: {e}"))?;
        self.is_live = started == gst::StateChangeSuccess::NoPreroll;
        self.target_playing = true;
        self.buffering_paused = false;
        self.seeking = false;
        self.pipeline = Some(pipeline);
        self.sink = Some(sink);
        self.tracker = StateTracker::default();
        self.state = PlayState::Loading;
        self.error = None;
        self.decoder_noted = false;
        Ok(())
    }

    fn play(&mut self) {
        self.target_playing = true;
        // Paused for buffering: it goes on by itself at 100 %
        if let Some(p) = &self.pipeline
            && !self.buffering_paused
        {
            let _ = p.set_state(gst::State::Playing);
        }
    }

    fn pause(&mut self) {
        self.target_playing = false;
        self.buffering_paused = false;
        if let Some(p) = &self.pipeline {
            let _ = p.set_state(gst::State::Paused);
        }
    }

    fn seek(&mut self, to: f64, how: Seek) {
        if let Some(p) = &self.pipeline {
            let flags = match how {
                Seek::Fast => gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                Seek::Exact => gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            };
            let sought = p.seek_simple(flags, gst::ClockTime::from_nseconds((to.max(0.0) * 1e9) as u64)).is_ok();
            self.seeking = sought;
            // A seek back from the end plays on without a state change on the bus (the pipeline stayed Playing): not
            // the end any more (a preview clip loops this way)
            if sought && self.state == PlayState::Ended {
                self.state = PlayState::Buffering;
            }
        }
    }

    fn position(&self) -> Option<f64> {
        self.pipeline.as_ref()?.query_position::<gst::ClockTime>().map(|t| t.nseconds() as f64 / 1e9)
    }

    fn duration(&self) -> Option<f64> {
        self.pipeline.as_ref()?.query_duration::<gst::ClockTime>().map(|t| t.nseconds() as f64 / 1e9)
    }

    fn state(&self) -> PlayState {
        self.state
    }

    fn poll_events(&mut self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        let Some(pipeline) = self.pipeline.clone() else { return out };
        let Some(bus) = pipeline.bus() else { return out };
        while let Some(msg) = bus.pop() {
            use gst::MessageView;
            match msg.view() {
                MessageView::Error(e) => {
                    self.state = PlayState::Failed;
                    self.error = Some(format!("{} ({})", e.error(), e.debug().map(|d| d.to_string()).unwrap_or_default()));
                }
                MessageView::Eos(_) => self.state = PlayState::Ended,
                // GStreamer leaves buffering to the application: a pipeline that keeps PLAYING while hlsdemux2's queue
                // is empty lets the clock run on, so every frame after the gap is late and the video sink drops them
                // all (the picture stood still with the sound going on). As GstPlay does (`buffering_cb`): pause below
                // 100 % and play again at 100 %, never for a live source in GStreamer's sense (HLS is not one).
                MessageView::Buffering(b) if self.state != PlayState::Failed && !self.is_live => {
                    let percent = b.percent();
                    if percent < 100 {
                        if self.target_playing && !self.buffering_paused {
                            self.buffering_paused = true;
                            let _ = pipeline.set_state(gst::State::Paused);
                        }
                        if self.target_playing {
                            self.state = PlayState::Buffering;
                        }
                    } else if self.buffering_paused {
                        self.buffering_paused = false;
                        if self.target_playing {
                            let _ = pipeline.set_state(gst::State::Playing);
                        }
                    }
                }
                MessageView::AsyncDone(_) if msg.src() == Some(pipeline.upcast_ref::<gst::Object>()) => self.seeking = false,
                MessageView::StateChanged(s) if msg.src() == Some(pipeline.upcast_ref::<gst::Object>()) => match s.current() {
                    gst::State::Playing => {
                        self.state = PlayState::Playing;
                        // The stream exists now: this overrides the mute the sound server restored for it
                        pipeline.set_property("mute", self.muted);
                        pipeline.set_property("volume", self.gain);
                    }
                    // Paused for buffering or on the way through a seek is not the user's pause
                    gst::State::Paused
                        if self.state == PlayState::Playing && !self.buffering_paused && !(self.seeking && self.target_playing) =>
                    {
                        self.state = PlayState::Paused
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if self.state == PlayState::Buffering && !self.buffering_paused && pipeline.current_state() == gst::State::Playing {
            let rendered = self.stats().rendered_frames.unwrap_or(0);
            if rendered > 0 {
                self.state = PlayState::Playing;
            }
        }
        // What playbin3 picked, for the Videoafkodning row's "I brug" line (the decoder is plugged in once it is Playing)
        if self.state == PlayState::Playing
            && !self.decoder_noted
            && let Some(d) = self.decoder()
        {
            decoder::note(&d);
            self.decoder_noted = true;
        }
        self.tracker.update(self.state, self.error.clone(), &mut out);
        self.holder.flush();
        out
    }

    fn set_volume(&mut self, gain: f64) {
        self.gain = gain.clamp(0.0, 1.0);
        if let Some(p) = &self.pipeline {
            p.set_property("volume", self.gain);
        }
    }

    fn set_muted(&mut self, on: bool) {
        // Each load starts with sound (`load`)
        self.muted = on;
        if let Some(p) = &self.pipeline {
            p.set_property("mute", on);
        }
    }

    fn set_video_rect(&mut self, r: VideoRect) {
        if self.rect == Some(r) {
            return;
        }
        self.rect = Some(r);
        if let Some(sink) = &self.sink
            && let Some(overlay) = sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>()
        {
            // In the holder's (= the window's) surface coordinates, which are GPUI's logical pixels at any scale
            let (x, y, w, h) = surface_rect(r);
            if std::env::var_os("KANAL_DEBUG_VIDEO_RECT").is_some() {
                eprintln!("kanal: video rect {r:?} -> render rectangle {x},{y} {w}x{h}");
            }
            let _ = overlay.set_render_rectangle(x, y, w, h);
            overlay.expose();
            self.holder.commit();
        }
    }

    fn set_window_size(&mut self, w: f32, h: f32) {
        let win = VideoRect { x: 0.0, y: 0.0, w: w.max(1.0), h: h.max(1.0) };
        if win == self.window_rect {
            return;
        }
        self.window_rect = win;
        if let Err(e) = self.holder.resize(win) {
            eprintln!("kanal: video holder: {e}");
        }
    }

    fn stats(&self) -> Stats {
        let mut s = Stats::default();
        if let Some(sink) = &self.sink {
            let st = sink.property::<gst::Structure>("stats");
            s.rendered_frames = st.get::<u64>("rendered").ok();
            s.dropped_frames = st.get::<u64>("dropped").ok().map(|d| d as i64);
            if let Some(caps) = sink.static_pad("sink").and_then(|p| p.current_caps())
                && let Some(c) = caps.structure(0)
            {
                s.width = c.get::<i32>("width").ok().map(|v| v as u32);
                s.height = c.get::<i32>("height").ok().map(|v| v as u32);
            }
        }
        s.decoder = self.decoder();
        s
    }

    fn stop(&mut self) {
        if let Some(p) = self.pipeline.take() {
            let _ = p.set_state(gst::State::Null);
        }
        self.sink = None;
        self.target_playing = false;
        self.buffering_paused = false;
        self.seeking = false;
    }
}

impl Drop for GstPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Download retries with a backoff (see `make_pipeline`); a property an older hlsdemux2 lacks is left alone
fn tune_hlsdemux(e: &gst::Element) {
    if e.find_property("max-retries").is_some() {
        e.set_property("max-retries", 5i32);
    }
    if e.find_property("retry-backoff-factor").is_some() {
        e.set_property("retry-backoff-factor", 0.5f64);
    }
    if e.find_property("retry-backoff-max").is_some() {
        e.set_property("retry-backoff-max", 4.0f64);
    }
    eprintln!(
        "kanal: hlsdemux2: max-retries {}, backoff {} s up to {} s",
        e.property_value("max-retries").get::<i32>().unwrap_or(-2),
        e.find_property("retry-backoff-factor").map_or(-1.0, |_| e.property::<f64>("retry-backoff-factor")),
        e.find_property("retry-backoff-max").map_or(-1.0, |_| e.property::<f64>("retry-backoff-max")),
    );
}

/// Makes the decoder hand waylandsink tightly packed frames (the caps' default strides and plane offsets).
///
/// waylandsink 1.28 offers `GstVideoMeta`, but when it wraps a frame as `wl_shm` (GNOME on NVIDIA refuses its
/// linux-dmabuf) it describes the buffer with the *caps'* layout and ignores the frame's meta. avdec_h264 takes the
/// offer and decodes with its own alignment (640x360 I420: Y stride 1024, U at 368640 instead of 640 and 230400),
/// so the compositor read the chroma out of the luma's padding: green horizontal stripes. NVDEC's frames happen to be
/// tight. Removing the meta from the sink's answer to the allocation query makes every decoder produce the default
/// layout (avdec copies its frame out; one memcpy per frame). `KANAL_DEBUG_VIDEO_LAYOUT=1` logs each layout.
fn tight_buffers_only(sink: &gst::Element) {
    let Some(pad) = sink.static_pad("sink") else { return };
    // PULL: after the sink has answered the query, before the decoder reads the answer
    pad.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM | gst::PadProbeType::PULL, |_, info| {
        if let Some(gst::PadProbeData::Query(q)) = info.data.as_mut()
            && let gst::QueryViewMut::Allocation(a) = q.view_mut()
            && let Some(i) = a.find_allocation_meta::<gstreamer_video::VideoMeta>()
        {
            a.remove_nth_allocation_meta(i);
        }
        gst::PadProbeReturn::Ok
    });
    if std::env::var_os("KANAL_DEBUG_VIDEO_LAYOUT").is_some() {
        let last = std::sync::Mutex::new(None);
        pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
            if let Some(buf) = info.buffer()
                && let Some(info) = pad.current_caps().and_then(|c| gstreamer_video::VideoInfo::from_caps(&c).ok())
            {
                let layout = buf.meta::<gstreamer_video::VideoMeta>().map(|m| (m.stride().to_vec(), m.offset().to_vec()));
                let key = (info.width(), info.height(), layout.clone());
                let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                if last.as_ref() != Some(&key) {
                    let tight = (info.stride().to_vec(), info.offset().to_vec());
                    let ok = layout.as_ref().is_none_or(|l| *l == tight);
                    eprintln!("kanal: video buffers {}x{} {:?} size {} meta {layout:?} caps layout {tight:?} -> {}", info.width(), info.height(), info.format(), buf.size(), if ok { "tight" } else { "PADDED (wl_shm misreads it)" });
                    *last = Some(key);
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
}

/// A video rect (GPUI logical px) as waylandsink's render rectangle (x, y, w, h). Wayland surface coordinates are
/// logical at any output scale (GPUI scales its own buffer with the buffer scale or a viewport), so there is no
/// scale factor here. Edges are rounded, not the size, so the picture ends where GPUI's box ends.
fn surface_rect(r: VideoRect) -> (i32, i32, i32, i32) {
    let (x0, y0) = (r.x.round() as i32, r.y.round() as i32);
    let (x1, y1) = ((r.x + r.w).round() as i32, (r.y + r.h).round() as i32);
    (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

#[cfg(test)]
mod tests {
    use super::{VideoRect, surface_rect};

    #[test]
    fn render_rectangle_follows_the_box_edges() {
        // The Live box in a 2560-wide window: preview_box(2560) = (1824, 80, 680, 382.5)
        assert_eq!(surface_rect(VideoRect { x: 1824.0, y: 80.0, w: 680.0, h: 382.5 }), (1824, 80, 680, 383));
        // Fractional positions: the right edge stays where the box's right edge rounds to
        assert_eq!(surface_rect(VideoRect { x: 712.4, y: 80.0, w: 512.4, h: 288.2 }), (712, 80, 513, 288));
        assert_eq!(surface_rect(VideoRect { x: 0.0, y: 0.0, w: 0.2, h: 0.0 }), (0, 0, 1, 1));
    }
}
