//! Where the store (login, settings, resume positions) lives: ~/Library/Application Support/dk.kanal.desktop on
//! macOS, ~/.local/share/dk.kanal.desktop on Linux. The first time, the directory of the app's newest earlier name
//! is copied there (`store::adopt_legacy_dir`, the old one left in place): the 0.8 builds' (`legacy::DESKTOP_ID`),
//! else Bolli DR's (org.bolli.dr.desktop). The store renames their keys when it opens.
//!
//! The login was sealed by that app with the key in its own keychain item (service = its bundle id), so it comes
//! along only where reading that item asks nothing:
//! - Linux: the Secret Service hands any item of the unlocked login collection to any app of the session. The old
//!   key (read only, never written) opens the login, which goes into the new store and is sealed with this app's key
//!   at start (`Store::use_sealer`).
//! - macOS: never read. The Keychain asks for the login password before another bundle id (same Team ID) may read
//!   the item (checked with a signed probe: SecurityAgent's "… wants to use your confidential information stored in
//!   …"). The sealed login is dropped at the copy with one log line, and the user logs in once more under Konto.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kanal_core::api::safe_storage::SafeStorage;
use kanal_core::api::store::{self, SEALED_SUFFIX, Sealer, SecretStore, Store, keys, legacy};
use serde_json::Value;

pub fn data_dir() -> PathBuf {
    data_dir_in(&dirs::data_dir().unwrap_or_else(std::env::temp_dir), old_keychain)
}

/// The keychain an earlier name kept its Safe Storage key in, when this app may read it without a prompt (Linux);
/// None on macOS (see the top)
fn old_keychain(service: &str) -> Option<Arc<dyn SecretStore>> {
    if cfg!(target_os = "linux") { Some(Arc::new(crate::secrets::Keychain::new(service))) } else { None }
}

/// `<base>/dk.kanal.desktop`, with the newest earlier name's data copied in the first time. `old_keychain`: the
/// keychain of an earlier bundle id, if it may be read (None: its sealed login is not carried over).
pub fn data_dir_in(base: &Path, old_keychain: impl Fn(&str) -> Option<Arc<dyn SecretStore>>) -> PathBuf {
    let dir = base.join(crate::APP_ID);
    for old_id in [legacy::DESKTOP_ID, legacy::DESKTOP_BOLLI_ID] {
        let old = base.join(old_id);
        match store::adopt_legacy_dir(&dir, &old) {
            Ok(true) => {
                carry_login(&dir, old_id, old_keychain(old_id));
                break;
            }
            Ok(false) => {}
            Err(e) => kanal_core::log(&format!("store: cannot copy the data from {}: {e}", old.display())),
        }
    }
    dir
}

/// The copied store's sealed login (`kanal.v1.session_enc` once renamed), sealed by `old_id` with the key in its
/// own keychain item: opened with that key and kept in plaintext for the start to seal again, or dropped (it could
/// never open with this app's key) with one log line.
fn carry_login(dir: &Path, old_id: &str, keychain: Option<Arc<dyn SecretStore>>) {
    let store = Store::open(dir.join("store.json"));
    let sealed_key = format!("{}{SEALED_SUFFIX}", keys::SESSION);
    let Some(sealed) = store.load_value(&sealed_key) else { return };
    let opened = (|| {
        let keychain = keychain.ok_or_else(|| {
            "it is sealed with the key in that app's own Keychain item, which this app does not read (macOS would ask \
             for the login password)"
                .to_string()
        })?;
        let safe = SafeStorage::existing_in(keychain.as_ref())?.ok_or_else(|| format!("no key of {old_id} in {}", keychain.name()))?;
        let text = safe.open(keys::SESSION, sealed.as_str().ok_or("not a string")?)?;
        serde_json::from_str::<Value>(&text).map_err(|e| format!("not JSON ({e})"))
    })();
    store.remove(&sealed_key);
    match opened {
        Ok(login) => {
            store.save(keys::SESSION, &login);
            kanal_core::log(&format!("store: the login of {old_id} carried over (opened with its own Safe Storage key, read only)"));
        }
        Err(why) => kanal_core::log(&format!("store: the login of {old_id} is not carried over ({why}): log in once more under Konto")),
    }
}

#[cfg(test)]
mod tests {
    use super::data_dir_in;
    use kanal_core::api::safe_storage::SafeStorage;
    use kanal_core::api::store::testutil::{MemorySecrets, tempdir};
    use kanal_core::api::store::{SecretStore, Sealer, Store, keys, legacy};
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    fn no_keychain(_: &str) -> Option<Arc<dyn SecretStore>> {
        None
    }

    fn raw(dir: &Path) -> String {
        fs::read_to_string(dir.join("store.json")).unwrap()
    }

    #[test]
    fn bolli_dr_data_moves_under_the_new_bundle_id() {
        let base = tempdir("desk-base");
        let old = base.join(legacy::DESKTOP_BOLLI_ID);
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("store.json"), r#"{"bolli.v1.quality": "720", "bolli.v1.okOnEpisode": "page", "bolli.v1.session_enc": "v1:00"}"#).unwrap();
        let dir = data_dir_in(&base, no_keychain);
        assert_eq!(dir, base.join("dk.kanal.desktop"));
        let s = Store::open(dir.join("store.json"));
        assert_eq!(s.load::<String>(keys::QUALITY).as_deref(), Some("720"));
        assert_eq!(s.load::<String>(keys::OK_ON_EPISODE).as_deref(), Some("page"));
        // The sealed login that can never open is gone (no "does not open" at every start)
        let text = raw(&dir);
        assert!(text.contains("kanal.v1.quality") && !text.contains("bolli.v1.") && !text.contains("session"), "{text}");
        // The old directory stays as it was; a second start copies nothing
        assert!(fs::read_to_string(old.join("store.json")).unwrap().contains("bolli.v1.session_enc"));
        s.save(keys::QUALITY, &"1080");
        data_dir_in(&base, no_keychain);
        assert_eq!(Store::open(dir.join("store.json")).load::<String>(keys::QUALITY).as_deref(), Some("1080"));
    }

    /// macOS after the rename: the 0.8 app's data (newer than Bolli DR's, both present) comes along, its sealed
    /// login does not, and its keychain is never asked
    #[test]
    fn the_0_8_apps_data_moves_and_on_macos_its_login_is_dropped() {
        let base = tempdir("desk-rename-mac");
        let prev = base.join(legacy::DESKTOP_ID);
        fs::create_dir_all(prev.join("openh264")).unwrap();
        let p = legacy::PREFIX;
        let old_store = format!(r#"{{"{p}session_enc": "v1:00", "{p}quality": "540", "{p}keychainSessionChecked": true, "{p}seriesAt": {{"s": "2"}}}}"#);
        fs::write(prev.join("store.json"), &old_store).unwrap();
        fs::write(prev.join("openh264/lib"), b"lib").unwrap();
        let bolli = base.join(legacy::DESKTOP_BOLLI_ID);
        fs::create_dir_all(&bolli).unwrap();
        fs::write(bolli.join("store.json"), r#"{"bolli.v1.quality": "720"}"#).unwrap();
        let asked = std::sync::Mutex::new(Vec::new());
        let dir = data_dir_in(&base, |id: &str| {
            asked.lock().unwrap().push(id.to_string());
            None
        });
        assert_eq!(*asked.lock().unwrap(), [legacy::DESKTOP_ID]);
        let s = Store::open(dir.join("store.json"));
        assert_eq!(s.load::<String>(keys::QUALITY).as_deref(), Some("540"));
        assert_eq!(s.load_value("seriesAt").unwrap()["s"], "2");
        assert_eq!(s.load_value(keys::SESSION), None);
        assert_eq!(fs::read(dir.join("openh264/lib")).unwrap(), b"lib");
        let text = raw(&dir);
        assert!(!text.contains("session") && !text.contains(p), "{text}");
        assert_eq!(fs::read_to_string(prev.join("store.json")).unwrap(), old_store);
    }

    /// Linux after the rename: the old key (read only) opens the login; the new store gets it in plaintext and the
    /// start seals it with Kanal's own key
    #[test]
    fn on_linux_the_0_8_apps_login_comes_along_and_is_sealed_again() {
        let base = tempdir("desk-rename-linux");
        let prev = base.join(legacy::DESKTOP_ID);
        fs::create_dir_all(&prev).unwrap();
        let old_keys = Arc::new(MemorySecrets::default());
        let old_key = SafeStorage::from_keychain(old_keys.as_ref()).unwrap();
        let login = serde_json::json!({"refreshToken": "rt", "profileId": "p", "name": "N"});
        let sealed = old_key.seal(keys::SESSION, &login.to_string()).unwrap();
        fs::write(prev.join("store.json"), serde_json::json!({format!("{}session_enc", legacy::PREFIX): sealed}).to_string()).unwrap();
        // Read only: a write to the old keychain would fail the copy
        old_keys.refuse_writes.store(true, Ordering::SeqCst);
        old_keys.refuse_deletes.store(true, Ordering::SeqCst);
        let item = old_keys.value(kanal_core::api::safe_storage::KEY_ITEM);
        let held = old_keys.clone();
        let dir = data_dir_in(&base, move |id: &str| (id == legacy::DESKTOP_ID).then(|| held.clone() as Arc<dyn SecretStore>));
        assert_eq!(old_keys.value(kanal_core::api::safe_storage::KEY_ITEM), item);
        let s = Store::open(dir.join("store.json"));
        assert_eq!(s.load_value(keys::SESSION), Some(login.clone()));
        // The start: sealed with Kanal's own key (a keychain of its own), no plaintext left
        let new_keys = Arc::new(MemorySecrets::default());
        kanal_core::api::safe_storage::use_in(&s, new_keys.clone()).unwrap();
        let text = raw(&dir);
        assert!(text.contains("kanal.v1.session_enc") && !text.contains("refreshToken") && !text.contains("\"kanal.v1.session\""), "{text}");
        let next = Store::open(dir.join("store.json"));
        kanal_core::api::safe_storage::use_in(&next, new_keys).unwrap();
        assert_eq!(next.load_value(keys::SESSION), Some(login));
    }

    #[test]
    fn on_linux_a_missing_old_key_drops_the_login_and_keeps_the_rest() {
        let base = tempdir("desk-rename-nokey");
        let prev = base.join(legacy::DESKTOP_ID);
        fs::create_dir_all(&prev).unwrap();
        fs::write(prev.join("store.json"), format!(r#"{{"{p}session_enc": "v1:00", "{p}theme": "standard"}}"#, p = legacy::PREFIX)).unwrap();
        let empty = Arc::new(MemorySecrets::default());
        let dir = data_dir_in(&base, move |_: &str| Some(empty.clone() as Arc<dyn SecretStore>));
        let s = Store::open(dir.join("store.json"));
        assert_eq!(s.load_value(keys::SESSION), None);
        assert_eq!(s.load::<String>(keys::THEME).as_deref(), Some("standard"));
        assert!(!raw(&dir).contains("session"));
    }

    #[test]
    fn a_fresh_install_starts_empty() {
        let base = tempdir("desk-fresh");
        let dir = data_dir_in(&base, no_keychain);
        assert_eq!(dir, base.join("dk.kanal.desktop"));
        assert!(!dir.join("store.json").exists());
    }
}
