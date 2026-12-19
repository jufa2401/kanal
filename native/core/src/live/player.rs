//! The live player's decisions without a video element (`live-player.ts`, with the subtitle/access choices it
//! shares from `choices.ts`): which of a channel's streams plays, the fallback ladder when a stream fails, zapping,
//! what the info bar says, the menu's entries and what each key does. The player itself (media server, `media.rs`)
//! only gets told which URL to load.

use crate::api::schedules::{Channel, Programme, logo_url, next_line, now_and_next, time_range};
use crate::danish_time::progress;
use crate::live::Key;
use crate::live::state::LiveState;

/// The picture stood still this long while it should play: loaded again (again within a minute: the next stream)
pub const STALL_S: u32 = 4;
/// A picture standing still again this soon after the last time is "again"
pub const STILL_AGAIN_MS: i64 = 60 * 1000;

/// Which of the channel's streams plays: plain (foreign languages subtitled in the picture), Danish subtitles for
/// everything, or DR1syn's (the subtitles read aloud and synstolkning)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Standard,
    Subtitles,
    Syn,
}

/// foreign: only where another language than Danish is spoken; all: Danish for everything
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subtitles {
    Off,
    Foreign,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Off,
    Spoken,
    Described,
    Signed,
    Syn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Latest {
    Subtitles,
    Access,
}

/// The user's saved wishes (`choices.ts`; the settings/VOD phase owns persistence and may replace this type)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wishes {
    pub subtitles: Subtitles,
    pub access: Access,
    /// Which of the two was chosen last: it wins where live cannot do both (one stream at a time)
    pub latest: Latest,
    /// The highest picture height to play: 1080 for "auto"
    pub quality_height: u32,
}

impl Default for Wishes {
    fn default() -> Wishes {
        Wishes { subtitles: Subtitles::Foreign, access: Access::Off, latest: Latest::Access, quality_height: 1080 }
    }
}

pub fn subtitle_label(s: Subtitles) -> &'static str {
    match s {
        Subtitles::Off => "Fra",
        Subtitles::Foreign => "Kun fremmedsprog",
        Subtitles::All => "Alle (dansk)",
    }
}

pub fn access_label(a: Access) -> &'static str {
    match a {
        Access::Off => "Fra",
        Access::Spoken => "Oplæste undertekster",
        Access::Described => "Synstolkning",
        Access::Signed => "Tegnsprogstolkning",
        Access::Syn => "Oplæste undertekster og synstolkning",
    }
}

/// What plays instead when a wish is not there, best first. Live has no "off" for subtitles.
fn subtitle_next(wish: Subtitles) -> &'static [Subtitles] {
    match wish {
        Subtitles::Off => &[Subtitles::Off, Subtitles::Foreign],
        Subtitles::Foreign => &[Subtitles::Foreign, Subtitles::Off],
        Subtitles::All => &[Subtitles::All, Subtitles::Foreign, Subtitles::Off],
    }
}

fn access_next(wish: Access) -> &'static [Access] {
    match wish {
        Access::Off => &[Access::Off],
        Access::Spoken => &[Access::Spoken, Access::Syn],
        Access::Described => &[Access::Described, Access::Syn],
        Access::Signed => &[Access::Signed],
        Access::Syn => &[Access::Syn, Access::Described, Access::Spoken],
    }
}

/// The subtitles to show among the options (never empty)
pub fn subtitles_for(wish: Subtitles, options: &[Subtitles]) -> Subtitles {
    subtitle_next(wish).iter().copied().find(|o| options.contains(o)).unwrap_or(options[0])
}

/// The access service to play among the options ('off' when none fits)
pub fn access_for(wish: Access, options: &[Access]) -> Access {
    access_next(wish).iter().copied().find(|o| options.contains(o)).unwrap_or(Access::Off)
}

/// The plain stream has foreign languages subtitled in the picture; DR's subtitle stream Danish for everything
pub fn live_subtitles(c: &Channel) -> Vec<Subtitles> {
    if c.hls_subtitles.is_empty() { vec![Subtitles::Foreign] } else { vec![Subtitles::Foreign, Subtitles::All] }
}

pub fn live_access(c: &Channel) -> Vec<Access> {
    if c.hls_syn.is_empty() { vec![Access::Off] } else { vec![Access::Off, Access::Syn] }
}

/// The channel's stream for the user's wishes. Danish subtitles and DR1syn's are two streams: when both are wished,
/// the one chosen last plays.
pub fn variant_for(c: &Channel, wishes: &Wishes) -> Variant {
    let syn = access_for(wishes.access, &live_access(c)) == Access::Syn;
    let all = subtitles_for(wishes.subtitles, &live_subtitles(c)) == Subtitles::All;
    match (syn, all) {
        (true, true) => if wishes.latest == Latest::Subtitles { Variant::Subtitles } else { Variant::Syn },
        (true, false) => Variant::Syn,
        (false, true) => Variant::Subtitles,
        (false, false) => Variant::Standard,
    }
}

/// What to load for a tuned channel
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamSource {
    /// DR's own stream for the variant (adaptive): load as is
    Direct(String),
    /// The channel's master playlist: pick the best variant up to `max_height` (as `bestStream`; `media.rs`
    /// `Cmd::Play { master, max_height }` does that), the master itself when it has none to pick
    Master { url: String, max_height: u32 },
}

impl StreamSource {
    pub fn url(&self) -> &str {
        match self {
            StreamSource::Direct(u) | StreamSource::Master { url: u, .. } => u,
        }
    }
}

/// Where tuning starts: the variant's own stream if it has one, else the best variant of the master
pub fn stream_for(c: &Channel, variant: Variant, max_height: u32) -> StreamSource {
    let special = match variant {
        Variant::Subtitles => &c.hls_subtitles,
        Variant::Syn => &c.hls_syn,
        Variant::Standard => "",
    };
    if special.is_empty() {
        StreamSource::Master { url: c.hls.clone(), max_height }
    } else {
        StreamSource::Direct(special.to_string())
    }
}

/// What tuning did
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tune {
    /// The channel and variant play already: just play
    AlreadyTuned,
    /// Load this (the zap clock starts, the stall watch is re-armed)
    Load(StreamSource),
}

/// What the player does when a stream fails or stalls twice
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Load this address; `note` says which (for the log); `toast` tells the user. `adaptive`: the master as it is,
    /// the player choosing the variant as the network allows (every rung after the first: a stream that failed or froze
    /// at a fixed top variant may have lacked the bandwidth for it)
    Load { url: String, note: &'static str, toast: Option<String>, adaptive: bool },
    /// Nothing plays: no frozen picture left behind; the next try tunes again
    GiveUp,
}

/// What a stalled picture does (`stalled`): the first time the same stream again at the live edge, again within a
/// minute the next stream (`on_error`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stall {
    Reload,
    NextStream,
}

pub fn on_stall(again: bool) -> Stall {
    if again { Stall::NextStream } else { Stall::Reload }
}

/// The fallback ladder of one tuned channel: the fixed top variant, then the adaptive master, then the backup master
#[derive(Debug, Clone, Default)]
pub struct Ladder {
    /// Channel id and variant of the stream tuned ('' = none)
    tuned: String,
    pub variant: Option<Variant>,
    /// 0 = best variant, 1 = adaptive master, 2 = backup master
    pub attempt: u8,
    pub gave_up: bool,
}

impl Ladder {
    pub fn new() -> Ladder {
        Ladder::default()
    }

    /// The channel's stream for the user's wishes, unless it plays already (`tune`)
    pub fn tune(&mut self, c: &Channel, wishes: &Wishes) -> Tune {
        let variant = variant_for(c, wishes);
        self.variant = Some(variant);
        let key = format!("{} {}", c.id, variant_name(variant));
        if key == self.tuned {
            return Tune::AlreadyTuned;
        }
        self.tuned = key;
        self.gave_up = false;
        self.attempt = 0;
        Tune::Load(stream_for(c, variant, wishes.quality_height))
    }

    /// The stream has played without trouble for a while (`livewatch::STEADY_MS`): the next failure starts down the
    /// ladder from the top again instead of going on from where the last one left it. Without this, failures hours apart
    /// added up and an evening's third one gave up. The variant stays (a broken subtitle stream is not tried again).
    /// True when there was anything to forget.
    pub fn steady(&mut self) -> bool {
        let had = self.attempt > 0;
        self.attempt = 0;
        had
    }

    /// Stopped (or the app went to the background): the next tune loads again
    pub fn reset(&mut self) {
        self.tuned.clear();
    }

    /// The stream failed (or stalled again): the next of the channel's streams, or giving up
    pub fn on_error(&mut self, c: &Channel) -> Step {
        let variant = self.variant.unwrap_or(Variant::Standard);
        if variant != Variant::Standard {
            // DR's subtitle or DR1syn stream fails: the plain one, and the user is told
            let what = if variant == Variant::Subtitles { "Danske undertekster" } else { "Oplæste undertekster og synstolkning" };
            self.variant = Some(Variant::Standard);
            self.tuned = format!("{} standard", c.id);
            self.attempt = 1;
            return Step::Load {
                url: c.hls.clone(),
                note: "plain stream",
                toast: Some(format!("{what} virker ikke lige nu på {}.", c.title)),
                adaptive: true,
            };
        }
        if self.attempt == 0 {
            self.attempt = 1;
            return Step::Load { url: c.hls.clone(), note: "next stream", toast: None, adaptive: true };
        }
        if self.attempt == 1 && !c.hls_backup.is_empty() {
            self.attempt = 2;
            return Step::Load { url: c.hls_backup.clone(), note: "backup stream", toast: None, adaptive: true };
        }
        self.tuned.clear();
        self.gave_up = true;
        Step::GiveUp
    }
}

fn variant_name(v: Variant) -> &'static str {
    match v {
        Variant::Standard => "standard",
        Variant::Subtitles => "subtitles",
        Variant::Syn => "syn",
    }
}

/// The message in the info bar after giving up (full screen)
pub const GAVE_UP: &str = "Kanalen kan ikke afspilles lige nu";

/// The next channel on air in direction `step` (+1 CH+, -1 CH-), skipping channels off air; None when none is
pub fn zap_target(state: &LiveState, current: usize, step: i64, now_ms: i64) -> Option<usize> {
    let n = state.channels.len() as i64;
    for k in 1..=n {
        let i = (current as i64 + step * k).rem_euclid(n) as usize;
        if state.on_air(&state.channels[i], now_ms) {
            return Some(i);
        }
    }
    None
}

/// The info bar's content (`fillOsd`)
#[derive(Debug, Clone, PartialEq)]
pub struct Osd {
    /// The channel's logo at 44 layout units, and its name
    pub logo_url: String,
    pub channel: String,
    /// The programme's title, else the off-air text
    pub title: String,
    pub description: String,
    /// "21:55 – 22:40", '' when nothing is on
    pub time: String,
    /// 0..1
    pub progress: f64,
    /// "Næste 22:40  Title  ·  ned: menu", or after giving up "OK: prøv igen  ·  Back: tilbage"
    pub line: String,
}

pub fn osd(c: &Channel, list: &[Programme], now_ms: i64, gave_up: bool) -> Osd {
    let nn = now_and_next(Some(list), now_ms);
    let next = nn.next.map(|n| format!("{}  ·  ", next_line(n))).unwrap_or_default();
    Osd {
        logo_url: logo_url(c, 44),
        channel: c.title.clone(),
        title: nn.now.map_or_else(|| c.off_air.clone(), |p| p.title.clone()),
        description: nn.now.map(|p| p.description.clone()).unwrap_or_default(),
        time: nn.now.map(time_range).unwrap_or_default(),
        progress: nn.now.map_or(0.0, |p| progress(p.start, p.end, now_ms)),
        line: if gave_up { "OK: prøv igen  ·  Back: tilbage".to_string() } else { format!("{next}ned: menu") },
    }
}

/// What a menu entry does when chosen
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    /// Becomes the wish for both players; the channel is tuned again (`wish_subtitles` in choices.ts)
    Subtitles(Subtitles),
    Access(Access),
    /// The live player stops and the app plays the running programme from its start (`actions::start_over`)
    StartOver,
    /// The player is left for the programme's page
    ProgrammePage(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Heading(String),
    Option { label: String, chosen: bool, action: MenuAction },
    Note(String),
}

/// The menu (Down, or Up again) for the channel playing: subtitles, access streams (only when the channel has
/// more than "off"), and for a programme with an on-demand item or a page: "Afspilning" with "Se fra start" and
/// "Gå til programsiden". `variant` is the stream that plays.
pub fn menu_entries(c: &Channel, variant: Variant, now_programme: Option<&Programme>) -> Vec<MenuEntry> {
    let mut entries = vec![MenuEntry::Heading("Undertekster".into())];
    let playing = if variant == Variant::Subtitles { Subtitles::All } else { Subtitles::Foreign };
    for s in live_subtitles(c) {
        entries.push(MenuEntry::Option { label: subtitle_label(s).into(), chosen: s == playing, action: MenuAction::Subtitles(s) });
    }
    entries.push(MenuEntry::Note("Fremmedsprog er altid tekstet i billedet".into()));
    let access = live_access(c);
    if access.len() > 1 {
        entries.push(MenuEntry::Heading("Tilgængelighed".into()));
        let playing = if variant == Variant::Syn { Access::Syn } else { Access::Off };
        for a in access {
            entries.push(MenuEntry::Option { label: access_label(a).into(), chosen: a == playing, action: MenuAction::Access(a) });
        }
    }
    if let Some(p) = now_programme.filter(|p| !p.item_id.is_empty() || !p.path.is_empty()) {
        entries.push(MenuEntry::Heading("Afspilning".into()));
        if !p.item_id.is_empty() {
            entries.push(MenuEntry::Option { label: format!("Se fra start: {}", p.title), chosen: false, action: MenuAction::StartOver });
        }
        if !p.path.is_empty() {
            entries.push(MenuEntry::Option { label: "Gå til programsiden".into(), chosen: false, action: MenuAction::ProgrammePage(p.path.clone()) });
        }
    }
    entries
}

/// What a key does in the live player when its menu is closed (`onKey`); the UI owns the bar and menu state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerKey {
    /// CH-/CH+ (step -1/+1): zap with [`zap_target`]
    Zap(i64),
    OpenMenu,
    /// Retry after giving up (OK)
    Retry,
    HideOsd,
    /// `with_text`: with the programme's description (the user asked for the bar)
    ShowOsd { with_text: bool },
    /// Back: the stream goes on in the Live preview, or stops
    Back,
    /// Not handled here
    Ignore,
}

pub fn player_key(key: Key, gave_up: bool, osd_shown: bool, osd_asked: bool) -> PlayerKey {
    match key {
        Key::ChDown => PlayerKey::Zap(-1),
        Key::ChUp => PlayerKey::Zap(1),
        Key::Down => PlayerKey::OpenMenu,
        Key::Ok => {
            if gave_up {
                PlayerKey::Retry
            } else if osd_shown {
                PlayerKey::HideOsd
            } else {
                PlayerKey::ShowOsd { with_text: true }
            }
        }
        // Up again (the bar asked for): the menu, as Down
        Key::Up => if osd_asked { PlayerKey::OpenMenu } else { PlayerKey::ShowOsd { with_text: true } },
        Key::Left | Key::Right | Key::Blue => PlayerKey::ShowOsd { with_text: true },
        Key::Back => PlayerKey::Back,
        Key::Hold => PlayerKey::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::tests::{DR1_ID, EKSTRA_ID, iso, sample_channels, sample_schedules};

    fn dr1() -> Channel {
        sample_channels().remove(0) // has subtitles stream, no syn
    }

    fn syn_channel() -> Channel {
        Channel { id: "7".into(), title: "DR1syn".into(), hls: "https://h/master".into(), hls_backup: "https://h/backup".into(), hls_subtitles: "https://h/sub".into(), hls_syn: "https://h/syn".into(), ..Default::default() }
    }

    #[test]
    fn options_by_channel() {
        assert_eq!(live_subtitles(&dr1()), [Subtitles::Foreign, Subtitles::All]);
        assert_eq!(live_subtitles(&sample_channels()[1]), [Subtitles::Foreign]);
        assert_eq!(live_access(&dr1()), [Access::Off]);
        assert_eq!(live_access(&syn_channel()), [Access::Off, Access::Syn]);
    }

    #[test]
    fn wishes_resolve_to_what_the_channel_has() {
        assert_eq!(subtitles_for(Subtitles::All, &[Subtitles::Foreign]), Subtitles::Foreign);
        assert_eq!(subtitles_for(Subtitles::Off, &[Subtitles::Foreign, Subtitles::All]), Subtitles::Foreign);
        assert_eq!(subtitles_for(Subtitles::All, &[Subtitles::Foreign, Subtitles::All]), Subtitles::All);
        assert_eq!(access_for(Access::Described, &[Access::Off, Access::Syn]), Access::Syn);
        assert_eq!(access_for(Access::Signed, &[Access::Off, Access::Syn]), Access::Off);
        assert_eq!(access_for(Access::Spoken, &[Access::Off]), Access::Off);
    }

    #[test]
    fn variant_by_wishes() {
        let w = |s, a, l| Wishes { subtitles: s, access: a, latest: l, quality_height: 1080 };
        let plain = dr1();
        let syn = syn_channel();
        assert_eq!(variant_for(&plain, &Wishes::default()), Variant::Standard);
        assert_eq!(variant_for(&plain, &w(Subtitles::All, Access::Off, Latest::Access)), Variant::Subtitles);
        // DR1 has no syn stream: the syn wish gives nothing
        assert_eq!(variant_for(&plain, &w(Subtitles::Foreign, Access::Syn, Latest::Access)), Variant::Standard);
        assert_eq!(variant_for(&syn, &w(Subtitles::Foreign, Access::Described, Latest::Access)), Variant::Syn);
        // Both wished: the one chosen last
        assert_eq!(variant_for(&syn, &w(Subtitles::All, Access::Syn, Latest::Subtitles)), Variant::Subtitles);
        assert_eq!(variant_for(&syn, &w(Subtitles::All, Access::Syn, Latest::Access)), Variant::Syn);
    }

    #[test]
    fn streams_for_variants() {
        let c = syn_channel();
        assert_eq!(stream_for(&c, Variant::Standard, 720), StreamSource::Master { url: "https://h/master".into(), max_height: 720 });
        assert_eq!(stream_for(&c, Variant::Syn, 720), StreamSource::Direct("https://h/syn".into()));
        assert_eq!(stream_for(&c, Variant::Subtitles, 720).url(), "https://h/sub");
        // A variant stream the channel lacks: the master
        let mut bare = c.clone();
        bare.hls_syn.clear();
        assert!(matches!(stream_for(&bare, Variant::Syn, 1080), StreamSource::Master { .. }));
    }

    #[test]
    fn tune_once_per_channel_and_variant() {
        let mut l = Ladder::new();
        let c = syn_channel();
        let w = Wishes::default();
        assert!(matches!(l.tune(&c, &w), Tune::Load(StreamSource::Master { .. })));
        assert_eq!(l.tune(&c, &w), Tune::AlreadyTuned);
        // A wish for the subtitle stream retunes
        let wish = Wishes { subtitles: Subtitles::All, ..w };
        assert_eq!(l.tune(&c, &wish), Tune::Load(StreamSource::Direct("https://h/sub".into())));
        // Another channel
        assert!(matches!(l.tune(&dr1(), &w), Tune::Load(_)));
        // Stopped: loads again
        l.reset();
        assert!(matches!(l.tune(&dr1(), &w), Tune::Load(_)));
    }

    #[test]
    fn ladder_plain_then_adaptive_then_backup_then_give_up() {
        let c = dr1();
        let mut l = Ladder::new();
        l.tune(&c, &Wishes::default());
        assert_eq!(l.on_error(&c), Step::Load { url: c.hls.clone(), note: "next stream", toast: None, adaptive: true });
        assert_eq!(l.on_error(&c), Step::Load { url: c.hls_backup.clone(), note: "backup stream", toast: None, adaptive: true });
        assert_eq!(l.on_error(&c), Step::GiveUp);
        assert!(l.gave_up);
        // Tuning again starts over
        assert!(matches!(l.tune(&c, &Wishes::default()), Tune::Load(_)));
        assert!(!l.gave_up);
        assert_eq!(l.attempt, 0);
    }

    #[test]
    fn ladder_without_backup_gives_up_after_the_adaptive_stream() {
        let mut c = dr1();
        c.hls_backup.clear();
        let mut l = Ladder::new();
        l.tune(&c, &Wishes::default());
        assert!(matches!(l.on_error(&c), Step::Load { .. }));
        assert_eq!(l.on_error(&c), Step::GiveUp);
    }

    #[test]
    fn failed_special_stream_falls_back_to_plain_with_a_toast() {
        let c = syn_channel();
        let mut l = Ladder::new();
        let w = Wishes { subtitles: Subtitles::All, access: Access::Syn, latest: Latest::Access, quality_height: 1080 };
        l.tune(&c, &w);
        assert_eq!(l.variant, Some(Variant::Syn));
        assert_eq!(
            l.on_error(&c),
            Step::Load {
                url: "https://h/master".into(),
                note: "plain stream",
                toast: Some("Oplæste undertekster og synstolkning virker ikke lige nu på DR1syn.".into()),
                adaptive: true,
            }
        );
        assert_eq!(l.variant, Some(Variant::Standard));
        // The same wishes do not tune it again to the broken stream until another tune: the key is "standard" now
        assert_eq!(l.attempt, 1);
        // Subtitle stream failing: its own text
        let mut l = Ladder::new();
        l.tune(&c, &Wishes { subtitles: Subtitles::All, ..Wishes::default() });
        match l.on_error(&c) {
            Step::Load { toast: Some(t), .. } => assert_eq!(t, "Danske undertekster virker ikke lige nu på DR1syn."),
            other => panic!("{other:?}"),
        }
        // Next failure continues down the ladder from attempt 1: the backup
        assert!(matches!(l.on_error(&c), Step::Load { note: "backup stream", .. }));
    }

    #[test]
    fn a_steady_stream_starts_the_ladder_over() {
        let c = dr1();
        let mut l = Ladder::new();
        l.tune(&c, &Wishes::default());
        assert!(!l.steady(), "nothing to forget at the top");
        assert!(matches!(l.on_error(&c), Step::Load { note: "next stream", .. }));
        assert!(matches!(l.on_error(&c), Step::Load { note: "backup stream", .. }));
        // An hour on the backup without trouble: the next failure is a first one again, not the end
        assert!(l.steady());
        assert_eq!(l.attempt, 0);
        assert!(matches!(l.on_error(&c), Step::Load { note: "next stream", .. }));
        assert!(!l.gave_up);
        // The variant a failed special stream fell back from is not tried again
        let s = syn_channel();
        let mut l = Ladder::new();
        l.tune(&s, &Wishes { access: Access::Syn, ..Wishes::default() });
        l.on_error(&s);
        l.steady();
        assert_eq!(l.variant, Some(Variant::Standard));
    }

    #[test]
    fn stalls() {
        assert_eq!(on_stall(false), Stall::Reload);
        assert_eq!(on_stall(true), Stall::NextStream);
    }

    #[test]
    fn zapping_skips_channels_off_air_and_wraps() {
        let channels = sample_channels(); // DR1, DR2, DRTV Ekstra (off air unless scheduled)
        let mut state = LiveState::with(channels.clone(), sample_schedules());
        let now = iso("2026-12-03T09:40:00Z");
        assert_eq!(zap_target(&state, 0, 1, now), Some(1));
        assert_eq!(zap_target(&state, 1, 1, now), Some(0), "Ekstra is skipped, wraps to DR1");
        assert_eq!(zap_target(&state, 0, -1, now), Some(1), "CH- from DR1 skips Ekstra");
        assert_eq!(zap_target(&state, 1, -1, now), Some(0));
        // An event on: Ekstra is reachable
        state.schedules.insert(EKSTRA_ID.into(), vec![Programme { start: now - 1, end: now + 1000, ..Default::default() }]);
        assert_eq!(zap_target(&state, 1, 1, now), Some(2));
        // A single channel zaps to itself; none: nothing
        let single = LiveState::with(channels[..1].to_vec(), Default::default());
        assert_eq!(zap_target(&single, 0, 1, now), Some(0));
        assert_eq!(zap_target(&LiveState::new(), 0, 1, now), None);
    }

    #[test]
    fn osd_content() {
        let c = dr1();
        let s = sample_schedules();
        let list = &s[DR1_ID];
        let o = osd(&c, list, iso("2026-12-03T09:40:00Z"), false);
        assert_eq!(o.channel, "DR1");
        assert_eq!(o.title, "Husdrømme");
        assert_eq!(o.time, "10:10 – 11:10");
        assert_eq!(o.progress, 0.5);
        assert_eq!(o.line, "Næste 11:10  Sporløs UK  ·  ned: menu");
        assert_eq!(o.description, "Short");
        // Last programme: no next
        let o = osd(&c, list, iso("2026-12-03T10:30:00Z"), false);
        assert_eq!(o.line, "ned: menu");
        // Nothing on: off-air text (empty for ordinary channels)
        let o = osd(&c, list, iso("2026-12-03T14:00:00Z"), false);
        assert_eq!((o.title.as_str(), o.time.as_str(), o.progress), ("", "", 0.0));
        let ekstra = sample_channels().pop().unwrap();
        assert_eq!(osd(&ekstra, &[], 0, false).title, "Intet lige nu");
        assert_eq!(osd(&c, list, iso("2026-12-03T09:40:00Z"), true).line, "OK: prøv igen  ·  Back: tilbage");
    }

    #[test]
    fn menu_for_a_plain_channel_with_a_programme() {
        let c = dr1();
        let s = sample_schedules();
        let m = menu_entries(&c, Variant::Standard, Some(&s[DR1_ID][0]));
        let labels: Vec<String> = m
            .iter()
            .map(|e| match e {
                MenuEntry::Heading(h) => format!("# {h}"),
                MenuEntry::Option { label, chosen, .. } => format!("{}{label}", if *chosen { "* " } else { "  " }),
                MenuEntry::Note(n) => format!("~ {n}"),
            })
            .collect();
        assert_eq!(
            labels,
            [
                "# Undertekster",
                "* Kun fremmedsprog",
                "  Alle (dansk)",
                "~ Fremmedsprog er altid tekstet i billedet",
                "# Afspilning",
                "  Se fra start: Husdrømme",
                "  Gå til programsiden"
            ]
        );
        // Subtitle stream playing: that one is checked
        let m = menu_entries(&c, Variant::Subtitles, None);
        assert!(matches!(&m[2], MenuEntry::Option { chosen: true, action: MenuAction::Subtitles(Subtitles::All), .. }));
        assert_eq!(m.len(), 4, "no Afspilning without a programme");
    }

    #[test]
    fn menu_with_syn_and_partial_programme() {
        let c = syn_channel();
        let p = Programme { title: "T".into(), path: "/episode/t_1".into(), ..Default::default() };
        let m = menu_entries(&c, Variant::Syn, Some(&p));
        assert!(m.contains(&MenuEntry::Heading("Tilgængelighed".into())));
        assert!(m.contains(&MenuEntry::Option { label: "Oplæste undertekster og synstolkning".into(), chosen: true, action: MenuAction::Access(Access::Syn) }));
        assert!(m.contains(&MenuEntry::Option { label: "Fra".into(), chosen: false, action: MenuAction::Access(Access::Off) }));
        // Path only: the page, no start over
        assert!(m.contains(&MenuEntry::Option { label: "Gå til programsiden".into(), chosen: false, action: MenuAction::ProgrammePage("/episode/t_1".into()) }));
        assert!(!m.iter().any(|e| matches!(e, MenuEntry::Option { action: MenuAction::StartOver, .. })));
        // Neither item nor path: no Afspilning group
        let bare = Programme { title: "T".into(), ..Default::default() };
        assert!(!menu_entries(&c, Variant::Standard, Some(&bare)).contains(&MenuEntry::Heading("Afspilning".into())));
    }

    #[test]
    fn keys() {
        assert_eq!(player_key(Key::ChUp, false, false, false), PlayerKey::Zap(1));
        assert_eq!(player_key(Key::ChDown, false, false, false), PlayerKey::Zap(-1));
        assert_eq!(player_key(Key::Down, false, true, false), PlayerKey::OpenMenu);
        assert_eq!(player_key(Key::Ok, true, true, false), PlayerKey::Retry);
        assert_eq!(player_key(Key::Ok, false, true, false), PlayerKey::HideOsd);
        assert_eq!(player_key(Key::Ok, false, false, false), PlayerKey::ShowOsd { with_text: true });
        assert_eq!(player_key(Key::Up, false, true, true), PlayerKey::OpenMenu);
        assert_eq!(player_key(Key::Up, false, true, false), PlayerKey::ShowOsd { with_text: true });
        assert_eq!(player_key(Key::Left, false, false, false), PlayerKey::ShowOsd { with_text: true });
        assert_eq!(player_key(Key::Back, false, false, false), PlayerKey::Back);
        assert_eq!(player_key(Key::Hold, false, false, false), PlayerKey::Ignore);
    }
}
