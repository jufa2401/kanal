//! Where the user is in a series: which episodes are finished or part-watched, the one to continue, the season
//! counts, the lines that say it (the detail page's Afspil and meta line, the player's line over the title, the end
//! card) and the season the user was last in. Pure apart from `SeriesMemory` (the store). Both apps call these; the
//! design is in `native/docs/series-nav.md`.
//!
//! The watched state comes from the resume store (`playstate::resume()`): the local positions and, logged in, DR's
//! `/account/profile/watched` map merged in by `playstate::sync_watched`. Callers pass a lookup (`id -> Watched`),
//! so these rules don't care which.

use crate::api::catalog::{Item, Season, format_duration};
use crate::api::store::Store;
use crate::vod::{self, END_MARGIN_S, Watched};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

/// How far one episode is watched
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seen {
    New,
    /// Started; how far (0..1, 0 when the duration is unknown)
    Partly(f32),
    Done,
}

/// An episode's state from its resume entry: finished when DR (or the local copy) says so, or when it stood within
/// the last minute (the same margin the player does not resume into)
pub fn seen(w: Option<&Watched>, duration_s: f64) -> Seen {
    match w {
        Some(w) if w.is_fully_watched => Seen::Done,
        Some(w) if w.position > 0.0 && duration_s > 0.0 && w.position > duration_s - END_MARGIN_S => Seen::Done,
        Some(w) if w.position > 0.0 => Seen::Partly(vod::progress(Some(w), duration_s).unwrap_or(0.0) as f32),
        _ => Seen::New,
    }
}

/// The order the story runs in: by episode number when every episode has one (DR lists some seasons newest first),
/// else DR's order. Indices into `episodes`.
pub fn story_order(episodes: &[Item]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..episodes.len()).collect();
    if episodes.iter().all(|e| e.episode_number > 0) {
        order.sort_by_key(|&i| episodes[i].episode_number);
    }
    order
}

/// An episode's number for the user: DR's, else its place in the list (1 = first)
pub fn number(episodes: &[Item], index: usize) -> u32 {
    match episodes.get(index) {
        Some(e) if e.episode_number > 0 => e.episode_number,
        _ => index as u32 + 1,
    }
}

/// The episode the season's Afspil plays (indices into the episodes as given)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpNext {
    /// Nothing watched yet (or the last one barely started): this one from the start
    Start(usize),
    /// Stopped part way: continue it; seconds left (0 when unknown)
    Continue { index: usize, left_s: u32 },
    /// The one after the last one watched
    Next(usize),
    /// Every episode is finished: the season is done (index: its first, to see again)
    Done(usize),
}

impl UpNext {
    pub fn index(&self) -> usize {
        match *self {
            UpNext::Start(i) | UpNext::Next(i) | UpNext::Done(i) => i,
            UpNext::Continue { index, .. } => index,
        }
    }

    /// The tile's badge: where the user is (nothing when nothing is watched, or all of it)
    pub fn badge(&self) -> &'static str {
        match self {
            UpNext::Continue { .. } => BADGE_CONTINUE,
            UpNext::Next(_) => BADGE_NEXT,
            UpNext::Start(_) | UpNext::Done(_) => "",
        }
    }
}

pub const BADGE_CONTINUE: &str = "Fortsæt";
pub const BADGE_NEXT: &str = "Næste";
/// The player's shelf: the episode playing
pub const BADGE_PLAYING: &str = "Spiller nu";

/// Where the user is in a season. `watched`: the resume entry of an id; `last`: the episode last started in this
/// series (`SeriesMemory`), used when it is in this season and has been touched. None for no episodes.
pub fn up_next(episodes: &[Item], watched: impl Fn(&str) -> Option<Watched>, last: Option<&str>) -> Option<UpNext> {
    let order = story_order(episodes);
    let first = *order.first()?;
    let states: Vec<(Option<Watched>, Seen)> = episodes
        .iter()
        .map(|e| {
            let w = watched(&e.id);
            let s = seen(w.as_ref(), e.duration as f64);
            (w, s)
        })
        .collect();
    let remembered = last.and_then(|id| order.iter().position(|&i| episodes[i].id == id)).filter(|&k| states[order[k]].1 != Seen::New);
    let furthest = order.iter().rposition(|&i| states[i].1 != Seen::New);
    let Some(at) = remembered.or(furthest) else { return Some(UpNext::Start(first)) };
    let resume = |i: usize| {
        let position = states[i].0.as_ref().map_or(0.0, |w| w.position);
        let duration = episodes[i].duration as f64;
        if vod::start_from(position, duration) > 0.0 {
            let left = if duration > position { (duration - position) as u32 } else { 0 };
            UpNext::Continue { index: i, left_s: left }
        } else {
            UpNext::Start(i)
        }
    };
    let i = order[at];
    if let Seen::Partly(_) = states[i].1 {
        return Some(resume(i));
    }
    // Finished: the next one not finished after it; none after it (only the last ones watched, or a newest-first
    // list without numbers): a part-watched one, else the first not finished. Done only when every one is.
    if let Some(&j) = order[at + 1..].iter().find(|&&j| states[j].1 != Seen::Done) {
        return Some(UpNext::Next(j));
    }
    if let Some(&j) = order.iter().find(|&&j| matches!(states[j].1, Seen::Partly(_))) {
        return Some(resume(j));
    }
    match order.iter().find(|&&j| states[j].1 != Seen::Done) {
        Some(&j) => Some(UpNext::Next(j)),
        None => Some(UpNext::Done(first)),
    }
}

/// What a season's Afspil says: "Fortsæt afsnit 5  ·  12 min tilbage", "Afspil afsnit 6", "Se afsnit 1 igen"
pub fn play_label(plan: &UpNext, episodes: &[Item]) -> String {
    let n = number(episodes, plan.index());
    match *plan {
        UpNext::Start(_) | UpNext::Next(_) => format!("Afspil afsnit {n}"),
        UpNext::Continue { left_s: 0, .. } => format!("Fortsæt afsnit {n}"),
        UpNext::Continue { left_s, .. } => format!("Fortsæt afsnit {n}  ·  {} tilbage", format_duration(left_s)),
        UpNext::Done(_) => format!("Se afsnit {n} igen"),
    }
}

/// What a single title's Afspil says (a film, an episode's own page): "Fortsæt  ·  12 min tilbage", "Se igen", "Afspil"
pub fn title_label(w: Option<&Watched>, duration_s: u32) -> String {
    match seen(w, duration_s as f64) {
        Seen::Done => "Se igen".into(),
        Seen::Partly(_) => {
            let position = w.map_or(0.0, |w| w.position);
            if vod::start_from(position, duration_s as f64) <= 0.0 {
                "Afspil".into()
            } else if duration_s as f64 > position {
                format!("Fortsæt  ·  {} tilbage", format_duration((duration_s as f64 - position) as u32))
            } else {
                "Fortsæt".into()
            }
        }
        Seen::New => "Afspil".into(),
    }
}

/// How many of a season's episodes are finished
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Count {
    pub seen: usize,
    pub total: usize,
}

pub fn count(episodes: &[Item], watched: impl Fn(&str) -> Option<Watched>) -> Count {
    let seen = episodes.iter().filter(|e| self::seen(watched(&e.id).as_ref(), e.duration as f64) == Seen::Done).count();
    Count { seen, total: episodes.len() }
}

/// The count's words in the meta line: "5 set", "alle set"; None when none is finished
pub fn seen_words(c: Count) -> Option<String> {
    match c.seen {
        0 => None,
        n if n >= c.total => Some("alle set".into()),
        n => Some(format!("{n} set")),
    }
}

/// The season meta line: "Sæson 2  ·  8 sæsoner  ·  10 afsnit  ·  5 set  ·  2024" (`seasons`: how many the series has)
pub fn season_meta(season_number: u32, seasons: usize, c: Count, year: u32) -> String {
    let mut parts = vec![format!("Sæson {}", if season_number == 0 { 1 } else { season_number })];
    if seasons > 1 {
        parts.push(format!("{seasons} sæsoner"));
    }
    parts.push(format!("{} afsnit", c.total));
    parts.extend(seen_words(c));
    if year > 0 {
        parts.push(year.to_string());
    }
    parts.join("  ·  ")
}

/// A season's row heading in the player's shelf: "Sæson 2  ·  8 afsnit  ·  5 set" (no number: "8 afsnit  ·  5 set")
pub fn season_line(number: Option<u32>, c: Count) -> String {
    let mut parts: Vec<String> = number.map(|n| format!("Sæson {n}")).into_iter().collect();
    parts.push(format!("{} afsnit", c.total));
    parts.extend(seen_words(c));
    parts.join("  ·  ")
}

/// The player's line over the title: "Testserie  ·  Sæson 2  ·  Afsnit 3 af 8". `season`: the number, only when the
/// series has more than one; "af N" only when the episode's number fits the list. '' when there is nothing to say.
pub fn where_line(show: &str, season: Option<u32>, episode: u32, total: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !show.is_empty() {
        parts.push(show.to_string());
    }
    if let Some(s) = season {
        parts.push(format!("Sæson {s}"));
    }
    if episode > 0 {
        parts.push(if total > 0 && episode as usize <= total { format!("Afsnit {episode} af {total}") } else { format!("Afsnit {episode}") });
    }
    parts.join("  ·  ")
}

/// The season of `id` among the series' seasons, for the player's line: its number when there is more than one
pub fn season_number(seasons: &[Season], season_id: &str) -> Option<u32> {
    if seasons.len() < 2 {
        return None;
    }
    seasons.iter().find(|s| s.id == season_id).map(|s| s.number)
}

/// Whether what comes next starts a new season: an episode that is not in the season playing (known: `season`)
pub fn is_new_season(next: &Item, season: &[Item]) -> bool {
    next.kind == "episode" && !season.is_empty() && !season.iter().any(|e| e.id == next.id)
}

/// The end card's line: "Næste: afsnit 3  ·  om 7 s", "Næste sæson: afsnit 1  ·  om 7 s"; without a number the old
/// "Næste afsnit  ·  om 7 s". `seconds_left`: None for no countdown.
pub fn next_line(next: &Item, new_season: bool, seconds_left: Option<u32>) -> String {
    let episode = next.kind == "episode";
    let head = match (new_season, episode && next.episode_number > 0) {
        (true, true) => format!("Næste sæson: afsnit {}", next.episode_number),
        (true, false) => "Næste sæson".to_string(),
        (false, true) => format!("Næste: afsnit {}", next.episode_number),
        (false, false) => vod::next_label(&next.kind).to_string(),
    };
    match seconds_left {
        Some(s) => format!("{head}  ·  om {s} s"),
        None => head,
    }
}

/// The season the page should show instead of the one DR opened it on: the one the user was last in (None: keep)
pub fn opening_season(seasons: &[Season], shown_id: &str, remembered: Option<&At>) -> Option<usize> {
    let at = remembered?;
    if at.season.is_empty() || at.season == shown_id {
        return None;
    }
    seasons.iter().position(|s| s.id == at.season)
}

/// The tiles' marks for a season: each episode's bar (`progress`) and check (`seen`), and the badge on the one where
/// the user is (`badge`: "" for none; the player passes BADGE_PLAYING with the id playing)
pub fn mark(episodes: &mut [Item], watched: impl Fn(&str) -> Option<Watched>, badge_at: Option<(usize, &str)>) {
    for (i, e) in episodes.iter_mut().enumerate() {
        let w = watched(&e.id);
        match seen(w.as_ref(), e.duration as f64) {
            Seen::Done => {
                e.seen = true;
                e.progress = 0.0;
            }
            Seen::Partly(p) => {
                e.seen = false;
                e.progress = p;
            }
            Seen::New => {
                e.seen = false;
                e.progress = 0.0;
            }
        }
        e.badge = match badge_at {
            Some((k, b)) if k == i => b.to_string(),
            _ => String::new(),
        };
    }
}

// ---- the season the user was last in, per series

/// The store key (`kanal.v1.seriesAt`); not one of the web app's
pub const SERIES_KEY: &str = "seriesAt";
/// Series kept
const SERIES_MAX: usize = 200;

/// Where the user was last in a series: its season and episode (DR ids)
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct At {
    pub show: String,
    pub season: String,
    pub episode: String,
}

/// The last episode started in each series, kept in the store (newest last)
pub struct SeriesMemory {
    store: Arc<Store>,
    kept: Mutex<Vec<At>>,
}

impl SeriesMemory {
    pub fn new(store: Arc<Store>) -> SeriesMemory {
        let kept = store.load::<Vec<At>>(SERIES_KEY).unwrap_or_default();
        SeriesMemory { store, kept: Mutex::new(kept) }
    }

    /// An episode started; an empty show or episode is not kept
    pub fn remember(&self, show: &str, season: &str, episode: &str) {
        if show.is_empty() || episode.is_empty() {
            return;
        }
        let at = At { show: show.into(), season: season.into(), episode: episode.into() };
        let mut kept = self.kept.lock().unwrap();
        if kept.last() == Some(&at) {
            return;
        }
        kept.retain(|a| a.show != show);
        kept.push(at);
        let over = kept.len().saturating_sub(SERIES_MAX);
        kept.drain(..over);
        self.store.save(SERIES_KEY, &*kept);
    }

    pub fn recall(&self, show: &str) -> Option<At> {
        if show.is_empty() {
            return None;
        }
        self.kept.lock().unwrap().iter().find(|a| a.show == show).cloned()
    }
}

pub fn memory() -> &'static SeriesMemory {
    static MEMORY: OnceLock<SeriesMemory> = OnceLock::new();
    MEMORY.get_or_init(|| SeriesMemory::new(crate::session::store()))
}

/// The resume store's entry for an id (the lookup the functions above take)
pub fn watched(id: &str) -> Option<Watched> {
    crate::playstate::resume().get(id)
}

// ---- choosing a season tab

/// The season tab chosen, fetched once the focus rests (SEASON_MS; a season already kept: at once)
#[derive(Debug, Default)]
pub struct SeasonPick {
    pub index: usize,
    pub due: Option<u64>,
}

/// A season is fetched once focus rests on its tab this long (ms)
pub const SEASON_MS: u64 = 300;

impl SeasonPick {
    /// Moves to `index` (of `count`); false when it is not a different, existing tab. `now`: the caller's clock (ms)
    pub fn select(&mut self, index: i32, count: usize, now: u64, kept: bool) -> bool {
        if index < 0 || index as usize >= count || index as usize == self.index {
            return false;
        }
        self.index = index as usize;
        self.due = Some(now + if kept { 0 } else { SEASON_MS });
        true
    }

    /// DR did not give the season asked for: it is asked for again after `jobs::RETRY`, unless the focus has moved on
    /// (that season's own wait is then running). Without this its tab stood over another season's episodes for good
    pub fn failed(&mut self, now: u64) {
        if self.due.is_none() {
            self.due = Some(now + crate::jobs::RETRY.as_millis() as u64);
        }
    }

    /// The tab to fetch, once the wait is over (running over the tabs fetches only the last one)
    pub fn poll(&mut self, now: u64) -> Option<usize> {
        match self.due {
            Some(d) if now >= d => {
                self.due = None;
                Some(self.index)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn ep(id: &str, n: u32, duration: u32) -> Item {
        Item { id: id.into(), kind: "episode".into(), episode_number: n, duration, ..Default::default() }
    }

    fn w(position: f64, fully: bool) -> Watched {
        Watched { position, is_fully_watched: fully }
    }

    fn lookup<'a>(m: &'a HashMap<&'a str, Watched>) -> impl Fn(&str) -> Option<Watched> + 'a {
        move |id| m.get(id).cloned()
    }

    /// Eight 30-minute episodes, 1..8 in order
    fn season() -> Vec<Item> {
        (1..=8).map(|n| ep(&format!("e{n}"), n, 1800)).collect()
    }

    #[test]
    fn seen_states() {
        assert_eq!(seen(None, 1800.0), Seen::New);
        assert_eq!(seen(Some(&w(0.0, false)), 1800.0), Seen::New);
        assert_eq!(seen(Some(&w(450.0, false)), 1800.0), Seen::Partly(0.25));
        // Unknown duration: started, no share
        assert_eq!(seen(Some(&w(450.0, false)), 0.0), Seen::Partly(0.0));
        // DR's mark, or the last minute
        assert_eq!(seen(Some(&w(10.0, true)), 1800.0), Seen::Done);
        assert_eq!(seen(Some(&w(1741.0, false)), 1800.0), Seen::Done);
        assert_eq!(seen(Some(&w(1740.0, false)), 1800.0), Seen::Partly(1740.0 / 1800.0));
        // Shorter than the last minute's margin: marked as not seen (position 0) is new, any start is the end
        assert_eq!(seen(Some(&w(0.0, false)), 45.0), Seen::New);
        assert_eq!(seen(Some(&w(5.0, false)), 45.0), Seen::Done);
    }

    #[test]
    fn story_order_follows_the_numbers_when_all_have_one() {
        let newest_first = vec![ep("c", 3, 0), ep("b", 2, 0), ep("a", 1, 0)];
        assert_eq!(story_order(&newest_first), [2, 1, 0]);
        // One without a number: DR's order
        let mixed = vec![ep("c", 3, 0), ep("x", 0, 0), ep("a", 1, 0)];
        assert_eq!(story_order(&mixed), [0, 1, 2]);
        assert!(story_order(&[]).is_empty());
        assert_eq!(number(&mixed, 1), 2);
        assert_eq!(number(&mixed, 0), 3);
    }

    #[test]
    fn nothing_watched_starts_at_episode_one() {
        let eps = season();
        let none = HashMap::new();
        assert_eq!(up_next(&eps, lookup(&none), None), Some(UpNext::Start(0)));
        assert_eq!(play_label(&UpNext::Start(0), &eps), "Afspil afsnit 1");
        assert_eq!(UpNext::Start(0).badge(), "");
        assert_eq!(up_next(&[], lookup(&none), None), None);
    }

    #[test]
    fn stopped_part_way_continues_with_the_time_left() {
        let eps = season();
        let m = HashMap::from([("e1", w(1800.0, true)), ("e2", w(1790.0, false)), ("e3", w(1080.0, false))]);
        let plan = up_next(&eps, lookup(&m), None).unwrap();
        assert_eq!(plan, UpNext::Continue { index: 2, left_s: 720 });
        assert_eq!(play_label(&plan, &eps), "Fortsæt afsnit 3  ·  12 min tilbage");
        assert_eq!(plan.badge(), "Fortsæt");
        // Barely started (under 30 s): that one from the start
        let m = HashMap::from([("e1", w(1800.0, true)), ("e2", w(12.0, false))]);
        assert_eq!(up_next(&eps, lookup(&m), None), Some(UpNext::Start(1)));
    }

    #[test]
    fn finished_moves_to_the_next_not_finished() {
        let eps = season();
        let m = HashMap::from([("e1", w(1800.0, true)), ("e2", w(1799.0, false)), ("e4", w(0.0, true))]);
        // The furthest touched is 4 (finished): 5 is next
        let plan = up_next(&eps, lookup(&m), None).unwrap();
        assert_eq!(plan, UpNext::Next(4));
        assert_eq!(play_label(&plan, &eps), "Afspil afsnit 5");
        assert_eq!(plan.badge(), "Næste");
        // The one last started (2) wins over the furthest: 3 next (4 is finished but 3 is not)
        assert_eq!(up_next(&eps, lookup(&m), Some("e2")), Some(UpNext::Next(2)));
        // A remembered episode never touched does not count
        assert_eq!(up_next(&eps, lookup(&m), Some("e7")), Some(UpNext::Next(4)));
        // A remembered episode from another season does not count
        assert_eq!(up_next(&eps, lookup(&m), Some("zz")), Some(UpNext::Next(4)));
    }

    #[test]
    fn a_finished_season_is_done() {
        let eps = season();
        let m: HashMap<String, Watched> = (1..=8).map(|n| (format!("e{n}"), w(1800.0, true))).collect();
        let plan = up_next(&eps, |id| m.get(id).cloned(), None).unwrap();
        assert_eq!(plan, UpNext::Done(0));
        assert_eq!(play_label(&plan, &eps), "Se afsnit 1 igen");
        assert_eq!(plan.badge(), "");
    }

    #[test]
    fn only_the_last_episode_finished_is_not_a_finished_season() {
        let eps = season();
        let m: HashMap<&str, Watched> = [("e8", w(1800.0, true))].into();
        // Episodes 1-7 unwatched: 1 is next, the season is not done
        let plan = up_next(&eps, lookup(&m), None).unwrap();
        assert_eq!(plan, UpNext::Next(0));
        assert_eq!(play_label(&plan, &eps), "Afspil afsnit 1");
        // 1-3 and 8 finished: 4
        let m: HashMap<&str, Watched> = [("e1", w(0.0, true)), ("e2", w(0.0, true)), ("e3", w(0.0, true)), ("e8", w(0.0, true))].into();
        assert_eq!(up_next(&eps, lookup(&m), None), Some(UpNext::Next(3)));
        // A part-watched one earlier in the season wins: continue it
        let m: HashMap<&str, Watched> = [("e3", w(600.0, false)), ("e8", w(1800.0, true))].into();
        assert_eq!(up_next(&eps, lookup(&m), Some("e8")), Some(UpNext::Continue { index: 2, left_s: 1200 }));
        // All but one finished, the remembered one last: the missing one
        let m: HashMap<String, Watched> = [1, 2, 3, 4, 6, 7, 8].iter().map(|n| (format!("e{n}"), w(1800.0, true))).collect();
        assert_eq!(up_next(&eps, |id| m.get(id).cloned(), Some("e8")), Some(UpNext::Next(4)));
    }

    #[test]
    fn newest_first_without_numbers_is_not_done_after_the_oldest() {
        // DR's list newest first, no episode numbers: story order is DR's, so the oldest (watched) comes last
        let eps = vec![ep("c", 0, 1800), ep("b", 0, 1800), ep("a", 0, 1800)];
        let m: HashMap<&str, Watched> = [("a", w(1800.0, true))].into();
        let plan = up_next(&eps, lookup(&m), None).unwrap();
        assert!(!matches!(plan, UpNext::Done(_)), "{plan:?}");
        assert_eq!(plan, UpNext::Next(0));
        // All three finished: done
        let m: HashMap<&str, Watched> = [("a", w(1800.0, true)), ("b", w(0.0, true)), ("c", w(0.0, true))].into();
        assert_eq!(up_next(&eps, lookup(&m), None), Some(UpNext::Done(0)));
    }

    #[test]
    fn newest_first_lists_still_run_in_story_order() {
        // DR's list: 3, 2, 1; 1 finished: 2 is next (index 1 in DR's list)
        let eps = vec![ep("c", 3, 1800), ep("b", 2, 1800), ep("a", 1, 1800)];
        let m: HashMap<&str, Watched> = [("a", w(1800.0, true))].into();
        assert_eq!(up_next(&eps, lookup(&m), None), Some(UpNext::Next(1)));
        assert_eq!(play_label(&UpNext::Next(1), &eps), "Afspil afsnit 2");
        assert_eq!(up_next(&eps, lookup(&HashMap::new()), None), Some(UpNext::Start(2)));
    }

    #[test]
    fn continue_without_a_known_duration() {
        let eps = vec![ep("a", 1, 0)];
        let m: HashMap<&str, Watched> = [("a", w(600.0, false))].into();
        let plan = up_next(&eps, lookup(&m), None).unwrap();
        assert_eq!(plan, UpNext::Continue { index: 0, left_s: 0 });
        assert_eq!(play_label(&plan, &eps), "Fortsæt afsnit 1");
    }

    #[test]
    fn single_title_labels() {
        assert_eq!(title_label(None, 5400), "Afspil");
        assert_eq!(title_label(Some(&w(10.0, false)), 5400), "Afspil");
        assert_eq!(title_label(Some(&w(1800.0, false)), 5400), "Fortsæt  ·  1 t tilbage");
        assert_eq!(title_label(Some(&w(1800.0, false)), 0), "Fortsæt");
        assert_eq!(title_label(Some(&w(1800.0, true)), 5400), "Se igen");
        assert_eq!(title_label(Some(&w(5390.0, false)), 5400), "Se igen");
    }

    #[test]
    fn counts_and_meta() {
        let eps = season();
        let m = HashMap::from([("e1", w(0.0, true)), ("e2", w(1790.0, false)), ("e3", w(600.0, false))]);
        let c = count(&eps, lookup(&m));
        assert_eq!(c, Count { seen: 2, total: 8 });
        assert_eq!(season_meta(2, 3, c, 2024), "Sæson 2  ·  3 sæsoner  ·  8 afsnit  ·  2 set  ·  2024");
        assert_eq!(season_meta(0, 1, Count { seen: 0, total: 1 }, 0), "Sæson 1  ·  1 afsnit");
        assert_eq!(seen_words(Count { seen: 8, total: 8 }).as_deref(), Some("alle set"));
        assert_eq!(seen_words(Count { seen: 0, total: 8 }), None);
        assert_eq!(season_line(Some(2), c), "Sæson 2  ·  8 afsnit  ·  2 set");
        assert_eq!(season_line(None, Count { seen: 0, total: 6 }), "6 afsnit");
    }

    #[test]
    fn the_players_line() {
        assert_eq!(where_line("Testserie", None, 2, 24), "Testserie  ·  Afsnit 2 af 24");
        assert_eq!(where_line("Testdrama", Some(4), 3, 8), "Testdrama  ·  Sæson 4  ·  Afsnit 3 af 8");
        // A number past the list (DR sent part of it): no total
        assert_eq!(where_line("", None, 30, 24), "Afsnit 30");
        assert_eq!(where_line("Serien", None, 0, 8), "Serien");
        assert_eq!(where_line("", None, 0, 0), "");
        let seasons = vec![Season { id: "a".into(), number: 1, ..Default::default() }, Season { id: "b".into(), number: 2, ..Default::default() }];
        assert_eq!(season_number(&seasons, "b"), Some(2));
        assert_eq!(season_number(&seasons, "x"), None);
        assert_eq!(season_number(&seasons[..1], "a"), None, "one season: not said");
    }

    #[test]
    fn the_end_card_names_a_new_season() {
        let eps = season();
        let next = ep("e3", 3, 0);
        assert!(!is_new_season(&next, &eps));
        assert_eq!(next_line(&next, false, Some(7)), "Næste: afsnit 3  ·  om 7 s");
        let rolled = ep("s2e1", 1, 0);
        assert!(is_new_season(&rolled, &eps));
        assert_eq!(next_line(&rolled, true, Some(7)), "Næste sæson: afsnit 1  ·  om 7 s");
        assert_eq!(next_line(&ep("s2e1", 0, 0), true, None), "Næste sæson");
        // Not known where the season ends (no list): not a new season
        assert!(!is_new_season(&rolled, &[]));
        // A film after: as before
        let film = Item { kind: "movie".into(), ..Default::default() };
        assert!(!is_new_season(&film, &eps));
        assert_eq!(next_line(&film, false, Some(3)), "Næste  ·  om 3 s");
        assert_eq!(next_line(&ep("x", 0, 0), false, Some(3)), vod::countdown_line("episode", 3));
    }

    #[test]
    fn tiles_get_bars_checks_and_one_badge() {
        let mut eps = season();
        let m = HashMap::from([("e1", w(0.0, true)), ("e2", w(450.0, false))]);
        mark(&mut eps, lookup(&m), Some((1, BADGE_CONTINUE)));
        assert!(eps[0].seen && eps[0].progress == 0.0);
        assert!(!eps[1].seen && eps[1].progress == 0.25);
        assert_eq!((eps[1].badge.as_str(), eps[0].badge.as_str(), eps[2].badge.as_str()), ("Fortsæt", "", ""));
        // Marked again (back from the player): the old badge goes
        mark(&mut eps, lookup(&m), Some((2, BADGE_PLAYING)));
        assert_eq!((eps[1].badge.as_str(), eps[2].badge.as_str()), ("", "Spiller nu"));
        mark(&mut eps, lookup(&HashMap::new()), None);
        assert!(eps.iter().all(|e| !e.seen && e.progress == 0.0 && e.badge.is_empty()));
    }

    #[test]
    fn the_page_opens_on_the_season_the_user_was_in() {
        let seasons: Vec<Season> = ["s1", "s2", "s3"].iter().map(|id| Season { id: id.to_string(), ..Default::default() }).collect();
        let at = |s: &str| At { show: "show".into(), season: s.into(), episode: "e".into() };
        assert_eq!(opening_season(&seasons, "s1", Some(&at("s3"))), Some(2));
        assert_eq!(opening_season(&seasons, "s3", Some(&at("s3"))), None);
        assert_eq!(opening_season(&seasons, "s1", Some(&at("gone"))), None);
        assert_eq!(opening_season(&seasons, "s1", Some(&at(""))), None);
        assert_eq!(opening_season(&seasons, "s1", None), None);
    }

    #[test]
    fn the_memory_keeps_the_last_episode_per_series_across_a_restart() {
        let dir = crate::api::store::testutil::tempdir("series");
        let path = dir.join("store.json");
        let m = SeriesMemory::new(Arc::new(Store::open(&path)));
        assert_eq!(m.recall("show"), None);
        m.remember("show", "s1", "e1");
        m.remember("other", "t1", "x1");
        m.remember("show", "s2", "e9");
        // Nothing to key it by: not kept
        m.remember("", "s", "e");
        m.remember("show3", "s", "");
        let again = SeriesMemory::new(Arc::new(Store::open(&path)));
        assert_eq!(again.recall("show"), Some(At { show: "show".into(), season: "s2".into(), episode: "e9".into() }));
        assert_eq!(again.recall("other").map(|a| a.episode), Some("x1".into()));
        assert_eq!(again.recall(""), None);
        assert_eq!(again.recall("show3"), None);
    }

    #[test]
    fn the_memory_keeps_the_latest_series_only() {
        let store = Arc::new(Store::in_memory());
        let m = SeriesMemory::new(store.clone());
        for i in 0..SERIES_MAX + 5 {
            m.remember(&format!("s{i}"), "", "e");
        }
        assert_eq!(m.recall("s0"), None);
        assert!(m.recall("s5").is_some());
        assert_eq!(store.load::<Vec<At>>(SERIES_KEY).unwrap().len(), SERIES_MAX);
    }

    #[test]
    fn running_over_season_tabs_fetches_only_the_last() {
        let mut p = SeasonPick::default();
        assert!(!p.select(0, 4, 0, false), "same tab");
        assert!(!p.select(-1, 4, 0, false) && !p.select(4, 4, 0, false));
        assert!(p.select(1, 4, 1000, false));
        assert_eq!(p.poll(1299), None);
        assert!(p.select(2, 4, 1200, false));
        assert!(p.select(3, 4, 1250, false));
        assert_eq!(p.poll(1500), None);
        assert_eq!(p.poll(1550), Some(3));
        assert_eq!(p.poll(1600), None);
        // A season already kept shows at once
        assert!(p.select(2, 4, 2000, true));
        assert_eq!(p.poll(2000), Some(2));
    }

    #[test]
    fn a_season_dr_did_not_give_is_asked_for_again_later() {
        let mut p = SeasonPick::default();
        assert!(p.select(1, 4, 0, false));
        assert_eq!(p.poll(300), Some(1));
        p.failed(1000);
        assert_eq!(p.poll(30_999), None);
        assert_eq!(p.poll(31_000), Some(1));
        // The focus has moved on: that season's wait is the one that counts
        assert!(p.select(2, 4, 40_000, false));
        p.failed(40_100);
        assert_eq!(p.poll(40_300), Some(2));
        assert_eq!(p.poll(90_000), None);
    }
}
