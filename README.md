# Kanal

*Uofficiel DR-afspiller i Rust: live-kanaler, programmer, guide og din egen DR-konto, til en rootet LG-tv (webOS), macOS og Linux.*

Kanal is an unofficial player for [DR](https://www.dr.dk)'s live channels and on-demand programmes: two native Rust
apps on one shared core. It is a Rust port and re-imagining of **[Bolli DR](https://github.com/aktiwers/bolli-dr) by
aktiwers**, a web app for LG webOS and Android TV, whose source was the model the screens were ported from
([Credits](#credits)).

Kanal is not an official DR app and is not affiliated with or endorsed by DR. You log in with your own DR account (the
app shows a code and a QR code for dr.dk/aktiver).

There are no screenshots here: every screen shows DR's programme artwork, channel logos and subtitles, which are DR's.

## Status

| | App | For | Status |
|---|---|---|---|
| [`native/`](native) | **Kanal** for TV (`kanal-tv` 0.11.0, app id `dk.kanal.tv`) | LG webOS TVs with root (Homebrew Channel) | In daily use on one LG CX (webOS 5.6.2); webosbrew's SDL3 on the GPU, the TV's SDL2 as fallback |
| [`desktop/`](desktop) | **Kanal** (`kanal` 0.9.0, bundle id `dk.kanal.desktop`) | macOS 12+ (AVPlayer); Wayland Linux (GStreamer); Windows 10/11 x86_64 (GStreamer, experimental) | macOS in daily use; Linux runs on one GNOME/NVIDIA PC (see Tested on); Windows is built on CI only, never run on Windows hardware |
| [`native/core/`](native/core) | `kanal-core` | both apps | DR's API, HLS, subtitles, login, settings, programme progress, live guide, scrub previews |

What is done, what was tested where and what is still open: [native/PARITY.md](native/PARITY.md) (TV) and
[desktop/README.md](desktop/README.md).

## Tested on

| Device | System | App | What ran |
|---|---|---|---|
| LG OLED65CX6LA (2020, board O20_DVB_EU) | webOS TV 5.6.2, firmware 04.64.00, rooted with Homebrew Channel 0.8.0 | TV app | Daily use: live channels, on-demand playback, series navigation, scrub previews, DR login; SDL3 on the GPU (OpenGL ES 2, vsync; 1920x1080 UI on the 3840x2160 120 Hz panel) |
| MacBook Pro 16" 2021 (MacBookPro18,2), Apple M1 Max, 64 GB | macOS 27.2.1 | desktop app | Daily use incl. DR login, live and on-demand, PiP, media keys |
| Mac mini (Macmini9,1), Apple M1, 8 GB | macOS 27.2.1 | desktop app | Build/test host, screenshots, scrubbing and memory checks (logged out) |
| Desktop PC, AMD Ryzen 5 3600X, NVIDIA GeForce RTX 3060 Ti, 2560x1440 165 Hz | CachyOS, GNOME Shell 51.2 on Wayland, NVIDIA 580xx then 620.85 (open), GStreamer 1.28.9 | desktop app | Built natively and run in the GNOME session: live and on-demand (incl. AES-128) in a window and full screen, the Live box, 0 dropped frames; Videoafkodning (NVDEC vs software H.264, with power measurements); MPRIS, keep-awake, Secret Service login store (logged out, no DR login yet) |

Other webOS versions/models: untested (the app needs root/Homebrew Channel; SDL3 falls back to the TV's SDL2 if it can't start).

## Features

The user interface is in Danish, like DR's.

- **Live:** DR1, DR2, DR Ramasjang, TVA Live and DRTV Ekstra, as a channel list with a preview or as a guide; watch live or from the start of a programme.
- **Forside, Kategorier, Børn and Søg:** browse and search DR's catalogue.
- **Konto:** log in with your DR account. **Se videre** and **Min liste** are your own, kept in sync with DR.
- **Series:** Fortsæt on the programme page, episodes checked off as you watch them, an episode shelf in the player and the next episode after the current one.
- **Mere som dette:** logged in, a row of related titles under a programme page.
- **Min liste:** a plus/check button on the programme page adds or removes the title; **Markér som set / ikke set** on episodes and titles (held OK on the TV, right-click or `i` on the desktop).
- **Playback:** resume where you stopped, subtitles and DR's accessibility versions, quality choice. **Scrubbing** moves a target marker in growing steps with a picture of the scene over it (decoded from DR's keyframe playlist), then makes one seek.
- **TV:** made for the LG remote (arrows, OK, colour keys, GUIDE, CH +/–); with the Google TV remote setting a held OK opens the info panel.
- **Desktop:** media keys and Now Playing (macOS; MPRIS on Linux), picture in picture (macOS), matching the display's refresh rate to the video, and the login sealed with a key in the macOS Keychain or the Secret Service.
- **Om (Indstillinger):** version, the commit the app was built from, credits.

## Install

The [GitHub releases](https://github.com/jufa2401/kanal/releases) carry the TV app (tag `tv-v<version>`) and, from TV
0.12.2 / desktop 0.10.2 on, the desktop app's distribution builds for macOS (Apple silicon) and Linux (x86_64) beside it,
each with a `.sha256` (from the first tag after the Windows build was added, also an experimental Windows x86_64 zip). You can also build any of them yourself ([Build from source](#build-from-source)).

### LG webOS TV (rooted)

The TV app is a native ARM binary, so the TV must be rooted with the [webOS Homebrew project](https://www.webosbrew.org)
(Homebrew Channel). It was written for webOS 5.6.2 on an LG CX; other models and versions may or may not work.

1. **Homebrew Channel (updates included):** in the Homebrew Channel open Settings › Repositories, add
   `https://github.com/jufa2401/kanal/releases/latest/download/repo.json`, then install and update **Kanal** from the list.
   The release carries the distribution build (no H.264 decoder: the scrub card shows the time only, see
   [h264-variants](native/docs/h264-variants.md)), its `.sha256` and that `repo.json`. For the build with the scrub preview,
   build the IPK yourself: `native/dist/dk.kanal.tv_<version>_arm.ipk`.
2. Or install an IPK by hand like any Homebrew IPK: with [Dev Manager](https://github.com/webosbrew/dev-manager-desktop) from the webOS
   Homebrew project, `ares-install` from LG's webOS CLI, or the Homebrew Channel's install service with a URL and sha256.
3. Open **Kanal** from the launcher. Log in under **Konto**.

Its data (login, settings, resume positions) stays on the TV in `/media/developer/dk.kanal.tv-data/` (the app runs as a
jailed user that cannot write `$HOME`). Its log is `/tmp/kanal-tv.log`.

**Coming from an earlier build:** Kanal installs beside the app it replaces (the TV app's earlier id, or Bolli DR's
native app). At its first start it copies that app's data, login included, from the newest place it finds (the earlier
id's `/media/developer/<id>-data`, then its older `/tmp` dir, then Bolli DR's) and renames the stored keys; the old dir
is left as it was. Remove the old app once Kanal has kept your login.

### macOS

1. Download `Kanal-<version>-macos-arm64.zip` from the release (or build and package it: `desktop/dist/Kanal-macos.zip`).
2. Unzip it and move **Kanal.app** to Applications.
3. The app is not notarised (and signed ad hoc unless you sign it with your own identity). On the first start,
   right-click › Open, or run `xattr -dr com.apple.quarantine "Kanal.app"`.

Data: `~/Library/Application Support/dk.kanal.desktop`; log: `~/Library/Logs/Kanal/kanal.log`. An earlier build's data
dir (the previous bundle id, or Bolli DR's `org.bolli.dr.desktop`) is copied at the first start, without the login: that
was sealed with a key in the other app's Keychain item, which Kanal never reads (macOS would ask for your password), so
you log in once more.

### Linux (Wayland)

Download `kanal-<version>-linux-x86_64.tar.gz` from the release, unpack it and run `./install.sh` in it (or build it on
the machine, below, and run `desktop/scripts/install-linux.sh`). It installs for the current user: `~/.local/bin/kanal`, a
launcher `~/.local/share/applications/dk.kanal.desktop.desktop` and the icons. Needs Wayland, Vulkan and GStreamer 1.22
or newer with the base, good (hlsdemux2), bad (waylandsink) and libav plugins; the release binary needs the glibc the
release notes name (a recent distribution), else build it yourself. Data: `~/.local/share/dk.kanal.desktop`
(an earlier build's dir is copied at the first start, the login included); log: `~/.local/state/dk.kanal.desktop/kanal.log`
when started from the launcher. `cargo packager --release --formats deb,appimage` is configured in
[desktop/Cargo.toml](desktop/Cargo.toml) but has never been run.

### Windows (experimental)

Built by GitHub Actions ([`.github/workflows/build-windows.yml`](.github/workflows/build-windows.yml)) and not yet run
on Windows hardware: expect rough edges. Download `Kanal-<version>-windows-x86_64.zip` from the release (or the
workflow run's artifact), unzip the whole folder anywhere and run `kanal.exe`; it carries GStreamer's runtime beside
the exe, nothing else to install. It is not code-signed, so SmartScreen warns the first time: More info › Run anyway.
F11 toggles full screen. Data: `%APPDATA%\dk.kanal.desktop`; log and GStreamer's plugin cache:
`%LOCALAPPDATA%\dk.kanal.desktop`; the key that seals the DR login: the Credential Manager. No media keys yet.

## Build from source

**DR login:** the OAuth client id of DR's TV login is not in the source. Set `KANAL_DR_CLIENT_ID` when building: it is
compiled in (the TV app has no environment of its own); the desktop app also reads it when it starts, which overrides the
compiled-in one. Without it both apps work logged out (live, programmes, guide) and the login page says that DR login
is not configured. `desktop/scripts/remote-build.sh` passes it on to the build host.

### TV app

Needs [rustup](https://rustup.rs), [Zig](https://ziglang.org) (0.17.1 here; it is also the C++ compiler for OpenH264 and
brings the static libc++), [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and [Bun](https://bun.sh), and a
network connection the first time: `build.rs` runs `scripts/fetch-sdl3.ts`, which downloads webosbrew's SDL3 for webOS
(`release-3.4.16-webos.6`, checked against a pinned sha256) into `native/vendor/sdl3`. Or set `SDL3_DIR` to a copy.

```sh
rustup target add armv7-unknown-linux-gnueabi
cd native
cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.28   # the LG CX has glibc 2.28
bun scripts/package.ts                                               # -> dist/dk.kanal.tv_<version>_arm.ipk
# a build to hand to others: no H.264 decoder (see "Which H.264 decoder" below)
cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.28 --no-default-features --features sdl3 --target-dir target/dist
bun scripts/package.ts --dist                                        # -> dist/dk.kanal.tv_<version>_arm-dist.ipk
cargo test --release --workspace                                     # host tests of core and the TV app, no TV needed
bun test scripts                                                     # the packaging scripts' and the notices' tests
scripts/h264-variants.sh                                             # compile checks of the decoder variants
```

Use rustup's toolchain, not a package manager's `rustc` (it has no armv7 standard library). The host tests compile
OpenH264 (C++) with the system compiler. The TV's own SDL2, SDL2_ttf, SDL2_image and libwebp are loaded at run time (the
SDL2 fallback and the artwork), so they are not shipped; the IPK holds the binary, the icons, `LICENSE`,
`THIRD-PARTY-NOTICES.txt` and `SOURCE.txt`.

`scripts/package.ts` stops when `THIRD-PARTY-NOTICES-tv.txt` (`-tv-dist.txt` with `--dist`) no longer matches
`Cargo.lock`: regenerate them with `bun scripts/licenses.ts all --write` (see [ACKNOWLEDGEMENTS.md](ACKNOWLEDGEMENTS.md)).

### Releasing the TV app

Bump `version` in `native/Cargo.toml` (and run the checks), push, then tag that commit and push the tag:

```sh
git tag tv-v<version> && git push origin tv-v<version>
```

[`.github/workflows/release-tv.yml`](.github/workflows/release-tv.yml) checks that the tag matches `native/Cargo.toml`,
cross-builds the distribution IPK (the steps above), and creates the GitHub release with
`dk.kanal.tv_<version>_arm-dist.ipk`, its `.sha256` and `repo.json`, the Homebrew Channel repository
(`https://github.com/jufa2401/kanal/releases/latest/download/repo.json`: it always describes the newest release, so the
Homebrew Channel shows the update). The build needs the repository secret `KANAL_DR_CLIENT_ID` (the DR client id above);
`gh secret set KANAL_DR_CLIENT_ID -R jufa2401/kanal`.

The Windows zip is attached by [`.github/workflows/build-windows.yml`](.github/workflows/build-windows.yml) on the same
tag. The macOS and Linux desktop builds are added to that release by hand (bump `version` in `desktop/Cargo.toml` first), both the
distribution variant (`--no-default-features --features h264-cisco`) with `KANAL_DR_CLIENT_ID` set:

```sh
desktop/scripts/remote-build.sh build --dist && desktop/scripts/bundle.sh --dist   # macOS: dist/Kanal-macos-dist.zip
cd desktop && scripts/build-linux-release.sh   # Linux, with Docker: Debian 12 container (glibc 2.36) -> dist/kanal-<version>-linux-x86_64.tar.gz
gh release upload tv-v<version> <files and their .sha256>
```

### Desktop app

```sh
cd desktop
cargo build --release          # target/release/kanal
cargo test --release
scripts/bundle.sh              # macOS: dist/Kanal.app and dist/Kanal-macos.zip (needs cargo-packager, Bun)
scripts/install-linux.sh       # Linux: install the release build for this user
# a build to hand to others: Cisco's OpenH264, downloaded by the user (see "Which H.264 decoder" below)
cargo build --release --no-default-features --features h264-cisco
scripts/bundle.sh --dist       # -> dist/Kanal-macos-dist.zip
```

It is its own Cargo workspace. GPUI is heavy to compile (several GB of free memory), and OpenH264 (scrub previews) needs
a C++ compiler (Xcode's command line tools on macOS). Linux needs the development packages for Wayland, xkbcommon,
Vulkan, fontconfig, freetype and GStreamer. `scripts/bundle.sh` checks that the licence notices are current, puts
`LICENSE`, the notices and `SOURCE.txt` in the bundle and signs it: with `KANAL_SIGNING_IDENTITY` (and
`KANAL_SIGNING_KEYCHAIN`) if set, else ad hoc. `scripts/remote-build.sh` is an optional helper that builds on another
machine over ssh (`KANAL_BUILD_HOST`). Personal settings like these can live in a `kanal-local.env` next to the checkout
(the scripts source it if present; never committed).

**Windows (experimental)**: Rust's MSVC toolchain (Visual Studio Build Tools with the C++ workload) and GStreamer's
MSVC x86_64 installer from [gstreamer.freedesktop.org](https://gstreamer.freedesktop.org/data/pkg/windows/) (1.28,
the "Runtime and development headers" type, into `C:\gstreamer\1.0\msvc_x86_64`). Then, in PowerShell:

```powershell
$env:PKG_CONFIG_PATH = "C:\gstreamer\1.0\msvc_x86_64\lib\pkgconfig"   # and C:\gstreamer\1.0\msvc_x86_64\bin on PATH
cd desktop
cargo build --release --no-default-features --features h264-cisco
cargo test --release --no-default-features --features h264-cisco
pwsh scripts/package-windows.ps1   # -> dist\Kanal-<version>-windows-x86_64.zip, GStreamer's runtime beside kanal.exe
```

`pkg-config` comes with GStreamer's development files, or from `choco install pkgconfiglite`. The CI workflow does
exactly this on every push to `feat/windows` and on each `tv-v*` tag, which it attaches the zip and its `.sha256` to.

### Which H.264 decoder for the scrub preview

The scrub preview decodes keyframes with OpenH264, and H.264 is patented: Cisco's royalty-free patent licence covers
only the OpenH264 binaries Cisco builds itself. So each app builds in one of these variants
([native/docs/h264-variants.md](native/docs/h264-variants.md)):

- **Local** (the default, cargo feature `h264-source`): OpenH264 compiled in from source. For your own use; don't hand
  these builds to others.
- **Desktop distribution** (`--no-default-features --features h264-cisco`, `bundle.sh --dist`): no OpenH264 in the app.
  At the first scrub it asks whether to download Cisco's own OpenH264 library from Cisco; it checks the file against a
  pinned sha256 and loads it. Indstillinger has the switch (*Forhåndsvisning ved spoling (OpenH264 fra Cisco)*) with
  Cisco's attribution, and the notices carry Cisco's binary licence, as that licence asks.
- **TV distribution** (`--no-default-features --features sdl3`, `package.ts --dist`): no decoder; scrubbing works and
  its card shows the time only. Cisco's ARM Linux library needs glibc 2.34, which webOS 5 (2.28) does not have.

## Repository layout

| Path | What |
|---|---|
| `native/` | The TV app (SDL3 UI with the TV's SDL2 as fallback, the TV's media server, a local decrypting HLS proxy), [PARITY.md](native/PARITY.md) and [docs/](native/docs); `native/scripts/` has packaging, the SDL3 download, the TV smoke test and the licence tooling |
| `native/core/` | `kanal-core`, shared by both apps ([README](native/core/README.md)) |
| `desktop/` | The GPUI desktop app ([README](desktop/README.md), [video notes](desktop/docs/video.md), [app icon](desktop/docs/icon.md)) |

## Licence and source

[GPL-3.0-only](LICENSE), like Bolli DR. Kanal is © 2026 jufa2401; the parts derived from Bolli DR are Bolli DR © aktiwers
and contributors. Details and third-party licences: [ACKNOWLEDGEMENTS.md](ACKNOWLEDGEMENTS.md); the notices of every
compiled-in library are in [THIRD-PARTY-NOTICES-tv.txt](THIRD-PARTY-NOTICES-tv.txt) and
[THIRD-PARTY-NOTICES-desktop.txt](THIRD-PARTY-NOTICES-desktop.txt) (the distribution builds':
[-tv-dist](THIRD-PARTY-NOTICES-tv-dist.txt), [-desktop-dist](THIRD-PARTY-NOTICES-desktop-dist.txt)).

**Source for binaries (GPL-3.0 §6):** the IPK and the macOS app carry `LICENSE`, the notices and a `SOURCE.txt`; the
corresponding source is this repository at the commit named there and in Om. The local builds use OpenH264 built from
source, so Cisco's patent licence for its own binaries does not cover them: they are for personal use. Builds for others
are the distribution variants (above), which contain no OpenH264 of their own.

## Credits

Kanal would not exist without **[Bolli DR](https://github.com/aktiwers/bolli-dr) by [aktiwers](https://github.com/aktiwers)**
(GPL-3.0). Its design, screens, key handling, settings, the way it talks to DR's services and its subtitle and
accessibility choices are what Kanal reproduces, and its TypeScript source was the model the parity work was checked
against ([native/PARITY.md](native/PARITY.md) cites it at
[commit efcdf04](https://github.com/aktiwers/bolli-dr/tree/efcdf04991e726bfd9cf241499e9430f65e43193)). The web app
itself is not part of this repository; its releases and its Homebrew Channel repository install **that** app. Thank you.

Also, with thanks:

- **[plx-native / plyn](https://github.com/plyn-tv/plyn)**: the LG remote's private scancodes, LG's SDL key event and
  the app lifecycle events;
- **[ytnative](https://github.com/danzig666/ytnative)**: calling Luna services from a native app and handing a stream to
  the TV's media server;
- **[moonlight-tv](https://github.com/mariotaku/moonlight-tv)** by mariotaku: proof that webosbrew's SDL runs on the CX;
- **[webOS Homebrew](https://www.webosbrew.org)**: the Homebrew Channel and root, [SDL-webOS](https://github.com/webosbrew/SDL-webOS),
  [Dev Manager](https://github.com/webosbrew/dev-manager-desktop) and the other dev tools;
- **[SDL](https://libsdl.org)**; **[Zed](https://github.com/zed-industries/zed)**'s GPUI with
  **[gpui-kit](https://github.com/longbridge/gpui-kit)** by Longbridge; **[OpenH264](https://github.com/cisco/openh264)**
  by Cisco; [GStreamer](https://gstreamer.freedesktop.org);
- the Rust crates listed with their licences in the notices files, and, through Bolli DR, the Kodi add-on for DR TV,
  yt-dlp and Glasshouse for their work with DR's and LG's services.

## Disclaimer

Kanal is an independent hobby project. It is not affiliated with, endorsed or supported by DR, LG or Apple. DR, its
programmes, names and logos belong to DR. You need your own DR account; the app talks to DR's public API, the same web
services DR's own web player uses, and cannot play anything your account cannot. Use it at your own risk.
