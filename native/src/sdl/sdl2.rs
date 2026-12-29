//! The TV's own SDL2, SDL2_ttf and SDL2_image, loaded at run time (nothing of them is linked at build time, so the
//! binary builds anywhere and uses exactly the libraries the TV ships: SDL 2.0.10 with LG's Wayland backend). The
//! fallback when SDL3 does not start, and the only backend of a `sdl2`-only rollback build.

use super::{Backend, Img, Sdl, Ttf, open_lib, sym};
use std::ffi::{c_int, c_void};

const SDL: &str = "libSDL2-2.0.so.0";
const TTF: &str = "libSDL2_ttf-2.0.so.0";
const IMG: &str = "libSDL2_image-2.0.so.0";

pub fn load() -> Result<(Sdl, Ttf, Img), String> {
    let (lib, p) = (open_lib(SDL)?, SDL);
    let sdl = Sdl {
        backend: Backend::Sdl2,
        init: sym(&lib, p, b"SDL_Init\0")?,
        quit: sym(&lib, p, b"SDL_Quit\0")?,
        get_error: sym(&lib, p, b"SDL_GetError\0")?,
        set_hint: sym(&lib, p, b"SDL_SetHint\0")?,
        create_window: sym(&lib, p, b"SDL_CreateWindow\0")?,
        destroy_window: sym(&lib, p, b"SDL_DestroyWindow\0")?,
        create_renderer: sym(&lib, p, b"SDL_CreateRenderer\0")?,
        destroy_renderer: sym(&lib, p, b"SDL_DestroyRenderer\0")?,
        set_draw_color: sym(&lib, p, b"SDL_SetRenderDrawColor\0")?,
        set_draw_blend_mode: sym(&lib, p, b"SDL_SetRenderDrawBlendMode\0")?,
        clear: sym(&lib, p, b"SDL_RenderClear\0")?,
        set_clip_rect: sym(&lib, p, b"SDL_RenderSetClipRect\0")?,
        fill_rect: sym(&lib, p, b"SDL_RenderFillRect\0")?,
        copy: sym(&lib, p, b"SDL_RenderCopy\0")?,
        present: sym(&lib, p, b"SDL_RenderPresent\0")?,
        create_texture_from_surface: sym(&lib, p, b"SDL_CreateTextureFromSurface\0")?,
        query_texture: sym(&lib, p, b"SDL_QueryTexture\0")?,
        destroy_texture: sym(&lib, p, b"SDL_DestroyTexture\0")?,
        free_surface: sym(&lib, p, b"SDL_FreeSurface\0")?,
        poll_event: sym(&lib, p, b"SDL_PollEvent\0")?,
        wait_event_timeout: sym(&lib, p, b"SDL_WaitEventTimeout\0")?,
        create_texture: sym(&lib, p, b"SDL_CreateTexture\0")?,
        update_texture: sym(&lib, p, b"SDL_UpdateTexture\0")?,
        set_texture_blend_mode: sym(&lib, p, b"SDL_SetTextureBlendMode\0")?,
        set_texture_alpha_mod: sym(&lib, p, b"SDL_SetTextureAlphaMod\0")?,
        set_texture_color_mod: sym(&lib, p, b"SDL_SetTextureColorMod\0")?,
        rw_from_const_mem: sym(&lib, p, b"SDL_RWFromConstMem\0")?,
        create_rgb_surface_with_format: sym(&lib, p, b"SDL_CreateRGBSurfaceWithFormat\0")?,
        // LG's SDL: a video window the media server draws into, under this app's (transparent) surface
        create_exported_window: sym(&lib, p, b"SDL_webOSCreateExportedWindow\0")?,
        set_exported_window: sym(&lib, p, b"SDL_webOSSetExportedWindow\0")?,
        _lib: Some(lib),
    };
    let (lib, p) = (open_lib(TTF)?, TTF);
    let ttf = Ttf {
        init: sym(&lib, p, b"TTF_Init\0")?,
        open_font: sym(&lib, p, b"TTF_OpenFont\0")?,
        render_utf8_blended: sym(&lib, p, b"TTF_RenderUTF8_Blended\0")?,
        font_height: sym(&lib, p, b"TTF_FontHeight\0")?,
        size_utf8: sym(&lib, p, b"TTF_SizeUTF8\0")?,
        _lib: Some(lib),
    };
    let (lib, p) = (open_lib(IMG)?, IMG);
    let img = Img { init: sym(&lib, p, b"IMG_Init\0")?, load_rw: sym(&lib, p, b"IMG_Load_RW\0")?, _lib: Some(lib) };
    Ok((sdl, ttf, img))
}

// SDL_Event is a 56-byte union; the fields read here sit at fixed offsets. LG's SDL 2.0.10 has 4 more bytes before
// the key state than stock SDL (measured on the CX: the scancode arrives at 20, not 16).

pub fn kind(e: &[u8; 128]) -> u32 {
    u32::from_ne_bytes(e[0..4].try_into().unwrap())
}

/// SDL_KeyboardEvent.keysym.scancode (CX: Up 82, Down 81, Left 80, Right 79, OK 40, Red 486, Green 487)
pub fn scancode(e: &[u8; 128]) -> i32 {
    i32::from_ne_bytes(e[20..24].try_into().unwrap())
}

/// SDL_KeyboardEvent.keysym.sym
pub fn keycode(e: &[u8; 128]) -> i32 {
    i32::from_ne_bytes(e[24..28].try_into().unwrap())
}

/// The auto-repeat flag: bit 0x100 of the state word at +16 (low byte: pressed 1 / released 0; measured by
/// plx-native on LG's SDL, `docs/remote-keys.md` §1)
pub fn repeat(e: &[u8; 128]) -> bool {
    e[17] & 1 != 0
}

/// SDL_WindowEvent.event (the sub-event of an SDL_WINDOWEVENT; at +12 as in stock SDL, which is not verified on
/// LG's fork: a shifted layout reads 0 here, which is no event)
pub fn window_event(e: &[u8; 128]) -> u8 {
    e[12]
}

/// The start of SDL_Surface (stable across SDL 2.0.x): enough to reach the pixels
#[repr(C)]
struct SurfaceHead {
    flags: u32,
    format: *mut c_void,
    w: c_int,
    h: c_int,
    pitch: c_int,
    pixels: *mut c_void,
}

pub fn surface_pixels(surf: *mut c_void) -> (c_int, *mut c_void) {
    // SAFETY: surf is a live surface of the SDL2 backend (`Sdl::surface_pixels` picks by backend), and SurfaceHead is the start of
    // its SDL_Surface
    let head = unsafe { &*(surf as *const SurfaceHead) };
    (head.pitch, head.pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_head_layout() {
        // pixels sits after flags, format pointer and three ints
        let p = std::mem::size_of::<*mut c_void>();
        assert_eq!(std::mem::offset_of!(SurfaceHead, pixels), if p == 4 { 20 } else { 32 });
    }

    #[test]
    fn lg_key_events_are_read_four_bytes_late() {
        let mut e = [0u8; 128];
        e[0..4].copy_from_slice(&0x300u32.to_ne_bytes());
        e[16] = 1;
        e[17] = 1;
        e[20..24].copy_from_slice(&486i32.to_ne_bytes());
        e[24..28].copy_from_slice(&0x4000_010Ei32.to_ne_bytes());
        assert_eq!((kind(&e), scancode(&e), keycode(&e), repeat(&e)), (0x300, 486, 0x4000_010E, true));
    }
}
