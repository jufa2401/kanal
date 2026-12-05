//! DR's APIs (ports of src/dr/api/*.ts). Blocking calls run on worker threads, never on the UI thread.

#[allow(dead_code)]
pub mod account;
#[allow(dead_code)]
pub mod auth;
pub mod cache;
pub mod catalog;
#[allow(dead_code)]
pub mod http;
pub mod kept;
// Quality, the saved wish keys and `Wishes::from_saved`: for the settings phase
#[allow(dead_code)]
pub mod playback;
#[cfg(feature = "safe-storage")]
pub mod safe_storage;
#[allow(dead_code)]
pub mod schedules;
#[allow(dead_code)]
pub mod search;
#[allow(dead_code)]
pub mod store;
