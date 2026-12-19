//! The OS keychain (kanal-core's `SecretStore`) through the `keyring` crate: the login keychain on macOS (generic
//! passwords, service `dk.kanal.desktop`), the Secret Service on Linux (GNOME Keyring, KWallet), the Credential
//! Manager on Windows (generic credentials, `keyring`'s Windows store; not tried on a real Windows machine yet).
//!
//! It holds one item, account `safe-storage-key`: the random 256-bit key that seals DR's login in store.json
//! (kanal-core `api::safe_storage`, Chrome's "Safe Storage" pattern). The app makes it once and then only reads it.
//! On macOS that is all a later build may do: an update (same Team ID, another cdhash) reads an earlier build's item
//! without a prompt, but changing or deleting it fails with errSecInvalidOwnerEdit ("Ugyldigt forsøg på at skifte
//! ejer af dette emne", checked on an M1 Mac mini), so the login itself, renewed hourly and removed at logout, cannot live
//! there. Builds before 0.5.2 kept the login in an item `session` (Linux; macOS experiments): it is moved into the
//! file once and deleted if the keychain allows (kanal-core `Store::use_sealer`).

use std::path::Path;
use std::sync::Arc;

use kanal_core::api::safe_storage;
use kanal_core::api::store::{SecretStore, Store, keys};
use keyring::{Entry, Error};
use serde_json::Value;

/// The keychain the app uses on this OS (None: the login stays in store.json in plaintext)
pub fn for_this_os(service: &str) -> Option<Arc<dyn SecretStore>> {
    // Linux: GNOME Keyring's login collection (checked on a Linux PC with `--check-login-store`). A locked
    // collection makes the Secret Service ask for the password in a dialog. Windows: the user's Credential Manager
    if cfg!(any(target_os = "linux", target_os = "macos", target_os = "windows")) { Some(Arc::new(Keychain::new(service))) } else { None }
}

pub struct Keychain {
    service: String,
}

impl Keychain {
    pub fn new(service: &str) -> Keychain {
        Keychain { service: service.to_string() }
    }

    fn entry(&self, key: &str) -> Result<Entry, String> {
        Entry::new(&self.service, key).map_err(|e| e.to_string())
    }
}

impl SecretStore for Keychain {
    fn name(&self) -> String {
        if cfg!(target_os = "macos") {
            "the macOS Keychain".into()
        } else if cfg!(target_os = "windows") {
            "the Windows Credential Manager".into()
        } else {
            "the Secret Service".into()
        }
    }

    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match self.entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.entry(key)?.set_password(value).map_err(|e| e.to_string())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// `--check-login-store`: what a token renewal, Log ud and a new login do to the saved login, on the real store and
/// keychain (the started app's: `session::init_with_keychain` has run), each step read back by a fresh store as the
/// next start would. Ends with the login it began with (none: none). Prints the steps, never the tokens.
pub fn check_login_store(data_dir: &Path, service: &str) -> Result<(), String> {
    let path = data_dir.join("store.json");
    let store = kanal_core::session::store();
    let sealer = store.sealer_name().ok_or("the login is not sealed (no Safe Storage key: see the log)")?;
    println!("sealed: {sealer}");
    let next_start = || -> Result<Option<Value>, String> {
        let fresh = Store::open(&path);
        safe_storage::use_in(&fresh, Arc::new(Keychain::new(service)))?;
        let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        if raw.contains("\"kanal.v1.session\"") {
            return Err("a plaintext login is in store.json".into());
        }
        Ok(fresh.load_value(keys::SESSION))
    };
    let start = store.load_value(keys::SESSION);
    println!("start: {}", if start.is_some() { "a saved login, opened" } else { "no saved login (a stand-in one is used)" });
    let base = start.clone().unwrap_or_else(|| serde_json::json!({"refreshToken": "check", "profileId": "check", "name": "check"}));
    let mut renewed = base.clone();
    let token = renewed.get("refreshToken").and_then(Value::as_str).unwrap_or_default().to_string();
    renewed.as_object_mut().ok_or("the saved login is not an object")?.insert("refreshToken".into(), format!("{token}-renewed").into());
    store.save(keys::SESSION, &renewed);
    if next_start()? != Some(renewed) {
        return Err("renewal: the next start does not see the renewed login".into());
    }
    println!("renewal: sealed, read back by a fresh store");
    store.remove(keys::SESSION);
    if next_start()?.is_some() {
        return Err("logout: the next start still sees a login".into());
    }
    println!("logout: removed, a fresh store sees no login");
    store.save(keys::SESSION, &base);
    if next_start()? != Some(base) {
        return Err("login: the next start does not see the new login".into());
    }
    println!("login: sealed, read back by a fresh store");
    if start.is_none() {
        store.remove(keys::SESSION);
    }
    println!("ok");
    Ok(())
}
