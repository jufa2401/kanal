//! Live TV and the guide, the non-UI parts: data, state machines and the actions the UI performs.
//! Ports of `src/dr/views/live.ts`, `src/dr/views/guide.ts`, `src/dr/player/live-player.ts` and the live parts of
//! `src/dr/main.ts`. See `native/docs/live-guide.md` for how to plug views in.
//!
//! Nothing in here reads the clock or the network: every call that depends on time takes `now_ms` (ms since the
//! epoch, e.g. `danish_time::now_ms()`), and the fetches live in `api::schedules` (run those off the UI thread).

pub mod actions;
pub mod guide;
pub mod nav;
pub mod player;
pub mod state;

/// The remote keys the live screens and the live player react to (the UI maps scancodes to these)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Blue,
    /// OK held down (Google TV's remote): where nothing handles it, it acts as OK
    Hold,
    ChUp,
    ChDown,
}
