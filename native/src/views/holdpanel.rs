//! OK held on a tile (Google TV's remote has neither LIST nor 0): its text and what can be done with it, in the panel
//! (src/dr/ui/actions.ts `holdKey`). What the panel holds is core's (`kanal_core::panel`, shared with the desktop app);
//! this routes the held OK. Not a programme (a channel, a link, "Se alle"): no panel, and the held OK acts as OK.

use crate::api::catalog::{Item, UserList};
use crate::ui::view::{Action, Ctx};

pub use kanal_core::panel::{HoldAction, OpenWith, hold_content_with, marking_buttons, season_marking_buttons, tile_open};

/// A held OK on `item`: the panel opens (true), or the key is not used (false: the shell acts as OK)
pub fn hold_key(ctx: &mut Ctx, item: Option<&Item>, list: Option<UserList>, open: OpenWith) -> bool {
    hold_key_with(ctx, item, list, open, Vec::new())
}

/// `hold_key` with the programme page's extra buttons (Markér som set / ikke set)
pub fn hold_key_with(ctx: &mut Ctx, item: Option<&Item>, list: Option<UserList>, open: OpenWith, extra: Vec<(String, HoldAction)>) -> bool {
    let ok_plays = crate::session::settings().ok_plays();
    match item.and_then(|it| hold_content_with(it, list, tile_open(open, it, list, ok_plays), extra)) {
        Some(content) => {
            ctx.act(Action::Hold(content));
            true
        }
        None => false,
    }
}
