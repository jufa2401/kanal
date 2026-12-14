//! The Live data shared by the Live section and the player (`main.ts`: `data`, `refreshSchedules`,
//! `programmeEnded`, the tick) and the texts the channel list and its preview show (`live.ts`).

use crate::api::schedules::{
    Channel, Programme, Schedules, fetch_schedules, keep_running, next_line, now_and_next, on_air, schedules_from_json,
    schedules_to_json, time_range, tile_image_url, Fetch, NowNext, logo_url,
};
use crate::danish_time::{HOUR_MS, MIN_MS, danish_when, format_duration, progress};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Hours of schedules asked for ahead (plus the 2 hours back below)
pub const SCHEDULE_HOURS: i64 = 4;
/// Schedules start this far back, for the programmes running now
pub const SCHEDULE_BACK_MS: i64 = 2 * HOUR_MS;
/// Schedules are fetched again after this long (or sooner, when a channel's last programme has ended)
pub const SCHEDULE_REFRESH_MS: i64 = 5 * MIN_MS;
/// The UI ticks on every half minute...
pub const TICK_MS: i64 = 30 * 1000;
/// ...this long after it: DR's programmes change on the minute
pub const TICK_LATE_MS: i64 = 1000;
/// The first live refresh waits this long after start, so Forside has the network and CPU first
pub const LIVE_START_MS: i64 = 1200;
/// The thumbnail's fade-in: the channel in the preview switches this long after focus rests
pub const PREVIEW_MS: i64 = 150;
/// In the background this long, the screens are built again with DR's current pages
pub const FRESH_MS: i64 = 60 * 60 * 1000;
/// Number keys 1-4 play the live channels in list order; 5 opens Live
pub const CHANNEL_KEYS: usize = 4;
pub const LIVE_KEY: u32 = 5;
/// A live event's channel opens this long before it starts (the build-up)
pub const EVENT_EARLY_MS: i64 = 15 * MIN_MS;

/// Milliseconds until the next tick: the next half minute, plus [`TICK_LATE_MS`]
pub fn next_tick_delay(now_ms: i64) -> i64 {
    TICK_MS - now_ms.rem_euclid(TICK_MS) + TICK_LATE_MS
}

/// What a worker thread fetches to refresh the schedules (see [`LiveState::begin_schedule_refresh`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRequest {
    pub channel_ids: Vec<String>,
    pub from_ms: i64,
    pub hours: i64,
}

impl ScheduleRequest {
    /// Blocks on the network: call off the UI thread, then hand the result to [`LiveState::apply_schedules`]
    pub fn fetch<F: Fetch>(&self, f: &F) -> Result<Schedules, String> {
        fetch_schedules(f, &self.channel_ids, self.from_ms, self.hours)
    }
}

/// One row of the channel list (everything the row draws)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    pub channel_id: String,
    pub name: String,
    /// The logo at 68 layout units (102 px), PNG
    pub logo_url: String,
    /// The programme on now, else the channel's off-air text, else its name
    pub now_title: String,
    /// "13:05 – 13:45", '' when nothing is on
    pub time: String,
    /// The progress bar shows only while a programme is on (no empty bar for DRTV Ekstra, TVA Live between bulletins)
    pub show_bar: bool,
    /// 0..=100
    pub progress_pct: u32,
    /// "Næste 22:40  Title", '' for none
    pub next: String,
    /// The preview picture of this channel now (520x293 layout units): fetch it ahead so zapping shows it at once
    pub image_url: String,
}

/// The focused channel's preview box texts (`updatePreview`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewInfo {
    pub image_url: String,
    pub title: String,
    /// "DR1  ·  13:05 – 13:45", or "DRTV Ekstra  ·  Ingen udsendelse lige nu", or the channel's name
    pub time_line: String,
    pub text: String,
}

/// "13:05 – 13:45  ·  40 min" while on, else "i dag kl. 20:45 – 21:30  ·  45 min"
pub fn programme_when(p: &Programme, now_ms: i64) -> String {
    let on = p.start <= now_ms && now_ms < p.end;
    let when = if on { time_range(p) } else { format!("{} – {}", danish_when(p.start, now_ms), p.end_clock) };
    format!("{when}  ·  {}", format_duration((p.end - p.start) as f64 / 1000.0))
}

/// The preview picture: the programme's, else the channel's ('' when neither); 520x293 layout units
pub fn preview_image(c: &Channel, p: Option<&Programme>) -> String {
    let image = p.map(|p| p.image.as_str()).filter(|i| !i.is_empty()).unwrap_or(&c.image);
    if image.is_empty() { String::new() } else { tile_image_url(image, 520, 293) }
}

#[derive(Debug, Clone, Default)]
pub struct LiveState {
    pub channels: Vec<Channel>,
    pub schedules: Schedules,
    /// Each channel's guide around now (the shelf's and the Tv-guide's), as fetched
    pub guides: HashMap<String, Arc<Vec<Programme>>>,
    schedule_fetched_at: i64,
}

impl LiveState {
    pub fn new() -> LiveState {
        LiveState::default()
    }

    /// A state with these channels and schedules (nothing fetched yet)
    pub fn with(channels: Vec<Channel>, schedules: Schedules) -> LiveState {
        LiveState { channels, schedules, ..LiveState::default() }
    }

    /// From the saved copy (the web app's `live` key: `{channels, schedules, savedAt}`); None when it has no channels,
    /// or when it was saved from DR's old backend (numeric channel ids, which the new one's schedules do not know):
    /// the app then starts as on a first run and fetches the channels
    pub fn restore(saved: &Value) -> Option<LiveState> {
        let channels: Vec<Channel> =
            saved.get("channels")?.as_array()?.iter().filter_map(Channel::from_json).collect();
        if channels.is_empty() || channels.iter().any(|c| c.id.chars().all(|ch| ch.is_ascii_digit())) {
            return None;
        }
        let schedules = saved.get("schedules").map(schedules_from_json).unwrap_or_default();
        Some(LiveState { channels, schedules, ..LiveState::default() })
    }

    /// What to save after a schedule refresh, so the next start draws at once
    pub fn to_saved(&self, now_ms: i64) -> Value {
        json!({
            "channels": self.channels.iter().map(Channel::to_json).collect::<Vec<_>>(),
            "schedules": schedules_to_json(&self.schedules),
            "savedAt": now_ms
        })
    }

    /// A fresh channel list (the schedules stay)
    pub fn set_channels(&mut self, channels: Vec<Channel>) {
        self.channels = channels;
    }

    /// Starts a schedule refresh: the request for a worker to fetch (None without channels). Marks the time, so
    /// [`needs_schedule_refresh`](Self::needs_schedule_refresh) is quiet for 5 minutes even if the fetch fails.
    pub fn begin_schedule_refresh(&mut self, now_ms: i64) -> Option<ScheduleRequest> {
        if self.channels.is_empty() {
            return None;
        }
        self.schedule_fetched_at = now_ms;
        Some(ScheduleRequest {
            channel_ids: self.channels.iter().map(|c| c.id.clone()).collect(),
            from_ms: now_ms - SCHEDULE_BACK_MS,
            hours: SCHEDULE_HOURS + SCHEDULE_BACK_MS / HOUR_MS,
        })
    }

    /// The fetched schedules in, keeping a programme still running from before the fetched hours. A failed fetch
    /// changes nothing ("keep what we have").
    pub fn apply_schedules(&mut self, mut fresh: Schedules, now_ms: i64) {
        keep_running(&mut fresh, &self.schedules, now_ms);
        self.schedules = fresh;
    }

    /// The tick's question: 5 minutes since the last fetch, or a channel's last known programme has ended
    pub fn needs_schedule_refresh(&self, now_ms: i64) -> bool {
        now_ms - self.schedule_fetched_at > SCHEDULE_REFRESH_MS || self.programme_ended(now_ms)
    }

    /// True when a channel's last known programme has ended since the last fetch (time for new data). Once per ended
    /// programme: one that ends a channel's day (DRTV Ekstra's event, TVA Live's last bulletin) is in the next reply
    /// too. Channels without any schedule are left to the 5-minute refresh.
    pub fn programme_ended(&self, now_ms: i64) -> bool {
        self.channels.iter().any(|c| {
            let end = self.schedules.get(&c.id).and_then(|l| l.last()).map_or(0, |p| p.end);
            end != 0 && end <= now_ms && end > self.schedule_fetched_at
        })
    }

    /// The channel `id` names: its UUID, or the number its path ends in (old ids, channel tiles, live events)
    pub fn channel_index(&self, id: &str) -> Option<usize> {
        crate::api::schedules::channel_index(&self.channels, id)
    }

    /// A channel's programmes from the Live data's schedules (sorted by start)
    pub fn schedule(&self, c: &Channel) -> &[Programme] {
        self.schedules.get(&c.id).map_or(&[], Vec::as_slice)
    }

    /// The programmes a row or the shelf shows: the channel's own guide, until it is here the Live data's hours
    pub fn programmes_for(&self, c: &Channel) -> &[Programme] {
        match self.guides.get(&c.id) {
            Some(g) => g.as_slice(),
            None => self.schedule(c),
        }
    }

    /// A channel's guide as fetched. True when it is a different list than before (callers rebuild only then).
    pub fn set_guide(&mut self, channel_id: &str, list: Arc<Vec<Programme>>) -> bool {
        let same = self.guides.get(channel_id).is_some_and(|old| Arc::ptr_eq(old, &list));
        self.guides.insert(channel_id.to_string(), list);
        !same
    }

    pub fn now_next(&self, c: &Channel, now_ms: i64) -> NowNext<'_> {
        now_and_next(Some(self.schedule(c)), now_ms)
    }

    /// False while a channel that only runs scheduled programmes has none on
    pub fn on_air(&self, c: &Channel, now_ms: i64) -> bool {
        on_air(c, Some(self.schedule(c)), now_ms)
    }

    /// Number key 1-4 (`n`) to a channel index, when that channel exists
    pub fn channel_for_digit(&self, n: u32) -> Option<usize> {
        (n >= 1 && n as usize <= CHANNEL_KEYS && (n as usize) <= self.channels.len()).then(|| n as usize - 1)
    }

    /// Every row of the channel list as it reads now (call on show, every tick and when data arrives)
    pub fn rows(&self, now_ms: i64) -> Vec<ChannelRow> {
        self.channels
            .iter()
            .map(|c| {
                let nn = self.now_next(c, now_ms);
                ChannelRow {
                    channel_id: c.id.clone(),
                    name: c.title.clone(),
                    logo_url: crate::api::schedules::image_url(
                        &c.logo,
                        crate::api::schedules::px(68),
                        crate::api::schedules::px(68),
                        crate::api::schedules::ImageFormat::Png,
                    ),
                    now_title: match nn.now {
                        Some(p) => p.title.clone(),
                        None if !c.off_air.is_empty() => c.off_air.clone(),
                        None => c.title.clone(),
                    },
                    time: nn.now.map(time_range).unwrap_or_default(),
                    show_bar: nn.now.is_some(),
                    progress_pct: nn.now.map_or(0, |p| (progress(p.start, p.end, now_ms) * 100.0 + 0.5).floor() as u32),
                    next: nn.next.map(next_line).unwrap_or_default(),
                    image_url: preview_image(c, nn.now),
                }
            })
            .collect()
    }

    /// The preview box's texts for the channel at `index` (None when there is no such channel)
    pub fn preview(&self, index: usize, now_ms: i64) -> Option<PreviewInfo> {
        let c = self.channels.get(index)?;
        let p = self.now_next(c, now_ms).now;
        Some(PreviewInfo {
            image_url: preview_image(c, p),
            title: p.map_or_else(|| c.title.clone(), |p| p.title.clone()),
            time_line: match p {
                Some(p) => format!("{}  ·  {}", c.title, time_range(p)),
                None if !c.off_air.is_empty() => format!("{}  ·  {}", c.title, c.off_air),
                None => c.title.clone(),
            },
            text: p.map(|p| p.description.clone()).unwrap_or_default(),
        })
    }

    /// A channel's logo for a bar or panel (layout units)
    pub fn logo(&self, index: usize, layout_size: i32) -> String {
        self.channels.get(index).map(|c| logo_url(c, layout_size)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::tests::{DR1_ID, DR2_ID, EKSTRA_ID, Fake, SCHEDULES, iso, sample_channels, sample_schedules};

    fn state() -> LiveState {
        LiveState { channels: sample_channels(), schedules: sample_schedules(), ..LiveState::default() }
    }

    #[test]
    fn tick_is_the_next_half_minute_plus_a_second() {
        assert_eq!(next_tick_delay(0), 31_000);
        assert_eq!(next_tick_delay(1), 30_999);
        assert_eq!(next_tick_delay(29_999), 1 + 1000);
        assert_eq!(next_tick_delay(30_000), 31_000);
    }

    #[test]
    fn schedule_request_starts_two_hours_back() {
        let mut s = state();
        let now = iso("2026-12-03T09:30:00Z");
        let r = s.begin_schedule_refresh(now).unwrap();
        assert_eq!(r.channel_ids, [DR1_ID, DR2_ID, EKSTRA_ID]);
        assert_eq!(r.from_ms, iso("2026-12-03T07:30:00Z"));
        assert_eq!(r.hours, 6);
        assert!(LiveState::new().begin_schedule_refresh(now).is_none());
        let net = Fake::new(vec![("/schedules", Ok(SCHEDULES))]);
        assert_eq!(r.fetch(&net).unwrap().len(), 2);
    }

    #[test]
    fn refresh_timing() {
        let mut s = state();
        let t0 = iso("2026-12-03T09:00:00Z");
        s.begin_schedule_refresh(t0);
        assert!(!s.needs_schedule_refresh(t0 + 5 * MIN_MS), "exactly 5 minutes is not over");
        assert!(s.needs_schedule_refresh(t0 + 5 * MIN_MS + 1));
    }

    #[test]
    fn programme_ended_fires_once_per_ended_last_programme() {
        let mut s = state();
        // DR1's last programme ends 11:00 UTC, DR2's 13:00
        let t0 = iso("2026-12-03T10:30:00Z");
        s.begin_schedule_refresh(t0);
        assert!(!s.programme_ended(t0));
        assert!(!s.programme_ended(iso("2026-12-03T10:59:59Z")));
        assert!(s.programme_ended(iso("2026-12-03T11:00:00Z")));
        assert!(s.needs_schedule_refresh(iso("2026-12-03T11:00:00Z")));
        // Fetched after it ended: that end is not news any more (the reply has it too)
        s.begin_schedule_refresh(iso("2026-12-03T11:00:30Z"));
        assert!(!s.programme_ended(iso("2026-12-03T11:01:00Z")));
        // Then DR2's block ends
        assert!(s.programme_ended(iso("2026-12-03T13:00:00Z")));
        // Channels without a schedule never trigger it
        let mut none = LiveState::new();
        none.set_channels(sample_channels());
        assert!(!none.programme_ended(i64::MAX / 2));
    }

    #[test]
    fn apply_schedules_keeps_the_running_programme() {
        let mut s = state();
        let now = iso("2026-12-03T10:00:00Z");
        let mut fresh = Schedules::new();
        fresh.insert(DR2_ID.into(), vec![Programme { id: "next".into(), start: iso("2026-12-03T13:00:00Z"), end: iso("2026-12-03T14:00:00Z"), ..Default::default() }]);
        s.apply_schedules(fresh, now);
        assert_eq!(s.schedules[DR2_ID].iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "next"]);
        assert!(!s.schedules.contains_key(DR1_ID), "the reply replaces the rest");
    }

    #[test]
    fn rows_show_now_progress_and_next() {
        let s = state();
        let rows = s.rows(iso("2026-12-03T09:40:00Z")); // DR1: "Husdrømme" 09:10-10:10, 50%
        let dr1 = &rows[0];
        assert_eq!(dr1.now_title, "Husdrømme");
        assert_eq!(dr1.time, "10:10 – 11:10");
        assert!(dr1.show_bar);
        assert_eq!(dr1.progress_pct, 50);
        assert_eq!(dr1.next, "Næste 11:10  Sporløs UK");
        assert!(dr1.logo_url.contains("Width=102&") && dr1.logo_url.contains("Height=102"), "{}", dr1.logo_url);
        // DR2: the news block 08:00-13:00 at 09:40 = 33%
        assert_eq!(rows[1].progress_pct, 33);
        assert_eq!(rows[1].next, "");
        // DRTV Ekstra: nothing scheduled: its off-air text, no bar
        let ekstra = &rows[2];
        assert_eq!(ekstra.now_title, "Intet lige nu");
        assert!(!ekstra.show_bar);
        assert_eq!((ekstra.time.as_str(), ekstra.progress_pct), ("", 0));
        // A channel with nothing at all shows its name
        let mut bare = state();
        bare.schedules.clear();
        assert_eq!(bare.rows(0)[0].now_title, "DR1");
    }

    #[test]
    fn progress_rounds_like_math_round() {
        let mut s = LiveState::new();
        s.set_channels(vec![Channel { id: "1".into(), title: "C".into(), ..Default::default() }]);
        s.schedules.insert("1".into(), vec![Programme { start: 0, end: 200, title: "T".into(), ..Default::default() }]);
        assert_eq!(s.rows(1)[0].progress_pct, 1, "0.5% rounds up");
        assert_eq!(s.rows(199)[0].progress_pct, 100);
        assert_eq!(s.rows(0)[0].progress_pct, 0);
    }

    #[test]
    fn programme_ending_between_ticks_leaves_the_row() {
        let s = state();
        let before = s.rows(iso("2026-12-03T10:09:59Z"));
        assert_eq!(before[0].now_title, "Husdrømme");
        let after = s.rows(iso("2026-12-03T10:10:00Z"));
        assert_eq!(after[0].now_title, "Sporløs UK");
        assert_eq!(after[0].progress_pct, 0);
    }

    #[test]
    fn preview_texts() {
        let mut s = state();
        let now = iso("2026-12-03T09:40:00Z");
        let p = s.preview(0, now).unwrap();
        assert_eq!(p.title, "Husdrømme");
        assert_eq!(p.time_line, "DR1  ·  10:10 – 11:10");
        assert_eq!(p.text, "Short");
        // No programme image: the channel's picture
        assert!(p.image_url.starts_with("https://x.example/t1.jpg"), "{}", p.image_url);
        let e = s.preview(2, now).unwrap();
        assert_eq!((e.title.as_str(), e.time_line.as_str(), e.text.as_str()), ("DRTV Ekstra", "DRTV Ekstra  ·  Intet lige nu", ""));
        s.schedules.clear();
        assert_eq!(s.preview(0, now).unwrap().time_line, "DR1");
        assert!(s.preview(9, now).is_none());
    }

    #[test]
    fn programme_when_on_and_later() {
        let s = state();
        let a = &s.schedules[DR1_ID][0];
        assert_eq!(programme_when(a, iso("2026-12-03T09:30:00Z")), "10:10 – 11:10  ·  1 t");
        assert_eq!(programme_when(a, iso("2026-12-03T05:00:00Z")), "i dag kl. 10:10 – 11:10  ·  1 t");
        assert_eq!(programme_when(a, iso("2026-12-02T05:00:00Z")), "i morgen kl. 10:10 – 11:10  ·  1 t");
        let b = &s.schedules[DR1_ID][1];
        assert_eq!(programme_when(b, iso("2026-12-03T09:30:00Z")), "i dag kl. 11:10 – 12:00  ·  50 min");
    }

    #[test]
    fn guides_replace_schedules_for_the_shelf() {
        let mut s = state();
        let c = s.channels[0].clone();
        assert_eq!(s.programmes_for(&c).len(), 2);
        let g = Arc::new(vec![Programme { id: "g".into(), ..Default::default() }]);
        assert!(s.set_guide(DR1_ID, g.clone()));
        assert!(!s.set_guide(DR1_ID, g.clone()), "the same list is no change");
        assert_eq!(s.programmes_for(&c)[0].id, "g");
        assert!(s.set_guide(DR1_ID, Arc::new(vec![])), "a new list is");
    }

    #[test]
    fn digits_pick_channels_one_to_four() {
        let s = state();
        assert_eq!(s.channel_for_digit(1), Some(0));
        assert_eq!(s.channel_for_digit(3), Some(2));
        assert_eq!(s.channel_for_digit(4), None, "only three channels here");
        assert_eq!(s.channel_for_digit(0), None);
        assert_eq!(s.channel_for_digit(5), None);
        assert_eq!(s.channel_index(DR2_ID), Some(1));
        assert_eq!(s.channel_index("20876"), Some(1), "or by the number its path ends in");
        assert_eq!(s.channel_index("x"), None);
    }

    #[test]
    fn saved_copy_round_trip() {
        let s = state();
        let saved = s.to_saved(123);
        assert_eq!(saved["savedAt"], 123);
        let back = LiveState::restore(&saved).unwrap();
        assert_eq!(back.channels, s.channels);
        assert_eq!(back.schedules, s.schedules);
        assert!(LiveState::restore(&json!({"channels": []})).is_none());
        assert!(LiveState::restore(&json!({})).is_none());
        // A copy saved from DR's old backend (numeric ids the new schedules do not know): not used, fetched afresh
        let old = json!({"channels": [{"id": "20875", "title": "DR1", "hls": "https://h"}], "schedules": {}, "savedAt": 1});
        assert!(LiveState::restore(&old).is_none());
    }
}
