//! Persistent key/value JSON store: the web app's versioned localStorage (src/core/store.ts) as one file.
//!
//! Keys are the web app's: `kanal.v1.<key>` (the prefix is the store's version; a change of format bumps it and
//! the old entries are left alone). The entries of the app's earlier names (`legacy`: the 0.10 TV / 0.8 desktop
//! builds, Bolli DR before them) are renamed at open. The file is one JSON object of those full keys, i.e. a dump of the web
//! app's localStorage. Like store.ts it never fails: a missing, unreadable or corrupt file is an empty store
//! (a corrupt one is kept aside as `<file>.corrupt`), a failed write only means the next start has no cache.
//! Writes are atomic: a temp file in the same directory, flushed to disk, then renamed over the file.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// store.ts's PREFIX
pub const PREFIX: &str = "kanal.v1.";
/// The prefixes of the app's earlier names, newest first: such keys are read under PREFIX (renamed when the file is
/// opened, and the file written back with the new names); a key already under PREFIX, or under a newer old prefix, wins
pub const LEGACY_PREFIXES: &[&str] = &[legacy::PREFIX, legacy::BOLLI_PREFIX];
pub const APP_ID: &str = "dk.kanal.tv";

/// The app's earlier names, for moving its data at the first start under a new one: the builds before Kanal (TV
/// 0.10.x, app id `legacy::TV_ID`; desktop 0.8.x, bundle id `legacy::DESKTOP_ID`) and Bolli DR before them. Their
/// directories are copied, never moved or deleted.
pub mod legacy {
    /// The store key prefix of the 0.10 TV / 0.8 desktop builds
    pub const PREFIX: &str = "\x6austindr.v1.";
    /// Bolli DR's store key prefix
    pub const BOLLI_PREFIX: &str = "bolli.v1.";
    /// The 0.10 TV app's id
    pub const TV_ID: &str = "org.\x6austin.dr.native";
    /// Its data dir on the TV's persistent partition (`/media/developer/<id>-data`, 0.10.1 to 0.10.x)
    pub const TV_MEDIA_DIR: &str = "org.\x6austin.dr.native-data";
    /// Its data dir under the temp dir (before 0.10.1; lost at every TV reboot) and under `$HOME/.local/share`
    pub const TV_DIR: &str = "\x6austin-dr-native";
    /// Bolli DR's native TV app's data dir under `$HOME/.local/share`
    pub const TV_BOLLI_DIR: &str = "bolli-dr-native";
    /// The 0.8 desktop app's bundle id (its data dir's and Keychain service's name)
    pub const DESKTOP_ID: &str = "org.\x6austin.dr.desktop";
    /// Bolli DR's desktop bundle id
    pub const DESKTOP_BOLLI_ID: &str = "org.bolli.dr.desktop";
}

/// Keys the web app keeps (store.ts `load`/`save` callers), for the other modules
pub mod keys {
    /// auth::Session
    pub const SESSION: &str = "session";
    /// settings.ts: 'list' | 'guide'
    pub const LIVE_PAGE: &str = "livePage";
    /// settings.ts: 'gtv' | 'lg'
    pub const REMOTE: &str = "remote";
    /// settings.ts: bool
    pub const COLOUR_KEYS: &str = "colourKeys";
    /// choices.ts: 'off' | 'foreign' | 'all'
    pub const SUBTITLES: &str = "subtitles";
    /// choices.ts: 'off' | 'spoken' | 'described' | 'signed' | 'syn'
    pub const ACCESS: &str = "access";
    /// choices.ts: 'subtitles' | 'access'
    pub const CHOICE_LATEST: &str = "choiceLatest";
    /// choices.ts: 'auto' | '1080' | '720' | '540'
    pub const QUALITY: &str = "quality";
    /// settings.ts: 'play' | 'page' (OK on a single title: play at once, or open its page; the TV app's)
    pub const OK_ON_EPISODE: &str = "okOnEpisode";
    /// 'on' | 'off': DR's short preview clips on a resting hero tile and a detail page (Forhåndsvisninger; the
    /// desktop app's, `clip.rs`)
    pub const PREVIEWS: &str = "previews";
    /// theme id
    pub const THEME: &str = "theme";
    /// main.ts: {channels, schedules, savedAt}, Live's last known state
    pub const LIVE: &str = "live";
    /// main.ts: Forside's kept page ({who, page, items}), drawn at once at the next start
    pub const FORSIDE: &str = "forside";
    /// The desktop app's volume, 0.0-1.0 (the level on its slider: `audio::gain` makes it the player's gain)
    pub const VOLUME: &str = "volume";
    /// The desktop app's sound off (the user's mute, not a preview clip's)
    pub const MUTED: &str = "muted";
}

/// The keys sealed in the file once the host has set a [`Sealer`] (`Store::use_sealer`): DR's login tokens
pub const SECRET_KEYS: &[&str] = &[keys::SESSION];

/// A secret key's sealed copy in the file: `kanal.v1.session_enc`
pub const SEALED_SUFFIX: &str = "_enc";

/// Set once a login an earlier desktop build kept in the OS keychain itself has been looked for (and moved): the old
/// item is never read again, so a logout cannot bring it back and a left-over item is logged once
pub const LEGACY_KEYCHAIN_CHECKED: &str = "keychainSessionChecked";

/// The OS keychain (macOS Keychain, Secret Service) as the desktop app reaches it: generic items by account name.
/// The Safe Storage key lives there (`api::safe_storage`); earlier desktop builds kept the login itself there. The
/// TV app has none.
pub trait SecretStore: Send + Sync {
    /// For the log ("the macOS Keychain")
    fn name(&self) -> String;
    /// Ok(None): nothing saved under `key`. Err: the store cannot be used (none on this system, locked, refused)
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    /// Ok when there was nothing to delete
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// Seals a secret key's JSON text for the file and opens it again (`api::safe_storage::SafeStorage`: AES-256-GCM).
/// `key` is the store key, bound to the sealed text (a sealed login cannot pass for another key).
pub trait Sealer: Send + Sync {
    /// For the log
    fn name(&self) -> String;
    fn seal(&self, key: &str, plain: &str) -> Result<String, String>;
    /// Err: not sealed by this sealer's key, or damaged
    fn open(&self, key: &str, sealed: &str) -> Result<String, String>;
}

struct Sealed {
    sealer: Arc<dyn Sealer>,
    /// The secret keys' values, opened once at `use_sealer`
    values: BTreeMap<String, Value>,
}

pub struct Store {
    /// None: in memory only (tests, or no writable directory)
    path: Option<PathBuf>,
    map: Mutex<BTreeMap<String, Value>>,
    write_error: Mutex<Option<String>>,
    /// Set by `use_sealer`: SECRET_KEYS are written to the file sealed. Never locked while `map` is held.
    sealed: Mutex<Option<Sealed>>,
}

fn is_secret(key: &str) -> bool {
    SECRET_KEYS.contains(&key)
}

fn sealed_key(key: &str) -> String {
    format!("{PREFIX}{key}{SEALED_SUFFIX}")
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    /// A store that lives in memory only
    pub fn in_memory() -> Store {
        Store { path: None, map: Mutex::new(BTreeMap::new()), write_error: Mutex::new(None), sealed: Mutex::new(None) }
    }

    /// Opens (and reads) the store file; never fails. The earlier names' keys (LEGACY_PREFIXES) are renamed to PREFIX
    /// and the file written back at once; a key already there under PREFIX wins over its old copy.
    pub fn open(path: impl Into<PathBuf>) -> Store {
        let path = path.into();
        let mut map = read_file(&path);
        let renamed = rename_legacy_keys(&mut map);
        let store = Store { path: Some(path), map: Mutex::new(map), write_error: Mutex::new(None), sealed: Mutex::new(None) };
        if renamed > 0 {
            store.write(&lock(&store.map));
            crate::log(&format!("store: {renamed} keys of the app's earlier names renamed to {PREFIX}*"));
        }
        store
    }

    /// Writes SECRET_KEYS (the login) to the file sealed by `sealer` from now on (`kanal.v1.session_enc`), and opens
    /// what is sealed there. A plaintext login in the file (an older build's, or one kept while the sealer could not
    /// be had) is newer than any sealed one: it is sealed at once and taken out. `legacy`: the OS keychain an
    /// earlier desktop build kept the login in directly; looked at once (`LEGACY_KEYCHAIN_CHECKED`), its login moves
    /// into the file sealed when the file has none, and the item is deleted if the keychain lets us (macOS does not
    /// let a later build of the app delete it: logged, left). A sealed login that does not open is no login (logged,
    /// dropped). Err (only when sealing fails): nothing changed, the login stays in the file in plaintext.
    pub fn use_sealer(&self, sealer: Arc<dyn Sealer>, legacy: Option<Arc<dyn SecretStore>>) -> Result<(), String> {
        let name = sealer.name();
        let mut values = BTreeMap::new();
        let mut map = lock(&self.map);
        // Everything to seal first: a failure leaves the file as it was
        let mut changes: Vec<(String, Option<Value>)> = Vec::new();
        let mut logs = Vec::new();
        let check_legacy = legacy.is_some() && !map.contains_key(&format!("{PREFIX}{LEGACY_KEYCHAIN_CHECKED}"));
        let mut legacy_done = true;
        for &key in SECRET_KEYS {
            let full = format!("{PREFIX}{key}");
            let sealed_full = sealed_key(key);
            if let Some(value) = map.get(&full).filter(|v| !v.is_null()).cloned() {
                let text = serde_json::to_string(&value).map_err(|e| e.to_string())?;
                let sealed = sealer.seal(key, &text).map_err(|e| format!("{name}: {e}"))?;
                changes.push((sealed_full, Some(Value::String(sealed))));
                changes.push((full, None));
                logs.push(format!("store: '{key}' in the file sealed ({name})"));
                values.insert(key.to_string(), value);
            } else if let Some(sealed) = map.get(&sealed_full) {
                let opened = sealed
                    .as_str()
                    .ok_or_else(|| "not a string".to_string())
                    .and_then(|s| sealer.open(key, s))
                    .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| format!("not JSON ({e})")));
                match opened {
                    Ok(v) => {
                        values.insert(key.to_string(), v);
                    }
                    Err(e) => {
                        logs.push(format!("store: sealed '{key}' does not open ({e}): no login, dropped"));
                        changes.push((sealed_full, None));
                    }
                }
            }
            if !check_legacy {
                continue;
            }
            let Some(legacy) = &legacy else { continue };
            match legacy.get(key) {
                Ok(None) => {}
                Ok(Some(text)) => {
                    let mut moved = false;
                    if !values.contains_key(key) {
                        match serde_json::from_str::<Value>(&text) {
                            Ok(v) if !v.is_null() => {
                                let sealed = sealer.seal(key, &text).map_err(|e| format!("{name}: {e}"))?;
                                changes.push((sealed_key(key), Some(Value::String(sealed))));
                                values.insert(key.to_string(), v);
                                moved = true;
                            }
                            Ok(_) => {}
                            Err(e) => logs.push(format!("store: '{key}' in {} is not JSON ({e}), ignored", legacy.name())),
                        }
                    }
                    let what = if moved { "moved into the file sealed" } else { "older than the file's, not used" };
                    match legacy.delete(key) {
                        Ok(()) => logs.push(format!("store: '{key}' in {} {what}, deleted there", legacy.name())),
                        Err(e) => logs.push(format!("store: '{key}' in {} {what}; cannot delete it there ({e}), left (never read again)", legacy.name())),
                    }
                }
                Err(e) => {
                    // Looked for again at the next start
                    logs.push(format!("store: cannot look for an old '{key}' in {} ({e})", legacy.name()));
                    legacy_done = false;
                }
            }
        }
        if check_legacy && legacy_done {
            changes.push((format!("{PREFIX}{LEGACY_KEYCHAIN_CHECKED}"), Some(Value::Bool(true))));
        }
        if !changes.is_empty() {
            for (k, v) in changes {
                match v {
                    Some(v) => map.insert(k, v),
                    None => map.remove(&k),
                };
            }
            self.write(&map);
        }
        drop(map);
        for line in logs {
            crate::log(&line);
        }
        *lock(&self.sealed) = Some(Sealed { sealer, values });
        Ok(())
    }

    /// The sealer's name once `use_sealer` succeeded
    pub fn sealer_name(&self) -> Option<String> {
        lock(&self.sealed).as_ref().map(|s| s.sealer.name())
    }

    /// What is sealed for a secret key (None: not a secret key, or no sealer)
    fn secret_value(&self, key: &str) -> Option<Option<Value>> {
        if !is_secret(key) {
            return None;
        }
        lock(&self.sealed).as_ref().map(|s| s.values.get(key).cloned())
    }

    /// store.ts `load`: None for a missing key, a stored null, or a value that is not a T
    pub fn load<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let value = match self.secret_value(key) {
            Some(v) => v?,
            None => lock(&self.map).get(&format!("{PREFIX}{key}")).cloned()?,
        };
        serde_json::from_value(value).ok()
    }

    pub fn load_value(&self, key: &str) -> Option<Value> {
        let value = match self.secret_value(key) {
            Some(v) => v,
            None => lock(&self.map).get(&format!("{PREFIX}{key}")).cloned(),
        };
        value.filter(|v| !v.is_null())
    }

    /// store.ts `save`: kept in memory and written to the file at once (a secret key with a sealer: sealed, and in
    /// plaintext only when sealing fails)
    pub fn save<T: Serialize>(&self, key: &str, value: &T) {
        let Ok(value) = serde_json::to_value(value) else { return };
        if is_secret(key) {
            let mut guard = lock(&self.sealed);
            if let Some(s) = guard.as_mut() {
                s.values.insert(key.to_string(), value.clone());
                let text = serde_json::to_string(&value).unwrap_or_default();
                match s.sealer.seal(key, &text) {
                    Ok(sealed) => {
                        drop(guard);
                        let mut map = lock(&self.map);
                        map.insert(sealed_key(key), Value::String(sealed));
                        // No plaintext copy left behind
                        map.remove(&format!("{PREFIX}{key}"));
                        self.write(&map);
                        return;
                    }
                    Err(e) => crate::log(&format!("store: cannot seal '{key}' ({}: {e}), kept in the file in plaintext", s.sealer.name())),
                }
            }
        }
        let mut map = lock(&self.map);
        map.insert(format!("{PREFIX}{key}"), value);
        self.write(&map);
    }

    /// Forgets a key (store.ts has none; `save(key, null)` there). A secret key's sealed copy goes too, sealer or
    /// not (a logout while the sealer could not be had must not come back at the next start).
    pub fn remove(&self, key: &str) {
        if is_secret(key)
            && let Some(s) = lock(&self.sealed).as_mut()
        {
            s.values.remove(key);
        }
        let mut map = lock(&self.map);
        let plain = map.remove(&format!("{PREFIX}{key}")).is_some();
        let sealed = is_secret(key) && map.remove(&sealed_key(key)).is_some();
        if plain || sealed {
            self.write(&map);
        }
    }

    /// Keys of the current version, without the prefix
    pub fn keys(&self) -> Vec<String> {
        lock(&self.map).keys().filter_map(|k| k.strip_prefix(PREFIX).map(str::to_string)).collect()
    }

    /// Why the last write failed, for a log line
    pub fn last_write_error(&self) -> Option<String> {
        lock(&self.write_error).clone()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn write(&self, map: &BTreeMap<String, Value>) {
        let Some(path) = &self.path else { return };
        let result = write_atomic(path, &serde_json::to_string(map).unwrap_or_else(|_| "{}".into()));
        *lock(&self.write_error) = result.err().map(|e| format!("{}: {e}", path.display()));
    }
}

/// `<old prefix><key>` becomes `kanal.v1.<key>` (unless that is there already: the newest name wins); how many old
/// keys were found
fn rename_legacy_keys(map: &mut BTreeMap<String, Value>) -> usize {
    let mut count = 0;
    for prefix in LEGACY_PREFIXES {
        let old: Vec<String> = map.keys().filter(|k| k.starts_with(prefix)).cloned().collect();
        for key in &old {
            let value = map.remove(key).expect("listed above");
            let new = format!("{PREFIX}{}", &key[prefix.len()..]);
            map.entry(new).or_insert(value);
        }
        count += old.len();
    }
    count
}

fn read_file(path: &Path) -> BTreeMap<String, Value> {
    let Ok(bytes) = fs::read(path) else { return BTreeMap::new() };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(o)) => o.into_iter().collect(),
        _ => {
            // Keep what is there for a look, start empty
            let mut aside = path.as_os_str().to_owned();
            aside.push(".corrupt");
            let _ = fs::rename(path, aside);
            BTreeMap::new()
        }
    }
}

/// Temp file next to the target, synced, then renamed over it (a power cut leaves the old or the new file)
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        // Owner-only: the store holds DR's login tokens (a file other users could read would leak the login)
        let mut f = {
            let mut o = fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            o.open(&tmp)?
        };
        #[cfg(unix)]
        fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The first directory of the candidates that can be created and written to; the last one when none can (the
/// store then simply fails to write)
pub fn pick_data_dir(candidates: &[PathBuf]) -> PathBuf {
    for dir in candidates {
        if fs::create_dir_all(dir).is_err() {
            continue;
        }
        let probe = dir.join(".probe");
        if fs::write(&probe, b"x").is_ok() {
            let _ = fs::remove_file(&probe);
            return dir.clone();
        }
    }
    candidates.last().cloned().unwrap_or_else(|| PathBuf::from("."))
}

/// The app's data from before it was renamed (an earlier name's directory): when `new` holds no store.json and `old` does,
/// everything in `old` is copied into `new` (store.json last, through a temp file, so a cut-short copy is retried at
/// the next start); `old` is left as it was. Ok(true): copied. Files already in `new` are kept.
pub fn adopt_legacy_dir(new: &Path, old: &Path) -> std::io::Result<bool> {
    const STORE: &str = "store.json";
    if new.join(STORE).exists() || !old.join(STORE).is_file() || new == old {
        return Ok(false);
    }
    fn copy_tree(from: &Path, to: &Path, top: bool) -> std::io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let (src, dst) = (entry.path(), to.join(entry.file_name()));
            let kind = entry.file_type()?;
            if top && entry.file_name() == STORE || dst.exists() {
                continue;
            }
            if kind.is_dir() {
                copy_tree(&src, &dst, false)?;
            } else if kind.is_file() {
                // fs::copy keeps the mode (store.json: 0600)
                fs::copy(&src, &dst)?;
            }
        }
        Ok(())
    }
    copy_tree(old, new, true)?;
    let tmp = new.join("store.json.adopt");
    fs::copy(old.join(STORE), &tmp)?;
    fs::rename(&tmp, new.join(STORE))?;
    crate::log(&format!("store: the data of the app's earlier name copied from {} to {} (left there)", old.display(), new.display()));
    Ok(true)
}

static GLOBAL: OnceLock<Arc<Store>> = OnceLock::new();

/// Opens the app's store (`<data_dir>/store.json`) as the global one. The host decides where its data lives (the TV
/// app: its webOS directory; a desktop app: `dirs::data_dir()/dk.kanal.desktop`). The first call wins; later ones give the
/// same store whatever directory they pass. The directory is created on the first write.
pub fn init_global(data_dir: &Path) -> Arc<Store> {
    GLOBAL.get_or_init(|| open_app_store(data_dir)).clone()
}

/// The app's store in `data_dir`, with what was saved under the old API's ids dropped once (`idmigration`)
pub fn open_app_store(data_dir: &Path) -> Arc<Store> {
    let store = Store::open(data_dir.join("store.json"));
    crate::idmigration::migrate(&store);
    Arc::new(store)
}

/// The global store once `init_global` (or `session::init`) has run; before that a fresh in-memory one (host
/// tests: nothing touches a real file by accident)
pub fn global() -> Arc<Store> {
    GLOBAL.get().cloned().unwrap_or_else(|| Arc::new(Store::in_memory()))
}

#[cfg(any(test, feature = "test-util"))]
pub mod testutil {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A fresh empty directory under the scratch temp dir
    pub fn tempdir(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("kanal-test-{}-{}-{name}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A keychain in memory (a stand-in for the OS keychain) that can be told to fail
    #[derive(Default)]
    pub struct MemorySecrets {
        pub values: Mutex<BTreeMap<String, String>>,
        /// Every call fails (no keychain on this system)
        pub unavailable: AtomicBool,
        /// Writes fail (a locked or full keychain)
        pub refuse_writes: AtomicBool,
        /// Writes succeed but keep something else (a read-back check must catch it)
        pub garble_writes: AtomicBool,
        /// Deletes fail (macOS: an item an earlier build of the app made)
        pub refuse_deletes: AtomicBool,
    }

    impl MemorySecrets {
        pub fn value(&self, key: &str) -> Option<String> {
            self.values.lock().unwrap().get(key).cloned()
        }

        fn check(&self) -> Result<(), String> {
            if self.unavailable.load(Ordering::SeqCst) { Err("no keychain".into()) } else { Ok(()) }
        }
    }

    impl super::SecretStore for MemorySecrets {
        fn name(&self) -> String {
            "test keychain".into()
        }

        fn get(&self, key: &str) -> Result<Option<String>, String> {
            self.check()?;
            Ok(self.value(key))
        }

        fn set(&self, key: &str, value: &str) -> Result<(), String> {
            self.check()?;
            if self.refuse_writes.load(Ordering::SeqCst) {
                return Err("write refused".into());
            }
            let value = if self.garble_writes.load(Ordering::SeqCst) { "garbled".to_string() } else { value.to_string() };
            self.values.lock().unwrap().insert(key.into(), value);
            Ok(())
        }

        fn delete(&self, key: &str) -> Result<(), String> {
            self.check()?;
            if self.refuse_deletes.load(Ordering::SeqCst) {
                // macOS to a later build of the app: errSecInvalidOwnerEdit
                return Err("Ugyldigt forsøg på at skifte ejer af dette emne".into());
            }
            self.values.lock().unwrap().remove(key);
            Ok(())
        }
    }

    /// A stand-in sealer: `sealed:<key>:<text reversed>`; opens only its own key's (a wrong key fails, as AES-GCM's)
    #[derive(Default)]
    pub struct TestSealer {
        /// Sealing fails
        pub broken: AtomicBool,
    }

    impl super::Sealer for TestSealer {
        fn name(&self) -> String {
            "test sealer".into()
        }

        fn seal(&self, key: &str, plain: &str) -> Result<String, String> {
            if self.broken.load(Ordering::SeqCst) {
                return Err("cannot seal".into());
            }
            Ok(format!("sealed:{key}:{}", plain.chars().rev().collect::<String>()))
        }

        fn open(&self, key: &str, sealed: &str) -> Result<String, String> {
            let body = sealed.strip_prefix(&format!("sealed:{key}:")).ok_or("not sealed by this sealer")?;
            Ok(body.chars().rev().collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::{MemorySecrets, TestSealer, tempdir};
    use super::*;
    use std::sync::atomic::Ordering;

    fn raw_file(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn session(refresh: &str) -> Value {
        serde_json::json!({"refreshToken": refresh, "account": null, "profile": null, "profileId": "p", "name": "N"})
    }

    fn sealer() -> Arc<TestSealer> {
        Arc::new(TestSealer::default())
    }

    #[test]
    fn without_a_sealer_the_login_stays_in_the_file() {
        let dir = tempdir("sealed-none");
        let path = dir.join("store.json");
        let s = Store::open(&path);
        s.save(keys::SESSION, &session("r"));
        assert_eq!(raw_file(&path)["kanal.v1.session"]["refreshToken"], "r");
        assert_eq!(s.sealer_name(), None);
    }

    #[test]
    fn a_plaintext_login_in_the_file_is_sealed_at_start() {
        let dir = tempdir("sealed-move");
        let path = dir.join("store.json");
        Store::open(&path).save(keys::SESSION, &session("old-file"));
        Store::open(&path).save(keys::QUALITY, &"720");
        let s = Store::open(&path);
        s.use_sealer(sealer(), None).unwrap();
        assert_eq!(s.sealer_name().as_deref(), Some("test sealer"));
        let raw = raw_file(&path);
        assert!(raw.get("kanal.v1.session").is_none(), "{raw}");
        let sealed = raw["kanal.v1.session_enc"].as_str().unwrap();
        assert!(sealed.starts_with("sealed:session:") && !sealed.contains("old-file"), "{sealed}");
        assert_eq!(raw["kanal.v1.quality"], "720");
        assert_eq!(s.load_value(keys::SESSION), Some(session("old-file")));
        assert_eq!(s.load::<String>(keys::QUALITY).as_deref(), Some("720"));
        // The next start opens it; without the sealer there is no login (the sealed copy is left alone)
        let again = Store::open(&path);
        assert_eq!(again.load_value(keys::SESSION), None);
        again.use_sealer(sealer(), None).unwrap();
        assert_eq!(again.load_value(keys::SESSION), Some(session("old-file")));
        assert_eq!(raw_file(&path), raw);
    }

    #[test]
    fn with_a_sealer_saves_are_sealed_and_a_logout_removes_them() {
        let dir = tempdir("sealed-save");
        let path = dir.join("store.json");
        let s = Store::open(&path);
        s.use_sealer(sealer(), None).unwrap();
        s.save(keys::SESSION, &session("new"));
        s.save(keys::THEME, &"standard");
        let raw = raw_file(&path);
        assert!(raw.get("kanal.v1.session").is_none());
        assert!(raw["kanal.v1.session_enc"].as_str().unwrap().starts_with("sealed:session:"));
        assert_eq!(raw["kanal.v1.theme"], "standard");
        // A renewal replaces it
        s.save(keys::SESSION, &session("renewed"));
        let again = Store::open(&path);
        again.use_sealer(sealer(), None).unwrap();
        assert_eq!(again.load_value(keys::SESSION), Some(session("renewed")));
        s.remove(keys::SESSION);
        assert_eq!(s.load_value(keys::SESSION), None);
        let raw = raw_file(&path);
        assert!(raw.get("kanal.v1.session_enc").is_none() && raw.get("kanal.v1.session").is_none(), "{raw}");
        // Logging in again seals the new one
        s.save(keys::SESSION, &session("second"));
        let third = Store::open(&path);
        third.use_sealer(sealer(), None).unwrap();
        assert_eq!(third.load_value(keys::SESSION), Some(session("second")));
    }

    #[test]
    fn a_sealed_login_that_does_not_open_is_no_login() {
        for bad in [Value::String("sealed:session:garbage{".into()), Value::String("other-key".into()), serde_json::json!(5)] {
            let dir = tempdir("sealed-corrupt");
            let path = dir.join("store.json");
            fs::write(&path, serde_json::json!({"kanal.v1.session_enc": bad, "kanal.v1.quality": "540"}).to_string()).unwrap();
            let s = Store::open(&path);
            s.use_sealer(sealer(), None).unwrap();
            assert_eq!(s.load_value(keys::SESSION), None);
            let raw = raw_file(&path);
            assert!(raw.get("kanal.v1.session_enc").is_none(), "{raw}");
            assert_eq!(raw["kanal.v1.quality"], "540");
        }
    }

    #[test]
    fn a_sealer_that_fails_leaves_the_plaintext_login() {
        let dir = tempdir("sealed-broken");
        let path = dir.join("store.json");
        Store::open(&path).save(keys::SESSION, &session("r"));
        let broken = sealer();
        broken.broken.store(true, Ordering::SeqCst);
        let s = Store::open(&path);
        assert!(s.use_sealer(broken.clone(), None).unwrap_err().contains("cannot seal"));
        assert_eq!(s.sealer_name(), None);
        assert_eq!(raw_file(&path)["kanal.v1.session"]["refreshToken"], "r");
        assert_eq!(s.load_value(keys::SESSION), Some(session("r")));
    }

    #[test]
    fn a_failed_seal_on_save_keeps_the_login_in_plaintext_and_it_wins_at_the_next_start() {
        let dir = tempdir("sealed-fallback");
        let path = dir.join("store.json");
        let seal = sealer();
        let s = Store::open(&path);
        s.use_sealer(seal.clone(), None).unwrap();
        s.save(keys::SESSION, &session("first"));
        seal.broken.store(true, Ordering::SeqCst);
        s.save(keys::SESSION, &session("renewed"));
        assert_eq!(s.load_value(keys::SESSION), Some(session("renewed")));
        assert_eq!(raw_file(&path)["kanal.v1.session"]["refreshToken"], "renewed");
        // Next start: the plaintext one is the newer, sealed over the old
        seal.broken.store(false, Ordering::SeqCst);
        let again = Store::open(&path);
        again.use_sealer(seal.clone(), None).unwrap();
        assert_eq!(again.load_value(keys::SESSION), Some(session("renewed")));
        let raw = raw_file(&path);
        assert!(raw.get("kanal.v1.session").is_none());
        assert_eq!(seal.open("session", raw["kanal.v1.session_enc"].as_str().unwrap()).unwrap(), serde_json::to_string(&session("renewed")).unwrap());
    }

    #[test]
    fn a_logout_without_the_sealer_also_drops_the_sealed_login() {
        let dir = tempdir("sealed-logout-plain");
        let path = dir.join("store.json");
        let s = Store::open(&path);
        s.use_sealer(sealer(), None).unwrap();
        s.save(keys::SESSION, &session("r"));
        // A start where the key could not be had: logged in again in plaintext, then out
        let plain = Store::open(&path);
        plain.save(keys::SESSION, &session("p"));
        plain.remove(keys::SESSION);
        let raw = raw_file(&path);
        assert!(raw.get("kanal.v1.session_enc").is_none() && raw.get("kanal.v1.session").is_none(), "{raw}");
        let next = Store::open(&path);
        next.use_sealer(sealer(), None).unwrap();
        assert_eq!(next.load_value(keys::SESSION), None);
    }

    #[test]
    fn a_login_an_earlier_build_kept_in_the_keychain_moves_into_the_file_once() {
        let dir = tempdir("sealed-legacy");
        let path = dir.join("store.json");
        let keychain = Arc::new(MemorySecrets::default());
        keychain.set(keys::SESSION, &serde_json::to_string(&session("from-keychain")).unwrap()).unwrap();
        // macOS: the later build cannot delete it
        keychain.refuse_deletes.store(true, Ordering::SeqCst);
        let s = Store::open(&path);
        s.use_sealer(sealer(), Some(keychain.clone())).unwrap();
        assert_eq!(s.load_value(keys::SESSION), Some(session("from-keychain")));
        let raw = raw_file(&path);
        assert!(raw["kanal.v1.session_enc"].as_str().unwrap().starts_with("sealed:session:"));
        assert_eq!(raw["kanal.v1.keychainSessionChecked"], true);
        assert!(keychain.value(keys::SESSION).is_some(), "left in the keychain");
        // Logged out: the item still in the keychain never comes back
        s.remove(keys::SESSION);
        let next = Store::open(&path);
        next.use_sealer(sealer(), Some(keychain.clone())).unwrap();
        assert_eq!(next.load_value(keys::SESSION), None);
    }

    #[test]
    fn the_old_keychain_login_is_deleted_when_allowed_and_the_files_wins() {
        let dir = tempdir("sealed-legacy-delete");
        let path = dir.join("store.json");
        Store::open(&path).save(keys::SESSION, &session("file"));
        let keychain = Arc::new(MemorySecrets::default());
        keychain.set(keys::SESSION, &serde_json::to_string(&session("keychain")).unwrap()).unwrap();
        let s = Store::open(&path);
        s.use_sealer(sealer(), Some(keychain.clone())).unwrap();
        assert_eq!(s.load_value(keys::SESSION), Some(session("file")));
        assert_eq!(keychain.value(keys::SESSION), None);
        assert_eq!(raw_file(&path)["kanal.v1.keychainSessionChecked"], true);
    }

    #[test]
    fn an_unreadable_keychain_is_looked_at_again_next_start_and_a_broken_old_login_is_ignored() {
        let dir = tempdir("sealed-legacy-retry");
        let path = dir.join("store.json");
        Store::open(&path).save(keys::QUALITY, &"720");
        let keychain = Arc::new(MemorySecrets::default());
        keychain.unavailable.store(true, Ordering::SeqCst);
        let s = Store::open(&path);
        s.use_sealer(sealer(), Some(keychain.clone())).unwrap();
        assert!(raw_file(&path).get("kanal.v1.keychainSessionChecked").is_none());
        keychain.unavailable.store(false, Ordering::SeqCst);
        keychain.set(keys::SESSION, "{broken").unwrap();
        let again = Store::open(&path);
        again.use_sealer(sealer(), Some(keychain.clone())).unwrap();
        assert_eq!(again.load_value(keys::SESSION), None);
        assert_eq!(raw_file(&path)["kanal.v1.keychainSessionChecked"], true);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kanal-store-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("store.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&path, "{\"kanal.v1.quality\": \"1080\"}").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saves_and_loads_across_a_reopen() {
        let dir = tempdir("reopen");
        let path = dir.join("store.json");
        let s = Store::open(&path);
        assert_eq!(s.load::<String>("quality"), None);
        s.save("quality", &"720");
        s.save("colourKeys", &false);
        s.save("live", &serde_json::json!({"channels": [1, 2], "savedAt": 5}));
        let s = Store::open(&path);
        assert_eq!(s.load::<String>("quality").as_deref(), Some("720"));
        // false is a value, not "nothing" (settings.ts colourKeys: !== false)
        assert_eq!(s.load::<bool>("colourKeys"), Some(false));
        assert_eq!(s.load_value("live").unwrap()["channels"][1], 2);
        let mut keys = s.keys();
        keys.sort();
        assert_eq!(keys, ["colourKeys", "live", "quality"]);
    }

    #[test]
    fn file_holds_the_web_apps_keys() {
        let dir = tempdir("keys");
        let path = dir.join("store.json");
        Store::open(&path).save("session", &serde_json::json!({"refreshToken": "r"}));
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["kanal.v1.session"]["refreshToken"], "r");
    }

    #[test]
    fn corrupt_file_is_an_empty_store_and_kept_aside() {
        let dir = tempdir("corrupt");
        let path = dir.join("store.json");
        fs::write(&path, b"{\"kanal.v1.quality\": \"7").unwrap();
        let s = Store::open(&path);
        assert_eq!(s.load::<String>("quality"), None);
        assert!(dir.join("store.json.corrupt").exists());
        s.save("quality", &"540");
        assert_eq!(Store::open(&path).load::<String>("quality").as_deref(), Some("540"));
        // Valid JSON that is not an object is corrupt too
        fs::write(&path, b"[1,2,3]").unwrap();
        assert!(Store::open(&path).keys().is_empty());
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(Store::open(&path).keys().is_empty());
    }

    #[test]
    fn wrong_type_is_none_and_null_is_nothing() {
        let s = Store::in_memory();
        s.save("quality", &5);
        assert_eq!(s.load::<String>("quality"), None);
        s.save("session", &Value::Null);
        assert_eq!(s.load::<String>("session"), None);
        assert!(s.load_value("session").is_none());
    }

    #[test]
    fn bolli_dr_keys_are_renamed_at_open_and_written_back() {
        let dir = tempdir("legacy-keys");
        let path = dir.join("store.json");
        fs::write(
            &path,
            br#"{"bolli.v1.session": {"refreshToken": "r"}, "bolli.v1.quality": "720", "bolli.v1.theme": "bolli",
                "kanal.v1.theme": "standard", "bolli.v0.access": "syn", "other": 1}"#,
        )
        .unwrap();
        let s = Store::open(&path);
        assert_eq!(s.load_value(keys::SESSION).unwrap()["refreshToken"], "r");
        assert_eq!(s.load::<String>(keys::QUALITY).as_deref(), Some("720"));
        // The new name wins over the old copy
        assert_eq!(s.load::<String>(keys::THEME).as_deref(), Some("standard"));
        let raw = raw_file(&path);
        let mut names: Vec<&str> = raw.as_object().unwrap().keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, ["bolli.v0.access", "kanal.v1.quality", "kanal.v1.session", "kanal.v1.theme", "other"]);
        // Opened again: nothing left to rename, the same values
        let again = Store::open(&path);
        assert_eq!(again.load_value(keys::SESSION).unwrap()["refreshToken"], "r");
        assert_eq!(raw_file(&path), raw);
    }

    #[test]
    fn a_sealed_bolli_dr_login_is_renamed_and_opens_with_the_same_key() {
        let dir = tempdir("legacy-sealed");
        let path = dir.join("store.json");
        let seal = Arc::new(TestSealer::default());
        let sealed = seal.seal(keys::SESSION, r#"{"refreshToken":"r"}"#).unwrap();
        fs::write(&path, serde_json::json!({"bolli.v1.session_enc": sealed, "bolli.v1.keychainSessionChecked": true}).to_string()).unwrap();
        let s = Store::open(&path);
        s.use_sealer(seal, None).unwrap();
        assert_eq!(s.load_value(keys::SESSION).unwrap()["refreshToken"], "r");
        let raw = raw_file(&path);
        assert_eq!(raw["kanal.v1.session_enc"], sealed);
        assert_eq!(raw["kanal.v1.keychainSessionChecked"], true);
        assert!(raw.get("bolli.v1.session_enc").is_none());
    }

    #[test]
    fn the_0_10_builds_keys_are_renamed_and_win_over_bolli_drs() {
        let dir = tempdir("legacy-keys-0-10");
        let path = dir.join("store.json");
        let old = legacy::PREFIX;
        let raw = serde_json::json!({
            format!("{old}session_enc"): "v1:sealed",
            format!("{old}quality"): "540",
            format!("{old}theme"): "standard",
            format!("{old}seriesAt"): {"s1": "season-2"},
            "bolli.v1.quality": "720",
            "bolli.v1.remote": "gtv",
            "kanal.v1.theme": "kontrast",
        });
        fs::write(&path, raw.to_string()).unwrap();
        let s = Store::open(&path);
        // The 0.10 copy wins over Bolli DR's, the current name over both
        assert_eq!(s.load::<String>(keys::QUALITY).as_deref(), Some("540"));
        assert_eq!(s.load::<String>(keys::REMOTE).as_deref(), Some("gtv"));
        assert_eq!(s.load::<String>(keys::THEME).as_deref(), Some("kontrast"));
        assert_eq!(s.load_value("seriesAt").unwrap()["s1"], "season-2");
        let raw = raw_file(&path);
        let mut names: Vec<&str> = raw.as_object().unwrap().keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, ["kanal.v1.quality", "kanal.v1.remote", "kanal.v1.seriesAt", "kanal.v1.session_enc", "kanal.v1.theme"]);
        assert_eq!(raw["kanal.v1.session_enc"], "v1:sealed");
        // Nothing of the old names is left to rename at the next open
        Store::open(&path);
        assert_eq!(raw_file(&path), raw);
    }

    #[test]
    fn the_legacy_names_are_the_earlier_builds() {
        // Written with an escape in the source; what the earlier builds wrote on disk
        assert_eq!(legacy::PREFIX.len(), "xxxxxxxx.v1.".len());
        assert!(legacy::PREFIX.ends_with("dr.v1.") && legacy::PREFIX.starts_with('j'));
        assert_eq!(legacy::TV_MEDIA_DIR, format!("{}-data", legacy::TV_ID));
        assert!(legacy::TV_ID.starts_with("org.j") && legacy::TV_ID.ends_with(".dr.native"));
        assert!(legacy::DESKTOP_ID.starts_with("org.j") && legacy::DESKTOP_ID.ends_with(".dr.desktop"));
        assert!(legacy::TV_DIR.ends_with("-dr-native"));
        for name in [legacy::PREFIX, legacy::TV_ID, legacy::TV_MEDIA_DIR, legacy::TV_DIR, legacy::DESKTOP_ID] {
            assert!(!name.contains("kanal") && name.is_ascii(), "{name}");
        }
    }

    #[test]
    fn bolli_dr_data_dir_is_copied_once_and_left_in_place() {
        let base = tempdir("adopt");
        let (old, new) = (base.join("old"), base.join("new"));
        fs::create_dir_all(old.join("sub")).unwrap();
        write_atomic(&old.join("store.json"), r#"{"bolli.v1.session": {"refreshToken": "r"}}"#).unwrap();
        fs::write(old.join("keys.json"), b"{}").unwrap();
        fs::write(old.join("sub/x"), b"x").unwrap();
        assert!(adopt_legacy_dir(&new, &old).unwrap());
        for f in ["store.json", "keys.json", "sub/x"] {
            assert_eq!(fs::read(new.join(f)).unwrap(), fs::read(old.join(f)).unwrap(), "{f}");
        }
        assert!(!new.join("store.json.adopt").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(new.join("store.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Read under the new names; the old directory keeps its file as it was
        let s = Store::open(new.join("store.json"));
        assert_eq!(s.load_value(keys::SESSION).unwrap()["refreshToken"], "r");
        assert!(fs::read_to_string(old.join("store.json")).unwrap().contains("bolli.v1.session"));
        // Once the new directory has a store, the old one is never copied again
        s.save(keys::QUALITY, &"540");
        assert!(!adopt_legacy_dir(&new, &old).unwrap());
        assert_eq!(Store::open(new.join("store.json")).load::<String>(keys::QUALITY).as_deref(), Some("540"));
    }

    #[test]
    fn no_copy_without_an_old_store() {
        let base = tempdir("adopt-none");
        let (old, new) = (base.join("old"), base.join("new"));
        // Missing old dir, or one without store.json
        assert!(!adopt_legacy_dir(&new, &old).unwrap());
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("keys.json"), b"{}").unwrap();
        assert!(!adopt_legacy_dir(&new, &old).unwrap());
        assert!(!new.exists());
        // The new dir already has a store: kept as it is
        write_atomic(&old.join("store.json"), r#"{"bolli.v1.quality": "720"}"#).unwrap();
        write_atomic(&new.join("store.json"), r#"{"kanal.v1.quality": "1080"}"#).unwrap();
        assert!(!adopt_legacy_dir(&new, &old).unwrap());
        assert_eq!(Store::open(new.join("store.json")).load::<String>(keys::QUALITY).as_deref(), Some("1080"));
        assert!(!adopt_legacy_dir(&old, &old).unwrap());
    }

    #[test]
    fn other_versions_are_left_alone() {
        let dir = tempdir("versions");
        let path = dir.join("store.json");
        fs::write(&path, br#"{"bolli.v0.session": 1, "kanal.v1.quality": "1080"}"#).unwrap();
        let s = Store::open(&path);
        assert_eq!(s.keys(), ["quality"]);
        s.save("theme", &"standard");
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["bolli.v0.session"], 1);
    }

    #[test]
    fn remove_forgets_a_key() {
        let dir = tempdir("remove");
        let path = dir.join("store.json");
        let s = Store::open(&path);
        s.save("session", &"x");
        s.remove("session");
        assert_eq!(Store::open(&path).load::<String>("session"), None);
    }

    #[test]
    fn atomic_write_leaves_no_temp_file_and_creates_the_directory() {
        let dir = tempdir("atomic");
        let path = dir.join("deep/er/store.json");
        let s = Store::open(&path);
        s.save("a", &1);
        assert!(path.exists());
        assert!(!dir.join("deep/er/store.json.tmp").exists());
        assert!(s.last_write_error().is_none());
    }

    #[test]
    fn a_failed_write_never_panics_and_keeps_memory() {
        let dir = tempdir("fail");
        // The parent "directory" is a file: the write must fail quietly
        fs::write(dir.join("file"), b"x").unwrap();
        let s = Store::open(dir.join("file/store.json"));
        s.save("a", &1);
        assert_eq!(s.load::<i32>("a"), Some(1));
        assert!(s.last_write_error().is_some());
    }

    #[test]
    fn data_dir_picks_the_first_writable_candidate() {
        let dir = tempdir("dirs");
        fs::write(dir.join("file"), b"x").unwrap();
        let bad = dir.join("file/sub");
        let good = dir.join("good");
        assert_eq!(pick_data_dir(&[bad.clone(), good.clone()]), good);
        assert!(good.is_dir());
        // None works: the last candidate
        assert_eq!(pick_data_dir(std::slice::from_ref(&bad)), bad);
    }

    #[test]
    fn many_threads_saving_keep_a_valid_file() {
        let dir = tempdir("threads");
        let path = dir.join("store.json");
        let s = Arc::new(Store::open(&path));
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let s = s.clone();
                std::thread::spawn(move || {
                    for i in 0..20 {
                        s.save(&format!("k{t}"), &i);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let again = Store::open(&path);
        assert_eq!(again.keys().len(), 8);
        assert_eq!(again.load::<i32>("k3"), Some(19));
    }
}
