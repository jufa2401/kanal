//! The scrub preview's H.264 decoder, chosen when the app is built (one of these cargo features, or none;
//! docs/h264-variants.md):
//!
//! - `h264-source`: OpenH264 compiled from source into the binary (`openh264-sys2`'s `source`, the decoder only).
//!   Personal builds: Cisco's royalty-free patent licence covers only the binaries Cisco builds, so a binary with
//!   this compiled in is not for handing out.
//! - `h264-cisco`: Cisco's own prebuilt OpenH264 library (`cisco`), downloaded from Cisco by the app when the user
//!   switches the preview on, checked against a pinned sha256 and loaded at run time. Nothing of OpenH264 is in the
//!   binary. The desktop app's distribution builds.
//! - neither: no decoder. The preview is off (`thumbs::Preview` says `Absent` and fetches nothing) and the scrub card
//!   shows the time only, as it does for a title without I-frame playlists. The TV app's distribution builds: Cisco's
//!   ARM Linux library needs glibc 2.34, webOS 5 has 2.28.

#[cfg(all(feature = "h264-source", feature = "h264-cisco"))]
compile_error!("the cargo features `h264-source` and `h264-cisco` exclude each other: pick one H.264 decoder, or none");

#[cfg(feature = "h264-cisco")]
pub mod cisco;

/// The decoder this build has: "source", "cisco" or "none"
pub const VARIANT: &str = if cfg!(feature = "h264-source") {
    "source"
} else if cfg!(feature = "h264-cisco") {
    "cisco"
} else {
    "none"
};

/// The startup log line naming the decoder. Its `[kanal-h264=…]` tag is how the packaging scripts tell a binary's
/// variant without running it (`grep -a`), so the apps log it at start (which keeps it in the binary).
pub fn banner() -> &'static str {
    if cfg!(feature = "h264-source") {
        "scrub preview: OpenH264 compiled in from source [kanal-h264=source]"
    } else if cfg!(feature = "h264-cisco") {
        "scrub preview: Cisco's OpenH264 library, downloaded when switched on [kanal-h264=cisco]"
    } else {
        "scrub preview: no H.264 decoder in this build, the scrub card shows the time only [kanal-h264=none]"
    }
}

/// Whether a keyframe can be decoded now: always with `h264-source`, with `h264-cisco` once the user has switched it
/// on and Cisco's library is loaded, never without a decoder
pub fn available() -> bool {
    #[cfg(feature = "h264-source")]
    {
        true
    }
    #[cfg(all(feature = "h264-cisco", not(feature = "h264-source")))]
    {
        cisco::ready()
    }
    #[cfg(not(any(feature = "h264-source", feature = "h264-cisco")))]
    {
        false
    }
}

/// No decoder in this build
#[cfg(not(any(feature = "h264-source", feature = "h264-cisco")))]
pub fn decode(_annex_b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    Err("no H.264 decoder in this build".into())
}

/// Creating and destroying a decoder: the compiled-in OpenH264's functions, called directly (`openh264-sys2`, not the
/// `openh264` crate, whose API table also links the encoder: ~330 KB on armv7)
#[cfg(feature = "h264-source")]
mod api {
    use openh264_sys2 as sys;
    use std::os::raw::c_long;

    pub unsafe fn create(out: *mut *mut sys::ISVCDecoder) -> c_long {
        // SAFETY: the caller passes a valid out pointer
        unsafe { sys::source::APILoader::WelsCreateDecoder(out) }
    }

    pub unsafe fn destroy(dec: *mut sys::ISVCDecoder) {
        // SAFETY: the caller passes a decoder from `create`, once
        unsafe { sys::source::APILoader::WelsDestroyDecoder(dec) }
    }
}

/// ... or the loaded Cisco library's (none loaded: no decoder)
#[cfg(all(feature = "h264-cisco", not(feature = "h264-source")))]
mod api {
    use openh264_sys2 as sys;
    use std::os::raw::c_long;

    pub unsafe fn create(out: *mut *mut sys::ISVCDecoder) -> c_long {
        match super::cisco::loaded() {
            // SAFETY: the library was checked against its pinned hash and has the symbol (`cisco::load_verified`)
            Some(lib) => unsafe { lib.WelsCreateDecoder(out) },
            None => -1,
        }
    }

    pub unsafe fn destroy(dec: *mut sys::ISVCDecoder) {
        // A decoder exists only when the library was loaded, which is never unloaded
        if let Some(lib) = super::cisco::loaded() {
            // SAFETY: a decoder from `create`, destroyed once
            unsafe { lib.WelsDestroyDecoder(dec) }
        }
    }
}

/// One H.264 keyframe (Annex B, led by its SPS/PPS) to RGBA: (width, height, pixels)
#[cfg(any(feature = "h264-source", feature = "h264-cisco"))]
pub fn decode(annex_b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    use openh264_sys2 as sys;
    use std::os::raw::{c_int, c_void};
    use std::ptr::null_mut;

    struct Dec(*mut sys::ISVCDecoder);
    impl Drop for Dec {
        fn drop(&mut self) {
            // SAFETY: created by WelsCreateDecoder and not freed elsewhere; Uninitialize is valid after a failed
            // Initialize too (OpenH264's own wrapper does the same)
            unsafe {
                if let Some(un) = (**self.0).Uninitialize {
                    un(self.0);
                }
                api::destroy(self.0);
            }
        }
    }
    let len = c_int::try_from(annex_b.len()).map_err(|_| "keyframe too big")?;
    if len == 0 {
        return Err("empty keyframe".into());
    }
    let mut raw: *mut sys::ISVCDecoder = null_mut();
    // SAFETY: the out pointer is valid; a non-zero result or null leaves nothing to free
    if unsafe { api::create(&mut raw) } != 0 || raw.is_null() {
        return Err("decoder: not created".into());
    }
    let dec = Dec(raw);
    // SAFETY: `dec.0` points at the decoder's vtable pointer for as long as `dec` lives; every buffer passed below
    // outlives its call, and the picture's planes are read before the decoder is dropped
    unsafe {
        let vt = &**dec.0;
        let params = sys::SDecodingParam {
            pFileNameRestructed: null_mut(),
            uiCpuLoad: 0,
            uiTargetDqLayer: 0,
            eEcActiveIdc: 0,
            bParseOnly: false,
            sVideoProperty: sys::SVideoProperty { size: 0, eVideoBsType: 0 },
        };
        if let Some(set) = vt.SetOption {
            let mut quiet: c_int = sys::WELS_LOG_QUIET as c_int;
            set(dec.0, sys::DECODER_OPTION_TRACE_LEVEL, (&raw mut quiet).cast::<c_void>());
        }
        if (vt.Initialize.ok_or("no Initialize")?)(dec.0, &params) != 0 {
            return Err("decoder: not initialised".into());
        }
        let mut dst = [null_mut::<u8>(); 3];
        let mut info: sys::SBufferInfo = std::mem::zeroed();
        let state = (vt.DecodeFrameNoDelay.ok_or("no DecodeFrameNoDelay")?)(dec.0, annex_b.as_ptr(), len, dst.as_mut_ptr(), &mut info);
        if state != 0 {
            return Err(format!("decode: state {state:#x}"));
        }
        // A decoder that holds the picture back gives it on flush
        if info.iBufferStatus != 1 {
            if let Some(flush) = vt.FlushFrame {
                flush(dec.0, dst.as_mut_ptr(), &mut info);
            }
        }
        if info.iBufferStatus != 1 || dst.iter().any(|p| p.is_null()) {
            return Err("no picture".into());
        }
        let b = info.UsrData.sSystemBuffer;
        let (w, h) = (b.iWidth.max(0) as usize, b.iHeight.max(0) as usize);
        let (ys, uvs) = (b.iStride[0].max(0) as usize, b.iStride[1].max(0) as usize);
        if w == 0 || h == 0 || ys < w || uvs < w.div_ceil(2) {
            return Err(format!("odd picture {w}x{h}"));
        }
        let y = std::slice::from_raw_parts(dst[0], ys * h);
        let u = std::slice::from_raw_parts(dst[1], uvs * h.div_ceil(2));
        let v = std::slice::from_raw_parts(dst[2], uvs * h.div_ceil(2));
        Ok((w as u32, h as u32, crate::thumbs::i420_to_rgba(y, u, v, w, h, ys, uvs)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variant_is_the_built_feature_and_the_banner_names_it() {
        assert_eq!(VARIANT, if cfg!(feature = "h264-source") { "source" } else if cfg!(feature = "h264-cisco") { "cisco" } else { "none" });
        assert!(banner().contains(&format!("[kanal-h264={VARIANT}]")), "{}", banner());
    }

    #[cfg(not(any(feature = "h264-source", feature = "h264-cisco")))]
    #[test]
    fn without_a_decoder_nothing_is_available_and_decode_says_so() {
        assert!(!available());
        assert_eq!(decode(&[0, 0, 0, 1, 0x65]).unwrap_err(), "no H.264 decoder in this build");
    }

    #[cfg(feature = "h264-source")]
    #[test]
    fn the_source_decoder_is_always_there() {
        assert!(available());
    }

    #[cfg(feature = "h264-cisco")]
    #[test]
    fn the_cisco_decoder_is_absent_until_loaded() {
        // Nothing is downloaded or loaded in unit tests
        assert!(!available());
        assert_eq!(decode(&[0, 0, 0, 1, 0x65, 1, 2, 3]).unwrap_err(), "decoder: not created");
    }
}
