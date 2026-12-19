//! The scrub preview: the keyframe at the scrub target, from the title's HLS I-frame playlist (`iframes`), cut out
//! of its fMP4 (`fmp4`), decrypted for DR's AES-128 titles (`aes128`, the key the player's own playlists use) and
//! decoded to RGBA with OpenH264 (Cisco's software H.264 decoder; a 640x360 keyframe takes ~1.5 ms on an M1 and an
//! estimated 15-40 ms on the TV's ARM cores). Shared by both apps. Which OpenH264, if any, is chosen when the app is
//! built (`h264`): compiled in from source, Cisco's own library loaded at run time, or none. Without a decoder (or
//! before Cisco's library is switched on) the preview is `Absent` and nothing is fetched: the scrub still works and
//! its card shows the time only.
//!
//! `Preview` is the UI thread's side: `open` names the title's HLS master (nothing is fetched yet), each scrub
//! press calls `want` with the target and where the next presses would go, `update` (every frame) collects what
//! the workers (`jobs`) finished. Loading starts at the first `want` (the master, the smallest I-frame playlist at
//! least `MIN_WIDTH` wide, its init section: three small requests). One keyframe is fetched at a time, always the
//! newest wish, so a held key never queues work; when the wish is shown the next ones in the scrub's direction are
//! fetched ahead. The last `CACHE_FRAMES` decoded frames are kept (0.9 MB each at 640x360). A title without
//! I-frame playlists (or with DRM on them), like a build without a decoder, scrubs without a picture: `state()` says
//! `Absent`. A load or keyframe that
//! failed (a network blip) is tried again after `RETRY_S` (`TRIES` in all) before it is given up for the title.

use crate::fmp4::{self, AvcConfig};
use crate::iframes::{self, IFrameIndex};
use crate::jobs::{Jobs, Pending};
use crate::net::Net;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The narrowest I-frame playlist wanted (DR's smallest is 640x360)
pub const MIN_WIDTH: u32 = 320;
/// Decoded frames kept
pub const CACHE_FRAMES: usize = 8;
/// Frames fetched ahead of the target, in the scrub's direction
pub const AHEAD: usize = 2;
/// The waits (s) before a failed load or keyframe is tried again
const RETRY_S: [u64; 2] = [2, 5];
/// Tries in all before a load or keyframe is given up for the title
pub const TRIES: u32 = RETRY_S.len() as u32 + 1;
const MAX_FRAME_BYTES: u64 = 4 * 1024 * 1024;
const MAX_INIT_BYTES: u64 = 256 * 1024;

/// A decoded keyframe
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// Its entry in the I-frame playlist
    pub index: usize,
    /// Where it shows in the title (seconds)
    pub start: f64,
    pub width: u32,
    pub height: u32,
    /// width x height x 4 bytes, R G B A
    pub rgba: Vec<u8>,
}

impl Frame {
    /// As an uncompressed 24-bit BMP (top-down), for a toolkit that takes encoded images (GPUI)
    pub fn to_bmp(&self) -> Vec<u8> {
        let (w, h) = (self.width as usize, self.height as usize);
        let row = (w * 3 + 3) & !3;
        let size = 54 + row * h;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(-(h as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // BI_RGB
        out.extend_from_slice(&((row * h) as u32).to_le_bytes());
        out.extend_from_slice(&[0x13, 0x0b, 0, 0, 0x13, 0x0b, 0, 0]); // 72 dpi
        out.extend_from_slice(&[0; 8]);
        for y in 0..h {
            for px in self.rgba[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0 {
                out.extend_from_slice(&[px[2], px[1], px[0]]);
            }
            out.resize(out.len() + (row - w * 3), 0);
        }
        out
    }
}

/// One H.264 keyframe (Annex B, led by its SPS/PPS) to RGBA with the build's decoder (`h264`)
pub use crate::h264::decode;

/// 4:2:0 planes (limited range, BT.709: DR's HD ladder) to RGBA, integer maths
pub fn i420_to_rgba(y: &[u8], u: &[u8], v: &[u8], w: usize, h: usize, ys: usize, uvs: usize) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    let clip = |x: i32| (x >> 8).clamp(0, 255) as u8;
    for row in 0..h {
        let (yr, cr) = (&y[row * ys..row * ys + w], row / 2 * uvs);
        let o = &mut out[row * w * 4..(row + 1) * w * 4];
        for (col, px) in o.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let c = 298 * (yr[col] as i32 - 16) + 128;
            let (d, e) = (u[cr + col / 2] as i32 - 128, v[cr + col / 2] as i32 - 128);
            px[0] = clip(c + 459 * e);
            px[1] = clip(c - 55 * d - 136 * e);
            px[2] = clip(c + 541 * d);
        }
    }
    out
}

/// A title's keyframes, ready to fetch
pub struct Source {
    pub index: IFrameIndex,
    avc: AvcConfig,
    keys: Mutex<HashMap<String, [u8; 16]>>,
}

/// The title's I-frame playlist and decoder setup (blocks: a worker runs it). Ok(None): it has no usable I-frame
/// playlist (none in the master, DRM, no init section): scrubbing goes without a picture.
pub fn load(net: &Net, master_url: &str, min_width: u32) -> Result<Option<Source>, String> {
    let master = net.text(master_url)?;
    let Some(stream) = iframes::pick_stream(&master, master_url, min_width) else { return Ok(None) };
    let index = match iframes::parse_index(&net.text(&stream.url)?, &stream.url) {
        Ok(ix) => ix,
        Err(e) => {
            crate::log(&format!("thumbs: {}: {e}", stream.url));
            return Ok(None);
        }
    };
    let init = net.bytes(&index.init_url, index.init_range, MAX_INIT_BYTES)?;
    let Some(avc) = fmp4::avc_config(&init) else { return Ok(None) };
    crate::log(&format!("thumbs: {} keyframes, {}x{}", index.frames.len(), stream.width, stream.height));
    Ok(Some(Source { index, avc, keys: Mutex::new(HashMap::new()) }))
}

/// Keyframe `i` of a source, fetched, decrypted and decoded (blocks: a worker runs it)
pub fn fetch(net: &Net, src: &Source, i: usize) -> Result<Frame, String> {
    let f = src.index.frames.get(i).ok_or("no such keyframe")?;
    let mut data = net.bytes(&f.url, f.range, MAX_FRAME_BYTES)?;
    if let Some(k) = &f.key {
        let known = src.keys.lock().unwrap().get(&k.url).copied();
        let key = match known {
            Some(key) => key,
            None => {
                let raw = net.bytes(&k.url, None, 64)?;
                let key: [u8; 16] = raw.as_slice().try_into().map_err(|_| format!("key is {} bytes, not 16", raw.len()))?;
                src.keys.lock().unwrap().insert(k.url.clone(), key);
                key
            }
        };
        data = crate::aes128::decrypt(&key, &k.iv, data)?;
    }
    let sample = fmp4::first_sample(&data).ok_or("no sample in the keyframe's fragment")?;
    let (width, height, rgba) = decode(&fmp4::annex_b(&src.avc, sample))?;
    Ok(Frame { index: i, start: f.start, width, height, rgba })
}

/// Whether a preview can show
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Not asked yet, or the I-frame playlist is on its way
    Loading,
    /// This title has no preview
    Absent,
    Ready,
}

/// Something that failed: how often, and when it may be tried again (None: given up)
#[derive(Debug, Clone, Copy)]
struct Failed {
    tries: u32,
    due: Option<Instant>,
}

impl Failed {
    /// One more failure at `now`; when a retry is due, the host is woken then (its loop may sleep while idle)
    fn again(old: Option<Failed>, now: Instant) -> Failed {
        let tries = old.map_or(0, |f| f.tries) + 1;
        let wait = RETRY_S.get(tries as usize - 1).map(|&s| Duration::from_secs(s));
        if let Some(wait) = wait {
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                crate::jobs::wake();
            });
        }
        Failed { tries, due: wait.map(|w| now + w) }
    }

    fn waiting(&self, now: Instant) -> bool {
        self.due.is_none_or(|d| now < d)
    }
}

/// The preview of one player (UI thread)
#[derive(Default)]
pub struct Preview {
    master: Option<String>,
    load: Option<Pending<Option<Source>>>,
    source: Option<Arc<Source>>,
    absent: bool,
    /// The last wish (seconds, and ahead), kept for when the index comes in
    wish: Option<(f64, Vec<f64>)>,
    want: Option<usize>,
    ahead: Vec<usize>,
    busy: Option<(usize, Pending<Frame>)>,
    /// Newest last
    frames: VecDeque<Arc<Frame>>,
    shown: Option<Arc<Frame>>,
    /// The load that failed (tried again when due)
    load_failed: Option<Failed>,
    failed: HashMap<usize, Failed>,
    /// Tests: with or without a decoder, whatever the build has (None: the build's)
    test_decoder: Option<bool>,
}

impl Preview {
    pub fn new() -> Preview {
        Preview::default()
    }

    /// The title's HLS master (its upstream address, not a proxy's). The same address again keeps what is loaded.
    pub fn open(&mut self, master_url: &str) {
        if self.master.as_deref() != Some(master_url) {
            *self = Preview { master: Some(master_url.to_string()), test_decoder: self.test_decoder, ..Preview::default() };
        }
    }

    /// Whether keyframes can be decoded now (`h264::available`; a test may say)
    fn decoder(&self) -> bool {
        self.test_decoder.unwrap_or_else(crate::h264::available)
    }

    /// No title (an MP4, the end): nothing to show
    pub fn close(&mut self) {
        *self = Preview { test_decoder: self.test_decoder, ..Preview::default() };
    }

    /// `Absent` also while there is no decoder (none built in, or Cisco's library not switched on or not loaded yet:
    /// once it is, the next wish loads the title's keyframes)
    pub fn state(&self) -> State {
        if self.absent || (self.master.is_none() && self.load.is_none()) || !self.decoder() {
            State::Absent
        } else if self.source.is_some() {
            State::Ready
        } else {
            State::Loading
        }
    }

    /// The scrub target moved (seconds) and where the next presses would go
    pub fn want(&mut self, jobs: &Jobs, seconds: f64, ahead: &[f64]) {
        self.want_at(jobs, seconds, ahead, Instant::now());
    }

    fn want_at(&mut self, jobs: &Jobs, seconds: f64, ahead: &[f64], now: Instant) {
        if self.absent || self.master.is_none() || !self.decoder() {
            return;
        }
        self.start_load(jobs, now);
        self.wish = Some((seconds, ahead.to_vec()));
        let at = |s: f64| self.source.as_ref().and_then(|src| src.index.at(s));
        self.want = at(seconds);
        self.ahead = ahead.iter().filter_map(|&s| at(s)).filter(|&i| Some(i) != self.want).collect();
        self.ahead.dedup();
        if let Some(i) = self.want
            && let Some(f) = self.cached(i) {
                self.shown = Some(f);
            }
        self.kick(jobs, now);
    }

    /// Loads the index when there is none and none is on its way, unless a failed load waits for its retry
    fn start_load(&mut self, jobs: &Jobs, now: Instant) {
        if self.source.is_some() || self.load.is_some() || self.load_failed.is_some_and(|f| f.waiting(now)) {
            return;
        }
        let Some(url) = self.master.clone() else { return };
        self.load = Some(jobs.run(move |net| load(net, &url, MIN_WIDTH)));
    }

    /// The scrub ended: nothing more is fetched (the cache stays for the next scrub)
    pub fn stop(&mut self) {
        self.want = None;
        self.ahead.clear();
        self.wish = None;
        self.shown = None;
    }

    /// The frame to show while scrubbing: the wanted one, or the nearest that arrived until it is in
    pub fn frame(&self) -> Option<&Arc<Frame>> {
        self.shown.as_ref().filter(|_| self.decoder())
    }

    /// Every frame: collects finished work and starts the next. True when the frame to show changed.
    pub fn update(&mut self, jobs: &Jobs) -> bool {
        self.update_at(jobs, Instant::now())
    }

    fn update_at(&mut self, jobs: &Jobs, now: Instant) -> bool {
        let mut changed = false;
        // A failed load whose retry is due, while a wish waits for it
        if self.wish.is_some() && !self.absent && self.decoder() {
            self.start_load(jobs, now);
        }
        if let Some(r) = self.load.as_mut().and_then(|p| p.poll()) {
            self.load = None;
            match r {
                Ok(Some(src)) => {
                    self.source = Some(Arc::new(src));
                    self.load_failed = None;
                    // The wish made while loading, now that the index is known
                    if let Some((s, ahead)) = self.wish.clone() {
                        self.want_at(jobs, s, &ahead, now);
                    }
                }
                Ok(None) => self.absent = true,
                Err(e) => {
                    let f = Failed::again(self.load_failed, now);
                    crate::log(&format!("thumbs: {e} (try {} of {TRIES})", f.tries));
                    self.absent = f.due.is_none();
                    self.load_failed = Some(f);
                }
            }
            changed = true;
        }
        if let Some((i, p)) = self.busy.as_mut() {
            let i = *i;
            if let Some(r) = p.poll() {
                self.busy = None;
                match r {
                    Ok(f) => {
                        let f = Arc::new(f);
                        self.frames.retain(|x| x.index != i);
                        self.frames.push_back(f.clone());
                        while self.frames.len() > CACHE_FRAMES {
                            self.frames.pop_front();
                        }
                        if let Some(w) = self.want {
                            let near = |x: usize| x.abs_diff(w);
                            if self.shown.as_ref().is_none_or(|s| near(i) < near(s.index)) {
                                self.shown = Some(f);
                                changed = true;
                            }
                        }
                    }
                    Err(e) => {
                        let f = Failed::again(self.failed.get(&i).copied(), now);
                        crate::log(&format!("thumbs: keyframe {i}: {e} (try {} of {TRIES})", f.tries));
                        self.failed.insert(i, f);
                    }
                }
            }
        }
        // The next fetch (also a failed keyframe whose retry is now due)
        self.kick(jobs, now);
        changed
    }

    fn cached(&mut self, i: usize) -> Option<Arc<Frame>> {
        let at = self.frames.iter().position(|f| f.index == i)?;
        let f = self.frames.remove(at)?;
        self.frames.push_back(f.clone());
        Some(f)
    }

    /// One fetch at a time: the wish first, then the ones ahead
    fn kick(&mut self, jobs: &Jobs, now: Instant) {
        if self.busy.is_some() {
            return;
        }
        let Some(src) = self.source.clone() else { return };
        let have = |i: usize| self.frames.iter().any(|f| f.index == i) || self.failed.get(&i).is_some_and(|f| f.waiting(now));
        let next = self.want.into_iter().chain(self.ahead.iter().copied()).find(|&i| !have(i));
        if let Some(i) = next {
            self.busy = Some((i, jobs.run(move |net| fetch(net, &src, i))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A preview whose decoder is there whatever the build has (the state machine's tests)
    fn with_decoder() -> Preview {
        Preview { test_decoder: Some(true), ..Preview::new() }
    }

    #[cfg(feature = "h264-source")]
    #[test]
    fn the_fixture_keyframe_decodes_to_its_picture() {
        use crate::fmp4::tests::{TESTSRC, split};
        let (init, frag) = split(TESTSRC);
        let cfg = fmp4::avc_config(init).unwrap();
        let (w, h, px) = decode(&fmp4::annex_b(&cfg, fmp4::first_sample(frag).unwrap())).unwrap();
        assert_eq!((w, h, px.len()), (160, 90, 160 * 90 * 4));
        // testsrc2: not one flat colour, opaque
        let first = &px[..3];
        assert!(px.chunks(4).any(|p| &p[..3] != first));
        assert!(px.chunks(4).all(|p| p[3] == 255));
        // Garbage is an error, not a crash
        assert!(decode(&[0, 0, 0, 1, 0x65, 1, 2, 3]).is_err());
        assert!(decode(&[]).is_err());
    }

    #[test]
    fn yuv_greys_and_primaries() {
        // 2x2, one chroma sample: black, white, mid grey; red
        let px = i420_to_rgba(&[16, 235, 126, 126], &[128], &[128], 2, 2, 2, 1);
        assert_eq!(&px[..4], &[0, 0, 0, 255]);
        assert_eq!(&px[4..8], &[255, 255, 255, 255]);
        assert_eq!(&px[8..11], &[128, 128, 128]);
        // BT.709 red: Y 63, Cb 102, Cr 240
        let red = i420_to_rgba(&[63], &[102], &[240], 1, 1, 1, 1);
        assert!(red[0] > 245 && red[1] < 10 && red[2] < 10, "{red:?}");
    }

    #[test]
    fn bmp_has_the_header_and_rows_padded() {
        let f = Frame { index: 0, start: 0.0, width: 3, height: 2, rgba: [10, 20, 30, 255].repeat(6) };
        let b = f.to_bmp();
        assert_eq!(&b[..2], b"BM");
        // 3 px x 3 bytes = 9, padded to 12 per row
        assert_eq!(b.len(), 54 + 12 * 2);
        assert_eq!(u32::from_le_bytes(b[2..6].try_into().unwrap()) as usize, b.len());
        assert_eq!(i32::from_le_bytes(b[22..26].try_into().unwrap()), -2);
        assert_eq!(&b[54..57], &[30, 20, 10]);
    }

    #[test]
    fn a_preview_without_a_title_is_absent_and_asks_nothing() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut p = with_decoder();
        assert_eq!(p.state(), State::Absent);
        p.want(&jobs, 10.0, &[20.0]);
        assert!(p.load.is_none() && p.frame().is_none());
        p.open("https://example.invalid/master.m3u8");
        assert_eq!(p.state(), State::Loading);
        p.want(&jobs, 10.0, &[20.0]);
        assert!(p.load.is_some());
        // The same title again keeps the load; another starts over
        p.open("https://example.invalid/master.m3u8");
        assert!(p.load.is_some());
        p.open("https://example.invalid/other.m3u8");
        assert!(p.load.is_none());
        p.close();
        assert_eq!(p.state(), State::Absent);
    }

    #[test]
    fn a_cached_wish_shows_at_once_and_nothing_is_fetched() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut p = with_decoder();
        let index = iframes::parse_index(include_str!("../tests/fixtures/iframes_clear.m3u8"), "https://x/i.m3u8").unwrap();
        let avc = AvcConfig { nal_len: 4, sps: vec![vec![0x67]], pps: vec![vec![0x68]] };
        p.master = Some("https://x/m.m3u8".into());
        p.source = Some(Arc::new(Source { index, avc, keys: Mutex::new(HashMap::new()) }));
        let frame = |i: usize| Arc::new(Frame { index: i, start: i as f64 * 10.0, width: 1, height: 1, rgba: vec![0; 4] });
        for i in 0..7 {
            p.frames.push_back(frame(i));
        }
        p.want(&jobs, 35.0, &[45.0, 55.0]);
        assert_eq!(p.state(), State::Ready);
        assert_eq!(p.want, Some(3));
        assert_eq!(p.ahead, vec![4, 5]);
        assert_eq!(p.frame().map(|f| f.index), Some(3));
        // Past the last keyframe: the last one, and nothing ahead of it twice
        p.want(&jobs, 500.0, &[510.0, 520.0]);
        assert_eq!((p.want, p.ahead.clone()), (Some(6), vec![]));
        // Everything wanted is cached: nothing to fetch
        assert!(p.busy.is_none());
        p.stop();
        assert!(p.frame().is_none() && p.want.is_none());
    }

    #[test]
    fn a_failed_load_does_not_turn_previews_off() {
        // No workers: every job is lost at once, like a network failure
        let jobs = Jobs::new(Net::new(), 0);
        let mut p = with_decoder();
        p.open("https://example.invalid/master.m3u8");
        p.want(&jobs, 10.0, &[]);
        p.update(&jobs);
        assert_eq!(p.state(), State::Loading, "a failure is tried again, not taken as no preview");
    }

    #[test]
    fn failed_loads_and_keyframes_are_tried_again_with_backoff() {
        let jobs = Jobs::new(Net::new(), 0);
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut p = with_decoder();
        p.open("https://example.invalid/master.m3u8");
        p.want_at(&jobs, 10.0, &[], t0);
        p.update_at(&jobs, t0);
        assert!(p.load.is_none() && p.state() == State::Loading);
        // Not before 2 s
        p.want_at(&jobs, 20.0, &[], t0 + s(1));
        p.update_at(&jobs, t0 + s(1));
        assert!(p.load.is_none());
        // Second try at 2 s (from the frame update, without a new wish), fails; the third after 5 more
        assert!(p.update_at(&jobs, t0 + s(2)));
        assert_eq!(p.state(), State::Loading);
        p.update_at(&jobs, t0 + s(6));
        assert!(p.load.is_none() && p.state() == State::Loading);
        p.update_at(&jobs, t0 + s(7));
        assert_eq!(p.state(), State::Absent, "given up after {TRIES} tries");
        p.want_at(&jobs, 30.0, &[], t0 + s(60));
        assert!(p.load.is_none());

        // A keyframe that failed is fetched again once due, and given up after the same tries
        let mut p = with_decoder();
        let index = iframes::parse_index(include_str!("../tests/fixtures/iframes_clear.m3u8"), "https://x/i.m3u8").unwrap();
        let avc = AvcConfig { nal_len: 4, sps: vec![vec![0x67]], pps: vec![vec![0x68]] };
        p.master = Some("https://x/m.m3u8".into());
        p.source = Some(Arc::new(Source { index, avc, keys: Mutex::new(HashMap::new()) }));
        p.want_at(&jobs, 35.0, &[], t0);
        assert_eq!(p.busy.as_ref().map(|b| b.0), Some(3));
        p.update_at(&jobs, t0);
        assert!(p.busy.is_none(), "failed, waiting");
        p.update_at(&jobs, t0 + s(1));
        assert!(p.busy.is_none());
        p.update_at(&jobs, t0 + s(2));
        assert_eq!(p.busy.as_ref().map(|b| b.0), Some(3), "tried again");
        p.update_at(&jobs, t0 + s(2));
        p.update_at(&jobs, t0 + s(7));
        assert_eq!(p.busy.as_ref().map(|b| b.0), Some(3), "third try");
        p.update_at(&jobs, t0 + s(7));
        p.update_at(&jobs, t0 + s(100));
        assert!(p.busy.is_none(), "given up");
        // Another title starts over
        p.open("https://x/other.m3u8");
        assert!(p.failed.is_empty() && p.load_failed.is_none());
    }

    #[test]
    fn without_a_decoder_a_title_is_absent_and_nothing_is_fetched() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut p = Preview { test_decoder: Some(false), ..Preview::new() };
        p.open("https://example.invalid/master.m3u8");
        assert_eq!(p.state(), State::Absent, "the card shows the time only");
        p.want(&jobs, 10.0, &[20.0]);
        assert!(p.load.is_none() && p.busy.is_none() && p.wish.is_none());
        assert!(!p.update(&jobs));
        assert!(p.frame().is_none());
        // Another title, closed and opened again: still without
        p.open("https://example.invalid/other.m3u8");
        p.close();
        p.open("https://example.invalid/master.m3u8");
        p.want(&jobs, 10.0, &[]);
        assert!(p.load.is_none() && p.state() == State::Absent);
        // A frame decoded before the decoder went away (Cisco's switched off) is not shown
        let index = iframes::parse_index(include_str!("../tests/fixtures/iframes_clear.m3u8"), "https://x/i.m3u8").unwrap();
        let avc = AvcConfig { nal_len: 4, sps: vec![vec![0x67]], pps: vec![vec![0x68]] };
        p.source = Some(Arc::new(Source { index, avc, keys: Mutex::new(HashMap::new()) }));
        p.shown = Some(Arc::new(Frame { index: 0, start: 0.0, width: 1, height: 1, rgba: vec![0; 4] }));
        assert!(p.frame().is_none() && p.state() == State::Absent);
    }

    #[test]
    fn without_a_decoder_the_scrub_still_commits_its_seek() {
        // The TV's and the desktop's scrub drive the shared Scrubber and the Preview side by side
        let jobs = Jobs::new(Net::new(), 0);
        let mut p = Preview { test_decoder: Some(false), ..Preview::new() };
        p.open("https://example.invalid/master.m3u8");
        let mut keys = crate::scrub::Scrubber::default();
        let target = keys.press(0, 1, 600.0, 3600.0, true);
        p.want(&jobs, target, &keys.ahead(AHEAD));
        let target = keys.press(100, 1, 600.0, 3600.0, true);
        p.want(&jobs, target, &keys.ahead(AHEAD));
        assert!(target > 600.0);
        assert_eq!(p.state(), State::Absent);
        let end = keys.commit().expect("a scrub that moved commits one seek");
        assert_eq!(end.at, target);
        p.stop();
        assert!(p.frame().is_none() && p.load.is_none());
    }

    #[test]
    fn whether_previews_show_follows_the_build_s_decoder() {
        let jobs = Jobs::new(Net::new(), 0);
        let mut p = Preview::new();
        p.open("https://example.invalid/master.m3u8");
        p.want(&jobs, 10.0, &[]);
        assert_eq!(p.load.is_some(), crate::h264::available());
        assert_eq!(p.state() == State::Loading, crate::h264::available());
    }
}
