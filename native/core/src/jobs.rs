//! Work off the UI thread: a few worker threads run closures (API requests through the cache) and hand the result
//! back as a `Pending<T>` that the view polls each frame. A finished job wakes the main loop (it sleeps while idle).

use crate::net::Net;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// What DR did not answer is asked for again after this
pub const RETRY: Duration = Duration::from_secs(30);

/// Whether something a screen lacks is asked for now: not while a job for it is under way, nor within `RETRY` of a
/// job that brought nothing (`failed`)
pub fn ask_due(failed: Option<Instant>, waiting: bool, now: Instant) -> bool {
    !waiting && failed.is_none_or(|at| now.saturating_duration_since(at) >= RETRY)
}

type Job = Box<dyn FnOnce(&Net) + Send>;

/// Set when a job or an image finished: the main loop draws a frame
pub static WOKE: AtomicBool = AtomicBool::new(false);

static WAKE_HOOK: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Called (from a worker thread) whenever a job or an image finished, after `WOKE` is set: a host whose main loop
/// sleeps while idle asks its toolkit for a frame here (a desktop app: request a repaint). Set once at start.
pub fn set_wake_hook(hook: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE_HOOK.set(Box::new(hook));
}

pub fn wake() {
    WOKE.store(true, Ordering::Release);
    if let Some(hook) = WAKE_HOOK.get() {
        hook();
    }
}

pub fn take_wake() -> bool {
    WOKE.swap(false, Ordering::AcqRel)
}

#[derive(Clone)]
pub struct Jobs {
    tx: Sender<Job>,
}

impl Jobs {
    pub fn new(net: Net, workers: usize) -> Jobs {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..workers {
            let (rx, net) = (rx.clone(), net.clone());
            std::thread::Builder::new()
                .name(format!("job{i}"))
                .spawn(move || loop {
                    let Ok(job) = rx.lock().unwrap().recv() else { return };
                    job(&net);
                    wake();
                })
                .expect("job thread");
        }
        Jobs { tx }
    }

    /// Run f on a worker; its result arrives in the Pending
    pub fn run<T: Send + 'static>(&self, f: impl FnOnce(&Net) -> Result<T, String> + Send + 'static) -> Pending<T> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send(Box::new(move |net: &Net| {
            let _ = tx.send(f(net));
        }));
        Pending { rx: Some(rx) }
    }
}

/// A job's result on its way; poll() gives it once
pub struct Pending<T> {
    rx: Option<Receiver<Result<T, String>>>,
}

impl<T> Pending<T> {
    pub fn none() -> Pending<T> {
        Pending { rx: None }
    }

    pub fn waiting(&self) -> bool {
        self.rx.is_some()
    }

    pub fn poll(&mut self) -> Option<Result<T, String>> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(v) => {
                self.rx = None;
                Some(v)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                Some(Err("job lost".into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_did_not_come_is_asked_for_again_after_a_while() {
        let t = Instant::now();
        assert!(ask_due(None, false, t), "never asked");
        assert!(!ask_due(None, true, t), "under way");
        assert!(!ask_due(Some(t), false, t + RETRY - Duration::from_millis(1)));
        assert!(ask_due(Some(t), false, t + RETRY));
        assert!(!ask_due(Some(t), true, t + RETRY));
    }
}
