# Video in the desktop app

GPUI has no video element. **Decision (2026-12-04): each OS plays video with its own player**, behind one
Rust trait (`src/player/mod.rs`, `trait Player`: load / play / pause / seek / position / duration / state /
poll_events / set_video_rect / stats / stop). The mpv options (libmpv render API into a GPUI image, or an
mpv-owned window) were dropped before they were prototyped, so there are no numbers for them here.

| OS | Player | Where the frames go |
|---|---|---|
| macOS | AVFoundation: `AVPlayer` + `AVPlayerLayer` (objc2-av-foundation 0.3.2) — `src/player/avf.rs` | an `NSView` hosting the `AVPlayerLayer`, added to the window's `contentView` **below** GPUI's view |
| Linux (Wayland) | GStreamer `playbin3` (hlsdemux2) + `waylandsink` (gstreamer-rs 0.25) — `src/player/gst.rs`, `src/player/wayland_out.rs` | a `wl_subsurface` "holder" **below** GPUI's `wl_surface`; waylandsink draws in a subsurface of the holder |
| Windows (experimental, not run yet) | the same GStreamer `playbin3` — `src/player/gst.rs`; `d3d11videosink` drawing on a texture of ours — `src/player/win_video.rs` | a DirectComposition visual **between** GPUI's base and overlay surfaces (gpui-fast window composition); the UI is painted on the overlay (see "Windows" below) |

The scrub preview's keyframes are the one place where the app decodes video itself: DR's I-frame playlist entries are decoded
by OpenH264 in `kanal-core` (`thumbs`, software, on a worker), the same on both OSes, while all playback stays with the
OS player (`native/docs/scrubbing.md`).

## The overlay: video under a transparent GPUI window

GPUI opens the window with `WindowBackgroundAppearance::Transparent`: its Metal/Vulkan surface has alpha, and the
app paints nothing where the video should show. The player view sits **under** GPUI's surface, so everything GPUI
draws (OSD, subtitles, menus, focus rings) composites on top. No frame passes through the app: the decoder hands
frames to the compositor (CoreAnimation, or the Wayland compositor) directly.

- macOS: GPUI's `GPUIView` is a subview of the window's `contentView` (gpui_platform_macos `window.rs`; GPUI puts its
  own blur view under it the same way). `AvPlayer::new` adds a black, layer-hosting `NSView` over the whole window
  with `addSubview:positioned:NSWindowBelow relativeTo:nil`; the `AVPlayerLayer` is a sublayer of it, and
  `set_video_rect` moves that layer (in a `CATransaction` without animation): the whole window in the players, the
  preview box on the Live screen. Where GPUI paints nothing outside the video, the window is black, not see-through.
- On demand starts at the resume position: `Player::load_at(url, start)`; AVPlayer waits for the item to be
  `ReadyToPlay`, seeks, then plays (no frame from 0 first).
- Seeks are exact where the user asked for a time: `Player::seek(s, Seek::Exact)` is
  `seekToTime:toleranceBefore:kCMTimeZero toleranceAfter:kCMTimeZero` (GStreamer: `ACCURATE`) for the resume
  position, a click or drag on the bar (on release), the skip buttons, Start forfra and a scrub's target (0.8.0: the
  arrow presses only move a target while the picture holds, `native/docs/scrubbing.md`; one exact seek when they rest).
  `Seek::Fast` (plain `seekToTime:`, the keyframe before; GStreamer `KEY_UNIT`) is no longer used by the keys. Before,
  a resume at 1:47 started at 1:42; measured on an M1 Mac mini (626929): resume 108 s → playing at 108.05 s, clicks on the
  bar 533.17 s → 533.2 s and 1000.85 s → 1000.8 s (paused, `--stats`).
- Wayland: `waylandsink` embeds by creating a subsurface of the surface it is given, and Wayland stacks a new
  subsurface *above* its parent, which would cover the UI. So the app creates its own subsurface first, on
  GPUI's `wl_display` (wayland-backend `client_system`, `Backend::from_foreign_display`): it calls `place_below`
  on GPUI's surface, attaches a black XRGB buffer the size of the video area (which maps it and gives the
  letterbox colour), and sets an empty input region so clicks reach GPUI. waylandsink gets that holder as its window
  handle, plus a `GstWaylandDisplayHandleContextType` context holding GPUI's `wl_display`. The whole video
  subtree then composites under the UI.
- The app opens its window with `cx.open_window`, not `gpui_kit::open_window`, because gpui-component's `Root`
  lets plugins style the root, which could paint over the video hole.

## Measurements: macOS, Mac mini M1 (8 GB), macOS 27.2.1

Setup: release build, DR1 live (`customFields.hlsURL` of the list `/liste/drs-kanaler-x37bp`,
`drlivedr1hls.akamaized.net/.../master.m3u8`, TS segments, H.264 High@4.2 1920x1080 at 50 fps, 8.6 Mbit/s top
variant). Display: 1920x1080 at 60 Hz. CPU is `top -l 31 -s 2` (60 s, first sample dropped), averaged per
process, in % of **one** core (the M1 has 8, so 100 % = 1/8 of the machine). The run starts 25 s after launch.
Dropped frames and stalls come from `AVPlayerItem.accessLog` (summed over all events); the app prints them
every 5 s with `--stats`.

| Run | Variant played | kanal | VTDecoderXPCService | coreaudiod | WindowServer | Dropped frames | Stalls |
|---|---|---|---|---|---|---|---|
| Idle desktop, app not running | – | – | – | 0.0 | 0.3 | – | – |
| DR1, 1280x720 window | 1280x720p50, 6.1 Mbit/s (AVPlayer caps the variant to the layer size) | 5.9 (max 12.8) | 4.4 | 6.1 | 32.0 | 17, all at start (variant switch) | 0 |
| **DR1, 1920x1080 window** | **1920x1080p50, 8.6 Mbit/s** | **6.5 (max 12.0)** | **5.5** | **6.3** | **38.8 (max 42.6)** | **31 in the first 10 s, then 0 over 90 s** | **0** |
| Same, experiment: video view *above* GPUI (no overlay) | 1920x1080p50 | 6.8 | 5.4 | 6.2 | 38.8 | 5 at start | 0 |

- **1080p50 total: about 57 % of one core (≈ 7 % of the machine)**, nearly all of it in system processes:
  WindowServer compositing a 50 fps 1080p layer in a window, coreaudiod, and the VideoToolbox decoder service.
  The app itself uses 6.5 %, mostly GPUI redrawing the OSD stats line. RSS is 131 MB.
- **The overlay is free:** with the video above GPUI's view (OSD hidden, screenshot
  `screenshots-local/macos-experiment-video-above-ui.jpg`), WindowServer was the same 38.8 %. So a transparent GPUI
  layer over the video adds no measurable compositing cost.
- Startup: the player reported Playing 1.5 s after launch (catalog fetch included). AVPlayer starts on a lower
  variant and switches to 1080p50 within about 8 s. The 17 to 31 dropped frames all happen around that switch.
- **A/V sync was not instrumented.** AVPlayer clocks video to audio itself; nothing looked off. On a 60 Hz display,
  50 fps content has inherent 5:6 cadence judder: the app now switches the display to 50/100 Hz in full screen when
  it can (below, "Display refresh rate").
- **AES-128 on demand works natively.** Title 626929's `/dk/encrypted/` fMP4 master (separate audio
  renditions, `EXT-X-KEY:METHOD=AES-128`, byte-range `EXT-X-MAP`) played straight from DR's address, with no
  proxy: 1920x1080 after 5 s, 0 dropped frames over 41 s (`screenshots-local/macos-encrypted-vod.jpg`). The TV's
  decrypting proxy (`native/src/hlsproxy.rs`) is **not needed on macOS**.

Reproduce: `target/release/kanal --play DR1 --stats --quit-after 100 --size 1920x1080`,
and in another shell `top -l 31 -s 2 -stats pid,command,cpu -o cpu`.

### On demand in the full app (step 2, kanal-core)

Same machine and method, 2026-12-04: the full app on kanal-core, title 626929 ("The Other Bennet Sister" episode
1, `/dk/encrypted/` fMP4 AES-128, 1080p25) played from DR's address by
`target/release/kanal --play-path /episode/the-other-bennet-sister_626929 --size 1920x1080 --stats --quit-after 100`,
`top` from 25 s after launch for 60 s (30 samples), subtitles (DR's WebVTT) on, the bar hidden.

| Process | CPU avg (% of one core) | max |
|---|---|---|
| kanal | 5.2 | 11.2 |
| VTDecoderXPCService | 2.8 | 3.4 |
| coreaudiod | 5.5 | 5.7 |
| WindowServer | 21.9 | 24.0 |

AVPlayer played the 1920x1080 variant (6.5 Mbit/s), 0 dropped frames, 0 stalls; kanal RSS 125 MB. The app
redraws only when what shows changes (the subtitle text, the second of the clock): a tick every 100 ms reads the
position, a frame is drawn about once a second. Screenshots (local only, not in the repository): `screenshots-local/desktop-vod-*.jpg`.

### Full screen: WindowServer CPU (round 4)

Same machine and method (60 s of `top -l 31 -s 2` from 25 s after launch, first sample dropped, % of one core),
2026-12-04, display BetterDisplay's virtual "TV4K" at 1920x1080 60 Hz. "Full screen" is macOS's native full-screen
space (`--fullscreen`, the window's green button / ⌃⌘F), the bar hidden. Live = DR1 1920x1080p50 8.6 Mbit/s;
on demand = 626929 1920x1080p25 6.5 Mbit/s with DR's subtitles. Runs another agent's app overlapped (a second GPUI
window on the same screen) were thrown away and run again; every kept run shows a frame rate in every `--stats`
line (the video was on screen). Each run: `kanal … --fullscreen --stats --quit-after 100 --size 1920x1080`,
the mouse left still in the middle of the screen.

| Run | kanal | VTDecoderXPCService | coreaudiod | **WindowServer** (avg, max) |
|---|---|---|---|---|
| Live, 1920x1080 window | 5.7 | 4.0 | 5.9 | **38.9** (41.1) |
| Live, full screen (3 runs) | 6.6 / 5.8 / 6.1 | 4.9 / 4.8 / 5.2 | 6.0 / 5.8 / 5.9 | **19.4 / 18.5 / 18.8** (max 22.7) |
| Live, full screen, GPUI layer hidden (3 runs) | 6.4 / 6.3 / 6.1 | 5.0 / 5.1 / 4.9 | 5.8 | **18.4 / 18.5 / 18.5** (max 20.2) |
| Live, full screen, GPUI layer hidden + window opaque | 6.4 | 5.3 | 5.8 | **18.7** (20.5) |
| Live, full screen, video view moved above GPUI's | 6.4 | 5.3 | 5.8 | **18.6** (20.0) |
| On demand, 1920x1080 window | 5.1 | 2.7 | 5.4 | **21.5** (23.6) |
| On demand, full screen (3 runs) | 5.1 / 4.4 / 5.0 | 2.6 / 2.1 / 2.7 | 5.2 / 4.5 / 5.3 | **10.5 / 7.6 / 10.5** (max 11.5) |
| On demand, full screen, GPUI layer hidden (3 runs) | 5.4 / 5.1 / 4.9 | 2.7 / 2.7 / 2.5 | 5.1 / 5.3 / 5.1 | **10.4 / 10.6 / 9.9** (max 11.7) |

- **Native full screen alone halves WindowServer**: live 38.9 → 18.9 % (mean of 3), on demand 21.5 → 9.5 %. That
  needs nothing from the app beyond being in a full-screen space (no desktop, wallpaper or other windows to
  composite). Full screen live 1080p50 now costs about 36 % of one core in total (app 6, decoder 5, audio 6,
  WindowServer 19), against 57 % in a window.
- **Hiding GPUI's layer while the bar is gone gave nothing measurable**, so it was **not kept**. The experiment
  (`KANAL_VIDEO_ONLY`, removed again) did one of three things whenever the player was in full screen with nothing
  drawn over the picture (bar gone, no subtitle line, no toast): `setHidden:YES` on GPUIView's `CAMetalLayer` (the
  view stays, so it keeps the keys and the mouse moves that bring the bar back); that plus the window made opaque
  and black; or the video's view moved above GPUI's. Live: 18.9 % (off, mean of 3) vs 18.5 % (layer hidden, mean
  of 3), 18.7 % (opaque), 18.6 % (above), all inside the off runs' own spread (18.5–19.4). On demand: 9.5 % (off)
  vs 10.3 % (hidden). The gap to "zero" that a direct-to-display (independent flip) path would give did not open.
- Why not, as far as can be told from here: WindowServer only scans a layer out directly when it can put it on a
  hardware display plane. The test Mac mini's only "display" is a BetterDisplay **virtual** screen (`CGVirtualDisplay`, used
  for Sunshine streaming), whose frames WindowServer renders into a buffer anyway; and macOS put a persistent
  notification banner ("Steam is running in the background") over the full-screen space in every run, which also
  forces compositing. Both are worth a re-run on a real HDMI/DisplayPort display before ruling the idea out for
  good; the experiment was about 40 lines in `avf.rs` and was not committed.

### Picture in picture (round 4)

`AVPictureInPictureController` (AVKit, `objc2-av-kit` 0.3) on the same `AVPlayerLayer`: Vindue › Billede i billede,
or P in a player, live and on demand (the menu also works for the Live list's preview box; not tried). The controller is created
with the player: AVKit only allows PiP once the layer has shown frames (`isPictureInPicturePossible`), so a request
waits up to 5 s for that, then says "Billede i billede kan ikke starte lige nu". While PiP plays, the window shows
macOS's own "This video is playing in picture in picture" placeholder, the app's state stays `Playing` (the layer is
not "ready for display" in PiP, which the state check allows for), and the window can be minimised (⌘M) or hidden
(⌘H). The delegate's `restoreUserInterfaceForPictureInPictureStop` unhides the app, deminiaturises the window and
brings it forward before the video comes back, so PiP's "back to the app" button returns to the player.

Checked on an M1 Mac mini (`docs/screenshots-local/macos-pip-live.jpg`): live DR1 with `--pip` (PiP 0.6 s after Playing),
P twice (on, back), on demand 626929 through the Vindue menu (CGEvent clicks), then Vindue › Minimer (the window left
the screen, playback went on in PiP: `--stats` position advancing), then PiP's back button (top right of the PiP
window, shown after a click in it): log `Pip(Restored)` then `Pip(Stopped)` and the window back on screen at its
place. The same from the menu while minimised (`stopPictureInPicture` also goes through the restore handler): the
window came back with the video and DR's subtitles in it. In PiP AVPlayer picks a variant for the small window (768x432 for DR1). There is no PiP button in
macOS's Now Playing panel: `MPRemoteCommandCenter` has no PiP command, and the panel shows none for any app.

### Display refresh rate (round 4)

Indstillinger › Tilpas skærmens Hz (Til by default; `desktop.matchRefreshRate` in the store, a desktop-only row:
core's settings and the TV are unchanged). In native full screen, with a video playing, `src/display` switches the
window's display (GPUI's display id is the `CGDirectDisplayID`) to the lowest mode of at least 48 Hz with the same
size in points and pixels whose rate is a whole multiple of the video's: 50 Hz (else 100 Hz) for DR's 25 and 50 fps.
`AVDisplayCriteria`/`AVDisplayManager` exist only on tvOS and visionOS, so this uses CoreGraphics:
`CGDisplayCopyAllDisplayModes`, then `CGBeginDisplayConfiguration` / `CGConfigureDisplayWithDisplayMode` /
`CGCompleteDisplayConfiguration(kCGConfigureForAppOnly)`, which macOS undoes by itself when the app quits or
crashes. Leaving full screen, leaving the player, PiP or switching the setting off puts the old mode back at once.

The rate comes from AVPlayer's measured `currentVideoFrameRate`, which wanders (23–28 for 25 fps on demand, 49–52
for DR1, lower while playback starts): the median of 20 samples, snapped to 23.976/24/25/29.97/30/50/59.94, and
only once that has held for 10 more samples (without that, 626929's first window snapped to 23.976).

On the test Mac mini it cannot switch: every mode the virtual display lists is 60 Hz. The app logs, once per run,
`display 4: 50.00 fps video at 60 Hz: no mode at this size fits (rates at 1920x1080: 60)` for DR1 and the same at
25.00 fps for 626929. **The switch and the restore are therefore untested on hardware**; the mode choice is covered
by tests (`display::tests`: 50 Hz before 100 Hz, never 25 Hz, same size only, HiDPI stays HiDPI, 60 Hz kept for
59.94 fps, the snapped median). On a display with a 50 Hz mode at the current size, expect a 1–2 s blank while it
switches, as with any mode change.

## Preview clips (Forhåndsvisninger)

A hero tile on a page of rows (Forside, Kategorier, Børn, link pages) and a detail page's backdrop play DR's short
preview clip (`Item::preview`, about 8 s of HLS) once the focus has rested there for 1.8 s: muted, looping, in place of
the picture, which fades out over it in 0.5 s once the first frame shows. The focus moving, the screen being left
(a player, another section) or the section menu taking the focus stops it, and the picture is back at once. When is
core's `clip.rs` (unit-tested); `src/screens/clip.rs` plays it; Indstillinger › Forhåndsvisninger switches it off.

- **One stream at a time.** The app has one player under the window, so a clip plays only on the screens that show no
  other video (pages of rows, detail pages), never beside the Live box, the guide's picture or a player. It starts only
  when no address plays and stops only its own; a player pushed on top hides the screen, which stops the clip before
  the player loads. A second, independent clip surface would need a second `AVPlayerLayer` / waylandsink holder per
  window: not built, as one is enough for where clips show.
- **The hole.** The video is under GPUI, so the screen leaves its spot unpainted while a clip plays: no page
  background (the window under it is black anyway), no tile background, the focus ring drawn as a border instead of a
  filled box, and the picture at the fading opacity. The spot is measured at layout (`ui::clip_spot`, a canvas) and
  the app moves the player's layer there; the video's corners are square under the tile's rounded ones.
- **Muted and looping** through the `Player` trait: `set_muted` (AVPlayer `setMuted:`, playbin3's `mute`; each load
  starts with sound again), and the end seeks to 0 and plays (GStreamer: a seek leaves the Ended state).
- Picture in picture (Vindue › Billede i billede) does not take a clip along.

## Linux (Wayland)

**Runs on a Linux PC** (2026-12-05: CachyOS, GNOME Shell 51.2 Wayland, NVIDIA 580xx, GStreamer 1.28.9, Arch
rust 1.100.1), built natively with `cargo build --release --locked` (~3 min on 12 cores,
`CARGO_TARGET_DIR=/mnt/games/.cargo-target/kanal`), Wayland only (`x11rb` not in the graph, no libX11/libxcb
in `ldd`). Measured in his GNOME session over SSH (`WAYLAND_DISPLAY=wayland-0`), 10 `top` samples × 2 s from 15 s
after launch, % of one core:

| Run | Video | kanal | gnome-shell | NVDEC | Dropped |
|---|---|---|---|---|---|
| DR1, 1280x720 window | 1920x1080p50, `nvh264dec` | 4.5 (max 5.5) | 4.0 | 7.6–8 % | 0 |
| DR1, full screen 2560x1440 | 1920x1080p50, `nvh264dec` | 4.3 (max 5.0) | 4.0 | 7.6 % | 0 |
| 626929 (AES-128 fMP4) | 1920x1080p25, `nvh264dec` | ~3 | | 4–5 % | 0 |

RSS is ~450 MB (macOS: ~130 MB; the NVIDIA Vulkan driver's mappings are most of the difference).

- **Videoafkodning (Indstillinger, Linux and Windows): Automatisk / Grafikkort / Processor.** Stored as
  `desktop.videoDecoder` (`auto` | `hardware` | `software`; `desktop/src/decoder.rs`), read each time a video starts
  (the ranks are in GStreamer's global registry, so `GstPlayer::make_pipeline` sets them again for every pipeline): a
  change applies from the next video. **Automatisk (the default)**: H.264 in software (`avdec_h264`) on NVIDIA, because
  NVDEC holds the card in P2 (below); NVIDIA HEVC/AV1 (`nvh265dec`, `nvav1dec`) and VA-API on Intel/AMD stay in hardware.
  **Grafikkort**: hardware decoders preferred (NVDEC on NVIDIA, VA-API on Intel/AMD); the choice is labelled with what
  was found ("Grafikkort (NVIDIA NVDEC)", "Grafikkort (VA-API, Intel)") and greyed out as "Grafikkort (ikke tilgængelig)"
  when GStreamer has no hardware decoder. **Processor**: software for everything (FFmpeg/libav). The row's last line,
  "I brug: Processor (FFmpeg/libav) – avdec_h264", is the decoder the last video actually got. The environment variable
  `KANAL_HWDEC` (`0`: software everywhere, `1`: hardware preferred; anything else is ignored) overrides the setting, for
  testing; the line then says so. Each pipeline logs `kanal: video decoder setting=… KANAL_HWDEC=… ranks: …`.
  macOS has no such row (AVPlayer decides).

  Checked on the PC 2026-12-05 (DR1, 36 s each, store copy + `--stats`): Automatisk and Processor → `avdec_h264`, P8,
  ~24-26 W, ~30 % of one core; Grafikkort → `nvh264dec`, P2, 46-52 W, ~5 % of one core; Automatisk with
  `KANAL_HWDEC=1` → `nvh264dec`; Grafikkort with `KANAL_HWDEC=0` → `avdec_h264`. The driver keeps P2 for some seconds
  after the last NVDEC session, so a run right after an NVDEC run can still read P2 at the start.
- **GPU power: NVDEC (the default before Automatisk) holds the NVIDIA GPU in P2.** NVDEC's CUDA work holds the GPU in its P2 state
  (memory at 6801 MHz, graphics at 1665 MHz) for the whole playback, while 3D load stays at 3-4 %. Measured
  2026-12-05 on the PC (RTX 3060 Ti, 2560x1440 at 165 Hz, `nvidia-smi` every 1 s × 14, `top` % of one core):

  | Run | Decoder | P-state | GPU W | GPU MHz | GPU util | app CPU | gnome-shell |
  |---|---|---|---|---|---|---|---|
  | nothing running | | P8 | 24.1 | 210 | 0 % | | |
  | home page, idle | | P8 | 24.3 (before) / 24.9 (after) | 210 | 0 % | 0.1 | 0.2 |
  | home page, wheel-scrolling 14 s | | P8 | 26.4 / 25.9 | 211 | 28 % | 22 | 4 |
  | DR1 window 1280x720 | `nvh264dec` | P2 | 51.7 / 46.7 | 1665 | 3 % | 5 | 4.5 |
  | DR1 full screen | `nvh264dec` | P2 | 50.6 / 47.0 | 1665 | 4 % | 4.7 | 4.2 |
  | Live box | `nvh264dec` | P2 | 49.3 / 46.7 | 1665 | 4 % | 5 | 5 |
  | DR1 window | `avdec_h264` | P8 | 23.8 | 210 | 13 % | 30.6 | 5.2 |
  | DR1 full screen | `avdec_h264` | P8 | 25.0 | 210 | 22 % | 31.7 | 4.7 |
  | Live box | `avdec_h264` | P8 | 24.0 | 210 | 15 % | 31.7 | 5.3 |

  0 dropped frames in every run. GPUI is not the cost: with the OSD gone it commits 3 frames in 20 s against the
  video's ~44 per second (`WAYLAND_DEBUG`), and the idle window is at 0 %. Making `avdec_h264` the default on NVIDIA
  was tried (P8, ~24 W) and reverted the same day because of green stripes on software decoding; with that fixed (below) it
  is the Automatisk default.
  `KANAL_HWDEC=0`: no hardware decoder at all (software everywhere). A decoder not wanted
  gets rank NONE: nvh264dec's own rank (PRIMARY + 1) beats avdec's, so merely not raising it kept NVDEC.
- **Software decoding showed green horizontal stripes (fixed): waylandsink 1.28 ignores `GstVideoMeta` on its
  `wl_shm` path.** waylandsink offers the video meta in its allocation answer, but when it wraps a frame as
  `wl_shm` (always here, GNOME/NVIDIA refuses its linux-dmabuf) it describes the buffer with the *caps'* layout
  (`create_buffer(0, 640, 360, stride 640, I420)`; the "update video info from video meta" step in `show_frame` is
  only a comment). avdec_h264 takes the offer and decodes with its own alignment: 640x360 I420 came as a
  552960-byte buffer with strides 1024/512/512 and U at 368640 (tight: 640/320/320, U at 230400), 1080p with
  stride 2048. The compositor then read chroma out of the luma's padding. Proof without a screenshot
  (2026-12-05, 622108): a pad probe on the sink saved each frame twice, once honouring the meta (clean picture) and
  once read with the caps layout as wl_shm says (green stripes, as in the reported photo); decoded frames through
  `videoconvert` were clean, `direct-rendering=false` changed nothing. NVDEC's frames are tight (no meta), so it was
  never affected. Fix (`gst.rs` `tight_buffers_only`): a probe on the sink pad removes `GstVideoMeta` from the
  sink's answer to the allocation query, so every decoder hands over the default layout (avdec copies its frame
  out, CPU within noise). `KANAL_DEBUG_VIDEO_LAYOUT=1` logs each buffer layout (`… meta None … -> tight`). After the
  fix, KANAL_HWDEC=0 in the app, 45 s each, 0 dropped, all buffers tight, stride = width in `wl_shm`:

  | Run | Decoder | P-state | GPU W | app CPU |
  |---|---|---|---|---|
  | 622108 VOD (clear fMP4, 360p → 1080p25) | `avdec_h264` | P8 | 23.5 | 19 |
  | DR1 live 1080p50 | `avdec_h264` | P8 | 24.3 | 32 |
  | 626929 VOD (AES-128, hlsproxy) | `avdec_h264` | P8 | 24.6 | 17 |
  | 622108 VOD | `nvh264dec` | P2 | 48.4 | 3 |
  | DR1 live | `nvh264dec` | P2 | 52.4 | 5.5 |
- Decoders: `playbin3` autoplugs by rank; `make_pipeline` raises the wanted hardware decoders above libav and takes the rest out (`decoder::hw_rank`)
  (`vah264dec`… VA-API, `nvh264dec`/`nvh265dec`/`nvav1dec` NVDEC).
  The `--stats` line names the decoder (`decoder=nvh264dec`, or `avdec_h264` in software). There is no VA-API there
  (no nvidia-vaapi-driver), so no `vah264dec`.
- Frames reach waylandsink in system memory (avdec's I420, or NVDEC's NV12 downloaded) and go to the compositor as shm:
  waylandsink first tries udmabuf → linux-dmabuf and GNOME/NVIDIA refuses it (`can't create linux-dmabuf buffer`,
  a dozen times at start, harmless). The copy is in the 4.5 % above; zero copy would need dmabuf from the decoder.
- **AES-128 on demand goes through core's decrypting proxy (`hlsproxy`), as on the TV.** hlsdemux2 1.28.9
  decrypts DR's *clear* init section (the `EXT-X-MAP` comes before the `EXT-X-KEY`, so by the spec it is clear)
  with the segment key, rejects it ("Invalid PKCS7 padding") and stalls at Loading forever
  (`gst-launch-1.0 playbin3 uri=<626929 master>` shows it without the app). `player::aes128_url` hands GStreamer
  `http://127.0.0.1:PORT/p.m3u8?u=<master>` on Linux; AVPlayer keeps DR's address.
- playbin3 runs without its `text` flag: the app draws DR's WebVTT itself, and with it playbin3 burnt the HLS
  subtitle rendition into the picture as well (`subtitleoverlay`).
- waylandsink needs its render rectangle before the first frame ("Window has no size set", the pipeline fails):
  the sink gets the window's size until the screen gives the video rect (a `--play-path` title loads before it).
- The holder subsurface (below GPUI's surface, black) covers the whole window, like macOS's black view; the
  video is placed in it with the sink's render rectangle (the Live box: waylandsink's surface at
  `set_position(712, 80)` in a 1280x720 window). Check the stacking with `WAYLAND_DEBUG=1`: the holder's
  `wl_subsurface.place_below(<GPUI's surface>)`, waylandsink's subsurfaces parented to the holder.
- **The holder must commit after every render rectangle.** waylandsink moves its area subsurface with
  `wl_subsurface.set_position`, which is the *parent's* (the holder's) pending state: until the holder commits, the
  video keeps its old place. The holder used to commit only on window resizes, so the Live/Guide preview was drawn
  at the box's size at the window's top left (over the channel list), the box itself black. `set_video_rect` and
  `load` now commit the holder; `KANAL_DEBUG_VIDEO_RECT=1` logs each rect and the rectangle sent. In the log the
  sink's `wl_subsurface#N.set_position(712, 80)` must be followed by the holder's `wl_surface#M.commit()`.
  Coordinates are logical px at any output scale (Wayland surface coordinates; GPUI scales its own buffer), so no
  scale factor is applied; moving the window moves the whole subsurface tree with it.
- **Window decorations:** GPUI asks for server-side decorations; GNOME has no xdg-decoration, so the window is
  client-decorated (`Decorations::Client`) and the app draws its own (`src/chrome.rs`): the top bar moves the window
  (press and move), double click maximizes, right click opens GNOME's window menu, minimize/maximize/close follow
  GNOME's `button-layout`, 6 px resize strips run inside the edges (none when maximized or tiled), and a windowed
  full-screen player has an invisible 32 px title strip whose buttons show with the player's bar. Nothing is
  drawn in full screen or on macOS.
- Scrub previews (core `thumbs`, OpenH264): `cargo test --release --test thumbs_live -- --ignored encrypted` with
  626929's master passed on the PC (index 178 keyframes in 80 ms, fetch+decrypt+decode 16–24 ms per keyframe).
- Headless tests have no audio server: set `KANAL_AUDIO_SINK="fakesink sync=true"`, which keeps the clock.
- Stats come from waylandsink's `stats` property (`rendered`, `dropped`), the decoder from the pipeline's
  `Decoder/Video` element.
- Keys into the window over SSH: `ydotoold` (the user must be in the `input` group) + `ydotool key 106:1 106:0`, only while
  `WAYLAND_DEBUG` shows the app's `wl_keyboard.enter` last (else they land in another app). GNOME refuses
  D-Bus screenshots, so what the picture looks like needs a person's eyes.

### Buffering and live stalls (Linux)

GStreamer leaves buffering to the application. `gst.rs` used to note `BUFFERING` messages without acting on them, so
when hlsdemux2's queue ran dry the pipeline stayed PLAYING, its clock ran on, every frame after the gap was late and
waylandsink dropped them all: a picture that stood still (sound going on) until the channel was stopped and started by
hand. It now does what GstPlay does (`buffering_cb`): below 100 % the pipeline goes to PAUSED (shown as "Buffer …",
not as the user's pause), at 100 % back to PLAYING, never for a source that is live in GStreamer's sense (NO_PREROLL; an
HLS stream is not one). The full-screen live player watches the picture with core's `livewatch::LiveGuard`, as the TV
does: frozen 4 s, buffering 12 s, no picture 20 s or the stream "ended" = loaded again at the live edge, again within a
minute = the next stream (core's `Ladder`), and after the last stream it tries again by itself (5 s, 15 s, 30 s, then
every minute; Enter tries at once). DR's live playlists hold only 18 s (three 6 s segments).

hlsdemux2 retries a failed download 3 times with no pause by default (`retry-backoff-factor` 0), so a CDN hiccup of a
second or two failed the stream. `make_pipeline` sets every hlsdemux2 to 5 retries backing off 0.5, 1, 2, 4, 4 s (about
11 s, inside the 18 s window) and logs `hlsdemux2: max-retries …`. A flushing seek takes the pipeline through PAUSED; that
is not shown as the user's pause (nor does it let the display sleep for a moment) until ASYNC_DONE.

### Codecs: H.264, HEVC, AV1

DR serves H.264 (`avc1`) only today, but each app says at start which of HEVC and AV1 its player decodes
(`kanal_core::hls::set_decodes`): the TV all three (LG's 2020 media server), macOS HEVC always and AV1 where VideoToolbox
decodes it in hardware (M3 on), Linux what a decoder in the GStreamer registry takes (`video/x-h265`, `video/x-av1`;
logged as `decoders: HEVC […], AV1 […]`). Where Kanal pins a variant itself (`hls::pick`, `playback::pick_variant`:
the TV, live-archive TS on the desktop) it takes only ones the device decodes, and at the same height the more efficient
codec (AV1, HEVC, H.264) before more bandwidth. From a master, AVPlayer and hlsdemux2 pick their own. The scrub preview
stays on H.264 I-frame playlists (OpenH264). Tested on Linux with Apple's HEVC example stream (`nvh265dec`).

Sound: playbin3's `mute` is the PulseAudio/PipeWire stream's mute, which the sound server remembers per app
(module-stream-restore), so one muted preview clip left every later stream of Kanal muted. Each load starts with sound and
the wanted mute is set again whenever the pipeline reaches PLAYING.

## Windows (experimental)

Windows plays with the **same GStreamer player as Linux** (`src/player/gst.rs`: playbin3, hlsdemux2, the buffering,
seek and mute handling, the Videoafkodning ranks, AES-128 through kanal-core's proxy, `player::aes128_url`). Only the
picture's way to the screen differs: `GstPlayer` hands the sink and its surface to a `VideoOut`
(`src/player/mod.rs`): `make_sink` for each pipeline, `set_rect` (the video area, logical px), `set_window_size` every
render, `tick` once per bus poll and `stopped`. Linux's is `wayland_out.rs` (the holder subsurface and waylandsink,
unchanged); Windows' is `win_video.rs` (`WinVideo`, "The video output" below).

**Decoders.** The hardware decoders playbin3 is steered to are Direct3D 12 and 11 (`d3d12h264dec`, `d3d12h265dec`,
`d3d12av1dec`, `d3d11h264dec`, `d3d11h265dec`, `d3d11av1dec`: DXVA, any GPU vendor), then NVIDIA's CUDA NVDEC
(`nvh264dec` …), in that order (`HW_DECODERS`, `prefer_rank`); software is FFmpeg's `avdec_*`. The Videoafkodning row
works as on Linux and names them "Grafikkort (Direct3D 12 + Direct3D 11 + …)". Automatisk takes only `nvh264dec` out,
as on Linux; whether D3D11/D3D12 on an NVIDIA card hold it in P2 the way NVDEC does was not measured. HEVC/AV1 are
detected from the decoders present, unchanged (`hls::set_decodes`).

**The runtime beside the exe.** The zip (`scripts/package-windows.ps1`, built by `.github/workflows/build-windows.yml`)
holds GStreamer's official MSVC x86_64 runtime (1.28.x from gstreamer.freedesktop.org): every `bin/*.dll` next to
`kanal.exe` (the Windows loader looks there first, also for the plugins' own dependencies), `lib/gstreamer-1.0` (the
plugins), `lib/gio/modules` (glib-networking: TLS, without which hlsdemux2's libsoup cannot fetch HTTPS),
`libexec/gstreamer-1.0` (the plugin scanner), `etc/` and `share/licenses`. GStreamer would look for its plugins at
`<gstreamer-1.0-0.dll's folder>/../lib/gstreamer-1.0`, which from beside the exe points out of the folder, so
`gst::use_bundled_runtime` (the first thing `main` does, before any thread) sets, when those folders exist:
`GST_PLUGIN_SYSTEM_PATH_1_0` and `GST_PLUGIN_PATH_1_0` (only the bundled plugins, never an installed GStreamer's),
`GST_PLUGIN_SCANNER_1_0`, `GIO_MODULE_DIR`, `GST_REGISTRY_1_0` (`%LOCALAPPDATA%\dk.kanal.desktop\gstreamer-1.0\`, as
the folder may be read-only) and puts the exe's folder first on `PATH` (for the scanner, a child process). A build run
from `target\` finds none of those folders and uses the GStreamer on `PATH`. GStreamer's own OpenH264 (compiled from
source) and x264 are left out of the zip. CI checks that `playbin3` and `hlsdemux2` load from the packaged plugins;
nobody has played a stream on real Windows hardware yet.

**Window.** Windows keeps its own title bar (a transparent one would hide it, and the app does not mark its own
caption for Windows' hit test); F11 and Ctrl+Q as on Linux. The display is kept awake while a video plays
(`keepawake`: SetThreadExecutionState). No media keys or Now Playing yet (souvlaki needs the window's HWND at start).
A release build has no console; opened from Explorer it logs to `%LOCALAPPDATA%\dk.kanal.desktop\kanal.log`.

### The video output (`win_video.rs`)

**Compiles, never run** (2026-12-19): nobody has a Windows machine, so all of this is checked by
`.github/workflows/build-windows.yml` (build, tests and the zip for x86_64-pc-windows-msvc against GStreamer 1.28.10's MSVC
SDK, plus `device_rect`'s unit test) and by reading the code it relies on, not by playing a video.

#### Why the picture is not simply under the window

On macOS and Linux the video sits under GPUI's whole window and shows through the hole the UI leaves. Windows has no
such place for a second producer: GPUI draws with D3D11 into a flip-model swap chain that is the content of the window's
DirectComposition target, created with `topmost = false` (behind child windows). A window can have one target of each
kind, so a second non-topmost one for the video is refused; a topmost one, or a child window (what `d3d11videosink`
with a window handle makes), is composited *above* GPUI's swap chain and would cover the OSD and subtitles. A separate
top-level window kept behind Kanal's would have to follow every move, activation and minimise.

What works is to be *inside* GPUI's composition tree. gpui-fast (Longbridge's GPUI fork, gpui-kit's `gpui-fast`
backend) has window composition for exactly this (ported from zed#62379; `Window::enable_window_composition`): a
window presents its one scene on ordered surfaces, back to front the **base** GPUI surface (the root view), **native
surfaces** (DirectComposition visuals that GPUI positions and clips), and the **overlay** GPUI surface (deferred draws:
menus, popovers), each GPUI surface a swap chain of its own. Official gpui 0.3.0 (gpui-kit's `gpui-pre`, used on
macOS and Linux) has none of it on Windows (its D3D11 renderer ignores native views). So **the Windows build uses
gpui-kit's `gpui-fast` backend** (Cargo.toml: gpui-kit is declared per target; macOS and Linux keep `gpui-pre`). The
app compiles unchanged against it: checked on Linux with gpui-fast 0.1.23 (`cargo check --release`, 2026-12-19, no
errors); on Windows by the workflow above.

#### The layers

```text
front  GPUI overlay surface   the app's root view (`win_video::on_ui_surface`), then menus and popovers
       native surface         WinVideo's visual: our composition swap chain, the video letterboxed in black
back   GPUI base surface      a black quad over the whole window
```

- `WinVideo::new(window)` enables composition, creates the native surface (GPUI's portal: an `IDCompositionVisual` with
  a rectangle clip; it starts below the overlay surface) and remembers the overlay surface's id for `OnUiSurface`.
- `app.rs` `render` (Windows only) wraps the root `div` in `win_video::on_ui_surface`: an element that prepaints and
  paints its child inside `window.with_composition_surface(overlay, …)` (prepaint too, so the UI's hitboxes belong to
  the overlay surface), after painting a black quad over the whole window on the base surface. Black is what the UI
  leaves unpainted, as the Linux holder and the macOS view. Before a `WinVideo` exists the wrapper only paints the
  black and the child as usual. While the composition holds only the base and overlay surfaces GPUI does not split the
  scene, so the wrapper costs nothing then; with the native surface it draws two swap chains.
- `set_rect` moves and clips the visual (`PlatformSurfaceAttachment::set_bounds`, device px: logical px × the window's
  DPI / 96, `GetDpiForWindow`, asked each time so a move to a screen of another scale follows). It is called outside
  prepaint, so GPUI keeps the surface under the overlay (gpui-fast restacks a surface only when an element places it
  while prepainting). `None` hides it (a zero-opacity effect).

#### Frames: d3d11videosink on a shared texture

`d3d11videosink` (gst-plugins-bad) with `draw-on-shared-texture=true`: in its `begin-draw` signal, on the streaming
thread, `WinVideo` calls the sink's `draw` action with the legacy shared handle of a BGRA texture we own, the size of the
video box in device px. The sink converts the frame (NV12/P010 → BGRA, its shader converter), scales it into the
texture keeping the aspect ratio, clears the rest black (the letterbox) and waits on a fence for the GPU before `draw`
returns. We `CopyResource` the texture into the back buffer of our own swap chain (`CreateSwapChainForComposition`,
flip sequential, 2 buffers, `DXGI_ALPHA_MODE_IGNORE`, the same size) and `Present(0)`. The swap chain is the visual's
content (`IDCompositionVisual::SetContent`). One GPU copy per frame, nothing through the CPU.

- The device: our own D3D11 device on the default adapter (as the sink's), multithread-protected; the swap chain,
  texture and device sit behind one mutex shared by the streaming thread and the UI thread. The sink emits `begin-draw`
  holding its own (recursive) lock and `draw` takes it again on the same thread; the UI thread never calls into the
  sink while holding ours, so the locks are always taken sink first.
- A new box size is applied by the next frame (buffers and texture resized together, so a frame is never scaled
  twice). Until then (a paused video draws nothing) `IDXGISwapChain2::SetMatrixTransform` has the compositor stretch the
  last frame to the box: the picture is briefly the wrong aspect while a paused window resizes, never cut off.
- Committing: GPUI's portal owns the DirectComposition device and `IDCompositionVisual` has no getter for it. A
  `SetContent` is committed by `set_parent_origin((0, 0))` on the surface, which makes the portal place its visual again
  and `Commit` (a root surface's parent origin is the window's top left, so nothing moves). Frames themselves need no
  commit (`Present` on a composition swap chain).
- Lost devices: if GPUI's device is lost, gpui-fast rebuilds its tree and gives the surface a new visual; the
  compositor-recreated callback sets our swap chain on it. If *ours* is (`DXGI_ERROR_DEVICE_REMOVED`/`RESET` from
  `Present`), frames stop and the next `tick` builds a new device and swap chain and attaches them.
- `stopped` presents a black frame, so the next video does not open on the last one's picture.
- Why not `appsink`: GStreamer has marked the shared-texture mode deprecated since 1.24 in favour of an `appsink`
  taking `video/x-raw(memory:D3D11Memory)`. That needs libgstd3d11 through FFI (no gstreamer-rs binding), one device
  shared with the pipeline through a `GstContext`, and our own NV12/P010 → RGB conversion and letterbox. The
  deprecated mode is still in 1.28 and does all of that in the sink; `make_sink` checks for the property and fails
  with a clear message if a release removes it.

#### Assumed, not verified (first things to look at on a real Windows PC)

1. gpui-fast's window composition works with Kanal's transparent window (`WindowBackgroundAppearance::Transparent`)
   and DirectComposition is on (GPUI turns it off for some remote sessions and drivers; then `WinVideo::new` fails
   with "window composition: …", and the player falls back to sound only, `NoPicture` in gst.rs).
2. A swap chain made on *our* D3D11 device can be the content of a visual of GPUI's DirectComposition device (made on
   GPUI's D3D11 device). DirectComposition allows it as far as the docs say; not tried.
3. The legacy shared handle opens on the sink's device, i.e. both devices are on the same adapter (default adapter on
   both; a hybrid-GPU laptop could put GStreamer elsewhere).
4. Frame pacing: `Present(0)` from the streaming thread at the sink's clock; 1080p50 is untested, and so are tearing
   and judder on 60 Hz screens.
5. The commit trick above (`set_parent_origin`) keeps working in later gpui-fast releases.
6. The rest of the Windows player (playbin3 on Windows, hardware decoders `d3d11h264dec`/`d3d12h264dec`, sound, the
   decrypting proxy) is the Windows player's own work, not this module's.

## Sound level

The volume lives in the app, not in the system mixer: `audio::Audio` keeps a level (0–100 %, 5 % steps) and a mute
flag, saved in the store (`volume`, `muted`) so the next start and every new stream begin at the same level. The
player gets `level³` as its gain (a loudness curve: half way sounds about half as loud); macOS sets AVPlayer's
`volume`, GStreamer sets playbin3's `volume` (re-asserted on PLAYING, like `mute`, because PipeWire's
stream-restore puts back what it remembered for the app).

In the players the sound control looks and works like YouTube's: a speaker button (a click mutes) with a slider that
slides out beside it while the pointer is over it; a press or drag on the slider sets the level, and a muted slider
shows nothing. **+**/**−** (or the mouse wheel over the picture or the control, 40 px a step) change the level in
5 % steps, **M** mutes; those show the level at the top of the picture for a moment (speaker icon and "N %", or
"Lyd fra"). Turning it up unmutes; unmuting at 0 % starts at 10 %. A drag saves the level once, when it ends.
