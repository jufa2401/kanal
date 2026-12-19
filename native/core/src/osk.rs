//! On-screen keyboard for Søg: a pure model of `SearchView`'s keyboard in `src/dr/views/search.ts` (layout, focus
//! movement with wrap, Up/Down by position between lines of different key widths, what each key does).
//!
//! Layout (æøå included; the voice key only where the device can listen, which a TV cannot):
//! ```text
//! a b c d e f g h i j k l m n o
//! p q r s t u v w x y z æ ø å Slet
//! 1 2 3 4 5 6 7 8 9 0 [Tale] Mellemrum Ryd        (Mellemrum is 3 units wide, 2 with Tale; Ryd 2)
//! ```
//! Number keys on the remote type digits whatever has focus: that is the search model's job (`misc::search_model`).

pub const SPACE: &str = "Mellemrum";
pub const DELETE: &str = "Slet";
pub const CLEAR: &str = "Ryd";
pub const VOICE: &str = "Tale";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Char(char),
    Space,
    Delete,
    Clear,
    Voice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OskKey {
    pub kind: KeyKind,
    /// What the key shows ("Tale" is drawn as a microphone)
    pub label: String,
    /// Unit position in the line, for Up/Down between lines
    pub start: u32,
    /// Width in units
    pub units: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
}

/// What a navigation key did
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavResult {
    /// Focus moved within the keyboard
    Moved,
    /// Up on the first line: not handled here (the app moves to the menu)
    AtTop,
    /// Down on the last line: focus leaves the keyboard for the results
    PastBottom,
}

/// What pressing a key (OK) asks for
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OskAction {
    /// Append these characters
    Insert(String),
    /// Remove the last character
    Delete,
    Clear,
    Voice,
}

/// Applies an action to the typed text (Voice leaves it: what is said replaces it later)
pub fn apply(text: &mut String, action: &OskAction) {
    match action {
        OskAction::Insert(s) => text.push_str(s),
        OskAction::Delete => {
            text.pop();
        }
        OskAction::Clear => text.clear(),
        OskAction::Voice => {}
    }
}

pub struct Osk {
    keys: Vec<Vec<OskKey>>,
    line: usize,
    col: usize,
}

fn wide(label: &str, voice: bool) -> u32 {
    match label {
        SPACE => {
            if voice {
                2
            } else {
                3
            }
        }
        CLEAR => 2,
        _ => 1,
    }
}

fn key_of(label: &str) -> KeyKind {
    match label {
        SPACE => KeyKind::Space,
        DELETE => KeyKind::Delete,
        CLEAR => KeyKind::Clear,
        VOICE => KeyKind::Voice,
        other => KeyKind::Char(other.chars().next().unwrap_or(' ')),
    }
}

/// The keyboard's lines as labels (`LINES`)
pub fn lines(voice: bool) -> Vec<Vec<String>> {
    let chars = |s: &str| -> Vec<String> { s.chars().map(String::from).collect() };
    let mut l1 = chars("pqrstuvwxyzæøå");
    l1.push(DELETE.to_string());
    let mut l2 = chars("1234567890");
    if voice {
        l2.push(VOICE.to_string());
    }
    l2.push(SPACE.to_string());
    l2.push(CLEAR.to_string());
    vec![chars("abcdefghijklmno"), l1, l2]
}

impl Osk {
    pub fn new(voice: bool) -> Osk {
        let keys = lines(voice)
            .into_iter()
            .map(|line| {
                let mut start = 0;
                line.into_iter()
                    .map(|label| {
                        let units = wide(&label, voice);
                        let key = OskKey { kind: key_of(&label), label, start, units };
                        start += units;
                        key
                    })
                    .collect()
            })
            .collect();
        Osk { keys, line: 0, col: 0 }
    }

    pub fn lines(&self) -> &[Vec<OskKey>] {
        &self.keys
    }

    /// The focused key's (line, column)
    pub fn focus(&self) -> (usize, usize) {
        (self.line, self.col)
    }

    pub fn focused(&self) -> &OskKey {
        &self.keys[self.line][self.col]
    }

    /// On the first line (the app's menu is above)
    pub fn at_top(&self) -> bool {
        self.line == 0
    }

    pub fn nav(&mut self, nav: Nav) -> NavResult {
        let n = self.keys[self.line].len();
        match nav {
            Nav::Left => self.col = (self.col + n - 1) % n,
            Nav::Right => self.col = (self.col + 1) % n,
            Nav::Up => {
                if self.line == 0 {
                    return NavResult::AtTop;
                }
                self.go_to_line(self.line - 1);
            }
            Nav::Down => {
                if self.line + 1 < self.keys.len() {
                    self.go_to_line(self.line + 1);
                } else {
                    return NavResult::PastBottom;
                }
            }
        }
        NavResult::Moved
    }

    /// Up/Down between lines: the key under the same spot (`toLine`)
    fn go_to_line(&mut self, line: usize) {
        let key = &self.keys[self.line][self.col];
        // Twice the middle, to stay in integers
        let middle2 = 2 * key.start + key.units;
        let keys = &self.keys[line];
        self.col = keys.iter().position(|k| middle2 < 2 * (k.start + k.units)).unwrap_or(keys.len() - 1);
        self.line = line;
    }

    /// OK on the focused key
    pub fn press(&self) -> OskAction {
        action_of(self.focused().kind)
    }

    /// Back to the first key (a new visit)
    pub fn reset(&mut self) {
        self.line = 0;
        self.col = 0;
    }
}

pub fn action_of(kind: KeyKind) -> OskAction {
    match kind {
        KeyKind::Char(c) => OskAction::Insert(c.to_string()),
        KeyKind::Space => OskAction::Insert(" ".to_string()),
        KeyKind::Delete => OskAction::Delete,
        KeyKind::Clear => OskAction::Clear,
        KeyKind::Voice => OskAction::Voice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(osk: &Osk, line: usize) -> Vec<&str> {
        osk.lines()[line].iter().map(|k| k.label.as_str()).collect()
    }

    #[test]
    fn layout_has_danish_letters_and_digits() {
        let osk = Osk::new(false);
        assert_eq!(osk.lines().len(), 3);
        assert_eq!(labels(&osk, 0).concat(), "abcdefghijklmno");
        assert_eq!(labels(&osk, 1), ["p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "æ", "ø", "å", "Slet"]);
        assert_eq!(labels(&osk, 2), ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "Mellemrum", "Ryd"]);
    }

    #[test]
    fn lines_are_15_units_wide() {
        for voice in [false, true] {
            let osk = Osk::new(voice);
            for line in osk.lines() {
                let last = line.last().unwrap();
                assert_eq!(last.start + last.units, 15, "voice={voice}");
            }
        }
        let osk = Osk::new(true);
        assert_eq!(labels(&osk, 2)[10], "Tale");
        assert_eq!(osk.lines()[2][11].units, 2);
        assert_eq!(osk.lines()[2][12].units, 2);
        let osk = Osk::new(false);
        assert_eq!(osk.lines()[2][10].units, 3);
    }

    #[test]
    fn left_right_wrap() {
        let mut osk = Osk::new(false);
        assert_eq!(osk.nav(Nav::Left), NavResult::Moved);
        assert_eq!(osk.focus(), (0, 14));
        assert_eq!(osk.focused().label, "o");
        osk.nav(Nav::Right);
        assert_eq!(osk.focus(), (0, 0));
        osk.nav(Nav::Right);
        assert_eq!(osk.focus(), (0, 1));
    }

    #[test]
    fn up_at_top_and_down_past_bottom_are_not_handled_here() {
        let mut osk = Osk::new(false);
        assert!(osk.at_top());
        assert_eq!(osk.nav(Nav::Up), NavResult::AtTop);
        osk.nav(Nav::Down);
        osk.nav(Nav::Down);
        assert_eq!(osk.focus().0, 2);
        assert_eq!(osk.nav(Nav::Down), NavResult::PastBottom);
        assert_eq!(osk.focus().0, 2, "focus stays on the keyboard model; the caller moves to the results");
        assert_eq!(osk.nav(Nav::Up), NavResult::Moved);
        assert!(!osk.at_top());
    }

    #[test]
    fn vertical_movement_keeps_the_spot_across_wide_keys() {
        let mut osk = Osk::new(false);
        // Line 0 key 'k' (index 10) sits over the wide Mellemrum (units 10..13) on line 2
        for _ in 0..10 {
            osk.nav(Nav::Right);
        }
        osk.nav(Nav::Down);
        assert_eq!(osk.focused().label, "z"); // line 1 key 10
        osk.nav(Nav::Down);
        assert_eq!(osk.focused().label, "Mellemrum");
        // 'm' (index 12): middle 12.5 is inside Mellemrum (10..13)
        let mut osk = Osk::new(false);
        for _ in 0..12 {
            osk.nav(Nav::Right);
        }
        osk.nav(Nav::Down);
        osk.nav(Nav::Down);
        assert_eq!(osk.focused().label, "Mellemrum");
        // 'n' (13): middle 13.5 is in Ryd (13..15)
        let mut osk = Osk::new(false);
        for _ in 0..13 {
            osk.nav(Nav::Right);
        }
        osk.nav(Nav::Down);
        osk.nav(Nav::Down);
        assert_eq!(osk.focused().label, "Ryd");
        // And back up from Ryd (13..15, middle 14): 'o' on line 1 is index 14 = "Slet" (14..15)
        osk.nav(Nav::Up);
        assert_eq!(osk.focused().label, "Slet");
        osk.nav(Nav::Up);
        assert_eq!(osk.focused().label, "o");
    }

    #[test]
    fn down_from_a_short_line_lands_on_the_last_key() {
        let mut osk = Osk::new(false);
        // Line 1's Slet (14) down to line 2: middle 14.5 -> Ryd
        osk.nav(Nav::Down);
        osk.nav(Nav::Left);
        assert_eq!(osk.focused().label, "Slet");
        osk.nav(Nav::Down);
        assert_eq!(osk.focused().label, "Ryd");
    }

    #[test]
    fn pressing_keys() {
        let mut osk = Osk::new(false);
        let mut text = String::new();
        apply(&mut text, &osk.press());
        assert_eq!(text, "a");
        osk.nav(Nav::Down);
        for _ in 0..11 {
            osk.nav(Nav::Right);
        }
        assert_eq!(osk.focused().label, "æ");
        apply(&mut text, &osk.press());
        assert_eq!(text, "aæ");
        osk.nav(Nav::Right);
        osk.nav(Nav::Right);
        osk.nav(Nav::Right);
        assert_eq!(osk.focused().label, "Slet");
        assert_eq!(osk.press(), OskAction::Delete);
        apply(&mut text, &osk.press());
        assert_eq!(text, "a");
        apply(&mut text, &osk.press());
        apply(&mut text, &osk.press());
        assert_eq!(text, "", "Slet on empty text does nothing");
    }

    #[test]
    fn space_and_clear() {
        let mut text = String::from("hej");
        apply(&mut text, &action_of(KeyKind::Space));
        apply(&mut text, &action_of(KeyKind::Char('å')));
        assert_eq!(text, "hej å");
        apply(&mut text, &action_of(KeyKind::Voice));
        assert_eq!(text, "hej å");
        apply(&mut text, &action_of(KeyKind::Delete));
        assert_eq!(text, "hej ");
        apply(&mut text, &action_of(KeyKind::Clear));
        assert_eq!(text, "");
        let osk = Osk::new(true);
        assert_eq!(action_of(osk.lines()[2][10].kind), OskAction::Voice);
    }
}
