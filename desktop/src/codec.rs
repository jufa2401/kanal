//! The scrub preview's decoder as the desktop app sees it (`kanal_core::h264`). A local build has OpenH264
//! compiled in (`h264-source`, the default) and nothing here does anything. A distribution build (`h264-cisco`:
//! `scripts/remote-build.sh --dist`, `scripts/bundle.sh --dist`) uses Cisco's own OpenH264 library, which Cisco's
//! licence (https://www.openh264.org/BINARY_LICENSE.txt) lets the app use only when the user downloads it from Cisco
//! and can switch it on and off, with Cisco's attribution shown at the switch. So:
//!
//! - nothing is downloaded until the user says yes: the first scrub shows a question in the player (Hent / Nej tak)
//!   and Indstillinger has the switch "Forhåndsvisning ved spoling (OpenH264 fra Cisco)";
//! - yes downloads Cisco's file into `<data dir>/openh264/`, checks its pinned sha256 and loads it (`h264::cisco`);
//!   each later start loads the kept file (checked again) while the switch is on;
//! - off stops using it at once and keeps it from loading at the next start.

use std::path::PathBuf;
use std::sync::OnceLock;

use kanal_core::session;

/// The store key of the choice: true (on), false (off), absent (not asked yet)
const KEY: &str = "desktop.h264Cisco";
/// The settings row's label
pub const LABEL: &str = "Forhåndsvisning ved spoling (OpenH264 fra Cisco)";

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Whether this build asks for Cisco's library (a distribution build)
pub fn offered() -> bool {
    cfg!(feature = "h264-cisco")
}

/// At start, with the app's data directory: loads Cisco's library when the user switched it on before
pub fn start(data_dir: &std::path::Path) {
    let _ = DIR.set(data_dir.join("openh264"));
    kanal_core::log(kanal_core::h264::banner());
    if offered() && choice() == Some(true) {
        apply(true);
    }
}

/// The user's choice (None: not asked yet)
pub fn choice() -> Option<bool> {
    if !offered() {
        return None;
    }
    session::store().load::<bool>(KEY)
}

/// The first scrub of a distribution build asks once
pub fn should_ask() -> bool {
    offered() && choice().is_none()
}

/// The user's answer (the player's question or the settings switch)
pub fn set(on: bool) {
    if !offered() {
        return;
    }
    session::store().save(KEY, &on);
    apply(on);
}

#[cfg(feature = "h264-cisco")]
fn apply(on: bool) {
    use kanal_core::h264::cisco;
    if on {
        let dir = DIR.get().cloned().unwrap_or_else(|| crate::datadir::data_dir().join("openh264"));
        cisco::enable(dir);
    } else {
        cisco::disable();
    }
}

#[cfg(not(feature = "h264-cisco"))]
fn apply(_on: bool) {}

/// The line under the settings row: what the switch does, where it stands, and Cisco's attribution (which its
/// licence wants where the user controls the library)
pub fn status_text() -> String {
    #[cfg(feature = "h264-cisco")]
    {
        use kanal_core::h264::cisco::{self, ATTRIBUTION, Status};
        let state = match (choice(), cisco::status()) {
            (None, _) => "Ikke slået til endnu: billeder ved spoling kræver Cisco's OpenH264, som hentes fra Cisco (ca. 0,5 MB), når du slår det til.".to_string(),
            (Some(false), _) => "Slået fra: spolingen viser kun tiden. Slå til for at hente Cisco's OpenH264 og se billeder.".to_string(),
            (Some(true), Status::Ready) => "Slået til: Cisco's OpenH264 er hentet og i brug.".to_string(),
            (Some(true), Status::Fetching) => "Henter Cisco's OpenH264 …".to_string(),
            (Some(true), Status::Failed(e)) => format!("Kunne ikke hente eller indlæse Cisco's OpenH264 ({e}). Slå fra og til for at prøve igen."),
            (Some(true), Status::Off) => "Slået til.".to_string(),
        };
        format!("{state} {ATTRIBUTION}")
    }
    #[cfg(not(feature = "h264-cisco"))]
    {
        String::new()
    }
}

/// The player's question at the first scrub of a distribution build: heading, text, Cisco's attribution
pub fn question() -> (&'static str, &'static str, &'static str) {
    (
        "Billeder ved spoling?",
        "Forhåndsvisningen bruger Cisco's OpenH264, som appen henter fra Cisco (ca. 0,5 MB), hvis du siger ja. Du kan slå det fra og til igen under Indstillinger.",
        "OpenH264 Video Codec provided by Cisco Systems, Inc.",
    )
}

/// The Om page's paragraph on the decoder (None: a local build, whose notices say it all)
pub fn about_line() -> Option<String> {
    #[cfg(feature = "h264-cisco")]
    {
        Some(format!(
            "{} Billederne ved spoling afkodes med Cisco's OpenH264-bibliotek, som appen henter fra Cisco, når du slår det til under Indstillinger; Cisco's licens til det står i THIRD-PARTY-NOTICES.txt.",
            kanal_core::h264::cisco::ATTRIBUTION
        ))
    }
    #[cfg(not(feature = "h264-cisco"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{choice, offered, set, should_ask, status_text};

    #[test]
    fn only_a_distribution_build_asks_and_the_answer_is_kept() {
        if !offered() {
            // A local build: OpenH264 is compiled in, nothing to ask, nothing to show
            assert!(!should_ask() && choice().is_none() && status_text().is_empty());
            set(true);
            assert!(choice().is_none());
            return;
        }
        // The store is the in-memory one in tests
        assert!(should_ask());
        assert!(status_text().contains("OpenH264 Video Codec provided by Cisco Systems, Inc."));
        set(false);
        assert_eq!(choice(), Some(false));
        assert!(!should_ask());
        assert!(status_text().starts_with("Slået fra"));
    }
}
