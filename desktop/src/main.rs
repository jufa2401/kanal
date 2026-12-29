//! Kanal for the desktop: a GPUI app for macOS, Wayland Linux and (experimental) Windows, on the shared kanal-core
//! (DR's API, the screens' models, the store and the login).

// Windows release builds open no console window beside the app (the log goes to a file then: see
// `log_to_file_when_opened_from_explorer`); a debug build keeps its console
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod audio;
mod chrome;
mod cli;
mod codec;
mod datadir;
mod decoder;
mod display;
mod lists;
mod media;
mod nav;
mod panel;
mod player;
mod screens;
mod secrets;
mod theme;
mod ui;

use gpui_kit::*;

/// The app's id: the macOS bundle id and data directory, the Wayland app_id
pub const APP_ID: &str = "dk.kanal.desktop";

gpui_kit::actions!(kanal, [Quit, ToggleFullScreen, TogglePip, Minimize, Hide, HideOthers, ShowAll]);

// The speaker button's icons (Lucide, from gpui-kit's bundle; its default set has none of them)
gpui_kit::assets::icon_assets!(ExtraIcons, [Volume1, Volume2, VolumeX]);

/// gpui-kit's default icons and the app's extras
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// The menu bar (the app menu is titled by the bundle's name, "Kanal") and its key bindings. ⌃⌘F is the Mac's
/// full-screen key; ⌘F stays as the app's old one (the first binding is the one the menu shows).
fn set_up_menus(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    // A menu's action runs while GPUI updates the active window, so the window is changed after that (deferred)
    cx.on_action(|_: &ToggleFullScreen, cx| {
        cx.defer(|cx| {
            if let Some(w) = cx.active_window().or_else(|| cx.windows().into_iter().next()) {
                let _ = w.update(cx, |_, window, _| window.toggle_fullscreen());
            }
        });
    });
    cx.on_action(|_: &TogglePip, cx| {
        cx.defer(|cx| {
            if let Some(w) = cx.windows().into_iter().find_map(|w| w.downcast::<app::KanalApp>()) {
                let _ = w.update(cx, |app, _, cx| app.toggle_pip(cx));
            }
        });
    });
    cx.on_action(|_: &Minimize, cx| {
        cx.defer(|cx| {
            if let Some(w) = cx.active_window() {
                let _ = w.update(cx, |_, window, _| window.minimize_window());
            }
        });
    });
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        KeyBinding::new("cmd-f", ToggleFullScreen, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
    ]);
    // Linux and Windows: `cmd` is the Super/Windows key there; F11 and Ctrl+Q are what GNOME, KDE and Windows apps use
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    cx.bind_keys([KeyBinding::new("f11", ToggleFullScreen, None), KeyBinding::new("ctrl-q", Quit, None)]);
    cx.set_menus(vec![
        Menu::new("Kanal").items([
            MenuItem::os_submenu("Tjenester", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Skjul Kanal", Hide),
            MenuItem::action("Skjul andre", HideOthers),
            MenuItem::action("Vis alle", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Afslut Kanal", Quit),
        ]),
        Menu::new("Vindue").items([
            MenuItem::action("Minimer", Minimize),
            MenuItem::separator(),
            MenuItem::action("Fuld skærm til/fra", ToggleFullScreen),
            MenuItem::action("Billede i billede", TogglePip),
        ]),
    ]);
}

fn log_line(line: &str) {
    eprintln!("kanal-core: {line}");
}

fn main() {
    // First, while this is the only thread: GStreamer's environment (Windows' bundled runtime)
    player::prepare_runtime();
    let opts = match cli::parse(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("kanal: {e}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    if opts.help {
        print!("{}", cli::USAGE);
        return;
    }
    #[cfg(unix)]
    log_to_file_when_opened_from_finder();
    #[cfg(target_os = "windows")]
    log_to_file_when_opened_from_explorer();
    kanal_core::set_log_hook(log_line);
    // DR's login sealed in store.json (AES-256-GCM) under a key the OS keychain holds (`secrets`, README "Login"); no
    // key: the login stays in the 0600 file in plaintext
    // Where the store lives (`datadir`: an earlier name's data copied in the first time)
    let data_dir = datadir::data_dir();
    kanal_core::session::init_with_keychain(&data_dir, secrets::for_this_os(APP_ID));
    // The scrub preview's decoder (`codec`): a distribution build loads Cisco's library here if the user switched it on
    codec::start(&data_dir);
    if opts.check_login_store {
        std::process::exit(match secrets::check_login_store(&data_dir, APP_ID) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("kanal: login store check failed: {e}");
                1
            }
        });
    }
    // GPUI decodes WebP; --jpg asks for JPEG (the schedules' pictures follow)
    kanal_core::api::catalog::set_webp(!opts.jpg);

    gpui_kit::platform::application().with_assets(AppAssets).run(move |cx: &mut App| {
        gpui_kit::init(cx);
        set_up_menus(cx);
        let bounds = Bounds::centered(None, size(px(opts.width), px(opts.height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // Windows keeps its own title bar: a transparent one hides it there, and the app would have to mark its own
            // caption and buttons for Windows' hit test (GPUI's WindowControlArea), which chrome.rs does not do yet
            titlebar: Some(TitlebarOptions {
                title: Some("Kanal".into()),
                appears_transparent: !cfg!(target_os = "windows"),
                ..Default::default()
            }),
            app_id: Some(APP_ID.into()),
            window_min_size: Some(size(px(800.0), px(450.0))),
            // Transparent: the video sits under GPUI's surface and shows where the app paints nothing
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        // Not gpui_kit::open_window: its Root may paint a background over the video hole.
        // Opening is asynchronous since gpui-pre 0.3.16 (official gpui 0.3.0 too); the task must run to the end (dropping it cancels the window).
        let opening = cx.open_window(options, move |window, cx| cx.new(|cx| app::KanalApp::new(opts, window, cx)));
        cx.spawn(async move |cx| {
            if let Err(e) = opening.await {
                eprintln!("kanal: cannot open a window ({e})");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// Opened from the Dock or Finder, stderr is /dev/null; opened from a Linux desktop's launcher it is the journal's
/// socket. The log is then written to a file (the previous run's is kept as `.1.log`): macOS
/// `~/Library/Logs/Kanal/kanal.log`, Linux `$XDG_STATE_HOME/<APP_ID>/kanal.log`
/// (`~/.local/state/…`). A terminal, a pipe or a file (scripts and tests capturing the log) keep it.
#[cfg(unix)]
fn log_to_file_when_opened_from_finder() {
    if !stderr_is_dev_null() && !(cfg!(target_os = "linux") && stderr_is_socket()) {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else { return };
    let home = std::path::Path::new(&home);
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Logs/Kanal")
    } else {
        dirs::state_dir().unwrap_or_else(|| home.join(".local/state")).join(APP_ID)
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("kanal.log");
    let _ = std::fs::rename(&path, dir.join("kanal.1.log"));
    let Ok(file) = std::fs::File::create(&path) else { return };
    use std::os::fd::AsRawFd;
    // SAFETY: both descriptors are open; dup2 makes stderr (and stdout) a copy of the log file's, which `file`
    // may then close
    unsafe {
        libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO);
        libc::dup2(file.as_raw_fd(), libc::STDOUT_FILENO);
    }
}

/// Whether stderr is the null device (what launchd gives an app opened from the Dock or Finder)
#[cfg(unix)]
fn stderr_is_dev_null() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(null) = std::fs::metadata("/dev/null") else { return false };
    // SAFETY: stat is a plain C struct of integers, for which all zeros is a valid value
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is a valid stat to write to; a closed descriptor only makes fstat fail
    if unsafe { libc::fstat(libc::STDERR_FILENO, &mut st) } != 0 {
        return false;
    }
    st.st_rdev as u64 == null.rdev() && (st.st_mode & libc::S_IFMT) == libc::S_IFCHR
}

/// Whether stderr is a socket (systemd's journal: what GNOME gives an app started from its launcher)
#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn stderr_is_socket() -> bool {
    // SAFETY: stat is a plain C struct of integers, for which all zeros is a valid value
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is a valid stat to write to; a closed descriptor only makes fstat fail
    unsafe { libc::fstat(libc::STDERR_FILENO, &mut st) == 0 && (st.st_mode & libc::S_IFMT) == libc::S_IFSOCK }
}

/// Windows: a release build has no console (`windows_subsystem`), so opened from Explorer or the Start menu it has no
/// stderr; the log then goes to `%LOCALAPPDATA%\dk.kanal.desktop\kanal.log` (the previous run's kept as
/// `kanal.1.log`). Rust's stderr and stdout look the handle up on every write, so pointing the process's standard
/// handles at the file is enough. A redirected stderr (`kanal.exe 2> log.txt`) or a debug build's console keeps it.
#[cfg(target_os = "windows")]
fn log_to_file_when_opened_from_explorer() {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    // SAFETY: GetStdHandle only reads the process's standard handle
    let current = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if !current.is_null() && current != INVALID_HANDLE_VALUE {
        return;
    }
    let Some(dir) = dirs::data_local_dir().map(|d| d.join(APP_ID)) else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("kanal.log");
    let _ = std::fs::rename(&path, dir.join("kanal.1.log"));
    let Ok(file) = std::fs::File::create(&path) else { return };
    // The handle stays open for the process's life (never closed: stderr and stdout use it)
    let handle = file.into_raw_handle();
    // SAFETY: `handle` is an open file handle that is never closed
    unsafe {
        SetStdHandle(STD_ERROR_HANDLE, handle);
        SetStdHandle(STD_OUTPUT_HANDLE, handle);
    }
}

#[cfg(test)]
mod tests {
    use super::APP_ID;

    /// One id everywhere: the Wayland app_id (GNOME matches the window to its launcher by StartupWMClass), the macOS
    /// bundle id (the packager's identifier); scripts/install-linux.sh reads APP_ID from this file
    #[test]
    fn the_app_id_is_the_same_everywhere() {
        let wm_class = format!("StartupWMClass={APP_ID}");
        assert!(include_str!("../packaging/linux/kanal.desktop").lines().any(|l| l == wm_class), "packaging/linux: {wm_class}");
        let identifier = format!("identifier = \"{APP_ID}\"");
        assert!(include_str!("../Cargo.toml").lines().any(|l| l == identifier), "Cargo.toml: {identifier}");
    }
}
