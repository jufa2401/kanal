//! Keys, the section menu and the focus model of a screen's rows. Pure, so it is unit tested.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Forside,
    Live,
    Kategorier,
    Born,
    Guide,
    Sog,
    Konto,
    Indstillinger,
}

impl Section {
    /// The TV app's menu (app.rs SECTIONS): Kategorier and Børn sit between Live and Guide
    pub const ALL: [Section; 8] = [
        Section::Forside,
        Section::Live,
        Section::Kategorier,
        Section::Born,
        Section::Guide,
        Section::Sog,
        Section::Konto,
        Section::Indstillinger,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Forside => "Forside",
            Section::Live => "Live",
            Section::Kategorier => "Kategorier",
            Section::Born => "Børn",
            Section::Guide => "Guide",
            Section::Sog => "Søg",
            Section::Konto => "Konto",
            Section::Indstillinger => "Indstillinger",
        }
    }

    pub fn index(self) -> usize {
        Section::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    /// DR's page behind a catalogue section
    pub fn page_path(self) -> Option<&'static str> {
        match self {
            Section::Forside => Some("/"),
            Section::Kategorier => Some("/kategorier"),
            Section::Born => Some("/ramasjang"),
            _ => None,
        }
    }

    /// From a CLI name: the label, case-insensitive, ASCII spellings for Søg and Børn
    pub fn parse(name: &str) -> Option<Section> {
        let n = name.to_lowercase();
        Section::ALL.into_iter().find(|s| {
            s.label().to_lowercase() == n || (n == "sog" && *s == Section::Sog) || (n == "born" && *s == Section::Born)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Enter,
    /// Esc
    Back,
    /// Backspace: deletes in Søg's query, else Back
    Delete,
    Space,
}

impl Key {
    /// GPUI's key names
    pub fn from_name(key: &str) -> Option<Key> {
        Some(match key {
            "left" => Key::Left,
            "right" => Key::Right,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            "escape" => Key::Back,
            "backspace" => Key::Delete,
            "space" => Key::Space,
            _ => return None,
        })
    }
}

/// What an arrow key did to the focus
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Moved,
    /// Nothing there (an end of a row, the last row)
    Edge,
    /// Up from the first row: the section menu takes the focus (on a section's own screen)
    AtTop,
}

/// The focus in rows of items: each row remembers its column, so Up/Down come back to where they were. Rows with
/// no items are skipped (rows still loading count as empty).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridFocus {
    pub row: usize,
    pub col: usize,
    remembered: Vec<usize>,
}

impl GridFocus {
    pub fn get(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    fn col_for(&self, row: usize, rows: &[usize]) -> usize {
        self.remembered.get(row).copied().unwrap_or(0).min(rows[row].saturating_sub(1))
    }

    /// Focus an item (also from the mouse)
    pub fn set(&mut self, row: usize, col: usize) {
        if self.remembered.len() <= row {
            self.remembered.resize(row + 1, 0);
        }
        self.remembered[row] = col;
        self.row = row;
        self.col = col;
    }

    /// The first row with items (None: nothing to focus)
    pub fn first_row(rows: &[usize]) -> Option<usize> {
        rows.iter().position(|n| *n > 0)
    }

    /// Keeps the focus on an item that exists after the rows changed: the same row if it still has items, else the
    /// nearest one above, else the first
    pub fn clamp(&mut self, rows: &[usize]) {
        if rows.get(self.row).copied().unwrap_or(0) > 0 {
            self.col = self.col.min(rows[self.row] - 1);
            return;
        }
        let above = (0..self.row.min(rows.len())).rev().find(|r| rows[*r] > 0);
        if let Some(r) = above.or_else(|| GridFocus::first_row(rows)) {
            let c = self.col_for(r, rows);
            self.set(r, c);
        }
    }

    pub fn key(&mut self, key: Key, rows: &[usize]) -> Move {
        if rows.get(self.row).copied().unwrap_or(0) == 0 {
            self.clamp(rows);
        }
        let (row, col) = (self.row, self.col);
        let len = rows.get(row).copied().unwrap_or(0);
        match key {
            Key::Left if col > 0 && len > 0 => {
                self.set(row, col - 1);
                Move::Moved
            }
            Key::Right if col + 1 < len => {
                self.set(row, col + 1);
                Move::Moved
            }
            Key::Up => match (0..row.min(rows.len())).rev().find(|r| rows[*r] > 0) {
                Some(r) => {
                    let c = self.col_for(r, rows);
                    self.set(r, c);
                    Move::Moved
                }
                None => Move::AtTop,
            },
            Key::Down => match (row + 1..rows.len()).find(|r| rows[*r] > 0) {
                Some(r) => {
                    let c = self.col_for(r, rows);
                    self.set(r, c);
                    Move::Moved
                }
                None => Move::Edge,
            },
            _ => Move::Edge,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_remember_their_columns_and_skip_empty_rows() {
        let rows = [5, 0, 3];
        let mut f = GridFocus::default();
        assert_eq!(f.key(Key::Right, &rows), Move::Moved);
        f.key(Key::Right, &rows);
        f.key(Key::Right, &rows);
        assert_eq!(f.get(), (0, 3));
        // The empty row is skipped; row 2 has 3 items, so the column clamps
        assert_eq!(f.key(Key::Down, &rows), Move::Moved);
        assert_eq!(f.get(), (2, 0));
        f.key(Key::Right, &rows);
        f.key(Key::Right, &rows);
        assert_eq!(f.key(Key::Right, &rows), Move::Edge);
        assert_eq!(f.key(Key::Down, &rows), Move::Edge);
        f.key(Key::Up, &rows);
        assert_eq!(f.get(), (0, 3));
        assert_eq!(f.key(Key::Up, &rows), Move::AtTop);
        f.key(Key::Down, &rows);
        assert_eq!(f.get(), (2, 2));
    }

    #[test]
    fn clamp_finds_an_item_when_rows_change() {
        let mut f = GridFocus::default();
        f.set(2, 4);
        f.clamp(&[3, 0, 2]);
        assert_eq!(f.get(), (2, 1));
        f.clamp(&[3, 0, 0]);
        assert_eq!(f.get(), (0, 0));
        let mut g = GridFocus::default();
        g.clamp(&[0, 0, 4]);
        assert_eq!(g.get(), (2, 0));
        // Nothing at all: stays
        let mut h = GridFocus::default();
        h.clamp(&[]);
        assert_eq!(h.get(), (0, 0));
    }

    #[test]
    fn names() {
        assert_eq!(Section::parse("live"), Some(Section::Live));
        assert_eq!(Section::parse("Søg"), Some(Section::Sog));
        assert_eq!(Section::parse("sog"), Some(Section::Sog));
        assert_eq!(Section::parse("born"), Some(Section::Born));
        assert_eq!(Section::parse("nope"), None);
        assert_eq!(Section::Born.page_path(), Some("/ramasjang"));
        assert_eq!(Key::from_name("escape"), Some(Key::Back));
        assert_eq!(Key::from_name("backspace"), Some(Key::Delete));
        assert_eq!(Key::from_name("a"), None);
    }
}
