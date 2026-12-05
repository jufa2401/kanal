# SDL3 on the TV (0.10.0)

From 0.10.0 the TV app draws with webosbrew's **SDL3 for webOS**, linked into the binary, instead of the TV's own LG SDL2 2.0.10. The
TV's SDL2 stays in the same binary as a **fallback**: if SDL3 cannot start (`SDL_Init`, the window or the renderer fails),
the app logs why and starts on SDL2 with the 0.9 drawing. Video is unchanged: the media server (`com.webos.media`) plays into an
exported window under the app's transparent surface.

Checked by host tests, the armv7 build and a host preview (the real UI drawn by the Mac's SDL3, see Preview). **It has run on
the CX** (webOS 5.6.2): the SDL3 path starts, there was no fallback to SDL2, and playback, the series screens and scrubbing
with previews work; what the log showed and what is still open is under "TV test" at the end of this file.

## Build

| What | How |
|---|---|
| TV build (SDL3 + SDL2 fallback, the default) | `cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.28`, then `bun scripts/package.ts` |
| SDL2-only rollback build | add `--no-default-features --features sdl2` (no SDL3, fontdue or Rust decoders in it) |
| Host tests | `cargo test --release --workspace` links Homebrew's SDL3 (`brew install sdl3`); `--no-default-features --features sdl2` needs none |

- **The library:** GitHub `webosbrew/SDL-webOS`, branch `webOS-3.4.x`, release `release-3.4.16-webos.6` (pre-release, 2026-11-15),
  asset `SDL3-3.4.16-webos.6.tar.gz`, sha256 `f42e5c5e964b376161ca03349d580dd2cedf088c920a10263b5058b97bf25f5f`.
  `scripts/fetch-sdl3.ts` downloads it into `native/vendor/sdl3` (git-ignored) and checks the hash; `build.rs` runs it when
  `libSDL3.a` is missing (or set `SDL3_DIR`). Only `include/` and `lib/libSDL3.a` are kept.
- **Linking:** `libSDL3.a` statically, plus `dl m rt pthread` from the TV's glibc. It is soft-float ARM EABI5 like the target, and
  the newest glibc symbol in the linked binary is 2.28 (Rust's std; SDL3 needs only 2.9). Wayland, EGL/GLESv2, xkbcommon,
  `libhelpers.so.2`, `libpbnjson_c.so.2`, udev and `libwayland-webos-client.so.1` are dlopened by SDL3 at run time from the TV.

## webOS 5 (LG CX, webOS 5.6.2): what supports it, what is a risk

- The SDL-webOS branch is the same project and maintainer (mariotaku) as the SDL2 webOS port that moonlight-tv uses, which runs on this
  CX. CI builds with `openlgtv/buildroot-nc4` (the webOS NDK for webOS 3+). The code handles older compositors (it skips `wl_surface` buffer scale before v3, makes
  `xkb_keymap_key_for_each` optional, and fixes up the webOS input-manager opcodes at run time). Nothing in the repo, the release
  notes or the issues says webOS 5 is unsupported. The one open issue (#25, a 50 Hz cadence on a 2018 webOS 4.4 set) concerns an
  older TV.
- Risks to watch in the TV test:
  - SDL3 dlopens `libwayland-egl.so` without a version suffix, as the NDK names it. If the CX only has `.so.1`, SDL3 fails at
    init and the app falls back to SDL2 (the log says so). Did not happen on the CX: SDL3 started.
  - The release is marked pre-release.
  - SDL3 registers the app with SAM itself (`registerApp` via libhelpers, needs `APPID`, which webOS sets) and answers the
    screensaver as `<appid>.wakelock`. The app allows that answer (`SDL_VIDEO_ALLOW_SCREENSAVER=1`) so its own client
    (`shell.rs`) still decides.
  - After an SDL3 failure, SDL3 keeps libhelpers loaded (its GMainLoop thread can't stop). The SDL2 fallback then registers
    the app a second time. This is untested, so a fallback start may log a registration error and still work.

## SDL2 -> SDL3 mapping (`src/sdl/`)

The UI code talks to one set of tables in SDL2's shape (`Sdl`, `Ttf`, `Img` in `sdl/mod.rs`). `sdl2.rs` fills them by dlopen;
`sdl3.rs` fills them with shims of the SDL2 signatures over SDL3. That is why `ui/gfx.rs`, `ui/images.rs`, `app.rs`, the
views and the scrub card's RGBA texture upload (`Gfx::texture_rgba`/`drop_texture`) are the same for both backends.

| SDL2 (as used) | SDL3 |
|---|---|
| `SDL_Init`, `SDL_Quit`, `SDL_GetError`, `SDL_SetHint` | same names; bool returns turned into 0/-1 |
| `SDL_CreateWindow(title,x,y,w,h,FULLSCREEN)` | `SDL_CreateWindow(title,w,h,FULLSCREEN \| TRANSPARENT)` + `SDL_GL_ALPHA_SIZE 8` (the video plane shows through clear pixels) |
| `SDL_CreateRenderer(win,-1,ACCELERATED\|PRESENTVSYNC)` | `SDL_CreateRenderer(win,NULL)` (GLES2 on webOS) + `SDL_SetRenderVSync(1)`; logs renderer, output size, panel size and refresh rate; if the output is not 1920x1080 the UI is stretched with `SDL_SetRenderLogicalPresentation` |
| `SDL_RenderFillRect`, `SDL_RenderCopy` (int rects) | `SDL_RenderFillRect`, `SDL_RenderTexture` (float rects) |
| `SDL_RenderSetClipRect` | `SDL_SetRenderClipRect` |
| `SDL_QueryTexture` | `SDL_GetTextureSize` |
| `SDL_CreateTexture`/`UpdateTexture`/`SetTexture{BlendMode,AlphaMod,ColorMod}`/`DestroyTexture` | same (blend mode and pixel format numbers are equal: BLEND 1, ABGR8888 0x16762004) |
| `SDL_CreateRGBSurfaceWithFormat`, `SDL_FreeSurface` | `SDL_CreateSurface`, `SDL_DestroySurface`; surface pixels via `Sdl::surface_pixels` (SDL3's surface struct differs) |
| `SDL_RWFromConstMem` + `IMG_Load_RW` | `SDL_IOFromConstMem` + `decode.rs` (reads the stream, decodes, makes an RGBA32 surface) |
| `TTF_OpenFont/RenderUTF8_Blended/SizeUTF8/FontHeight` | `text.rs` (fontdue on the same LG font files) |
| `SDL_PollEvent`, `SDL_WaitEventTimeout` | same; `Event` is 128 bytes and read per backend (`events3.rs`) |
| `SDL_webOSCreateExportedWindow(0)`, `SDL_webOSSetExportedWindow` | same calls in SDL-webOS's `SDL_system.h` (`SDL_WEBOS_EXPORTED_WINDOW_TYPE_VIDEO` = 0) |
| hint `SDL_RENDER_SCALE_QUALITY=1` | SDL3 textures are linear by default |
| hints `SDL_WEBOS_ACCESS_POLICY_KEYS_BACK`, `SDL_WEBOS_CURSOR_SLEEP_TIME` | same names; SDL3 also gets `SDL_WEBOS_ACCESS_POLICY_KEYS_GUIDE=true` |
| (none in 2.0.10) | `SDL_RenderGeometry` (`Sdl::geometry`), float rects (`Sdl::copy_f`) |

If SDL_webOSCreateExportedWindow fails (both backends), the app now logs it and runs without video instead of exiting.

## Keys (`sdl/events3.rs`)

SDL3's key event has the stock layout (scancode +24, key +28, raw keycode +34, `down`/`repeat` +36/+37), so LG's 4-byte shift
is gone. SDL-webOS gives the remote's keys scancodes of its own (`SDL_SCANCODE_WEBOS_*`, from LG's xkb keycodes in
`src/events/SDL_scancode_webos.c`). `to_lg` turns them into the numbers LG's SDL2 sent, so `misc/sdlkeys.rs` and `keys.conf`
need no change:

| Remote | SDL3 scancode | becomes (LG SDL2) |
|---|---|---|
| arrows, OK, digits, CH± as PgUp/PgDn, Escape, ⏸ (PAUSE 72) | standard < 257 | same number |
| Back | WEBOS_BACK 367 | 482 |
| Red/Green/Yellow/Blue | 370-373 | 486-489 |
| CH+/CH− | WEBOS_CH_UP/DOWN 365/366 | 480/481 (ChUp/ChDown) |
| Guide | WEBOS_GUIDE 374 (claimed with `KEYS_GUIDE`) | 458 (the app's Guide) |
| ▶ / ⏸ | MEDIA_PLAY 262 / MEDIA_PAUSE 263 | 450 / 72 |
| ⏩ / ⏪ | MEDIA_FAST_FORWARD 265 / REWIND 266 | 451 / 452 |
| any other SDL3 scancode | n ≥ 257 | 20000 + n |
| a key SDL3 has no scancode for (LIST?) | 0, raw keycode r | 10000 + r |

Every unknown key is logged once (`unknown key: scancode N keycode 0x..`), and `keys.conf` (`list=N`) binds it as before. The
old table stays the one source of truth. Window events (SDL3: one type per event) come out as SDL2's `SDL_WINDOWEVENT` with
SDL2's sub-event number. While writing this I found `lifecycle.rs` had MINIMIZED/RESTORED as 9/10, but stock SDL2 numbers them 7/9,
so a RESTORED read as hidden. It is fixed for both backends.

## Text: fontdue (chosen) vs SDL3_ttf

- **SDL3_ttf** would need FreeType (and HarfBuzz for shaping) cross-built for armv7 with zig: about 1 MB more and a C build to
  maintain, for Latin text that needs no shaping.
- **fontdue** (pure Rust) reads LG's TTFs (`/usr/share/fonts/LG_Smart_UI-*.ttf`) at run time. It applies the `kern` table, like
  SDL2_ttf/FreeType, rasterises each glyph once per face, and composes a string into one RGBA texture, the same per-string
  texture cache gfx.rs already had. Measured on an M1 Mac mini: 41 glyphs at 30 px in 0.034 ms. Metrics follow SDL2_ttf (line =
  ceil(ascent) + ceil(−descent)). Tests cover æøåÆØÅ ink, kerning and the baseline. A glyph atlas was considered and dropped:
  per-string textures keep one draw call per string and the existing cache.
- The visible difference: fontdue does no hinting, so stems are a little softer than FreeType's hinted ones at small sizes.

## Images: Rust decoders + the TV's libwebp

Measured on an M1 Mac mini (M-series, release build, real DR artwork):

| | 384x216 tile | 1920x1080 hero |
|---|---|---|
| zune-jpeg (JPEG → RGBA) | 0.17 ms | 2.4 ms |
| libwebp (Homebrew, NEON) | 0.35 ms | 4.2 ms |
| image-webp (pure Rust) | 0.84 ms | 13 ms |
| png crate (tile PNG) | 0.16 ms | |

- WebP stays with the TV's own libwebp (dlopened, NEON, the smallest downloads: 4.7 KB vs 9 KB JPEG per tile). The catalogue
  asks DR for WebP whenever it loads. JPEG (zune-jpeg) is the fallback and PNG (png crate) is for the menu logo.
  image-webp is about 3x slower than libwebp (it was rejected before for the same reason).
- On the CX's 32-bit ARM, Rust has no stable NEON intrinsics, so zune-jpeg runs scalar. Expect roughly 10-20x the Mac's times: a
  few ms per tile and ~30-50 ms per hero, on the three image worker threads off the UI thread. Read `image:` lines and frame
  pacing in the TV test.

## Drawing: what changes with SDL3 (`ui/mesh.rs`, `ui/gfx.rs`)

- **Rounded shapes as antialiased meshes:** fills, focus rings and the corner masks are triangle meshes with a 1-px alpha
  fringe at any radius and at sub-pixel positions. SDL2 still uses per-radius textures. All views get this without changes,
  including the shape-drawn Min liste icons and the scrub card.
- **Gradients from vertex colours:** the hero and detail fades, the menu shade and the OSD shade are each one quad, smooth in both
  directions. SDL2 drew the reversed direction as 64 strips.
- **Sub-pixel motion:** rows scroll at float positions (`draw_tile_f`), and the focus lift (scale 1.1) grows in floats, so
  the edges no longer step a pixel at a time at the soft end of the ease. The ring radius and the progress bar fill are float too. Text
  stays on whole pixels so it stays sharp.
- On SDL2 every new `_f` call rounds exactly as the old code did, so the fallback looks like 0.9.

## Preview (host only)

`KANAL_PREVIEW=<out.png>[,<seconds>[,<keys>]]` runs the real app on the Mac's SDL3 without a window
(`SDL_VIDEO_DRIVER=dummy SDL_RENDER_DRIVER=software`), presses the keys (`down+down+right+ok`), and saves the screen before the
last present:

```sh
SDL_VIDEO_DRIVER=dummy SDL_RENDER_DRIVER=software KANAL_DATA_DIR=/tmp/kanal-data \
KANAL_FONT=/System/Library/Fonts/Supplemental/Arial.ttf KANAL_FONT_BOLD="/System/Library/Fonts/Supplemental/Arial Bold.ttf" \
KANAL_PREVIEW=/tmp/tile.png,10,down+down+down+right target/release/kanal-tv
```

The software renderer interpolates vertex colours like the GPU does. The front page, a focused tile and a detail page (with
the shape-drawn Min liste icon) were checked this way for 0.10.0.

## TV test (one session with a person at the TV; install only, then they open the app)

Log: `/tmp/kanal-tv.log` (read-only: `tv run 'cat /tmp/kanal-tv.log'`). Rollback: reinstall the kept SDL2 0.9.0 IPK.

1. **Start.** Open the app from the launcher.
   - SDL3 started: `sdl: starting SDL3 ...`, then `sdl3: renderer opengles2, output 1920x1080, vsync true, panel 3840x2160, refresh 120 Hz` (as read from the CX's log), then `sdl: SDL3 ... up`.
   - Fell back: `sdl: SDL3 did not start (...)` followed by `sdl: starting SDL2`. Note the reason (`libwayland-egl.so`?). The app should work as 0.9 did.
   - `drawing 1920x1080 stretched to WxH` means the window was not 1920x1080. Check that the UI fills the screen and isn't blurry.
   - Login kept: the data dir is `/media/developer/dk.kanal.tv-data` since 0.10.1 (`store: .../store.json`; the app runs as a jailed user that cannot write `$HOME`), Konto shows him logged in.
2. **Look.** Front page: tile corners round and clean against the background, the focus ring even, text sharp with æøå
   correct. Move Right/Left along a row: the scroll and the lift should look smoother than 0.9. Open a programme: the hero
   fade has no bands, and the Min liste button and icon draw.
3. **Keys** (each should do what it did in 0.9; `key Xxx (N)` lines show the mapped scancode): arrows, OK, Back (must not close
   the app), digits on Live, CH+/CH− (keypad and Magic Remote rocker), the colour keys, ▶ and ⏸ in the player, ⏩/⏪ while
   scrubbing. **Guide** now comes to the app (should open the guide; `key Guide (458)`). **LIST**: press it and read the
   `unknown key: scancode N` line; if it is there, bind it with `keys.conf` `list=N`. Also note any `unknown key` lines for
   keys that did something in 0.9.
4. **Magic Remote pointer.** Wave it: the pointer shows and hides. Cursor show/hide arrive as keys (`unknown key: scancode 20368/20369`
   once each, harmless: SDL3's `WEBOS_CURSOR_SHOW` 368 / `WEBOS_CURSOR_HIDE` 369 plus 20000). The CX's log has
   `unknown key: scancode 20369 keycode 0x40000171`: that is the hide event, not LIST or GUIDE.
5. **Video.** Live: DR1 plays full screen, zap with CH±, open the Live preview box (the video window moves into the box:
   `video window x y w h: 1`). On demand: play a title, ▶/⏸, scrub with the thumbnail card, Back to the page. The UI must be
   transparent over the video (a black screen with sound means the surface is opaque: check `TRANSPARENT`/alpha).
6. **Hide and return.** Press Home and go back to the app; also try the input switcher. Read `sdl event 0x10x` and
   `sdl event 0x200 window N`, then `app hidden` / `app shown`. With SDL3, window 1/2 = shown/hidden, 7 = minimized, 9 = restored.
   Live must restart at the live edge.
7. **Screensaver.** Leave a page idle (no video) for the screensaver time: the screensaver should come. During playback it must not.
8. **Pacing.** Scroll quickly through several rows. `frames N, images M (X MB)` lines every 600 frames. Watch for stutter
   while artwork decodes (`image:` errors?).

### What the first session on the CX showed (0.10.x)

Read from the app's log and from the maintainer's use; everything else in the list above has not been confirmed or reported on:

- Step 1 (start): SDL3 started on the GPU renderer, `sdl3: renderer opengles2, output 1920x1080, vsync true, panel 3840x2160,
  refresh 120 Hz`; no fallback; the UI is 1920x1080 (no stretch line).
- Step 5 (video, on demand): a title played (`start: ... ok->picture 1376 ms`) and scrubbing worked: 159 keyframes of 640x360
  loaded for the preview card, seek and play ok. The series screens (where am I, episodes shelf) worked.
- Step 3/4 (keys): one unknown key, scancode 20369 (the pointer-hide event above). LIST is still unmeasured.
- Not reported: steps 2 (look), 6 (hide and return), 7 (screensaver), 8 (pacing), Live video and the Live box, the Min liste
  button (0.8.1) and the Om page.

Report back: SDL3 or fallback (with the reason), the `sdl3: renderer ...` line, any `unknown key` lines, and anything that looked
worse than 0.9.
