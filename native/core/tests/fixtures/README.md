# Fixtures

**Synthetic.** The JSON, HLS and WebVTT files here have the shape of DR's anonymous API answers, but every title,
description, id, image address, CDN host, file name and subtitle line is made up (`Testserie 1`, `Testafsnit 2`,
`https://images.example.invalid/...`, `cdn-N.example.invalid`, ids from `9000…`, subtitle text like `test tekst linje`).
Nothing in them is DR's programme text, artwork address or subtitle. What is kept from the real answers is what the
parsers read or the app talks to DR with: field names and nesting, `type` / `template` values, channel names and ids
(DR1, DR2, the event channels), dates and durations, the `ResizeImage` query layout, HLS tags and bandwidths, the
`LinkItem` placeholder. The snapshots in `../snapshots/` are what the parsers make of them.

The catalogue and search fixtures (`page_*.json`, `next.json`, `search.json`) have the shape of DR's new backend
(`api.drtv-platform.dr.dk`): UUID ids (made up as `00000000-0000-4000-8000-<the old made-up number>`; paths still end
in the number, as DR's do), `shain-api`-style image addresses (`ResizeAction` first, `ImageId`/`entityId` quoted as
`%27`, no `Format`), and a list sent without its items as page 1 with a `next` to page 2 (none for a one-page list).

| file | stands for | parser |
|---|---|---|
| `page_home.json`, `page_series.json`, `page_episode.json` | `/page?path=…` (home, a series, an episode) | `api::catalog::to_page` |
| `next.json` | `/items/<id>/next` | `catalog::parse_next` |
| `channels.json`, `event_channel.json` | `/page?path=/liste/drs-kanaler-x37bp`, `/page?path=/kanal/drtv-ekstra_192100` (new backend: UUID ids, the channel ids are DR's own) | `schedules::parse_channels` |
| `schedules.json` | `/schedules?channels=<uuid>…&intersect=true` (new backend: UTC times only) | `schedules::parse_schedules` |
| `search.json` | `/v2/search?term=…` | `search::parse_search` |
| `videos_encrypted.json` | `/items/<id>/videos` of a PlayReady-labelled, AES-128 fMP4 HLS title | `playback::to_playback` |
| `videos_clear.json` | the same for an unencrypted title with Danish subtitles | `playback::to_playback` |
| `master_*.m3u8`, `media_encrypted.m3u8`, `iframes_*.m3u8` | the HLS masters, a variant and the I-frame playlists of those titles | `hls`, `playback::parse_master`, `iframes` |
| `subtitles_*.vtt` | their WebVTT files (cue times, indentation, `<i>` and dash lines kept; the text is filler) | `subtitles::parse_vtt` |

## Changing them

Edit by hand, keeping the shape, then `INSTA_UPDATE=always cargo test -p kanal-core --test snapshots` and read the
snapshot diff (`cargo insta review`): it should show only what you changed. If DR changes its format, copy the new
*structure* from a real answer and invent the content again; do not commit the real answer (programme text, subtitles
and artwork addresses are DR's).

The tests that need the real service (`tests/thumbs_live.rs` and
`hlsproxy::tests::live_encrypted_dr_stream_decrypts_to_fmp4`, all `#[ignore]`) take the master URLs from
`KANAL_LIVE_CLEAR_MASTER` / `KANAL_LIVE_ENCRYPTED_MASTER`; none is kept here.

## AES-128 fixtures (made by openssl, not DR)

Independent of the RustCrypto crates `aes128.rs` wraps, for `aes128::tests`. Key `Kanal-aes128-key`; plain texts:
the first fragment (moof+mdat, bytes 772..4338) of `iframe_testsrc.mp4` (ffmpeg's `testsrc`, synthetic), and the text
in the test.

    openssl enc -aes-128-cbc -K 4b616e616c2d6165733132382d6b6579 -iv 00000000000000000000000000000007 \
        -in frag.bin -out iframe_testsrc_seq7.aes        # IV = media sequence 7, as DR's I-frame entries
    openssl enc -aes-128-cbc -K 4b616e616c2d6165733132382d6b6579 -iv 0f1e2d3c4b5a69788796a5b4c3d2e1f0 \
        -in plain.txt -out aes128_text.aes               # an explicit IV attribute
