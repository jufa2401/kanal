//! Videoafkodning (Linux and Windows): which decoders GStreamer's playbin3 may pick, set in Indstillinger. macOS has
//! no such choice (AVPlayer decides), so `offered()` is false there and nothing here is shown or read. On Windows the
//! hardware decoders are Direct3D 12/11 (DXVA, any GPU) and NVIDIA's NVDEC; the NVIDIA rule below names nvh264dec
//! only, so in Automatisk Windows decodes H.264 with D3D12/D3D11 where they exist (not measured for power there).
//!
//! NVIDIA's NVDEC keeps the card in its P2 power state for the whole playback: measured on an RTX 3060 Ti (DR1
//! 1080p50, GNOME) 46.7-51.7 W at 1665 MHz with nvh264dec against 23.8-25.0 W at 210 MHz (P8, the same as idle) with
//! avdec_h264, which costs ~17-32 % of one core (Ryzen 5 3600X) and drops nothing. DR's streams are H.264 <= 1080p,
//! so by default (Automatisk) H.264 decodes in software on NVIDIA, while HEVC/AV1 (heavy in software) and VA-API
//! (Intel/AMD, no such power state) stay in hardware.
//!
//! The choice is kept in the store (`desktop.videoDecoder`: auto | hardware | software) and read each time a video
//! starts, so it applies from the next video. The environment variable `KANAL_HWDEC` (0: software everywhere,
//! 1: hardware decoders preferred) overrides the choice, for testing.

use std::sync::Mutex;

use kanal_core::session;

/// The store key of the choice
const KEY: &str = "desktop.videoDecoder";
/// The settings row's label
pub const LABEL: &str = "Videoafkodning";

/// The decoder choice
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// H.264 in software on NVIDIA, hardware everywhere else
    #[default]
    Auto,
    /// Hardware decoders preferred
    Hardware,
    /// Software for everything
    Software,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Auto, Mode::Hardware, Mode::Software];

    pub fn value(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Hardware => "hardware",
            Mode::Software => "software",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.value() == s)
    }
}

/// What playbin3's autoplugging does with a hardware decoder
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub enum HwRank {
    /// Above libav (PRIMARY + 10)
    Prefer,
    /// Out of autoplugging (rank NONE): libav decodes
    Never,
}

/// The decision for one hardware decoder element: the environment (`KANAL_HWDEC`: "0" or "1", anything else is
/// ignored) over the setting. Only the decoders that exist get a rank, so the GPU vendor decides which ones apply:
/// only NVIDIA has nvh264dec.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub fn hw_rank(decoder: &str, mode: Mode, env: Option<&str>) -> HwRank {
    let mode = match env {
        Some("0") => Mode::Software,
        Some("1") => Mode::Hardware,
        _ => mode,
    };
    match mode {
        Mode::Software => HwRank::Never,
        Mode::Hardware => HwRank::Prefer,
        Mode::Auto if decoder == "nvh264dec" => HwRank::Never,
        Mode::Auto => HwRank::Prefer,
    }
}

/// Whether this OS lets the user choose
pub fn offered() -> bool {
    cfg!(any(target_os = "linux", target_os = "windows"))
}

/// The user's choice (Automatisk until they pick)
pub fn mode() -> Mode {
    session::store().load::<String>(KEY).and_then(|s| Mode::parse(&s)).unwrap_or_default()
}

pub fn set(mode: Mode) {
    if offered() {
        session::store().save(KEY, &mode.value().to_string());
    }
}

/// `KANAL_HWDEC`, when set
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub fn env_override() -> Option<String> {
    std::env::var("KANAL_HWDEC").ok()
}

/// The decoder element the last video started with (what playbin3 actually picked)
static LAST: Mutex<Option<String>> = Mutex::new(None);

/// The player reports the decoder it got
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub fn note(element: &str) {
    if let Ok(mut l) = LAST.lock() {
        *l = Some(element.to_string());
    }
}

/// The hardware decoders GStreamer has on this machine (set when the player starts; None before)
static AVAILABLE: Mutex<Option<Vec<String>>> = Mutex::new(None);

#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub fn set_available(names: Vec<String>) {
    if let Ok(mut a) = AVAILABLE.lock() {
        *a = Some(names);
    }
}

/// Whether the Grafikkort choice can work: false only when GStreamer is known to have no hardware decoder
pub fn hardware_available() -> bool {
    AVAILABLE.lock().ok().and_then(|a| a.clone()).is_none_or(|a| !a.is_empty())
}

/// The GPU vendor behind VA-API, when the machine has exactly one Intel or AMD GPU (the PCI vendor ids in sysfs)
fn va_vendor() -> Option<&'static str> {
    let mut found = Vec::new();
    for e in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("card") && !name.contains('-')
            && let Some(v) = std::fs::read_to_string(e.path().join("device/vendor")).ok().and_then(|v| vendor_name(v.trim()))
                && !found.contains(&v) {
                    found.push(v);
                }
    }
    if found.len() == 1 { found.pop() } else { None }
}

/// A VA-API vendor from its PCI id (NVIDIA is not one: it has NVDEC)
fn vendor_name(pci_id: &str) -> Option<&'static str> {
    match pci_id {
        "0x8086" => Some("Intel"),
        "0x1002" => Some("AMD"),
        _ => None,
    }
}

/// "NVIDIA NVDEC" / "VA-API" / "VA-API, Intel" / "Direct3D 11" / "Direct3D 12" for a hardware decoder element; None
/// for a software one
fn hardware_name(element: &str, vendor: Option<&str>) -> Option<String> {
    if element.starts_with("nv") && element.ends_with("dec") {
        Some("NVIDIA NVDEC".to_string())
    } else if element.starts_with("d3d11") && element.ends_with("dec") {
        Some("Direct3D 11".to_string())
    } else if element.starts_with("d3d12") && element.ends_with("dec") {
        Some("Direct3D 12".to_string())
    } else if element.starts_with("va") {
        Some(match vendor {
            Some(v) => format!("VA-API, {v}"),
            None => "VA-API".to_string(),
        })
    } else {
        None
    }
}

/// The decoder element in human terms: "Grafikkort (NVIDIA NVDEC)", "Grafikkort (VA-API)", "Processor (FFmpeg/libav)"
fn describe_with(element: &str, vendor: Option<&str>) -> String {
    match hardware_name(element, vendor) {
        Some(h) => format!("Grafikkort ({h})"),
        None if element.starts_with("avdec_") => "Processor (FFmpeg/libav)".to_string(),
        None => format!("Processor ({element})"),
    }
}

/// The Grafikkort choice's label for the hardware decoders `available`: "Grafikkort (NVIDIA NVDEC)", "Grafikkort
/// (VA-API, Intel)", both when the machine has both, "Grafikkort (ikke tilgængelig)" with none
fn hardware_label_for(available: &[String], vendor: Option<&str>) -> String {
    let mut names: Vec<String> = Vec::new();
    for e in available {
        if let Some(n) = hardware_name(e, vendor)
            && !names.contains(&n) {
                names.push(n);
            }
    }
    if names.is_empty() { "Grafikkort (ikke tilgængelig)".to_string() } else { format!("Grafikkort ({})", names.join(" + ")) }
}

/// The Grafikkort choice's label (plain "Grafikkort" until the player has looked)
pub fn hardware_label() -> String {
    match AVAILABLE.lock().ok().and_then(|a| a.clone()) {
        Some(a) => hardware_label_for(&a, va_vendor()),
        None => "Grafikkort".to_string(),
    }
}

/// The line "I brug: …" (what the last video used), with a note when `KANAL_HWDEC` overrides the choice
pub fn status_text() -> String {
    let used = match LAST.lock().ok().and_then(|l| l.clone()) {
        Some(e) => format!("I brug: {} – {e}.", describe_with(&e, va_vendor())),
        None => "I brug: ingen video afspillet endnu.".to_string(),
    };
    match env_override().filter(|v| v == "0" || v == "1") {
        Some(v) => format!("{used} KANAL_HWDEC={v} overstyrer valget."),
        None => used,
    }
}

#[cfg(test)]
mod tests {
    use super::{HwRank, Mode, describe_with, hardware_label_for, hw_rank, mode, note, set, status_text, vendor_name};

    const ALL: [&str; 6] = ["nvh264dec", "nvh265dec", "nvav1dec", "vah264dec", "vah265dec", "vaav1dec"];

    #[test]
    fn automatisk_decodes_h264_in_software_on_nvidia_and_nothing_else() {
        assert_eq!(hw_rank("nvh264dec", Mode::Auto, None), HwRank::Never, "NVDEC's P2 state");
        for d in ["nvh265dec", "nvav1dec", "vah264dec", "vah265dec", "vaav1dec"] {
            assert_eq!(hw_rank(d, Mode::Auto, None), HwRank::Prefer, "{d}");
        }
    }

    #[test]
    fn grafikkort_prefers_every_hardware_decoder_and_processor_none() {
        for d in ALL {
            assert_eq!(hw_rank(d, Mode::Hardware, None), HwRank::Prefer, "{d}");
            assert_eq!(hw_rank(d, Mode::Software, None), HwRank::Never, "{d}");
        }
    }

    #[test]
    fn kanal_hwdec_overrides_the_setting_and_other_values_are_ignored() {
        for m in Mode::ALL {
            for d in ALL {
                assert_eq!(hw_rank(d, m, Some("0")), HwRank::Never, "{m:?} {d}");
                assert_eq!(hw_rank(d, m, Some("1")), HwRank::Prefer, "{m:?} {d}");
                assert_eq!(hw_rank(d, m, Some("yes")), hw_rank(d, m, None), "{m:?} {d}");
                assert_eq!(hw_rank(d, m, Some("")), hw_rank(d, m, None), "{m:?} {d}");
            }
        }
    }

    #[test]
    fn the_choice_round_trips_through_the_store_and_defaults_to_automatisk() {
        // The store is the in-memory one in tests
        assert_eq!(mode(), Mode::Auto);
        if !super::offered() {
            set(Mode::Software);
            assert_eq!(mode(), Mode::Auto, "macOS: nothing is stored");
            return;
        }
        for m in [Mode::Software, Mode::Hardware, Mode::Auto] {
            set(m);
            assert_eq!(mode(), m);
        }
        assert_eq!(Mode::parse("junk"), None);
        for m in Mode::ALL {
            assert_eq!(Mode::parse(m.value()), Some(m));
        }
    }

    #[test]
    fn the_decoder_is_named_in_human_terms() {
        assert_eq!(describe_with("avdec_h264", None), "Processor (FFmpeg/libav)");
        assert_eq!(describe_with("nvh264dec", None), "Grafikkort (NVIDIA NVDEC)");
        assert_eq!(describe_with("nvh265dec", None), "Grafikkort (NVIDIA NVDEC)");
        assert_eq!(describe_with("nvav1dec", None), "Grafikkort (NVIDIA NVDEC)");
        assert_eq!(describe_with("vah264dec", None), "Grafikkort (VA-API)");
        assert_eq!(describe_with("vaapih264dec", Some("Intel")), "Grafikkort (VA-API, Intel)");
        assert_eq!(describe_with("d3d11h264dec", None), "Grafikkort (Direct3D 11)");
        assert_eq!(describe_with("d3d12av1dec", None), "Grafikkort (Direct3D 12)");
        assert_eq!(vendor_name("0x1002"), Some("AMD"));
        assert_eq!(vendor_name("0x10de"), None);
        note("avdec_h264");
        assert!(status_text().starts_with("I brug: Processor (FFmpeg/libav) – avdec_h264."), "{}", status_text());
    }

    #[test]
    fn the_grafikkort_label_follows_the_available_decoders() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(hardware_label_for(&v(&["nvh264dec", "nvh265dec", "nvav1dec"]), None), "Grafikkort (NVIDIA NVDEC)");
        assert_eq!(hardware_label_for(&v(&["vah264dec", "vah265dec"]), Some("AMD")), "Grafikkort (VA-API, AMD)");
        assert_eq!(hardware_label_for(&v(&["nvh264dec", "vah264dec"]), None), "Grafikkort (NVIDIA NVDEC + VA-API)");
        assert_eq!(hardware_label_for(&[], None), "Grafikkort (ikke tilgængelig)");
        // Windows with an NVIDIA card: every way in, in the order found
        assert_eq!(
            hardware_label_for(&v(&["d3d12h264dec", "d3d11h264dec", "nvh264dec"]), None),
            "Grafikkort (Direct3D 12 + Direct3D 11 + NVIDIA NVDEC)"
        );
    }
}
