# The app icon

The app is called **Kanal** (Danish for channel, and for canal). The icon is drawn by
[`scripts/make-icon.swift`](../scripts/make-icon.swift) from shapes at every size (no scaled bitmap), and the same
drawing makes the macOS `AppIcon.icns`, the Linux PNGs in `icons/` (`scripts/make-icons.sh`) and the TV's launcher icons
`native/icons/icon-80.png` / `icon-130.png` (the TV also shows `icon-80.png` as the menu logo).

## Why it changed

The first icon was a red rounded square with a white play glyph and the letters "DR". Our own drawing, but too close to
DR's look: DR's red, DR's letters. The rules for the new one:

- no red, no "DR", no monogram of an earlier working name (the name is Kanal now), nothing of DR's wordmark shapes or typeface look
- reads as "a TV player" without a logo of any broadcaster
- legible at 80 px on the TV's launcher bar and from 16 to 1024 px on macOS (Apple's grid: an 824 px tile with a corner
  of 185 on the 1024 canvas, a soft shadow under it)

An app icon is read in one glance at a few pixels, so: one idea, one shape, no text.

## Options

The contact sheet (512 px, then 130 / 80 / 32 px at true size on light and dark backgrounds) is made from
`KANAL_ICON_OPTION=a|b|c swift scripts/make-icon.swift DIR 512 130 80 32`; it is not committed.

| | Idea | Palette | Read at 80 / 32 px |
|---|---|---|---|
| **A** conservative | The old composition kept: a big play glyph, plus a progress bar under it (the app's "Fortsæt") | petrol tile, cream glyph, amber bar | glyph reads at once; the bar is dropped under 96 px; but a play triangle on a tile is what every player has, so it says nothing about *this* app |
| **B** strong fit (applied) | A **K** (Kanal) in a small TV screen with a stand: stem and upper arm cream, the lower arm amber | petrol tile, near-black screen, cream and amber | under 96 px the screen and stand go and the K fills the tile; it stays a K at 32 px and is still recognisable at 16 px |
| **C** divergent | A play "sail" over two canal waves (kanal = canal) on a cream tile | cream tile, petrol sail, amber and petrol waves | reads at 80 px; at 32 px the waves blur to bars; the cream tile stands out on a dark launcher, but with no letter it says "boat" before "TV" and nothing of the name |

## Chosen: B

It carries the name (K), the medium (a TV screen) and a hint of channels (the two arms in two colours) with one shape, and
it is the sturdiest at small sizes: the K is made of three round-ended strokes, so it keeps its form when the screen is
left out. It does not look like DR: DR's marks are red, black and white wordmarks of heavy letters "DR"; this is a
petrol and amber tile with one round-stroked letter that is not in DR's name. Petrol and amber were picked for the name
(a canal in winter light), not from a template: no indigo, no glossy gradient (the tile fades only a few percent from
`#15606F` to `#0A3641`).

Slop check (claude-design's ten tells): 1 of 10 fires: a centred composition (tell 8), which is what an icon is. No tech
gradient, no default tech hue, no tile grid, rail, blur, big number, icon-over-heading, default type (there is no type) or
wrong surface. Re-scored after the K was enlarged in its screen: same.

## Colours

| | |
|---|---|
| tile | `#15606F` → `#0A3641` |
| screen | `#062A33` |
| cream | `#F6EFE2` |
| amber | `#F2A93B` |
