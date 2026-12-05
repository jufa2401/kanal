//! The "Standard" theme (Bolli DR's "Bolli": src/dr/ui/themes/default.ts + apps/bolli-dr/themes/bolli.css) in 1920x1080 screen pixels:
//! the web app lays out in 1280x720 units, so every size here is 1.5 times the web app's.

use super::gfx::{Font, font, rgba};
use crate::api::catalog::{Item, RowKind, image_url};
use crate::sdl::Color;

pub const W: i32 = 1920;
pub const H: i32 = 1080;
/// Left/right page margin
pub const PAD: i32 = 84;
/// Height of the top menu bar
pub const MENU: i32 = 96;
/// Top banner: its height on the page and the image's size (it reaches under the rows, fading to black)
pub const HERO_H: i32 = 678;
pub const HERO_IMG_W: i32 = 1920;
pub const HERO_IMG_H: i32 = 840;
/// Space between tiles in a row
pub const GAP: i32 = 36;
/// Title area under a tile image, a row's heading, space between rows
pub const TILE_TITLE: i32 = 60;
pub const ROW_TITLE: i32 = 60;
pub const ROW_GAP: i32 = 39;
/// Where the focused row's top lands when the page scrolls (menu slid away)
pub const SCROLL_TOP: i32 = 60;
/// Top of the first grid row on a "Se alle" page, under its title
pub const GRID_TOP: i32 = 144;
pub const TILE_RADIUS: i32 = 15;
/// The focus ring (3 px in the web app) and lift
pub const RING: i32 = 5;
pub const FOCUS_SCALE: f32 = 1.1;

pub const BG: Color = rgba(0, 0, 0, 255);
pub const TILE_BG: Color = rgba(0x1c, 0x1c, 0x1e, 255);

pub const F_MENU: Font = font(28, true);
pub const F_CLOCK: Font = font(26, true);
pub const F_ROW: Font = font(32, true);
pub const F_TILE: Font = font(24, true);
pub const F_LABEL: Font = font(26, true);
pub const F_PILL: Font = font(26, true);
pub const F_MORE: Font = font(32, true);
pub const F_MORE_COUNT: Font = font(22, true);
pub const F_HERO_TITLE: Font = font(69, true);
pub const F_HERO_SUB: Font = font(26, true);
pub const F_HERO_TEXT: Font = font(28, false);
pub const F_BUTTON: Font = font(27, true);
pub const F_PAGE_TITLE: Font = font(48, true);
pub const F_STATUS: Font = font(28, false);
pub const F_HINT: Font = font(24, true);
pub const F_TOAST: Font = font(28, true);
#[allow(dead_code)] // the live bar of Phase A; kept for screens that want a big heading
pub const F_BIG: Font = font(56, true);
pub const F_TEXT: Font = font(30, false);
/// Detail page: title, season tabs
pub const F_DETAIL_TITLE: Font = font(75, true);
pub const F_SEASON: Font = font(24, true);
/// The badge on an episode tile ("Fortsæt", "Næste", "Spiller nu")
pub const F_BADGE: Font = font(22, true);
/// The player's info bar (osd.ts, bolli.css .osd-*)
pub const F_OSD_LABEL: Font = font(26, true);
pub const F_OSD_TITLE: Font = font(51, true);
pub const F_OSD_TIME: Font = font(24, true);
pub const F_OSD_TEXT: Font = font(28, false);
pub const F_OSD_LINE: Font = font(26, false);
pub const F_OSD_TAG: Font = font(21, true);
/// The player's menu and end card (.player-menu-*, .player-next-*)
pub const F_PM_HEADING: Font = font(22, true);
pub const F_PM_ITEM: Font = font(30, false);
pub const F_PM_ITEM_CHOSEN: Font = font(30, true);
pub const F_NEXT_LABEL: Font = font(22, true);
pub const F_NEXT_TITLE: Font = font(30, true);
/// The scrub card over the bar: the target's time, how far from where the picture stands
pub const F_SCRUB_TIME: Font = font(48, true);
pub const F_SCRUB_DELTA: Font = font(28, false);
/// DR's subtitles on demand (.subtitle-text)
pub const F_SUBTITLE: Font = font(51, true);

/// A tile kind's geometry
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileSize {
    pub w: i32,
    pub h: i32,
    /// Title area under the image (0 = none)
    pub under: i32,
    /// Space above a row of these, where the heading goes
    pub head: i32,
}

pub fn tile_size(kind: RowKind) -> TileSize {
    match kind {
        RowKind::Poster => TileSize { w: 240, h: 360, under: TILE_TITLE, head: ROW_TITLE },
        // Category cards carry their label on the image
        RowKind::Category => TileSize { w: 336, h: 189, under: 0, head: ROW_TITLE },
        // Text pills: no title under, and space instead of a heading
        RowKind::Text => TileSize { w: 270, h: 66, under: 0, head: 36 },
        _ => TileSize { w: 384, h: 216, under: TILE_TITLE, head: ROW_TITLE },
    }
}

/// Distance from one tile to the next in a row
pub fn tile_step(kind: RowKind) -> i32 {
    tile_size(kind).w + GAP
}

/// Height of one line of tiles: image, title under it and the gap below
pub fn tile_pitch(kind: RowKind) -> i32 {
    let s = tile_size(kind);
    s.h + s.under + ROW_GAP
}

/// Height one row takes, heading included
pub fn row_pitch(kind: RowKind) -> i32 {
    tile_size(kind).head + tile_pitch(kind)
}

/// The image URL for a tile, at the size it is drawn
pub fn tile_image(item: &Item, kind: RowKind) -> String {
    let s = tile_size(kind);
    let i = &item.images;
    let src = if kind == RowKind::Poster {
        if i.poster.is_empty() { &i.tile } else { &i.poster }
    } else if i.tile.is_empty() {
        &i.wallpaper
    } else {
        &i.tile
    };
    image_url(src, s.w, s.h, None)
}

/// A full-screen background (banner, later the detail page): the same URL in both, so it is loaded once
pub fn banner_image(item: &Item) -> String {
    let i = &item.images;
    image_url(if i.wallpaper.is_empty() { &i.tile } else { &i.wallpaper }, HERO_IMG_W, HERO_IMG_H, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::catalog::Images;

    #[test]
    fn pitches_are_the_web_apps_times_one_and_a_half() {
        // Web: landscape 40 + 144 + 40 + 26 = 250 layout px
        assert_eq!(row_pitch(RowKind::Landscape), 375);
        assert_eq!(row_pitch(RowKind::Poster), 519);
        assert_eq!(row_pitch(RowKind::Category), 288);
        assert_eq!(row_pitch(RowKind::Text), 141);
        assert_eq!(row_pitch(RowKind::Live), row_pitch(RowKind::Landscape));
        assert_eq!(tile_step(RowKind::Landscape), 420);
    }

    #[test]
    fn tile_images() {
        let item = Item {
            images: Images { tile: "https://x/ResizeImage/t".into(), poster: "".into(), wallpaper: "https://x/ResizeImage/w".into() },
            ..Default::default()
        };
        assert!(tile_image(&item, RowKind::Poster).starts_with("https://x/ResizeImage/t?Format='jpg'"));
        assert!(tile_image(&item, RowKind::Landscape).contains("Width=384&Height=216"));
        assert!(banner_image(&item).starts_with("https://x/ResizeImage/w?") && banner_image(&item).contains("Width=1920&Height=840"));
    }
}
