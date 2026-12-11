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
/// The GPU setting it was started with.
static GPU: OnceLock<bool> = OnceLock::new();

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

/// Whether the GPU setting changed since it started. It only starts once: the app has to restart.
pub(super) fn gpu_changed() -> bool {
    GPU.get().is_some_and(|gpu| *gpu != super::chrome::hardware_acceleration())
}

/// Its port, starting it if needed; None when the headless one is to be used.
pub(super) fn port() -> Option<u16> {
    if !active() {
        return None;
    }
    GPU.get_or_init(super::chrome::hardware_acceleration);
    match START.get()?() {
        Ok(port) => Some(port),
        Err(err) => {
            super::log::warning!("the app's own browser didn't start, using a headless one: {err}");
            FAILED.store(true, Ordering::SeqCst);
            None
        }
    }
}

/// What to start it with, as the headless one is (`chrome::launch_args`).
#[allow(dead_code)] // used by the native app
pub fn switches() -> Result<Vec<(String, Option<String>)>, String> {
    let mut switches = vec![
        ("disable-features".to_string(), Some("Translate,MediaRouter,CalculateNativeWinOcclusion,ApproximateGeolocationPermission".to_string())),
        ("disable-background-timer-throttling".into(), None),
        ("disable-renderer-backgrounding".into(), None),
        ("disable-ipc-flooding-protection".into(), None),
        ("disable-component-update".into(), None),
        ("disable-background-networking".into(), None),
        // Profiles are in memory: nothing needs a key, which macOS would ask the user about.
        ("use-mock-keychain".into(), None),
    ];
    if !super::chrome::hardware_acceleration() {
        switches.push(("disable-gpu".into(), None));
    }
    let hosts = super::chrome::trusted_hosts()?;
    if !hosts.is_empty() {
        switches.push(("auth-server-allowlist".into(), Some(hosts)));
    }
    Ok(switches)
}
