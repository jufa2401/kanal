//! WebVTT subtitles, drawn by the app. Port of `src/player/subtitles.ts`: DR sends one .vtt file per kind next
//! to the HLS stream; the app fetches it, parses it here and the UI draws `SubtitleTrack::text_at(position)` on
//! the overlay above the video (the media server cannot show separate subtitle tracks).
//!
//! Parsing is lenient like a browser: any line with `-->` starts a cue, everything outside cues (header,
//! identifiers, NOTE/STYLE/REGION blocks, junk) is skipped, bad cues are dropped. Cue settings
//! (`line:85% align:center`) are ignored, as in the web app: DR's text is always centred at the bottom.

use std::cell::Cell;

/// How the web app styles the text (`.vod-subtitles` / `.subtitle-text` in themes/bolli.css), in 1920x1080 screen
/// pixels: the web app lays out in 1280x720 units scaled by 1.5, so these are its CSS numbers x 1.5 (120 / 60 / 150 /
/// 34 / 46 / 12 / 2 / 6): centred text between `SIDE_MARGIN` and the right margin, its bottom edge `BOTTOM_MARGIN`
/// above the screen's, raised by `RAISE_WITH_BAR` while the info bar shows. Each line of text sits on its own
/// background box (`BACKGROUND`: black at 72 %, rounded, side / top-bottom padding), long lines wrap at the margins.
pub mod style {
    pub const SIDE_MARGIN: i32 = 180;
    pub const BOTTOM_MARGIN: i32 = 90;
    pub const RAISE_WITH_BAR: i32 = 225;
    /// SemiBold, px
    pub const FONT_SIZE: i32 = 51;
    pub const LINE_HEIGHT: i32 = 69;
    pub const PAD_X: i32 = 18;
    pub const PAD_Y: i32 = 3;
    pub const RADIUS: i32 = 9;
    /// r, g, b, a
    pub const BACKGROUND: (u8, u8, u8, u8) = (0, 0, 0, 184);
    pub const COLOR: (u8, u8, u8, u8) = (255, 255, 255, 255);
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    /// Seconds
    pub start: f64,
    pub end: f64,
    /// Lines joined with '\n', tags removed, entities decoded
    pub text: String,
}

/// Cues of a WebVTT file, sorted by start (equal starts keep file order)
pub fn parse_vtt(text: &str) -> Vec<Cue> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines = split_lines(text);
    let mut cues = Vec::new();
    // The "WEBVTT" line may carry text of its own, even an arrow
    let mut i = if lines.first().is_some_and(|l| l.starts_with("WEBVTT")) { 1 } else { 0 };
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if !line.contains("-->") {
            continue;
        }
        let cue = parse_timing(line);
        // Cue text runs to a blank line, or to the next timing line when a blank one is missing
        let mut text_lines: Vec<String> = Vec::new();
        while i < lines.len() && !is_blank(lines[i]) && !lines[i].contains("-->") {
            let clean = clean_line(lines[i]);
            i += 1;
            if !clean.is_empty() {
                text_lines.push(clean);
            }
        }
        if let Some(mut cue) = cue
            && !text_lines.is_empty() {
                cue.text = text_lines.join("\n");
                cues.push(cue);
            }
    }
    sort_by_start(cues)
}

/// Cue text from elsewhere as `parse_vtt` leaves it: each line cleaned, blank ones dropped
pub fn clean_text(text: &str) -> String {
    split_lines(text).into_iter().map(clean_line).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The text to show at any playback time. The timeline is cut at every cue start and end into pieces with one
/// fixed text each, so overlapping cues cost nothing while playing, and a piece's text is the same string for as
/// long as it lasts (callers can redraw only when it changes).
pub struct SubtitleTrack {
    /// Piece k shows texts[k] from starts[k] until starts[k + 1]; the last piece is None and open-ended
    starts: Vec<f64>,
    texts: Vec<Option<String>>,
    /// Piece of the previous lookup: playback asks for nearby times
    last: Cell<usize>,
}

impl SubtitleTrack {
    pub fn new(cues: &[Cue]) -> SubtitleTrack {
        // Same rule as parse_vtt, for cues from elsewhere
        let list: Vec<Cue> = cues.iter().filter(|c| c.end > c.start).cloned().collect();
        let list = sort_by_start(list);
        let mut times: Vec<f64> = list.iter().flat_map(|c| [c.start, c.end]).collect();
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut track = SubtitleTrack { starts: Vec::new(), texts: Vec::new(), last: Cell::new(0) };
        let mut active: Vec<&Cue> = Vec::new();
        let mut next = 0;
        for (k, &t) in times.iter().enumerate() {
            if k > 0 && t == times[k - 1] {
                continue;
            }
            active.retain(|c| c.end > t);
            while next < list.len() && list[next].start <= t {
                active.push(&list[next]);
                next += 1;
            }
            let text = join_texts(&active);
            // Back-to-back cues with the same text stay one piece: no redraw between them
            if track.texts.last().is_some_and(|last| *last == text) {
                continue;
            }
            track.starts.push(t);
            track.texts.push(text);
        }
        track
    }

    /// Text of the cue(s) visible at time t (seconds), or None. NaN (a player before its metadata) is None.
    pub fn text_at(&self, t: f64) -> Option<&str> {
        let n = self.starts.len();
        if n == 0 || t.is_nan() || t < self.starts[0] {
            return None;
        }
        let k = piece_at(&self.starts, self.last.get(), t);
        self.last.set(k);
        self.texts[k].as_deref()
    }

    /// Same, for the media server's milliseconds
    pub fn text_at_ms(&self, ms: u64) -> Option<&str> {
        self.text_at(ms as f64 / 1000.0)
    }

    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }
}

/// Cue times only, text still empty; None when the timing line is malformed
fn parse_timing(line: &str) -> Option<Cue> {
    let arrow = line.find("-->")?;
    // Cue settings follow the end time and are ignored
    let after = line[arrow + 3..].trim_start().split(char::is_whitespace).next().unwrap_or("");
    let start = parse_time(line[..arrow].trim());
    let end = parse_time(after);
    // A cue that ends before it starts would never be visible
    if start < 0.0 || end.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    Some(Cue { start, end, text: String::new() })
}

/// Seconds from "hh:mm:ss.mmm" or "mm:ss.mmm" (also "," and fewer digits), or -1
fn parse_time(s: &str) -> f64 {
    let digits = |p: &str, max: usize| !p.is_empty() && p.len() <= max && p.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = s.split(':').collect();
    let (hours, min, rest) = match parts.as_slice() {
        [m, r] => (None, *m, *r),
        [h, m, r] => (Some(*h), *m, *r),
        _ => return -1.0,
    };
    let (sec, frac) = match rest.find(['.', ',']) {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    if !digits(min, 2) || !digits(sec, 2) || frac.is_some_and(|f| !digits(f, 3)) {
        return -1.0;
    }
    if let Some(h) = hours
        && (h.is_empty() || !h.bytes().all(|b| b.is_ascii_digit())) {
            return -1.0;
        }
    let (min, sec): (u64, u64) = (min.parse().unwrap(), sec.parse().unwrap());
    if min > 59 || sec > 59 {
        return -1.0;
    }
    // ".5" is half a second, not 5 ms
    let ms: u64 = frac.map(|f| format!("{f}00")[..3].parse().unwrap()).unwrap_or(0);
    // Hours too many for a u64 (or for the milliseconds below) are no time: the cue is dropped
    let Some(h) = hours.map_or(Some(0), |h| h.parse::<u64>().ok()) else { return -1.0 };
    let Some(total_ms) = h.checked_mul(3_600_000).and_then(|t| t.checked_add(min * 60_000 + sec * 1000 + ms)) else { return -1.0 };
    // Whole milliseconds first, then one division: the nearest double to the written time
    total_ms as f64 / 1000.0
}

/// Lines split at \r\n, \r or \n
fn split_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        if b[i] == b'\n' || b[i] == b'\r' {
            out.push(&text[start..i]);
            if b[i] == b'\r' && i + 1 < b.len() && b[i + 1] == b'\n' {
                i += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    out.push(&text[start..]);
    out
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// One line of cue text without tags (<i>, <c.yellow>, <v Name>, <00:00:01.000>), entities decoded
fn clean_line(line: &str) -> String {
    // Trimmed before decoding, so a line of just &nbsp; stays as a (blank-looking) line
    decode_entities(strip_tags(line).trim())
}

/// Removes every `<...>` (an unclosed `<` stays, as in the regex /<[^>]*>/g)
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        match rest[open..].find('>') {
            Some(close) => {
                out.push_str(&rest[..open]);
                rest = &rest[open + close + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        "lrm" => "\u{200e}",
        "rlm" => "\u{200f}",
        _ => return None,
    })
}

/// One pass, so "&amp;lt;" becomes "&lt;" and not "<"
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        // &name; / &#123; / &#x1F;
        let end = rest[1..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '#')).map(|e| e + 1);
        let decoded = match end {
            Some(e) if rest.as_bytes()[e] == b';' && e > 1 => {
                let name = &rest[1..e];
                let r = if let Some(num) = name.strip_prefix('#') {
                    let (digits, radix) = match num.strip_prefix(['x', 'X']) {
                        Some(h) => (h, 16),
                        None => (num, 10),
                    };
                    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                        None
                    } else {
                        u32::from_str_radix(digits, radix).ok().filter(|&cp| cp > 0).and_then(char::from_u32).map(|c| c.to_string())
                    }
                } else if name.chars().all(|c| c.is_ascii_alphabetic()) {
                    named_entity(name).map(|s| s.to_string())
                } else {
                    None
                };
                r.map(|r| (r, e + 1))
            }
            _ => None,
        };
        match decoded {
            Some((text, used)) => {
                out.push_str(&text);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Sorted by start, cues with equal starts in file order
fn sort_by_start(mut cues: Vec<Cue>) -> Vec<Cue> {
    cues.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
    cues
}

fn join_texts(active: &[&Cue]) -> Option<String> {
    if active.is_empty() {
        return None;
    }
    Some(active.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n"))
}

/// The piece t falls in (starts[0] <= t), from the last one looked up: normal playback has moved on by at most
/// one piece, tried before searching
fn piece_at(starts: &[f64], last: usize, t: f64) -> usize {
    if in_piece(starts, last, t) {
        last
    } else if in_piece(starts, last + 1, t) {
        last + 1
    } else {
        find_piece(starts, t)
    }
}

fn in_piece(starts: &[f64], k: usize, t: f64) -> bool {
    k < starts.len() && starts[k] <= t && (k + 1 == starts.len() || t < starts[k + 1])
}

/// The last piece starting at or before t (starts[0] <= t)
fn find_piece(starts: &[f64], t: f64) -> usize {
    let (mut lo, mut hi) = (0, starts.len() - 1);
    while lo < hi {
        let mid = (lo + hi + 1) >> 1;
        if starts[mid] <= t {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: f64, end: f64, text: &str) -> Cue {
        Cue { start, end, text: text.into() }
    }

    #[test]
    fn hours_beyond_what_milliseconds_can_hold_are_no_time() {
        // Found by the property tests: the product overflowed (a panic in debug, a wrapped time in release), and
        // 20+ digits were read as 0 hours
        for h in ["10000000000000", "18446744073709551615", "100000000000000000000"] {
            assert_eq!(parse_time(&format!("{h}:00:00.000")), -1.0, "{h}");
            assert!(parse_vtt(&format!("WEBVTT\n\n{h}:00:00.000 --> {h}:00:01.000\nx\n")).is_empty(), "{h}");
        }
        // Long but real: 100 hours, and the most u64 milliseconds allow
        assert_eq!(parse_time("100:00:00.000"), 360_000.0);
        assert_eq!(parse_time("5124095576030:00:00.000"), 5_124_095_576_030.0 * 3600.0);
    }

    #[test]
    fn parses_basic_file() {
        let vtt = "WEBVTT\n\n1\n00:00:01.000 --> 00:00:03.500 line:85% align:center\nHej <i>verden</i>\nanden linje\n\n\
                   00:00:04.000 --> 00:00:05.000\nTo\n";
        let c = parse_vtt(vtt);
        assert_eq!(c, vec![cue(1.0, 3.5, "Hej verden\nanden linje"), cue(4.0, 5.0, "To")]);
    }

    #[test]
    fn crlf_cr_bom_and_header_text() {
        let vtt = "\u{feff}WEBVTT - this --> is the header\r\n\r\n00:01.000 --> 00:02.000\r\nA\r\rNOTE x\r00:03.000 --> 00:04.000\rB";
        let c = parse_vtt(vtt);
        assert_eq!(c, vec![cue(1.0, 2.0, "A"), cue(3.0, 4.0, "B")]);
    }

    #[test]
    fn missing_blank_line_ends_cue_at_next_timing_line() {
        let c = parse_vtt("WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nA\n00:00:02.000 --> 00:00:03.000\nB\n");
        assert_eq!(c, vec![cue(1.0, 2.0, "A"), cue(2.0, 3.0, "B")]);
    }

    #[test]
    fn drops_bad_cues_and_skips_junk() {
        let vtt = "WEBVTT\n\nSTYLE\n::cue { color: red }\n\nREGION\nid:x\n\n\
                   00:00:05.000 --> 00:00:04.000\nends before start\n\n\
                   00:00:06.000 --> 00:00:07.000\n\n\
                   00:00:60.000 --> 00:01:07.000\nbad seconds\n\n\
                   abc --> 00:00:09.000\nbad start\n\n\
                   00:00:10.000 --> 00:00:11.000\nok\n";
        assert_eq!(parse_vtt(vtt), vec![cue(10.0, 11.0, "ok")]);
    }

    #[test]
    fn time_formats() {
        assert_eq!(parse_time("01:02:03.004"), 3723.004);
        assert_eq!(parse_time("02:03.5"), 123.5);
        assert_eq!(parse_time("00:01,25"), 1.25);
        assert_eq!(parse_time("1:2"), 62.0);
        assert_eq!(parse_time("100:00:00.000"), 360000.0);
        assert_eq!(parse_time("00:00:00.0000"), -1.0);
        assert_eq!(parse_time("1"), -1.0);
        assert_eq!(parse_time(""), -1.0);
        assert_eq!(parse_time("00:61"), -1.0);
        assert_eq!(parse_time(":00:01"), -1.0);
    }

    #[test]
    fn tags_and_entities() {
        assert_eq!(clean_text("<c.yellow>Gul</c> <v Mads>og</v> <00:00:01.000>blå"), "Gul og blå");
        assert_eq!(clean_text("Tom &amp; Jerry &lt;3 &quot;x&quot; &#39;y&#x27; &#x1F600;"), "Tom & Jerry <3 \"x\" 'y' 😀");
        assert_eq!(clean_text("&amp;lt;"), "&lt;");
        assert_eq!(clean_text("&unknown; & &#0; &#xZZ; AT&T"), "&unknown; & &#0; &#xZZ; AT&T");
        assert_eq!(clean_text("a\r\n\r\n  \nb"), "a\nb");
        // A line of just &nbsp; stays (it is not blank before decoding)
        assert_eq!(clean_text("a\n&nbsp;\nb"), "a\n\u{a0}\nb");
        // An unclosed '<' stays
        assert_eq!(clean_text("1 < 2"), "1 < 2");
    }

    #[test]
    fn sorted_with_stable_ties() {
        let vtt = "WEBVTT\n\n00:00:05.000 --> 00:00:06.000\nlate\n\n00:00:01.000 --> 00:00:02.000\nfirst\n\n00:00:01.000 --> 00:00:03.000\nsecond\n";
        let texts: Vec<_> = parse_vtt(vtt).into_iter().map(|c| c.text).collect();
        assert_eq!(texts, ["first", "second", "late"]);
    }

    #[test]
    fn track_lookup_and_overlap() {
        let track = SubtitleTrack::new(&[cue(1.0, 3.0, "A"), cue(2.0, 4.0, "B"), cue(10.0, 11.0, "C")]);
        assert_eq!(track.text_at(0.5), None);
        assert_eq!(track.text_at(1.0), Some("A"));
        assert_eq!(track.text_at(1.999), Some("A"));
        assert_eq!(track.text_at(2.0), Some("A\nB"));
        assert_eq!(track.text_at(3.0), Some("B"));
        assert_eq!(track.text_at(4.0), None);
        assert_eq!(track.text_at(10.5), Some("C"));
        assert_eq!(track.text_at(11.0), None);
        assert_eq!(track.text_at(999.0), None);
        // Seeking back
        assert_eq!(track.text_at(1.5), Some("A"));
        assert_eq!(track.text_at_ms(10_500), Some("C"));
        assert_eq!(track.text_at(f64::NAN), None);
    }

    #[test]
    fn back_to_back_same_text_is_one_piece() {
        let track = SubtitleTrack::new(&[cue(1.0, 2.0, "Ja"), cue(2.0, 3.0, "Ja"), cue(3.0, 4.0, "Nej")]);
        assert_eq!(track.starts, vec![1.0, 3.0, 4.0]);
        assert_eq!(track.text_at(2.5), Some("Ja"));
        assert_eq!(track.text_at(3.5), Some("Nej"));
    }

    #[test]
    fn track_ignores_empty_cues_and_empty_input() {
        assert!(SubtitleTrack::new(&[]).is_empty());
        assert_eq!(SubtitleTrack::new(&[]).text_at(1.0), None);
        let track = SubtitleTrack::new(&[cue(5.0, 5.0, "zero"), cue(6.0, 5.0, "neg")]);
        assert!(track.is_empty());
    }

    #[test]
    fn parse_empty_and_garbage() {
        assert!(parse_vtt("").is_empty());
        assert!(parse_vtt("<html>not vtt</html>").is_empty());
    }
}
