//! The desktop app's "Safe Storage" (Chrome's pattern): DR's login is kept in `store.json` sealed with AES-256-GCM,
//! under a random 256-bit key held in the OS keychain as one item (account `safe-storage-key`).
//!
//! Why not the login itself in the keychain: on macOS a later build of the app (an update: same Team ID, another
//! cdhash) may *read* an item an earlier build made, but not change or delete it (`errSecInvalidOwnerEdit`), so a
//! token renewal, a logout or a new login would fail after every update. The key item is made once and from then on
//! only read: never rewritten or deleted by the app.
//!
//! Sealed text: `v1:` + hex(12-byte random nonce ‖ ciphertext ‖ 16-byte tag), the store key (`session`) as associated
//! data. Key item: 64 hex digits.

use std::sync::Arc;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, Key, KeyInit, Nonce, Payload};

use super::store::{Sealer, SecretStore, Store};

/// The keychain item (account) holding the key
pub const KEY_ITEM: &str = "safe-storage-key";
const VERSION: &str = "v1:";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

pub struct SafeStorage {
    cipher: Aes256Gcm,
    /// Where the key lives, for the log
    keychain: String,
}

/// Never shows the key
impl std::fmt::Debug for SafeStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SafeStorage(key in {})", self.keychain)
    }
}

impl SafeStorage {
    pub fn with_key(key: &[u8; 32], keychain: &str) -> SafeStorage {
        SafeStorage { cipher: Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key)), keychain: keychain.to_string() }
    }

    /// The key from `keychain`, made there the first time (written, then read back). Err when the keychain cannot be
    /// used or holds something that is not a key: the caller keeps the login in the file in plaintext.
    pub fn from_keychain(keychain: &dyn SecretStore) -> Result<SafeStorage, String> {
        let name = keychain.name();
        let text = match keychain.get(KEY_ITEM).map_err(|e| format!("{name}: {e}"))? {
            Some(text) => text,
            None => {
                let mut key = [0u8; 32];
                getrandom::fill(&mut key).map_err(|e| format!("no random numbers ({e})"))?;
                let text = to_hex(&key);
                keychain.set(KEY_ITEM, &text).map_err(|e| format!("{name}: {e}"))?;
                let back = keychain.get(KEY_ITEM).map_err(|e| format!("{name}: {e}"))?;
                if back.as_deref() != Some(text.as_str()) {
                    return Err(format!("{name}: '{KEY_ITEM}' read back differs from what was written"));
                }
                crate::log(&format!("store: Safe Storage key made in {name}"));
                text
            }
        };
        parse_key(&text, &name)
    }

    /// The key already in `keychain`, read only: never made or written there. For the key an earlier name of the
    /// app made under its own service (Linux: the Secret Service lets any app of the session read it). Ok(None): no
    /// key there.
    pub fn existing_in(keychain: &dyn SecretStore) -> Result<Option<SafeStorage>, String> {
        let name = keychain.name();
        match keychain.get(KEY_ITEM).map_err(|e| format!("{name}: {e}"))? {
            Some(text) => parse_key(&text, &name).map(Some),
            None => Ok(None),
        }
    }
}

fn parse_key(text: &str, keychain: &str) -> Result<SafeStorage, String> {
    let key: [u8; 32] = from_hex(text.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("{keychain}: '{KEY_ITEM}' is not a 256-bit key"))?;
    Ok(SafeStorage::with_key(&key, keychain))
}

impl Sealer for SafeStorage {
    fn name(&self) -> String {
        format!("AES-256-GCM, key in {}", self.keychain)
    }

    fn seal(&self, key: &str, plain: &str) -> Result<String, String> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| format!("no random numbers ({e})"))?;
        let sealed = self
            .cipher
            .encrypt(&Nonce::<Aes256Gcm>::from(nonce), Payload { msg: plain.as_bytes(), aad: key.as_bytes() })
            .map_err(|_| "AES-GCM failed".to_string())?;
        Ok(format!("{VERSION}{}{}", to_hex(&nonce), to_hex(&sealed)))
    }

    fn open(&self, key: &str, sealed: &str) -> Result<String, String> {
        let body = sealed.strip_prefix(VERSION).ok_or("not v1")?;
        let bytes = from_hex(body)?;
        if bytes.len() < NONCE_LEN + TAG_LEN {
            return Err("too short".into());
        }
        let (nonce, rest) = bytes.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| "too short")?;
        let plain = self
            .cipher
            .decrypt(&Nonce::<Aes256Gcm>::from(nonce), Payload { msg: rest, aad: key.as_bytes() })
            .map_err(|_| "another key, or damaged".to_string())?;
        String::from_utf8(plain).map_err(|_| "not UTF-8".into())
    }
}

/// The login sealed in `store` from now on, with the key from `keychain` (an earlier build's login in the keychain
/// moves into the file). Err: no key; the login stays in the file in plaintext (the caller logs it).
pub fn use_in(store: &Store, keychain: Arc<dyn SecretStore>) -> Result<(), String> {
    let safe = SafeStorage::from_keychain(keychain.as_ref())?;
    store.use_sealer(Arc::new(safe), Some(keychain))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return Err("not hex".into());
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|_| "not hex".to_string())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::store::keys;
    use crate::api::store::testutil::{MemorySecrets, tempdir};
    use serde_json::Value;
    use std::sync::atomic::Ordering;

    const KEY: [u8; 32] = [7; 32];

    #[test]
    fn seals_and_opens_with_a_fresh_nonce_each_time() {
        let s = SafeStorage::with_key(&KEY, "test");
        let a = s.seal("session", "{\"refreshToken\":\"rt\"}").unwrap();
        let b = s.seal("session", "{\"refreshToken\":\"rt\"}").unwrap();
        assert!(a.starts_with("v1:") && !a.contains("rt"), "{a}");
        assert_ne!(a, b);
        assert_eq!(a.len(), 3 + 2 * (NONCE_LEN + "{\"refreshToken\":\"rt\"}".len() + TAG_LEN));
        assert_eq!(s.open("session", &a).unwrap(), "{\"refreshToken\":\"rt\"}");
        assert_eq!(s.open("session", &b).unwrap(), "{\"refreshToken\":\"rt\"}");
        // Unicode and empty text
        for text in ["", "Søren 📺 \u{0}"] {
            assert_eq!(s.open("session", &s.seal("session", text).unwrap()).unwrap(), text);
        }
    }

    #[test]
    fn another_key_or_another_store_key_does_not_open() {
        let sealed = SafeStorage::with_key(&KEY, "test").seal("session", "x").unwrap();
        assert!(SafeStorage::with_key(&[8; 32], "test").open("session", &sealed).is_err());
        assert!(SafeStorage::with_key(&KEY, "test").open("quality", &sealed).is_err());
    }

    #[test]
    fn damaged_sealed_text_is_an_error_not_a_panic() {
        let s = SafeStorage::with_key(&KEY, "test");
        let good = s.seal("session", "secret").unwrap();
        let mut flipped = good.clone().into_bytes();
        let last = flipped.len() - 1;
        flipped[last] = if flipped[last] == b'0' { b'1' } else { b'0' };
        for bad in [
            String::new(),
            "v1:".into(),
            "v2:00".into(),
            "v1:zz".into(),
            "v1:abc".into(),
            "v1:æø".into(),
            format!("v1:{}", "00".repeat(NONCE_LEN + TAG_LEN - 1)),
            good[..good.len() - 2].to_string(),
            String::from_utf8(flipped).unwrap(),
        ] {
            assert!(s.open("session", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_key_is_made_once_then_only_read() {
        let keychain = MemorySecrets::default();
        let first = SafeStorage::from_keychain(&keychain).unwrap();
        let held = keychain.value(KEY_ITEM).unwrap();
        assert_eq!(held.len(), 64);
        let sealed = first.seal("session", "x").unwrap();
        // An update: the item can be read, not written
        keychain.refuse_writes.store(true, Ordering::SeqCst);
        keychain.refuse_deletes.store(true, Ordering::SeqCst);
        let second = SafeStorage::from_keychain(&keychain).unwrap();
        assert_eq!(second.open("session", &sealed).unwrap(), "x");
        assert_eq!(keychain.value(KEY_ITEM).unwrap(), held);
        // Two fresh keychains give two keys
        let other = SafeStorage::from_keychain(&MemorySecrets::default()).unwrap();
        assert!(other.open("session", &sealed).is_err());
    }

    #[test]
    fn no_key_when_the_keychain_fails_or_holds_no_key() {
        let keychain = MemorySecrets::default();
        keychain.unavailable.store(true, Ordering::SeqCst);
        assert!(SafeStorage::from_keychain(&keychain).unwrap_err().contains("no keychain"));
        let keychain = MemorySecrets::default();
        keychain.refuse_writes.store(true, Ordering::SeqCst);
        assert!(SafeStorage::from_keychain(&keychain).unwrap_err().contains("write refused"));
        let keychain = MemorySecrets::default();
        keychain.garble_writes.store(true, Ordering::SeqCst);
        assert!(SafeStorage::from_keychain(&keychain).unwrap_err().contains("differs"));
        for bad in ["short", &"zz".repeat(32), &"00".repeat(31)] {
            let keychain = MemorySecrets::default();
            keychain.set(KEY_ITEM, bad).unwrap();
            assert!(SafeStorage::from_keychain(&keychain).unwrap_err().contains("not a 256-bit key"), "{bad}");
            // Never overwritten
            assert_eq!(keychain.value(KEY_ITEM).as_deref(), Some(bad));
        }
    }

    #[test]
    fn an_existing_key_is_read_never_made() {
        let keychain = MemorySecrets::default();
        assert!(SafeStorage::existing_in(&keychain).unwrap().is_none());
        assert!(keychain.value(KEY_ITEM).is_none(), "nothing made");
        let made = SafeStorage::from_keychain(&keychain).unwrap();
        let sealed = made.seal("session", "x").unwrap();
        keychain.refuse_writes.store(true, Ordering::SeqCst);
        let read = SafeStorage::existing_in(&keychain).unwrap().unwrap();
        assert_eq!(read.open("session", &sealed).unwrap(), "x");
        let broken = MemorySecrets::default();
        broken.set(KEY_ITEM, "short").unwrap();
        assert!(SafeStorage::existing_in(&broken).unwrap_err().contains("not a 256-bit key"));
        broken.unavailable.store(true, Ordering::SeqCst);
        assert!(SafeStorage::existing_in(&broken).unwrap_err().contains("no keychain"));
    }

    fn session(refresh: &str) -> Value {
        serde_json::json!({"refreshToken": refresh, "account": null, "profile": null, "profileId": "p", "name": "N"})
    }

    fn raw_file(path: &std::path::Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// The update an M1 Mac mini showed: build A makes the key and seals the login; build B can only read the keychain,
    /// yet renews, logs out and logs in again
    #[test]
    fn across_an_update_renewal_logout_and_login_never_write_the_keychain() {
        let dir = tempdir("safe-update");
        let path = dir.join("store.json");
        Store::open(&path).save(keys::SESSION, &session("plain"));
        let keychain = Arc::new(MemorySecrets::default());
        let a = Store::open(&path);
        use_in(&a, keychain.clone()).unwrap();
        let raw = raw_file(&path);
        assert!(raw.get("kanal.v1.session").is_none());
        assert!(raw["kanal.v1.session_enc"].as_str().unwrap().starts_with("v1:"));
        assert!(!raw.to_string().contains("plain"));
        let item = keychain.value(KEY_ITEM).unwrap();
        // B
        keychain.refuse_writes.store(true, Ordering::SeqCst);
        keychain.refuse_deletes.store(true, Ordering::SeqCst);
        let b = Store::open(&path);
        use_in(&b, keychain.clone()).unwrap();
        assert_eq!(b.load_value(keys::SESSION), Some(session("plain")));
        b.save(keys::SESSION, &session("renewed"));
        let c = Store::open(&path);
        use_in(&c, keychain.clone()).unwrap();
        assert_eq!(c.load_value(keys::SESSION), Some(session("renewed")));
        c.remove(keys::SESSION);
        assert!(raw_file(&path).get("kanal.v1.session_enc").is_none());
        c.save(keys::SESSION, &session("again"));
        let d = Store::open(&path);
        use_in(&d, keychain.clone()).unwrap();
        assert_eq!(d.load_value(keys::SESSION), Some(session("again")));
        assert_eq!(keychain.value(KEY_ITEM).unwrap(), item);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn without_a_key_the_login_stays_in_the_file() {
        let dir = tempdir("safe-nokey");
        let path = dir.join("store.json");
        Store::open(&path).save(keys::SESSION, &session("r"));
        let keychain = Arc::new(MemorySecrets::default());
        keychain.unavailable.store(true, Ordering::SeqCst);
        let s = Store::open(&path);
        assert!(use_in(&s, keychain).is_err());
        assert_eq!(s.load_value(keys::SESSION), Some(session("r")));
        assert_eq!(raw_file(&path)["kanal.v1.session"]["refreshToken"], "r");
    }

    #[test]
    fn a_sealed_login_whose_key_is_gone_is_no_login() {
        let dir = tempdir("safe-lostkey");
        let path = dir.join("store.json");
        let s = Store::open(&path);
        use_in(&s, Arc::new(MemorySecrets::default())).unwrap();
        s.save(keys::SESSION, &session("r"));
        // The key item deleted by hand: a new key, the old login does not open
        let again = Store::open(&path);
        use_in(&again, Arc::new(MemorySecrets::default())).unwrap();
        assert_eq!(again.load_value(keys::SESSION), None);
    }
}
