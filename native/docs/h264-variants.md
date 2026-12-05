# The scrub preview's H.264 decoder: three build variants

The scrub preview (`core/src/thumbs.rs`, [scrubbing.md](scrubbing.md)) decodes one H.264 keyframe at a time with
OpenH264. H.264 is covered by patents, and Cisco's royalty-free patent licence for OpenH264 covers **only the binaries
Cisco builds and distributes itself**, under the conditions of its
[binary licence](https://www.openh264.org/BINARY_LICENSE.txt) (and the [FAQ](https://www.openh264.org/faq.html)). A
build that compiles OpenH264 from source is not covered. So the decoder is picked when the app is built, with a cargo
feature of `kanal-core` (at most one; both at once stop the build with a `compile_error!` in `core/src/h264.rs`):

| Variant | Cargo feature | Decoder | Use it for |
|---|---|---|---|
| **local** | `h264-source` (both apps' default) | OpenH264 compiled in from source (`openh264-sys2` `source`, decoder only; C++, so libc++ comes along on the TV) | Your own builds, for personal use |
| **desktop distribution** | `h264-cisco` | Cisco's own prebuilt library, downloaded from Cisco by the app when the user switches the preview on, checked against a pinned sha256, loaded at run time; nothing of OpenH264 in the binary | macOS builds handed to others |
| **TV distribution** | none | No decoder: the preview is off and the scrub card shows the time only (as for a title without I-frame playlists); scrubbing and its seek work as always | IPKs handed to others |

The binary says which it is: each app logs `h264::banner()` at start, and its tag `[kanal-h264=source|cisco|none]` is in
the binary, which `scripts/package.ts` and `desktop/scripts/bundle.sh` check before packing.

## Building each

```sh
# TV app, local (a personal build)
cd native
cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.28
bun scripts/package.ts                 # -> dist/dk.kanal.tv_<version>_arm.ipk

# TV app, distribution: no decoder (its own target dir, so the two binaries do not overwrite each other)
cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.28 --no-default-features --features sdl3 --target-dir target/dist
bun scripts/package.ts --dist          # -> dist/dk.kanal.tv_<version>_arm-dist.ipk

# Desktop app, local
cd desktop
cargo build --release                  # (or scripts/remote-build.sh)
scripts/bundle.sh                      # -> dist/Kanal-macos.zip

# Desktop app, distribution: Cisco's OpenH264
cargo build --release --no-default-features --features h264-cisco   # (or scripts/remote-build.sh --dist)
scripts/bundle.sh --dist               # -> dist/Kanal-macos-dist.zip

# Every variant compiles (cargo check, host only), and both decoders at once fail as they should
native/scripts/h264-variants.sh
```

Each variant has its own notices file, generated and checked by `scripts/licenses.ts` (`tv`, `tv-dist`, `desktop`,
`desktop-dist`, or `all`) from its own feature set and the `#if` blocks of `licenses/components-*.txt`:

- local: OpenH264's BSD-2-Clause notice and its patent note; on the TV also libc++, libc++abi, libunwind (C++ runtime).
- TV distribution: no OpenH264, no `openh264-sys2`, no C++ runtime; a note why there is no decoder.
- desktop distribution: no compiled-in OpenH264; `openh264-sys2` (bindings only), `sha2`, `bzip2`/`libbz2-rs-sys` and
  `libloading` as crates; Cisco's attribution and Cisco's binary licence text in full (`licenses/openh264-cisco-binary-license.txt`).

## Cisco's conditions and how the desktop distribution build meets them

From [BINARY_LICENSE.txt](https://www.openh264.org/BINARY_LICENSE.txt) (v1.0) and the FAQ:

1. *The Cisco-provided binary is separately downloaded to the end user's device, not integrated into or combined with
   third-party software before.* The app ships without it; it downloads `libopenh264-2.7.0-mac-arm64.dylib.bz2` (or the
   platform's file, `h264::cisco::BLOBS`) from `https://ciscobinary.openh264.org/` itself, on the user's machine, only
   after the user said yes. It is kept in `~/Library/Application Support/dk.kanal.desktop/openh264/`.
2. *The end user can enable, disable and re-enable its use.* The first scrub asks (Ja, hent / Nej tak), and
   Indstillinger has **Forhåndsvisning ved spoling (OpenH264 fra Cisco)**: Til / Fra. Off takes effect at once and the
   library is not loaded at the next start; on again loads the kept file (or downloads it again).
3. *Where the user controls it, the app shows "OpenH264 Video Codec provided by Cisco Systems, Inc."* Under the
   setting, in the question, and in Om.
4. *The licence text is reproduced where licensing information is presented.* `THIRD-PARTY-NOTICES.txt` in the bundle
   (`THIRD-PARTY-NOTICES-desktop-dist.txt`) carries the whole of BINARY_LICENSE.txt; Om points to it.

Integrity: the unpacked file must have the pinned sha256 (the hashes openh264-sys2 0.9.10 lists as well-known, and
checked against the real download for macOS arm64) before it is written into place, and again at every start before it
is loaded. 2.7.0 is the release openh264-sys2's bindings are generated from; the loader also checks the library says it
is 2.7. Cisco's dylib is signed by Cisco, so the hardened runtime's library validation would refuse it: the distribution
bundle (and only it) is signed with `com.apple.security.cs.disable-library-validation`
(`desktop/packaging/macos/dist.entitlements`, applied by `bundle.sh --dist`).

## Why the TV distribution build has no decoder

Cisco's 32-bit ARM Linux libraries (`libopenh264-2.6.0-linux-arm.8.so`, and 2.5.0 / 2.4.1 `linux-arm.7`) need
`GLIBC_2.34` and `libstdc++.so.6`; the LG CX runs webOS 5 with glibc 2.28, so they cannot load there, and a self-built
OpenH264 is not covered by Cisco's licence. `h264::cisco::blob()` has no armv7 entry for the same reason.

Not built, a possible later option: the TV's own hardware decoder, through the media pipeline the player already uses
(`com.webos.media`), decoding single keyframes into a texture. That decoder is part of the TV's firmware, so the app
would ship no codec at all. It needs a pipeline that hands back decoded pictures rather than drawing them in a video plane, which the current player
code does not do; until then a distribution IPK scrubs with the time only.
