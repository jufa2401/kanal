//! Key help (GUIDE, or Indstillinger › Fjernbetjening): `src/dr/ui/keyhelp.ts` as data. Which keys do what at each
//! place, in Danish, for LG's remote and Google TV's, the colour keys' texts, and the drawing of the remotes
//! (key positions in the drawing's pixels). The UI draws; this decides what to write.
//!
//! Texts use ↑↓←→ (the app's font has no ▲▼).

use crate::misc::keymap::{Key, RemoteKind, blue_action, BlueAction};

/// Where the user is when GUIDE is pressed
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpPlace {
    LivePlayer,
    VodPlayer,
    Live,
    Guide,
    Detail,
    Section,
    Tiles,
    Search,
    Menu,
    Settings,
    Offline,
    Other,
}

/// A key and what it does
pub type Line = (&'static str, &'static str);

pub struct PlaceHelp {
    pub title: &'static str,
    pub lines: &'static [Line],
}

/// The most lines a place has
pub const HERE_MAX: usize = 5;

/// Every place's keys (`HERE`)
pub fn place_help(place: HelpPlace) -> PlaceHelp {
    match place {
        HelpPlace::LivePlayer => PlaceHelp {
            title: "I afspilleren",
            lines: &[
                ("CH + / –", "næste / forrige kanal"),
                ("↑", "infobjælken med beskrivelsen"),
                ("↑ igen eller ↓", "menuen: undertekster, se fra start, programsiden"),
                ("OK", "vis eller skjul infobjælken"),
                ("Tilbage", "ud af fuld skærm"),
            ],
        },
        HelpPlace::VodPlayer => PlaceHelp {
            title: "I afspilleren",
            lines: &[
                ("OK", "pause / afspil"),
                ("← / →", "spol 10 sek. (hurtige tryk: 30 sek.)"),
                ("↑", "infobjælken med beskrivelsen"),
                ("↑ igen eller ↓", "menuen: undertekster, start forfra, programsiden"),
                ("Tilbage", "stop"),
            ],
        },
        HelpPlace::Live => PlaceHelp {
            title: "På Live-siden",
            lines: &[
                ("↑ / ↓", "skift kanal (den spiller i billedet)"),
                ("→", "MERE og programmerne før og efter"),
                ("OK", "se kanalen i fuld skærm"),
                ("Tilbage", "til kanalerne, derefter Forside"),
            ],
        },
        HelpPlace::Guide => PlaceHelp {
            title: "I tv-guiden",
            lines: &[
                ("↑ / ↓", "skift kanal"),
                ("← / →", "programmet før / efter"),
                ("OK", "se programmet, eller hvornår det sendes"),
                ("Tilbage", "Forside"),
            ],
        },
        HelpPlace::Detail => PlaceHelp {
            title: "På programsiden",
            lines: &[
                ("OK", "afspil eller åbn"),
                ("↑ / ↓", "knapper, sæsoner og rækker"),
                ("← / →", "sæson, afsnit eller flise"),
                ("LIST", "programmet eller flisen på Min liste"),
            ],
        },
        HelpPlace::Section => PlaceHelp {
            title: "På siden",
            lines: &[
                ("Pilene", "flyt mellem fliserne"),
                ("OK", "afspil afsnit og film, åbn serier"),
                ("LIST", "flisen på Min liste"),
                ("0 to gange", "fjern flisen fra Se videre / Min liste"),
                ("↑ fra øverst", "menuen"),
            ],
        },
        HelpPlace::Tiles => PlaceHelp {
            title: "På siden",
            lines: &[
                ("Pilene", "flyt mellem fliserne"),
                ("OK", "afspil afsnit og film, åbn serier"),
                ("LIST", "flisen på Min liste"),
                ("0 to gange", "fjern flisen fra Se videre / Min liste"),
            ],
        },
        HelpPlace::Search => PlaceHelp {
            title: "I Søg",
            lines: &[
                ("Pilene og OK", "skriv med tastaturet"),
                ("0 – 9", "skriv tal"),
                ("↓ under tastaturet", "resultaterne"),
                ("LIST", "flisen på Min liste"),
            ],
        },
        HelpPlace::Menu => PlaceHelp {
            title: "I menuen",
            lines: &[
                ("← / →", "Forside, Live, Kategorier, Børn, Søg"),
                ("↓ eller OK", "ind på siden"),
                ("← på Forside", "logoet: log ind, profil, Indstillinger"),
            ],
        },
        HelpPlace::Settings => PlaceHelp {
            title: "I Indstillinger",
            lines: &[
                ("↑ / ↓", "indstilling"),
                ("→ eller OK", "valgene, OK vælger"),
                ("← eller Tilbage", "tilbage til indstillingerne"),
            ],
        },
        HelpPlace::Offline => PlaceHelp {
            title: "Uden internet",
            lines: &[("Tilbage", "luk appen (den fortsætter selv, når nettet er tilbage)")],
        },
        HelpPlace::Other => PlaceHelp {
            title: "Her",
            lines: &[("Pilene og OK", "vælg"), ("Tilbage", "et skridt tilbage")],
        },
    }
}

pub const ALL_PLACES: [HelpPlace; 12] = [
    HelpPlace::LivePlayer,
    HelpPlace::VodPlayer,
    HelpPlace::Live,
    HelpPlace::Guide,
    HelpPlace::Detail,
    HelpPlace::Section,
    HelpPlace::Tiles,
    HelpPlace::Search,
    HelpPlace::Menu,
    HelpPlace::Settings,
    HelpPlace::Offline,
    HelpPlace::Other,
];

/// Google TV's remote has no GUIDE key: its help opens from Indstillinger, so it lists the whole remote
pub const GTV_HELP: [Line; 4] = [
    ("Pilene og OK", "flyt og vælg"),
    ("Hold OK nede", "mere om det, du står på: beskrivelse, programsiden, Min liste, Se videre, markér som set"),
    ("↑ / ↓ i afspilleren", "infobjælken / menuen med undertekster"),
    ("Mikrofonen i Søg", "sig, hvad du søger efter"),
];

/// Google TV's keys that work everywhere
pub const EVERYWHERE_GTV: [Line; 2] =
    [("Tilbage", "et skridt tilbage"), ("Tilbage på Forside", "til Google TV (Kanal venter, hvor du var)")];

pub const COLOURS: [&str; 4] = ["red", "green", "yellow", "blue"];

/// LG's keys that work everywhere; LIST and 0 are ringed on the drawing, so they are listed here when the screen's
/// own lines do not mention them (`lgEverywhere`). `channels`: the names on keys 1-4.
pub fn lg_everywhere(here: &[Line], channels: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![
        if channels.is_empty() {
            ("1 – 4".to_string(), "live-kanalerne".to_string())
        } else {
            (format!("1 – {}", channels.len()), channels.join(", "))
        },
        ("5".into(), "Live-siden".into()),
        ("8 / 9".into(), "Dokumentar / Nyheder".into()),
        ("Tilbage".into(), "et skridt tilbage".into()),
        ("GUIDE".into(), "denne oversigt, med tasterne der hvor du er (også i afspilleren)".into()),
    ];
    let says = |key: &str| here.iter().any(|l| l.0 == key);
    let list = !says("LIST");
    let zero = !says("0 to gange");
    if list || zero {
        out.push(if list && zero {
            ("LIST · 0 to gange".into(), "flisen på Min liste · fjern den fra Se videre / Min liste".into())
        } else if list {
            ("LIST".into(), "flisen på Min liste".into())
        } else {
            ("0 to gange".into(), "fjern flisen fra Se videre / Min liste".into())
        });
    }
    out
}

/// The colour keys section's four lines (red, green, yellow, blue) for a place
pub fn colour_lines(place: HelpPlace) -> [Line; 4] {
    let player = matches!(place, HelpPlace::LivePlayer | HelpPlace::VodPlayer);
    [
        ("Rød", "start forfra på Forside"),
        ("Grøn", "Mit indhold"),
        ("Gul", "Søg"),
        ("Blå", if player { "infobjælken" } else { "hele teksten om programmet" }),
    ]
}

/// Everything the panel writes
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpContent {
    pub kind: RemoteKind,
    pub here_title: String,
    pub here: Vec<(String, String)>,
    pub everywhere: Vec<(String, String)>,
    /// LG's remote only: the title and the four lines; the lines are dimmed when `colours_on` is false
    pub colour_title: Option<String>,
    pub colours: Vec<(String, String)>,
    pub colours_on: bool,
    pub hint: String,
}

fn owned(lines: &[Line]) -> Vec<(String, String)> {
    lines.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

/// `KeyHelp.show`: `channels`: the names on keys 1-4; `colour_keys`: enabled in Indstillinger; `can_listen`: the
/// device can listen (shows Google TV's "Mikrofonen i Søg")
pub fn compose(place: HelpPlace, channels: &[String], colour_keys: bool, kind: RemoteKind, can_listen: bool) -> HelpContent {
    let here = place_help(place);
    if kind == RemoteKind::Gtv {
        return HelpContent {
            kind,
            here_title: "Fjernbetjeningen".into(),
            here: owned(&GTV_HELP.iter().filter(|l| l.0 != "Mikrofonen i Søg" || can_listen).copied().collect::<Vec<_>>()),
            everywhere: owned(&EVERYWHERE_GTV),
            colour_title: None,
            colours: vec![],
            colours_on: false,
            hint: "Tilbage eller OK: luk".into(),
        };
    }
    HelpContent {
        kind,
        here_title: here.title.into(),
        here: owned(here.lines),
        everywhere: lg_everywhere(here.lines, channels),
        colour_title: Some(
            if colour_keys { "Farveknapperne" } else { "Farveknapperne  ·  slået fra i Indstillinger" }.into(),
        ),
        colours: owned(&colour_lines(place)),
        colours_on: colour_keys,
        hint: "GUIDE eller Tilbage: luk".into(),
    }
}

/// What a key does while the help is open (`KeyHelp.onKey`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpKey {
    /// The key closes the panel
    pub close: bool,
    /// The key is used up (otherwise it goes on to the app)
    pub used: bool,
}

/// While open: GUIDE, Back and OK close it, the arrows and a held OK are swallowed (stay open); other keys close it
/// and pass on
pub fn help_key(key: Key) -> HelpKey {
    if key.is_arrow() || key == Key::Hold {
        return HelpKey { close: false, used: true };
    }
    HelpKey { close: true, used: matches!(key, Key::Guide | Key::Back | Key::Ok) }
}

/// What blue does where, in words for the colour line: kept in step with `keymap::blue_action`
pub fn blue_text(place: HelpPlace) -> &'static str {
    match blue_action(place) {
        BlueAction::InfoBar => "infobjælken",
        _ => "hele teksten om programmet",
    }
}

// ---- the drawings

/// A key of the remote as drawn, in the drawing's pixels; `parts`: its text from top to bottom, '@name' for an
/// icon; `used`: it does something in the app
#[derive(Clone, Copy, Debug)]
pub struct RemoteKey {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub parts: &'static [&'static str],
    pub used: bool,
    pub cls: &'static str,
}

const fn rk(x: i32, y: i32, w: i32, h: i32, parts: &'static [&'static str], used: bool, cls: &'static str) -> RemoteKey {
    RemoteKey { x, y, w, h, parts, used, cls }
}

/// LG's Magic Remote (AN-MR650 layout), top to bottom
pub const REMOTE: [RemoteKey; 28] = [
    rk(36, 26, 34, 34, &["@power"], false, "power"),
    rk(170, 28, 46, 30, &["STB", "PWR"], false, "small"),
    rk(30, 73, 58, 26, &["1"], true, ""),
    rk(94, 73, 58, 26, &["2"], true, ""),
    rk(158, 73, 58, 26, &["3"], true, ""),
    rk(30, 111, 58, 26, &["4"], true, ""),
    rk(94, 111, 58, 26, &["5"], true, ""),
    rk(158, 111, 58, 26, &["6"], false, ""),
    rk(30, 149, 58, 26, &["7"], false, ""),
    rk(94, 149, 58, 26, &["8"], true, ""),
    rk(158, 149, 58, 26, &["9"], true, ""),
    rk(30, 187, 58, 26, &["LIST"], true, "word"),
    rk(94, 187, 58, 26, &["0"], true, ""),
    rk(158, 187, 58, 26, &["@quick"], false, ""),
    rk(28, 236, 48, 92, &["+", "@volume", "–"], false, ""),
    rk(100, 236, 48, 40, &["@mute"], false, ""),
    rk(102, 284, 44, 50, &["@mic"], false, ""),
    rk(172, 236, 48, 92, &["@up", "P", "@down"], true, ""),
    rk(30, 342, 58, 28, &["@home"], false, ""),
    rk(160, 342, 58, 28, &["STB", "MENU"], false, "small"),
    rk(30, 536, 64, 28, &["BACK"], true, "word"),
    rk(154, 536, 64, 28, &["GUIDE"], true, "word"),
    rk(30, 580, 64, 28, &["RECENTS"], false, "small"),
    rk(104, 576, 40, 36, &["@input"], false, ""),
    rk(154, 580, 64, 28, &["@settings"], false, ""),
    rk(30, 654, 58, 22, &[], false, ""),
    rk(95, 654, 58, 22, &[], false, ""),
    rk(160, 654, 58, 22, &[], false, ""),
    // The four colour keys are drawn separately, at x = `colour_pill_x(i)`
];

/// Google TV's remote (Chromecast with Google TV), top to bottom; its wheel is on top
pub const REMOTE_GTV: [RemoteKey; 9] = [
    rk(34, 204, 48, 48, &["@back"], true, ""),
    rk(98, 204, 48, 48, &["@mic"], false, ""),
    rk(34, 268, 48, 48, &["@home"], false, ""),
    rk(98, 268, 48, 48, &["@mute"], false, ""),
    rk(26, 338, 60, 28, &["YouTube"], false, "word"),
    rk(94, 338, 60, 28, &["NETFLIX"], false, "word"),
    rk(34, 520, 48, 40, &["@power"], false, "power"),
    rk(98, 520, 48, 40, &["@input"], false, ""),
    // The volume rocker on its side
    rk(172, 206, 8, 92, &[], false, ""),
];

/// The small words printed on the remote: x, y, width, text
pub const REMOTE_LABELS: [(i32, i32, i32, &str); 4] =
    [(0, 219, 248, "QUICK ACCESS"), (30, 567, 64, "EXIT"), (95, 680, 58, "MAGIC LINK"), (160, 680, 58, "FOCUS")];

/// x of the i-th colour pill on LG's drawing (they sit under the number pad's rows)
pub fn colour_pill_x(i: usize) -> i32 {
    28 + i as i32 * 49
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_has_lines_within_the_panel() {
        for p in ALL_PLACES {
            let h = place_help(p);
            assert!(!h.lines.is_empty() && h.lines.len() <= HERE_MAX, "{p:?}");
            assert!(!h.title.is_empty());
        }
        assert_eq!(place_help(HelpPlace::Search).title, "I Søg");
        assert_eq!(place_help(HelpPlace::Section).lines.len(), 5);
    }

    #[test]
    fn lg_everywhere_adds_list_and_zero_only_when_the_screen_does_not() {
        let names: Vec<String> = ["DR1", "DR2", "DR3", "DR Ramasjang"].iter().map(|s| s.to_string()).collect();
        // Section says both LIST and 0 to gange
        let e = lg_everywhere(place_help(HelpPlace::Section).lines, &names);
        assert_eq!(e.len(), 5);
        assert_eq!(e[0], ("1 – 4".to_string(), "DR1, DR2, DR3, DR Ramasjang".to_string()));
        // Detail says LIST but not 0
        let e = lg_everywhere(place_help(HelpPlace::Detail).lines, &names);
        assert_eq!(e.last().unwrap().0, "0 to gange");
        // Offline says neither
        let e = lg_everywhere(place_help(HelpPlace::Offline).lines, &names);
        assert_eq!(e.last().unwrap().0, "LIST · 0 to gange");
        // Search says LIST only
        let e = lg_everywhere(place_help(HelpPlace::Search).lines, &[]);
        assert_eq!(e[0], ("1 – 4".to_string(), "live-kanalerne".to_string()));
        assert_eq!(e.last().unwrap().0, "0 to gange");
        // Names fewer than four
        let e = lg_everywhere(&[], &names[..2]);
        assert_eq!(e[0].0, "1 – 2");
    }

    #[test]
    fn lg_composition() {
        let c = compose(HelpPlace::Search, &[], true, RemoteKind::Lg, false);
        assert_eq!(c.here_title, "I Søg");
        assert_eq!(c.here.len(), 4);
        assert_eq!(c.colour_title.as_deref(), Some("Farveknapperne"));
        assert_eq!(c.colours.len(), 4);
        assert_eq!(c.colours[3], ("Blå".to_string(), "hele teksten om programmet".to_string()));
        assert!(c.colours_on);
        assert_eq!(c.hint, "GUIDE eller Tilbage: luk");
        let c = compose(HelpPlace::VodPlayer, &[], false, RemoteKind::Lg, false);
        assert_eq!(c.colour_title.as_deref(), Some("Farveknapperne  ·  slået fra i Indstillinger"));
        assert_eq!(c.colours[3].1, "infobjælken");
        assert!(!c.colours_on);
    }

    #[test]
    fn gtv_composition_lists_the_whole_remote() {
        let c = compose(HelpPlace::Search, &[], true, RemoteKind::Gtv, false);
        assert_eq!(c.here_title, "Fjernbetjeningen");
        assert_eq!(c.here.len(), 3, "no microphone line where the device cannot listen");
        let c = compose(HelpPlace::Search, &[], true, RemoteKind::Gtv, true);
        assert_eq!(c.here.len(), 4);
        assert_eq!(c.everywhere.len(), 2);
        assert!(c.colour_title.is_none() && c.colours.is_empty());
        assert_eq!(c.hint, "Tilbage eller OK: luk");
    }

    #[test]
    fn help_keys() {
        for k in [Key::Up, Key::Down, Key::Left, Key::Right, Key::Hold] {
            assert_eq!(help_key(k), HelpKey { close: false, used: true });
        }
        for k in [Key::Guide, Key::Back, Key::Ok] {
            assert_eq!(help_key(k), HelpKey { close: true, used: true });
        }
        assert_eq!(help_key(Key::Digit(3)), HelpKey { close: true, used: false });
        assert_eq!(help_key(Key::Blue), HelpKey { close: true, used: false });
    }

    #[test]
    fn blue_text_agrees_with_the_colour_lines() {
        for p in ALL_PLACES {
            assert_eq!(colour_lines(p)[3].1, blue_text(p), "{p:?}");
        }
    }

    #[test]
    fn drawings() {
        // The number pad's used keys: 1 2 3 4 5 8 9 0 and LIST
        let used: Vec<&str> = REMOTE.iter().filter(|k| k.used).map(|k| k.parts[0]).collect();
        assert_eq!(used, ["1", "2", "3", "4", "5", "8", "9", "LIST", "0", "@up", "BACK", "GUIDE"]);
        assert_eq!(REMOTE_GTV.iter().filter(|k| k.used).count(), 1);
        assert_eq!(colour_pill_x(3), 175);
        assert_eq!(REMOTE_LABELS[0].3, "QUICK ACCESS");
    }
}
