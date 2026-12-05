//! Where the TV app keeps its data (the core takes the directory as an argument, `session::init`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kanal_core::api::store::{self, legacy};

/// Where the app keeps its data: `KANAL_DATA_DIR`, else `/media/developer/dk.kanal.tv-data` (the TV's persistent,
/// world-writable ext4 partition where other homebrew apps keep their `<appid>-data` dirs), else
/// `$HOME/.local/share/kanal-tv`, else the temp dir. On the TV the app runs as a jailed user that cannot write `$HOME`.
///
/// The first time (while the dir has no store.json) the newest earlier home of the data is copied in
/// (`store::adopt_legacy_dir`; the old dirs are left as they are): the 0.10 builds' dir on the persistent partition
/// (`legacy::TV_MEDIA_DIR`), their temp dir (before 0.10.1, lost at every reboot), their `$HOME/.local/share` dir, and
/// Bolli DR's (`$HOME/.local/share/bolli-dr-native`). The store renames the old keys when it opens.
pub fn data_dir() -> PathBuf {
    data_dir_from(std::env::var_os("KANAL_DATA_DIR"), std::env::var_os("HOME"), Path::new(MEDIA_DEVELOPER), &std::env::temp_dir())
}

/// The TV's persistent partition for homebrew apps
const MEDIA_DEVELOPER: &str = "/media/developer";
/// The data dir there
const MEDIA_DIR: &str = "dk.kanal.tv-data";
/// The data dir under `$HOME/.local/share` and the temp dir (hosts)
const DIR: &str = "kanal-tv";

fn data_dir_from(env_dir: Option<OsString>, home: Option<OsString>, media: &Path, temp: &Path) -> PathBuf {
    let share = home.filter(|d| !d.is_empty()).map(|h| PathBuf::from(h).join(".local/share"));
    let mut candidates = Vec::new();
    if let Some(dir) = env_dir.filter(|d| !d.is_empty()) {
        candidates.push(PathBuf::from(dir));
    }
    // Only on the TV (the partition exists there): never create it on a host
    if media.is_dir() {
        candidates.push(media.join(MEDIA_DIR));
    }
    if let Some(share) = &share {
        candidates.push(share.join(DIR));
    }
    candidates.push(temp.join(DIR));
    let dir = store::pick_data_dir(&candidates);
    // Earlier homes of the data, newest first: the first one with a store.json is copied (once, while `dir` has none)
    let mut old: Vec<PathBuf> = Vec::new();
    if media.is_dir() {
        old.push(media.join(legacy::TV_MEDIA_DIR));
    }
    old.push(temp.join(legacy::TV_DIR));
    if let Some(share) = &share {
        old.push(share.join(legacy::TV_DIR));
        old.push(share.join(legacy::TV_BOLLI_DIR));
    }
    for from in old.iter().filter(|o| **o != dir) {
        match store::adopt_legacy_dir(&dir, from) {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => crate::log(&format!("store: cannot copy the data from {}: {e}", from.display())),
        }
    }
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanal_core::api::store::keys;
    use kanal_core::api::store::testutil::tempdir;
    use kanal_core::api::store::{PREFIX, Store};
    use std::fs;

    fn session(refresh: &str) -> String {
        format!(r#"{{"refreshToken": "{refresh}", "profileId": "p"}}"#)
    }

    #[test]
    fn bolli_dr_login_and_settings_move_to_the_new_dir() {
        let home = tempdir("tv-home");
        let old = home.join(".local/share").join(legacy::TV_BOLLI_DIR);
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("store.json"), format!(r#"{{"bolli.v1.session": {}, "bolli.v1.remote": "gtv"}}"#, session("tv-r"))).unwrap();
        fs::write(old.join("keys.json"), r#"{"1": "red"}"#).unwrap();
        let dir = data_dir_from(None, Some(home.clone().into()), &home.join("no-media"), &home.join("tmp"));
        assert_eq!(dir, home.join(".local/share/kanal-tv"));
        assert_eq!(fs::read(dir.join("keys.json")).unwrap(), fs::read(old.join("keys.json")).unwrap());
        let s = Store::open(dir.join("store.json"));
        assert_eq!(s.load_value(keys::SESSION).unwrap()["refreshToken"], "tv-r");
        assert_eq!(s.load::<String>(keys::REMOTE).as_deref(), Some("gtv"));
        let raw = fs::read_to_string(dir.join("store.json")).unwrap();
        assert!(raw.contains(&format!("{PREFIX}session")) && !raw.contains("bolli.v1."), "{raw}");
        // The old directory is left as it was
        assert!(fs::read_to_string(old.join("store.json")).unwrap().contains("bolli.v1.session"));
        // Later starts keep the new store (a logout there is not undone by the old copy)
        s.remove(keys::SESSION);
        assert_eq!(data_dir_from(None, Some(home.clone().into()), &home.join("no-media"), &home.join("tmp")), dir);
        assert!(Store::open(dir.join("store.json")).load_value(keys::SESSION).is_none());
    }

    #[test]
    fn the_env_dir_wins_and_also_gets_the_old_data() {
        let home = tempdir("tv-home-env");
        let old = home.join(".local/share").join(legacy::TV_BOLLI_DIR);
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("store.json"), r#"{"bolli.v1.quality": "720"}"#).unwrap();
        let env = home.join("elsewhere");
        let dir = data_dir_from(Some(env.clone().into()), Some(home.clone().into()), &home.join("no-media"), &home.join("tmp"));
        assert_eq!(dir, env);
        assert_eq!(Store::open(dir.join("store.json")).load::<String>(keys::QUALITY).as_deref(), Some("720"));
    }

    #[test]
    fn a_fresh_install_starts_empty() {
        let home = tempdir("tv-home-fresh");
        let dir = data_dir_from(None, Some(home.clone().into()), &home.join("no-media"), &home.join("tmp"));
        assert_eq!(dir, home.join(".local/share/kanal-tv"));
        assert!(!dir.join("store.json").exists());
    }

    /// The TV after the rename: Kanal installs beside the 0.10 app, whose login and settings are in its dir on the
    /// persistent partition; older copies (temp dir, Bolli DR's) are still around and must not win
    #[test]
    fn on_the_tv_the_0_10_apps_data_moves_to_kanals_dir() {
        let home = tempdir("tv-home-rename");
        let (media, temp) = (home.join("media-developer"), home.join("tmp"));
        let prev = media.join(legacy::TV_MEDIA_DIR);
        fs::create_dir_all(prev.join("cache")).unwrap();
        let old = legacy::PREFIX;
        fs::write(prev.join("store.json"), format!(r#"{{"{old}session": {}, "{old}quality": "540", "{old}okOnEpisode": "page"}}"#, session("newest"))).unwrap();
        fs::write(prev.join("keys.json"), r#"{"2": "green"}"#).unwrap();
        fs::write(prev.join("cache/x"), b"x").unwrap();
        // Older homes with older logins
        let tmp_dir = temp.join(legacy::TV_DIR);
        fs::create_dir_all(&tmp_dir).unwrap();
        fs::write(tmp_dir.join("store.json"), format!(r#"{{"{old}session": {}}}"#, session("tmp"))).unwrap();
        let bolli = home.join(".local/share").join(legacy::TV_BOLLI_DIR);
        fs::create_dir_all(&bolli).unwrap();
        fs::write(bolli.join("store.json"), format!(r#"{{"bolli.v1.session": {}}}"#, session("bolli"))).unwrap();
        let before = fs::read(prev.join("store.json")).unwrap();

        let dir = data_dir_from(None, Some(home.clone().into()), &media, &temp);
        assert_eq!(dir, media.join("dk.kanal.tv-data"));
        let s = Store::open(dir.join("store.json"));
        assert_eq!(s.load_value(keys::SESSION).unwrap()["refreshToken"], "newest");
        assert_eq!(s.load::<String>(keys::QUALITY).as_deref(), Some("540"));
        assert_eq!(s.load::<String>(keys::OK_ON_EPISODE).as_deref(), Some("page"));
        assert_eq!(fs::read(dir.join("keys.json")).unwrap(), b"{\"2\": \"green\"}");
        assert_eq!(fs::read(dir.join("cache/x")).unwrap(), b"x");
        let raw = fs::read_to_string(dir.join("store.json")).unwrap();
        assert!(raw.contains("\"kanal.v1.session\"") && !raw.contains(old), "{raw}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir.join("store.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // The 0.10 app's dir is untouched (that app still runs with it, and can be gone back to)
        assert_eq!(fs::read(prev.join("store.json")).unwrap(), before);
        // A later start keeps Kanal's copy: a logout is not undone by any old dir
        s.remove(keys::SESSION);
        assert_eq!(data_dir_from(None, Some(home.clone().into()), &media, &temp), dir);
        assert!(Store::open(dir.join("store.json")).load_value(keys::SESSION).is_none());
    }

    #[test]
    fn on_the_tv_without_the_0_10_dir_the_temp_copy_is_taken() {
        let home = tempdir("tv-home-media");
        let (media, temp) = (home.join("media-developer"), home.join("tmp"));
        fs::create_dir_all(&media).unwrap();
        // Before 0.10.1 the jailed app could not write $HOME and kept everything in the temp dir
        let tmp_dir = temp.join(legacy::TV_DIR);
        fs::create_dir_all(&tmp_dir).unwrap();
        fs::write(tmp_dir.join("store.json"), format!(r#"{{"{}session": {}}}"#, legacy::PREFIX, session("tv-r"))).unwrap();
        let dir = data_dir_from(None, Some(home.clone().into()), &media, &temp);
        assert_eq!(dir, media.join(MEDIA_DIR));
        assert_eq!(Store::open(dir.join("store.json")).load_value(keys::SESSION).unwrap()["refreshToken"], "tv-r");
        // A later start keeps the persistent copy (a logout there is not undone by the temp dir)
        Store::open(dir.join("store.json")).remove(keys::SESSION);
        assert_eq!(data_dir_from(None, Some(home.clone().into()), &media, &temp), dir);
        assert!(Store::open(dir.join("store.json")).load_value(keys::SESSION).is_none());
    }

    #[test]
    fn on_a_host_the_0_10_home_dir_is_taken() {
        let home = tempdir("tv-home-share");
        let prev = home.join(".local/share").join(legacy::TV_DIR);
        fs::create_dir_all(&prev).unwrap();
        fs::write(prev.join("store.json"), format!(r#"{{"{}theme": "standard"}}"#, legacy::PREFIX)).unwrap();
        let dir = data_dir_from(None, Some(home.clone().into()), &home.join("no-media"), &home.join("tmp"));
        assert_eq!(dir, home.join(".local/share/kanal-tv"));
        assert_eq!(Store::open(dir.join("store.json")).load::<String>(keys::THEME).as_deref(), Some("standard"));
    }
}
