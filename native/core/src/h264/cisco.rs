//! Cisco's OpenH264 library for `h264-cisco` builds (the desktop app's distribution builds). Cisco pays the H.264
//! patent royalties (MPEG LA's AVC pool) only for the binaries it builds itself, and only under the conditions of
//! https://www.openh264.org/BINARY_LICENSE.txt, which this module and the app follow:
//!
//! 1. The binary is downloaded separately to the user's machine, from Cisco (ciscobinary.openh264.org), by the app at
//!    the user's request; it is never part of the app or its package.
//! 2. The user can enable, disable and re-enable its use: the app asks before the first download and has a switch in
//!    its settings (`enable` / `disable`; off means not used, and not loaded at the next start).
//! 3. Where the user controls it, the app shows `ATTRIBUTION` ("OpenH264 Video Codec provided by Cisco Systems, Inc.").
//! 4. The licence text is reproduced where the app's licence information is (THIRD-PARTY-NOTICES.txt of the
//!    distribution build, native/licenses/openh264-cisco-binary-license.txt).
//!
//! The file is the one release this build's bindings fit (openh264-sys2 0.9.10 is generated from OpenH264 2.7.0),
//! pinned by its sha256 (the same hashes openh264-sys2 lists as well-known): it is downloaded bzip2-compressed,
//! unpacked, checked and kept in `<data dir>/openh264/`; at every start it is checked again before it is loaded.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use openh264_sys2::libloading::APILoader;

/// The text Cisco's licence asks for where the user switches the binary on and off
pub const ATTRIBUTION: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";
/// The release the bindings are generated from
pub const VERSION: (u32, u32) = (2, 7);
/// Cisco's download host (it serves https as well as http)
pub const BASE_URL: &str = "https://ciscobinary.openh264.org/";
/// Cisco's licence for the binary
pub const LICENSE_URL: &str = "https://www.openh264.org/BINARY_LICENSE.txt";
/// No real library is near this big (the macOS arm64 one is 1.1 MB unpacked, 0.5 MB packed)
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// One of Cisco's library files: its name unpacked (the download is `<file>.bz2`) and the sha256 of the unpacked file
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blob {
    pub file: &'static str,
    pub sha256: &'static str,
}

impl Blob {
    pub fn url(&self) -> String {
        format!("{BASE_URL}{}.bz2", self.file)
    }
}

/// The pinned files by (target_os, target_arch). macOS arm64 is checked on an M1 Mac mini (the ignored live test); the
/// others are pinned from openh264-sys2's list of well-known hashes and have not been run.
pub const BLOBS: &[(&str, &str, Blob)] = &[
    ("macos", "aarch64", Blob { file: "libopenh264-2.7.0-mac-arm64.dylib", sha256: "2e1ae3cd10c08328ca03a1f304fd2a1a2a7e5658c6d5a8582101a963f7995ef0" }),
    ("macos", "x86_64", Blob { file: "libopenh264-2.7.0-mac-x64.dylib", sha256: "31d38bcbe9348e9b44ca38dd08fa1e2af79ffce6521276449ef05e3cd39136f4" }),
    ("linux", "x86_64", Blob { file: "libopenh264-2.7.0-linux64.8.so", sha256: "1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3" }),
    ("linux", "aarch64", Blob { file: "libopenh264-2.7.0-linux-arm64.8.so", sha256: "9ac664b0154fd0868491c2a904397b8a05779874c0603b8b1f16ad15de1ffd82" }),
    ("windows", "x86_64", Blob { file: "openh264-2.7.0-win64.dll", sha256: "0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288" }),
];

/// This platform's file (None: Cisco has none we pinned, e.g. 32-bit ARM Linux, whose library needs glibc 2.34)
pub fn blob() -> Option<&'static Blob> {
    BLOBS.iter().find(|(os, arch, _)| *os == std::env::consts::OS && *arch == std::env::consts::ARCH).map(|(_, _, b)| b)
}

/// Where the library stands
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not switched on
    Off,
    /// Being downloaded (or checked and loaded)
    Fetching,
    Ready,
    /// Switched on but it failed (the reason); switching it off and on tries again
    Failed(String),
}

static LIB: OnceLock<APILoader> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static STATUS: Mutex<Status> = Mutex::new(Status::Off);

/// The loaded library while its use is switched on
pub fn loaded() -> Option<&'static APILoader> {
    if ENABLED.load(Ordering::Acquire) { LIB.get() } else { None }
}

pub fn ready() -> bool {
    loaded().is_some()
}

pub fn status() -> Status {
    STATUS.lock().unwrap().clone()
}

fn set_status(s: Status) {
    *STATUS.lock().unwrap() = s;
    crate::jobs::wake();
}

/// The user switched it on: load the kept file, or download it first (on a thread; `status` follows, and the host is
/// woken when it changes). `dir`: where the file is kept (`<data dir>/openh264`).
pub fn enable(dir: PathBuf) {
    ENABLED.store(true, Ordering::Release);
    if LIB.get().is_some() {
        set_status(Status::Ready);
        return;
    }
    {
        let mut s = STATUS.lock().unwrap();
        if *s == Status::Fetching {
            return;
        }
        *s = Status::Fetching;
    }
    crate::jobs::wake();
    std::thread::spawn(move || {
        let r = blob().ok_or_else(|| format!("Cisco has no OpenH264 library for {} {}", std::env::consts::OS, std::env::consts::ARCH)).and_then(|b| {
            let net = crate::net::Net::new();
            let path = install(&dir, b, |url| net.bytes(url, None, MAX_BYTES))?;
            load_verified(&path, b.sha256)
        });
        match r {
            Ok(lib) => {
                let _ = LIB.set(lib);
                crate::log(&format!("openh264: Cisco's library loaded ({ATTRIBUTION})"));
                set_status(if ENABLED.load(Ordering::Acquire) { Status::Ready } else { Status::Off });
            }
            Err(e) => {
                crate::log(&format!("openh264: {e}"));
                set_status(Status::Failed(e));
            }
        }
    });
}

/// The user switched it off: not used from now on (a library already loaded stays mapped until the app quits, unused;
/// the next start does not load it)
pub fn disable() {
    ENABLED.store(false, Ordering::Release);
    let mut s = STATUS.lock().unwrap();
    if *s != Status::Fetching {
        *s = Status::Off;
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Cisco's .bz2 unpacked (at most `limit` bytes)
pub fn unpack(bz2: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut out = Vec::new();
    bzip2::read::BzDecoder::new(bz2).take(limit + 1).read_to_end(&mut out).map_err(|e| format!("bzip2: {e}"))?;
    if out.len() as u64 > limit {
        return Err(format!("unpacked library is over {limit} bytes"));
    }
    Ok(out)
}

/// The library file in `dir`: the kept one when its hash is the pinned one, else downloaded with `fetch` (the URL ->
/// the .bz2's bytes), unpacked, checked and written (a temporary file renamed into place, so a half-written file is
/// never there under the library's name)
pub fn install(dir: &Path, blob: &Blob, fetch: impl FnOnce(&str) -> Result<Vec<u8>, String>) -> Result<PathBuf, String> {
    let path = dir.join(blob.file);
    if std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == blob.sha256) {
        return Ok(path);
    }
    let url = blob.url();
    crate::log(&format!("openh264: downloading {url}"));
    let packed = fetch(&url)?;
    let bytes = unpack(&packed, MAX_BYTES)?;
    let sha = sha256_hex(&bytes);
    if sha != blob.sha256 {
        return Err(format!("{url}: sha256 {sha}, not the pinned {}", blob.sha256));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(format!("{}.part", blob.file));
    std::fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// The library at `path`, loaded only when the file's sha256 is `sha256` (checked first, every time), and only when
/// it has the decoder's functions and is the release the bindings fit
pub fn load_verified(path: &Path, sha256: &str) -> Result<APILoader, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sha = sha256_hex(&bytes);
    if sha != sha256 {
        return Err(format!("{}: sha256 {sha}, not the pinned {sha256}: not loaded", path.display()));
    }
    // SAFETY: the file is the pinned build of Cisco's library for this platform (its hash was just checked); its
    // initialisers are OpenH264's own
    let lib = unsafe { APILoader::new(path) }.map_err(|e| format!("{}: cannot load: {e}", path.display()))?;
    if lib.WelsCreateDecoder.is_err() || lib.WelsDestroyDecoder.is_err() || lib.WelsGetCodecVersion.is_err() {
        return Err(format!("{}: no OpenH264 decoder functions in it", path.display()));
    }
    // SAFETY: the symbol exists (checked above) and takes no arguments
    let v = unsafe { lib.WelsGetCodecVersion() };
    if (v.uMajor, v.uMinor) != VERSION {
        return Err(format!("{}: OpenH264 {}.{}.{}, the app needs {}.{}", path.display(), v.uMajor, v.uMinor, v.uRevision, VERSION.0, VERSION.1));
    }
    Ok(lib)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::store::testutil::tempdir;

    fn bz2(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn a_file_whose_hash_is_not_the_pinned_one_is_never_loaded() {
        let dir = tempdir("cisco-bad");
        let path = dir.join("libopenh264-fake.dylib");
        std::fs::write(&path, b"not cisco's library").unwrap();
        let e = load_verified(&path, BLOBS[0].2.sha256).err().expect("refused");
        assert!(e.contains("not the pinned") && e.contains("not loaded"), "{e}");
    }

    #[test]
    fn a_file_with_the_pinned_hash_is_then_loaded() {
        // The hash matches (pinned to the fake's own), so it goes on to the loader, which refuses a file that is not
        // a library: the check came first and passed
        let dir = tempdir("cisco-pinned");
        let path = dir.join("libopenh264-fake.dylib");
        let fake = b"a fake library with a pinned hash";
        std::fs::write(&path, fake).unwrap();
        let e = load_verified(&path, &sha256_hex(fake)).err().expect("not a library");
        assert!(e.contains("cannot load"), "{e}");
        assert!(load_verified(&dir.join("missing.dylib"), &sha256_hex(fake)).is_err());
    }

    #[test]
    fn install_unpacks_checks_and_keeps_the_file() {
        let dir = tempdir("cisco-install");
        let fake = b"pretend this is libopenh264".repeat(100);
        let leaked: &'static str = Box::leak(sha256_hex(&fake).into_boxed_str());
        let blob = Blob { file: "libopenh264-test.dylib", sha256: leaked };
        let mut asked = Vec::new();
        let path = install(&dir, &blob, |url| {
            asked.push(url.to_string());
            Ok(bz2(&fake))
        })
        .unwrap();
        assert_eq!(asked, vec!["https://ciscobinary.openh264.org/libopenh264-test.dylib.bz2".to_string()]);
        assert_eq!(std::fs::read(&path).unwrap(), fake);
        assert!(!dir.join("libopenh264-test.dylib.part").exists());
        // Kept: the next start does not download again
        assert_eq!(install(&dir, &blob, |_| panic!("downloaded again")).unwrap(), path);
        // A changed file on disk is downloaded again
        std::fs::write(&path, b"tampered").unwrap();
        install(&dir, &blob, |_| Ok(bz2(&fake))).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), fake);
    }

    #[test]
    fn a_download_with_another_hash_or_no_bzip2_is_refused_and_not_kept() {
        let dir = tempdir("cisco-refused");
        let blob = Blob { file: "libopenh264-test.dylib", sha256: BLOBS[0].2.sha256 };
        let e = install(&dir, &blob, |_| Ok(bz2(b"something else"))).unwrap_err();
        assert!(e.contains("not the pinned"), "{e}");
        assert!(install(&dir, &blob, |_| Ok(b"plain bytes".to_vec())).unwrap_err().starts_with("bzip2"));
        assert!(install(&dir, &blob, |_| Err("offline".into())).unwrap_err() == "offline");
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "nothing written");
    }

    #[test]
    fn unpacking_stops_at_the_limit() {
        assert!(unpack(&bz2(&[7u8; 4096]), 1024).unwrap_err().contains("over 1024"));
        assert_eq!(unpack(&bz2(&[7u8; 1024]), 1024).unwrap().len(), 1024);
    }

    #[test]
    fn every_platform_has_one_pinned_file_on_cisco_s_host() {
        for (os, arch, b) in BLOBS {
            assert_eq!(b.sha256.len(), 64, "{os} {arch}");
            assert!(b.file.contains("2.7.0"), "{}", b.file);
            // Cisco's Windows files have no `lib` prefix
            assert!(b.url().starts_with("https://ciscobinary.openh264.org/") && b.url().ends_with(".bz2"));
            assert!(b.file.starts_with("libopenh264-2.7.0-") || (*os == "windows" && b.file.starts_with("openh264-2.7.0-")), "{}", b.file);
        }
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(blob().map(|b| b.file), Some("libopenh264-2.7.0-mac-arm64.dylib"));
        }
        if cfg!(all(target_os = "linux", target_arch = "arm")) {
            assert!(blob().is_none(), "no armv7 library: Cisco's needs glibc 2.34");
        }
    }

    #[test]
    fn switching_off_before_anything_loaded_leaves_it_off() {
        disable();
        assert_eq!(status(), Status::Off);
        assert!(!ready() && loaded().is_none());
    }

    /// Downloads Cisco's real library for this host, checks and loads it, and decodes the fixture keyframe with it.
    /// Needs the network: `cargo test -p kanal-core --no-default-features --features hlsproxy,h264-cisco
    /// --release -- --ignored cisco_live`
    #[test]
    #[ignore]
    fn cisco_live_download_load_and_decode() {
        use crate::fmp4::{self, tests::{TESTSRC, split}};
        let dir = tempdir("cisco-live");
        let b = blob().expect("a pinned library for this host");
        let net = crate::net::Net::new();
        let path = install(&dir, b, |url| net.bytes(url, None, MAX_BYTES)).unwrap();
        let lib = load_verified(&path, b.sha256).unwrap();
        let _ = LIB.set(lib);
        ENABLED.store(true, Ordering::Release);
        assert!(crate::h264::available());
        let (init, frag) = split(TESTSRC);
        let cfg = fmp4::avc_config(init).unwrap();
        let (w, h, px) = crate::h264::decode(&fmp4::annex_b(&cfg, fmp4::first_sample(frag).unwrap())).unwrap();
        assert_eq!((w, h, px.len()), (160, 90, 160 * 90 * 4));
        let first = &px[..3];
        assert!(px.chunks(4).any(|p| &p[..3] != first));
        eprintln!("cisco_live: {} ({} bytes, sha256 {}) loaded, keyframe decoded {w}x{h}", path.display(), std::fs::metadata(&path).unwrap().len(), b.sha256);
    }
}
