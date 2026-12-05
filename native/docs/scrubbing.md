# Scrubbing in an on-demand title (TV 0.9.0, desktop 0.8.0)

The ask: "scrolling in an opened video feels like an excessive click to play, and it would be nice to see the scene
you are scrubbing to before playing". Before: every Left/Right press sent a seek to the TV's media server (a new seek and
rebuffer per press, ±10 s / ±30 s on quick presses), a paused title stayed paused after seeking (one more OK to play),
and nothing showed where a press would land.

Surface: **Command / Inspect**, driven by arrows/OK/Back on one object (the title's timeline) from 3 m. Speed and focus
over breadth: no extra confirm step, nothing that is not about the target.

## The chosen design

1. **Left/Right move a target, not the picture.** The first press holds the picture (paused), the bar shows a marker at
   the target; the fill and the time box at the left stay where the picture is. The keys line says
   "OK: afspil herfra · Back: fortryd". Subtitles hide while scrubbing (the card sits where they would be raised to).
2. **Steps grow while the presses keep coming** (`core/src/scrub.rs` `STEPS`): 10 s for the first 1.5 s of a streak,
   then 30 s, 1 min from 3 s, 2 min from 5 s. A streak is presses less than 500 ms apart (a held key repeats every
   ~80 ms after the repeat filter, quick taps every ~250 ms); turning around or resting half a second starts at 10 s
   again. A step is never more than a 30th of the title (a 10-minute clip goes in 20 s at most). Held for 6 s on a
   two-hour film: ~1 h; tapped: 10 s per tap.
3. **One seek, then it plays.** The seek goes when the presses rest for 1 s (`REST_MS`) or on OK / ▶, and the title
   plays afterwards, also when it was paused before (the "excessive click"). ⏸ during a scrub seeks and stays paused.
   **Back undoes**: no seek, the marker goes, the title plays on where it stood if it played. Any other key (Up, Down,
   Blue) seeks, plays, then does what it does. Before the picture first runs (still loading) a press moves the start
   by 10 s at once, as before.
4. **The scene at the target** over the marker: a 432x243 card (the 640x360 keyframe, 3 px white frame) centred on the
   marker and kept inside the page margins, the target's time under it in 48 px bold with how far it is ("+1:30") in
   28 px. The info bar's label, title and description make way while scrubbing so the card has the space above the
   bar; the bar keeps its place. A title without a preview shows only the time; while the first keyframe is on its way
   the frame is a dark box, and while a newer one loads the nearest one that arrived stays (no blinking).

The desktop app uses the same model on its keys (Left/Right, Return/Space as OK, Escape as Back) and adds the pointer:
hovering the progress bar shows the keyframe and the time at the pointer, a click or a drag seeks once on release.

## The preview

DR's HLS masters list I-frame playlists (`#EXT-X-I-FRAME-STREAM-INF`, 360p to 1080p, one keyframe every ~10 s). The
player takes the smallest at least 320 px wide (640x360, ~15 KB a keyframe, `iframes::pick_stream`). An entry is a byte
range of the variant's fMP4 (clear titles) or an Akamai address that carries the range itself and is encrypted on its
own with AES-128 (IV = media sequence number): `thumbs::fetch` gets it, decrypts with the playlist's key (the same key
the player's playlists use; the TV's proxy shares `aes128::decrypt`), takes the first sample out of `moof`/`mdat`, puts
the init section's SPS/PPS in front (`fmp4`) and decodes it with OpenH264 to RGBA. Which OpenH264 (compiled in, Cisco's
library loaded at run time, or none, in which case the card shows the time only) depends on the build:
[h264-variants.md](h264-variants.md).

`thumbs::Preview` runs the work on the `jobs` workers, never the UI thread: loading starts at the first press (master,
I-frame playlist, init section), one keyframe is fetched at a time and always the newest wish (a held key never queues
work), and when the wish shows, the next two in the scrub's direction are fetched ahead. Eight decoded frames stay cached
(0.9 MB each). A title with no I-frame playlist, a DRM key method or no init section scrubs without the picture. A load
or keyframe that failed (a network blip) is tried again after 2 s and 5 s (`thumbs::TRIES`, 3 in all) before the title
goes without it.

Not handled (L5 of the 2026-12-05 review): an I-frame entry with both `EXT-X-BYTERANGE` and an AES-128 key is decrypted as
a CBC stream of its own with the sequence IV, but RFC 8216 encrypts the whole segment, so such a title would fail padding
and show no picture; DR's Akamai titles encrypt each entry on its own, so only a change in DR's packaging would hit it.

Measured on an M1 Mac mini (M1, `core/tests/thumbs_live.rs`, real DR titles): decode of a 640x360 keyframe to RGBA 1.8 ms
median; fetch + decode 10-15 ms (clear), 40-70 ms (encrypted, the key is fetched once). The TV's cores (32-bit ARM,
NEON on) are expected to take 10-20x the M1's decode time: ~20-40 ms, well under the 100 ms budget. **On the CX (0.10.x)** the
preview works: the log shows the I-frame playlist's 159 keyframes of 640x360 loaded for a title, and seek and play ok. The decode
time per keyframe on the TV's CPU has still not been read from a log. The decoder adds ~600 KB to the TV binary (3.5 → 4.1 MB: OpenH264's decoder and common code plus the C++ runtime
zig links statically).

## Options turned down

- **Seek on every press (as before), with a preview.** Each press still costs a seek and a rebuffer on the media
  server, and the picture jumps around under the card. The preview makes the intermediate seeks pointless.
- **Keep playing while scrubbing.** The sound runs on and the picture moves away from where Back should return to;
  every big-screen player we compared (Netflix, YouTube on TV) holds the picture.
- **An explicit confirm (OK only, no rest timer).** Exactly the extra click he complained about. OK still commits at once
  for the impatient; the 1 s rest covers the rest.
- **Percent-of-duration steps** (e.g. 1 % per press): unpredictable per title (36 s on a film, 6 s on a clip) and
  useless for "back ten seconds". Time steps with a cap per title length do both.
- **A filmstrip of neighbouring keyframes.** More to fetch and decode per press on the TV's CPU, and at 3 m the one big
  frame reads better than five small ones.
- **Decoding on the desktop with VideoToolbox, on the TV through a system library by dlopen.** Two more code paths; the
  TV's decoder libraries (VDEC behind the media server, NDL) take whole streams, not single frames, and could not be
  proven from here without the TV. OpenH264 in the core serves both apps with one tested path.
- **The 1080p I-frame playlist scaled down.** Up to 10x the bytes per keyframe and the TV's CPU for nothing at 432 px.
