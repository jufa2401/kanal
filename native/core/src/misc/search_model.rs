//! Søg as a pure model: `src/dr/views/search.ts` without the drawing. The typed text, the keyboard (`osk`), the
//! focus (keyboard or a result row), the debounce, the status line and the result rows. The UI feeds it keys and
//! the clock, runs the searches it asks for on a worker thread and hands the answers back.
//!
//! Flow:
//! 1. `on_key(key, now_ms, kept)` after every key; act on the returned `KeyOutcome`.
//! 2. Every frame (or at `next_due()`): `poll(now_ms)`; on `Some(Ask)` run `Searcher::search(term)` off the UI thread
//!    and call `deliver(ask.seq, result)` with the answer. A late answer for older text is ignored (`false`).
//! 3. Draw `query_display()`, `status()`, the keyboard (`osk()`, `focus()`) and `rows()`.

use crate::api::search::{LIST_SIZE, SearchItem, SearchResult};
use crate::misc::keymap::Key;
use crate::osk::{self, Nav, NavResult, Osk, OskAction};

/// Search delay after the last key. Moving to the next key takes longer, so each letter is searched; a cached term
/// shows at once
pub const SEARCH_MS: u64 = 150;
/// A search that failed runs again after this (the network may be back)
pub const SEARCH_AGAIN_MS: u64 = 30_000;
/// DR searches from two characters on
pub const MIN_CHARS: usize = 2;

pub const PLACEHOLDER: &str = "Søg efter programmer";
pub const STATUS_LETTERS: &str = "Alle programmer fra A til Å";
pub const STATUS_SEARCHING: &str = "Søger …";
pub const STATUS_FAILED: &str = "Søgningen virker ikke lige nu. Tjek netværket.";
pub const TOAST_NO_VOICE: &str = "Tale virker ikke på denne enhed.";

/// "Skriv mindst 2 tegn for at søge – eller vælg et bogstav"
pub fn status_too_short() -> String {
    format!("Skriv mindst {MIN_CHARS} tegn for at søge – eller vælg et bogstav")
}

pub fn status_no_results(term: &str) -> String {
    format!("Ingen resultater for \"{term}\".")
}

/// A letter of A-Å: opens all titles starting with it (the page `/a-aa/<letter>`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    /// `letter-A`
    pub id: String,
    /// `A` … `Å`, `0-9`
    pub title: String,
    /// `/a-aa/a`
    pub path: String,
}

/// `letterRows`: A-Z, Æ, Ø, Å and 0-9
pub fn letters() -> Vec<Letter> {
    "ABCDEFGHIJKLMNOPQRSTUVWXYZÆØÅ"
        .chars()
        .map(String::from)
        .chain(std::iter::once("0-9".to_string()))
        .map(|l| Letter { id: format!("letter-{l}"), path: format!("/a-aa/{}", l.to_lowercase()), title: l })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
// A search result is one or the other, in a list of at most a few hundred: boxing would touch every match
#[allow(clippy::large_enum_variant)]
pub enum ResultItem {
    Letter(Letter),
    Item(SearchItem),
}

impl ResultItem {
    pub fn id(&self) -> &str {
        match self {
            ResultItem::Letter(l) => &l.id,
            ResultItem::Item(i) => &i.id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStyle {
    /// Text links (the letters)
    Text,
    /// Landscape tiles (results)
    Landscape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResultRow {
    /// `a-aa`, `series`, `movies`, `playable`
    pub id: String,
    /// "Serier", "Film", "Programmer og afsnit" ("" for the letters)
    pub title: String,
    pub style: RowStyle,
    pub items: Vec<ResultItem>,
}

impl ResultRow {
    fn same_as(&self, other: &ResultRow) -> bool {
        self.id == other.id
            && self.items.len() == other.items.len()
            && self.items.iter().zip(&other.items).all(|(a, b)| a.id() == b.id())
    }
}

fn items_row(id: &str, title: &str, items: &[SearchItem]) -> ResultRow {
    ResultRow {
        id: id.to_string(),
        title: title.to_string(),
        style: RowStyle::Landscape,
        items: items.iter().cloned().map(ResultItem::Item).collect(),
    }
}

/// `showResults`' rows: series, films and programmes/episodes (the last cut to `LIST_SIZE`), empty groups left out
pub fn result_rows(result: &SearchResult) -> Vec<ResultRow> {
    let mut rows = Vec::new();
    if !result.series.is_empty() {
        rows.push(items_row("series", "Serier", &result.series));
    }
    if !result.movies.is_empty() {
        rows.push(items_row("movies", "Film", &result.movies));
    }
    if !result.playable.is_empty() {
        rows.push(items_row("playable", "Programmer og afsnit", &result.playable[..result.playable.len().min(LIST_SIZE)]));
    }
    rows
}

fn letter_row() -> ResultRow {
    ResultRow {
        id: "a-aa".to_string(),
        title: String::new(),
        style: RowStyle::Text,
        items: letters().into_iter().map(ResultItem::Letter).collect(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Keyboard,
    /// The i-th shown (non-empty) row
    Results(usize),
}

/// A search the UI should run now
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub term: String,
    /// Give this back with the answer
    pub seq: u64,
}

/// What a key did
#[derive(Clone, Debug, PartialEq)]
pub enum KeyOutcome {
    /// Not used here (the app does what it does with it: Up from the top moves to the menu, Back goes back, ...)
    Unused,
    /// Used; redraw
    Handled,
    /// Left/Right in a result row: its focus moved (wrapping); the focused item changed (`focused_item`, for prefetch)
    RowMoved,
    /// OK on a result: open it (a letter opens its A-Å page)
    Open(ResultItem),
    /// LIST on a result: put on "Min liste"
    AddToList(SearchItem),
    /// Show a message (`toast`)
    Toast(String),
    /// Listen and then `heard(said, ..)` (only where the device can)
    Listen,
}

pub struct SearchModel {
    osk: Osk,
    text: String,
    status: String,
    rows: Vec<ResultRow>,
    /// Per row: the focused column
    cols: Vec<usize>,
    focus: Focus,
    has_focus: bool,
    /// Increases with every search, so a late answer for older text is ignored
    asked: u64,
    /// When the pending search is due, and for what
    due: Option<(u64, String)>,
    /// The search that failed last, and when it runs again (set at the first `poll` after the failure)
    failed: Option<(Option<u64>, String)>,
    voice: bool,
}

impl SearchModel {
    /// `voice`: the device can listen (never on the TV; a remote's microphone key then types what is said)
    pub fn new(voice: bool) -> SearchModel {
        let mut m = SearchModel {
            osk: Osk::new(voice),
            text: String::new(),
            status: String::new(),
            rows: Vec::new(),
            cols: Vec::new(),
            focus: Focus::Keyboard,
            has_focus: true,
            asked: 0,
            due: None,
            failed: None,
            voice,
        };
        m.show_letters();
        m
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The query line: the text, or the placeholder (second value: it is the placeholder)
    pub fn query_display(&self) -> (&str, bool) {
        if self.text.is_empty() { (PLACEHOLDER, true) } else { (&self.text, false) }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn osk(&self) -> &Osk {
        &self.osk
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// The rows that show (non-empty)
    pub fn rows(&self) -> Vec<&ResultRow> {
        self.rows.iter().filter(|r| !r.items.is_empty()).collect()
    }

    /// The focused column of each shown row
    pub fn row_col(&self, shown_row: usize) -> usize {
        let idx = self.shown_indices().get(shown_row).copied();
        idx.map_or(0, |i| self.cols[i])
    }

    /// The result in focus, while the results have focus
    pub fn focused_item(&self) -> Option<&ResultItem> {
        match self.focus {
            Focus::Keyboard => None,
            Focus::Results(r) => {
                let i = *self.shown_indices().get(r)?;
                self.rows[i].items.get(self.cols[i])
            }
        }
    }

    /// Up on the first keyboard line leaves Søg (`atTop`)
    pub fn at_top(&self) -> bool {
        self.focus == Focus::Keyboard && self.osk.at_top()
    }

    /// The menu slides away while focus is down in the results (`menuHidden`)
    pub fn menu_hidden(&self) -> bool {
        matches!(self.focus, Focus::Results(_))
    }

    /// The view loses or gets the app's focus (the menu has it): nothing is marked while it has not
    pub fn set_focused(&mut self, focused: bool) {
        self.has_focus = focused;
    }

    pub fn has_focus(&self) -> bool {
        self.has_focus
    }

    fn shown_indices(&self) -> Vec<usize> {
        (0..self.rows.len()).filter(|&i| !self.rows[i].items.is_empty()).collect()
    }

    // ---- keys

    /// `onKey`. `kept`: DR's answer for this term is cached (`Searcher::is_kept`), so it is searched at once
    pub fn on_key(&mut self, key: Key, now_ms: u64, kept: &dyn Fn(&str) -> bool) -> KeyOutcome {
        // Number keys type digits wherever the focus is
        if let Some(n) = key.digit() {
            self.type_chars(&n.to_string(), now_ms, kept);
            return KeyOutcome::Handled;
        }
        if let Focus::Results(row) = self.focus {
            return self.row_key(key, row);
        }
        let nav = match key {
            Key::Left => Nav::Left,
            Key::Right => Nav::Right,
            Key::Up => Nav::Up,
            Key::Down => Nav::Down,
            Key::Ok => return self.press(now_ms, kept),
            _ => return KeyOutcome::Unused,
        };
        match self.osk.nav(nav) {
            NavResult::AtTop => KeyOutcome::Unused,
            NavResult::PastBottom => {
                if !self.shown_indices().is_empty() {
                    self.focus = Focus::Results(0);
                }
                KeyOutcome::Handled
            }
            NavResult::Moved => KeyOutcome::Handled,
        }
    }

    fn row_key(&mut self, key: Key, row: usize) -> KeyOutcome {
        let shown = self.shown_indices();
        let idx = shown.get(row).copied();
        match (key, idx) {
            (Key::Left | Key::Right, Some(i)) => {
                let n = self.rows[i].items.len();
                if n > 1 {
                    let d = if key == Key::Left { n - 1 } else { 1 };
                    self.cols[i] = (self.cols[i] + d) % n;
                }
                KeyOutcome::RowMoved
            }
            (Key::Up, _) => {
                self.focus = if row > 0 { Focus::Results(row - 1) } else { Focus::Keyboard };
                KeyOutcome::Handled
            }
            (Key::Down, _) => {
                if row + 1 < shown.len() {
                    self.focus = Focus::Results(row + 1);
                }
                KeyOutcome::Handled
            }
            (Key::Ok, Some(_)) => self.focused_item().cloned().map_or(KeyOutcome::Handled, KeyOutcome::Open),
            (Key::Ok, None) => KeyOutcome::Handled,
            // LIST and a held OK do something on programmes only; a held OK elsewhere acts as OK
            (Key::List, _) => match self.focused_item() {
                Some(ResultItem::Item(it)) if it.listable() => KeyOutcome::AddToList(it.clone()),
                _ => KeyOutcome::Unused,
            },
            (Key::Hold, _) => match self.focused_item() {
                Some(ResultItem::Item(it)) if it.listable() => KeyOutcome::Handled,
                _ => KeyOutcome::Unused,
            },
            _ => KeyOutcome::Unused,
        }
    }

    /// OK on the focused keyboard key
    fn press(&mut self, now_ms: u64, kept: &dyn Fn(&str) -> bool) -> KeyOutcome {
        match self.osk.press() {
            OskAction::Voice => self.voice_key(),
            action => {
                let mut text = self.text.clone();
                osk::apply(&mut text, &action);
                self.set_text(text, now_ms, kept);
                KeyOutcome::Handled
            }
        }
    }

    /// The remote's voice key, from anywhere, or the keyboard's "Tale": listen at once
    pub fn voice_key(&self) -> KeyOutcome {
        if self.voice { KeyOutcome::Listen } else { KeyOutcome::Toast(TOAST_NO_VOICE.to_string()) }
    }

    /// What was said replaces the text
    pub fn heard(&mut self, said: &str, now_ms: u64, kept: &dyn Fn(&str) -> bool) {
        self.set_text(said.to_lowercase(), now_ms, kept);
    }

    fn type_chars(&mut self, chars: &str, now_ms: u64, kept: &dyn Fn(&str) -> bool) {
        let text = format!("{}{chars}", self.text);
        self.set_text(text, now_ms, kept);
    }

    // ---- searching

    /// `setText`: replaces the text and (re)starts the debounce
    pub fn set_text(&mut self, text: String, now_ms: u64, kept: &dyn Fn(&str) -> bool) {
        self.text = text;
        self.due = None;
        self.failed = None;
        let term = self.text.trim().to_string();
        if term.encode_utf16().count() < MIN_CHARS {
            // Anything asked before is out of date
            self.asked += 1;
            self.show_letters();
            if !term.is_empty() {
                self.status = status_too_short();
            }
            return;
        }
        let delay = if kept(&term) { 0 } else { SEARCH_MS };
        self.due = Some((now_ms + delay, term));
    }

    /// When the pending search falls due, for a loop that sleeps
    pub fn next_due(&self) -> Option<u64> {
        self.due.as_ref().map(|(at, _)| *at)
    }

    /// The search to run now, if the debounce has run out. Marks the status "Søger …".
    pub fn poll(&mut self, now_ms: u64) -> Option<Ask> {
        let again = self.failed.as_mut().is_some_and(|(at, _)| now_ms >= *at.get_or_insert(now_ms + SEARCH_AGAIN_MS));
        let term = match &self.due {
            Some((at, _)) if now_ms >= *at => self.due.take()?.1,
            _ if again => self.failed.take()?.1,
            _ => return None,
        };
        self.asked += 1;
        self.status = STATUS_SEARCHING.to_string();
        Some(Ask { term, seq: self.asked })
    }

    /// The answer for `seq`; false when it is for older text (ignored)
    pub fn deliver(&mut self, ask: &Ask, answer: Result<SearchResult, String>) -> bool {
        if ask.seq != self.asked {
            return false;
        }
        match answer {
            Ok(result) => {
                let rows = result_rows(&result);
                self.status = if rows.is_empty() { status_no_results(&ask.term) } else { String::new() };
                self.set_rows(rows);
            }
            Err(_) => {
                self.status = STATUS_FAILED.to_string();
                self.failed = Some((None, ask.term.clone()));
            }
        }
        true
    }

    /// Before anything is typed: A-Å; a letter opens all its titles
    fn show_letters(&mut self) {
        self.status = STATUS_LETTERS.to_string();
        self.set_rows(vec![letter_row()]);
    }

    /// The same as shown (the same titles in each row): kept as they are (the focus stays). Returns whether the rows
    /// were replaced (focus then goes back to the keyboard).
    fn set_rows(&mut self, data: Vec<ResultRow>) -> bool {
        if self.rows.len() == data.len() && self.rows.iter().zip(&data).all(|(a, b)| a.same_as(b)) {
            return false;
        }
        self.cols = vec![0; data.len()];
        self.rows = data;
        self.focus = Focus::Keyboard;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never(_: &str) -> bool {
        false
    }

    fn item(id: &str, kind: &str) -> SearchItem {
        SearchItem { id: id.into(), kind: kind.into(), title: format!("T{id}"), ..Default::default() }
    }

    fn result(series: usize, movies: usize, playable: usize) -> SearchResult {
        SearchResult {
            series: (0..series).map(|i| item(&format!("s{i}"), "show")).collect(),
            movies: (0..movies).map(|i| item(&format!("m{i}"), "movie")).collect(),
            playable: (0..playable).map(|i| item(&format!("p{i}"), "episode")).collect(),
        }
    }

    #[test]
    fn starts_with_the_letters() {
        let m = SearchModel::new(false);
        assert_eq!(m.status(), "Alle programmer fra A til Å");
        assert_eq!(m.query_display(), ("Søg efter programmer", true));
        let rows = m.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "a-aa");
        assert_eq!(rows[0].items.len(), 30);
        assert_eq!(rows[0].style, RowStyle::Text);
        assert!(m.at_top() && !m.menu_hidden());
    }

    #[test]
    fn letters_are_a_to_aa_and_digits() {
        let l = letters();
        assert_eq!(l.len(), 30);
        assert_eq!(l[0], Letter { id: "letter-A".into(), title: "A".into(), path: "/a-aa/a".into() });
        assert_eq!(l[26], Letter { id: "letter-Æ".into(), title: "Æ".into(), path: "/a-aa/æ".into() });
        assert_eq!(l[28].title, "Å");
        assert_eq!(l[29], Letter { id: "letter-0-9".into(), title: "0-9".into(), path: "/a-aa/0-9".into() });
    }

    #[test]
    fn one_character_asks_for_more() {
        let mut m = SearchModel::new(false);
        m.set_text("a".into(), 0, &never);
        assert_eq!(m.status(), "Skriv mindst 2 tegn for at søge – eller vælg et bogstav");
        assert_eq!(m.next_due(), None);
        assert_eq!(m.poll(10_000), None);
        // Whitespace only: no hint, letters status
        m.set_text("  ".into(), 0, &never);
        assert_eq!(m.status(), "Alle programmer fra A til Å");
        // A trailing space does not count
        m.set_text("a ".into(), 0, &never);
        assert_eq!(m.next_due(), None);
    }

    #[test]
    fn debounce_waits_150ms_unless_kept() {
        let mut m = SearchModel::new(false);
        m.set_text("ma".into(), 1000, &never);
        assert_eq!(m.next_due(), Some(1150));
        assert_eq!(m.poll(1149), None);
        let ask = m.poll(1150).unwrap();
        assert_eq!(ask, Ask { term: "ma".into(), seq: 1 });
        assert_eq!(m.status(), "Søger …");
        assert_eq!(m.poll(2000), None, "asked once");
        // Typing again restarts the wait
        m.set_text("mat".into(), 2000, &never);
        m.set_text("mata".into(), 2100, &never);
        assert_eq!(m.poll(2200), None);
        assert_eq!(m.poll(2250).unwrap().term, "mata");
        // Kept: at once
        m.set_text("testserie".into(), 3000, &|t| t == "testserie");
        assert_eq!(m.poll(3000).unwrap().term, "testserie");
        // The term is trimmed
        m.set_text("  testserie ".into(), 4000, &|t| t == "testserie");
        assert_eq!(m.poll(4000).unwrap().term, "testserie");
    }

    #[test]
    fn answers_show_rows_and_status() {
        let mut m = SearchModel::new(false);
        m.set_text("ma".into(), 0, &never);
        let ask = m.poll(200).unwrap();
        assert!(m.deliver(&ask, Ok(result(2, 0, 30))));
        assert_eq!(m.status(), "");
        let rows = m.rows();
        assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["series", "playable"]);
        assert_eq!(rows[0].title, "Serier");
        assert_eq!(rows[1].title, "Programmer og afsnit");
        assert_eq!(rows[1].items.len(), 24, "cut to LIST_SIZE");
        assert_eq!(rows[0].items.len(), 2);
        assert_eq!(rows[0].style, RowStyle::Landscape);
    }

    #[test]
    fn film_row_title() {
        let rows = result_rows(&result(0, 3, 0));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Film");
    }

    #[test]
    fn empty_answer_and_failure() {
        let mut m = SearchModel::new(false);
        m.set_text("zzzz".into(), 0, &never);
        let ask = m.poll(200).unwrap();
        assert!(m.deliver(&ask, Ok(SearchResult::default())));
        assert_eq!(m.status(), "Ingen resultater for \"zzzz\".");
        assert!(m.rows().is_empty());
        m.set_text("zzzzy".into(), 300, &never);
        let ask = m.poll(500).unwrap();
        assert!(m.deliver(&ask, Err("offline".into())));
        assert_eq!(m.status(), "Søgningen virker ikke lige nu. Tjek netværket.");
        // The network may be back: the same search again after half a minute, once per failure
        assert_eq!((m.poll(6000), m.next_due()), (None, None));
        assert_eq!(m.poll(35_999), None);
        let again = m.poll(36_000).unwrap();
        assert_eq!(again.term, ask.term);
        assert_eq!(m.poll(80_000), None, "under way");
        // Other text meanwhile: that is searched, not the failed one
        m.deliver(&again, Err("offline".into()));
        assert_eq!(m.poll(80_000), None);
        m.set_text("matador".into(), 81_000, &never);
        assert_eq!(m.poll(81_150).map(|a| a.term), Some("matador".into()));
        assert_eq!(m.poll(200_000), None);
    }

    #[test]
    fn late_answers_are_ignored() {
        let mut m = SearchModel::new(false);
        m.set_text("ma".into(), 0, &never);
        let old = m.poll(200).unwrap();
        m.set_text("mat".into(), 300, &never);
        let new = m.poll(500).unwrap();
        assert!(m.deliver(&new, Ok(result(1, 0, 0))));
        assert!(!m.deliver(&old, Ok(result(0, 5, 0))), "older text");
        assert_eq!(m.rows().len(), 1);
        assert_eq!(m.rows()[0].id, "series");
        // Backspacing to one character makes anything in flight out of date
        m.set_text("mata".into(), 600, &never);
        let inflight = m.poll(800).unwrap();
        m.set_text("m".into(), 900, &never);
        assert!(!m.deliver(&inflight, Ok(result(3, 0, 0))));
        assert_eq!(m.rows()[0].id, "a-aa", "the letters are back");
        assert_eq!(m.status(), "Skriv mindst 2 tegn for at søge – eller vælg et bogstav");
    }

    #[test]
    fn same_results_keep_the_focus() {
        let mut m = SearchModel::new(false);
        m.set_text("ma".into(), 0, &never);
        let ask = m.poll(200).unwrap();
        m.deliver(&ask, Ok(result(3, 0, 0)));
        // Down to the results, Right once
        for _ in 0..3 {
            m.on_key(Key::Down, 300, &never);
        }
        assert_eq!(m.focus(), Focus::Results(0));
        m.on_key(Key::Right, 300, &never);
        assert_eq!(m.focused_item().unwrap().id(), "s1");
        // The same answer again (another term, the same titles): nothing changes
        m.set_text("mat".into(), 400, &never);
        let ask = m.poll(600).unwrap();
        m.deliver(&ask, Ok(result(3, 0, 0)));
        assert_eq!(m.focus(), Focus::Results(0));
        assert_eq!(m.focused_item().unwrap().id(), "s1");
        // Different titles: the rows are replaced and focus returns to the keyboard
        m.set_text("matad".into(), 700, &never);
        let ask = m.poll(900).unwrap();
        m.deliver(&ask, Ok(result(2, 0, 0)));
        assert_eq!(m.focus(), Focus::Keyboard);
    }

    #[test]
    fn digits_type_from_anywhere() {
        let mut m = SearchModel::new(false);
        assert_eq!(m.on_key(Key::Digit(1), 0, &never), KeyOutcome::Handled);
        m.on_key(Key::Digit(9), 0, &never);
        assert_eq!(m.text(), "19");
        let ask = m.poll(150).unwrap();
        assert_eq!(ask.term, "19");
        // From the results too
        m.deliver(&ask, Ok(result(1, 0, 0)));
        for _ in 0..3 {
            m.on_key(Key::Down, 200, &never);
        }
        assert!(matches!(m.focus(), Focus::Results(0)));
        m.on_key(Key::Digit(7), 200, &never);
        assert_eq!(m.text(), "197");
        assert!(matches!(m.focus(), Focus::Results(0)), "focus stays until the rows change");
        // The unused 0: typed as a digit as well
        m.on_key(Key::Digit(0), 200, &never);
        assert_eq!(m.text(), "1970");
    }

    #[test]
    fn keyboard_navigation_and_typing() {
        let mut m = SearchModel::new(false);
        // OK on 'a'
        assert_eq!(m.on_key(Key::Ok, 0, &never), KeyOutcome::Handled);
        assert_eq!(m.text(), "a");
        m.on_key(Key::Right, 0, &never);
        m.on_key(Key::Ok, 0, &never);
        assert_eq!(m.text(), "ab");
        // Up on the first line is not handled
        assert_eq!(m.on_key(Key::Up, 0, &never), KeyOutcome::Unused);
        assert!(m.at_top());
        // Other keys are not handled
        assert_eq!(m.on_key(Key::Back, 0, &never), KeyOutcome::Unused);
        assert_eq!(m.on_key(Key::Blue, 0, &never), KeyOutcome::Unused);
        // Down twice: line 2; OK types a digit
        m.on_key(Key::Down, 0, &never);
        m.on_key(Key::Down, 0, &never);
        assert!(!m.at_top());
        m.on_key(Key::Ok, 0, &never);
        assert_eq!(m.text(), "ab2", "line 2, under the b: the 2");
        // Delete: line 1's last key
        let mut m = SearchModel::new(false);
        m.set_text("hej".into(), 0, &never);
        m.on_key(Key::Down, 0, &never);
        m.on_key(Key::Left, 0, &never);
        assert_eq!(m.osk().focused().label, "Slet");
        m.on_key(Key::Ok, 0, &never);
        assert_eq!(m.text(), "he");
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.osk().focused().label, "Ryd");
        m.on_key(Key::Ok, 0, &never);
        assert_eq!(m.text(), "");
        assert_eq!(m.status(), "Alle programmer fra A til Å");
        assert_eq!(m.query_display(), ("Søg efter programmer", true));
    }

    #[test]
    fn danish_letters_and_space_type() {
        let mut m = SearchModel::new(false);
        m.on_key(Key::Down, 0, &never);
        for _ in 0..11 {
            m.on_key(Key::Right, 0, &never);
        }
        m.on_key(Key::Ok, 0, &never);
        m.on_key(Key::Right, 0, &never);
        m.on_key(Key::Ok, 0, &never);
        m.on_key(Key::Right, 0, &never);
        m.on_key(Key::Ok, 0, &never);
        assert_eq!(m.text(), "æøå");
        // Space: line 2's Mellemrum
        let mut m = SearchModel::new(false);
        m.set_text("a".into(), 0, &never);
        m.on_key(Key::Down, 0, &never);
        m.on_key(Key::Down, 0, &never);
        for _ in 0..10 {
            m.on_key(Key::Right, 0, &never);
        }
        assert_eq!(m.osk().focused().label, "Mellemrum");
        m.on_key(Key::Ok, 0, &never);
        assert_eq!(m.text(), "a ");
        assert_eq!(m.query_display(), ("a ", false));
    }

    #[test]
    fn down_from_the_keyboard_enters_the_results_and_up_returns() {
        let mut m = SearchModel::new(false);
        // Letters row is there from the start
        m.on_key(Key::Down, 0, &never);
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.focus(), Focus::Keyboard);
        assert_eq!(m.on_key(Key::Down, 0, &never), KeyOutcome::Handled);
        assert_eq!(m.focus(), Focus::Results(0));
        assert!(m.menu_hidden() && !m.at_top());
        assert_eq!(m.focused_item().unwrap().id(), "letter-A");
        // Left wraps to 0-9
        assert_eq!(m.on_key(Key::Left, 0, &never), KeyOutcome::RowMoved);
        assert_eq!(m.focused_item().unwrap().id(), "letter-0-9");
        assert_eq!(m.row_col(0), 29);
        // OK opens a letter
        match m.on_key(Key::Ok, 0, &never) {
            KeyOutcome::Open(ResultItem::Letter(l)) => assert_eq!(l.path, "/a-aa/0-9"),
            other => panic!("{other:?}"),
        }
        // LIST and a held OK on a letter: unused (a held OK acts as OK)
        assert_eq!(m.on_key(Key::List, 0, &never), KeyOutcome::Unused);
        assert_eq!(m.on_key(Key::Hold, 0, &never), KeyOutcome::Unused);
        // Up returns to the keyboard
        assert_eq!(m.on_key(Key::Up, 0, &never), KeyOutcome::Handled);
        assert_eq!(m.focus(), Focus::Keyboard);
    }

    #[test]
    fn rows_navigation_between_result_rows() {
        let mut m = SearchModel::new(false);
        m.set_text("ma".into(), 0, &never);
        let ask = m.poll(200).unwrap();
        m.deliver(&ask, Ok(result(2, 2, 2)));
        for _ in 0..3 {
            m.on_key(Key::Down, 0, &never);
        }
        assert_eq!(m.focus(), Focus::Results(0));
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.focus(), Focus::Results(1));
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.focus(), Focus::Results(2));
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.focus(), Focus::Results(2), "stays on the last row");
        assert_eq!(m.focused_item().unwrap().id(), "p0");
        m.on_key(Key::Right, 0, &never);
        m.on_key(Key::Right, 0, &never);
        assert_eq!(m.focused_item().unwrap().id(), "p0", "wraps in a row of two");
        m.on_key(Key::Up, 0, &never);
        assert_eq!(m.focus(), Focus::Results(1));
        m.on_key(Key::Up, 0, &never);
        m.on_key(Key::Up, 0, &never);
        assert_eq!(m.focus(), Focus::Keyboard);
        // Other keys are not handled in the results
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.on_key(Key::Back, 0, &never), KeyOutcome::Unused);
    }

    #[test]
    fn open_list_and_hold_on_programmes() {
        let mut m = SearchModel::new(false);
        let mut res = result(1, 0, 0);
        res.playable.push(item("ev", "event"));
        m.set_text("ma".into(), 0, &never);
        let ask = m.poll(200).unwrap();
        m.deliver(&ask, Ok(res));
        for _ in 0..3 {
            m.on_key(Key::Down, 0, &never);
        }
        match m.on_key(Key::Ok, 0, &never) {
            KeyOutcome::Open(ResultItem::Item(i)) => assert_eq!(i.id, "s0"),
            other => panic!("{other:?}"),
        }
        match m.on_key(Key::List, 0, &never) {
            KeyOutcome::AddToList(i) => assert_eq!(i.id, "s0"),
            other => panic!("{other:?}"),
        }
        assert_eq!(m.on_key(Key::Hold, 0, &never), KeyOutcome::Handled);
        // An event cannot go on the list
        m.on_key(Key::Down, 0, &never);
        assert_eq!(m.focused_item().unwrap().id(), "ev");
        assert_eq!(m.on_key(Key::List, 0, &never), KeyOutcome::Unused);
        assert_eq!(m.on_key(Key::Hold, 0, &never), KeyOutcome::Unused);
    }

    #[test]
    fn down_with_no_results_stays_on_the_keyboard() {
        let mut m = SearchModel::new(false);
        m.set_text("zz".into(), 0, &never);
        let ask = m.poll(200).unwrap();
        m.deliver(&ask, Ok(SearchResult::default()));
        for _ in 0..4 {
            m.on_key(Key::Down, 0, &never);
        }
        assert_eq!(m.focus(), Focus::Keyboard);
    }

    #[test]
    fn voice() {
        let m = SearchModel::new(false);
        assert_eq!(m.voice_key(), KeyOutcome::Toast("Tale virker ikke på denne enhed.".into()));
        let mut m = SearchModel::new(true);
        assert_eq!(m.voice_key(), KeyOutcome::Listen);
        m.heard("Test Ørred", 0, &never);
        assert_eq!(m.text(), "test ørred");
        assert_eq!(m.poll(150).unwrap().term, "test ørred");
        // Pressing the microphone key on the keyboard
        let mut m = SearchModel::new(true);
        m.on_key(Key::Down, 0, &never);
        m.on_key(Key::Down, 0, &never);
        for _ in 0..10 {
            m.on_key(Key::Right, 0, &never);
        }
        assert_eq!(m.osk().focused().label, "Tale");
        assert_eq!(m.on_key(Key::Ok, 0, &never), KeyOutcome::Listen);
    }

    #[test]
    fn focus_flag() {
        let mut m = SearchModel::new(false);
        assert!(m.has_focus());
        m.set_focused(false);
        assert!(!m.has_focus());
    }
}
