//! Indstillinger (src/dr/views/settings.ts, the TV's views/settings.rs) on core's settings: Live-siden, Undertekster,
//! Tilgængelighed, Kvalitet, OK på et afsnit, Forhåndsvisninger (preview clips: `clip.rs`), Tema and Om, saved in
//! the store at once (the players read the same wishes, the tiles read OK på et afsnit when they are clicked). The TV remote's rows (Fjernbetjening, Farveknapper)
//! are left out: the desktop has a keyboard and a mouse. The desktop adds its own row, Tilpas skærmens Hz
//! (`crate::display`), kept in the store beside core's, and a distribution build (`h264-cisco`) the switch for Cisco's
//! OpenH264, Forhåndsvisning ved spoling (`crate::codec`), with Cisco's attribution under it.

use kanal_core::session;
use kanal_core::settings::{self, Choice, Effect, SettingId};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Action, Env, Screen};
use crate::codec;
use crate::decoder::{self, Mode};
use crate::display;
use crate::nav::{GridFocus, Key, Move};
use crate::theme;
use crate::ui::Ui;

/// The Om text with this app's own version (core's crate has another one)
pub fn about() -> (String, Vec<String>) {
    // KANAL_COMMIT: the commit this binary was built from (scripts/remote-build.sh sets it), the GPL-3.0 source it corresponds to
    let (title, mut paras) = settings::about(env!("CARGO_PKG_VERSION"), option_env!("KANAL_COMMIT"));
    // A distribution build: Cisco's attribution and where its licence is
    paras.extend(codec::about_line());
    (title, paras)
}

/// The rows the desktop shows, in the page's order
pub fn shown_settings() -> Vec<&'static settings::Setting> {
    settings::SETTINGS.iter().filter(|s| !matches!(s.id, SettingId::Remote | SettingId::ColourKeys)).collect()
}

const MATCH_HZ_CHOICES: &[Choice] = &[
    Choice {
        value: "on",
        label: "Til",
        text: Some("I fuld skærm skifter skærmen til 50 Hz (eller 100 Hz) til DR's 25 og 50 billeder i sekundet, når den kan. Så hakker billedet ikke. Tilbage når du går ud af fuld skærm."),
        action: None,
    },
    Choice { value: "off", label: "Fra", text: Some("Skærmen bliver ved sin frekvens; 50 billeder i sekundet på en 60 Hz-skærm hakker en smule."), action: None },
];

/// Forhåndsvisning ved spoling: the line under it is `codec::status_text` (the state and Cisco's attribution)
const CODEC_CHOICES: &[Choice] = &[Choice { value: "on", label: "Til", text: None, action: None }, Choice { value: "off", label: "Fra", text: None, action: None }];

/// Videoafkodning (Linux): the labels of Grafikkort is replaced by `decoder::hardware_label` when it is drawn
const DECODER_CHOICES: &[Choice] = &[
    Choice {
        value: "auto",
        label: "Automatisk",
        text: Some("Automatisk afkoder med processoren på NVIDIA-grafikkort, som ellers kører på fuld strøm under afspilning (ca. 50 W mod 25 W), og med grafikkortet ellers (Intel/AMD)."),
        action: None,
    },
    Choice {
        value: "hardware",
        label: "Grafikkort",
        text: Some("Grafikkortets afkoder bruges, når der er en. Det aflaster processoren, men et NVIDIA-kort holdes i sin høje ydelsestilstand, så længe der afspilles."),
        action: None,
    },
    Choice {
        value: "software",
        label: "Processor",
        text: Some("Processoren afkoder alt. Det bruger lidt processor (ca. en femtedel af én kerne), men grafikkortet kan hvile."),
        action: None,
    },
];

/// A row of the page: one of core's settings, or the desktop's own
#[derive(Clone, Copy)]
pub enum Row {
    Core(&'static settings::Setting),
    /// Tilpas skærmens Hz
    MatchHz,
    /// Forhåndsvisning ved spoling (OpenH264 fra Cisco): distribution builds only
    Codec,
    /// Videoafkodning: Linux only (AVPlayer decides on macOS)
    Decoder,
}

impl Row {
    fn label(&self) -> &'static str {
        match self {
            Row::Core(s) => s.label,
            Row::MatchHz => "Tilpas skærmens Hz",
            Row::Codec => codec::LABEL,
            Row::Decoder => decoder::LABEL,
        }
    }

    /// The label of a choice as drawn (Grafikkort names the hardware found)
    fn choice_label(&self, ch: &Choice) -> String {
        match self {
            Row::Decoder if ch.value == "hardware" => decoder::hardware_label(),
            _ => ch.label.to_string(),
        }
    }

    /// Whether choice `c` can be picked (Grafikkort cannot when no hardware decoder exists)
    fn enabled(&self, c: usize) -> bool {
        !matches!(self, Row::Decoder) || self.choices().get(c).is_none_or(|ch| ch.value != "hardware") || decoder::hardware_available()
    }

    fn choices(&self) -> &'static [Choice] {
        match self {
            Row::Core(s) => s.choices,
            Row::MatchHz => MATCH_HZ_CHOICES,
            Row::Codec => CODEC_CHOICES,
            Row::Decoder => DECODER_CHOICES,
        }
    }

    fn current(&self) -> Option<usize> {
        match self {
            Row::Core(s) => session::settings().current_choice(s.id),
            Row::MatchHz => Some(if display::enabled() { 0 } else { 1 }),
            // Not asked yet: neither is ticked
            Row::Codec => codec::choice().map(|on| if on { 0 } else { 1 }),
            Row::Decoder => Mode::ALL.iter().position(|m| *m == decoder::mode()),
        }
    }

    fn set(&self, value: &str) -> Effect {
        match self {
            Row::Core(s) => session::settings().set(s.id, value),
            Row::MatchHz => {
                display::set_enabled(value == "on");
                Effect::None
            }
            Row::Codec => {
                codec::set(value == "on");
                Effect::None
            }
            Row::Decoder => {
                if let Some(m) = Mode::parse(value) {
                    decoder::set(m);
                }
                Effect::None
            }
        }
    }

    /// The line under the row for choice `c` (the codec's: its state, whichever choice)
    fn text(&self, c: Option<usize>) -> String {
        match self {
            Row::Codec => codec::status_text(),
            Row::Decoder => {
                let what = c.and_then(|c| self.choices().get(c)).and_then(|c| c.text).unwrap_or("");
                format!("{what} {}", decoder::status_text())
            }
            _ => c.and_then(|c| self.choices().get(c)).and_then(|c| c.text).unwrap_or("").to_string(),
        }
    }

    fn is_about(&self) -> bool {
        matches!(self, Row::Core(s) if s.id == SettingId::About)
    }
}

/// The page's rows: core's, with Tilpas skærmens Hz after Kvalitet, then (Linux) Videoafkodning and (a distribution
/// build) Forhåndsvisning ved spoling
pub fn rows() -> Vec<Row> {
    let mut out = Vec::new();
    for s in shown_settings() {
        out.push(Row::Core(s));
        if s.id == SettingId::Quality {
            out.push(Row::MatchHz);
            if decoder::offered() {
                out.push(Row::Decoder);
            }
            if codec::offered() {
                out.push(Row::Codec);
            }
        }
    }
    out
}

pub struct SettingsScreen {
    focus: GridFocus,
    scroll: ScrollHandle,
    placed: bool,
    /// The codec row's line as last drawn
    codec_text: String,
}

impl SettingsScreen {
    pub fn new() -> SettingsScreen {
        SettingsScreen { focus: GridFocus::default(), scroll: ScrollHandle::new(), placed: false, codec_text: String::new() }
    }

    fn lengths(&self) -> Vec<usize> {
        rows().iter().map(|r| r.choices().len()).collect()
    }

    /// Each row's focus starts on its current choice
    fn place(&mut self) {
        for (r, row) in rows().iter().enumerate().rev() {
            self.focus.set(r, row.current().unwrap_or(0));
        }
        self.placed = true;
    }

    fn pick(&mut self, env: &mut Env) {
        let (r, c) = self.focus.get();
        let Some(row) = rows().get(r).copied() else { return };
        let Some(choice) = row.choices().get(c) else { return };
        if choice.action.is_some() || !row.enabled(c) {
            return;
        }
        match row.set(choice.value) {
            Effect::RebuildLive => env.act(Action::RebuildLive),
            Effect::None | Effect::ApplyRemote | Effect::Reload => {}
        }
    }
}

impl Screen for SettingsScreen {
    fn show(&mut self, _env: &mut Env) {
        if !self.placed {
            self.place();
        }
    }

    fn update(&mut self, _env: &mut Env) -> bool {
        // Cisco's library being fetched: its line follows (the core wakes the app when the state changes)
        let now = format!("{}{}", codec::status_text(), decoder::status_text());
        let changed = self.codec_text != now;
        self.codec_text = now;
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        match key {
            Key::Enter | Key::Space => {
                self.pick(env);
                true
            }
            Key::Left | Key::Right | Key::Up | Key::Down => match self.focus.key(key, &self.lengths()) {
                Move::Moved => {
                    self.scroll.scroll_to_item(self.focus.row);
                    true
                }
                Move::Edge => true,
                Move::AtTop => false,
            },
            _ => false,
        }
    }

    fn click(&mut self, row: usize, col: usize, _double: bool, env: &mut Env) {
        self.focus.set(row, col);
        self.pick(env);
    }

    fn hover(&mut self, row: usize, col: usize, _env: &mut Env) -> bool {
        if self.focus.get() == (row, col) {
            return false;
        }
        self.focus.set(row, col);
        true
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        let (fr, fc) = self.focus.get();
        let mut list = div().id("settings").size_full().overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll).flex().flex_col().gap(px(26.0)).px(theme::PAD).pt(px(24.0)).pb(px(48.0));
        for (r, row) in rows().into_iter().enumerate() {
            if row.is_about() {
                let (title, paras) = about();
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .max_w(px(820.0))
                        .child(div().text_size(px(21.0)).font_weight(FontWeight::SEMIBOLD).child(row.label()))
                        .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::white(0.85)).child(format!("{title} (desktop)")))
                        .children(paras.into_iter().map(|p| div().text_size(px(16.0)).line_height(px(23.0)).text_color(theme::white(0.65)).child(p))),
                );
                continue;
            }
            let current = row.current();
            let pills: Vec<AnyElement> = row
                .choices()
                .iter()
                .enumerate()
                .map(|(c, ch)| {
                    let lit = (fr, fc) == (r, c) && ui.focused;
                    let on = current == Some(c);
                    let usable = row.enabled(c);
                    ui.hit(format!("set-{r}-{c}"), r, c)
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(18.0))
                        .h(px(40.0))
                        .rounded(px(20.0))
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(if lit { theme::white(1.0) } else if on { theme::white(0.22) } else { theme::white(0.08) })
                        .text_color(if lit { theme::black(1.0) } else { theme::white(if !usable { 0.3 } else if on { 1.0 } else { 0.75 }) })
                        .when(usable, |d| d.hover(|d| d.bg(theme::white(0.3))))
                        .when(on, |d| d.child("✓"))
                        .child(row.choice_label(ch))
                        .into_any_element()
                })
                .collect();
            // The text of the choice in focus on this row (else the current one)
            let shown = if fr == r { Some(fc) } else { current };
            let text = row.text(shown);
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(div().text_size(px(21.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::white(if fr == r { 1.0 } else { 0.8 })).child(row.label()))
                    .child(div().flex().flex_wrap().gap(px(10.0)).children(pills))
                    .when(!text.is_empty(), |d| d.child(div().text_size(px(15.0)).text_color(theme::white(0.55)).child(text))),
            );
        }
        div().size_full().bg(theme::bg()).child(list).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Row, about, rows, shown_settings};
    use crate::codec;
    use kanal_core::settings::SettingId;

    #[test]
    fn the_tv_remotes_rows_are_left_out_and_ok_pa_et_afsnit_is_shown() {
        let ids: Vec<SettingId> = shown_settings().iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![SettingId::LivePage, SettingId::Subtitles, SettingId::Access, SettingId::Quality, SettingId::OkOnEpisode, SettingId::Previews, SettingId::Theme, SettingId::About]);
    }

    #[test]
    fn om_is_kanal_with_the_desktop_apps_version_and_credits_bolli_dr() {
        let (title, paras) = about();
        assert_eq!(title, format!("Kanal {}", env!("CARGO_PKG_VERSION")));
        assert!(paras[0].contains("aktiwers"), "{}", paras[0]);
    }

    #[test]
    fn match_hz_follows_kvalitet_and_is_on_by_default() {
        let labels: Vec<&str> = rows().iter().map(|r| r.label()).collect();
        let mut want = vec!["Live-siden", "Undertekster", "Tilgængelighed", "Kvalitet", "Tilpas skærmens Hz", "OK på et afsnit", "Forhåndsvisninger", "Tema", "Om Kanal"];
        if crate::decoder::offered() {
            want.insert(5, "Videoafkodning");
        }
        if crate::codec::offered() {
            // Right after Kvalitet's own rows, as `rows` puts it
            let at = want.iter().position(|l| *l == "OK på et afsnit").unwrap_or(want.len());
            want.insert(at, "Forhåndsvisning ved spoling (OpenH264 fra Cisco)");
        }
        assert_eq!(labels, want);
        // The store is the in-memory one in tests
        assert_eq!(Row::MatchHz.current(), Some(0));
        Row::MatchHz.set("off");
        assert_eq!(Row::MatchHz.current(), Some(1));
        Row::MatchHz.set("on");
        assert_eq!(Row::MatchHz.current(), Some(0));
    }

    #[test]
    fn the_cisco_switch_and_its_attribution_are_in_distribution_builds_only() {
        let codec_rows = rows().iter().filter(|r| matches!(r, Row::Codec)).count();
        let (_, paras) = about();
        if codec::offered() {
            assert_eq!(codec_rows, 1);
            assert!(Row::Codec.text(None).contains("OpenH264 Video Codec provided by Cisco Systems, Inc."));
            assert!(paras.last().unwrap().contains("OpenH264 Video Codec provided by Cisco Systems, Inc."));
        } else {
            assert_eq!(codec_rows, 0);
            assert!(!paras.iter().any(|p| p.contains("Cisco")));
        }
    }

    #[test]
    fn videoafkodning_is_on_linux_only_with_three_choices_and_automatisk_ticked() {
        let n = rows().iter().filter(|r| matches!(r, Row::Decoder)).count();
        assert_eq!(n, usize::from(crate::decoder::offered()));
        if !crate::decoder::offered() {
            return;
        }
        let labels: Vec<&str> = Row::Decoder.choices().iter().map(|c| c.label).collect();
        assert_eq!(labels, ["Automatisk", "Grafikkort", "Processor"]);
        assert_eq!(Row::Decoder.current(), Some(0));
        Row::Decoder.set("software");
        assert_eq!(Row::Decoder.current(), Some(2));
        Row::Decoder.set("hardware");
        assert_eq!(Row::Decoder.current(), Some(1));
        Row::Decoder.set("auto");
        assert_eq!(Row::Decoder.current(), Some(0));
        assert!(Row::Decoder.text(Some(0)).contains("NVIDIA"));
        assert!(Row::Decoder.text(Some(0)).contains("I brug:"));
    }

    #[test]
    fn grafikkort_is_greyed_out_when_no_hardware_decoder_exists() {
        if !crate::decoder::offered() {
            return;
        }
        assert!(Row::Decoder.enabled(1), "not looked yet: usable");
        crate::decoder::set_available(Vec::new());
        assert!(!Row::Decoder.enabled(1));
        assert!(Row::Decoder.enabled(0) && Row::Decoder.enabled(2));
        let ch = &Row::Decoder.choices()[1];
        assert_eq!(Row::Decoder.choice_label(ch), "Grafikkort (ikke tilgængelig)");
        crate::decoder::set_available(vec!["nvh264dec".into()]);
        assert!(Row::Decoder.enabled(1));
        assert_eq!(Row::Decoder.choice_label(ch), "Grafikkort (NVIDIA NVDEC)");
    }
}
