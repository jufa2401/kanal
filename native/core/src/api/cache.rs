//! In-memory cache for API responses (port of src/dr/api/cache.ts): each URL is fetched at most once per TTL,
//! parallel requests for the same URL share one download, and the mapped result is kept (not the raw JSON). DR's
//! own Cache-Control is only 60 s, too short to avoid refetching on every screen change.
//!
//! Requests run on worker threads (crate::jobs), so a second asker for a URL in flight blocks until the first one
//! has its answer and takes that.

use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 200;

type Value = Arc<dyn Any + Send + Sync>;

struct Entry {
    time: Instant,
    value: Value,
}

#[derive(Default)]
struct State {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
    inflight: HashSet<String>,
    /// Counts forget() calls: a reply asked for before one is not kept
    forgets: u64,
}

pub struct Cache {
    state: Mutex<State>,
    settled: Condvar,
}

/// The app's one cache
pub fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::new)
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)] // is_kept, forget, clear: for the login (account) and the user's lists
impl Cache {
    pub fn new() -> Cache {
        Cache { state: Mutex::new(State::default()), settled: Condvar::new() }
    }

    fn remember(st: &mut State, url: &str, value: Value) {
        if !st.entries.contains_key(url) {
            st.order.push_back(url.to_string());
            if st.order.len() > MAX_ENTRIES {
                if let Some(old) = st.order.pop_front() {
                    st.entries.remove(&old);
                }
            }
        }
        st.entries.insert(url.to_string(), Entry { time: Instant::now(), value });
    }

    fn kept(st: &State, url: &str, ttl: Duration) -> Option<Value> {
        st.entries.get(url).filter(|e| e.time.elapsed() < ttl).map(|e| e.value.clone())
    }

    /// url's answer is kept (younger than ttl): asking for it now gives it at once
    pub fn is_kept(&self, url: &str, ttl: Duration) -> bool {
        Self::kept(&self.state.lock().unwrap(), url, ttl).is_some()
    }

    /// Fetch url with load, convert it with map and keep the result for ttl
    pub fn cached<R, T>(
        &self,
        url: &str,
        ttl: Duration,
        map: impl FnOnce(R) -> T,
        load: impl FnOnce(&str) -> Result<R, String>,
    ) -> Result<T, String>
    where
        T: Clone + Send + Sync + 'static,
    {
        let mut st = self.state.lock().unwrap();
        loop {
            if let Some(v) = Self::kept(&st, url, ttl) {
                if let Some(t) = v.downcast_ref::<T>() {
                    return Ok(t.clone());
                }
            }
            if !st.inflight.contains(url) {
                break;
            }
            // Shared download: wait for it; if it failed (or was forgotten), this asker loads itself
            st = self.settled.wait(st).unwrap();
        }
        st.inflight.insert(url.to_string());
        let asked = st.forgets;
        drop(st);
        let raw = load(url);
        let mut st = self.state.lock().unwrap();
        st.inflight.remove(url);
        let out = raw.map(|raw| {
            let value = map(raw);
            if asked == st.forgets {
                Self::remember(&mut st, url, Arc::new(value.clone()));
            }
            value
        });
        drop(st);
        self.settled.notify_all();
        out
    }

    /// Forget the URLs containing pattern (a list the user just changed); a request on its way is not kept either
    pub fn forget(&self, pattern: &str) {
        let mut st = self.state.lock().unwrap();
        st.forgets += 1;
        st.entries.retain(|url, _| !url.contains(pattern));
        st.order.retain(|url| !url.contains(pattern));
    }

    /// Forget everything (logging in or out changes what DR sends)
    pub fn clear(&self) {
        let mut st = self.state.lock().unwrap();
        st.forgets += 1;
        st.entries.clear();
        st.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TTL: Duration = Duration::from_secs(300);

    #[test]
    fn fetches_once_within_ttl() {
        let c = Cache::new();
        let calls = AtomicUsize::new(0);
        for _ in 0..3 {
            let v: usize = c
                .cached("u", TTL, |raw: usize| raw * 2, |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(21)
                })
                .unwrap();
            assert_eq!(v, 42);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(c.is_kept("u", TTL));
    }

    #[test]
    fn expired_is_fetched_again() {
        let c = Cache::new();
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            let _: usize = c.cached("u", Duration::ZERO, |r: usize| r, |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(1)
            }).unwrap();
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failure_is_not_kept() {
        let c = Cache::new();
        let r: Result<usize, String> = c.cached("u", TTL, |r: usize| r, |_| Err("down".into()));
        assert_eq!(r, Err("down".into()));
        assert!(!c.is_kept("u", TTL));
        let r: Result<usize, String> = c.cached("u", TTL, |r: usize| r, |_| Ok(5));
        assert_eq!(r, Ok(5));
    }

    #[test]
    fn forget_and_clear() {
        let c = Cache::new();
        let _: usize = c.cached("/lists/bookmarks?x", TTL, |r: usize| r, |_| Ok(1)).unwrap();
        let _: usize = c.cached("/page?path=/", TTL, |r: usize| r, |_| Ok(2)).unwrap();
        c.forget("bookmarks");
        assert!(!c.is_kept("/lists/bookmarks?x", TTL));
        assert!(c.is_kept("/page?path=/", TTL));
        c.clear();
        assert!(!c.is_kept("/page?path=/", TTL));
    }

    #[test]
    fn oldest_entries_go_beyond_the_cap() {
        let c = Cache::new();
        for i in 0..MAX_ENTRIES + 5 {
            let _: usize = c.cached(&format!("u{i}"), TTL, |r: usize| r, |_| Ok(i)).unwrap();
        }
        assert!(!c.is_kept("u0", TTL));
        assert!(!c.is_kept("u4", TTL));
        assert!(c.is_kept("u5", TTL));
        assert!(c.is_kept(&format!("u{}", MAX_ENTRIES + 4), TTL));
    }

    #[test]
    fn parallel_askers_share_one_download() {
        let c = Arc::new(Cache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (c, calls) = (c.clone(), calls.clone());
                std::thread::spawn(move || {
                    c.cached("u", TTL, |r: usize| r, |_| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(100));
                        Ok(7)
                    })
                    .unwrap()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), 7);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
