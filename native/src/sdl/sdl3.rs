//! The SDL3 backend: webosbrew's SDL3 for webOS (3.4.16-webos.6), linked in statically (`build.rs`), behind the
//! SDL2-shaped tables the UI was written against. Each field is a shim with SDL2's signature over the SDL3 call
//! (ints for SDL3's floats and bools, SDL2's names), so `ui/gfx.rs`, `ui/images.rs` and `app.rs` run unchanged; the
//! table's `load` ignores the SDL2 library path. SDL2_ttf becomes `text.rs` (fontdue on LG's fonts) and SDL2_image
//! `decode.rs`; the TV's libwebp is loaded as before. What SDL2 2.0.10 couldn't do is here as methods:
//! `geometry` (SDL_RenderGeometry: antialiased rounded shapes, vertex-colour gradients), `fill_f`/`copy_f` (float
//! coordinates). On a development host the same code links the system's SDL3 and the webOS calls are stubs.

use super::text::{Face, Fonts};
use super::{Backend, Color, Event, FRect, Img, Rect, Sdl, Ttf, Vertex};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Mutex;

unsafe extern "C" {
    fn SDL_Init(flags: u32) -> bool;
    fn SDL_Quit();
    fn SDL_GetError() -> *const c_char;
    fn SDL_SetError(fmt: *const c_char, ...) -> bool;
    fn SDL_SetHint(name: *const c_char, value: *const c_char) -> bool;
    fn SDL_GL_SetAttribute(attr: c_int, value: c_int) -> bool;
    fn SDL_CreateWindow(title: *const c_char, w: c_int, h: c_int, flags: u64) -> *mut c_void;
    fn SDL_DestroyWindow(w: *mut c_void);
    fn SDL_CreateRenderer(w: *mut c_void, name: *const c_char) -> *mut c_void;
    fn SDL_DestroyRenderer(r: *mut c_void);
    fn SDL_GetRendererName(r: *mut c_void) -> *const c_char;
    fn SDL_SetRenderVSync(r: *mut c_void, vsync: c_int) -> bool;
    fn SDL_GetRenderOutputSize(r: *mut c_void, w: *mut c_int, h: *mut c_int) -> bool;
    fn SDL_SetRenderLogicalPresentation(r: *mut c_void, w: c_int, h: c_int, mode: c_int) -> bool;
    fn SDL_SetRenderDrawColor(r: *mut c_void, red: u8, g: u8, b: u8, a: u8) -> bool;
    fn SDL_SetRenderDrawBlendMode(r: *mut c_void, mode: u32) -> bool;
    fn SDL_RenderClear(r: *mut c_void) -> bool;
    fn SDL_SetRenderClipRect(r: *mut c_void, rect: *const Rect) -> bool;
    fn SDL_RenderFillRect(r: *mut c_void, rect: *const FRect) -> bool;
    fn SDL_RenderTexture(r: *mut c_void, t: *mut c_void, src: *const FRect, dst: *const FRect) -> bool;
    fn SDL_RenderGeometry(r: *mut c_void, t: *mut c_void, v: *const Vertex, nv: c_int, idx: *const c_int, ni: c_int) -> bool;
    fn SDL_RenderPresent(r: *mut c_void) -> bool;
    fn SDL_CreateTextureFromSurface(r: *mut c_void, s: *mut c_void) -> *mut c_void;
    fn SDL_GetTextureSize(t: *mut c_void, w: *mut f32, h: *mut f32) -> bool;
    fn SDL_DestroyTexture(t: *mut c_void);
    fn SDL_CreateSurface(w: c_int, h: c_int, format: u32) -> *mut c_void;
    fn SDL_DestroySurface(s: *mut c_void);
    fn SDL_PollEvent(e: *mut Event) -> bool;
    fn SDL_WaitEventTimeout(e: *mut Event, ms: i32) -> bool;
    fn SDL_CreateTexture(r: *mut c_void, format: u32, access: c_int, w: c_int, h: c_int) -> *mut c_void;
    fn SDL_UpdateTexture(t: *mut c_void, rect: *const Rect, px: *const c_void, pitch: c_int) -> bool;
    fn SDL_SetTextureBlendMode(t: *mut c_void, mode: u32) -> bool;
    fn SDL_SetTextureAlphaMod(t: *mut c_void, a: u8) -> bool;
    fn SDL_SetTextureColorMod(t: *mut c_void, r: u8, g: u8, b: u8) -> bool;
    fn SDL_IOFromConstMem(mem: *const c_void, size: usize) -> *mut c_void;
    fn SDL_GetIOSize(io: *mut c_void) -> i64;
    fn SDL_ReadIO(io: *mut c_void, buf: *mut c_void, size: usize) -> usize;
    fn SDL_CloseIO(io: *mut c_void) -> bool;
    fn SDL_RenderReadPixels(r: *mut c_void, rect: *const Rect) -> *mut c_void;
    fn SDL_SavePNG(s: *mut c_void, file: *const c_char) -> bool;
}

#[cfg(all(target_os = "linux", target_arch = "arm"))]
mod webos {
    use super::Rect;
    use std::ffi::{c_char, c_int};
    unsafe extern "C" {
        pub fn SDL_webOSCreateExportedWindow(kind: c_int) -> *const c_char;
        pub fn SDL_webOSSetExportedWindow(id: *const c_char, src: *mut Rect, dst: *mut Rect) -> bool;
        pub fn SDL_webOSGetPanelResolution(w: *mut c_int, h: *mut c_int) -> bool;
        pub fn SDL_webOSGetRefreshRate(rate: *mut c_int) -> bool;
    }
}

/// A development host has no webOS compositor: the webOS calls fail the way SDL-webOS does off webOS
#[cfg(not(all(target_os = "linux", target_arch = "arm")))]
#[allow(non_snake_case)]
mod webos {
    use super::Rect;
    use std::ffi::{c_char, c_int};
    pub unsafe fn SDL_webOSCreateExportedWindow(_kind: c_int) -> *const c_char {
        // SAFETY: the message is a literal without format directives, so no variadic argument is read
        unsafe { super::SDL_SetError(c"no exported windows off webOS".as_ptr()) };
        std::ptr::null()
    }
    pub unsafe fn SDL_webOSSetExportedWindow(_id: *const c_char, _src: *mut Rect, _dst: *mut Rect) -> bool {
        false
    }
    pub unsafe fn SDL_webOSGetPanelResolution(_w: *mut c_int, _h: *mut c_int) -> bool {
        false
    }
    pub unsafe fn SDL_webOSGetRefreshRate(_rate: *mut c_int) -> bool {
        false
    }
}

const WINDOW_TRANSPARENT: u64 = 0x4000_0000;
const GL_ALPHA_SIZE: c_int = 3;
const LOGICAL_PRESENTATION_STRETCH: c_int = 1;
/// The UI is drawn at 1920x1080 (`ui/theme.rs` W, H)
const UI_W: c_int = 1920;
const UI_H: c_int = 1080;

fn rc(ok: bool) -> c_int {
    if ok { 0 } else { -1 }
}

fn frect(r: &Rect) -> FRect {
    FRect { x: r.x as f32, y: r.y as f32, w: r.w as f32, h: r.h as f32 }
}

fn set_error(msg: &str) {
    if let Ok(m) = CString::new(msg) {
        // SAFETY: both strings are NUL-terminated and alive for the call; "%s" takes the one argument given
        unsafe { SDL_SetError(c"%s".as_ptr(), m.as_ptr()) };
    }
}

// --- SDL shims (SDL2 signatures) ---

unsafe extern "C" fn init(flags: u32) -> c_int {
    // SAFETY: hint names and values are NUL-terminated literals, and SDL_SetHint may be called before SDL_Init
    unsafe {
        // SDL answers the TV's screensaver requests for this app ("<appid>.wakelock"); let it say yes, so the app's
        // own answer (shell.rs: no while video plays) decides, as on SDL2
        SDL_SetHint(c"SDL_VIDEO_ALLOW_SCREENSAVER".as_ptr(), c"1".as_ptr());
        // The remote's GUIDE comes to the app (the guide screen) instead of the TV's own guide
        SDL_SetHint(c"SDL_WEBOS_ACCESS_POLICY_KEYS_GUIDE".as_ptr(), c"true".as_ptr());
        rc(SDL_Init(flags))
    }
}
unsafe extern "C" fn quit() {
    // SAFETY: no arguments; the caller is done with SDL, as SDL_Quit asks
    unsafe { SDL_Quit() }
}
unsafe extern "C" fn get_error() -> *const c_char {
    // SAFETY: no arguments; SDL returns a string of its own, never null
    unsafe { SDL_GetError() }
}
unsafe extern "C" fn set_hint(name: *const c_char, value: *const c_char) -> c_int {
    // SAFETY: name and value are the caller's NUL-terminated strings, copied by SDL
    unsafe { SDL_SetHint(name, value) as c_int }
}
unsafe extern "C" fn create_window(title: *const c_char, _x: c_int, _y: c_int, w: c_int, h: c_int, flags: u32) -> *mut c_void {
    // SAFETY: title is the caller's NUL-terminated string, copied by SDL; the rest are plain values
    unsafe {
        // An alpha channel and a transparent surface: the media server's video plane shows where the UI is clear
        SDL_GL_SetAttribute(GL_ALPHA_SIZE, 8);
        // A development host's preview keeps the 1920x1080 window instead of taking its display's size
        let flags = if cfg!(all(target_os = "linux", target_arch = "arm")) { flags as u64 } else { 0 };
        SDL_CreateWindow(title, w, h, flags | WINDOW_TRANSPARENT)
    }
}
unsafe extern "C" fn destroy_window(w: *mut c_void) {
    // SAFETY: w came from create_window and the caller gives it up here
    unsafe { SDL_DestroyWindow(w) }
}
unsafe extern "C" fn create_renderer(win: *mut c_void, _index: c_int, flags: u32) -> *mut c_void {
    // SAFETY: win came from create_window. r is checked for null before it is used, a live renderer has a name (a string of
    // SDL's, copied here), and every out pointer is a local
    unsafe {
        let r = SDL_CreateRenderer(win, std::ptr::null());
        if r.is_null() {
            return r;
        }
        let vsync = flags & super::RENDERER_PRESENTVSYNC != 0 && SDL_SetRenderVSync(r, 1);
        let (mut w, mut h) = (0, 0);
        SDL_GetRenderOutputSize(r, &mut w, &mut h);
        let name = CStr::from_ptr(SDL_GetRendererName(r)).to_string_lossy().into_owned();
        let (mut pw, mut ph, mut hz) = (0, 0, 0);
        let panel = webos::SDL_webOSGetPanelResolution(&mut pw, &mut ph);
        let rate = webos::SDL_webOSGetRefreshRate(&mut hz);
        crate::log(&format!("sdl3: renderer {name}, output {w}x{h}, vsync {vsync}, panel {}, refresh {}",
            if panel { format!("{pw}x{ph}") } else { "?".into() }, if rate { format!("{hz} Hz") } else { "?".into() }));
        // The UI is laid out at 1920x1080: scaled to whatever the window really is
        if (w, h) != (UI_W, UI_H) && w > 0 && h > 0 {
            let ok = SDL_SetRenderLogicalPresentation(r, UI_W, UI_H, LOGICAL_PRESENTATION_STRETCH);
            crate::log(&format!("sdl3: drawing 1920x1080 stretched to {w}x{h}: {ok}"));
        }
        r
    }
}
unsafe extern "C" fn destroy_renderer(r: *mut c_void) {
    // SAFETY: r came from create_renderer and the caller gives it up here
    unsafe { SDL_DestroyRenderer(r) }
}
unsafe extern "C" fn set_draw_color(r: *mut c_void, red: u8, g: u8, b: u8, a: u8) -> c_int {
    // SAFETY: r is the caller's live renderer; the colour is plain values
    unsafe { rc(SDL_SetRenderDrawColor(r, red, g, b, a)) }
}
unsafe extern "C" fn set_draw_blend_mode(r: *mut c_void, mode: c_int) -> c_int {
    // SAFETY: r is the caller's live renderer; SDL refuses a mode it does not know
    unsafe { rc(SDL_SetRenderDrawBlendMode(r, mode as u32)) }
}
unsafe extern "C" fn clear(r: *mut c_void) -> c_int {
    // SAFETY: r is the caller's live renderer
    unsafe { rc(SDL_RenderClear(r)) }
}
unsafe extern "C" fn set_clip_rect(r: *mut c_void, rect: *const Rect) -> c_int {
    // SAFETY: r is the caller's live renderer; rect is null (no clip) or a Rect, laid out as SDL_Rect, copied by SDL
    unsafe { rc(SDL_SetRenderClipRect(r, rect)) }
}
unsafe extern "C" fn fill_rect(r: *mut c_void, rect: *const Rect) -> c_int {
    // SAFETY: r is the caller's live renderer and rect null or a valid Rect; f outlives the call that reads it
    unsafe {
        let f = rect.as_ref().map(frect);
        rc(SDL_RenderFillRect(r, f.as_ref().map_or(std::ptr::null(), |f| f as *const FRect)))
    }
}
unsafe extern "C" fn copy(r: *mut c_void, t: *mut c_void, src: *const Rect, dst: *const Rect) -> c_int {
    // SAFETY: r and t are the caller's, and src and dst null or valid Rects; s and d outlive the call that reads them
    unsafe {
        let (s, d) = (src.as_ref().map(frect), dst.as_ref().map(frect));
        rc(SDL_RenderTexture(r, t, s.as_ref().map_or(std::ptr::null(), |f| f as *const FRect), d.as_ref().map_or(std::ptr::null(), |f| f as *const FRect)))
    }
}
unsafe extern "C" fn present(r: *mut c_void) {
    // SAFETY: r is the caller's live renderer
    unsafe { SDL_RenderPresent(r) };
}
unsafe extern "C" fn create_texture_from_surface(r: *mut c_void, s: *mut c_void) -> *mut c_void {
    // SAFETY: r and s are the caller's live renderer and surface; SDL copies the pixels and leaves s to the caller
    unsafe { SDL_CreateTextureFromSurface(r, s) }
}
unsafe extern "C" fn query_texture(t: *mut c_void, format: *mut u32, access: *mut c_int, w: *mut c_int, h: *mut c_int) -> c_int {
    // SAFETY: t is the caller's texture, fw and fh are locals, and each out pointer is written only when it is not null
    unsafe {
        let (mut fw, mut fh) = (0.0f32, 0.0f32);
        let ok = SDL_GetTextureSize(t, &mut fw, &mut fh);
        if let Some(f) = format.as_mut() {
            *f = super::PIXELFORMAT_RGBA32;
        }
        if let Some(a) = access.as_mut() {
            *a = super::TEXTUREACCESS_STATIC;
        }
        if let Some(w) = w.as_mut() {
            *w = fw as c_int;
        }
        if let Some(h) = h.as_mut() {
            *h = fh as c_int;
        }
        rc(ok)
    }
}
unsafe extern "C" fn destroy_texture(t: *mut c_void) {
    // SAFETY: t came from this backend's create_texture calls and the caller gives it up here
    unsafe { SDL_DestroyTexture(t) }
}
unsafe extern "C" fn free_surface(s: *mut c_void) {
    // SAFETY: s came from this backend's surface calls and the caller gives it up here
    unsafe { SDL_DestroySurface(s) }
}
unsafe extern "C" fn poll_event(e: *mut Event) -> c_int {
    // SAFETY: e is the caller's Event, as large and aligned as SDL3's SDL_Event
    unsafe { SDL_PollEvent(e) as c_int }
}
unsafe extern "C" fn wait_event_timeout(e: *mut Event, ms: c_int) -> c_int {
    // SAFETY: e is the caller's Event, as large and aligned as SDL3's SDL_Event
    unsafe { SDL_WaitEventTimeout(e, ms) as c_int }
}
unsafe extern "C" fn create_texture(r: *mut c_void, format: u32, access: c_int, w: c_int, h: c_int) -> *mut c_void {
    // SAFETY: r is the caller's live renderer; SDL checks the format and size
    unsafe { SDL_CreateTexture(r, format, access, w, h) }
}
unsafe extern "C" fn update_texture(t: *mut c_void, rect: *const Rect, px: *const c_void, pitch: c_int) -> c_int {
    // SAFETY: the caller's px holds pitch bytes for every row of rect (null: of the whole texture), all SDL reads
    unsafe { rc(SDL_UpdateTexture(t, rect, px, pitch)) }
}
unsafe extern "C" fn set_texture_blend_mode(t: *mut c_void, mode: c_int) -> c_int {
    // SAFETY: t is the caller's live texture; SDL refuses a mode it does not know
    unsafe { rc(SDL_SetTextureBlendMode(t, mode as u32)) }
}
unsafe extern "C" fn set_texture_alpha_mod(t: *mut c_void, a: u8) -> c_int {
    // SAFETY: t is the caller's live texture
    unsafe { rc(SDL_SetTextureAlphaMod(t, a)) }
}
unsafe extern "C" fn set_texture_color_mod(t: *mut c_void, r: u8, g: u8, b: u8) -> c_int {
    // SAFETY: t is the caller's live texture
    unsafe { rc(SDL_SetTextureColorMod(t, r, g, b)) }
}
unsafe extern "C" fn rw_from_const_mem(mem: *const c_void, size: c_int) -> *mut c_void {
    // SAFETY: the caller's mem holds size bytes and outlives the stream; a negative size becomes 0, which SDL refuses
    unsafe { SDL_IOFromConstMem(mem, size.max(0) as usize) }
}
unsafe extern "C" fn create_rgb_surface_with_format(_flags: u32, w: c_int, h: c_int, _depth: c_int, format: u32) -> *mut c_void {
    // SAFETY: plain values only; SDL checks them and returns null when it cannot
    unsafe { SDL_CreateSurface(w, h, format) }
}
unsafe extern "C" fn create_exported_window(kind: c_int) -> *const c_char {
    // SAFETY: a plain value in, a string of SDL's or null out
    unsafe { webos::SDL_webOSCreateExportedWindow(kind) }
}
unsafe extern "C" fn set_exported_window(id: *const c_char, src: *const Rect, dst: *const Rect) -> c_int {
    // SAFETY: src and dst are the caller's valid Rects (app.rs passes references), copied because SDL takes them as mutable; id is
    // its NUL-terminated string
    unsafe {
        let (mut s, mut d) = (*src, *dst);
        webos::SDL_webOSSetExportedWindow(id, &mut s, &mut d) as c_int
    }
}

/// SDL3 in SDL2's shape, with fontdue for SDL2_ttf and Rust decoders for SDL2_image
pub fn tables() -> (Sdl, Ttf, Img) {
    let sdl = Sdl {
        backend: Backend::Sdl3,
        _lib: None,
        init,
        quit,
        get_error,
        set_hint,
        create_window,
        destroy_window,
        create_renderer,
        destroy_renderer,
        set_draw_color,
        set_draw_blend_mode,
        clear,
        set_clip_rect,
        fill_rect,
        copy,
        present,
        create_texture_from_surface,
        query_texture,
        destroy_texture,
        free_surface,
        poll_event,
        wait_event_timeout,
        create_texture,
        update_texture,
        set_texture_blend_mode,
        set_texture_alpha_mod,
        set_texture_color_mod,
        rw_from_const_mem,
        create_rgb_surface_with_format,
        create_exported_window,
        set_exported_window,
    };
    let ttf = Ttf { _lib: None, init: ttf_init, open_font, render_utf8_blended, font_height, size_utf8 };
    let img = Img { _lib: None, init: img_init, load_rw };
    (sdl, ttf, img)
}

/// Triangles with per-vertex colour (and texture coordinates when tex is not null), drawn blended
pub fn geometry(ren: *mut c_void, tex: *mut c_void, verts: &[Vertex], idx: &[c_int]) -> bool {
    if verts.is_empty() {
        return true;
    }
    // SAFETY: ren is the live renderer and tex null or a live texture; the counts are the slices' own lengths, Vertex is laid out
    // as SDL_Vertex (tested in mod.rs), and SDL checks each index against the vertex count
    unsafe {
        SDL_SetRenderDrawBlendMode(ren, super::BLENDMODE_BLEND as u32);
        SDL_RenderGeometry(ren, tex, verts.as_ptr(), verts.len() as c_int, if idx.is_empty() { std::ptr::null() } else { idx.as_ptr() }, idx.len() as c_int)
    }
}

/// A texture into a rectangle at sub-pixel coordinates
pub fn copy_f(ren: *mut c_void, tex: *mut c_void, src: Option<&Rect>, dst: &FRect) {
    let s = src.map(frect);
    // SAFETY: ren and tex are the caller's live renderer and texture; s and dst outlive the call
    unsafe { SDL_RenderTexture(ren, tex, s.as_ref().map_or(std::ptr::null(), |f| f as *const FRect), dst) };
}

/// What is on screen to a PNG file (the development preview: `KANAL_PREVIEW`)
pub fn save_png(ren: *mut c_void, path: &str) -> Result<(), String> {
    let p = CString::new(path).map_err(|e| e.to_string())?;
    // SAFETY: SDL_GetError never returns null, and its string is copied at once
    let err = || unsafe { CStr::from_ptr(SDL_GetError()).to_string_lossy().into_owned() };
    // SAFETY: ren is the live renderer; s is checked for null, used while it is ours and destroyed once, and p outlives the save
    unsafe {
        let s = SDL_RenderReadPixels(ren, std::ptr::null());
        if s.is_null() {
            return Err(err());
        }
        let ok = SDL_SavePNG(s, p.as_ptr());
        SDL_DestroySurface(s);
        if ok { Ok(()) } else { Err(err()) }
    }
}

pub fn surface_pixels(surf: *mut c_void) -> (c_int, *mut c_void) {
    // SAFETY: surf is a live surface of the SDL3 backend (`Sdl::surface_pixels` picks by backend), and SurfaceHead is the start of
    // its SDL_Surface
    let head = unsafe { &*(surf as *const SurfaceHead) };
    (head.pitch, head.pixels)
}

/// The start of SDL3's SDL_Surface: enough to reach the pixels (the format is an enum here, a pointer in SDL2)
#[repr(C)]
struct SurfaceHead {
    flags: u32,
    format: u32,
    w: c_int,
    h: c_int,
    pitch: c_int,
    pixels: *mut c_void,
}

/// RGBA rows into a new SDL3 surface (RGBA32), or null with SDL's error set
fn surface_from_rgba(w: u32, h: u32, src: &[u8]) -> *mut c_void {
    // SAFETY: s is a new surface (null checked) of w x h with 4 bytes a pixel, so each of its h rows has room for row bytes at
    // pitch; both callers pass src as exactly w*h*4 bytes, and it cannot overlap a surface made here
    unsafe {
        let s = SDL_CreateSurface(w as c_int, h as c_int, super::PIXELFORMAT_RGBA32);
        if s.is_null() {
            return s;
        }
        let head = &*(s as *const SurfaceHead);
        let row = w as usize * 4;
        for y in 0..h as usize {
            let dst = (head.pixels as *mut u8).add(y * head.pitch as usize);
            std::ptr::copy_nonoverlapping(src[y * row..].as_ptr(), dst, row);
        }
        s
    }
}

// --- SDL2_ttf in SDL2's shape: text.rs ---

static FONTS: Mutex<Option<Fonts>> = Mutex::new(None);

/// LG's fonts are on the TV only; a development host names its own (`KANAL_FONT`, `KANAL_FONT_BOLD`)
fn font_path(path: &str) -> String {
    if std::path::Path::new(path).exists() {
        return path.to_string();
    }
    let var = if path.contains("SemiBold") { "KANAL_FONT_BOLD" } else { "KANAL_FONT" };
    std::env::var(var).unwrap_or_else(|_| path.to_string())
}

unsafe extern "C" fn ttf_init() -> c_int {
    0
}
unsafe extern "C" fn open_font(path: *const c_char, size: c_int) -> *mut c_void {
    // SAFETY: the caller passes a NUL-terminated path (`Ttf::open_font`)
    let path = font_path(&unsafe { CStr::from_ptr(path) }.to_string_lossy());
    let mut fonts = FONTS.lock().unwrap();
    match fonts.get_or_insert_with(Fonts::default).open(&path, size as f32) {
        Ok(face) => Box::into_raw(Box::new(face)) as *mut c_void,
        Err(e) => {
            set_error(&e);
            std::ptr::null_mut()
        }
    }
}
unsafe extern "C" fn render_utf8_blended(font: *mut c_void, text: *const c_char, c: Color) -> *mut c_void {
    // SAFETY: font is a Face open_font boxed and nothing frees, and text the caller's NUL-terminated string
    let (face, s) = unsafe { (&*(font as *const Face), CStr::from_ptr(text).to_string_lossy()) };
    let (w, h, alpha) = face.render_alpha(&s);
    let px: Vec<u8> = alpha.iter().flat_map(|&a| [c.r, c.g, c.b, (a as u16 * c.a as u16 / 255) as u8]).collect();
    surface_from_rgba(w as u32, h as u32, &px)
}
unsafe extern "C" fn font_height(font: *mut c_void) -> c_int {
    // SAFETY: font is a Face open_font boxed and nothing frees
    unsafe { &*(font as *const Face) }.height()
}
unsafe extern "C" fn size_utf8(font: *mut c_void, text: *const c_char, w: *mut c_int, h: *mut c_int) -> c_int {
    // SAFETY: font is a Face open_font boxed and nothing frees, text the caller's NUL-terminated string, and w and h are null or
    // valid to write
    unsafe {
        let face = &*(font as *const Face);
        let l = face.layout(&CStr::from_ptr(text).to_string_lossy());
        if let Some(w) = w.as_mut() {
            *w = l.width;
        }
        if let Some(h) = h.as_mut() {
            *h = face.height();
        }
    }
    0
}

// --- SDL2_image in SDL2's shape: decode.rs ---

unsafe extern "C" fn img_init(flags: c_int) -> c_int {
    flags
}
unsafe extern "C" fn load_rw(io: *mut c_void, free: c_int) -> *mut c_void {
    // SAFETY: io is the caller's open stream, not used again after it is closed here (free != 0); data has the size bytes SDL_ReadIO
    // may write
    unsafe {
        let size = SDL_GetIOSize(io).max(0) as usize;
        let mut data = vec![0u8; size];
        let got = SDL_ReadIO(io, data.as_mut_ptr() as *mut c_void, size);
        data.truncate(got);
        if free != 0 {
            SDL_CloseIO(io);
        }
        match super::decode::decode_rgba(&data) {
            Ok((w, h, px)) => surface_from_rgba(w, h, &px),
            Err(e) => {
                set_error(&e);
                std::ptr::null_mut()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_head_layout() {
        let p = std::mem::size_of::<*mut c_void>();
        assert_eq!(std::mem::offset_of!(SurfaceHead, pixels), if p == 4 { 20 } else { 24 });
    }

    #[test]
    fn images_decode_into_sdl3_surfaces_through_the_sdl2_shaped_calls() {
        // The real SDL3 (the host's) behind Img/Sdl: an SDL_IOStream in, a surface out, as images.rs uses them
        let (sdl, _, img) = tables();
        let data = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sdl/fixtures/tile.png")).unwrap();
        // SAFETY: data and junk outlive the streams over them, which load_rw closes; s is not null when its head is read, and is freed
        // once, after the last use of head
        unsafe {
            let rw = (sdl.rw_from_const_mem)(data.as_ptr() as *const c_void, data.len() as c_int);
            let s = (img.load_rw)(rw, 1);
            assert!(!s.is_null(), "{}", sdl.error());
            let head = &*(s as *const SurfaceHead);
            assert_eq!((head.w, head.h, head.format), (96, 54, super::super::PIXELFORMAT_RGBA32));
            (sdl.free_surface)(s);
            let junk = [1u8, 2, 3];
            let rw = (sdl.rw_from_const_mem)(junk.as_ptr() as *const c_void, 3);
            assert!((img.load_rw)(rw, 1).is_null());
            assert!(sdl.error().contains("not a JPEG or PNG"), "{}", sdl.error());
        }
    }
}
