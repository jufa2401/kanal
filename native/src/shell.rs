//! What the app shell needs from `misc/` (the web app's main.ts, toast.ts, offline.ts, network.ts, screensaver.ts):
//! the single-slot toast, the key help's content, the network state and the screensaver's answers, which come from
//! the TV's own Luna services on a thread of their own. `app.rs` holds a `Shell` and calls it at a few seams.
//!
//! The Luna calls (`com.palm.connectionmanager/getStatus`, `com.webos.service.tvpower/power/...ScreenSaverRequest`)
//! are the web app's, made through `luna.rs`. They could not be tried on a TV when this was written: every reply and
//! error is logged (`net:` / `screensaver:` / `system:` lines in /tmp/kanal-tv.log) so the first run shows whether
//! the TV lets this app's bus name call them.

use crate::luna::{Events, Luna};
use crate::media::Status;
use crate::misc::keyhelp::{self, HelpContent, HelpPlace};
use crate::misc::keymap::{RemoteKind, ViewKind, help_place};
use crate::misc::netstate::{self, Network};
use crate::misc::screensaver::{self, VideoState};
use crate::misc::toasts::Toast;
use crate::settings::Settings;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Which screen the user is on, for the key help (`helpPlace`): the sections by name; on top of one only pages and
/// grids (tiles) and programme pages (they have a path) are pushed besides the players
pub fn view_kind(current: &str, stack_empty: bool, top_has_path: bool) -> ViewKind {
    if !stack_empty {
        return if top_has_path { ViewKind::Detail } else { ViewKind::Tiles };
    }
    match current {
        // DR's pages: Forside, Kategorier, Børn
        "forside" | "kategorier" | "boern" => ViewKind::Tiles,
        "live" => ViewKind::Live,
        "guide" => ViewKind::Guide,
        "soeg" => ViewKind::Search,
        "indstillinger" => ViewKind::Settings,
        _ => ViewKind::Other,
    }
}

/// `help_place` for the app's state: where GUIDE was pressed
pub fn place(playing: bool, vod_playing: bool, online: bool, menu_focused: bool, current: &str, stack_empty: bool, top_has_path: bool) -> HelpPlace {
    help_place(playing, vod_playing, online, menu_focused, view_kind(current, stack_empty, top_has_path), stack_empty)
}

/// What the media server reports as the web app's `<video>` says it (`watching` in main.ts: playing, not failed or
/// stalled, with a source)
pub fn video_state(s: &Status) -> VideoState {
    let playing = s.state == "spiller";
    VideoState {
        paused: s.state == "pause" || s.paused,
        ended: s.state == "slut" || s.ended,
        failed: s.state == "fejl",
        ready_state: if playing { 4 } else { 0 },
        has_source: !s.state.is_empty() && s.state != "stoppet",
    }
}

fn epoch_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub struct Shell {
    start: Instant,
    pub toast: Toast,
    /// The key help while it is open (GUIDE's panel, over everything)
    pub help: Option<HelpContent>,
    pub settings: Settings,
    pub online: bool,
    /// What the screensaver answer says: a picture runs (set from the media status each turn)
    watching: Arc<AtomicBool>,
    system: System,
}

impl Shell {
    pub fn new(app_id: &str) -> Shell {
        let watching = Arc::new(AtomicBool::new(false));
        Shell {
            start: Instant::now(),
            toast: Toast::new(),
            help: None,
            settings: crate::session::settings(),
            online: true,
            system: System::spawn(app_id, watching.clone()),
            watching,
        }
    }

    /// The clock the misc models run on
    pub fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn show_toast(&mut self, text: &str) {
        let now = self.now_ms();
        self.toast.show(text, now);
    }

    /// The toast's text while it shows
    pub fn toast_text(&self) -> Option<&str> {
        self.toast.text(self.now_ms())
    }

    /// Indstillinger › Farveknapper (default on)
    pub fn colour_keys(&self) -> bool {
        self.settings.colour_keys()
    }

    pub fn remote_kind(&self) -> RemoteKind {
        RemoteKind::resolve(Some(self.settings.remote_kind().as_str()), false)
    }

    /// GUIDE: the panel for where the user is (`openKeyHelp`); `channels`: the names on keys 1-4
    pub fn open_help(&mut self, place: HelpPlace, channels: &[String]) {
        // No microphone on a TV: `can_listen` false
        self.help = Some(keyhelp::compose(place, channels, self.colour_keys(), self.remote_kind(), false));
    }

    /// Every turn: the media status for the screensaver's answer, and the network changes heard
    pub fn poll(&mut self, status: &Status) -> Vec<bool> {
        self.watching.store(screensaver::watching(&video_state(status)), Ordering::Relaxed);
        let mut changes = Vec::new();
        while let Ok(SysEvent::Online(on)) = self.system.rx.try_recv() {
            self.online = on;
            changes.push(on);
        }
        changes
    }
}

// ---- the system thread: network state and the screensaver, both Luna subscriptions

pub enum SysEvent {
    Online(bool),
}

struct System {
    rx: Receiver<SysEvent>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl System {
    fn spawn(app_id: &str, watching: Arc<AtomicBool>) -> System {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (id, flag) = (app_id.to_string(), stop.clone());
        let thread = std::thread::Builder::new().name("system".into()).spawn(move || run(&id, &tx, &watching, &flag)).ok();
        System { rx, stop, thread }
    }
}

impl Drop for System {
    /// The TV keeps a screensaver registration after its app has gone: the thread cancels it before the app ends
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn take(events: &Events) -> Vec<String> {
    std::mem::take(&mut *events.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The registration's answer for one screensaver request, as the JSON the TV is told (None: not a request)
pub fn screensaver_answer(reply: &str, client: &str, watching: bool) -> Option<String> {
    screensaver::answer(reply, client, || watching).map(|v| v.to_string())
}

fn run(app_id: &str, tx: &Sender<SysEvent>, watching: &AtomicBool, stop: &AtomicBool) {
    // The media client's name pattern is the one the app's role file is known to let register
    let name = format!("com.webos.media.client.kanal.system.{}", std::process::id());
    let luna = match Luna::new(Some(&name)).or_else(|e| {
        crate::log(&format!("system: Luna as {name}: {e}; trying anonymously"));
        Luna::new(None)
    }) {
        Ok(l) => l,
        Err(e) => {
            // Not on a TV: online, and no screensaver to answer
            crate::log(&format!("system: no Luna ({e}): network assumed up, screensaver left to the TV"));
            return;
        }
    };
    let (net_events, saver_events): (Events, Events) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let net_token = luna.subscribe(netstate::URI, r#"{"subscribe":true}"#, net_events.clone());
    if let Err(e) = &net_token {
        crate::log(&format!("net: subscribe: {e}"));
    }
    let client = screensaver::client_name(app_id, epoch_ms());
    let saver_token = luna.subscribe(screensaver::REGISTER_URI, &screensaver::register_params(&client).to_string(), saver_events.clone());
    match &saver_token {
        Ok(_) => crate::log(&format!("screensaver: registered as {client}")),
        Err(e) => crate::log(&format!("screensaver: register: {e}")),
    }
    let mut net = Network::new();
    let tell = |change: Option<bool>| {
        if let Some(on) = change {
            let _ = tx.send(SysEvent::Online(on));
            crate::jobs::wake();
        }
    };
    let begun = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        luna.pump();
        let now = begun.elapsed().as_millis() as u64;
        for msg in take(&net_events) {
            tell(net.told(&msg, now));
        }
        if net.poll(now) {
            // While offline the manager is asked again every 2 s: its subscription can stay silent once the check passes
            let reply = luna.call(netstate::URI, "{}", Duration::from_secs(2));
            if let Err(e) = &reply {
                crate::log(&format!("net: asked: {e}"));
            }
            tell(net.answered(reply.ok().as_deref(), now));
        }
        for line in net.take_note() {
            crate::log(&format!("net: {line}"));
        }
        for msg in take(&saver_events) {
            crate::log(&format!("screensaver: {msg}"));
            if let Some(payload) = screensaver_answer(&msg, &client, watching.load(Ordering::Relaxed)) {
                let reply = luna.call(screensaver::RESPOND_URI, &payload, Duration::from_secs(2));
                crate::log(&format!("screensaver: {payload} -> {}", reply.unwrap_or_else(|e| e)));
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    for token in [net_token, saver_token].into_iter().flatten() {
        luna.cancel(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: &str) -> Status {
        Status { state: state.into(), ..Default::default() }
    }

    #[test]
    fn a_picture_runs_only_while_playing() {
        let w = |s: &str| screensaver::watching(&video_state(&status(s)));
        assert!(w("spiller"));
        for s in ["pause", "slut", "fejl", "stoppet", "indlæser", "starter", ""] {
            assert!(!w(s), "{s}");
        }
        // The media server's own flags count too
        let paused = Status { state: "spiller".into(), paused: true, ..Default::default() };
        assert!(!screensaver::watching(&video_state(&paused)));
        let ended = Status { state: "spiller".into(), ended: true, ..Default::default() };
        assert!(!screensaver::watching(&video_state(&ended)));
    }

    #[test]
    fn the_tv_is_told_no_while_a_picture_runs() {
        let reply = r#"{"returnValue":true,"timestamp":"12345","clientName":"x"}"#;
        let on = screensaver_answer(reply, "dk.kanal.tv.abc", true).unwrap();
        let v: serde_json::Value = serde_json::from_str(&on).unwrap();
        assert_eq!(v["ack"], false);
        assert_eq!(v["timestamp"], "12345");
        assert_eq!(v["clientName"], "dk.kanal.tv.abc");
        let off: serde_json::Value = serde_json::from_str(&screensaver_answer(reply, "c", false).unwrap()).unwrap();
        assert_eq!(off["ack"], true);
        // The subscription's own confirmation is no request
        assert!(screensaver_answer(r#"{"returnValue":true,"subscribed":true}"#, "c", false).is_none());
        assert!(screensaver_answer("not json", "c", false).is_none());
    }

    #[test]
    fn the_help_knows_where_the_user_is() {
        assert_eq!(view_kind("forside", true, false), ViewKind::Tiles);
        assert_eq!(view_kind("kategorier", true, false), ViewKind::Tiles);
        assert_eq!(view_kind("boern", true, false), ViewKind::Tiles);
        assert_eq!(view_kind("soeg", true, false), ViewKind::Search);
        assert_eq!(view_kind("indstillinger", true, false), ViewKind::Settings);
        assert_eq!(view_kind("guide", true, false), ViewKind::Guide);
        assert_eq!(view_kind("forside", false, true), ViewKind::Detail);
        assert_eq!(view_kind("soeg", false, false), ViewKind::Tiles);
        assert_eq!(place(false, false, true, false, "forside", true, false), HelpPlace::Section);
        assert_eq!(place(false, false, true, false, "forside", false, false), HelpPlace::Tiles);
        assert_eq!(place(false, false, true, true, "soeg", true, false), HelpPlace::Menu);
        assert_eq!(place(false, false, true, false, "soeg", true, false), HelpPlace::Search);
        assert_eq!(place(true, false, true, false, "live", true, false), HelpPlace::LivePlayer);
        assert_eq!(place(false, true, true, false, "forside", false, false), HelpPlace::VodPlayer);
        assert_eq!(place(false, false, false, false, "forside", true, false), HelpPlace::Offline);
    }

    #[test]
    fn the_toast_is_one_slot_for_three_and_a_half_seconds() {
        let mut shell_toast = Toast::new();
        shell_toast.show("Første", 1000);
        shell_toast.show("Anden", 2000);
        assert_eq!(shell_toast.text(2000), Some("Anden"));
        assert_eq!(shell_toast.text(5499), Some("Anden"));
        assert_eq!(shell_toast.text(5500), None);
    }
}
