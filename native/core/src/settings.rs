//! Indstillinger: every setting of src/dr/views/settings.ts (and the wishes of src/dr/player/choices.ts that the
//! settings page shows), with the web app's store keys, defaults and options, backed by the store. The UI draws
//! `rows()`/`choices` and calls `set`; the players read the typed getters.
//!
//! The web app runs on a webOS TV, so `android()` is false here: the remote defaults to LG's, and "Om" is the
//! non-Android text.

use std::sync::Arc;

use crate::api::store::{Store, keys};

// ---- the values (the web app's strings)

/// What the Live tab and key 5 show
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePage {
    List,
    Guide,
}

/// The remote the app is set up for (on Google TV's remote a held OK is a key of its own)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteKind {
    Gtv,
    Lg,
}

/// What OK does on a tile that is a single playable title (an episode, a film or other standalone programme) and on
/// any tile in Se videre: play it, or open the programme's page first (as the web app does)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OkOnEpisode {
    Play,
    Page,
}

/// foreign: only where another language than Danish is spoken; all: Danish for everything
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subtitles {
    Off,
    Foreign,
    All,
}

/// DR's access services, one at a time: the subtitles read aloud, synstolkning, tegnsprog, or syn: DR1syn/DR2syn's
/// mix on live
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Off,
    Spoken,
    Described,
    Signed,
    Syn,
}

/// auto: the best DR has up to 1080p, a step lower while the network cannot keep up (on demand); else at most that
/// picture height
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Auto,
    P1080,
    P720,
    P540,
}

/// Which of subtitles and access was chosen last: it wins where a player cannot do both
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceKind {
    Subtitles,
    Access,
}

macro_rules! string_enum {
    ($t:ident { $($v:ident = $s:expr),+ }) => {
        impl $t {
            pub const ALL: &'static [$t] = &[$($t::$v),+];
            pub fn as_str(self) -> &'static str {
                match self { $($t::$v => $s),+ }
            }
            pub fn parse(s: &str) -> Option<$t> {
                match s { $($s => Some($t::$v),)+ _ => None }
            }
        }
    };
}

string_enum!(LivePage { List = "list", Guide = "guide" });
string_enum!(RemoteKind { Gtv = "gtv", Lg = "lg" });
string_enum!(OkOnEpisode { Play = "play", Page = "page" });
string_enum!(Subtitles { Off = "off", Foreign = "foreign", All = "all" });
string_enum!(Access { Off = "off", Spoken = "spoken", Described = "described", Signed = "signed", Syn = "syn" });
string_enum!(Quality { Auto = "auto", P1080 = "1080", P720 = "720", P540 = "540" });
string_enum!(ChoiceKind { Subtitles = "subtitles", Access = "access" });

impl Subtitles {
    /// choices.ts SUBTITLE_LABELS (DR's own)
    pub fn label(self) -> &'static str {
        match self {
            Subtitles::Off => "Fra",
            Subtitles::Foreign => "Kun fremmedsprog",
            Subtitles::All => "Alle (dansk)",
        }
    }

    /// What plays instead when a wish is not there, best first. Live has no "off" for subtitles (foreign
    /// languages are subtitled in the picture).
    pub fn fallbacks(self) -> &'static [Subtitles] {
        match self {
            Subtitles::Off => &[Subtitles::Off, Subtitles::Foreign],
            Subtitles::Foreign => &[Subtitles::Foreign, Subtitles::Off],
            Subtitles::All => &[Subtitles::All, Subtitles::Foreign, Subtitles::Off],
        }
    }

    /// choices.ts `subtitlesFor`: the subtitles to show among the options (never empty if options is not)
    pub fn among(self, options: &[Subtitles]) -> Option<Subtitles> {
        self.fallbacks().iter().copied().find(|o| options.contains(o)).or_else(|| options.first().copied())
    }
}

impl Access {
    pub fn label(self) -> &'static str {
        match self {
            Access::Off => "Fra",
            Access::Spoken => "Oplæste undertekster",
            Access::Described => "Synstolkning",
            Access::Signed => "Tegnsprogstolkning",
            Access::Syn => "Oplæste undertekster og synstolkning",
        }
    }

    /// DR1syn's mix on demand: synstolkning where the title has it (DR1syn's choice for Danish programmes), else
    /// the subtitles read aloud
    pub fn fallbacks(self) -> &'static [Access] {
        match self {
            Access::Off => &[Access::Off],
            Access::Spoken => &[Access::Spoken, Access::Syn],
            Access::Described => &[Access::Described, Access::Syn],
            Access::Signed => &[Access::Signed],
            Access::Syn => &[Access::Syn, Access::Described, Access::Spoken],
        }
    }

    /// choices.ts `accessFor`: the access service to play among the options (`Off` when none fits)
    pub fn among(self, options: &[Access]) -> Access {
        self.fallbacks().iter().copied().find(|o| options.contains(o)).unwrap_or(Access::Off)
    }
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::Auto => "Automatisk",
            Quality::P1080 => "1080p",
            Quality::P720 => "720p",
            Quality::P540 => "540p",
        }
    }

    /// choices.ts `qualityHeight`: the highest picture height the wished quality plays
    pub fn height(self) -> u32 {
        match self {
            Quality::Auto | Quality::P1080 => 1080,
            Quality::P720 => 720,
            Quality::P540 => 540,
        }
    }
}

// ---- the settings page

/// What the app must do after a setting changed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Live page: the app builds the other Live screen
    RebuildLive,
    /// Remote: on Google TV's, a held OK is a key of its own (`remote_kind() == Gtv`)
    ApplyRemote,
    /// Theme: the app is built again with the theme's sizes (restart the UI)
    Reload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingId {
    LivePage,
    Remote,
    ColourKeys,
    Subtitles,
    Access,
    Quality,
    OkOnEpisode,
    Previews,
    Theme,
    About,
}

/// An action instead of a value: OK runs it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceAction {
    /// Fjernbetjening's "Vis fjernbetjeningen": open the key help panel
    ShowRemote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub value: &'static str,
    pub label: &'static str,
    /// A line under it, saying what it does
    pub text: Option<&'static str>,
    pub action: Option<ChoiceAction>,
}

const fn choice(value: &'static str, label: &'static str, text: &'static str) -> Choice {
    Choice { value, label, text: Some(text), action: None }
}

const fn plain(value: &'static str, label: &'static str) -> Choice {
    Choice { value, label, text: None, action: None }
}

const LIVE_PAGE_CHOICES: &[Choice] = &[
    choice("list", "Kanalliste", "Kanalerne under hinanden; den valgte spiller i hjørnet med programmet og det næste."),
    choice("guide", "Tv-guide", "Alle kanalers programmer på én gang, efter tid. Mere at se, mindre billede."),
];

const REMOTE_CHOICES: &[Choice] = &[
    choice("gtv", "Google TV", "Pilene, OK og Tilbage. Hold OK nede for mere: beskrivelse, programsiden, Min liste og Se videre."),
    choice("lg", "LG", "Også talknapper, farveknapper, LIST, GUIDE og CH +/–, som på LG's fjernbetjening."),
    Choice { value: "", label: "Vis fjernbetjeningen", text: Some("Knapperne og hvad de gør, der hvor du er."), action: Some(ChoiceAction::ShowRemote) },
];

const COLOUR_KEY_CHOICES: &[Choice] = &[
    choice("on", "Til", "Rød: Forside (starter appen forfra). Grøn: Mit indhold. Gul: Søg. Blå: Mere om programmet."),
    choice("off", "Fra", "Farveknapperne gør ingenting i appen."),
];

const SUBTITLE_CHOICES: &[Choice] = &[plain("off", "Fra"), plain("foreign", "Kun fremmedsprog"), plain("all", "Alle (dansk)")];

const ACCESS_CHOICES: &[Choice] = &[
    plain("off", "Fra"),
    plain("spoken", "Oplæste undertekster"),
    plain("described", "Synstolkning"),
    plain("signed", "Tegnsprogstolkning"),
    plain("syn", "Oplæste undertekster og synstolkning"),
];

const QUALITY_CHOICES: &[Choice] = &[
    choice("auto", "Automatisk", "Det bedste DR har, op til 1080p. Et trin lavere når nettet ikke kan følge med."),
    choice("1080", "1080p", "Fuld HD, også når nettet er langsomt (billedet kan så holde pause)."),
    choice("720", "720p", "HD. Mindre at hente, lidt mindre skarpt."),
    choice("540", "540p", "Til et svagt net."),
];

const OK_ON_EPISODE_CHOICES: &[Choice] = &[
    choice("play", "Afspil med det samme", "OK på et afsnit, en film eller noget i Se videre starter det. Hold OK nede for at åbne programsiden."),
    choice("page", "Åbn programsiden", "OK åbner altid programsiden først, hvor Afspil står. Som på DR's egen app."),
];

/// Forhåndsvisninger: DR's short clip in place of the picture once the focus rests on a hero tile or a detail page
/// is open (`clip.rs`). Stored as a string, like the other rows beyond the web app's.
const PREVIEW_CHOICES: &[Choice] = &[
    choice("on", "Til", "Når du bliver stående på et stort banner eller en programside, spiller DR's korte klip uden lyd i stedet for billedet."),
    choice("off", "Fra", "Kun billeder; der starter ingen video, før du selv trykker Afspil."),
];

/// The themes (theme.ts `themes()`): the web app has one
const THEME_CHOICES: &[Choice] = &[plain("standard", "Standard")];

/// Settings in the order of the page
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    pub id: SettingId,
    pub label: &'static str,
    /// The store key (src/core/store.ts's `kanal.v1.<key>`), '' for Om
    pub key: &'static str,
    pub default: &'static str,
    pub choices: &'static [Choice],
    pub effect: Effect,
}

pub const SETTINGS: &[Setting] = &[
    Setting { id: SettingId::LivePage, label: "Live-siden", key: keys::LIVE_PAGE, default: "list", choices: LIVE_PAGE_CHOICES, effect: Effect::RebuildLive },
    Setting { id: SettingId::Remote, label: "Fjernbetjening", key: keys::REMOTE, default: "lg", choices: REMOTE_CHOICES, effect: Effect::ApplyRemote },
    Setting { id: SettingId::ColourKeys, label: "Farveknapper", key: keys::COLOUR_KEYS, default: "on", choices: COLOUR_KEY_CHOICES, effect: Effect::None },
    Setting { id: SettingId::Subtitles, label: "Undertekster", key: keys::SUBTITLES, default: "foreign", choices: SUBTITLE_CHOICES, effect: Effect::None },
    Setting { id: SettingId::Access, label: "Tilgængelighed", key: keys::ACCESS, default: "off", choices: ACCESS_CHOICES, effect: Effect::None },
    Setting { id: SettingId::Quality, label: "Kvalitet", key: keys::QUALITY, default: "auto", choices: QUALITY_CHOICES, effect: Effect::None },
    Setting { id: SettingId::OkOnEpisode, label: "OK på et afsnit", key: keys::OK_ON_EPISODE, default: "play", choices: OK_ON_EPISODE_CHOICES, effect: Effect::None },
    Setting { id: SettingId::Previews, label: "Forhåndsvisninger", key: keys::PREVIEWS, default: "on", choices: PREVIEW_CHOICES, effect: Effect::None },
    Setting { id: SettingId::Theme, label: "Tema", key: keys::THEME, default: "standard", choices: THEME_CHOICES, effect: Effect::Reload },
    Setting { id: SettingId::About, label: "Om Kanal", key: "", default: "", choices: &[], effect: Effect::None },
];

/// The player menus' group headings (choices.ts)
pub const SUBTITLE_HEADING: &str = "Undertekster";
pub const ACCESS_HEADING: &str = "Tilgængelighed";
pub const TITLE: &str = "Indstillinger";

/// The "Om" pane: title and paragraphs. `app_version` is the version of the app that shows it (its own crate's
/// `env!("CARGO_PKG_VERSION")`: the TV app and the desktop app are versioned apart from this crate); `commit` is the
/// git commit the app was built from (`KANAL_COMMIT` at build time), named as the GPL-3.0 source the binary corresponds to
pub fn about(app_version: &str, commit: Option<&str>) -> (String, Vec<String>) {
    let source = match commit {
        Some(c) if !c.is_empty() => format!("GPL-3.0, kildekode: github.com/jufa2401/kanal (bygget fra {c})."),
        _ => "GPL-3.0, kildekode: github.com/jufa2401/kanal.".to_string(),
    };
    (
        format!("Kanal {app_version}"),
        vec![
            format!("En uofficiel afspiller til DR's live-kanaler og programmer, til LG webOS-tv, macOS og Linux, skrevet i Rust. Bygget på Bolli DR af aktiwers (github.com/aktiwers/bolli-dr), forlægget for udseende og funktioner. {source}"),
            "© 2026 jufa2401. Programmer, billeder, navne og logoer er DR's. Kanal er ikke en officiel DR-app og er hverken tilknyttet eller godkendt af DR; log ind med din egen DR-konto.".to_string(),
            "Tak til plx-native, ytnative, moonlight-tv, webOS Homebrew (Homebrew Channel, SDL-webOS), SDL, Zed (GPUI), Longbridge (gpui-kit), OpenH264, Kodi-tilføjelsen for DR TV, yt-dlp og Glasshouse.".to_string(),
        ],
    )
}

pub fn setting(id: SettingId) -> &'static Setting {
    SETTINGS.iter().find(|s| s.id == id).expect("every id is in SETTINGS")
}

/// The settings, kept in the store
#[derive(Clone)]
pub struct Settings {
    store: Arc<Store>,
}

impl Settings {
    pub fn new(store: Arc<Store>) -> Settings {
        Settings { store }
    }

    // ---- typed getters (what the rest of the app asks)

    /// settings.ts `livePage`
    pub fn live_page(&self) -> LivePage {
        if self.store.load::<String>(keys::LIVE_PAGE).as_deref() == Some("guide") { LivePage::Guide } else { LivePage::List }
    }

    /// settings.ts `remoteKind`: as chosen, else the device's own (LG's here)
    pub fn remote_kind(&self) -> RemoteKind {
        self.store.load::<String>(keys::REMOTE).and_then(|s| RemoteKind::parse(&s)).unwrap_or(RemoteKind::Lg)
    }

    /// settings.ts `colourKeys`: whether the colour keys work as shortcuts (the store has a bool)
    pub fn colour_keys(&self) -> bool {
        self.store.load::<bool>(keys::COLOUR_KEYS) != Some(false)
    }

    fn wish<T>(&self, key: &str, parse: fn(&str) -> Option<T>, default: T) -> T {
        self.store.load::<String>(key).and_then(|s| parse(&s)).unwrap_or(default)
    }

    pub fn wished_subtitles(&self) -> Subtitles {
        self.wish(keys::SUBTITLES, Subtitles::parse, Subtitles::Foreign)
    }

    pub fn wished_access(&self) -> Access {
        self.wish(keys::ACCESS, Access::parse, Access::Off)
    }

    /// OK on a single title or in Se videre: what it does (beyond the web app, which always opens the page)
    pub fn ok_on_episode(&self) -> OkOnEpisode {
        self.wish(keys::OK_ON_EPISODE, OkOnEpisode::parse, OkOnEpisode::Play)
    }

    /// OK on a single title plays it at once (the default)
    pub fn ok_plays(&self) -> bool {
        self.ok_on_episode() == OkOnEpisode::Play
    }

    pub fn wished_quality(&self) -> Quality {
        self.wish(keys::QUALITY, Quality::parse, Quality::Auto)
    }

    /// choices.ts `chosenLast`
    pub fn chosen_last(&self) -> ChoiceKind {
        self.wish(keys::CHOICE_LATEST, ChoiceKind::parse, ChoiceKind::Access)
    }

    /// Forhåndsvisninger: whether a resting focus plays DR's short preview clip (on unless switched off; junk in
    /// the store is the default)
    pub fn previews(&self) -> bool {
        self.store.load::<String>(keys::PREVIEWS).as_deref() != Some("off")
    }

    /// The theme's id (the web app falls back to the first theme for an unknown one)
    pub fn theme_id(&self) -> String {
        self.store.load::<String>(keys::THEME).filter(|t| THEME_CHOICES.iter().any(|c| c.value == t)).unwrap_or_else(|| THEME_CHOICES[0].value.to_string())
    }

    // ---- the wishes the players set from their menus (choices.ts)

    pub fn wish_quality(&self, choice: Quality) {
        self.store.save(keys::QUALITY, &choice.as_str());
    }

    pub fn wish_subtitles(&self, choice: Subtitles) {
        self.store.save(keys::SUBTITLES, &choice.as_str());
        self.store.save(keys::CHOICE_LATEST, &ChoiceKind::Subtitles.as_str());
    }

    pub fn wish_access(&self, choice: Access) {
        self.store.save(keys::ACCESS, &choice.as_str());
        self.store.save(keys::CHOICE_LATEST, &ChoiceKind::Access.as_str());
    }

    // ---- the page

    /// Whether the row shows (Farveknapper only on LG's remote)
    pub fn is_shown(&self, id: SettingId) -> bool {
        id != SettingId::ColourKeys || self.remote_kind() == RemoteKind::Lg
    }

    /// The rows that show now, in order
    pub fn rows(&self) -> Vec<&'static Setting> {
        SETTINGS.iter().filter(|s| self.is_shown(s.id)).collect()
    }

    /// The row's current value as one of its choices' `value`s ("on"/"off" for Farveknapper; empty for Om, whose text is `about`)
    pub fn get(&self, id: SettingId) -> String {
        match id {
            SettingId::LivePage => self.live_page().as_str().to_string(),
            SettingId::Remote => self.remote_kind().as_str().to_string(),
            SettingId::ColourKeys => (if self.colour_keys() { "on" } else { "off" }).to_string(),
            SettingId::Subtitles => self.wished_subtitles().as_str().to_string(),
            SettingId::Access => self.wished_access().as_str().to_string(),
            SettingId::Quality => self.wished_quality().as_str().to_string(),
            SettingId::OkOnEpisode => self.ok_on_episode().as_str().to_string(),
            SettingId::Previews => (if self.previews() { "on" } else { "off" }).to_string(),
            SettingId::Theme => self.theme_id(),
            SettingId::About => String::new(),
        }
    }

    /// What the row shows next to its label: the current choice's label (else the raw value)
    pub fn value_label(&self, id: SettingId) -> String {
        let value = self.get(id);
        setting(id).choices.iter().find(|c| c.value == value).map(|c| c.label.to_string()).unwrap_or(value)
    }

    /// The index of the current choice in the row's choices (None: none is current, e.g. Om)
    pub fn current_choice(&self, id: SettingId) -> Option<usize> {
        let value = self.get(id);
        setting(id).choices.iter().position(|c| c.value == value && c.action.is_none())
    }

    /// Picks a choice (not an action's): saved at once. Returns what the app must do about it; `Effect::None` and
    /// no change when `value` is not one of the row's choices.
    pub fn set(&self, id: SettingId, value: &str) -> Effect {
        let s = setting(id);
        if !s.choices.iter().any(|c| c.value == value && c.action.is_none()) {
            return Effect::None;
        }
        match id {
            SettingId::ColourKeys => self.store.save(keys::COLOUR_KEYS, &(value == "on")),
            SettingId::Subtitles => self.wish_subtitles(Subtitles::parse(value).unwrap_or(Subtitles::Foreign)),
            SettingId::Access => self.wish_access(Access::parse(value).unwrap_or(Access::Off)),
            SettingId::About => return Effect::None,
            _ => self.store.save(s.key, &value),
        }
        s.effect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings::new(Arc::new(Store::in_memory()))
    }

    #[test]
    fn defaults_are_the_web_apps() {
        let s = settings();
        assert_eq!(s.live_page(), LivePage::List);
        assert_eq!(s.remote_kind(), RemoteKind::Lg);
        assert!(s.colour_keys());
        assert_eq!((s.wished_subtitles(), s.wished_access(), s.wished_quality()), (Subtitles::Foreign, Access::Off, Quality::Auto));
        assert_eq!((s.chosen_last(), s.theme_id().as_str()), (ChoiceKind::Access, "standard"));
        for row in SETTINGS.iter().filter(|r| r.id != SettingId::About) {
            assert_eq!(s.get(row.id), row.default, "{}", row.label);
            assert!(s.current_choice(row.id).is_some(), "{}", row.label);
        }
    }

    #[test]
    fn rows_in_the_web_apps_order_with_danish_labels() {
        let labels: Vec<_> = SETTINGS.iter().map(|s| s.label).collect();
        assert_eq!(labels, ["Live-siden", "Fjernbetjening", "Farveknapper", "Undertekster", "Tilgængelighed", "Kvalitet", "OK på et afsnit", "Forhåndsvisninger", "Tema", "Om Kanal"]);
        let keys: Vec<_> = SETTINGS.iter().map(|s| s.key).collect();
        assert_eq!(keys, ["livePage", "remote", "colourKeys", "subtitles", "access", "quality", "okOnEpisode", "previews", "theme", ""]);
    }

    #[test]
    fn choices_match_the_label_maps() {
        for (c, v) in SUBTITLE_CHOICES.iter().zip(Subtitles::ALL) {
            assert_eq!((c.value, c.label), (v.as_str(), v.label()));
        }
        assert_eq!(SUBTITLE_CHOICES.len(), Subtitles::ALL.len());
        for (c, v) in ACCESS_CHOICES.iter().zip(Access::ALL) {
            assert_eq!((c.value, c.label), (v.as_str(), v.label()));
        }
        assert_eq!(ACCESS_CHOICES.len(), Access::ALL.len());
        for (c, v) in QUALITY_CHOICES.iter().zip(Quality::ALL) {
            assert_eq!((c.value, c.label), (v.as_str(), v.label()));
        }
        assert_eq!(QUALITY_CHOICES.len(), Quality::ALL.len());
        let previews: Vec<_> = PREVIEW_CHOICES.iter().map(|c| (c.value, c.label)).collect();
        assert_eq!(previews, [("on", "Til"), ("off", "Fra")]);
        assert_eq!(REMOTE_CHOICES[2].action, Some(ChoiceAction::ShowRemote));
    }

    #[test]
    fn set_saves_and_reports_the_effect() {
        let store = Arc::new(Store::in_memory());
        let s = Settings::new(store.clone());
        assert_eq!(s.set(SettingId::LivePage, "guide"), Effect::RebuildLive);
        assert_eq!(s.live_page(), LivePage::Guide);
        assert_eq!(s.set(SettingId::Remote, "gtv"), Effect::ApplyRemote);
        assert_eq!(s.remote_kind(), RemoteKind::Gtv);
        assert_eq!(s.set(SettingId::Quality, "720"), Effect::None);
        assert_eq!(s.wished_quality().height(), 720);
        assert_eq!(s.set(SettingId::Theme, "standard"), Effect::Reload);
        // The web app's store: colourKeys is a bool, the others strings
        assert_eq!(s.set(SettingId::ColourKeys, "off"), Effect::None);
        assert_eq!(store.load::<bool>("colourKeys"), Some(false));
        assert!(!s.colour_keys());
        assert_eq!(store.load::<String>("livePage").as_deref(), Some("guide"));
        assert_eq!(s.value_label(SettingId::Quality), "720p");
        assert_eq!(s.value_label(SettingId::ColourKeys), "Fra");
        assert_eq!(s.value_label(SettingId::About), "");
    }

    #[test]
    fn unknown_values_and_actions_change_nothing() {
        let s = settings();
        assert_eq!(s.set(SettingId::Quality, "4k"), Effect::None);
        assert_eq!(s.set(SettingId::Remote, ""), Effect::None);
        assert_eq!(s.set(SettingId::About, "x"), Effect::None);
        assert_eq!(s.wished_quality(), Quality::Auto);
        assert!(s.store.load_value("remote").is_none());
        // Junk in the store falls back to the defaults, as the web app's `|| default` mostly does
        s.store.save("quality", &"8k");
        s.store.save("remote", &"samsung");
        s.store.save("colourKeys", &"nope");
        assert_eq!((s.wished_quality(), s.remote_kind(), s.colour_keys()), (Quality::Auto, RemoteKind::Lg, true));
    }

    #[test]
    fn colour_keys_row_shows_on_the_lg_remote_only() {
        let s = settings();
        assert!(s.rows().iter().any(|r| r.id == SettingId::ColourKeys));
        s.set(SettingId::Remote, "gtv");
        assert!(!s.is_shown(SettingId::ColourKeys));
        assert_eq!(s.rows().len(), SETTINGS.len() - 1);
        s.set(SettingId::Remote, "lg");
        assert_eq!(s.rows().len(), SETTINGS.len());
    }

    #[test]
    fn the_latest_choice_wins_for_the_players() {
        let s = settings();
        s.wish_subtitles(Subtitles::All);
        assert_eq!(s.chosen_last(), ChoiceKind::Subtitles);
        s.wish_access(Access::Syn);
        assert_eq!((s.chosen_last(), s.wished_subtitles(), s.wished_access()), (ChoiceKind::Access, Subtitles::All, Access::Syn));
        // Through the page too
        s.set(SettingId::Subtitles, "off");
        assert_eq!(s.chosen_last(), ChoiceKind::Subtitles);
    }

    #[test]
    fn settings_survive_a_restart() {
        let dir = crate::api::store::testutil::tempdir("settings");
        let path = dir.join("store.json");
        Settings::new(Arc::new(Store::open(&path))).set(SettingId::LivePage, "guide");
        assert_eq!(Settings::new(Arc::new(Store::open(&path))).live_page(), LivePage::Guide);
    }

    #[test]
    fn fallback_choices_like_choices_ts() {
        use Subtitles as S;
        assert_eq!(S::All.among(&[S::Foreign, S::Off]), Some(S::Foreign));
        assert_eq!(S::Off.among(&[S::Foreign]), Some(S::Foreign));
        assert_eq!(S::Foreign.among(&[S::All]), Some(S::All));
        assert_eq!(S::Foreign.among(&[]), None);
        assert_eq!(Access::Spoken.among(&[Access::Syn, Access::Off]), Access::Syn);
        assert_eq!(Access::Syn.among(&[Access::Spoken]), Access::Spoken);
        assert_eq!(Access::Signed.among(&[Access::Spoken]), Access::Off);
        assert_eq!(Access::Off.among(&[Access::Spoken]), Access::Off);
        assert_eq!((Quality::Auto.height(), Quality::P540.height()), (1080, 540));
    }

    #[test]
    fn ok_on_an_episode_plays_at_once_by_default_and_the_choice_is_kept() {
        let store = Arc::new(Store::in_memory());
        let s = Settings::new(store.clone());
        assert_eq!((s.ok_on_episode(), s.ok_plays()), (OkOnEpisode::Play, true));
        assert_eq!(s.value_label(SettingId::OkOnEpisode), "Afspil med det samme");
        assert_eq!(s.set(SettingId::OkOnEpisode, "page"), Effect::None);
        assert_eq!((s.ok_on_episode(), s.ok_plays()), (OkOnEpisode::Page, false));
        assert_eq!(store.load::<String>("okOnEpisode").as_deref(), Some("page"));
        assert_eq!((s.value_label(SettingId::OkOnEpisode).as_str(), s.current_choice(SettingId::OkOnEpisode)), ("Åbn programsiden", Some(1)));
        // An unknown value changes nothing; junk in the store is the default
        assert_eq!(s.set(SettingId::OkOnEpisode, "never"), Effect::None);
        assert!(!s.ok_plays());
        store.save("okOnEpisode", &"nope");
        assert!(s.ok_plays());
        // Survives a restart
        let dir = crate::api::store::testutil::tempdir("okonepisode");
        let path = dir.join("store.json");
        Settings::new(Arc::new(Store::open(&path))).set(SettingId::OkOnEpisode, "page");
        assert!(!Settings::new(Arc::new(Store::open(&path))).ok_plays());
    }

    #[test]
    fn previews_are_on_by_default_and_the_choice_is_kept() {
        let store = Arc::new(Store::in_memory());
        let s = Settings::new(store.clone());
        assert!(s.previews());
        assert_eq!((s.value_label(SettingId::Previews).as_str(), s.current_choice(SettingId::Previews)), ("Til", Some(0)));
        assert_eq!(s.set(SettingId::Previews, "off"), Effect::None);
        assert!(!s.previews());
        assert_eq!(store.load::<String>("previews").as_deref(), Some("off"));
        assert_eq!(s.value_label(SettingId::Previews), "Fra");
        assert_eq!(s.set(SettingId::Previews, "sometimes"), Effect::None);
        assert!(!s.previews());
        // Junk in the store is the default
        store.save("previews", &"nope");
        assert!(s.previews());
    }

    #[test]
    fn bolli_dr_theme_value_reads_as_standard() {
        // Bolli DR stored its one theme as "bolli" (choice "Bolli"); renamed "standard" ("Standard")
        let s = Settings::new(Arc::new(Store::in_memory()));
        s.store.save(keys::THEME, &"bolli");
        assert_eq!(s.theme_id(), "standard");
        assert_eq!(s.value_label(SettingId::Theme), "Standard");
    }

    #[test]
    fn about_text() {
        let (title, paras) = about("9.8.7", None);
        assert_eq!(title, "Kanal 9.8.7");
        assert_eq!(paras.len(), 3);
        assert!(paras[0].ends_with("github.com/jufa2401/kanal."), "{}", paras[0]);
        let (_, with) = about("9.8.7", Some("0123456789ab"));
        assert!(with[0].ends_with("github.com/jufa2401/kanal (bygget fra 0123456789ab)."), "{}", with[0]);
        assert_eq!(about("9.8.7", Some("")).1, paras);
        assert!(paras[0].contains("Bolli DR") && paras[0].contains("aktiwers") && paras[0].contains("github.com/aktiwers/bolli-dr"), "{}", paras[0]);
        assert!(paras[1].contains("ikke en officiel DR-app"));
        assert!(paras[1].starts_with("© 2026 jufa2401."));
        for credit in ["plx-native", "ytnative", "moonlight-tv", "webOS Homebrew", "SDL", "GPUI", "OpenH264"] {
            assert!(paras[2].contains(credit), "{credit}");
        }
    }
}
