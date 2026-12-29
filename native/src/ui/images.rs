//! Artwork: downloaded and decoded (WebP through the TV's libwebp, JPEG/PNG through `Img`: Rust decoders on SDL3, the TV's
//! SDL2_image on SDL2) on worker threads, made into textures on
//! the UI thread, kept in memory up to a byte cap (least recently drawn go first). Views ask for an image each
//! frame they draw it: get() gives the texture once it is there (with an opacity for a short fade-in), and queues
//! it otherwise; requests not asked for again within a moment (scrolled away) are dropped from the queue.

use crate::net::Net;
use crate::sdl::{self, Img, Sdl, WebP};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io::Read;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const WORKERS: usize = 3;
const FADE: Duration = Duration::from_millis(250);
/// A queued image no drawn frame asked for within this long is dropped from the queue
const STALE: Duration = Duration::from_millis(1500);
/// A failed image is asked for again after this long
const RETRY: Duration = Duration::from_secs(30);
const MAX_DOWNLOAD: u64 = 8 * 1024 * 1024;

enum State {
    Queued,
    Ready { tex: *mut c_void, bytes: usize, at: Instant },
    Failed(Instant),
}

struct Entry {
    state: State,
    /// The drawn frame it was last drawn in (eviction) and when it was last asked for (queue pruning)
    used: u64,
    wanted: Instant,
}

#[derive(Default)]
struct Queue {
    urls: Mutex<VecDeque<String>>,
    ready: Condvar,
}

struct Surface(usize);

pub struct Images {
    sdl: Arc<Sdl>,
    ren: *mut c_void,
    entries: HashMap<String, Entry>,
    queue: Arc<Queue>,
    done: Receiver<(String, Result<Surface, String>)>,
    bytes: usize,
    cap: usize,
    /// Frames drawn, and when the last one was: the loop sleeps between frames, so age is counted in frames
    frame: u64,
    drew_at: Instant,
    /// Images decoded so far (for the log)
    pub loaded: usize,
}

impl Images {
    pub fn new(sdl: Arc<Sdl>, img: Arc<Img>, ren: *mut c_void, net: Net, cap_bytes: usize) -> Images {
        // WebP artwork if the TV's libwebp loads (it does on webOS 5: its browser uses it); the catalogue then asks
        // DR for WebP
        let webp = match WebP::load("libwebp.so.7").or_else(|_| WebP::load("libwebp.so.6")).or_else(|_| WebP::load("libwebp.so")) {
            Ok(w) => Some(Arc::new(w)),
            Err(e) => {
                crate::log(&format!("no libwebp, artwork as JPEG: {e}"));
                None
            }
        };
        crate::api::catalog::set_webp(webp.is_some());
        let queue = Arc::new(Queue::default());
        let (tx, done) = mpsc::channel();
        for i in 0..WORKERS {
            let (queue, tx, net, sdl, img, webp) = (queue.clone(), tx.clone(), net.clone(), sdl.clone(), img.clone(), webp.clone());
            std::thread::Builder::new().name(format!("img{i}")).spawn(move || worker(queue, tx, net, sdl, img, webp)).expect("image thread");
        }
        Images { sdl, ren, entries: HashMap::new(), queue, done, bytes: 0, cap: cap_bytes, frame: 0, drew_at: Instant::now(), loaded: 0 }
    }

    fn ask(&mut self, url: &str, first: bool) -> Option<&Entry> {
        if url.is_empty() {
            return None;
        }
        let now = Instant::now();
        let frame = self.frame;
        let requeue = match self.entries.get_mut(url) {
            Some(e) => {
                e.wanted = now;
                if first {
                    e.used = frame;
                }
                matches!(e.state, State::Failed(at) if at.elapsed() > RETRY)
            }
            None => true,
        };
        if requeue {
            self.entries.insert(url.to_string(), Entry { state: State::Queued, used: frame, wanted: now });
            let mut q = self.queue.urls.lock().unwrap();
            if first { q.push_front(url.to_string()) } else { q.push_back(url.to_string()) }
            self.queue.ready.notify_one();
        }
        self.entries.get(url)
    }

    /// The image at url for drawing now, with its opacity (fading in); None while it loads (it is queued first)
    pub fn get(&mut self, url: &str) -> Option<(*mut c_void, f32)> {
        match self.ask(url, true)?.state {
            State::Ready { tex, at, .. } => Some((tex, (at.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.0))),
            _ => None,
        }
    }

    /// Fetch ahead (after the images asked for with get)
    pub fn prefetch(&mut self, url: &str) {
        self.ask(url, false);
    }

    /// At the start of drawing a frame (before the views ask for their images)
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.drew_at = Instant::now();
    }

    /// Each turn of the loop: arrived images become textures, requests not asked for in the last frames go,
    /// memory is kept under the cap. True while something arrived or fades in (draw again)
    pub fn pump(&mut self) -> bool {
        let mut busy = false;
        while let Ok((url, res)) = self.done.try_recv() {
            busy = true;
            let Some(e) = self.entries.get_mut(&url) else {
                if let Ok(s) = res {
                    // SAFETY: the worker handed this surface over through the channel; nothing else holds it, so it is freed once
                    unsafe { (self.sdl.free_surface)(s.0 as *mut c_void) };
                }
                continue;
            };
            e.state = match res {
                // SAFETY: the worker handed the surface over through the channel, so it is ours alone: freed once, after the
                // texture has its pixels. tex is checked for null before it is used, and w and h are locals
                Ok(s) => unsafe {
                    let surf = s.0 as *mut c_void;
                    let tex = (self.sdl.create_texture_from_surface)(self.ren, surf);
                    (self.sdl.free_surface)(surf);
                    if tex.is_null() {
                        State::Failed(Instant::now())
                    } else {
                        let (mut w, mut h) = (0, 0);
                        (self.sdl.query_texture)(tex, std::ptr::null_mut(), std::ptr::null_mut(), &mut w, &mut h);
                        (self.sdl.set_texture_blend_mode)(tex, sdl::BLENDMODE_BLEND);
                        let bytes = (w * h * 4) as usize;
                        self.bytes += bytes;
                        self.loaded += 1;
                        State::Ready { tex, bytes, at: Instant::now() }
                    }
                },
                Err(err) => {
                    crate::log(&format!("image: {err}"));
                    State::Failed(Instant::now())
                }
            };
        }
        // Requests scrolled away before they started (not asked for by the frames drawn lately)
        {
            let (entries, drew_at) = (&mut self.entries, self.drew_at);
            let mut q = self.queue.urls.lock().unwrap();
            q.retain(|u| {
                let keep = entries.get(u).is_some_and(|e| e.wanted + STALE >= drew_at);
                if !keep {
                    entries.remove(u);
                }
                keep
            });
        }
        if self.bytes > self.cap {
            let mut ready: Vec<(u64, String)> = self
                .entries
                .iter()
                .filter(|(_, e)| matches!(e.state, State::Ready { .. }) && e.used < self.frame)
                .map(|(u, e)| (e.used, u.clone()))
                .collect();
            ready.sort();
            for (_, url) in ready {
                if self.bytes <= self.cap * 9 / 10 {
                    break;
                }
                if let Some(Entry { state: State::Ready { tex, bytes, .. }, .. }) = self.entries.remove(&url) {
                    // SAFETY: the entry that owned the texture was just removed, so it is destroyed once and `get` cannot give it out again
                    unsafe { (self.sdl.destroy_texture)(tex) };
                    self.bytes -= bytes;
                }
            }
        }
        let frame = self.frame;
        busy || self.entries.values().any(|e| e.used == frame && matches!(e.state, State::Ready { at, .. } if at.elapsed() < FADE))
    }

    /// The frame number being drawn (the last one drawn, between frames)
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// `unhideApp`'s counterpart `hideApp` (main.ts `releaseImages`): behind a full-screen player the pictures not drawn
    /// in frame `keep` or later are let go (those in sight on the screen Back returns to stay, so it shows at once);
    /// the others come back as the screens ask for them. Returns the bytes freed.
    pub fn release_before(&mut self, keep: u64) -> usize {
        let gone: Vec<String> = self.entries.iter().filter(|(_, e)| matches!(e.state, State::Ready { .. }) && e.used < keep).map(|(u, _)| u.clone()).collect();
        let before = self.bytes;
        for url in gone {
            if let Some(Entry { state: State::Ready { tex, bytes, .. }, .. }) = self.entries.remove(&url) {
                // SAFETY: the entry that owned the texture was just removed, so it is destroyed once and `get` cannot give it out again
                unsafe { (self.sdl.destroy_texture)(tex) };
                self.bytes -= bytes;
            }
        }
        before - self.bytes
    }

    /// Texture memory in use (for the log)
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Download and decode one image at a time; most wanted first
fn worker(queue: Arc<Queue>, tx: Sender<(String, Result<Surface, String>)>, net: Net, sdl: Arc<Sdl>, img: Arc<Img>, webp: Option<Arc<WebP>>) {
    loop {
        let url = {
            let mut q = queue.urls.lock().unwrap();
            loop {
                if let Some(u) = q.pop_front() {
                    break u;
                }
                q = queue.ready.wait(q).unwrap();
            }
        };
        let res = fetch(&net, &url).and_then(|data| match &webp {
            Some(w) if sdl::is_webp(&data) => decode_webp(&sdl, w, &data),
            _ => decode(&sdl, &img, &data),
        });
        if tx.send((url, res)).is_err() {
            return;
        }
        crate::jobs::wake();
    }
}

fn fetch(net: &Net, url: &str) -> Result<Vec<u8>, String> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read(path).map_err(|e| format!("{path}: {e}"));
    }
    let mut data = Vec::new();
    net.reader(url)?.take(MAX_DOWNLOAD).read_to_end(&mut data).map_err(|e| format!("{url}: {e}"))?;
    Ok(data)
}

/// WebP into a new RGBA surface, decoded straight into its pixels (no copy)
fn decode_webp(sdl: &Sdl, webp: &WebP, data: &[u8]) -> Result<Surface, String> {
    // SAFETY: get_info and decode_rgba_into read data within its length. surf is checked for null and ours alone; its pixels are h
    // rows of pitch bytes, the size given to libwebp, which writes no further. It is freed only on the failure path
    unsafe {
        let (mut w, mut h) = (0, 0);
        if (webp.get_info)(data.as_ptr(), data.len(), &mut w, &mut h) == 0 || w <= 0 || h <= 0 || w > 8192 || h > 8192 {
            return Err("WebPGetInfo: not a WebP image".into());
        }
        let surf = (sdl.create_rgb_surface_with_format)(0, w, h, 32, sdl::PIXELFORMAT_RGBA32);
        if surf.is_null() {
            return Err(format!("SDL_CreateRGBSurfaceWithFormat {w}x{h}: {}", sdl.error()));
        }
        let (pitch, pixels) = sdl.surface_pixels(surf);
        let size = pitch as usize * h as usize;
        if (webp.decode_rgba_into)(data.as_ptr(), data.len(), pixels as *mut u8, size, pitch).is_null() {
            (sdl.free_surface)(surf);
            return Err("WebPDecodeRGBAInto failed".into());
        }
        Ok(Surface(surf as usize))
    }
}

fn decode(sdl: &Sdl, img: &Img, data: &[u8]) -> Result<Surface, String> {
    // SAFETY: data outlives the stream over it: load_rw reads it all and closes the stream (free = 1) before returning. rw is
    // checked for null
    unsafe {
        let rw = (sdl.rw_from_const_mem)(data.as_ptr() as *const c_void, data.len() as i32);
        if rw.is_null() {
            return Err(format!("SDL_RWFromConstMem: {}", sdl.error()));
        }
        let surf = (img.load_rw)(rw, 1);
        if surf.is_null() {
            return Err(format!("IMG_Load_RW: {}", sdl.error()));
        }
        Ok(Surface(surf as usize))
    }
}
