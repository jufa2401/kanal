//! What the log says about a picture that stops: the media server reports neither an error nor buffering when a live
//! picture hangs for a moment, so the position is held against the clock here (`PlayLog`), and the channel's playlist
//! is read beside the player (`watch_playlist`) to tell a late stream from a player that stopped. Log lines only,
//! nothing here changes playback. `PlayLog` is pure, with the clock passed in (ms, monotonic).

use crate::net::Net;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A position that has not moved for this long is worth a line (`livewatch` reloads after four seconds)
const STILL_MS: u64 = 1500;
/// A position this far off the clock between two updates jumped
const JUMP_MS: u64 = 1500;
const EVERY_MS: u64 = 10_000;

#[derive(Debug, Default)]
pub struct PlayLog {
    /// The last position and when it came (None: none since the load, a pause or a stop)
    last: Option<(u64, u64)>,
    /// Position and time at the last health line
    base: Option<(u64, u64)>,
    still_told: bool,
    stills: u32,
    updates: u32,
    /// The media server's last `bufferRange` and `streamingInfo`, as they came
    buffer: String,
    bitrate: String,
}

impl PlayLog {
    pub fn reset(&mut self) {
        *self = PlayLog::default();
    }

    /// An event as it came: the buffer and the bitrate are kept for the lines
    pub fn note(&mut self, event: &str) {
        let short = || event.trim().chars().take(200).collect::<String>();
        if event.contains("bufferRange") {
            self.buffer = short();
        } else if event.contains("instantBitrate") {
            self.bitrate = short();
        }
    }

    /// A position from the media server
    pub fn position(&mut self, now: u64, pos: u64) -> Option<String> {
        self.updates += 1;
        let Some((last, at)) = self.last else {
            self.last = Some((pos, now));
            self.base = Some((pos, now));
            return None;
        };
        if pos == last {
            return None;
        }
        self.last = Some((pos, now));
        let wall = now.saturating_sub(at);
        let moved = pos as i64 - last as i64;
        if std::mem::take(&mut self.still_told) {
            return Some(format!("playlog: moves again after {wall} ms ({last} -> {pos} ms), {}", self.buffer));
        }
        ((moved - wall as i64).unsigned_abs() > JUMP_MS).then(|| format!("playlog: position jumped {moved} ms in {wall} ms ({last} -> {pos} ms), {}", self.buffer))
    }

    /// Every turn. `playing`: the picture should run (not loading, paused or stopped)
    pub fn tick(&mut self, now: u64, playing: bool) -> Option<String> {
        if !playing {
            self.last = None;
            self.base = None;
            self.still_told = false;
            return None;
        }
        let (pos, at) = self.last?;
        if !self.still_told && now.saturating_sub(at) >= STILL_MS {
            self.still_told = true;
            self.stills += 1;
            return Some(format!("playlog: stands still at {pos} ms, {} {}", self.buffer, self.bitrate));
        }
        let (base_pos, base_at) = self.base?;
        let wall = now.saturating_sub(base_at);
        if wall < EVERY_MS {
            return None;
        }
        self.base = Some((pos, now));
        let updates = std::mem::take(&mut self.updates);
        Some(format!("playlog: at {pos} ms, moved {} in {wall} ms, {updates} updates, {} stills, {} {}", pos as i64 - base_pos as i64, self.stills, self.buffer, self.bitrate))
    }
}

/// A media playlist's first sequence number, segments and seconds
fn playlist_facts(text: &str) -> Option<(u64, usize, f64)> {
    let seq = text.lines().find_map(|l| l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:"))?.trim().parse().ok()?;
    let lengths: Vec<f64> = text.lines().filter_map(|l| l.strip_prefix("#EXTINF:")?.split(',').next()?.trim().parse().ok()).collect();
    Some((seq, lengths.len(), lengths.iter().sum()))
}

/// Reads a live variant's playlist every five seconds until `generation` moves on, and logs a slow or failed read, a
/// playlist that stopped growing or skipped, and a summary once a minute
pub fn watch_playlist(net: Net, url: String, generation: Arc<AtomicU32>) {
    let mine = generation.load(Ordering::Relaxed);
    let name = url.split('?').next().unwrap_or("").to_string();
    crate::log(&format!("playlist: watching {name}"));
    let run = move || {
        let mut newest: Option<(u64, Instant)> = None;
        let mut late_told = false;
        let (mut reads, mut slowest) = (0u32, 0u64);
        loop {
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(500));
                if generation.load(Ordering::Relaxed) != mine {
                    return;
                }
            }
            let t0 = Instant::now();
            let reply = net.text(&url);
            let ms = t0.elapsed().as_millis() as u64;
            if generation.load(Ordering::Relaxed) != mine {
                return;
            }
            reads += 1;
            slowest = slowest.max(ms);
            let text = match reply {
                Ok(t) => t,
                Err(e) => {
                    crate::log(&format!("playlist: failed after {ms} ms: {}", e.chars().take(200).collect::<String>()));
                    continue;
                }
            };
            if ms >= 1000 {
                crate::log(&format!("playlist: slow, {ms} ms"));
            }
            let Some((seq, count, seconds)) = playlist_facts(&text) else {
                crate::log("playlist: not a media playlist, not watched");
                return;
            };
            let end = seq + count as u64;
            match newest {
                Some((was, at)) if end == was => {
                    if !late_told && at.elapsed() >= Duration::from_secs(12) {
                        late_told = true;
                        crate::log(&format!("playlist: nothing new for {} ms (segment {end})", at.elapsed().as_millis()));
                    }
                }
                was => {
                    if let Some((w, at)) = was
                        && (late_told || end < w || end > w + 2)
                    {
                        crate::log(&format!("playlist: segment {w} -> {end} after {} ms", at.elapsed().as_millis()));
                    }
                    newest = Some((end, Instant::now()));
                    late_told = false;
                }
            }
            if reads == 12 {
                crate::log(&format!("playlist: segment {end}, {count} segments, {seconds:.1} s, slowest read {slowest} ms"));
                (reads, slowest) = (0, 0);
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("playlist".into()).spawn(run) {
        crate::log(&format!("playlist: no thread: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_picture_gets_a_line_every_ten_seconds() {
        let mut p = PlayLog::default();
        let mut lines = Vec::new();
        for t in (0..=20_000).step_by(250) {
            lines.extend(p.position(t, t));
            lines.extend(p.tick(t, true));
        }
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("playlog: at 10000 ms, moved 10000 in 10000 ms"), "{lines:?}");
    }

    #[test]
    fn a_short_freeze_is_told_once_and_so_is_its_end() {
        let mut p = PlayLog::default();
        p.note(r#"{"bufferRange":{"remainingTime":0}}"#);
        assert_eq!(p.position(0, 500), None);
        assert_eq!(p.tick(1000, true), None);
        // The same position again is no movement
        assert_eq!(p.position(1200, 500), None);
        let still = p.tick(1500, true).expect("still");
        assert!(still.contains("stands still at 500 ms") && still.contains("remainingTime"), "{still}");
        assert_eq!(p.tick(2000, true), None);
        assert!(p.position(2600, 700).expect("moves").contains("after 2600 ms"));
    }

    #[test]
    fn a_jump_is_told_and_a_pause_is_not_a_freeze() {
        let mut p = PlayLog::default();
        p.position(0, 0);
        assert!(p.position(250, 9000).expect("jump").contains("jumped 9000 ms in 250 ms"));
        assert_eq!(p.tick(300, false), None);
        assert_eq!(p.tick(60_000, true), None);
        assert_eq!(p.position(60_100, 9100), None);
    }

    #[test]
    fn playlists() {
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:120\n#EXTINF:6.0,\na.ts\n#EXTINF:6.0,\nb.ts\n";
        assert_eq!(playlist_facts(text), Some((120, 2, 12.0)));
        assert_eq!(playlist_facts("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\na.m3u8\n"), None);
    }
}
