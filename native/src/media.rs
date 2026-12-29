//! Playback through the TV's own media server (com.webos.media, uMediaServer): the app hands it the HLS
//! address and the exported video window, and the system pipeline does download, demux, B-frame reordering,
//! A/V sync and presentation at the stream's rate (as the web app's <video> does, and ytnative). Live: the
//! variant is chosen here (the best up to the asked height), so the picture starts at full quality instead of
//! climbing. On demand (`Cmd::PlayVod`): the address as given (DR's fMP4 master with its separate audio, an MP4,
//! or a TS archive variant), with pause, resume and seek, and the position, duration and end reported in `Status`.
//!
//! The media server's subscribe events (shapes seen on the TV): `{"loadCompleted":true}`,
//! `{"currentTime":{"currentTime":<ms>,"mediaId":..}}`, `{"bufferRange":{..}}`,
//! `{"sourceInfo":{"container":..,"seekable":..,"programInfo":[{"duration":<ms or -1>,..}]}}`,
//! `{"videoInfo":{..}}`, `{"error":{"errorCode":..,"errorText":..}}`; the end is `endOfStream`.

use crate::hls;
use crate::luna::Luna;
use crate::net::Net;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    /// Live: the master playlist, the best variant up to max_height; `adaptive`: the master as it is, the media server
    /// choosing the variant as the network allows (after a stall or a failure: the fixed top variant may be too much
    /// for the network, and DR's live window is only 18 s)
    Play { master: String, max_height: u32, adaptive: bool },
    /// On demand: the address as it is (HLS master, MP4, TS variant); start_pos: milliseconds
    PlayVod { url: String, start_pos: u64 },
    /// A preview clip (`kanal_core::clip`): loaded like a title, muted before it plays (never played with sound:
    /// when the media server takes no mute it is unloaded and reported failed), and looping at its end
    PlayClip { url: String },
    Pause,
    /// Continues after Pause, or plays again from the start after the end
    Resume,
    /// Jump to a position (milliseconds from the start)
    Seek(u64),
    Stop,
    Quit,
}

/// What the player reports. `state`: "starter", "indlæser", "spiller", "pause", "slut", "stoppet", "fejl".
#[derive(Clone, Default, Debug)]
pub struct Status {
    pub state: String,
    pub error: String,
    /// From the zap to the media server's play reply
    pub started_ms: Option<u64>,
    /// From the zap to the pipeline's first videoInfo (the decoder has the picture)
    pub picture_ms: Option<u64>,
    /// From the zap to the media server's reply to `load` (the start-up timing line)
    pub loaded_ms: Option<u64>,
    /// From the zap to the media server's `loadCompleted` event (the start-up timing line)
    pub load_completed_ms: Option<u64>,
    pub width: u32,
    pub height: u32,
    pub frame_rate: f32,
    /// On demand: a title is loaded with `PlayVod`
    #[allow(dead_code)]
    pub vod: bool,
    /// Where playback is (the media server's `currentTime`, ms; after a Seek: its target until the next update)
    #[allow(dead_code)]
    pub position_ms: u64,
    /// The title's length (from `sourceInfo`, ms); 0 when not known (live)
    #[allow(dead_code)]
    pub duration_ms: u64,
    #[allow(dead_code)]
    pub paused: bool,
    /// The stream reached its end (`endOfStream`)
    #[allow(dead_code)]
    pub ended: bool,
    /// The address loaded with `PlayClip` (empty: what is loaded, if anything, is not a clip)
    pub clip: String,
    /// The media server waits for data (between its `bufferingStart` and `bufferingEnd`)
    pub buffering: bool,
}

impl Status {
    /// Nothing is loaded (a clip may start without taking the video from anything)
    pub fn idle(&self) -> bool {
        matches!(self.state.as_str(), "starter" | "stoppet")
    }
}

/// An event of the media server's subscription, reduced to what the player needs
#[derive(Debug, Clone, PartialEq)]
pub enum MediaEvent {
    LoadCompleted,
    VideoInfo,
    BufferingStart,
    BufferingEnd,
    /// Milliseconds
    CurrentTime(u64),
    /// Milliseconds; 0: not known (live streams say -1)
    Duration(u64),
    EndOfStream,
    Paused,
    Playing,
    Error(String),
    Other,
}

fn ms_of(v: &serde_json::Value) -> Option<u64> {
    v.as_f64().filter(|d| *d >= 0.0).map(|d| d as u64)
}

pub fn parse_event(text: &str) -> MediaEvent {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return MediaEvent::Other };
    let Some(obj) = v.as_object() else { return MediaEvent::Other };
    if obj.contains_key("loadCompleted") {
        MediaEvent::LoadCompleted
    } else if obj.contains_key("bufferingStart") {
        MediaEvent::BufferingStart
    } else if obj.contains_key("bufferingEnd") {
        MediaEvent::BufferingEnd
    } else if obj.contains_key("videoInfo") {
        MediaEvent::VideoInfo
    } else if let Some(e) = obj.get("error") {
        MediaEvent::Error(e["errorText"].as_str().map(|s| s.to_string()).unwrap_or_else(|| text.to_string()))
    } else if let Some(c) = obj.get("currentTime") {
        // {"currentTime":{"currentTime":4558,..}}; a bare number is accepted too
        match ms_of(&c["currentTime"]).or_else(|| ms_of(c)) {
            Some(ms) => MediaEvent::CurrentTime(ms),
            None => MediaEvent::Other,
        }
    } else if let Some(info) = obj.get("sourceInfo") {
        // The longest program's duration, else the source's own
        let programs = info["programInfo"].as_array().into_iter().flatten().filter_map(|p| ms_of(&p["duration"]));
        MediaEvent::Duration(programs.chain(ms_of(&info["duration"])).max().unwrap_or(0))
    } else if obj.contains_key("endOfStream") {
        MediaEvent::EndOfStream
    } else if obj.get("paused").is_some_and(|p| *p != false) {
        MediaEvent::Paused
    } else if obj.get("playing").is_some_and(|p| *p != false) {
        MediaEvent::Playing
    } else {
        MediaEvent::Other
    }
}

/// The load an event is about: its `mediaId`, at the top or in the event's own object (`{"error":{..,"mediaId":..}}`).
/// None when it names none (`{"subscription":true}`)
pub fn event_media_id(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let obj = v.as_object()?;
    if let Some(id) = obj.get("mediaId").and_then(|m| m.as_str()) {
        return Some(id.to_string());
    }
    obj.values().find_map(|inner| inner.get("mediaId").and_then(|m| m.as_str()).map(str::to_string))
}

/// Folds an event into the status (position, duration, pause, end)
pub fn apply_event(st: &mut Status, ev: &MediaEvent) {
    match ev {
        MediaEvent::CurrentTime(ms) => {
            st.position_ms = *ms;
            // The position moves again: past an end (a seek back) or a stale pause
            if st.ended {
                st.ended = false;
            }
        }
        MediaEvent::Duration(ms) => st.duration_ms = *ms,
        MediaEvent::BufferingStart => st.buffering = true,
        MediaEvent::BufferingEnd => st.buffering = false,
        MediaEvent::EndOfStream => {
            st.ended = true;
            st.paused = false;
            st.state = "slut".into();
        }
        MediaEvent::Paused => {
            st.paused = true;
            if st.state == "spiller" {
                st.state = "pause".into();
            }
        }
        MediaEvent::Playing => {
            st.paused = false;
            if st.state == "pause" {
                st.state = "spiller".into();
            }
        }
        _ => {}
    }
}

/// A burst of commands (zaps, seek key repeats) boils down to what matters: everything before the last
/// load/stop is moot, and consecutive seeks are one
pub fn coalesce(cmds: Vec<Cmd>) -> Vec<Cmd> {
    let quit = cmds.contains(&Cmd::Quit);
    if quit {
        return vec![Cmd::Quit];
    }
    let from = cmds.iter().rposition(|c| matches!(c, Cmd::Play { .. } | Cmd::PlayVod { .. } | Cmd::PlayClip { .. } | Cmd::Stop)).unwrap_or(0);
    let mut out: Vec<Cmd> = Vec::new();
    for c in cmds.into_iter().skip(from) {
        if let (Cmd::Seek(_), Some(Cmd::Seek(_))) = (&c, out.last()) {
            out.pop();
        }
        out.push(c);
    }
    out
}

/// The JSON of com.webos.media/load. Live streams say so (contentsType LIVE); on demand sends no transmission
/// type, and names HLS only for playlists (a progressive MP4 is loaded as a plain address).
pub fn load_payload(uri: &str, app_id: &str, window_id: &str, live: bool) -> String {
    let mut option = serde_json::json!({"appId": app_id, "windowId": window_id});
    let hls = uri.split('?').next().unwrap_or(uri).ends_with(".m3u8");
    if live {
        option["mediaTransportType"] = "HLS".into();
        option["transmission"] = serde_json::json!({"contentsType": "LIVE"});
    } else if hls {
        option["mediaTransportType"] = "HLS".into();
    }
    serde_json::json!({"uri": uri, "type": "media", "payload": {"option": option}}).to_string()
}

/// Mutes (or unmutes) the loaded title: `setAudioMute`, else `setVolume`. True when the media server took one.
fn mute(control: &impl Fn(&str, &str, &str) -> bool, id: &str, on: bool) -> bool {
    control("setAudioMute", id, &format!(",\"mute\":{on}")) || control("setVolume", id, &format!(",\"volume\":{}", if on { 0 } else { 100 }))
}

/// Whether a luna reply says returnValue true
fn accepted(reply: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(reply).ok().and_then(|v| v["returnValue"].as_bool()).unwrap_or(false)
}

pub struct Media {
    tx: Sender<Cmd>,
    pub status: Arc<Mutex<Status>>,
    thread: Option<JoinHandle<()>>,
}

/// A way to send commands that views hold (the same queue as `Media::send`, so the order is kept)
#[derive(Clone)]
pub struct MediaHandle(Sender<Cmd>);

impl MediaHandle {
    pub fn send(&self, cmd: Cmd) {
        crate::vodhold::note_cmd(&cmd);
        let _ = self.0.send(cmd);
    }
}

impl Media {
    pub fn handle(&self) -> MediaHandle {
        MediaHandle(self.tx.clone())
    }

    pub fn spawn(app_id: String, window_id: String, net: Net) -> Media {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status { state: "starter".into(), ..Default::default() }));
        let st = status.clone();
        let thread = std::thread::Builder::new()
            .name("media".into())
            .spawn(move || run(app_id, window_id, net, rx, st))
            .expect("media thread");
        Media { tx, status, thread: Some(thread) }
    }

    pub fn send(&self, cmd: Cmd) {
        crate::vodhold::note_cmd(&cmd);
        let _ = self.tx.send(cmd);
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn set(status: &Mutex<Status>, f: impl FnOnce(&mut Status)) {
    f(&mut status.lock().unwrap());
}

fn json_str(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

const BUDGET: Duration = Duration::from_secs(8);

/// Where a loaded title stands before it plays
#[derive(PartialEq)]
enum Load {
    /// Nothing loaded
    None,
    /// Loaded, waiting for loadCompleted
    Loading,
    /// loadCompleted came while the user wanted it paused: Resume starts it
    Ready,
    /// play was sent
    Started,
}

/// The variant of a live master for the wished quality. The masters' variants are kept, so a channel played before is
/// not fetched again and still follows a new Kvalitet.
fn variant_for(masters: &mut HashMap<String, Vec<hls::Variant>>, master: &str, max_height: u32, fetch: impl FnOnce() -> Option<String>) -> Option<hls::Variant> {
    if !masters.contains_key(master) {
        let list = hls::parse_master(&fetch()?, master);
        if list.is_empty() {
            return None;
        }
        masters.insert(master.to_string(), list);
    }
    hls::pick(masters.get(master)?, max_height).cloned()
}

fn run(app_id: String, window_id: String, net: Net, cmds: Receiver<Cmd>, status: Arc<Mutex<Status>>) {
    let name = format!("com.webos.media.client.kanal.{}", std::process::id());
    let luna = match Luna::new(Some(&name)) {
        Ok(l) => l,
        Err(e) => {
            crate::log(&format!("luna: {e}"));
            set(&status, |s| {
                s.state = "fejl".into();
                s.error = e;
            });
            return;
        }
    };
    crate::log(&format!("luna ready as {name}"));
    let mut media_id: Option<String> = None;
    let mut masters: HashMap<String, Vec<hls::Variant>> = HashMap::new();
    let unload = |id: &str| {
        let r = luna.call("luna://com.webos.media/unload", &format!("{{\"mediaId\":{}}}", json_str(id)), BUDGET);
        crate::log(&format!("unload -> {}", r.unwrap_or_else(|e| e)));
    };
    // A call on the loaded title: its reply logged, true when the media server accepted it
    let control = |method: &str, id: &str, extra: &str| -> bool {
        let r = luna.call(&format!("luna://com.webos.media/{method}"), &format!("{{\"mediaId\":{}{extra}}}", json_str(id)), BUDGET);
        crate::log(&format!("{method}{extra} -> {}", r.as_deref().unwrap_or("?")));
        r.as_deref().map(accepted).unwrap_or(false)
    };
    let events: crate::luna::Events = Default::default();
    let mut sub: Option<std::ffi::c_ulong> = None;
    let mut zapped_at = Instant::now();
    // Loaded, waiting for the media server's loadCompleted before play (play earlier gives "Playing error")
    let mut load = Load::None;
    // Pause or a start position asked for before the title could play
    let mut hold = false;
    let mut start_pos: u64 = 0;
    // A start position the media server refused before play: asked again with the first position update
    let mut retry_seek: Option<u64> = None;
    // A clip is loaded (muted, loops at its end); a clip was muted since the last title (the next one asks for its sound)
    let mut clip = false;
    let mut after_clip = false;
    // A live load's first position update is logged (whether the media server reports `currentTime` for live decides
    // whether a frozen picture can be seen: `livewatch`)
    let mut live_load = false;
    let mut position_seen = false;
    // The position against the clock, and the live playlist beside the player (log lines only: `playlog`)
    let mut playlog = crate::playlog::PlayLog::default();
    let clock = Instant::now();
    let playlist_watch = Arc::new(std::sync::atomic::AtomicU32::new(0));
    'outer: loop {
        // The media server's events, between commands
        luna.pump();
        let batch: Vec<String> = events.lock().unwrap().drain(..).collect();
        for e in batch {
            // An event of the load before (the subscription is cancelled at the next load, but what the bus had queued
            // still comes): a preview clip torn down for a live channel used to leave its unload error on the new
            // load, which the live player then took for a failed stream ("Kanalen kan ikke afspilles" from Forside)
            if let Some(id) = event_media_id(&e)
                && media_id.as_deref() != Some(id.as_str())
            {
                crate::log(&format!("media event of an earlier load, ignored: {}", e.chars().take(160).collect::<String>()));
                continue;
            }
            let ev = parse_event(&e);
            playlog.note(&e);
            if let MediaEvent::CurrentTime(ms) = &ev
                && let Some(line) = playlog.position(clock.elapsed().as_millis() as u64, *ms)
            {
                crate::log(&line);
            }
            match &ev {
                MediaEvent::LoadCompleted => {
                    if load == Load::Loading {
                        let id = media_id.clone().unwrap_or_default();
                        if start_pos > 0 && !control("seek", &id, &format!(",\"position\":{start_pos}")) {
                            retry_seek = Some(start_pos);
                        }
                        let completed = zapped_at.elapsed().as_millis() as u64;
                        set(&status, |s| s.load_completed_ms = Some(completed));
                        if hold {
                            load = Load::Ready;
                            set(&status, |s| s.state = "pause".into());
                        } else {
                            let ms = zapped_at.elapsed().as_millis() as u64;
                            let r = control("play", &id, "");
                            crate::log(&format!("loadCompleted, play ({ms} ms): {r}"));
                            load = Load::Started;
                            set(&status, |s| {
                                s.state = "spiller".into();
                                s.started_ms = Some(ms);
                            });
                        }
                    }
                }
                MediaEvent::VideoInfo => {
                    if status.lock().unwrap().picture_ms.is_none() {
                        let ms = zapped_at.elapsed().as_millis() as u64;
                        crate::log(&format!("picture after {ms} ms"));
                        set(&status, |s| s.picture_ms = Some(ms));
                    }
                }
                MediaEvent::Error(text) => {
                    crate::log(&format!("media event: {e}"));
                    set(&status, |s| {
                        s.state = "fejl".into();
                        s.error = text.clone();
                    });
                }
                MediaEvent::CurrentTime(ms) => {
                    if live_load && !position_seen {
                        position_seen = true;
                        crate::log(&format!("live position: first currentTime {ms} ms, {} ms after the load", zapped_at.elapsed().as_millis()));
                    }
                    if let (Some(pos), Some(id)) = (retry_seek.take(), media_id.as_deref()) {
                        control("seek", id, &format!(",\"position\":{pos}"));
                    } else {
                        set(&status, |s| apply_event(s, &ev));
                    }
                }
                MediaEvent::EndOfStream if clip => {
                    // A clip loops: from the start again
                    if let Some(id) = media_id.as_deref() {
                        control("seek", id, ",\"position\":0");
                        control("play", id, "");
                    }
                }
                MediaEvent::Duration(_) | MediaEvent::EndOfStream | MediaEvent::Paused | MediaEvent::Playing | MediaEvent::BufferingStart | MediaEvent::BufferingEnd => {
                    crate::log(&format!("media event: {}", e.chars().take(160).collect::<String>()));
                    set(&status, |s| apply_event(s, &ev));
                }
                MediaEvent::Other => {
                    if !e.contains("bufferRange") {
                        crate::log(&format!("media event: {}", e.chars().take(160).collect::<String>()));
                    }
                }
            }
        }
        let runs = load == Load::Started && !clip && status.lock().unwrap().state == "spiller";
        if let Some(line) = playlog.tick(clock.elapsed().as_millis() as u64, runs) {
            crate::log(&line);
        }
        let first = match cmds.recv_timeout(Duration::from_millis(20)) {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        // A burst of zaps: only the last one is played; seek key repeats: the last jump
        let mut burst = vec![first];
        while let Ok(next) = cmds.try_recv() {
            burst.push(next);
        }
        for cmd in coalesce(burst) {
            match cmd {
                Cmd::Quit => break 'outer,
                Cmd::Stop => {
                    playlist_watch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    playlog.reset();
                    if let Some(t) = sub.take() {
                        luna.cancel(t);
                    }
                    if let Some(id) = media_id.take() {
                        unload(&id);
                    }
                    load = Load::None;
                    clip = false;
                    set(&status, |s| {
                        s.state = "stoppet".into();
                        s.clip.clear();
                        s.buffering = false;
                        s.vod = false;
                        s.paused = false;
                        s.ended = false;
                    });
                }
                Cmd::Pause => {
                    let Some(id) = media_id.clone() else { continue };
                    match load {
                        Load::Loading | Load::Ready => hold = true,
                        Load::Started => {
                            if control("pause", &id, "") {
                                set(&status, |s| {
                                    s.paused = true;
                                    s.state = "pause".into();
                                });
                            }
                        }
                        Load::None => {}
                    }
                }
                Cmd::Resume => {
                    let Some(id) = media_id.clone() else { continue };
                    hold = false;
                    match load {
                        // Still loading: loadCompleted will play
                        Load::Loading => {}
                        Load::Ready => {
                            let ms = zapped_at.elapsed().as_millis() as u64;
                            control("play", &id, "");
                            load = Load::Started;
                            set(&status, |s| {
                                s.state = "spiller".into();
                                s.started_ms = Some(ms);
                            });
                        }
                        Load::Started => {
                            // After the end: again from the start
                            if status.lock().unwrap().ended {
                                control("seek", &id, ",\"position\":0");
                                set(&status, |s| {
                                    s.position_ms = 0;
                                    s.ended = false;
                                });
                            }
                            if control("play", &id, "") {
                                set(&status, |s| {
                                    s.paused = false;
                                    s.state = "spiller".into();
                                });
                            }
                        }
                        Load::None => {}
                    }
                }
                Cmd::Seek(ms) => {
                    let Some(id) = media_id.clone() else { continue };
                    match load {
                        // Before it can play: the start position
                        Load::Loading | Load::Ready => start_pos = ms,
                        Load::Started => {
                            if control("seek", &id, &format!(",\"position\":{ms}")) {
                                set(&status, |s| {
                                    s.position_ms = ms;
                                    s.ended = false;
                                    if s.state == "slut" {
                                        s.state = if s.paused { "pause" } else { "spiller" }.into();
                                    }
                                });
                            }
                        }
                        Load::None => {}
                    }
                }
                Cmd::Play { .. } | Cmd::PlayVod { .. } | Cmd::PlayClip { .. } => {
                    let t0 = Instant::now();
                    zapped_at = t0;
                    let (target, live, max_height, from, adaptive) = match &cmd {
                        Cmd::Play { master, max_height, adaptive } => (master.clone(), true, *max_height, 0, *adaptive),
                        Cmd::PlayVod { url, start_pos } => (url.clone(), false, 0, *start_pos, false),
                        Cmd::PlayClip { url } => (url.clone(), false, 0, 0, false),
                        _ => unreachable!(),
                    };
                    live_load = live;
                    position_seen = false;
                    playlist_watch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    playlog.reset();
                    clip = matches!(cmd, Cmd::PlayClip { .. });
                    set(&status, |s| {
                        s.state = "indlæser".into();
                        s.error.clear();
                        s.started_ms = None;
                        s.picture_ms = None;
                        s.loaded_ms = None;
                        s.load_completed_ms = None;
                        s.vod = !live;
                        s.position_ms = 0;
                        s.duration_ms = 0;
                        s.paused = false;
                        s.ended = false;
                        s.clip = if clip { target.clone() } else { String::new() };
                        s.buffering = false;
                    });
                    if let Some(t) = sub.take() {
                        luna.cancel(t);
                    }
                    load = Load::None;
                    hold = false;
                    start_pos = from;
                    retry_seek = None;
                    if let Some(id) = media_id.take() {
                        unload(&id);
                    }
                    events.lock().unwrap().clear();
                    let (uri, w, h, fps) = if live && adaptive {
                        crate::log(&format!("live: the adaptive master {target}"));
                        (target, 0, 0, 0.0)
                    } else if live {
                        let variant = variant_for(&mut masters, &target, max_height, || net.text(&target).ok());
                        match &variant {
                            Some(v) => (v.url.clone(), v.width, v.height, v.frame_rate),
                            None => (target, 0, 0, 0.0),
                        }
                    } else {
                        (target, 0, 0, 0.0)
                    };
                    set(&status, |s| {
                        s.width = w;
                        s.height = h;
                        s.frame_rate = fps;
                    });
                    let load_json = load_payload(&uri, &app_id, &window_id, live);
                    let reply = match luna.call("luna://com.webos.media/load", &load_json, BUDGET) {
                        Ok(r) => r,
                        Err(e) => {
                            crate::log(&format!("load: {e}"));
                            set(&status, |s| {
                                s.state = "fejl".into();
                                s.error = e;
                            });
                            continue;
                        }
                    };
                    let loaded = t0.elapsed().as_millis() as u64;
                    set(&status, |s| s.loaded_ms = Some(loaded));
                    crate::log(&format!("load ({loaded} ms) -> {reply}"));
                    let v: serde_json::Value = serde_json::from_str(&reply).unwrap_or_default();
                    let Some(id) = v["mediaId"].as_str().map(|s| s.to_string()) else {
                        set(&status, |s| {
                            s.state = "fejl".into();
                            s.error = format!("medieserveren afviste: {reply}");
                        });
                        continue;
                    };
                    if clip {
                        after_clip = true;
                    }
                    if clip && !mute(&control, &id, true) {
                        // Never a clip with sound
                        unload(&id);
                        clip = false;
                        set(&status, |s| {
                            s.state = "fejl".into();
                            s.error = "klippet kunne ikke gøres lydløst".into();
                        });
                        continue;
                    }
                    if !clip && after_clip {
                        // The title after a clip: its sound asked for, in case the media server kept the clip's mute
                        mute(&control, &id, false);
                        after_clip = false;
                    }
                    match luna.subscribe("luna://com.webos.media/subscribe", &format!("{{\"mediaId\":{}}}", json_str(&id)), events.clone()) {
                        Ok(t) => sub = Some(t),
                        Err(e) => crate::log(&e),
                    }
                    load = Load::Loading;
                    media_id = Some(id);
                    if live && !adaptive {
                        crate::playlog::watch_playlist(net.clone(), uri, playlist_watch.clone());
                    }
                }
            }
        }
    }
    playlist_watch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(id) = media_id.take() {
        unload(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_played_before_follows_a_new_quality() {
        const MASTER: &str = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=2000000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=960x540\n540.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=8000000,CODECS=\"avc1.64002a,mp4a.40.2\",RESOLUTION=1920x1080\n1080.m3u8\n";
        let mut seen = HashMap::new();
        let url = "https://x.net/dr1/master.m3u8";
        let mut height = |max, reply: Option<&str>| variant_for(&mut seen, url, max, || reply.map(str::to_string)).map(|v| v.height);
        // Nothing is kept of a master that did not come
        assert_eq!(height(1080, None), None);
        assert_eq!(height(1080, Some(MASTER)), Some(1080));
        // Known now: not fetched again
        assert_eq!(height(540, None), Some(540));
        assert_eq!(height(1080, None), Some(1080));
    }

    #[test]
    fn events_as_the_media_server_sends_them() {
        assert_eq!(parse_event(r#"{"currentTime":{"currentTime":4558,"mediaId":"_x"}}"#), MediaEvent::CurrentTime(4558));
        assert_eq!(parse_event(r#"{"currentTime":1200}"#), MediaEvent::CurrentTime(1200));
        assert_eq!(parse_event(r#"{"loadCompleted":true,"mediaId":"_x"}"#), MediaEvent::LoadCompleted);
        assert_eq!(parse_event(r#"{"videoInfo":{"width":1920,"height":1080,"mediaId":"_x"}}"#), MediaEvent::VideoInfo);
        assert_eq!(parse_event(r#"{"endOfStream":{"mediaId":"_x"}}"#), MediaEvent::EndOfStream);
        assert_eq!(parse_event(r#"{"bufferRange":{"beginTime":4,"remainingTime":4,"percent":40,"endTime":8}}"#), MediaEvent::Other);
        assert_eq!(parse_event(r#"{"subscription":true}"#), MediaEvent::Other);
        assert_eq!(parse_event(r#"{"errorCode":0,"returnValue":true,"errorText":"No Error","mediaId":"_x"}"#), MediaEvent::Other);
        assert_eq!(parse_event("not json"), MediaEvent::Other);
        assert_eq!(
            parse_event(r#"{"error":{"errorCode":104,"mediaId":"_x","errorText":"Failed To Load"}}"#),
            MediaEvent::Error("Failed To Load".into())
        );
        assert_eq!(parse_event(r#"{"paused":true}"#), MediaEvent::Paused);
        assert_eq!(parse_event(r#"{"paused":false}"#), MediaEvent::Other);
        assert_eq!(parse_event(r#"{"playing":true}"#), MediaEvent::Playing);
        assert_eq!(parse_event(r#"{"bufferingStart":{"mediaId":"_x"}}"#), MediaEvent::BufferingStart);
        assert_eq!(parse_event(r#"{"bufferingEnd":{"mediaId":"_x"}}"#), MediaEvent::BufferingEnd);
        let mut st = Status::default();
        apply_event(&mut st, &MediaEvent::BufferingStart);
        assert!(st.buffering);
        apply_event(&mut st, &MediaEvent::BufferingEnd);
        assert!(!st.buffering);
    }

    #[test]
    fn the_load_an_event_is_about() {
        assert_eq!(event_media_id(r#"{"errorCode":0,"returnValue":true,"mediaId":"_a"}"#).as_deref(), Some("_a"));
        assert_eq!(event_media_id(r#"{"error":{"errorCode":104,"mediaId":"_b","errorText":"x"}}"#).as_deref(), Some("_b"));
        assert_eq!(event_media_id(r#"{"currentTime":{"currentTime":4558,"mediaId":"_c"}}"#).as_deref(), Some("_c"));
        assert_eq!(event_media_id(r#"{"subscription":true}"#), None);
        assert_eq!(event_media_id(r#"{"currentTime":1200}"#), None);
        assert_eq!(event_media_id("not json"), None);
    }

    #[test]
    fn source_info_duration() {
        // A title: the program's duration in ms
        assert_eq!(
            parse_event(r#"{"sourceInfo":{"numPrograms":1,"container":"hls","seekable":true,"programInfo":[{"duration":4511000,"numAudioTracks":1}]}}"#),
            MediaEvent::Duration(4_511_000)
        );
        // Live: -1 is not a duration
        assert_eq!(parse_event(r#"{"sourceInfo":{"container":"ts","programInfo":[{"duration":-1}]}}"#), MediaEvent::Duration(0));
        assert_eq!(parse_event(r#"{"sourceInfo":{"duration":90000}}"#), MediaEvent::Duration(90_000));
        assert_eq!(parse_event(r#"{"sourceInfo":{}}"#), MediaEvent::Duration(0));
    }

    #[test]
    fn status_follows_events() {
        let mut st = Status { state: "spiller".into(), ..Default::default() };
        apply_event(&mut st, &MediaEvent::Duration(4_511_000));
        apply_event(&mut st, &MediaEvent::CurrentTime(12_000));
        assert_eq!((st.position_ms, st.duration_ms, st.paused, st.ended), (12_000, 4_511_000, false, false));
        apply_event(&mut st, &MediaEvent::Paused);
        assert!(st.paused);
        assert_eq!(st.state, "pause");
        apply_event(&mut st, &MediaEvent::Playing);
        assert!(!st.paused);
        assert_eq!(st.state, "spiller");
        apply_event(&mut st, &MediaEvent::EndOfStream);
        assert!(st.ended);
        assert_eq!(st.state, "slut");
        // A seek back after the end: the position moves again
        apply_event(&mut st, &MediaEvent::CurrentTime(5_000));
        assert!(!st.ended);
    }

    #[test]
    fn bursts_boil_down() {
        let play = |s: &str| Cmd::PlayVod { url: s.into(), start_pos: 0 };
        // Zapping: the last load only, with what came after it
        assert_eq!(coalesce(vec![Cmd::Seek(1), play("a"), Cmd::Pause, play("b"), Cmd::Seek(5)]), vec![play("b"), Cmd::Seek(5)]);
        // Seek key repeats: the last jump
        assert_eq!(coalesce(vec![Cmd::Seek(10), Cmd::Seek(20), Cmd::Seek(30)]), vec![Cmd::Seek(30)]);
        // Pause and seek are both kept, in order
        assert_eq!(coalesce(vec![Cmd::Pause, Cmd::Seek(10), Cmd::Resume]), vec![Cmd::Pause, Cmd::Seek(10), Cmd::Resume]);
        assert_eq!(coalesce(vec![Cmd::Seek(10), Cmd::Pause, Cmd::Seek(20)]), vec![Cmd::Seek(10), Cmd::Pause, Cmd::Seek(20)]);
        // A stop ends what came before it
        assert_eq!(coalesce(vec![play("a"), Cmd::Stop]), vec![Cmd::Stop]);
        assert_eq!(coalesce(vec![Cmd::Pause, Cmd::Quit, play("a")]), vec![Cmd::Quit]);
        assert_eq!(coalesce(vec![Cmd::Resume]), vec![Cmd::Resume]);
    }

    #[test]
    fn load_payloads() {
        let live: serde_json::Value = serde_json::from_str(&load_payload("https://x/6.m3u8", "app", "_Window_Id_1", true)).unwrap();
        assert_eq!(live["uri"], "https://x/6.m3u8");
        assert_eq!(live["type"], "media");
        let o = &live["payload"]["option"];
        assert_eq!((o["appId"].as_str(), o["windowId"].as_str(), o["mediaTransportType"].as_str()), (Some("app"), Some("_Window_Id_1"), Some("HLS")));
        assert_eq!(o["transmission"]["contentsType"], "LIVE");
        // On demand HLS: no LIVE
        let vod: serde_json::Value = serde_json::from_str(&load_payload("https://x/master_manifest.m3u8?t=1", "app", "w", false)).unwrap();
        assert_eq!(vod["payload"]["option"]["mediaTransportType"], "HLS");
        assert!(vod["payload"]["option"].get("transmission").is_none());
        // A progressive MP4: no transport type
        let mp4: serde_json::Value = serde_json::from_str(&load_payload("https://x/a.mp4", "app", "w", false)).unwrap();
        assert!(mp4["payload"]["option"].get("mediaTransportType").is_none());
        // Quotes in an address stay escaped
        assert!(serde_json::from_str::<serde_json::Value>(&load_payload("https://x/a\"b.mp4", "a", "w", false)).is_ok());
    }

    #[test]
    fn replies() {
        assert!(accepted(r#"{"returnValue":true,"mediaId":"_x"}"#));
        assert!(!accepted(r#"{"returnValue":false,"errorText":"x"}"#));
        assert!(!accepted("garbage"));
    }
}
