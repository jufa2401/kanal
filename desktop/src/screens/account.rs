//! Konto (src/dr/views/account.ts, the TV's views/account.rs). Logged out: DR's TV login, a code and a QR code to
//! approve at dr.dk/aktiver with the user's DR account; "Ny kode" is always offered. A code is asked for and checked
//! only while the page shows; coming back within its 10 minutes reuses it. Logged in: the profile's name, and Mit
//! indhold, Min liste, Se videre and Log ud (a second press within 4 s).

use kanal_core::api::auth::{Auth, CONFIRM_MS, DeviceCode, LoginEvent, LoginFailure, LoginHandle, text};
use kanal_core::api::catalog::{Row, RowKind, Source, UserList};
use kanal_core::jobs::{Pending, ask_due};
use kanal_core::qr::Qr;
use kanal_core::session;
use gpui_kit::prelude::*;
use gpui_kit::*;

use std::time::Instant;

use super::grid::GridScreen;
use super::page::PageScreen;
use super::{Action, Env, Screen};
use crate::nav::Key;
use crate::theme;
use crate::ui::{self, Ui};

// ---- the login's state, apart from the screen (the TV's LoginModel)

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Fetching,
    Code { code: DeviceCode, status: String },
    Failed(String),
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    LoggedIn,
    NewCode,
}

#[derive(Debug)]
pub struct LoginModel {
    pub phase: Phase,
    note: String,
    last: Option<DeviceCode>,
}

impl LoginModel {
    pub fn new() -> LoginModel {
        LoginModel { phase: Phase::Fetching, note: String::new(), last: None }
    }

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

    pub fn status(&self) -> &str {
        match &self.phase {
            Phase::Fetching => text::FETCHING,
            Phase::Code { status, .. } => status,
            Phase::Failed(m) => m,
        }
    }

    pub fn button(&self) -> Option<&'static str> {
        match self.phase {
            Phase::Fetching => None,
            Phase::Code { .. } => Some(text::NEW_CODE),
            Phase::Failed(_) => Some(text::TRY_AGAIN),
        }
    }
}

// ---- the logged-in page

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry {
    Content,
    Bookmarks,
    Continue,
    Logout,
}

pub const ENTRIES: [Entry; 4] = [Entry::Content, Entry::Bookmarks, Entry::Continue, Entry::Logout];
pub const CONFIRM_LOGOUT: &str = "Tryk igen for at logge ud";

pub fn entry_label(e: Entry, confirming: bool) -> &'static str {
    match e {
        Entry::Content => "Mit indhold",
        Entry::Bookmarks => "Min liste",
        Entry::Continue => "Se videre",
        Entry::Logout if confirming => CONFIRM_LOGOUT,
        Entry::Logout => "Log ud",
    }
}

/// DR's whole list of the user's
pub fn user_row(list: UserList) -> Row {
    let (name, id, title) = match list {
        UserList::Continue => ("continue-watching", "ContinueWatching", "Se videre"),
        UserList::Bookmarks => ("bookmarks", "Bookmarks", "Min liste"),
    };
    let path = format!("/account/profile/{name}/list?page=1&sub=Registered&segments=drtv%2Coptedin");
    Row { id: id.into(), title: title.into(), kind: RowKind::Landscape, source: Source::User, list: Some(list), next: path.clone(), pages: path, ..Default::default() }
}

/// "Log ud": the first press asks, a second within CONFIRM_MS logs out
pub fn logout_press(until: &mut i64, now: i64) -> bool {
    if now < *until {
        *until = 0;
        return true;
    }
    *until = now + CONFIRM_MS;
    false
}

pub struct AccountScreen {
    model: LoginModel,
    handle: Option<LoginHandle>,
    logged_in: bool,
    name: String,
    name_job: Pending<String>,
    /// When DR gave no name (`ask_due`)
    name_failed: Option<Instant>,
    qr: Option<(String, Qr)>,
    logout_until: i64,
    entry: usize,
    shown: bool,
    seen: String,
}

impl AccountScreen {
    pub fn new() -> AccountScreen {
        AccountScreen {
            model: LoginModel::new(),
            handle: None,
            logged_in: session::logged_in(),
            name: String::new(),
            name_job: Pending::none(),
            name_failed: None,
            qr: None,
            logout_until: 0,
            entry: 0,
            shown: false,
            seen: String::new(),
        }
    }

    fn auth(&self) -> Option<Auth> {
        session::get().map(|s| s.auth.clone())
    }

    fn start_login(&mut self) {
        let Some(auth) = self.auth() else { return };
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
        self.handle = None;
        let Some(auth) = self.auth() else { return };
        self.model.fetching();
        self.handle = Some(auth.begin_login());
    }

    fn press(&mut self, env: &mut Env) {
        if !self.logged_in {
            self.new_code();
            return;
        }
        let Some(&entry) = ENTRIES.get(self.entry) else { return };
        match entry {
            Entry::Content => env.act(Action::Push(Box::new(PageScreen::new("/mit-indhold")))),
            Entry::Bookmarks => env.act(Action::Push(Box::new(GridScreen::new(user_row(UserList::Bookmarks))))),
            Entry::Continue => env.act(Action::Push(Box::new(GridScreen::new(user_row(UserList::Continue))))),
            Entry::Logout => {
                if logout_press(&mut self.logout_until, env.now_ms)
                    && let Some(s) = session::get()
                {
                    s.auth.logout();
                    // The account's LoginChanged event rebuilds the catalogue
                    s.account.login_changed();
                    env.toast(text::LOGGED_OUT);
                }
            }
        }
    }
}

impl Screen for AccountScreen {
    fn show(&mut self, _env: &mut Env) {
        self.shown = true;
        self.logged_in = session::logged_in();
        if !self.logged_in && self.handle.is_none() {
            self.start_login();
        }
    }

    /// Codes are checked only while the page shows
    fn hide(&mut self, _env: &mut Env) {
        self.shown = false;
        self.handle = None;
    }

    fn update(&mut self, env: &mut Env) -> bool {
        let Some(auth) = self.auth() else { return false };
        let logged_in = auth.is_logged_in();
        if logged_in != self.logged_in {
            self.logged_in = logged_in;
            self.name_failed = None;
            self.handle = None;
            if !logged_in && self.shown {
                self.start_login();
            }
        }
        if logged_in {
            self.name = auth.profile_name();
            if self.name.is_empty() && ask_due(self.name_failed, self.name_job.waiting(), Instant::now()) {
                let a = auth.clone();
                self.name_job = env.jobs.run(move |_| Ok(a.load_profile_name()));
            }
            if let Some(Ok(n)) = self.name_job.poll() {
                self.name_failed = n.is_empty().then(Instant::now);
                self.name = n;
            }
        }
        let mut step = Step::Nothing;
        if let Some(h) = &self.handle {
            while let Ok(ev) = h.events.try_recv() {
                step = self.model.event(ev);
            }
        }
        match step {
            Step::LoggedIn => {
                self.handle = None;
                self.logged_in = true;
                // The account's LoginChanged event rebuilds the catalogue and pops a login page
                if let Some(s) = session::get() {
                    s.account.login_changed();
                }
            }
            Step::NewCode => self.new_code(),
            Step::Nothing => {}
        }
        if let Phase::Code { code, .. } = &self.model.phase
            && self.qr.as_ref().is_none_or(|(u, _)| *u != code.uri_complete)
        {
            self.qr = Qr::encode(&code.uri_complete).map(|q| (code.uri_complete.clone(), q));
        }
        let countdown = match &self.model.phase {
            Phase::Code { code, .. } => code.countdown(auth.now()),
            _ => String::new(),
        };
        let sig = format!("{}|{:?}|{}|{}|{}|{}", self.logged_in, self.model.phase, countdown, self.name, self.entry, env.now_ms < self.logout_until);
        let changed = sig != self.seen;
        self.seen = sig;
        changed
    }

    fn key(&mut self, key: Key, env: &mut Env) -> bool {
        let n = if self.logged_in { ENTRIES.len() } else { usize::from(self.model.button().is_some()) };
        match key {
            Key::Enter | Key::Space => {
                self.press(env);
                true
            }
            Key::Left if self.entry > 0 => {
                self.entry -= 1;
                true
            }
            Key::Right if self.entry + 1 < n => {
                self.entry += 1;
                true
            }
            Key::Up => false,
            Key::Left | Key::Right | Key::Down => true,
            Key::Back | Key::Delete => false,
        }
    }

    fn click(&mut self, _row: usize, col: usize, _double: bool, env: &mut Env) {
        self.entry = col;
        self.press(env);
    }

    fn hover(&mut self, _row: usize, col: usize, _env: &mut Env) -> bool {
        let moved = self.entry != col;
        self.entry = col;
        moved
    }

    fn tick_ms(&self) -> u64 {
        if self.handle.is_some() { 500 } else { 1000 }
    }

    fn render(&mut self, ui: &mut Ui) -> AnyElement {
        let body = if self.logged_in { self.render_logged_in(ui) } else { self.render_login(ui) };
        div().size_full().bg(theme::bg()).px(theme::PAD).pt(px(48.0)).child(body).into_any_element()
    }
}

impl AccountScreen {
    fn render_logged_in(&mut self, ui: &mut Ui) -> AnyElement {
        let title = if self.name.is_empty() { text::TITLE_LOGGED_IN.to_string() } else { self.name.clone() };
        let confirming = ui.now_ms < self.logout_until;
        let buttons: Vec<AnyElement> = ENTRIES.iter().enumerate().map(|(i, e)| ui::button(ui, format!("acc-{i}"), entry_label(*e, confirming && *e == Entry::Logout), i == self.entry, 0, i)).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .max_w(px(760.0))
            .child(div().text_size(px(40.0)).font_weight(FontWeight::BOLD).child(title))
            .child(div().text_size(px(19.0)).line_height(px(28.0)).text_color(theme::white(0.8)).child("Du er logget ind med din DR-konto i denne app. Login gemmes, indtil du logger ud."))
            .child(div().pt(px(12.0)).flex().gap(px(12.0)).children(buttons))
            .into_any_element()
    }

    fn render_login(&mut self, ui: &mut Ui) -> AnyElement {
        let now = self.auth().map(|a| a.now()).unwrap_or(0);
        let mut left = div().flex().flex_col().gap(px(16.0)).max_w(px(640.0)).child(div().text_size(px(40.0)).font_weight(FontWeight::BOLD).child(text::TITLE_LOGIN));
        if let Phase::Code { code, .. } = &self.model.phase {
            left = left
                .child(div().text_size(px(20.0)).line_height(px(29.0)).text_color(theme::white(0.85)).child(code.instruction()))
                .child(div().text_size(px(68.0)).font_weight(FontWeight::BOLD).child(spaced(&code.user_code)))
                .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::white(0.6)).child(code.countdown(now)));
        }
        left = left.child(div().text_size(px(18.0)).text_color(theme::white(0.7)).child(self.model.status().to_string()));
        if let Some(label) = self.model.button() {
            left = left.child(div().pt(px(8.0)).flex().child(ui::button(ui, "acc-new", label, true, 0, 0)));
        }
        let qr = self.qr.as_ref().filter(|_| matches!(self.model.phase, Phase::Code { .. })).map(|(_, q)| {
            let n = q.size();
            let dark: Vec<(usize, usize)> = (0..n).flat_map(|r| (0..n).map(move |c| (r, c))).filter(|(r, c)| q.is_dark(*r, *c)).collect();
            let side = 232.0;
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.0))
                .child(
                    div().w(px(side + 28.0)).h(px(side + 28.0)).p(px(14.0)).rounded(px(14.0)).bg(theme::white(1.0)).child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let m = f32::from(bounds.size.width) / n as f32;
                                for (r, c) in &dark {
                                    let origin = point(bounds.origin.x + px(*c as f32 * m), bounds.origin.y + px(*r as f32 * m));
                                    window.paint_quad(fill(Bounds::new(origin, size(px(m + 0.5), px(m + 0.5))), theme::black(1.0)));
                                }
                            },
                        )
                        .size_full(),
                    ),
                )
                .child(div().text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::white(0.6)).child(text::QR_CAPTION))
        });
        div().flex().gap(px(80.0)).child(left).when_some(qr, |d, q| d.child(q)).into_any_element()
    }
}

/// "ABCD1234" as "ABCD 1234" (easier to type over)
fn spaced(code: &str) -> String {
    if code.len() == 8 && code.is_ascii() { format!("{} {}", &code[..4], &code[4..]) } else { code.to_string() }
}

#[cfg(test)]
mod tests {
    use super::{CONFIRM_LOGOUT, Entry, LoginModel, Phase, Step, entry_label, logout_press, spaced, user_row};
    use kanal_core::api::auth::{CONFIRM_MS, DeviceCode, LoginEvent, LoginFailure, text};
    use kanal_core::api::catalog::{Source, UserList};

    fn code(expires_at: i64) -> DeviceCode {
        DeviceCode { device_code: "d".into(), user_code: "ABCD1234".into(), uri: "https://dr.dk/aktiver".into(), uri_complete: "https://dr.dk/aktiver?c=ABCD1234".into(), expires_at, interval_ms: 5000 }
    }

    #[test]
    fn a_code_shows_and_errors_offer_try_again() {
        let mut m = LoginModel::new();
        assert_eq!(m.status(), text::FETCHING);
        assert_eq!(m.button(), None);
        m.event(LoginEvent::Code(code(1_000_000)));
        assert_eq!((m.status(), m.button()), (text::WAITING, Some(text::NEW_CODE)));
        m.event(LoginEvent::Finished(Err(LoginFailure::Denied)));
        assert!(matches!(m.phase, Phase::Failed(_)));
        assert_eq!(m.button(), Some(text::TRY_AGAIN));
        assert_eq!(m.event(LoginEvent::Finished(Ok(()))), Step::LoggedIn);
    }

    #[test]
    fn an_expired_code_gives_a_new_one_with_a_note() {
        let mut m = LoginModel::new();
        m.event(LoginEvent::Code(code(1_000_000)));
        assert_eq!(m.event(LoginEvent::Finished(Err(LoginFailure::Expired))), Step::NewCode);
        m.event(LoginEvent::Code(code(2_000_000)));
        assert_eq!(m.status(), text::OLD_CODE);
    }

    #[test]
    fn a_code_is_reused_while_it_has_over_a_minute_left() {
        let mut m = LoginModel::new();
        m.event(LoginEvent::Code(code(10 * 60_000)));
        assert!(m.reusable(0).is_some());
        assert!(m.reusable(10 * 60_000).is_none());
    }

    #[test]
    fn logout_asks_twice_and_lists_are_the_users() {
        let mut until = 0;
        assert!(!logout_press(&mut until, 1000));
        assert!(logout_press(&mut until, 1000 + CONFIRM_MS - 1));
        assert!(!logout_press(&mut until, 99_999));
        assert_eq!(entry_label(Entry::Logout, true), CONFIRM_LOGOUT);
        let row = user_row(UserList::Bookmarks);
        assert_eq!((row.source, row.title.as_str()), (Source::User, "Min liste"));
        assert!(row.next.contains("/account/profile/bookmarks/list?page=1"));
        assert_eq!(spaced("ABCD1234"), "ABCD 1234");
    }
}
