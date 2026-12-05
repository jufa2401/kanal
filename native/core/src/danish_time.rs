//! Time helpers, port of `src/core/time.ts` and `src/core/danish-time.ts`.
//!
//! Danish wall-clock times are worked out here, never taken from the TV's time zone (which may not be
//! Denmark's). All instants are milliseconds since the Unix epoch (`i64`), like the TS `Date.now()`. The zone
//! rules come from `jiff`, compiled in from jiff's bundled tz database (`jiff::tz::get!`, feature `static`): the
//! TV has no reliable /usr/share/zoneinfo and only this one zone is needed. Summer time (CEST, UTC+2) runs from 01:00 UTC on the last Sunday of March to 01:00 UTC on
//! the last Sunday of October; otherwise CET (UTC+1).

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::{Span, Timestamp, Unit};
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;

pub const MIN_MS: i64 = 60 * 1000;
pub const HOUR_MS: i64 = 60 * MIN_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

const DAYS: [&str; 7] = ["søndag", "mandag", "tirsdag", "onsdag", "torsdag", "fredag", "lørdag"];
const MONTHS: [&str; 12] = [
    "jan.", "feb.", "mar.", "apr.", "maj", "jun.", "jul.", "aug.", "sep.", "okt.", "nov.", "dec.",
];

/// The device clock now (`Date.now()`)
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn denmark() -> &'static TimeZone {
    static ZONE: OnceLock<TimeZone> = OnceLock::new();
    ZONE.get_or_init(|| jiff::tz::get!("Europe/Copenhagen"))
}

/// An instant as a jiff timestamp (instants beyond year 9999 saturate)
fn stamp(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap_or(if ms < 0 { Timestamp::MIN } else { Timestamp::MAX })
}

const EPOCH: Date = Date::constant(1970, 1, 1);

/// Days since 1970-01-01 of a proleptic Gregorian date (month 1-12); 0 for a date that does not exist
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let date = i16::try_from(y).ok().and_then(|y| Date::new(y, m as i8, d as i8).ok());
    date.and_then(|date| date.since((Unit::Day, EPOCH)).ok()).map_or(0, |span| span.get_days() as i64)
}

/// (year, month 1-12, day) of days since 1970-01-01 (1970-01-01 when out of jiff's range)
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let date = i32::try_from(z).ok().and_then(|z| EPOCH.checked_add(Span::new().try_days(z).ok()?).ok()).unwrap_or(EPOCH);
    (date.year() as i64, date.month() as u32, date.day() as u32)
}

/// Minutes Danish time is ahead of UTC at `ms` (120 in summer time, else 60)
pub fn danish_offset(ms: i64) -> i64 {
    denmark().to_offset(stamp(ms)).seconds() as i64 / 60
}

/// A Danish wall-clock reading of an instant
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DanishTime {
    pub year: i64,
    /// 1-12
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = Sunday
    pub weekday: u32,
}

pub fn danish_time(ms: i64) -> DanishTime {
    let t = denmark().to_datetime(stamp(ms));
    DanishTime {
        year: t.year() as i64,
        month: t.month() as u32,
        day: t.day() as u32,
        hour: t.hour() as u32,
        minute: t.minute() as u32,
        second: t.second() as u32,
        weekday: t.weekday().to_sunday_zero_offset() as u32,
    }
}

/// Danish wall-clock "hh:mm" for an instant
pub fn danish_clock(ms: i64) -> String {
    let t = danish_time(ms);
    format!("{:02}:{:02}", t.hour, t.minute)
}

/// The instant of a Danish wall-clock time. An hour that happens twice (autumn) gives its first (summer-time)
/// instant; one that does not exist (spring: 02:00-02:59) is read with the winter offset, i.e. 03:xx summer time
/// (jiff's `compatible` rule). A date that does not exist gives 0.
pub fn from_danish_local(year: i64, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    i16::try_from(year)
        .ok()
        .and_then(|y| DateTime::new(y, month as i8, day as i8, hour as i8, minute as i8, 0, 0).ok())
        .and_then(|dt| denmark().to_ambiguous_timestamp(dt).compatible().ok())
        .map_or(0, |t| t.as_millisecond())
}

/// The instant the Danish calendar day containing `ms` begins (00:00 local; 23 or 25 hours before the next)
pub fn danish_day_start(ms: i64) -> i64 {
    let t = danish_time(ms);
    from_danish_local(t.year, t.month, t.day, 0, 0)
}

/// When something is on, in Danish: "i dag kl. 19:25", "i morgen kl. 19:25", "torsdag 29. okt. kl. 20:45"
pub fn danish_when(ms: i64, now_ms: i64) -> String {
    let d = danish_time(ms);
    let t = danish_time(now_ms);
    let days = days_from_civil(d.year, d.month, d.day) - days_from_civil(t.year, t.month, t.day);
    let day = match days {
        0 => "i dag".to_string(),
        1 => "i morgen".to_string(),
        _ => format!("{} {}. {}", DAYS[d.weekday as usize], d.day, MONTHS[d.month as usize - 1]),
    };
    format!("{day} kl. {}", danish_clock(ms))
}

/// `Date.parse` for the ISO forms DR sends: "2026-12-03T09:10:00Z", "…+01:00", optional fraction (cut to ms); a
/// date alone is UTC midnight. A time without a zone is read as UTC (the TS reads it in the device's zone; DR never
/// sends one).
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(t) = s.parse::<Timestamp>() {
        return Some(t.as_millisecond());
    }
    let local = match s.parse::<DateTime>() {
        Ok(dt) => dt,
        Err(_) => s.parse::<Date>().ok()?.to_datetime(jiff::civil::Time::midnight()),
    };
    Some(TimeZone::UTC.to_timestamp(local).ok()?.as_millisecond())
}

/// "21:55" from "2026-10-21T21:55:00+02:00" (the time as written, no conversion)
pub fn clock_from_local_iso(iso: Option<&str>) -> String {
    match iso {
        Some(s) if s.chars().count() >= 16 => s.chars().skip(11).take(5).collect(),
        _ => String::new(),
    }
}

/// YYYY-MM-DD of an instant in UTC
pub fn utc_date(ms: i64) -> String {
    let (y, m, d) = civil_from_days(ms.div_euclid(DAY_MS));
    format!("{y:04}-{m:02}-{d:02}")
}

/// The UTC hour 0-23 of an instant
pub fn utc_hour(ms: i64) -> u32 {
    (ms.rem_euclid(DAY_MS) / HOUR_MS) as u32
}

/// 0..1 of how far now is between start and end
pub fn progress(start_ms: i64, end_ms: i64, now_ms: i64) -> f64 {
    if end_ms <= start_ms {
        return 0.0;
    }
    ((now_ms - start_ms) as f64 / (end_ms - start_ms) as f64).clamp(0.0, 1.0)
}

/// A duration as 1:05:09 or 5:09
pub fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() && seconds > 0.0 { seconds.floor() as i64 } else { 0 };
    let (hours, min) = (s / 3600, s / 60 % 60);
    if hours > 0 { format!("{hours}:{min:02}:{:02}", s % 60) } else { format!("{min}:{:02}", s % 60) }
}

/// "58 min" / "1 t 29 min" / "1 t" ('' for none); JS `Math.round` rounds halves up
pub fn format_duration(seconds: f64) -> String {
    if seconds == 0.0 || !seconds.is_finite() {
        return String::new();
    }
    let min = (seconds / 60.0 + 0.5).floor() as i64;
    if min < 60 {
        format!("{min} min")
    } else if min % 60 != 0 {
        format!("{} t {} min", min / 60, min % 60)
    } else {
        format!("{} t", min / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(s: &str) -> i64 {
        parse_iso(s).unwrap_or_else(|| panic!("parse {s}"))
    }

    #[test]
    fn days_beyond_jiffs_range_fall_back_to_the_epoch_instead_of_panicking() {
        // Found by the property tests: `Span::days` panics beyond +-7 304 484 days (year ~21970); jiff's dates end
        // in 9999 (day 2 932 896), and that is where the fallback has always started
        assert_eq!(civil_from_days(2_932_896), (9999, 12, 31));
        for z in [2_932_897, 7_304_484, 7_304_485, -7_304_485, i64::from(i32::MAX), i64::MIN, i64::MAX] {
            assert_eq!(civil_from_days(z), (1970, 1, 1), "{z}");
        }
        assert_eq!(utc_date(i64::MAX), "1970-01-01");
        assert_eq!(utc_date(631_107_504_000_000), "1970-01-01");
    }

    #[test]
    fn civil_round_trip() {
        for days in [-800_000, -1, 0, 1, 365, 11_000, 20_790, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(20_790), (2026, 12, 3));
    }

    #[test]
    fn parses_dr_timestamps() {
        assert_eq!(iso("2026-12-03T09:10:00Z"), 1_796_289_000_000);
        assert_eq!(iso("1970-01-01T00:00:00Z"), 0);
        assert_eq!(iso("2026-12-03T10:10:00+01:00"), iso("2026-12-03T09:10:00Z"));
        assert_eq!(iso("2026-07-03T10:10:00+02:00"), iso("2026-07-03T08:10:00Z"));
        assert_eq!(iso("2026-12-03T09:10:00.250Z"), iso("2026-12-03T09:10:00Z") + 250);
        assert_eq!(iso("2026-12-03T09:10:00.5Z"), iso("2026-12-03T09:10:00Z") + 500);
        assert_eq!(iso("2026-12-03T09:10Z"), iso("2026-12-03T09:10:00Z"));
        assert_eq!(iso("2026-12-03"), iso("2026-12-03T00:00:00Z"));
        assert_eq!(iso("2026-12-03T09:10:00-0530"), iso("2026-12-03T14:40:00Z"));
        assert_eq!(parse_iso(""), None);
        assert_eq!(parse_iso("nope"), None);
        assert_eq!(parse_iso("2026-13-03T09:10:00Z"), None);
        assert_eq!(parse_iso("2026-12-03T09:10:00X"), None);
    }

    #[test]
    fn parse_known_epoch() {
        // 2026-12-03T00:00:00Z = 20_790 days
        assert_eq!(iso("2026-12-03T00:00:00Z"), 20_790 * DAY_MS);
    }

    #[test]
    fn dst_transition_instants() {
        // The last Sunday of March / October, 01:00 UTC both: 2026 29 Mar and 25 Oct, 2027 28 Mar and 31 Oct,
        // 2024 31 Mar and 27 Oct, 2025 30 Mar and 26 Oct
        for (spring, autumn) in [
            ("2024-03-31", "2024-10-27"),
            ("2025-03-30", "2025-10-26"),
            ("2026-03-29", "2026-10-25"),
            ("2027-03-28", "2027-10-31"),
        ] {
            let (spring, autumn) = (iso(&format!("{spring}T01:00:00Z")), iso(&format!("{autumn}T01:00:00Z")));
            assert_eq!((danish_offset(spring - 1), danish_offset(spring)), (60, 120));
            assert_eq!((danish_offset(autumn - 1), danish_offset(autumn)), (120, 60));
        }
    }

    #[test]
    fn the_zone_comes_from_the_bundled_database() {
        assert_eq!(denmark().iana_name(), Some("Europe/Copenhagen"));
        assert_eq!(danish_time(i64::MAX).year, 9999);
        assert_eq!(danish_time(i64::MIN).year, -9999);
        assert_eq!(from_danish_local(2026, 2, 30, 1, 0), 0);
    }

    #[test]
    fn offset_flips_exactly_at_transition() {
        let spring = iso("2026-03-29T01:00:00Z");
        assert_eq!(danish_offset(spring - 1), 60);
        assert_eq!(danish_offset(spring), 120);
        let autumn = iso("2026-10-25T01:00:00Z");
        assert_eq!(danish_offset(autumn - 1), 120);
        assert_eq!(danish_offset(autumn), 60);
        assert_eq!(danish_offset(iso("2026-01-15T12:00:00Z")), 60);
        assert_eq!(danish_offset(iso("2026-07-15T12:00:00Z")), 120);
    }

    #[test]
    fn clock_across_spring_forward() {
        // 01:59:59 CET -> 03:00:00 CEST
        let spring = iso("2026-03-29T01:00:00Z");
        assert_eq!(danish_clock(spring - 1000), "01:59");
        assert_eq!(danish_clock(spring), "03:00");
        assert_eq!(danish_clock(spring + 30 * MIN_MS), "03:30");
    }

    #[test]
    fn clock_across_fall_back() {
        // 02:59 CEST -> 02:00 CET: the hour 02:xx happens twice
        let autumn = iso("2026-10-25T01:00:00Z");
        assert_eq!(danish_clock(autumn - MIN_MS), "02:59");
        assert_eq!(danish_clock(autumn), "02:00");
        assert_eq!(danish_clock(autumn + 59 * MIN_MS), "02:59");
        assert_eq!(danish_clock(autumn + 60 * MIN_MS), "03:00");
    }

    #[test]
    fn local_to_instant_with_dst() {
        assert_eq!(from_danish_local(2026, 12, 3, 10, 10), iso("2026-12-03T09:10:00Z"));
        assert_eq!(from_danish_local(2026, 7, 3, 10, 10), iso("2026-07-03T08:10:00Z"));
        // Autumn ambiguous 02:30: the first one (CEST)
        assert_eq!(from_danish_local(2026, 10, 25, 2, 30), iso("2026-10-25T00:30:00Z"));
        // Spring gap 02:30 does not exist: read with the winter offset = 03:30 CEST
        let gap = from_danish_local(2026, 3, 29, 2, 30);
        assert_eq!(gap, iso("2026-03-29T01:30:00Z"));
        assert_eq!(danish_clock(gap), "03:30");
        // 03:00 CEST is the first instant after the gap
        assert_eq!(from_danish_local(2026, 3, 29, 3, 0), iso("2026-03-29T01:00:00Z"));
        assert_eq!(from_danish_local(2026, 3, 29, 1, 59), iso("2026-03-29T00:59:00Z"));
    }

    #[test]
    fn day_start_lengths_around_dst() {
        let spring_day = from_danish_local(2026, 3, 29, 0, 0);
        let next = from_danish_local(2026, 3, 30, 0, 0);
        assert_eq!(next - spring_day, 23 * HOUR_MS);
        let autumn_day = from_danish_local(2026, 10, 25, 0, 0);
        let next = from_danish_local(2026, 10, 26, 0, 0);
        assert_eq!(next - autumn_day, 25 * HOUR_MS);
        assert_eq!(danish_day_start(iso("2026-03-29T10:00:00Z")), spring_day);
        // 23:30 UTC on 28 Oct is already 29 Oct in Denmark (CET)
        assert_eq!(danish_day_start(iso("2026-10-28T23:30:00Z")), iso("2026-10-28T23:00:00Z"));
        assert_eq!(danish_clock(danish_day_start(iso("2026-07-01T05:00:00Z"))), "00:00");
    }

    #[test]
    fn danish_date_across_midnight() {
        let t = danish_time(iso("2026-12-31T23:30:00Z"));
        assert_eq!((t.year, t.month, t.day, t.hour, t.minute), (2027, 1, 1, 0, 30));
        assert_eq!(t.weekday, 5); // 1 Jan 2027 is a Friday
        let t = danish_time(iso("2026-06-30T22:00:00Z"));
        assert_eq!((t.month, t.day, t.hour), (7, 1, 0));
    }

    #[test]
    fn when_in_danish() {
        let now = iso("2026-10-28T10:00:00Z"); // Wednesday
        assert_eq!(danish_when(iso("2026-10-28T17:25:00Z"), now), "i dag kl. 18:25");
        assert_eq!(danish_when(iso("2026-10-29T18:25:00Z"), now), "i morgen kl. 19:25");
        assert_eq!(danish_when(iso("2026-10-29T19:45:00Z"), now), "i morgen kl. 20:45");
        assert_eq!(danish_when(iso("2026-10-30T19:45:00Z"), now), "fredag 30. okt. kl. 20:45");
        assert_eq!(danish_when(iso("2026-11-01T11:00:00Z"), now), "søndag 1. nov. kl. 12:00");
        assert_eq!(danish_when(iso("2026-05-02T11:00:00Z"), iso("2026-05-01T09:00:00Z")), "i morgen kl. 13:00");
        // Late evening UTC is "tomorrow" in Denmark
        assert_eq!(danish_when(iso("2026-10-28T23:30:00Z"), now), "i morgen kl. 00:30");
        // A programme that began yesterday
        assert_eq!(danish_when(iso("2026-10-27T10:00:00Z"), now), "tirsdag 27. okt. kl. 11:00");
    }

    #[test]
    fn when_across_fall_back_day_boundary() {
        // Night of 24→25 Oct 2026: 00:30 CEST on the 25th is yesterday's 22:30 UTC
        let now = iso("2026-10-24T20:00:00Z"); // 22:00 on the 24th
        assert_eq!(danish_when(iso("2026-10-24T22:30:00Z"), now), "i morgen kl. 00:30");
        assert_eq!(danish_when(iso("2026-10-25T23:30:00Z"), now), "mandag 26. okt. kl. 00:30");
    }

    #[test]
    fn local_iso_clock() {
        assert_eq!(clock_from_local_iso(Some("2026-10-21T21:55:00+02:00")), "21:55");
        assert_eq!(clock_from_local_iso(Some("short")), "");
        assert_eq!(clock_from_local_iso(None), "");
    }

    #[test]
    fn utc_date_and_hour() {
        let ms = iso("2026-12-03T09:10:00Z");
        assert_eq!(utc_date(ms), "2026-12-03");
        assert_eq!(utc_hour(ms), 9);
        assert_eq!(utc_date(-1), "1969-12-31");
        assert_eq!(utc_hour(-1), 23);
    }

    #[test]
    fn progress_clamped() {
        assert_eq!(progress(0, 100, 50), 0.5);
        assert_eq!(progress(0, 100, -5), 0.0);
        assert_eq!(progress(0, 100, 500), 1.0);
        assert_eq!(progress(100, 100, 100), 0.0);
        assert_eq!(progress(200, 100, 100), 0.0);
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(0.0), "");
        assert_eq!(format_duration(3480.0), "58 min");
        assert_eq!(format_duration(5340.0), "1 t 29 min");
        assert_eq!(format_duration(3600.0), "1 t");
        assert_eq!(format_duration(2700.0), "45 min");
        assert_eq!(format_duration(90.0), "2 min");
        assert_eq!(clock(3909.0), "1:05:09");
        assert_eq!(clock(309.0), "5:09");
        assert_eq!(clock(-4.0), "0:00");
        assert_eq!(clock(f64::NAN), "0:00");
    }
}
