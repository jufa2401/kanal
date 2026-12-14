//! Indstillinger (src/dr/views/settings.ts), tvOS style: settings as rows on the left with their current value;
//! Right or OK opens a row's choices on the right, OK picks one (saved on the device and applied at once), Left or
//! Back return to the rows. The settings, their choices and the store are `settings.rs`.

use crate::settings::{ChoiceAction, Effect, SettingId, Settings, Setting, about};
use crate::ui::gfx::{Font, font, rect, rgba, scaled, white};
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::ui::widgets::draw_check;
use std::time::Duration;

/// This app's own version (core's is another crate's, and what the Om pane once showed)
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit this binary was built from (native/build.rs, or `KANAL_COMMIT`): the GPL-3.0 source it corresponds to
const COMMIT: Option<&str> = option_env!("KANAL_COMMIT");

/// What a row shows next to its label: the current choice, and for Om this app's version
fn row_value(settings: &Settings, id: SettingId) -> String {
    if id == SettingId::About { APP_VERSION.to_string() } else { settings.value_label(id) }
}

/// The rows the TV shows now: core's, without Forhåndsvisninger (the TV plays no preview clips yet: its one media
/// pipeline has no muted second stream to give them, docs/vod.md "Preview clips")
fn shown_rows(settings: &Settings) -> Vec<&'static Setting> {
    settings.rows().into_iter().filter(|s| s.id != SettingId::Previews).collect()
}

// The web app's layout (bolli.css .bd-settings-*) x 1.5
const TITLE_Y: i32 = 60;
const TITLE_LINE: i32 = 72;
const LIST_X: i32 = PAD;
const LIST_Y: i32 = 192;
const LIST_W: i32 = 600;
const ROW_H: i32 = 84;
const ROW_GAP: i32 = 12;
const ROW_RADIUS: i32 = 21;
const ROW_PAD: i32 = 30;
const PANE_X: i32 = 780;
const PANE_W: i32 = 1056;
const PANE_TITLE_H: i32 = 30;
const CHOICES_GAP: i32 = 24;
const CHOICE_PAD_Y: i32 = 21;
const CHOICE_PAD_LEFT: i32 = 87;
const CHOICE_PAD_RIGHT: i32 = 30;
const CHOICE_GAP: i32 = 12;
const LABEL_LINE: i32 = 39;
const TEXT_LINE: i32 = 33;
const CHECK: i32 = 36;
const F_TITLE: Font = font(60, true);
const F_ROW_LABEL: Font = font(30, true);
const F_ROW_VALUE: Font = font(26, true);
const F_PANE: Font = font(22, true);
const F_CHOICE: Font = font(30, true);
const F_CHOICE_TEXT: Font = font(24, false);
const F_INFO_TITLE: Font = font(39, true);
const F_INFO: Font = font(27, false);
const F_OPEN: Font = font(39, true);

/// Where the focus is: on a row (`choice` None), or on one of the open row's choices
#[derive(Debug, Default, PartialEq)]
pub struct Nav {
    pub row: usize,
    pub choice: Option<usize>,
}

#[derive(Debug, PartialEq)]
pub enum Out {
    Used,
    /// The shell's: Up from the first row goes to the menu, Back leaves
    Unused,
    /// OK on a choice of setting `id`
    Pick(SettingId, usize),
}

impl Nav {
    /// `rows`: the settings shown now; `current`: the index of a row's current choice
    pub fn key(&mut self, rows: &[&'static Setting], current: impl Fn(SettingId) -> Option<usize>, key: Key) -> Out {
        self.row = self.row.min(rows.len().saturating_sub(1));
        let Some(setting) = rows.get(self.row) else { return Out::Unused };
        match self.choice {
            None => match key {
                Key::Up if self.row > 0 => {
                    self.row -= 1;
                    Out::Used
                }
                Key::Down => {
                    self.row = (self.row + 1).min(rows.len() - 1);
                    Out::Used
                }
                Key::Right | Key::Ok => {
                    // Om has only text: nothing to open
                    if !setting.choices.is_empty() {
                        self.choice = Some(current(setting.id).unwrap_or(0));
                    }
                    Out::Used
                }
                _ => Out::Unused,
            },
            Some(c) => match key {
                Key::Up | Key::Down => {
                    let to = c as i32 + if key == Key::Up { -1 } else { 1 };
                    self.choice = Some(to.clamp(0, setting.choices.len() as i32 - 1) as usize);
                    Out::Used
                }
                Key::Ok => Out::Pick(setting.id, c),
                Key::Left | Key::Back => {
                    self.choice = None;
                    Out::Used
                }
                _ => Out::Unused,
            },
        }
    }
}

pub struct SettingsView {
    settings: Settings,
    nav: Nav,
    has_focus: bool,
}

impl SettingsView {
    pub fn new() -> SettingsView {
        SettingsView { settings: crate::session::settings(), nav: Nav::default(), has_focus: true }
    }

    fn pick(&mut self, ctx: &mut Ctx, id: SettingId, choice: usize) {
        let c = crate::settings::setting(id).choices[choice];
        if c.action == Some(ChoiceAction::ShowRemote) {
            ctx.act(Action::KeyHelp);
            return;
        }
        match self.settings.set(id, c.value) {
            Effect::None => {}
            effect => ctx.act(Action::Setting(effect)),
        }
    }

    fn draw_pane(&self, ctx: &mut Ctx, setting: &'static Setting) {
        let x = PANE_X;
        ctx.gfx.text_in(F_PANE, &setting.label.to_uppercase(), x, LIST_Y, PANE_TITLE_H, white(0.55));
        let mut y = LIST_Y + PANE_TITLE_H + CHOICES_GAP;
        if setting.id == SettingId::About {
            let (title, paragraphs) = about(APP_VERSION, COMMIT);
            ctx.gfx.text_in(F_INFO_TITLE, &title, x, y, 48, white(1.0));
            y += 48;
            for p in paragraphs {
                y += 21;
                for line in ctx.gfx.wrap(F_INFO, &p, PANE_W, 4) {
                    ctx.gfx.text_in(F_INFO, &line, x, y, 40, white(0.8));
                    y += 40;
                }
            }
            return;
        }
        let current = self.settings.current_choice(setting.id);
        for (k, c) in setting.choices.iter().enumerate() {
            let lines = c.text.map(|t| ctx.gfx.wrap(F_CHOICE_TEXT, t, PANE_W - CHOICE_PAD_LEFT - CHOICE_PAD_RIGHT, 3)).unwrap_or_default();
            let h = 2 * CHOICE_PAD_Y + LABEL_LINE + if lines.is_empty() { 0 } else { 6 + lines.len() as i32 * TEXT_LINE };
            let focused = self.has_focus && self.nav.choice == Some(k);
            let r = scaled(rect(x, y, PANE_W, h), if focused { 1.02 } else { 1.0 });
            if focused {
                ctx.gfx.round_fill(r, ROW_RADIUS, white(0.14));
                ctx.gfx.round_ring(r, ROW_RADIUS, 4, white(0.9));
            }
            let circle = rect(x + 27, y + CHOICE_PAD_Y, CHECK, CHECK);
            if c.action.is_some() {
                // An action gets an arrow, not a choice's circle
                let w = ctx.gfx.measure(F_OPEN, "›");
                ctx.gfx.text_in(F_OPEN, "›", circle.x + (CHECK - w) / 2, circle.y, CHECK, white(1.0));
            } else if current == Some(k) {
                ctx.gfx.round_fill(circle, CHECK / 2, white(1.0));
                draw_check(ctx.gfx, circle.x + (CHECK - 21) / 2, circle.y + (CHECK - 21) / 2, rgba(0, 0, 0, 255));
            } else {
                ctx.gfx.round_ring(circle, CHECK / 2, 3, white(0.4));
            }
            ctx.gfx.text_in(F_CHOICE, c.label, x + CHOICE_PAD_LEFT, y + CHOICE_PAD_Y, LABEL_LINE, white(1.0));
            for (n, line) in lines.iter().enumerate() {
                ctx.gfx.text_in(F_CHOICE_TEXT, line, x + CHOICE_PAD_LEFT, y + CHOICE_PAD_Y + LABEL_LINE + 6 + n as i32 * TEXT_LINE, TEXT_LINE, white(0.6));
            }
            y += h + CHOICE_GAP;
        }
    }
}

impl View for SettingsView {
    fn show(&mut self, ctx: &mut Ctx) {
        // The players' menus may have changed the choices meanwhile: values and pane are read at each draw
        ctx.animate(Duration::from_millis(100));
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        ctx.gfx.text_in(F_TITLE, crate::settings::TITLE, PAD, TITLE_Y, TITLE_LINE, white(1.0));
        let rows = shown_rows(&self.settings);
        self.nav.row = self.nav.row.min(rows.len().saturating_sub(1));
        for (i, s) in rows.iter().enumerate() {
            let y = LIST_Y + i as i32 * (ROW_H + ROW_GAP);
            let selected = i == self.nav.row;
            let focused = selected && self.has_focus && self.nav.choice.is_none();
            let r = scaled(rect(LIST_X, y, LIST_W, ROW_H), if focused { 1.03 } else { 1.0 });
            if focused {
                ctx.gfx.round_fill(r, ROW_RADIUS, white(0.14));
            } else if selected {
                ctx.gfx.round_fill(r, ROW_RADIUS, white(0.06));
            }
            let c = if selected { white(1.0) } else { white(0.75) };
            ctx.gfx.text_in(F_ROW_LABEL, s.label, LIST_X + ROW_PAD, y, ROW_H, c);
            let value = row_value(&self.settings, s.id);
            let value = ctx.gfx.fit(F_ROW_VALUE, &value, LIST_W / 2);
            let w = ctx.gfx.measure(F_ROW_VALUE, &value);
            ctx.gfx.text_in(F_ROW_VALUE, &value, LIST_X + LIST_W - ROW_PAD - w, y, ROW_H, white(0.55));
        }
        if let Some(setting) = rows.get(self.nav.row) {
            self.draw_pane(ctx, setting);
        }
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        let rows = shown_rows(&self.settings);
        let settings = self.settings.clone();
        let out = self.nav.key(&rows, |id| settings.current_choice(id), key);
        ctx.animate(Duration::from_millis(100));
        match out {
            Out::Used => true,
            Out::Unused => false,
            Out::Pick(id, choice) => {
                self.pick(ctx, id, choice);
                true
            }
        }
    }

    fn set_focused(&mut self, focused: bool) {
        self.has_focus = focused;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::store::Store;
    use std::sync::Arc;

    fn rig() -> (Settings, Nav) {
        (Settings::new(Arc::new(Store::in_memory())), Nav::default())
    }

    fn press(s: &Settings, nav: &mut Nav, key: Key) -> Out {
        nav.key(&shown_rows(s), |id| s.current_choice(id), key)
    }

    #[test]
    fn rows_up_down_and_the_menu_above() {
        let (s, mut nav) = rig();
        // Up from the first row is the shell's (the menu)
        assert_eq!(press(&s, &mut nav, Key::Up), Out::Unused);
        assert_eq!(press(&s, &mut nav, Key::Down), Out::Used);
        assert_eq!(nav.row, 1);
        for _ in 0..20 {
            press(&s, &mut nav, Key::Down);
        }
        // The last row is Om; Down at the bottom is used (nothing more)
        assert_eq!(nav.row, shown_rows(&s).len() - 1);
        assert_eq!(press(&s, &mut nav, Key::Up), Out::Used);
        // Back and Left on the rows are the shell's
        assert_eq!(press(&s, &mut nav, Key::Back), Out::Unused);
        assert_eq!(press(&s, &mut nav, Key::Left), Out::Unused);
    }

    #[test]
    fn right_opens_the_choices_on_the_current_one_and_ok_picks() {
        let (s, mut nav) = rig();
        // Kvalitet is row 5 (Farveknapper shown on the LG remote): the current choice is Automatisk
        for _ in 0..5 {
            press(&s, &mut nav, Key::Down);
        }
        assert_eq!(shown_rows(&s)[nav.row].id, SettingId::Quality);
        press(&s, &mut nav, Key::Right);
        assert_eq!(nav.choice, Some(0));
        press(&s, &mut nav, Key::Down);
        press(&s, &mut nav, Key::Down);
        assert_eq!(press(&s, &mut nav, Key::Ok), Out::Pick(SettingId::Quality, 2));
        // The page then calls set: 720p
        assert_eq!(s.set(SettingId::Quality, crate::settings::setting(SettingId::Quality).choices[2].value), Effect::None);
        assert_eq!(s.value_label(SettingId::Quality), "720p");
        // Choices stop at their ends; Left and Back close them
        for _ in 0..10 {
            press(&s, &mut nav, Key::Down);
        }
        assert_eq!(nav.choice, Some(3));
        assert_eq!(press(&s, &mut nav, Key::Left), Out::Used);
        assert_eq!(nav.choice, None);
        press(&s, &mut nav, Key::Ok);
        assert_eq!(nav.choice, Some(2));
        assert_eq!(press(&s, &mut nav, Key::Back), Out::Used);
        assert_eq!(nav.choice, None);
    }

    #[test]
    fn om_shows_this_apps_version_in_the_row_and_the_pane() {
        let (s, _) = rig();
        assert_eq!(row_value(&s, SettingId::About), env!("CARGO_PKG_VERSION"));
        assert_eq!(row_value(&s, SettingId::Quality), "Automatisk");
        assert_eq!(about(APP_VERSION, COMMIT).0, format!("Kanal {}", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn om_has_nothing_to_open_and_a_hidden_row_is_skipped() {
        let (s, mut nav) = rig();
        nav.row = shown_rows(&s).len() - 1;
        assert_eq!(shown_rows(&s)[nav.row].id, SettingId::About);
        assert_eq!(press(&s, &mut nav, Key::Right), Out::Used);
        assert_eq!(nav.choice, None);
        // Google TV's remote has no colour keys: the row is not there to move to
        s.set(SettingId::Remote, "gtv");
        let ids: Vec<_> = shown_rows(&s).iter().map(|r| r.id).collect();
        assert!(!ids.contains(&SettingId::ColourKeys));
        let mut nav = Nav { row: 1, choice: None };
        press(&s, &mut nav, Key::Down);
        assert_eq!(shown_rows(&s)[nav.row].id, SettingId::Subtitles);
    }

    #[test]
    fn forhandsvisninger_is_not_offered_on_the_tv() {
        let (s, _) = rig();
        assert!(s.rows().iter().any(|r| r.id == SettingId::Previews), "core has the row (the desktop shows it)");
        assert!(!shown_rows(&s).iter().any(|r| r.id == SettingId::Previews));
        assert_eq!(shown_rows(&s).len(), s.rows().len() - 1);
    }

    #[test]
    fn the_remote_choice_that_shows_the_remote_is_an_action() {
        let (s, mut nav) = rig();
        press(&s, &mut nav, Key::Down);
        assert_eq!(shown_rows(&s)[nav.row].id, SettingId::Remote);
        press(&s, &mut nav, Key::Right);
        // On the current one (LG); the third choice is "Vis fjernbetjeningen"
        assert_eq!(nav.choice, Some(1));
        press(&s, &mut nav, Key::Down);
        assert_eq!(press(&s, &mut nav, Key::Ok), Out::Pick(SettingId::Remote, 2));
        let c = crate::settings::setting(SettingId::Remote).choices[2];
        assert_eq!((c.label, c.action), ("Vis fjernbetjeningen", Some(ChoiceAction::ShowRemote)));
        // It is no value: nothing is current there and set() ignores it
        assert_eq!(s.set(SettingId::Remote, c.value), Effect::None);
        assert_eq!(s.current_choice(SettingId::Remote), Some(1));
    }
}
