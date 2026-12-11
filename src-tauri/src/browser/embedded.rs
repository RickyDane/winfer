//! A Chromium inside the app itself, whose tabs the panel shows as native views, in place of the
//! headless one this module otherwise launches. The app offers it ([`offer`]); everything here
//! goes over DevTools either way, so workspaces, agents and phones use both the same.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Starts it, or finds it started, and returns the port of its DevTools endpoint. May block; not
/// called on the main thread.
type Start = Box<dyn Fn() -> Result<u16, String> + Send + Sync>;

static START: OnceLock<Start> = OnceLock::new();
static FAILED: AtomicBool = AtomicBool::new(false);

/// Lets browsers be the app's own from now on.
#[allow(dead_code)] // used by the native app
pub fn offer(start: impl Fn() -> Result<u16, String> + Send + Sync + 'static) {
    let _ = START.set(Box::new(start));
}

/// Whether browsers are the app's own. False again once it failed to start: the headless one
/// takes over.
pub fn active() -> bool {
    START.get().is_some() && !FAILED.load(Ordering::SeqCst)
}

/// Its port, starting it if needed; None when the headless one is to be used.
pub(super) fn port() -> Option<u16> {
    if !active() {
        return None;
    }
    match START.get()?() {
        Ok(port) => Some(port),
        Err(err) => {
            super::log::warning!("the app's own browser didn't start, using a headless one: {err}");
            FAILED.store(true, Ordering::SeqCst);
            None
        }
    }
}
