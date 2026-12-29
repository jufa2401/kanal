//! What can be done with a programme or an event, as data the UI performs (`main.ts`: `programmeActions`,
//! `moreAbout`, `pickProgramme`, `openEvent`, `programmeItem`, `startOver`, `toastAirs`, `openItem` for channels).
//! Nothing here plays or shows anything: each function returns what the UI should do.

use crate::api::schedules::{Channel, Programme, logo_url, path_number, time_range};
use crate::danish_time::danish_when;
use crate::live::state::{EVENT_EARLY_MS, programme_when};
use serde_json::Value;

/// DR's placeholder for a programme without a text (`NO_TEXT` in ui/actions.ts)
pub const NO_TEXT: &str = "DR har ingen beskrivelse af programmet.";

/// A programme from DR's guide as an on-demand item (`programmeItem`): what the VOD player and detail views take
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgrammeItem {
    /// The on-demand item id (`Programme::item_id`)
    pub id: String,
    /// Always "episode"
    pub kind: &'static str,
    pub title: String,
    /// "DR1 · 21:55 – 22:40"
    pub subtitle: String,
    /// The programme's page ("/episode/…")
    pub path: String,
    pub description: String,
    /// The length the guide says, seconds (a programme still on air has no length of its own yet)
    pub duration_s: i64,
    /// The `tile` picture URL (poster and wallpaper are empty)
    pub image: String,
}

pub fn programme_item(p: &Programme, channel: &Channel) -> ProgrammeItem {
    ProgrammeItem {
        id: p.item_id.clone(),
        kind: "episode",
        title: p.title.clone(),
        subtitle: format!("{} · {}", channel.title, time_range(p)),
        path: p.path.clone(),
        description: p.description.clone(),
        // Math.round((end - start) / 1000)
        duration_s: (p.end - p.start + 500).div_euclid(1000),
        image: p.image.clone(),
    }
}

/// "Se fra start" on a live channel: the programme as an on-demand item, played from its beginning. DR serves a
/// programme still on air from the channel's live archive: the on-demand player resolves it from `item.id` like any
/// title (`/account/items/{id}/videos`: the version's TS-HLS stream, which grows while it airs), picks the variant
/// for the wished quality and always starts at `from_s` (a growing playlist may begin at its end). It needs a login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOver {
    pub item: ProgrammeItem,
    /// The start position, always 0
    pub from_s: i64,
    /// The channel's logo for the player's info bar (44 layout units)
    pub logo_url: String,
    /// Back from the player, the Live screen is on this channel
    pub channel_id: String,
}

/// None when DR gives no on-demand item for the programme (nothing to start over)
pub fn start_over(p: &Programme, channel: &Channel) -> Option<StartOver> {
    if p.item_id.is_empty() {
        return None;
    }
    Some(StartOver {
        item: programme_item(p, channel),
        from_s: 0,
        logo_url: logo_url(channel, 44),
        channel_id: channel.id.clone(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgrammeAction {
    /// Play the channel full screen (index in the channel list)
    WatchLive(usize),
    /// Play a programme that is over on demand (needs a login)
    PlayOnDemand(ProgrammeItem),
    /// Play the running programme from its beginning (needs a login; the UI hides the app first)
    StartOver(StartOver),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub label: String,
    pub action: ProgrammeAction,
}

/// What can be done with a programme from the Live screen, by its times: over, play it on demand; coming, the
/// channel now; on now, watch it (or from its start). `index` is the channel's index in the channel list.
pub fn programme_actions(index: usize, p: &Programme, channel: &Channel, now_ms: i64) -> Vec<Button> {
    if p.end <= now_ms {
        return if p.item_id.is_empty() {
            vec![]
        } else {
            vec![Button { label: "Afspil".into(), action: ProgrammeAction::PlayOnDemand(programme_item(p, channel)) }]
        };
    }
    if p.start > now_ms {
        return vec![Button { label: format!("Se {} nu", channel.title), action: ProgrammeAction::WatchLive(index) }];
    }
    let mut actions = vec![Button { label: "Se live".into(), action: ProgrammeAction::WatchLive(index) }];
    if let Some(s) = start_over(p, channel) {
        actions.push(Button { label: "Se fra start".into(), action: ProgrammeAction::StartOver(s) });
    }
    actions
}

/// "… sendes torsdag 29. okt. kl. 20:45 på DR2." (`toastAirs`); no channel: no "på …"
pub fn toast_airs(title: &str, start_ms: i64, channel: Option<&Channel>, now_ms: i64) -> String {
    let on = channel.map(|c| format!(" på {}", c.title)).unwrap_or_default();
    format!("\"{title}\" sendes {}{on}.", danish_when(start_ms, now_ms))
}

/// What OK on a programme does (the Live screen's shelf, the Tv-guide)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Toast(String),
    Do(ProgrammeAction),
}

/// A coming programme says when, the others do their first action (or say they cannot)
pub fn pick_programme(index: usize, p: &Programme, channel: &Channel, now_ms: i64) -> Pick {
    if p.start > now_ms {
        return Pick::Toast(toast_airs(&p.title, p.start, Some(channel), now_ms));
    }
    match programme_actions(index, p, channel, now_ms).into_iter().next() {
        Some(b) => Pick::Do(b.action),
        None => Pick::Toast(format!("\"{}\" kan ikke ses igen.", p.title)),
    }
}

/// "MERE" on the Live screen (or the blue key): a programme's whole text and its actions, for the info panel
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoreAbout {
    /// The channel's logo at 36 layout units
    pub logo_url: String,
    /// "DR2  ·  i dag kl. 20:45 – 21:30  ·  45 min  ·  om 12 min"
    pub meta: String,
    pub title: String,
    /// The description, or [`NO_TEXT`]
    pub text: String,
    pub buttons: Vec<Button>,
}

pub fn more_about(index: usize, p: &Programme, channel: &Channel, now_ms: i64) -> MoreAbout {
    let mut meta = format!("{}  ·  {}", channel.title, programme_when(p, now_ms));
    // Math.ceil of minutes until it starts, shown between 1 and 119
    let wait = (p.start - now_ms + 60_000 - 1).div_euclid(60_000);
    if wait > 0 && wait < 120 {
        meta.push_str(&format!("  ·  om {wait} min"));
    }
    MoreAbout {
        logo_url: logo_url(channel, 36),
        meta,
        title: p.title.clone(),
        text: if p.description.is_empty() { NO_TEXT.to_string() } else { p.description.clone() },
        buttons: programme_actions(index, p, channel, now_ms),
    }
}

/// DR's live sport and events ("Se livesport"): when, on which channel, and the recording after
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveEvent {
    pub start: i64,
    pub end: i64,
    /// `customFields.ChannelId`: the channel's UUID on the new backend (a number on the old one), else the number of
    /// `ChannelItemPath`; either finds the channel (`schedules::channel_index`)
    pub channel_id: String,
    /// The recording's old numeric id once it is over, from a `vodItemWatchPath` ending in `_<digits>` ('' = none)
    pub vod_id: String,
    /// The recording's watch path as DR gives it ('' = none): what finds it on the new backend, whose ids are UUIDs
    pub vod_path: String,
}

impl LiveEvent {
    /// From a raw DR item of type "event" (what `toItem` in catalog.ts reads); None for anything else
    pub fn from_raw(raw: &Value) -> Option<LiveEvent> {
        use crate::danish_time::parse_iso;
        if raw.get("type")?.as_str()? != "event" {
            return None;
        }
        let start = parse_iso(raw.get("eventStartDate")?.as_str()?)?;
        let end = parse_iso(raw.get("eventEndDate")?.as_str()?)?;
        let cf = raw.get("customFields");
        let channel_id = match cf.and_then(|c| c.get("ChannelId")) {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => path_number(cf.and_then(|c| c.get("ChannelItemPath")).and_then(Value::as_str).unwrap_or("")),
        };
        // The recording's page path, as catalogue and search give it (the number at its end is the old backend's id)
        let vod_path = crate::api::catalog::recording_path(raw);
        Some(LiveEvent { start, end, channel_id, vod_id: vod_path.clone(), vod_path })
    }
}

/// What opening an event item does
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventAction {
    /// On now or about to start: its channel, full screen
    WatchLive(usize),
    /// Over, and DR has the recording: play it (a programme item with this id or watch path, the event's title,
    /// description and pictures)
    PlayRecording { vod_id: String, vod_path: String },
    Toast(String),
}

/// DR's live sport and events: on now (or 15 minutes before), its channel; over, the recording; later, when and where
pub fn open_event(title: &str, e: &LiveEvent, channels: &[Channel], now_ms: i64) -> EventAction {
    let index = crate::api::schedules::channel_index(channels, &e.channel_id);
    if now_ms >= e.start - EVENT_EARLY_MS && now_ms < e.end {
        return match index {
            Some(i) => EventAction::WatchLive(i),
            None => EventAction::Toast(format!("\"{title}\" sendes nu, men kanalen findes ikke i listen over live-kanaler.")),
        };
    }
    if now_ms >= e.end && !(e.vod_id.is_empty() && e.vod_path.is_empty()) {
        return EventAction::PlayRecording { vod_id: e.vod_id.clone(), vod_path: e.vod_path.clone() };
    }
    if now_ms >= e.end {
        return EventAction::Toast(format!("\"{title}\" er slut, og DR har ikke lagt den ud endnu."));
    }
    EventAction::Toast(toast_airs(title, e.start, index.map(|i| &channels[i]), now_ms))
}

/// What opening a catalogue item that is an event does (None: it is none)
pub fn open_event_item(item: &crate::api::catalog::Item, channels: &[Channel], now_ms: i64) -> Option<EventAction> {
    let e = item.event.as_ref()?;
    // (What search makes of a time it cannot read)
    if e.start == i64::MAX {
        return Some(EventAction::Toast(format!("DR siger ikke, hvornår \"{}\" sendes.", item.title)));
    }
    // (The catalogue's `vod_id` is the recording's page path)
    let event = LiveEvent { start: e.start, end: e.end, channel_id: e.channel_id.clone(), vod_id: String::new(), vod_path: e.vod_id.clone() };
    Some(open_event(&item.title, &event, channels, now_ms))
}

/// A channel tile (item type "channel", or a path under "/kanal/"): the channel's index in the live list, else the
/// text to toast. The channel is the number the path ends in, else the item id (a UUID, or an old numeric id).
pub fn open_channel_item(path: &str, item_id: &str, channels: &[Channel]) -> Result<usize, String> {
    crate::api::schedules::channel_index(channels, &crate::api::schedules::channel_ref(path, item_id))
        .ok_or_else(|| "Kanalen findes ikke i listen over live-kanaler.".to_string())
}

/// Whether an item opens a channel (`item.type === 'channel' || item.path.indexOf('/kanal/') === 0`)
pub fn is_channel_item(kind: &str, path: &str) -> bool {
    kind == "channel" || path.starts_with("/kanal/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::tests::{DR1_ID, iso, sample_channels, sample_schedules};
    use serde_json::json;

    fn dr1() -> Channel {
        sample_channels().remove(0)
    }

    fn prog(start: &str, end: &str, item: &str) -> Programme {
        Programme {
            id: "p".into(),
            start: iso(start),
            end: iso(end),
            start_clock: "20:45".into(),
            end_clock: "21:30".into(),
            title: "Titel".into(),
            description: "Tekst".into(),
            item_id: item.into(),
            path: "/episode/t_1".into(),
            image: "https://x/i.jpg".into(),
            ..Default::default()
        }
    }

    #[test]
    fn programme_item_like_the_ts() {
        let p = prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", "55");
        let item = programme_item(&p, &dr1());
        assert_eq!(item.id, "55");
        assert_eq!(item.kind, "episode");
        assert_eq!(item.subtitle, "DR1 · 20:45 – 21:30");
        assert_eq!(item.duration_s, 2700);
        assert_eq!(item.path, "/episode/t_1");
        assert_eq!(item.image, "https://x/i.jpg");
        // Rounds to whole seconds: 1500 ms rounds to 2 s
        let mut q = p;
        q.end = q.start + 1500;
        assert_eq!(programme_item(&q, &dr1()).duration_s, 2);
        q.end = q.start + 1499;
        assert_eq!(programme_item(&q, &dr1()).duration_s, 1);
    }

    #[test]
    fn start_over_needs_an_item_and_starts_at_zero() {
        let p = prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", "55");
        let s = start_over(&p, &dr1()).unwrap();
        assert_eq!(s.from_s, 0);
        assert_eq!(s.item.id, "55");
        assert_eq!(s.channel_id, DR1_ID);
        assert!(s.logo_url.contains("Width=66&") || s.logo_url.contains("Width=66"), "{}", s.logo_url);
        assert!(start_over(&prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", ""), &dr1()).is_none());
    }

    #[test]
    fn actions_by_time() {
        let c = dr1();
        let now = iso("2026-12-03T20:00:00Z");
        // On now with an item: live, from start
        let on = prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", "55");
        let a = programme_actions(0, &on, &c, now);
        assert_eq!(a.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Se live", "Se fra start"]);
        assert_eq!(a[0].action, ProgrammeAction::WatchLive(0));
        assert!(matches!(a[1].action, ProgrammeAction::StartOver(_)));
        // On now, no item: only live
        let on_no = prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", "");
        assert_eq!(programme_actions(2, &on_no, &c, now).len(), 1);
        // Over: play, if DR has it
        let over = prog("2026-12-03T18:00:00Z", "2026-12-03T19:00:00Z", "55");
        let a = programme_actions(0, &over, &c, now);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].label, "Afspil");
        assert!(programme_actions(0, &prog("2026-12-03T18:00:00Z", "2026-12-03T19:00:00Z", ""), &c, now).is_empty());
        // Exactly ended counts as over; exactly started counts as on
        assert_eq!(programme_actions(0, &prog("2026-12-03T19:00:00Z", "2026-12-03T20:00:00Z", "55"), &c, now)[0].label, "Afspil");
        assert_eq!(programme_actions(0, &prog("2026-12-03T20:00:00Z", "2026-12-03T21:00:00Z", "55"), &c, now)[0].label, "Se live");
        // Coming: the channel now
        let later = prog("2026-12-03T21:00:00Z", "2026-12-03T22:00:00Z", "55");
        let a = programme_actions(1, &later, &c, now);
        assert_eq!(a[0].label, "Se DR1 nu");
        assert_eq!(a[0].action, ProgrammeAction::WatchLive(1));
    }

    #[test]
    fn pick_toasts_or_acts() {
        let c = dr1();
        let now = iso("2026-12-03T20:00:00Z");
        let coming = prog("2026-12-04T19:45:00Z", "2026-12-04T20:30:00Z", "55");
        assert_eq!(pick_programme(0, &coming, &c, now), Pick::Toast("\"Titel\" sendes i morgen kl. 20:45 på DR1.".into()));
        let on = prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", "55");
        assert_eq!(pick_programme(0, &on, &c, now), Pick::Do(ProgrammeAction::WatchLive(0)));
        let over_no = prog("2026-12-03T17:45:00Z", "2026-12-03T18:30:00Z", "");
        assert_eq!(pick_programme(0, &over_no, &c, now), Pick::Toast("\"Titel\" kan ikke ses igen.".into()));
        assert!(matches!(
            pick_programme(0, &prog("2026-12-03T17:45:00Z", "2026-12-03T18:30:00Z", "9"), &c, now),
            Pick::Do(ProgrammeAction::PlayOnDemand(_))
        ));
    }

    #[test]
    fn toast_airs_text() {
        let now = iso("2026-10-28T10:00:00Z");
        let dr2 = sample_channels().remove(1);
        assert_eq!(
            toast_airs("Matchen", iso("2026-10-29T19:45:00Z"), Some(&dr2), now),
            "\"Matchen\" sendes i morgen kl. 20:45 på DR2."
        );
        assert_eq!(toast_airs("Matchen", iso("2026-10-30T19:45:00Z"), None, now), "\"Matchen\" sendes fredag 30. okt. kl. 20:45.");
    }

    #[test]
    fn more_about_meta_and_wait() {
        let c = dr1();
        let now = iso("2026-12-03T19:00:00Z"); // 20:00 in Denmark
        let p = prog("2026-12-03T19:45:00Z", "2026-12-03T20:30:00Z", "55");
        let m = more_about(0, &p, &c, now);
        assert_eq!(m.meta, "DR1  ·  i dag kl. 20:45 – 21:30  ·  45 min  ·  om 45 min");
        assert_eq!(m.title, "Titel");
        assert_eq!(m.text, "Tekst");
        assert_eq!(m.buttons[0].label, "Se DR1 nu");
        // Seconds count up: 44 min 30 s is "om 45 min"
        let m = more_about(0, &p, &c, p.start - 44 * 60_000 - 30_000);
        assert!(m.meta.ends_with("om 45 min"), "{}", m.meta);
        // 2 hours or more: no wait; on now: no wait
        assert!(!more_about(0, &p, &c, p.start - 120 * 60_000).meta.contains("om "));
        assert!(more_about(0, &p, &c, p.start - 119 * 60_000).meta.ends_with("om 119 min"));
        let m = more_about(0, &p, &c, p.start + 60_000);
        assert_eq!(m.meta, "DR1  ·  20:45 – 21:30  ·  45 min");
        // No description
        let mut q = p;
        q.description.clear();
        assert_eq!(more_about(0, &q, &c, now).text, NO_TEXT);
    }

    fn event(start: &str, end: &str, vod: &str, channel: &str) -> LiveEvent {
        LiveEvent { start: iso(start), end: iso(end), channel_id: channel.into(), vod_id: vod.into(), vod_path: String::new() }
    }

    #[test]
    fn open_event_by_time() {
        let channels = sample_channels();
        let e = event("2026-12-03T18:00:00Z", "2026-12-03T20:00:00Z", "777", "20876");
        let at = |t: &str| open_event("Testkamp", &e, &channels, iso(t));
        assert_eq!(at("2026-12-03T10:00:00Z"), EventAction::Toast("\"Testkamp\" sendes i dag kl. 19:00 på DR2.".into()));
        // 15 minutes before: the channel
        assert_eq!(at("2026-12-03T17:45:00Z"), EventAction::WatchLive(1));
        assert!(matches!(at("2026-12-03T17:44:59Z"), EventAction::Toast(_)));
        assert_eq!(at("2026-12-03T19:59:59Z"), EventAction::WatchLive(1));
        // Over with a recording
        assert_eq!(at("2026-12-03T20:00:00Z"), EventAction::PlayRecording { vod_id: "777".into(), vod_path: String::new() });
        // A recording known only by its watch path (no old number): played by the path
        let by_path = LiveEvent { vod_id: String::new(), vod_path: "/se/testkamp-x1a2b".into(), ..e.clone() };
        assert_eq!(
            open_event("Testkamp", &by_path, &channels, iso("2026-12-03T20:00:00Z")),
            EventAction::PlayRecording { vod_id: String::new(), vod_path: "/se/testkamp-x1a2b".into() }
        );
        // Its channel by the new backend's UUID, as event items carry it now
        let by_uuid = LiveEvent { channel_id: crate::api::schedules::tests::DR2_ID.into(), ..e.clone() };
        assert_eq!(open_event("Testkamp", &by_uuid, &channels, iso("2026-12-03T19:00:00Z")), EventAction::WatchLive(1));
        // Over without
        let no_vod = event("2026-12-03T18:00:00Z", "2026-12-03T20:00:00Z", "", "20876");
        assert_eq!(
            open_event("Testkamp", &no_vod, &channels, iso("2026-12-03T21:00:00Z")),
            EventAction::Toast("\"Testkamp\" er slut, og DR har ikke lagt den ud endnu.".into())
        );
        // On, but its channel is not in the list
        let lost = event("2026-12-03T18:00:00Z", "2026-12-03T20:00:00Z", "", "999");
        assert_eq!(
            open_event("Testkamp", &lost, &channels, iso("2026-12-03T19:00:00Z")),
            EventAction::Toast("\"Testkamp\" sendes nu, men kanalen findes ikke i listen over live-kanaler.".into())
        );
        // Coming, channel unknown: no "på …"
        match open_event("Testkamp", &lost, &channels, iso("2026-12-03T10:00:00Z")) {
            EventAction::Toast(t) => assert!(!t.contains(" på "), "{t}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_catalogue_event_opens_by_its_times() {
        use crate::api::catalog::{self, Item};
        let channels = sample_channels();
        let event = catalog::LiveEvent { start: iso("2026-12-03T18:00:00Z"), end: iso("2026-12-03T20:00:00Z"), channel_id: "20876".into(), vod_id: "/se/testkamp_123456".into() };
        let item = Item { kind: "event".into(), title: "Testkamp".into(), event: Some(event), ..Default::default() };
        let at = |t: &str| open_event_item(&item, &channels, iso(t));
        // Coming: when and where
        assert_eq!(at("2026-12-03T10:00:00Z"), Some(EventAction::Toast("\"Testkamp\" sendes i dag kl. 19:00 på DR2.".into())));
        assert_eq!(at("2026-12-03T17:50:00Z"), Some(EventAction::WatchLive(1)));
        assert_eq!(at("2026-12-03T21:00:00Z"), Some(EventAction::PlayRecording { vod_id: String::new(), vod_path: "/se/testkamp_123456".into() }));
        assert_eq!(open_event_item(&Item::default(), &channels, 0), None);
        // A search result whose time could not be read (`i64::MAX`): no made-up date
        let unread = catalog::LiveEvent { start: i64::MAX, end: i64::MAX, channel_id: "20876".into(), vod_id: String::new() };
        let item = Item { event: Some(unread), ..item };
        assert_eq!(open_event_item(&item, &channels, iso("2026-12-03T10:00:00Z")), Some(EventAction::Toast("DR siger ikke, hvornår \"Testkamp\" sendes.".into())));
    }

    #[test]
    fn event_from_raw_item() {
        let raw = json!({
            "type": "event", "eventStartDate": "2026-12-03T18:00:00Z", "eventEndDate": "2026-12-03T20:00:00Z",
            "customFields": {"ChannelId": 192100}, "vodItemWatchPath": "/se/testkamp_123456"
        });
        let e = LiveEvent::from_raw(&raw).unwrap();
        // The recording is its page path (the number at its end is the old backend's id, unknown to the new one)
        assert_eq!(e, LiveEvent { vod_path: "/se/testkamp_123456".into(), ..event("2026-12-03T18:00:00Z", "2026-12-03T20:00:00Z", "/se/testkamp_123456", "192100") });
        let mut raw2 = raw;
        raw2["customFields"]["VodItemPath"] = json!("/se/testkamp-genudsendelse_123457");
        let e2 = LiveEvent::from_raw(&raw2).unwrap();
        assert_eq!((e2.vod_id.as_str(), e2.vod_path.as_str()), ("/se/testkamp-genudsendelse_123457", "/se/testkamp-genudsendelse_123457"));
        raw2["customFields"] = json!({"ChannelId": 192100});
        raw2.as_object_mut().unwrap().remove("vodItemWatchPath");
        raw2["customFields"] = json!({"ChannelId": "20875"});
        let e = LiveEvent::from_raw(&raw2).unwrap();
        assert_eq!((e.vod_id.as_str(), e.channel_id.as_str()), ("", "20875"));
        // The new backend's shape (seen 2026-12-14): ChannelId is the channel's UUID, with its page path beside it
        let new = json!({
            "type": "event", "eventStartDate": "2026-12-15T16:15:00+00:00", "eventEndDate": "2026-12-15T17:15:00+00:00",
            "customFields": {"ChannelId": "1d3b66b5-c688-4127-99d7-ab648bff6c85", "ChannelItemPath": "/kanal/dr2_20876"}
        });
        let e = LiveEvent::from_raw(&new).unwrap();
        assert_eq!((e.channel_id.as_str(), e.vod_id.as_str(), e.vod_path.as_str()), ("1d3b66b5-c688-4127-99d7-ab648bff6c85", "", ""));
        // Without ChannelId: the number of ChannelItemPath
        let mut no_id = new;
        no_id["customFields"] = json!({"ChannelItemPath": "/kanal/dr2_20876"});
        assert_eq!(LiveEvent::from_raw(&no_id).unwrap().channel_id, "20876");
        assert!(LiveEvent::from_raw(&json!({"type": "episode"})).is_none());
        assert!(LiveEvent::from_raw(&json!({"type": "event", "eventStartDate": "2026-12-03T18:00:00Z"})).is_none());
    }

    #[test]
    fn channel_items() {
        let channels = sample_channels();
        assert_eq!(open_channel_item("/kanal/dr2_20876", "x", &channels), Ok(1));
        assert_eq!(open_channel_item("", "20875", &channels), Ok(0));
        assert_eq!(open_channel_item("", DR1_ID, &channels), Ok(0), "the new backend's id");
        assert_eq!(open_channel_item("/kanal/drtv-ekstra_192100", "", &channels), Ok(2));
        assert_eq!(open_channel_item("/kanal/dr3_99", "20875", &channels).unwrap_err(), "Kanalen findes ikke i listen over live-kanaler.");
        assert!(open_channel_item("/kanal/none", "", &channels).is_err());
        assert!(is_channel_item("channel", ""));
        assert!(is_channel_item("link", "/kanal/dr1_1"));
        assert!(!is_channel_item("episode", "/episode/x/kanal/"));
    }

    #[test]
    fn actions_on_real_schedule_shapes() {
        // From the fixture: DR1's "Husdrømme" 09:10-10:10Z with item 637628
        let s = sample_schedules();
        let c = dr1();
        let a = programme_actions(0, &s[DR1_ID][0], &c, iso("2026-12-03T09:30:00Z"));
        match &a[1].action {
            ProgrammeAction::StartOver(s) => {
                assert_eq!(s.item.id, "637628");
                assert_eq!(s.item.duration_s, 3600);
                assert_eq!(s.item.subtitle, "DR1 · 10:10 – 11:10");
            }
            other => panic!("{other:?}"),
        }
    }
}
