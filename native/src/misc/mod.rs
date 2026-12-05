//! The non-UI parts of Søg, key routing/help, screensaver, network and toasts live in `kanal_core::misc` (see
//! docs/search-misc.md); the SDL scancode table is the TV's own.

pub use kanal_core::misc::*;
pub mod sdlkeys;
