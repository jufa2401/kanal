# Where am I in this series? (design note, TV 0.8.0 / desktop 0.7.0)

Brief: in the TV app, and the desktop app, it must be easier to see how far you have got in a season, and
to get around the series you are watching, also from the player once the next episode has started.

## Surface

**Command / Inspect**, with Explore as the secondary surface. The user is driving one object (one series) with a
remote (arrows, OK, Back) from 3 m, or a keyboard and mouse at the desk. Speed and an always-visible focus beat
breadth. Browsing a season's episodes is an Explore strip inside that, not a second page. So no hero, no cards of
stats, no new screens: the answers go where the eye already is (the Afspil button, the tiles, the info bar).

## What the app had (0.7.5 / 0.6.2)

- Season page: `Sæson 1 · 24 afsnit · 1978`; Afspil always said `Afspil afsnit 1` and played episode 1, whatever was
  watched. The episodes row started at episode 1; a part-watched tile had a thin bar, a finished one nothing (the bar
  goes away when DR marks it watched), so a finished season looked unwatched.
- The page opened on the season DR picks, not the one the user is in.
- Player: the line over the title was DR's subtitle (`2. episode`, `2. Genboen`), nothing about the season or the
  series; the only way to another episode was the menu's `Næste afsnit` or Back to the page. Started from Se videre,
  the player had no season at all (no playlist).
- End card: `Næste afsnit · om 7 s`, the same text when the next one is the first of a new season.

## Options

1. **Conservative: say it in the words that are there.** Afspil becomes `Fortsæt afsnit 5 · 12 min tilbage` /
   `Afspil afsnit 6` / `Se afsnit 1 igen`; finished tiles get a check; the row starts at that episode; the meta line
   counts `5 set`; the player's line says `Testserie · Afsnit 2 af 24`; the end card names a new season. No way to move
   around the series from the player.
2. **Strong fit (chosen): 1, plus an episodes shelf in the player and a page that opens where you are.**
   - Player: with the bar showing, **Up** raises a shelf of the season's episodes above the info bar (on a film Up
     still goes to the menu). The playing tile is marked `Spiller nu` and focused; finished tiles have the check,
     part-watched ones their bar; the row's heading counts (`10 afsnit · 3 set`, the tabs name the season). Up again
     reaches the season tabs (Left/Right switch season), Down or Back closes,
     OK plays the focused episode (the position of the one playing is saved first). The menu also has
     `Alle afsnit`. Started from Se videre, the player fetches the episode's own page for its season, so the shelf,
     the line and the next episode work there too.
   - Page: opens on the season you were last in (remembered per series when an episode plays), the Afspil button
     and the row's start follow the season shown, and a finished season moves on to the next one. One tile per row
     carries a badge: `Fortsæt` (stopped part way) or `Næste` (after the last one watched).
   - End card: `Næste: afsnit 3 · om 7 s`, `Næste sæson: afsnit 1 · om 7 s` when it rolls over.
3. **Divergent: a season map.** A segmented strip (one segment per episode, filled/half/outlined) under the title and
   in the info bar, and season tabs with `3/8` counts for every season. Rejected: it repeats what the tiles and the
   button already say (duplicated content is the tell this product is most prone to), counts on every tab need one
   page fetch per season each time a series opens (19 seasons on some DR shows, on a TV with ~330 MB free), and the
   segments become unreadable past ~40 episodes (daily programmes).

Why 2 over 1: the request names the moment after "continue to a new episode". Option 1 tells you where you are but
still sends you back out of the picture to move; the shelf is the one place where getting around happens without
leaving. It costs one page fetch per episode started (DR's page cache keeps it) and no new key: Up already meant
"more about what is playing".

## Rules (in `core/src/series.rs`, used by both apps)

- An episode is **finished** when the resume store says fully watched, or it stood within the last minute
  (`vod::END_MARGIN_S`); **part-watched** when it has a position. The resume store holds the local positions and,
  logged in, DR's `/account/profile/watched` map (`playstate::sync_watched`), so the same rules cover both.
- **Story order** is by episode number when every episode has one (DR lists some seasons newest first), else DR's.
- **Where you are**: the episode last started in this series (remembered locally, store key `seriesAt`) if it is in
  the season shown, else the furthest one in story order that has been touched. Part way (past 30 s, not in the last
  minute): continue it. Finished: the next one in story order not finished; none after it (only the last ones
  watched): a part-watched one, else the first not finished. All finished, every episode: the season is done (the
  page moves to the next season; with none, `Se afsnit 1 igen`). Nothing touched: episode 1, no badge.
- The player's line: `Serie · Sæson 2 · Afsnit 3 af 8` (season only when the series has more than one, `af N` only
  when the number fits the list).

## Slop diagnostic

Before (the existing screens): 1/10 — tell 10 partly (the season page is an Inspect surface whose main button
ignores the object's state); the palette (black, white alphas, no accent hue), the type and the composition are the
product's own and stay. After: 0/10. Checked against the tells: no new colour (badges are the focus white on black,
the check is the menu's check), no icon toppers, no stat blocks (the count is three words in the existing meta
line), no accent rails, the shelf reuses the row and tile components, one badge per row at most.
