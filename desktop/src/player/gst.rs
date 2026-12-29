//! GStreamer playbin3 (hlsdemux2, hardware decoders preferred) on Linux and Windows. The picture goes to the
//! platform's [`VideoOut`], which keeps it *below* GPUI's window content: on Linux waylandsink on a subsurface under
//! GPUI's surface (`wayland_out.rs`), on Windows the output in `win_video.rs`. Everything else (buffering, seeking,
//! sound, the decoder choice, AES-128 through core's proxy) is the same on both.
//!
//! Run on a Linux PC (CachyOS, GNOME 51 Wayland, NVIDIA 580, GStreamer 1.28.9): DR1 1080p50 and AES-128 on demand
//! (through core's proxy: `super::aes128_url`) play with nvh264dec, 0 dropped frames (docs/video.md "Linux").
//! Windows builds on CI (GStreamer's MSVC runtime bundled beside kanal.exe, `use_bundled_runtime`) and has not been
//! run on real Windows hardware yet.

use gstreamer as gst;
use gstreamer::prelude::*;

use crate::decoder::{self, HwRank};
use super::{PlayState, Player, PlayerEvent, Seek, StateTracker, Stats, VideoOut, VideoRect};

/// Hardware decoders that playbin3 should pick over libav when present (NVIDIA NVDEC, VA-API)
#[cfg(target_os = "linux")]
const HW_DECODERS: &[&str] = &["nvh264dec", "nvh265dec", "nvav1dec", "vah264dec", "vah265dec", "vaav1dec"];
/// Hardware decoders that playbin3 should pick over libav when present, the most wanted first: Direct3D 12 and 11
/// (DXVA: any GPU vendor), then NVIDIA's CUDA NVDEC. GStreamer ranks them in this order itself; `prefer_rank` keeps it.
#[cfg(target_os = "windows")]
const HW_DECODERS: &[&str] = &[
    "d3d12h264dec",
    "d3d12h265dec",
    "d3d12av1dec",
    "d3d11h264dec",
    "d3d11h265dec",
    "d3d11av1dec",
    "nvh264dec",
    "nvh265dec",
    "nvav1dec",
];

/// The rank of a wanted hardware decoder (`HW_DECODERS[i]`): above libav. Linux: one rank for all (a machine has
/// NVDEC or VA-API, and nvh264dec's own PRIMARY + 1 is beaten either way). Windows: one step per place in the list,
/// so D3D12 still goes before D3D11 when both exist (GStreamer's own ranks have it so).
fn prefer_rank(i: usize) -> gst::Rank {
    if cfg!(target_os = "windows") { gst::Rank::PRIMARY + 10 + (HW_DECODERS.len() - i) as i32 } else { gst::Rank::PRIMARY + 10 }
}

/// Windows: GStreamer's runtime is bundled beside kanal.exe (`bin/*.dll` next to it, `lib/gstreamer-1.0`,
/// `lib/gio/modules`, `libexec/gstreamer-1.0`; desktop/scripts/package-windows.ps1). GStreamer finds its plugins
/// relative to gstreamer-1.0-0.dll (`<dll dir>/../lib/gstreamer-1.0`), which beside the exe points out of the folder,
/// so the paths are set here, before `gst::init` and before any other thread runs (main calls this first):
/// - the plugins: only the bundled ones (`GST_PLUGIN_SYSTEM_PATH_1_0`; a GStreamer installed on the machine is not mixed in)
/// - the plugin scanner (a child process, which finds the DLLs through PATH)
/// - GIO's modules: glib-networking's TLS, without which hlsdemux2's HTTPS downloads (libsoup) fail
/// - the plugin registry: a writable per-user file, not one beside the exe
///
/// Nothing is set when the folders are not there (a development build run with GStreamer's installer on PATH).
#[cfg(target_os = "windows")]
pub fn use_bundled_runtime() {
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) else { return };
    let plugins = dir.join("lib").join("gstreamer-1.0");
    if !plugins.is_dir() {
        return;
    }
    let mut set: Vec<(&str, std::ffi::OsString)> = vec![
        ("GST_PLUGIN_SYSTEM_PATH_1_0", plugins.clone().into_os_string()),
        ("GST_PLUGIN_PATH_1_0", plugins.into_os_string()),
    ];
    let scanner = dir.join("libexec").join("gstreamer-1.0").join("gst-plugin-scanner.exe");
    if scanner.is_file() {
        set.push(("GST_PLUGIN_SCANNER_1_0", scanner.into_os_string()));
    }
    let gio = dir.join("lib").join("gio").join("modules");
    if gio.is_dir() {
        set.push(("GIO_MODULE_DIR", gio.into_os_string()));
    }
    if let Some(local) = dirs::data_local_dir() {
        let registry = local.join(crate::APP_ID).join("gstreamer-1.0");
        let _ = std::fs::create_dir_all(&registry);
        set.push(("GST_REGISTRY_1_0", registry.join(format!("registry.{}.bin", std::env::consts::ARCH)).into_os_string()));
    }
    // The exe's folder first on PATH: the plugin scanner (libexec) and anything GStreamer spawns load the same DLLs
    let mut path = vec![dir.clone()];
    path.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    if let Ok(p) = std::env::join_paths(path) {
        set.push(("PATH", p));
    }
    for (k, v) in set {
        // SAFETY: main calls this before it starts any thread (GPUI, the jobs) or reads the environment elsewhere
        unsafe { std::env::set_var(k, &v) };
        if k != "PATH" {
            eprintln!("kanal: {k}={}", v.to_string_lossy());
        }
    }
}

pub struct GstPlayer {
    /// Where the picture goes (the video sink and its surface)
    out: Box<dyn VideoOut>,
    pipeline: Option<gst::Element>,
    /// The current pipeline's video sink, for the stats
    sink: Option<gst::Element>,
    tracker: StateTracker,
    state: PlayState,
    error: Option<String>,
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
    /// The pipeline has its first data; before that it takes no seek
    prerolled: bool,
    /// A seek asked for before the preroll (a resume position): done then
    pending_seek: Option<(f64, Seek)>,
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
        #[cfg(target_os = "linux")]
        let out: Box<dyn VideoOut> = Box::new(super::wayland_out::WaylandOut::new(window)?);
        // The picture between GPUI's surfaces (win_video.rs); without DirectComposition or D3D11, sound only
        #[cfg(target_os = "windows")]
        let out: Box<dyn VideoOut> = match super::win_video::WinVideo::new(window) {
            Ok(v) => Box::new(v),
            Err(e) => Box::new(NoPicture::new(&e)),
        };
        Ok(GstPlayer::with_out(out))
    }

    fn with_out(out: Box<dyn VideoOut>) -> Self {
        GstPlayer {
            out,
            pipeline: None,
            sink: None,
            tracker: StateTracker::default(),
            state: PlayState::Loading,
            error: None,
            decoder_noted: false,
            target_playing: false,
            buffering_paused: false,
            is_live: false,
            muted: false,
            gain: 1.0,
            seeking: false,
            prerolled: false,
            pending_seek: None,
        }
    }

    /// The hardware decoders' ranks for the next pipeline (`decoder::hw_rank`: the Videoafkodning setting, overridden
    /// by KANAL_HWDEC). The ranks live in GStreamer's registry, which is global, so every pipeline sets them again and
    /// a change in Indstillinger applies from the next video. nvh264dec's own rank (PRIMARY + 1) already beats avdec's,
    /// so a decoder not wanted is taken out of autoplugging (NONE), not merely left at its rank.
    fn apply_decoder_ranks() {
        let (mode, env) = (decoder::mode(), decoder::env_override());
        let mut log = Vec::new();
        for (i, name) in HW_DECODERS.iter().enumerate() {
            if let Some(f) = gst::ElementFactory::find(name) {
                let rank = decoder::hw_rank(name, mode, env.as_deref());
                f.set_rank(match rank {
                    HwRank::Prefer => prefer_rank(i),
                    HwRank::Never => gst::Rank::NONE,
                });
                log.push(format!("{name}={}", if rank == HwRank::Prefer { "prefer" } else { "never" }));
            }
        }
        eprintln!("kanal: video decoder setting={} KANAL_HWDEC={} ranks: {}", mode.value(), env.as_deref().unwrap_or("-"), log.join(" "));
    }

    fn make_pipeline(&mut self, url: &str) -> Result<(gst::Element, gst::Element), String> {
        Self::apply_decoder_ranks();
        let playbin = gst::ElementFactory::make("playbin3").property("uri", url).build().map_err(|e| format!("playbin3: {e}"))?;
        // No `text`: the app draws DR's WebVTT itself (GPUI, over the video); with it playbin3 links the HLS subtitle
        // rendition into a subtitleoverlay and burns the same lines into the picture a second time
        playbin.set_property_from_str("flags", "video+audio+soft-volume+deinterlace+soft-colorbalance");
        // The output's surface outlives the pipeline: stop() runs before `out` drops
        let sink = self.out.make_sink()?;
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
        self.load_at(url, 0.0)
    }

    fn load_at(&mut self, url: &str, start: f64) -> Result<(), String> {
        self.stop();
        let (pipeline, sink) = self.make_pipeline(url)?;
        self.muted = false;
        pipeline.set_property("mute", false);
        pipeline.set_property("volume", self.gain);
        // With a start position it only prerolls: the seek there comes first, then it plays (`poll_events`)
        let to = if start > 0.0 { gst::State::Paused } else { gst::State::Playing };
        let started = pipeline.set_state(to).map_err(|e| format!("cannot play: {e}"))?;
        self.is_live = started == gst::StateChangeSuccess::NoPreroll;
        self.prerolled = self.is_live;
        self.pending_seek = (start > 0.0 && !self.is_live).then_some((start, Seek::Exact));
        if self.is_live && to == gst::State::Paused {
            pipeline.set_state(gst::State::Playing).map_err(|e| format!("cannot play: {e}"))?;
        }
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
        // Paused for buffering: it goes on by itself at 100 %; before a pending seek: after it
        if let Some(p) = &self.pipeline
            && !self.buffering_paused
            && self.pending_seek.is_none()
        {
            let _ = p.set_state(gst::State::Playing);
        }
    }

    fn pause(&mut self) {
        self.target_playing = false;
        self.buffering_paused = false;
        if let Some(p) = &self.pipeline {
            let _ = p.set_state(gst::State::Paused);
            self.state = paused_from(self.state);
        }
    }

    fn seek(&mut self, to: f64, how: Seek) {
        if self.pipeline.is_some() && !self.prerolled {
            self.pending_seek = Some((to.max(0.0), how));
            return;
        }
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
        if let Some((to, _)) = self.pending_seek {
            return Some(to);
        }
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
                        if self.target_playing && self.pending_seek.is_none() {
                            let _ = pipeline.set_state(gst::State::Playing);
                        }
                    }
                }
                MessageView::AsyncDone(_) if msg.src() == Some(pipeline.upcast_ref::<gst::Object>()) => {
                    self.seeking = false;
                    self.prerolled = true;
                    if let Some((to, how)) = self.pending_seek.take() {
                        self.seek(to, how);
                        if self.target_playing {
                            self.play();
                        }
                    }
                }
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
                        self.state = PlayState::Paused;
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
        self.out.tick();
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
        self.out.set_rect(Some(r));
    }

    fn set_window_size(&mut self, w: f32, h: f32) {
        self.out.set_window_size(w, h);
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
        self.out.stopped();
        self.target_playing = false;
        self.buffering_paused = false;
        self.seeking = false;
        self.prerolled = false;
        self.pending_seek = None;
    }
}

/// The state once the user paused in `state`. While buffering or loading the pipeline is or becomes PAUSED without a
/// change from Playing on the bus, so it is said here: left at Buffering, the next press would pause again.
fn paused_from(state: PlayState) -> PlayState {
    match state {
        PlayState::Loading | PlayState::Buffering => PlayState::Paused,
        other => other,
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

/// Windows, when `WinVideo` cannot start (GPUI without DirectComposition, no D3D11 device): no picture. A `fakesink`
/// that keeps the clock (sync), so sound plays and the states, buffering and position behave as with a real video sink.
#[cfg(target_os = "windows")]
struct NoPicture;

#[cfg(target_os = "windows")]
impl NoPicture {
    fn new(why: &str) -> Self {
        eprintln!("kanal: no video output ({why}): sound only (fakesink)");
        NoPicture
    }
}

#[cfg(target_os = "windows")]
impl VideoOut for NoPicture {
    fn make_sink(&mut self) -> Result<gst::Element, String> {
        gst::ElementFactory::make("fakesink").property("sync", true).build().map_err(|e| format!("fakesink: {e}"))
    }

    fn set_rect(&mut self, _rect: Option<VideoRect>) {}

    fn set_window_size(&mut self, _w: f32, _h: f32) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_while_it_buffers_is_a_pause() {
        assert_eq!(paused_from(PlayState::Buffering), PlayState::Paused);
        assert_eq!(paused_from(PlayState::Loading), PlayState::Paused);
        assert_eq!(paused_from(PlayState::Failed), PlayState::Failed);
        assert_eq!(paused_from(PlayState::Ended), PlayState::Ended);
    }

    /// No picture (a sound file has none)
    struct NoOut;

    impl VideoOut for NoOut {
        fn make_sink(&mut self) -> Result<gst::Element, String> {
            gst::ElementFactory::make("fakesink").property("sync", true).build().map_err(|e| e.to_string())
        }
        fn set_rect(&mut self, _rect: Option<VideoRect>) {}
        fn set_window_size(&mut self, _w: f32, _h: f32) {}
    }

    /// A minute of silence: 8 kHz, 8 bit, mono
    fn silence(name: &str) -> std::path::PathBuf {
        let n = 60 * 8000u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + n).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&[1, 0, 1, 0]);
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&[1, 0, 8, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&n.to_le_bytes());
        wav.resize(wav.len() + n as usize, 128);
        let path = std::env::temp_dir().join(format!("kanal-{name}-{}.wav", std::process::id()));
        std::fs::write(&path, wav).unwrap();
        path
    }

    /// Polls until `done` (as the app does), at most 10 s
    fn wait(p: &mut GstPlayer, done: impl Fn(&GstPlayer) -> bool) -> bool {
        for _ in 0..200 {
            p.poll_events();
            if done(p) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn a_title_starts_at_its_resume_position() {
        gst::init().unwrap();
        if ["playbin3", "wavparse", "autoaudiosink"].iter().any(|e| gst::ElementFactory::find(e).is_none()) {
            eprintln!("skipped: GStreamer's plugins are not installed");
            return;
        }
        let file = silence("resume");
        let mut p = GstPlayer::with_out(Box::new(NoOut));
        p.load_at(&format!("file://{}", file.display()), 20.0).unwrap();
        assert!(wait(&mut p, |p| p.state() == PlayState::Playing && p.position().is_some_and(|s| s > 0.0)), "{:?} {:?}", p.state(), p.error);
        let at = p.position().unwrap();
        p.stop();
        let _ = std::fs::remove_file(&file);
        assert!((20.0..25.0).contains(&at), "at {at} s");
    }

    /// 12 s of moving picture, a keyframe a second; None without the plugins to make or play it
    fn film(name: &str) -> Option<std::path::PathBuf> {
        if ["playbin3", "theoraenc", "theoradec", "oggmux", "oggdemux", "videotestsrc"].iter().any(|e| gst::ElementFactory::find(e).is_none()) {
            eprintln!("skipped: GStreamer's plugins are not installed");
            return None;
        }
        let path = std::env::temp_dir().join(format!("kanal-{name}-{}.ogv", std::process::id()));
        let line = format!("videotestsrc num-buffers=300 ! video/x-raw,width=64,height=36,framerate=25/1 ! theoraenc keyframe-force=25 keyframe-freq=25 ! oggmux ! filesink location={}", path.display());
        let p = gst::parse::launch(&line).unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let end = p.bus().unwrap().timed_pop_filtered(gst::ClockTime::from_seconds(60), &[gst::MessageType::Eos, gst::MessageType::Error]).unwrap();
        assert!(matches!(end.view(), gst::MessageView::Eos(_)), "{end:?}");
        let _ = p.set_state(gst::State::Null);
        Some(path)
    }

    #[test]
    fn seeks_pauses_and_the_end_of_a_film() {
        gst::init().unwrap();
        let Some(file) = film("film") else { return };
        let mut p = GstPlayer::with_out(Box::new(NoOut));
        p.load_at(&format!("file://{}", file.display()), 5.0).unwrap();
        let at = |p: &GstPlayer| p.position().unwrap_or(-1.0);
        assert!(wait(&mut p, |p| p.state() == PlayState::Playing), "{:?} {:?}", p.state(), p.error);
        assert!(at(&p) >= 4.9, "resumed at {}", at(&p));
        // Paused, a seek stays paused, at the target
        p.pause();
        assert!(wait(&mut p, |p| p.state() == PlayState::Paused));
        p.seek(8.0, Seek::Exact);
        assert!(wait(&mut p, |p| !p.seeking));
        std::thread::sleep(std::time::Duration::from_millis(300));
        p.poll_events();
        assert_eq!((p.state(), (at(&p) * 10.0).round()), (PlayState::Paused, 80.0));
        p.play();
        assert!(wait(&mut p, |p| p.state() == PlayState::Playing && at(p) > 8.1), "{:?} {}", p.state(), at(&p));
        // Playing, a seek plays on
        p.seek(2.0, Seek::Exact);
        assert!(wait(&mut p, |p| !p.seeking && p.state() == PlayState::Playing && (2.0..5.0).contains(&at(p))), "{:?} {}", p.state(), at(&p));
        // A pause right after a seek holds
        p.seek(3.0, Seek::Exact);
        p.pause();
        std::thread::sleep(std::time::Duration::from_millis(500));
        p.poll_events();
        assert_eq!((p.state(), (at(&p) * 10.0).round()), (PlayState::Paused, 30.0));
        // To the end, and again from the start
        p.seek(11.5, Seek::Exact);
        p.play();
        assert!(wait(&mut p, |p| p.state() == PlayState::Ended), "{:?} {}", p.state(), at(&p));
        p.seek(0.0, Seek::Exact);
        p.play();
        assert!(wait(&mut p, |p| p.state() == PlayState::Playing && (0.05..5.0).contains(&at(p))), "{:?} {}", p.state(), at(&p));
        // The end, then back while it stands there paused
        p.seek(11.8, Seek::Exact);
        assert!(wait(&mut p, |p| p.state() == PlayState::Ended), "{:?} {}", p.state(), at(&p));
        p.stop();
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_seek_and_a_pause_before_the_first_data_are_kept() {
        gst::init().unwrap();
        if ["playbin3", "wavparse", "autoaudiosink"].iter().any(|e| gst::ElementFactory::find(e).is_none()) {
            eprintln!("skipped: GStreamer's plugins are not installed");
            return;
        }
        let file = silence("early");
        let mut p = GstPlayer::with_out(Box::new(NoOut));
        p.load_at(&format!("file://{}", file.display()), 20.0).unwrap();
        p.seek(30.0, Seek::Exact);
        assert_eq!(p.position(), Some(30.0));
        p.pause();
        assert!(wait(&mut p, |p| p.prerolled && !p.seeking), "{:?}", p.error);
        std::thread::sleep(std::time::Duration::from_millis(300));
        p.poll_events();
        assert_eq!((p.state(), p.position().map(f64::round)), (PlayState::Paused, Some(30.0)), "it waits there");
        p.play();
        assert!(wait(&mut p, |p| p.state() == PlayState::Playing && p.position().is_some_and(|s| s > 30.0)), "{:?} {:?}", p.state(), p.error);
        p.stop();
        assert_eq!(p.position(), None);
        let _ = std::fs::remove_file(&file);
    }
}
