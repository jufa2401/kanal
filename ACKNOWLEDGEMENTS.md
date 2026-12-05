# Acknowledgements and licences

## The original: Bolli DR by aktiwers

Kanal is a Rust port and re-imagining of **[Bolli DR](https://github.com/aktiwers/bolli-dr)**, the web app by
**aktiwers** (GPL-3.0-only), and would not exist without it. The native apps reproduce its screens, key handling,
settings, subtitle and accessibility choices and the way it talks to DR's services; its TypeScript source was the model
the parity work used and was checked against ([native/PARITY.md](native/PARITY.md), which cites Bolli DR's files at
[commit efcdf04](https://github.com/aktiwers/bolli-dr/tree/efcdf04991e726bfd9cf241499e9430f65e43193)). The web app
itself is not part of this repository: it lives, under its own name, in aktiwers' repository.

Bolli DR in turn thanks the Kodi add-on for DR TV, yt-dlp, the webOS Homebrew project and Glasshouse for their work with
DR's and LG's services. The Om (About) page of both apps repeats that thanks.

## Projects Kanal learned from

The TV app talks to an LG TV's private interfaces, which LG does not document. These open-source projects measured or
published how, and the comments and docs that rely on them name them. Their code is not part of this repository: what
was taken is facts (key scancodes, event numbers, call sequences), written up in this project's own words and code.
They are GPL-3.0 like this project, so that would be allowed anyway.

| Project | What it gave | Licence |
|---|---|---|
| **[plx-native](https://github.com/plxnative/plx-native)** (PlxNative, an unofficial Plex client for LG webOS; the repository now lives at [plyn-tv/plyn](https://github.com/plyn-tv/plyn)) | The remote's LG-private scancodes (Magic Remote CH rocker 480/481, Back 482, colour keys, play/FF/RW), the layout of LG's SDL key event, the hide/unhide events (`SDL_APP_*`) and that a webOS 4 Home ribbon does not background an app, how a relaunch reaches the app. See [native/docs/lifecycle-keys.md](native/docs/lifecycle-keys.md), `native/src/misc/sdlkeys.rs`, `native/core/src/lifecycle.rs` | GPL-3.0 |
| **[ytnative](https://github.com/danzig666/ytnative)** (SmartTube for webOS, native Rust) | The recipe for calling Luna services from a native app without a window (anonymous registration, one GLib context per thread) and for handing a stream to the TV's media server (`native/src/luna.rs`, `native/src/media.rs`) | GPL-3.0 |
| **[moonlight-tv](https://github.com/mariotaku/moonlight-tv)** (mariotaku) | Evidence that webosbrew's SDL port runs on the LG CX (the reason SDL3 for webOS was tried), see [native/docs/sdl3.md](native/docs/sdl3.md) | GPL-3.0 |

Thanks to **mariotaku** and the **[webOS Homebrew](https://www.webosbrew.org) project** (Homebrew Channel, root,
[Dev Manager](https://github.com/webosbrew/dev-manager-desktop) and the other dev tools,
[SDL-webOS](https://github.com/webosbrew/SDL-webOS)): without them there is no native app on the TV at all.

## Copyright and licence

Everything in this repository is under the **GNU General Public License, version 3 only** ([LICENSE](LICENSE), the
unmodified FSF text; `license = "GPL-3.0-only"` in each Cargo.toml). GPL-3.0 allows the derivative work and requires it
to stay GPL-3.0, which is why Kanal is GPL-3.0 too.

| Part | Copyright |
|---|---|
| Kanal (`native/`, `desktop/`) | Copyright (C) 2026 jufa2401 |
| The parts derived from Bolli DR (its screens, texts, settings and behaviour as ported) | Bolli DR © aktiwers and contributors |

`LICENSE` is deliberately left as the plain GPL text: it holds no copyright line, and the FSF text may not be changed.
The copyright is stated here, in the Cargo.toml `authors`, in the notices files and in the macOS bundle's
`NSHumanReadableCopyright`; the Om page of both apps credits Bolli DR.

## Not affiliated with DR

Kanal is an independent project, not affiliated with or endorsed by DR. DR, DRTV, DR1, DR2, DR Ramasjang, TVA and the
other names, logos, programmes, images and subtitles belong to DR (Danmarks Radio); users need their own DR account, and
the apps talk to DR's public API. LG, webOS, Apple, macOS and the other product names belong to their owners. The app
icon is a drawing of our own ([desktop/scripts/make-icon.swift](desktop/scripts/make-icon.swift), the reasoning in
[desktop/docs/icon.md](desktop/docs/icon.md)): a K on a small TV screen on a petrol tile, with no letters, colours or
shapes of DR's marks.

This repository holds no DR material: no screenshots (they would show DR's programme artwork, channel logos and subtitles,
so they are kept out of the tree), and the test fixtures in `native/core/tests/fixtures/` are synthetic: made-up titles,
ids, text, image and CDN addresses in the shape of DR's API answers. Channel names (DR1, DR2, DR Ramasjang, ...), API paths
and field names stay because the apps need them to talk to DR. The apps themselves contain no DR artwork, logo, text or
video.

## Fonts, icons and other bundled assets

- **TV app:** bundles no fonts. It draws text with the TV's own `LG_Smart_UI` fonts (through fontdue, read from
  `/usr/share/fonts` at run time) and decodes WebP artwork with the TV's own libwebp, loaded at run time; with the SDL2
  fallback (below) it uses the TV's SDL2, SDL2_ttf and SDL2_image. None of those is in the IPK. Its launcher icons
  (`native/icons/`) are our own drawing (the desktop icon at the TV's two sizes).
- **Desktop app:** bundles no fonts. Its icons (`desktop/icons/`) are our own drawing. The UI's symbols come from
  [Lucide](https://lucide.dev) (ISC licence, Copyright (c) 2026 Lucide Icons and Contributors), embedded through the
  `gpui-kit-assets` crate.

## Software Kanal is built on

Every dependency is open source under its own licence; the exact versions are in `native/Cargo.lock` and
`desktop/Cargo.lock`. The inventory is generated (`cd native && bun scripts/licenses.ts tv|desktop --list`): about 90
crates in the TV binary and over 500 in the desktop app (macOS and Linux targets together), each with its declared
licence and the licence text its authors ship. All are compatible with GPL-3.0:

- permissive: MIT, Apache-2.0 (GPL-3.0-compatible, not GPL-2.0), BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, Unlicense, CC0-1.0,
  0BSD, BSL-1.0 and `Apache-2.0 WITH LLVM-exception`;
- the one copyleft licence is **MPL-2.0**, for `option-ext` (a dependency of `dirs`, desktop only), used unmodified as a
  library; MPL-2.0 section 3.3 allows combining it with GPL-3.0 code;
- `CDLA-Permissive-2.0` for the Mozilla root certificates in `webpki-roots` (data);
- `self_cell` offers `Apache-2.0 OR GPL-2.0-only`: Apache-2.0 is the one used; `ryu` offers `Apache-2.0 OR BSL-1.0`;
- `ring` (`Apache-2.0 AND ISC`, with BoringSSL parts) and `rustls`/`webpki` (HTTPS): no OpenSSL-licensed code.

`licenses.ts --check` fails on any licence that is not on that list, so a new dependency with a GPL-incompatible
licence stops the build. Notably:

- **[GPUI](https://github.com/zed-industries/zed)** (Zed Industries; Apache-2.0, as `gpui-pre`) with
  **[GPUI Kit](https://github.com/longbridge/gpui-kit)** and gpui-component (Longbridge; Apache-2.0): the desktop UI.
- **[SDL3](https://libsdl.org)** (zlib licence, Copyright (C) 1997-2026 Sam Lantinga), as built for webOS by the webOS
  Homebrew project ([SDL-webOS](https://github.com/webosbrew/SDL-webOS) `release-3.4.16-webos.6`): the TV UI, linked
  statically into the TV app, together with the third-party code inside it (SDL's libm from Sun Microsystems, stb_image,
  miniz, yuv_rgb by Adrien Descamps, HIDAPI, X Consortium keysym tables and the Wayland protocol code of Kristian
  Høgsberg, Red Hat, Collabora and others: notices in the TV notices file). When SDL3 does not start, the app falls back
  to the TV's own **SDL2** (zlib), loaded at run time. Text on the SDL3 path is drawn by **fontdue** (MIT OR Apache-2.0 OR Zlib), JPEG and PNG artwork decoded by
  **zune-jpeg** (MIT OR Apache-2.0 OR Zlib) and **png** (MIT OR Apache-2.0).
- **[OpenH264](https://github.com/cisco/openh264)** (BSD-2-Clause, Copyright (c) 2013, Cisco Systems): decodes the scrub
  preview's keyframes, through the **openh264-sys2** crate (BSD-2-Clause). H.264 is patented, and Cisco's royalty-free
  patent licence covers only the OpenH264 binaries Cisco builds and distributes, so which OpenH264 an app has depends on
  the build ([native/docs/h264-variants.md](native/docs/h264-variants.md)): the local builds (personal use) compile it
  from source, decoder only, which that licence does not cover; the desktop distribution build has none compiled in and
  lets the user download Cisco's own binary from Cisco ("OpenH264 Video Codec provided by Cisco Systems, Inc.", under
  [Cisco's binary licence](https://www.openh264.org/BINARY_LICENSE.txt)); the TV distribution build has no decoder. In
  the TV's local build the C++ parts also bring **libc++, libc++abi, libunwind and compiler-rt** (LLVM, `Apache-2.0 WITH
  LLVM-exception`), linked statically by **Zig**'s toolchain (MIT).
- **[webOS Homebrew](https://www.webosbrew.org)** and its Homebrew Channel: root access and installing native apps on the TV.
- **[GStreamer](https://gstreamer.freedesktop.org)** (LGPL-2.1+, used through gstreamer-rs, MIT/Apache-2.0) on Linux;
  **AVFoundation** on macOS (the system's).
- **[rustls](https://github.com/rustls/rustls)** and **[ureq](https://github.com/algesten/ureq)**: HTTPS. RustCrypto's
  `aes`, `cbc` (MIT OR Apache-2.0; AES-128 HLS: the TV's decrypting proxy and both apps' scrub previews) and `aes-gcm`
  (the desktop's sealed login).
- `tiny_http`, `m3u8-rs`, `jiff`, `qrcodegen`, `serde`, `url`, `libloading`; on the desktop `objc2`, `keyring`,
  `souvlaki` (MPRIS), `keepawake`, `dirs`, and, in the tests, `insta` and `proptest`.
- **[Bun](https://bun.sh)**, **[Zig](https://ziglang.org)** and **cargo-zigbuild** build the TV app's IPK;
  **cargo-packager** packs the desktop app. They are tools: nothing of Bun or cargo-packager is in the apps.
- The icon set **[Lucide](https://lucide.dev)** (above).

## Third-party notices and the source

The licence notices of everything compiled in are generated, one file per app and build variant, and ship with it:

- [THIRD-PARTY-NOTICES-tv.txt](THIRD-PARTY-NOTICES-tv.txt) (`-tv-dist.txt`): in the IPK next to the binary (`THIRD-PARTY-NOTICES.txt`);
- [THIRD-PARTY-NOTICES-desktop.txt](THIRD-PARTY-NOTICES-desktop.txt) (`-desktop-dist.txt`): in the macOS app (`Contents/Resources/THIRD-PARTY-NOTICES.txt`).

Each has the components that are not Rust crates (OpenH264, SDL3 and what is inside it, the C++ runtime, Lucide), the
list of crates with their licences and every licence text with the crates that use it. `cd native && bun scripts/licenses.ts
<tv|tv-dist|desktop|desktop-dist|all> --write` regenerates them, `--check` fails when they are stale (`scripts/package.ts`
and `desktop/scripts/bundle.sh` run it), `bun scripts/sdl3-notices.ts` refreshes SDL3's part when its pinned tag changes,
and `bun scripts/licenses.ts fetch-missing` fetches the licence text of a crate whose package ships none
(`native/licenses/upstream/`). Hand-written parts: `native/licenses/`.

The GPL-3.0 text ships as `LICENSE` in both packages, with a `SOURCE.txt` that names where the corresponding source is
(this repository, at the commit the package was built from; the same commit is in the Om page and, on the TV, in the
IPK's control file). For GPL-3.0 section 6 that is the written offer: the source is public and stays at that address.
