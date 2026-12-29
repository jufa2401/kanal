//! The SDL layer the UI draws through: one set of tables (`Sdl`, `Ttf`, `Img`) in SDL2's shape, filled by one of two
//! backends at start (`start`):
//!
//! - SDL3 (default build, feature `sdl3`): webosbrew's SDL3 for webOS linked in statically (`sdl3.rs`), text drawn by
//!   fontdue on LG's fonts (`text.rs`), JPEG/PNG decoded in Rust (`decode.rs`). Its fields are shims with SDL2's
//!   signatures over the SDL3 calls, so `ui/gfx.rs`, `ui/images.rs` and `app.rs` don't know which one they run on.
//!   What SDL3 adds (GPU geometry, float coordinates) is behind `Sdl::geometry`/`fill_f`/`copy_f`.
//! - SDL2 (the fallback, and the only one in a `--no-default-features --features sdl2` rollback build): the TV's own
//!   SDL2 2.0.10 with LG's Wayland backend, SDL2_ttf and SDL2_image, dlopened (`sdl2.rs`). If SDL3 cannot start
//!   (init, window or renderer fail), `start` logs why and starts this one instead; its drawing is the 0.9 app's.
//!
//! Both: WebP artwork through the TV's libwebp (`WebP`), the remote's keys as LG's SDL2 scancodes (`misc/sdlkeys.rs`,
//! SDL3's own key numbers translated by `events3.rs`).

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "sdl3")]
mod decode;
mod events3;
mod sdl2;
#[cfg(feature = "sdl3")]
mod sdl3;
#[cfg(feature = "sdl3")]
mod text;

pub const INIT_VIDEO: u32 = 0x20;
pub const INIT_EVENTS: u32 = 0x4000;
pub const WINDOW_FULLSCREEN: u32 = 0x1;
pub const RENDERER_ACCELERATED: u32 = 0x2;
pub const RENDERER_PRESENTVSYNC: u32 = 0x4;
pub const QUIT: u32 = 0x100;
pub const KEYDOWN: u32 = 0x300;
pub const KEYUP: u32 = 0x301;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// The TV's SDL2 2.0.10 (dlopened)
    Sdl2,
    /// webosbrew's SDL3 (linked in)
    Sdl3,
}

/// The backend the events come from (set by `start`; the event accessors read it)
static SDL3_ACTIVE: AtomicBool = AtomicBool::new(false);

fn active() -> Backend {
    if SDL3_ACTIVE.load(Ordering::Relaxed) { Backend::Sdl3 } else { Backend::Sdl2 }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// SDL_Rect (the same in SDL2 and SDL3)
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Rect {
    pub x: c_int,
    pub y: c_int,
    pub w: c_int,
    pub h: c_int,
}

/// SDL_FRect: a rectangle at sub-pixel positions (smooth motion)
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct FRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl From<Rect> for FRect {
    fn from(r: Rect) -> FRect {
        FRect { x: r.x as f32, y: r.y as f32, w: r.w as f32, h: r.h as f32 }
    }
}

impl FRect {
    /// To whole pixels
    pub fn round(&self) -> Rect {
        Rect { x: self.x.round() as c_int, y: self.y.round() as c_int, w: self.w.round() as c_int, h: self.h.round() as c_int }
    }
}

/// SDL3's SDL_Vertex: position, colour (0..1 floats), texture coordinate
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
    pub uv: [f32; 2],
}

/// SDL_Event: SDL3's 128 bytes (SDL2 writes the first 56), read as the active backend lays it out
#[repr(C, align(8))]
pub struct Event(pub [u8; 128]);

impl Default for Event {
    fn default() -> Event {
        Event([0; 128])
    }
}

impl Event {
    pub fn kind(&self) -> u32 {
        match active() {
            Backend::Sdl3 => events3::kind(&self.0),
            Backend::Sdl2 => sdl2::kind(&self.0),
        }
    }
    /// The key's scancode as LG's SDL2 numbers it (CX: Up 82, Down 81, Left 80, Right 79, OK 40, Red 486, ...)
    pub fn scancode(&self) -> i32 {
        match active() {
            Backend::Sdl3 => events3::scancode(&self.0),
            Backend::Sdl2 => sdl2::scancode(&self.0),
        }
    }
    pub fn keycode(&self) -> i32 {
        match active() {
            Backend::Sdl3 => events3::keycode(&self.0),
            Backend::Sdl2 => sdl2::keycode(&self.0),
        }
    }
    pub fn repeat(&self) -> bool {
        match active() {
            Backend::Sdl3 => events3::repeat(&self.0),
            Backend::Sdl2 => sdl2::repeat(&self.0),
        }
    }
    /// SDL2's window sub-event of an SDL_WINDOWEVENT (0 for others)
    pub fn window_event(&self) -> u8 {
        match active() {
            Backend::Sdl3 => events3::window_event(&self.0),
            Backend::Sdl2 => sdl2::window_event(&self.0),
        }
    }
}

/// SDL in SDL2's shape (field names and signatures of SDL2's functions)
pub struct Sdl {
    pub backend: Backend,
    _lib: Option<Library>,
    pub init: unsafe extern "C" fn(u32) -> c_int,
    pub quit: unsafe extern "C" fn(),
    pub get_error: unsafe extern "C" fn() -> *const c_char,
    pub set_hint: unsafe extern "C" fn(*const c_char, *const c_char) -> c_int,
    pub create_window: unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> *mut c_void,
    pub destroy_window: unsafe extern "C" fn(*mut c_void),
    pub create_renderer: unsafe extern "C" fn(*mut c_void, c_int, u32) -> *mut c_void,
    pub destroy_renderer: unsafe extern "C" fn(*mut c_void),
    pub set_draw_color: unsafe extern "C" fn(*mut c_void, u8, u8, u8, u8) -> c_int,
    pub set_draw_blend_mode: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub clear: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub set_clip_rect: unsafe extern "C" fn(*mut c_void, *const Rect) -> c_int,
    pub fill_rect: unsafe extern "C" fn(*mut c_void, *const Rect) -> c_int,
    pub copy: unsafe extern "C" fn(*mut c_void, *mut c_void, *const Rect, *const Rect) -> c_int,
    pub present: unsafe extern "C" fn(*mut c_void),
    pub create_texture_from_surface: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
    pub query_texture: unsafe extern "C" fn(*mut c_void, *mut u32, *mut c_int, *mut c_int, *mut c_int) -> c_int,
    pub destroy_texture: unsafe extern "C" fn(*mut c_void),
    pub free_surface: unsafe extern "C" fn(*mut c_void),
    pub poll_event: unsafe extern "C" fn(*mut Event) -> c_int,
    pub wait_event_timeout: unsafe extern "C" fn(*mut Event, c_int) -> c_int,
    pub create_texture: unsafe extern "C" fn(*mut c_void, u32, c_int, c_int, c_int) -> *mut c_void,
    pub update_texture: unsafe extern "C" fn(*mut c_void, *const Rect, *const c_void, c_int) -> c_int,
    pub set_texture_blend_mode: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub set_texture_alpha_mod: unsafe extern "C" fn(*mut c_void, u8) -> c_int,
    pub set_texture_color_mod: unsafe extern "C" fn(*mut c_void, u8, u8, u8) -> c_int,
    pub rw_from_const_mem: unsafe extern "C" fn(*const c_void, c_int) -> *mut c_void,
    pub create_rgb_surface_with_format: unsafe extern "C" fn(u32, c_int, c_int, c_int, u32) -> *mut c_void,
    /// A video window the media server draws into, under this app's (transparent) surface
    pub create_exported_window: unsafe extern "C" fn(c_int) -> *const c_char,
    pub set_exported_window: unsafe extern "C" fn(*const c_char, *const Rect, *const Rect) -> c_int,
}

/// SDL2_ttf's calls (SDL3: `text.rs`)
pub struct Ttf {
    _lib: Option<Library>,
    pub init: unsafe extern "C" fn() -> c_int,
    pub open_font: unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void,
    pub render_utf8_blended: unsafe extern "C" fn(*mut c_void, *const c_char, Color) -> *mut c_void,
    pub font_height: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub size_utf8: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_int, *mut c_int) -> c_int,
}

/// SDL2_image's calls: JPEG and PNG into an SDL_Surface off the UI thread (ui/images.rs). The TV's SDL2_image
/// (2.0.1) is built without WebP; WebP goes through the TV's libwebp (`WebP`). SDL3: `decode.rs`
pub struct Img {
    _lib: Option<Library>,
    pub init: unsafe extern "C" fn(c_int) -> c_int,
    pub load_rw: unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void,
}

/// A symbol of a dlopened library as the function type of the field it fills
fn sym<T: Copy>(lib: &Library, path: &str, name: &[u8]) -> Result<T, String> {
    // SAFETY: T is the function type of the field being filled, declared there as in the library's C header; the caller keeps lib
    // beside the pointer, so it stays loaded
    unsafe { lib.get::<T>(name).map(|s| *s).map_err(|e| format!("{path}: {e}")) }
}

fn open_lib(path: &str) -> Result<Library, String> {
    // SAFETY: only the TV's own system libraries (SDL2, its ttf and image, libwebp) are opened, whose initialisers are safe to run
    unsafe { Library::new(path).map_err(|e| format!("{path}: {e}")) }
}

/// The TV's libwebp (libwebp.so.7, the one its browser uses): WebP artwork decoded straight into a surface's pixels
pub struct WebP {
    _lib: Library,
    pub get_info: unsafe extern "C" fn(*const u8, usize, *mut c_int, *mut c_int) -> c_int,
    pub decode_rgba_into: unsafe extern "C" fn(*const u8, usize, *mut u8, usize, c_int) -> *mut u8,
}

impl WebP {
    pub fn load(path: &str) -> Result<WebP, String> {
        let lib = open_lib(path)?;
        Ok(WebP { get_info: sym(&lib, path, b"WebPGetInfo\0")?, decode_rgba_into: sym(&lib, path, b"WebPDecodeRGBAInto\0")?, _lib: lib })
    }
}

/// A WebP file: "RIFF" <size> "WEBP"
pub fn is_webp(data: &[u8]) -> bool {
    data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP"
}

pub const IMG_INIT_JPG: c_int = 1;
pub const IMG_INIT_PNG: c_int = 2;
/// SDL_PIXELFORMAT_ABGR8888 (SDL2 and SDL3): bytes R, G, B, A in memory on little-endian ARM
pub const PIXELFORMAT_RGBA32: u32 = 0x1676_2004;
pub const TEXTUREACCESS_STATIC: c_int = 0;
pub const BLENDMODE_NONE: c_int = 0;
pub const BLENDMODE_BLEND: c_int = 1;

impl Sdl {
    pub fn error(&self) -> String {
        // SAFETY: SDL_GetError never returns null, and its string is copied before another SDL call can change it
        unsafe { CStr::from_ptr((self.get_error)()).to_string_lossy().into_owned() }
    }

    pub fn hint(&self, name: &str, value: &str) {
        let (n, v) = (CString::new(name).unwrap(), CString::new(value).unwrap());
        // SAFETY: n and v are NUL-terminated and outlive the call; SDL copies them
        unsafe {
            (self.set_hint)(n.as_ptr(), v.as_ptr());
        }
    }

    /// Whether `geometry` draws (SDL3); LG's SDL 2.0.10 has no SDL_RenderGeometry (2.0.18)
    pub fn has_geometry(&self) -> bool {
        self.backend == Backend::Sdl3
    }

    /// Triangles with per-vertex colour (textured when tex is not null), blended; false where there is no geometry
    pub fn geometry(&self, ren: *mut c_void, tex: *mut c_void, verts: &[Vertex], idx: &[c_int]) -> bool {
        #[cfg(feature = "sdl3")]
        if self.backend == Backend::Sdl3 {
            return sdl3::geometry(ren, tex, verts, idx);
        }
        let _ = (ren, tex, verts, idx);
        false
    }

    /// A texture into a rectangle at sub-pixel coordinates (SDL2: rounded)
    pub fn copy_f(&self, ren: *mut c_void, tex: *mut c_void, src: Option<&Rect>, dst: &FRect) {
        #[cfg(feature = "sdl3")]
        if self.backend == Backend::Sdl3 {
            return sdl3::copy_f(ren, tex, src, dst);
        }
        let d = dst.round();
        // SAFETY: ren and tex are the caller's live renderer and texture; src is null or a reference, and d outlives the call
        unsafe { (self.copy)(ren, tex, src.map_or(std::ptr::null(), |r| r as *const Rect), &d) };
    }

    /// A surface's row pitch and pixels (the surface structs differ between SDL2 and SDL3)
    pub fn surface_pixels(&self, surf: *mut c_void) -> (c_int, *mut c_void) {
        #[cfg(feature = "sdl3")]
        if self.backend == Backend::Sdl3 {
            return sdl3::surface_pixels(surf);
        }
        sdl2::surface_pixels(surf)
    }

    /// What is on screen to a PNG file (the development preview; SDL3 only)
    pub fn save_png(&self, ren: *mut c_void, path: &str) -> Result<(), String> {
        #[cfg(feature = "sdl3")]
        if self.backend == Backend::Sdl3 {
            return sdl3::save_png(ren, path);
        }
        let _ = (ren, path);
        Err("screenshots need the SDL3 backend".into())
    }
}

/// A line of text drawn once into a texture
pub struct Text {
    pub tex: *mut c_void,
    pub w: c_int,
    pub h: c_int,
}

impl Text {
    pub fn new(sdl: &Sdl, ttf: &Ttf, ren: *mut c_void, font: *mut c_void, s: &str, color: Color) -> Option<Text> {
        let c = CString::new(s).ok()?;
        // SAFETY: ren and font are the caller's live renderer and font, and c outlives the call that reads it. surf and tex are
        // checked for null, surf is freed once after the texture has its pixels, and w and h are locals
        unsafe {
            let surf = (ttf.render_utf8_blended)(font, c.as_ptr(), color);
            if surf.is_null() {
                return None;
            }
            let tex = (sdl.create_texture_from_surface)(ren, surf);
            (sdl.free_surface)(surf);
            if tex.is_null() {
                return None;
            }
            let (mut w, mut h) = (0, 0);
            (sdl.query_texture)(tex, std::ptr::null_mut(), std::ptr::null_mut(), &mut w, &mut h);
            Some(Text { tex, w, h })
        }
    }
}

/// SDL with a full-screen window and a renderer: what `app.rs` draws with
pub struct Started {
    pub sdl: Arc<Sdl>,
    pub ttf: Ttf,
    pub img: Arc<Img>,
    pub win: *mut c_void,
    pub ren: *mut c_void,
}

/// SDL3 if it starts (the default build), otherwise the TV's SDL2; every failure is in the log
pub fn start(w: c_int, h: c_int) -> Result<Started, String> {
    #[cfg(feature = "sdl3")]
    {
        let (sdl, ttf, img) = sdl3::tables();
        match open(sdl, ttf, img, w, h) {
            Ok(s) => return Ok(s),
            Err(e) => crate::log(&format!("sdl: SDL3 did not start ({e}); falling back to the TV's SDL2")),
        }
    }
    let (sdl, ttf, img) = sdl2::load()?;
    open(sdl, ttf, img, w, h)
}

fn open(sdl: Sdl, ttf: Ttf, img: Img, w: c_int, h: c_int) -> Result<Started, String> {
    SDL3_ACTIVE.store(sdl.backend == Backend::Sdl3, Ordering::Relaxed);
    let name = match sdl.backend {
        Backend::Sdl3 => "SDL3 (linked in: webosbrew SDL-webOS 3.4.16-webos.6)",
        Backend::Sdl2 => "SDL2 (the TV's, dlopened)",
    };
    crate::log(&format!("sdl: starting {name}"));
    // The app takes the remote's Back itself (otherwise webOS closes the app on Back)
    sdl.hint("SDL_WEBOS_ACCESS_POLICY_KEYS_BACK", "true");
    sdl.hint("SDL_WEBOS_CURSOR_SLEEP_TIME", "1000");
    // SDL2: linear filtering, so scaled artwork (the focus lift) stays smooth (SDL3 textures are linear already)
    sdl.hint("SDL_RENDER_SCALE_QUALITY", "1");
    // SAFETY: the calls run in the order SDL asks (init first, quit last, on this thread); win and ren are checked for null before
    // use, title outlives the call that reads it, and nothing is used after the quit of a failed start
    unsafe {
        if (sdl.init)(INIT_VIDEO | INIT_EVENTS) != 0 {
            let e = format!("SDL_Init: {}", sdl.error());
            (sdl.quit)();
            return Err(e);
        }
        if (ttf.init)() != 0 {
            (sdl.quit)();
            return Err("TTF_Init failed".into());
        }
        let got = (img.init)(IMG_INIT_JPG | IMG_INIT_PNG);
        crate::log(&format!("IMG_Init: {got:#x}"));
        let title = CString::new("Kanal").unwrap();
        let win = (sdl.create_window)(title.as_ptr(), 0, 0, w, h, WINDOW_FULLSCREEN);
        if win.is_null() {
            let e = format!("SDL_CreateWindow: {}", sdl.error());
            (sdl.quit)();
            return Err(e);
        }
        let ren = (sdl.create_renderer)(win, -1, RENDERER_ACCELERATED | RENDERER_PRESENTVSYNC);
        if ren.is_null() {
            let e = format!("SDL_CreateRenderer: {}", sdl.error());
            (sdl.destroy_window)(win);
            (sdl.quit)();
            return Err(e);
        }
        crate::log(&format!("sdl: {name} up"));
        Ok(Started { sdl: Arc::new(sdl), ttf, img: Arc::new(img), win, ren })
    }
}

/// `--probe`: whether SDL3 is in this build and whether the SDL2 fallback's libraries load (no window)
pub fn probe() -> String {
    let sdl3 = if cfg!(feature = "sdl3") { "SDL3 linked in" } else { "no SDL3 (sdl2-only build)" };
    match sdl2::load() {
        Ok(_) => format!("probe ok: {sdl3}; fallback SDL2, SDL2_ttf, SDL2_image load"),
        Err(e) => format!("probe: {sdl3}; fallback SDL2 failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webp_magic() {
        assert!(is_webp(b"RIFF\x10\0\0\0WEBPVP8 "));
        assert!(!is_webp(b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01"));
        assert!(!is_webp(b"RIFF"));
    }

    #[test]
    fn vertex_is_sdl3s_layout() {
        // SDL_FPoint position, SDL_FColor color, SDL_FPoint tex_coord
        assert_eq!(std::mem::size_of::<Vertex>(), 32);
        assert_eq!(std::mem::offset_of!(Vertex, color), 8);
        assert_eq!(std::mem::offset_of!(Vertex, uv), 24);
        assert_eq!(std::mem::size_of::<FRect>(), 16);
        assert_eq!(std::mem::size_of::<Event>(), 128);
    }

    #[test]
    fn frects_round_to_whole_pixels() {
        let f = FRect::from(Rect { x: 3, y: -4, w: 10, h: 20 });
        assert_eq!(f.round(), Rect { x: 3, y: -4, w: 10, h: 20 });
        assert_eq!(FRect { x: 1.4, y: 1.6, w: 9.5, h: 0.2 }.round(), Rect { x: 1, y: 2, w: 10, h: 0 });
    }
}
