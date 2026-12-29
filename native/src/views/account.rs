//! Konto (src/dr/views/account.ts, and the logo's list of main.ts). Logged out: DR's TV login. A code and a QR code
//! to approve at dr.dk/aktiver with the user's DR account; "Ny kode" is always offered. A code is requested and
//! checked every few seconds only while the page is shown; coming back within its 10 minutes reuses it. Logged in:
//! the profile's name, and Mit indhold, Min liste, Se videre and Log ud (a second OK within 4 s). The web app has
//! no page for the logged-in state (the logo's list has those entries); the native app's menu has Konto instead.

use crate::api::account::Account;
use crate::api::auth::{Auth, CONFIRM_MS, DeviceCode, LoginEvent, LoginFailure, LoginHandle, now_ms, text};
use crate::api::catalog::{Item, Row, RowKind, Source, UserList};
use crate::jobs::{Pending, ask_due};
use crate::qr::{Qr, QrDraw};
use crate::session;
use crate::ui::gfx::{Font, black, font, rect, white};
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::ui::widgets::{BUTTON_GAP, draw_button};
use crate::views::grid::GridView;
use std::time::{Duration, Instant};

// The web app's layout (bolli.css .bd-screen-main, .bd-account-*) x 1.5
const MAIN_Y: i32 = 198;
const MAIN_W: i32 = 1080;
const TITLE_LINE: i32 = 72;
const TEXT_LINE: i32 = 45;
const CODE_LINE: i32 = 120;
const QR_X: i32 = 1320;
const QR_W: i32 = 420;
/// The code's side in pixels (232 layout units)
const QR_SIZE: usize = 348;
const QR_RADIUS: i32 = 21;
const CODE_SPACING: i32 = 9;
const F_TITLE: Font = font(60, true);
const F_BODY: Font = font(32, false);
const F_CODE: Font = font(102, true);
const F_COUNTDOWN: Font = font(26, true);
const F_NOTE: Font = font(29, false);
const F_CAPTION: Font = font(24, true);

// ---- the login's state, apart from the screen

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    /// Asking DR for a code
    Fetching,
    /// A code to show: the status line under it ("Venter på, at du godkender …" or the note of an old code)
    Code { code: DeviceCode, status: String },
    /// No code could be had, or the login ended: the line to show, and "Prøv igen"
    Failed(String),
}

/// What the screen does after an event of the login
#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    LoggedIn,
    /// Ask for a new code at once (the old one ran out)
    NewCode,
}

#[derive(Debug)]
pub struct LoginModel {
    pub phase: Phase,
    /// Shown with the next code when the last one stopped working
    note: String,
    /// The last code shown: reused when the page is come back to while it has more than a minute left
    last: Option<DeviceCode>,
}

impl LoginModel {
    pub fn new() -> LoginModel {
        LoginModel { phase: Phase::Fetching, note: String::new(), last: None }
    }

    /// A code worth showing again (`DeviceCode::usable`)
    pub fn reusable(&self, now: i64) -> Option<DeviceCode> {
        self.last.clone().filter(|c| c.usable(now))
    }

    pub fn show_code(&mut self, code: DeviceCode) {
        let status = if self.note.is_empty() { text::WAITING.to_string() } else { std::mem::take(&mut self.note) };
        self.last = Some(code.clone());
        self.phase = Phase::Code { code, status };
    }

    pub fn fetching(&mut self) {
        self.last = None;
        self.phase = Phase::Fetching;
    }

    pub fn event(&mut self, ev: LoginEvent) -> Step {
        match ev {
            LoginEvent::Code(code) => {
                self.show_code(code);
                Step::Nothing
            }
            LoginEvent::CodeFailed(message) => {
                self.last = None;
                self.phase = Phase::Failed(message);
                Step::Nothing
            }
            LoginEvent::Finished(Ok(())) => {
                self.last = None;
                Step::LoggedIn
            }
            LoginEvent::Finished(Err(why)) => match why {
                // Ran out, or was used up (approved with another account): a new one right away
                LoginFailure::Expired => {
                    self.note = text::OLD_CODE.to_string();
                    self.last = None;
                    Step::NewCode
                }
                LoginFailure::Cancelled => Step::Nothing,
                _ => {
                    self.last = None;
                    self.phase = Phase::Failed(why.message().unwrap_or(text::NOT_WORKING).to_string());
                    Step::Nothing
                }
            },
        }
    }

    /// The status line of the page
    pub fn status(&self) -> &str {
        match &self.phase {
            Phase::Fetching => text::FETCHING,
            Phase::Code { status, .. } => status,
            Phase::Failed(m) => m,
        }
    }

    /// The button the page offers: always one once there is a code or a failure
    pub fn button(&self) -> Option<&'static str> {
        match self.phase {
            Phase::Fetching => None,
            Phase::Code { .. } => Some(text::NEW_CODE),
            Phase::Failed(_) => Some(text::TRY_AGAIN),
        }
    }
}

// ---- the logged-in page

/// The entries of the logged-in page: Mit indhold, Min liste, Se videre, Log ud
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry {
    Content,
    Bookmarks,
    Continue,
    Logout,
}

pub const ENTRIES: [Entry; 4] = [Entry::Content, Entry::Bookmarks, Entry::Continue, Entry::Logout];
pub const CONFIRM_LOGOUT: &str = "Tryk OK igen for at logge ud";

fn list_label(list: UserList) -> &'static str {
    match list {
        UserList::Continue => "Se videre",
        UserList::Bookmarks => "Min liste",
    }
}

pub fn entry_label(e: Entry, confirming: bool) -> &'static str {
    match e {
        Entry::Content => "Mit indhold",
        Entry::Bookmarks => list_label(UserList::Bookmarks),
        Entry::Continue => list_label(UserList::Continue),
        Entry::Logout if confirming => CONFIRM_LOGOUT,
        Entry::Logout => "Log ud",
    }
}

/// DR's whole list of the user's (the page's own rows are the other way in: Mit indhold)
pub fn user_row(list: UserList) -> Row {
    let name = match list {
        UserList::Continue => "continue-watching",
        UserList::Bookmarks => "bookmarks",
    };
    let path = format!("/account/profile/{name}/list?page=1&sub=Registered&segments=drtv%2Coptedin");
    Row {
        id: match list {
            UserList::Continue => "ContinueWatching".into(),
            UserList::Bookmarks => "Bookmarks".into(),
        },
        title: list_label(list).into(),
        kind: RowKind::Landscape,
        source: Source::User,
        list: Some(list),
        next: path.clone(),
        pages: path,
        ..Default::default()
    }
}

/// The logo list's "Log ud": the first press asks, a second within CONFIRM_MS logs out. `until`: when the question
/// lapses (0: none asked)
pub fn logout_press(until: &mut i64, now: i64) -> bool {
    if now < *until {
        *until = 0;
        return true;
    }
    *until = now + CONFIRM_MS;
    false
}

// ---- the screen

pub struct AccountView {
    model: LoginModel,
    handle: Option<LoginHandle>,
    logged_in: bool,
    shown: bool,
    has_focus: bool,
    name: String,
    name_job: Pending<String>,
    /// When DR gave no name (`ask_due`)
    name_failed: Option<Instant>,
    qr: Option<(String, QrDraw)>,
    /// The countdown line
    countdown: String,
    logout_until: i64,
    entry: usize,
}

impl AccountView {
    pub fn new() -> AccountView {
        AccountView {
            model: LoginModel::new(),
            handle: None,
            logged_in: session::logged_in(),
            shown: false,
            has_focus: true,
            name: String::new(),
            name_job: Pending::none(),
            name_failed: None,
            qr: None,
            countdown: String::new(),
            logout_until: 0,
            entry: 0,
        }
    }

    fn auth(&self) -> Option<Auth> {
        session::get().map(|s| s.auth.clone())
    }

    fn account(&self) -> Option<Account> {
        session::get().map(|s| s.account.clone())
    }

    /// Logged out and shown: a code is asked for (or the last one waited for again) and the checks run
    fn start_login(&mut self) {
        let Some(auth) = self.auth() else { return };
        self.handle = None;
        match self.model.reusable(auth.now()) {
            Some(code) => {
                self.model.show_code(code.clone());
                self.handle = Some(auth.resume_login(code));
            }
            None => {
                self.model.fetching();
                self.handle = Some(auth.begin_login());
            }
        }
    }

    fn new_code(&mut self) {
        self.model.fetching();
        self.start_login();
    }

    /// Follows the login state: a login that finished, or one that ended (DR refused to renew it)
    fn sync(&mut self) {
        let logged_in = session::logged_in();
        if logged_in != self.logged_in {
            self.logged_in = logged_in;
            self.handle = None;
            self.entry = 0;
            self.logout_until = 0;
            self.name_failed = None;
            if !logged_in && self.shown {
                self.model.fetching();
                self.start_login();
            }
        }
    }

    fn refresh_code_texts(&mut self, now: i64) {
        if let Phase::Code { code, .. } = &self.model.phase {
            self.countdown = code.countdown(now);
            if self.qr.as_ref().map(|(u, _)| u.as_str()) != Some(code.uri_complete.as_str()) {
                // No QR code when it cannot be made: the code above is enough
                self.qr = Qr::encode(&code.uri_complete).map(|q| (code.uri_complete.clone(), q.draw(QR_SIZE)));
            }
        }
    }

    fn press(&mut self, ctx: &mut Ctx, entry: Entry) {
        match entry {
            Entry::Content => ctx.act(Action::Open(Item {
                id: "mit-indhold".into(),
                kind: "link".into(),
                title: "Mit indhold".into(),
                path: "/mit-indhold".into(),
                ..Default::default()
            })),
            Entry::Bookmarks => ctx.act(Action::Push(Box::new(GridView::new(user_row(UserList::Bookmarks))))),
            Entry::Continue => ctx.act(Action::Push(Box::new(GridView::new(user_row(UserList::Continue))))),
            Entry::Logout => {
                if logout_press(&mut self.logout_until, now_ms()) {
                    if let (Some(auth), Some(account)) = (self.auth(), self.account()) {
                        auth.logout();
                        account.login_changed();
                    }
                    ctx.toast(text::LOGGED_OUT);
                    self.sync();
                }
                ctx.animate(Duration::from_millis(100));
            }
        }
    }

    fn draw_logged_in(&mut self, ctx: &mut Ctx) {
        let title = if self.name.is_empty() { text::TITLE_LOGGED_IN.to_string() } else { self.name.clone() };
        let title = ctx.gfx.fit(F_TITLE, &title, MAIN_W);
        ctx.gfx.text_in(F_TITLE, &title, PAD, MAIN_Y, TITLE_LINE, white(1.0));
        let mut y = MAIN_Y + TITLE_LINE + 27;
        for line in ctx.gfx.wrap(F_BODY, text::LOGGED_IN, MAIN_W, 4) {
            ctx.gfx.text_in(F_BODY, &line, PAD, y, TEXT_LINE, white(0.8));
            y += TEXT_LINE;
        }
        y += 39;
        let confirming = now_ms() < self.logout_until;
        let mut x = PAD;
        for (i, e) in ENTRIES.iter().enumerate() {
            let focused = self.has_focus && i == self.entry;
            x += draw_button(ctx.gfx, x, y, entry_label(*e, confirming), focused) + BUTTON_GAP;
        }
        if confirming {
            // The question lapses by itself: draw until it has
            ctx.animate(Duration::from_millis(100));
        }
    }

    fn draw_login(&mut self, ctx: &mut Ctx) {
        ctx.gfx.text_in(F_TITLE, text::TITLE_LOGIN, PAD, MAIN_Y, TITLE_LINE, white(1.0));
        let mut y = MAIN_Y + TITLE_LINE + 27;
        let code = match &self.model.phase {
            Phase::Code { code, .. } => Some(code.clone()),
            _ => None,
        };
        if let Some(code) = &code {
            for line in ctx.gfx.wrap(F_BODY, &code.instruction(), MAIN_W, 3) {
                ctx.gfx.text_in(F_BODY, &line, PAD, y, TEXT_LINE, white(0.8));
                y += TEXT_LINE;
            }
            y += 39;
            let mut x = PAD;
            for ch in code.user_code.chars() {
                x += ctx.gfx.text_in(F_CODE, &ch.to_string(), x, y, CODE_LINE, white(1.0)) + CODE_SPACING;
            }
            ctx.gfx.text_in(F_COUNTDOWN, &self.countdown, PAD, y + CODE_LINE + 9, 34, white(0.55));
            y += CODE_LINE + 9 + 34;
        }
        y += 42;
        let status = self.model.status().to_string();
        ctx.gfx.text_in(F_NOTE, &status, PAD, y, 40, white(0.7));
        y += 40;
        if let Some(label) = self.model.button() {
            y += 39;
            draw_button(ctx.gfx, PAD, y, label, self.has_focus);
        }
        if code.is_some()
            && let Some((_, qr)) = &self.qr {
                let side = qr.pixels as i32;
                let qx = QR_X + (QR_W - side) / 2;
                ctx.gfx.round_fill(rect(qx, MAIN_Y, side, side), QR_RADIUS, white(1.0));
                for d in &qr.dark {
                    ctx.gfx.fill(rect(qx + d.x as i32, MAIN_Y + d.y as i32, d.w as i32, d.h as i32), black(1.0));
                }
                let w = ctx.gfx.measure(F_CAPTION, text::QR_CAPTION);
                ctx.gfx.text_in(F_CAPTION, text::QR_CAPTION, QR_X + (QR_W - w) / 2, MAIN_Y + side + 24, 33, white(0.6));
            }
    }
}

impl View for AccountView {
    fn show(&mut self, _ctx: &mut Ctx) {
        self.shown = true;
        self.logged_in = session::logged_in();
        if !self.logged_in {
            self.start_login();
        }
    }

    /// Left: the checks stop (a code is kept for coming back)
    fn hide(&mut self, _ctx: &mut Ctx) {
        self.shown = false;
        self.handle = None;
    }

    fn update(&mut self, ctx: &mut Ctx) {
        self.sync();
        let Some(auth) = self.auth() else { return };
        self.name = auth.profile_name();
        if self.logged_in {
            if self.name.is_empty() && ask_due(self.name_failed, self.name_job.waiting(), ctx.now) {
                self.name_job = ctx.jobs.run(move |_| Ok(auth.load_profile_name()));
            }
            if let Some(Ok(name)) = self.name_job.poll() {
                self.name_failed = name.is_empty().then_some(ctx.now);
                self.name = name;
                ctx.animate(Duration::from_millis(100));
            }
            return;
        }
        // Events of the login
        let mut steps = Vec::new();
        while let Some(ev) = self.handle.as_ref().and_then(|h| h.events.try_recv().ok()) {
            steps.push(self.model.event(ev));
            ctx.animate(Duration::from_millis(100));
        }
        for step in steps {
            match step {
                Step::LoggedIn => {
                    self.handle = None;
                    // DR sends other pages now (the personal rows): the app builds them again
                    if let Some(account) = self.account() {
                        account.login_changed();
                    }
                }
                Step::NewCode => self.start_login(),
                Step::Nothing => {}
            }
        }
        let before = self.countdown.clone();
        self.refresh_code_texts(auth.now());
        if self.countdown != before {
            ctx.animate(Duration::from_millis(100));
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        if self.logged_in {
            self.draw_logged_in(ctx);
        } else {
            self.draw_login(ctx);
        }
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        if self.logged_in {
            return match key {
                Key::Left | Key::Right => {
                    let to = self.entry as i32 + if key == Key::Left { -1 } else { 1 };
                    self.entry = to.clamp(0, ENTRIES.len() as i32 - 1) as usize;
                    ctx.animate(Duration::from_millis(100));
                    true
                }
                Key::Ok => {
                    self.press(ctx, ENTRIES[self.entry]);
                    true
                }
                _ => false,
            };
        }
        if key == Key::Ok && self.model.button().is_some() {
            self.new_code();
            ctx.animate(Duration::from_millis(100));
            return true;
        }
        false
    }

    fn set_focused(&mut self, focused: bool) {
        self.has_focus = focused;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(expires_at: i64) -> DeviceCode {
        DeviceCode {
            device_code: "dc".into(),
            user_code: "ABCD-EFGH".into(),
            uri: "https://www.dr.dk/aktiver".into(),
            uri_complete: "https://www.dr.dk/aktiver?code=ABCD-EFGH".into(),
            expires_at,
            interval_ms: 5000,
        }
    }

    #[test]
    fn a_code_shows_with_its_status_and_button() {
        let mut m = LoginModel::new();
        assert_eq!((m.status(), m.button()), ("Henter en kode …", None));
        assert_eq!(m.event(LoginEvent::Code(code(1_000_000))), Step::Nothing);
        assert_eq!((m.status(), m.button()), ("Venter på, at du godkender …", Some("Ny kode")));
        assert_eq!(code(0).instruction(), "Gå til dr.dk/aktiver på din telefon eller computer, og skriv koden:");
    }

    #[test]
    fn errors_show_their_line_and_try_again() {
        let mut m = LoginModel::new();
        m.event(LoginEvent::CodeFailed("Kunne ikke hente en kode. Tjek netværket.".into()));
        assert_eq!((m.status(), m.button()), ("Kunne ikke hente en kode. Tjek netværket.", Some("Prøv igen")));
        m.event(LoginEvent::Code(code(1_000_000)));
        assert_eq!(m.event(LoginEvent::Finished(Err(LoginFailure::Denied))), Step::Nothing);
        assert_eq!((m.status(), m.button()), ("Login blev afvist på dr.dk.", Some("Prøv igen")));
        m.event(LoginEvent::Code(code(1_000_000)));
        m.event(LoginEvent::Finished(Err(LoginFailure::Failed)));
        assert_eq!(m.status(), "Login virker ikke lige nu.");
        // The failure took the code away: nothing to reuse
        assert!(m.reusable(0).is_none());
    }

    #[test]
    fn an_expired_code_gives_a_new_one_with_a_note() {
        let mut m = LoginModel::new();
        m.event(LoginEvent::Code(code(1_000_000)));
        assert_eq!(m.event(LoginEvent::Finished(Err(LoginFailure::Expired))), Step::NewCode);
        assert!(m.reusable(0).is_none());
        // The new code comes with the note, once
        m.fetching();
        m.event(LoginEvent::Code(code(2_000_000)));
        assert_eq!(m.status(), "Den gamle kode virker ikke længere. Brug den nye kode.");
        m.event(LoginEvent::Code(code(3_000_000)));
        assert_eq!(m.status(), "Venter på, at du godkender …");
    }

    #[test]
    fn cancelled_changes_nothing_and_approval_is_a_login() {
        let mut m = LoginModel::new();
        m.event(LoginEvent::Code(code(1_000_000)));
        assert_eq!(m.event(LoginEvent::Finished(Err(LoginFailure::Cancelled))), Step::Nothing);
        assert!(matches!(m.phase, Phase::Code { .. }));
        assert_eq!(m.event(LoginEvent::Finished(Ok(()))), Step::LoggedIn);
    }

    #[test]
    fn a_code_is_reused_while_it_has_over_a_minute_left() {
        let mut m = LoginModel::new();
        m.event(LoginEvent::Code(code(10 * 60_000)));
        assert!(m.reusable(0).is_some());
        assert!(m.reusable(9 * 60_000 - 1).is_some());
        assert!(m.reusable(9 * 60_000).is_none());
    }

    #[test]
    fn the_logged_in_page_and_logout_asks_twice() {
        let labels: Vec<_> = ENTRIES.iter().map(|e| entry_label(*e, false)).collect();
        assert_eq!(labels, ["Mit indhold", "Min liste", "Se videre", "Log ud"]);
        assert_eq!(entry_label(Entry::Logout, true), "Tryk OK igen for at logge ud");
        let mut until = 0;
        assert!(!logout_press(&mut until, 1_000));
        assert_eq!(until, 5_000);
        assert!(logout_press(&mut until, 3_000));
        // Too late: asked again
        assert!(!logout_press(&mut until, 10_000));
        assert!(!logout_press(&mut until, 14_000 + 1));
    }

    #[test]
    fn the_user_lists_open_as_grids_of_drs_paging_path() {
        let r = user_row(UserList::Continue);
        assert_eq!((r.title.as_str(), r.source, r.list, r.id.as_str()), ("Se videre", Source::User, Some(UserList::Continue), "ContinueWatching"));
        assert_eq!(r.next, "/account/profile/continue-watching/list?page=1&sub=Registered&segments=drtv%2Coptedin");
        assert_eq!(r.pages, r.next);
        let b = user_row(UserList::Bookmarks);
        assert_eq!((b.title.as_str(), b.id.as_str()), ("Min liste", "Bookmarks"));
        assert!(b.next.starts_with("/account/profile/bookmarks/list?page=1"));
    }

    #[test]
    fn the_qr_code_is_drawn_inside_its_box() {
        let q = Qr::encode(&code(0).uri_complete).unwrap().draw(QR_SIZE);
        // Whole-pixel modules filling the box as far as they can
        assert!(q.pixels <= QR_SIZE && q.pixels + q.pixels / q.cell > QR_SIZE);
        assert!(!q.dark.is_empty());
        assert!(q.dark.iter().all(|d| d.x + d.w <= q.pixels && d.y + d.h <= q.pixels));
    }
}
