//! The TV's side of the lifecycle: the SDL events (LG's SDL, stock 2.0.x numbers) that are a visibility edge. The
//! decisions are `kanal_core::lifecycle`; see its header for how a native app learns it was hidden. `app.rs` feeds it
//! the SDL events and does what it says.

pub use kanal_core::lifecycle::*;

// SDL event types (stock SDL 2.0.x numbers; LG's fork is the same here)
pub const WILLENTERBACKGROUND: u32 = 0x103;
pub const DIDENTERBACKGROUND: u32 = 0x104;
pub const WILLENTERFOREGROUND: u32 = 0x105;
pub const DIDENTERFOREGROUND: u32 = 0x106;
pub const WINDOWEVENT: u32 = 0x200;
// SDL_WindowEventID as stock SDL2 numbers it (SHOWN 1, HIDDEN 2, .., SIZE_CHANGED 6, MINIMIZED 7, MAXIMIZED 8,
// RESTORED 9, ENTER 10); these were 9 and 10 before, which read a restore as hiding
const WIN_SHOWN: u8 = 1;
const WIN_HIDDEN: u8 = 2;
const WIN_MINIMIZED: u8 = 7;
const WIN_RESTORED: u8 = 9;

/// The edge an SDL event is, if it is one. `window_event`: the sub-event byte of an `SDL_WINDOWEVENT` (0 for others)
pub fn edge_of(kind: u32, window_event: u8) -> Option<Edge> {
    match kind {
        WILLENTERBACKGROUND | DIDENTERBACKGROUND => Some(Edge::Background),
        WILLENTERFOREGROUND | DIDENTERFOREGROUND => Some(Edge::Foreground),
        WINDOWEVENT => match window_event {
            WIN_HIDDEN | WIN_MINIMIZED => Some(Edge::Background),
            WIN_SHOWN | WIN_RESTORED => Some(Edge::Foreground),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdl_events_are_edges() {
        assert_eq!(edge_of(WILLENTERBACKGROUND, 0), Some(Edge::Background));
        assert_eq!(edge_of(DIDENTERBACKGROUND, 0), Some(Edge::Background));
        assert_eq!(edge_of(WILLENTERFOREGROUND, 0), Some(Edge::Foreground));
        assert_eq!(edge_of(DIDENTERFOREGROUND, 0), Some(Edge::Foreground));
        assert_eq!(edge_of(WINDOWEVENT, WIN_HIDDEN), Some(Edge::Background));
        assert_eq!(edge_of(WINDOWEVENT, WIN_MINIMIZED), Some(Edge::Background));
        assert_eq!(edge_of(WINDOWEVENT, WIN_SHOWN), Some(Edge::Foreground));
        assert_eq!(edge_of(WINDOWEVENT, WIN_RESTORED), Some(Edge::Foreground));
        // Focus lost (12 gained, 13 lost) does not hide the app; other events are none
        assert_eq!(edge_of(WINDOWEVENT, 9), Some(Edge::Foreground), "9 is RESTORED");
        assert_eq!(edge_of(WINDOWEVENT, 10), None, "10 is the mouse entering");
        assert_eq!(edge_of(WINDOWEVENT, 13), None);
        assert_eq!(edge_of(WINDOWEVENT, 12), None);
        assert_eq!(edge_of(WINDOWEVENT, 0), None);
        assert_eq!(edge_of(0x300, 2), None);
    }
}
