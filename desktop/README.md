# Kanal desktop

The desktop app of [Kanal](../README.md), a Rust rewrite of [Bolli DR](https://github.com/aktiwers/bolli-dr) by
aktiwers (see [ACKNOWLEDGEMENTS.md](../ACKNOWLEDGEMENTS.md)); GPL-3.0-only. A GPUI app (Longbridge's GPUI Kit: `gpui-kit =1.0.0`, gpui 0.3.0, gpui-component 1.0) for macOS and Wayland
Linux, on the shared `kanal-core` crate (`../native/core`: DR's API, the screens' models, the store, the login),
the same core as the webOS TV app. The TV app is the spec: the screens port its behaviour, drawn with GPUI. This is
its own Cargo workspace (own `Cargo.lock` and `target/`); it never touches `native/`'s.

```sh
cargo build --release                             # or scripts/remote-build.sh (below)
target/release/kanal                      # Forside
target/release/kanal --section live       # any section: forside live kategorier born guide sog konto indstillinger
target/release/kanal --play DR1 --stats   # live DR1 in the player, player stats every 5 s
target/release/kanal --play DR1 --fullscreen --pip   # in macOS full screen, then picture in picture
target/release/kanal --help
```

Keys: arrows move (menu ↔ rows), Enter opens / plays, Esc or Backspace goes back (Backspace deletes in Søg's
query), Space pauses, ⌃⌘F (or ⌘F) toggles full screen (F alone in a player), P in a player toggles picture in
picture, ⌘M minimizes, ⌘H hides, ⌘Q quits; the menu bar has the same (Kanal › Afslut Kanal, Vindue › Fuld
skærm til/fra, Vindue › Billede i billede). Typing in Søg goes straight into the
query. The keyboard's media keys, AirPods and Control Center play / pause, skip ±10 s and go to the next episode (or
the next channel on live), and the Now Playing panel shows the title, the programme, DR's picture and the time. Mouse: hover focuses, a click opens; in a player a move shows the bar, a click pauses, hovering the bar shows the
scene and time at the pointer, a click or drag on the bar seeks once on release; on Live a click picks the channel for the preview box, a double click or a click on the box goes full screen.

Data (settings, resume positions, kept pages): `~/Library/Application Support/dk.kanal.desktop/store.json` on macOS
(`dirs::data_dir()/dk.kanal.desktop` elsewhere), owner-only (0600).

**From an earlier build (the 0.8 builds' bundle id, or Bolli DR's `org.bolli.dr.desktop`):** at the first start
without a store, the app copies the newest such directory into its own (the old one is left as it was) and renames
the store's old keys to `kanal.v1.*` (`src/datadir.rs`, `store::adopt_legacy_dir`, `Store::open`): settings, resume
positions and kept pages come along. The login was sealed under the key in *that* app's keychain item (service = its
bundle id):
- **macOS:** not carried over. macOS asks for the login keychain password before an app with another bundle id reads
  that item, even with the same Team ID (tried on an M1 Mac mini with a signed probe: SecurityAgent's "… wants to use
  your confidential information stored in …"). So the app never reads it: the sealed login is dropped from the copied
  store with one log line (`store: the login of … is not carried over (…): log in once more under Konto`), and you log
  in once more. The old Keychain item and directory stay until removed by hand.
- **Linux:** carried over. The Secret Service hands any item of the unlocked login collection to any app of the
  session without a prompt, so the old key is read (never written), opens the login, and the start seals it again with
  Kanal's own key (log: `store: the login of … carried over`).

**Login (DR's tokens):** kept in store.json *sealed* (Chrome's "Safe Storage" pattern): AES-256-GCM (`aes-gcm`
0.11.1, a random 96-bit nonce per write, the store key as associated data) under `kanal.v1.session_enc`
(`v1:` + hex). The 256-bit key is random and lives in the OS keychain as one generic item (service
`dk.kanal.desktop`, account `safe-storage-key`; macOS login keychain, Secret Service on Linux): made at the first
start, then only ever *read* (kanal-core `api::safe_storage`, `src/secrets.rs`). Why not the login itself in the
Keychain: an update (same Team ID, another cdhash) may read an item an earlier build made, but changing or deleting
it fails with errSecInvalidOwnerEdit ("Ugyldigt forsøg på at skifte ejer af dette emne"), so the hourly renewal,
Log ud and a new login would break after every update. Starting up:
- a plaintext login in store.json (0.5.1 and older, or kept while the key could not be had) is sealed and taken out
  of the file (log: `store: 'session' in the file sealed (…)`);
- a login an earlier build kept in the Keychain itself (item `session`) is moved into the file once and deleted if
  the keychain allows; macOS does not let a later build delete it, so it is logged once and left, never read again
  (`kanal.v1.keychainSessionChecked`; `security delete-generic-password -s org.bolli.dr.desktop -a session` removes
  one Bolli DR made);
- no key (no keychain, locked, refused): the login stays in the 0600 file in plaintext (log: `store: no Safe Storage
  key in … , the login stays in the file in plaintext`); a sealed login that does not open (the key item deleted) is
  no login: log in again.

Checked on an M1 Mac mini with two builds signed with the Apple Development identity (different cdhashes, A then B as an
update), SecurityAgent polled the whole time and never seen: A made the key and sealed a dummy plaintext login
(DR then ended it: the logout path), B opened A's sealed login, renewed it, logged out and logged in again
(`--check-login-store`), and moved an old `session` item in (its delete refused as above, logged once). Linux: the
same code on the Secret Service (GNOME Keyring's login collection), `--check-login-store` passed on a Linux PC.
Bundle id and Wayland app_id: `dk.kanal.desktop`.

## Status (step 2: the sections on kanal-core) — macOS

Built (release) and run on an M1 Mac mini; screenshots are kept locally in `docs/screenshots-local/` (gitignored: they show DR's programme artwork, logos and subtitles, so they are not in the repository; the file names below point there).

| Section | What works | Not (yet) |
|---|---|---|
| Forside, Kategorier, Børn | DR's pages (`/`, `/kategorier`, `/ramasjang`) as rows that load as the focus comes near (6 rows ahead), hero/landscape/poster/category/text rows, progress bars, the login's rows when logged in, "Se alle" → the whole list as a paged grid; Forside kept after 3 s idle (first 8 rows, `api::kept`) and drawn at once on the next start, DR's page freshening it behind (`docs/screenshots-local/desktop-forside-kept-offline.jpg`: no network, rows from the store); **info panel** on a tile (right-click, a held click, or `i` on the focus): Afspil / Åbn programside / Tilføj til or Fjern fra Min liste, on the detail page also **Markér som set / ikke set** (an episode; the buttons of a single title; a season's Afspil marks the season; checks, "x set", badge and Afspil change at once, DR is told when logged in; `desktop-detail-mark-panel.jpg`, `desktop-detail-marked-seen.jpg`), on the page, the grids, search and the detail page (`desktop-forside-panel.jpg`); **one press plays**: Enter or a click on a single title (episode, film) plays it at once, a series opens its page, anything in Se videre plays, as Indstillinger › "OK på et afsnit" says (the TV's `open_tile`) | LIST/0 keys (a desktop has none: right-click, a held click or `i` open the panel). Needs a real DR login to try: one-press play of a real episode, Tilføj til / Fjern fra Min liste (unit-tested; logged out the panel's toast says "Log ind for at bruge Min liste", seen), prefetch of a title's stream (unit-tested; no login on the test Mac) |
| Detail | Backdrop, title, meta line, description, Afspil / "Afspil afsnit N", "Min liste" (a plus, or a check and "På Min liste" once it is on the list: click or Enter adds or removes, kept in step with the list; `docs/screenshots-local/desktop-detail-min-liste.jpg`, logged out), season tabs (fetched once the focus rests 300 ms), the season's episodes starting at the open one with resume bars, the page's rows and, logged in, a last row "Mere som dette" (DR's related titles; nothing logged out); **where you are** (0.7.0, `native/docs/series-nav.md`): opens on the season last watched, Afspil "Fortsæt afsnit 4  ·  23 min tilbage", the row starts there with a Fortsæt/Næste badge, checks on finished episodes, "3 set" in the meta line (`docs/screenshots-local/desktop-detail-progress.jpg`) | — |
| On demand | `/videos` → `choose` → DRM check → AVPlayer at the resume position (toast "Fortsætter fra …"), AES-128 straight from DR (no proxy), position to the resume store every 30 s / on pause / on leaving (and to DR when logged in), DR's WebVTT subtitles drawn by GPUI (raised above the bar), the bar (title, seek bar with marker, time, quality, keys line, description on Up), **scrubbing** (0.8.0,
`native/docs/scrubbing.md`, `src/screens/scrub.rs`: Left/Right hold the picture and move a target in growing steps with the
keyframe at the target over the bar, one exact seek and play when the presses rest 1 s or on Enter/Space, Esc undoes;
hovering the bar shows the keyframe at the pointer, a drag seeks on release; `docs/screenshots-local/desktop-vod-scrub*.jpg`), the menu (Undertekster, Tilgængelighed, Start forfra, Næste afsnit, Gå til programsiden), "Spring intro over" / "Spring resumé over" from DR's time codes (a click, Enter while it shows, or S), the end card counting down 10 s to the next episode from the start of the end credits when DR marks them, else at the end (DR's `/next`, else the season; "Næste sæson: afsnit 1" when it rolls over) or DR's suggestion; the line over the title "Testdrama  ·  Sæson 3  ·  Afsnit 4 af 10", and the **episodes shelf** (Up with the bar showing, the bar's Afsnit button or the menu's Alle afsnit: the season's episodes with Spiller nu, checks and bars, season tabs, Enter or a click plays; `desktop-vod-series-line.jpg`, `desktop-vod-episodes.jpg`) | The TV's stall watch and hold-paused-60s (AVPlayer recovers itself); audio track choice |
| Live | Channel list with logos, now/next and progress from DR's schedules (refreshed every 5 min and when a programme ends), the focused channel playing in the preview box after 150 ms, full screen with an info bar, Up/Down zapping (off-air channels skipped), 1-4, the backup stream when the stream fails (written, not seen happen); under the preview text a **MERE** link when the text is longer than two lines (Right from the list; Enter opens the programme's panel: Se live / Se fra start) and the **shelf** of earlier (on demand, Enter plays) and coming programmes (Enter says when it airs), on core's `LiveNav` as on the TV (`docs/screenshots-local/desktop-live-mere.jpg`, `desktop-live-shelf.jpg`, `desktop-live-panel.jpg`) | — |
| Guide | All channels on a time line (each channel's 6-hour guide each way), half-hour marks, the now line, the window sliding in half hours, Up/Down at the same time, Enter = core's `pick_programme` (live, on demand, or a toast when it airs), info panel (`i` or right-click); the focused programme's text and **preview box** top right: the channel plays after 150 ms at rest when the programme is on now, else its picture; a click on the box goes full screen (`docs/screenshots-local/desktop-guide-preview.jpg`; a row with nothing on shows the channel's name and DR's off-air text) | — |
| Søg | Typed query (no on-screen keyboard: the desktop has one), 150 ms debounce, Serier / Film / Programmer og afsnit, A-Å letters opening poster grids | Voice |
| Konto | DR's device login: code, countdown, QR code drawn by GPUI, "Ny kode", expiry/denied texts, a code reused within its minutes; logged in: name, Mit indhold, Min liste, Se videre (grids), Log ud (press twice); login renewed at start and hourly; logging in/out rebuilds the catalogue | Not tried with a real DR login on the desktop yet (needs a person at the machine) |
| Indstillinger | Live-siden (list or guide), Undertekster, Tilgængelighed, Kvalitet, Tilpas skærmens Hz (desktop only), Videoafkodning (Linux only), Tema, Om; OK på et afsnit (one press plays or opens the page), saved at once in the store | The TV remote's rows (Fjernbetjening, Farveknapper) are left out |
| Media keys, Now Playing (macOS) | `MPRemoteCommandCenter`: play, pause, play/pause, skip ±10 s, next and previous track (the next / previous episode of the season; on live the next / previous channel on air, in the Live list's and the guide's preview box too — they set Now Playing now), each logged as `remote command … (MPRemoteCommandCenter)`; `MPNowPlayingInfoCenter`: title, programme line, DR's picture, elapsed / duration (live: the live flag, no clock), playing / paused; cleared when nothing plays. Checked on an M1 Mac mini with media keys (`scripts/media-key.swift`) and the menu bar's Now Playing buttons (`docs/screenshots-local/macos-nowplaying-*.jpg`); next and previous track checked on the Live preview with the media keys (the log shows the channel changing and Now Playing following) | Previous track in the player and the guide is unit-tested, not pressed on a real key |
| Media keys, Now Playing (Linux) | MPRIS through `souvlaki` (`src/media/linux.rs`, `org.mpris.MediaPlayer2.kanal`): the same commands and Now Playing fields; the display kept awake while a video plays (`keepawake`, released on pause, stop or leaving). Checked on GNOME 51 with `busctl` (Seek, Pause, Play) and `gnome-session-inhibit --list` | Keys on a real keyboard and GNOME's media panel (needs a person at the machine) |
| App (macOS) | Bundle icon drawn by `scripts/make-icon.swift` (a K on a TV screen; [docs/icon.md](docs/icon.md)), "Kanal" in the menu bar with Tjenester / Skjul / Afslut (⌘Q) and Vindue › Minimer / Fuld skærm til/fra (⌃⌘F) / Billede i billede (`docs/screenshots-local/macos-{app-menu,window-menu,dock-icon}.jpg`) | No About panel |
| Picture in picture, display Hz (macOS) | AVKit PiP on the player's layer (live and on demand; the window can be minimised or hidden, PiP's back button brings it and the player back: `docs/screenshots-local/macos-pip-live.jpg`); in full screen the display switches to 50/100 Hz for 25/50 fps video when it has such a mode, and back on leaving (Indstillinger › Tilpas skærmens Hz, `desktop-indstillinger-hz.jpg`). See [docs/video.md](docs/video.md) | No PiP button in macOS's Now Playing panel (none exists); the Hz switch is untested on hardware (the test Mac mini's display is 60 Hz only) |

As on the TV, playing an on-demand title needs the login (DR's apps do the same): logged out, Afspil shows
"Log ind for at afspille" and the login page; once logged in it goes back to where it was. `--play-path PATH`
opens a page and plays its title without the login, for measurements and screenshots only.
`KANAL_NO_VIDEO=1` starts no stream at all (screenshots of the lists without decoding video).
`scripts/shot.swift` captures the app's window (also when another app is full screen) and sends clicks (right, held),
the wheel and keys to it, for the screenshots here, run from the Mac's own session.

CPU while playing on demand (AES-128 fMP4, 1080p25, 1920x1080 window, 60 s with `top`): kanal 5.2 % of one
core, VideoToolbox 2.8 %, coreaudiod 5.5 %, WindowServer 21.9 %; RSS 125 MB. In macOS full screen WindowServer
halves (live DR1 1080p50: 38.9 → 18.9 %, on demand 21.5 → 9.5 %). See [docs/video.md](docs/video.md).

Linux (a PC with GNOME 51 Wayland, NVIDIA): Indstillinger › **Videoafkodning** chooses the decoder: **Automatisk**
(the default) decodes H.264 in software (`avdec_h264`) on NVIDIA and in hardware elsewhere (VA-API on Intel/AMD; NVIDIA
HEVC/AV1 stay on NVDEC), **Grafikkort** prefers the hardware decoders, **Processor** decodes everything in software; it
applies from the next video and the row shows what is in use ("I brug: Processor (FFmpeg/libav) – avdec_h264").
Why: NVDEC holds the NVIDIA GPU in its P2 state at ~47-52 W while a title plays (~5 % CPU), software decoding keeps it in
P8 at ~24 W for ~17-32 % of one core (RTX 3060 Ti, Ryzen 5 3600X, DR1 1080p50, 0 dropped). `KANAL_HWDEC=0|1` (software
everywhere / hardware preferred) overrides the setting, for testing. The window draws its own
title bar and resize edges on GNOME (no server-side decorations there). AES-128 on demand goes through core's decrypting
proxy (hlsdemux2 1.28 cannot play DR's shape), MPRIS, keep-awake and the Secret Service work. The .deb / AppImage
config is still unbuilt; `scripts/install-linux.sh` installs for the user. See [docs/video.md](docs/video.md) "Linux".

## Layout of the code

- `src/main.rs`: `session::init(data dir)`, the log hook, the menu bar and its key bindings, the window. `src/app.rs`: the shell (menu, screen stack,
  keys and mouse to the screen in front, the actions screens ask for, live data, the login's events, toasts, the
  video player); a tick runs when a worker wakes it (`jobs::set_wake_hook`, picture downloads) or when the screen
  in front asks (100 ms while a title plays, else ≤ 1 s).
- `src/screens/`: one file per screen (`page`, `grid`, `detail`, `player`, `live`, `guide`, `search`, `account`,
  `settings`) over core's models; `mod.rs` has the `Screen` trait, `Env` and `Action`.
- `src/nav.rs`: sections, keys and the pure focus model (rows that remember their column); `src/ui.rs`: artwork
  cache, tiles, rows, buttons; `src/player/`: the OS players behind `trait Player`; `src/media/`: media keys and Now
  Playing (`Screen::remote`, `Screen::now_playing`; macOS in `mac.rs`, Linux MPRIS in `linux.rs`; on macOS the
  objc2 code stays: `souvlaki`'s macOS side lacks the ±10 s skip commands, the live flag and per-title enabling);
  `src/secrets.rs`: the OS keychain behind kanal-core's `SecretStore`, holding the Safe Storage key (Login above),
  and `--check-login-store` (renewal, logout and a new login on the real store, no window);
  `src/display/`: the display's refresh rate matched to the video in full screen (CoreGraphics modes on macOS).
- `cargo test --release`: see the count in the last build (focus model, CLI, layout maths, the ported player/login/guide
  logic, exact vs quick seeks, remote commands, when Now Playing is sent again, the display mode and frame rate
  choice, the settings rows, the keychain hook); the sealing and its migrations are kanal-core's tests
  (`api::store`, `api::safe_storage`).

## Building and packaging

- **Build host:** GPUI needs several GB of free memory to compile. Build in `desktop/` with `cargo build --release`,
  or with the optional `scripts/remote-build.sh [build|test|both]`: it mirrors `desktop/` and `native/` (sources only)
  to `$KANAL_BUILD_HOST:~/kanal-build/` over ssh (`KANAL_BUILD_DIR=name` for another directory, so that two worktrees
  do not share one), refuses to build with under 6 GB free there, builds release under `nice` (6 jobs), and copies
  `target/release/kanal` and `Cargo.lock` back. A full build took 3 min 36 s on an M1 Max, an incremental one about
  10 s. Settings can live in an untracked `kanal-local.env` next to the checkout (or `KANAL_LOCAL_ENV=path`).
- **Packaging:** `cargo-packager` 0.11.8 (`[package.metadata.packager]` in `Cargo.toml`: name "Kanal", bundle id
  `dk.kanal.desktop`, version from `[package]`, icons in `icons/`, `packaging/`). It packs the prebuilt release
  binary and compiles nothing (`cargo install cargo-packager --locked`).
  - **macOS:** `scripts/bundle.sh` → `dist/Kanal.app` (hardened runtime, timestamped) zipped to
    `dist/Kanal-macos.zip` (ditto). No dmg: cargo-packager's dmg step drives Finder with AppleScript, which opens
    windows. A downloaded copy needs `xattr -dr com.apple.quarantine "Kanal.app"` (or right-click › Open) the
    first time: the app is not notarised.
  - **Distribution build:** `scripts/remote-build.sh [both] --dist` builds with `--no-default-features --features
    h264-cisco`, `scripts/bundle.sh --dist` packs it to `dist/Kanal-macos-dist.zip` with
    `THIRD-PARTY-NOTICES-desktop-dist.txt` (Cisco's binary licence) and signs it with
    `packaging/macos/dist.entitlements` (`com.apple.security.cs.disable-library-validation`, so the hardened runtime
    loads Cisco's dylib; local bundles keep library validation). The scrub preview then asks before downloading Cisco's
    OpenH264 (`src/codec.rs`, setting *Forhåndsvisning ved spoling (OpenH264 fra Cisco)*); the file lands in
    `~/Library/Application Support/dk.kanal.desktop/openh264/`. `bundle.sh` refuses a binary of the other variant
    (its `kanal-h264=` tag). Why and how: [../native/docs/h264-variants.md](../native/docs/h264-variants.md).
  - **Signature:** `bundle.sh` signs the bundle itself (hardened runtime): with `KANAL_SIGNING_IDENTITY` (SHA-1 or
    name; timestamped) from `KANAL_SIGNING_KEYCHAIN` if given (unlocked with `keychain.pass` next to it, or
    `KANAL_SIGNING_KEYCHAIN_PASS_FILE`; on the search list only while signing), else ad hoc. An Apple Development
    identity gives the designated requirement `identifier "dk.kanal.desktop" and anchor apple generic and certificate
    leaf[subject.CN] = "Apple Development: …" and certificate 1[…] /* exists */` for every build (`codesign -d -r-
    "dist/Kanal.app"`), and its Team ID lets an update *read* the Keychain item an earlier build made without a prompt
    (Login above). Ad hoc or self-signed (`scripts/signing-setup.sh` makes one in its own keychain file), macOS asks
    for the login password when an update reads that item.
  - **Linux**, for the user: `scripts/install-linux.sh` on the Linux machine after `cargo build --release` (binary
    `~/.local/bin/kanal`, `~/.local/share/applications/<APP_ID>.desktop` with `StartupWMClass=<APP_ID>`, icons
    in hicolor 16-512 as `<APP_ID>.png`; data `~/.local/share/<APP_ID>/`, log `~/.local/state/<APP_ID>/kanal.log`
    when started from the launcher). Packages (TODO(linux): configured, never built): `cargo packager --release --formats deb,appimage` on a Linux
    machine after `cargo build --release`. The .deb (`kanal`) installs `kanal`, the icons in hicolor
    16-512 and `kanal.desktop` from `packaging/linux/` with `StartupWMClass=dk.kanal.desktop` (the Wayland
    app_id); the AppImage takes GStreamer's plugins along with linuxdeploy's gstreamer plugin.
  - `scripts/make-icons.sh` redraws `icons/` (AppIcon.icns, PNGs) from `scripts/make-icon.swift`.
- `kanal-core` is used with `default-features = false` plus `safe-storage` and `thumbs`: its decrypting HLS proxy (feature
  `hlsproxy`, on for the TV) is in the Linux build only (GStreamer's hlsdemux2 stalls on DR's AES-128); the Safe Storage sealing is, and the scrub preview's decoder per the
  app's feature: `h264-source` (default: OpenH264 compiled in, so the build host needs a C++ compiler) or `h264-cisco`
  (distribution: Cisco's library at run time).
- **Licences and source:** `bundle.sh` runs `bun scripts/licenses.ts desktop --check` (`desktop-dist` with `--dist`; in `native/`; it fails when
  `../THIRD-PARTY-NOTICES-desktop.txt` no longer matches `Cargo.lock`: regenerate it with `--write`), and the bundle's
  `Contents/Resources` holds `LICENSE` (GPL-3.0), `THIRD-PARTY-NOTICES.txt` and `SOURCE.txt` (where the corresponding source is,
  at which commit; `target/SOURCE.txt` is written by `bundle.sh` and listed in `[package.metadata.packager] resources`).
  `remote-build.sh` passes the commit as `KANAL_COMMIT`, which the Om page shows.
