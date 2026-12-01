//! The desktop helper's lifecycle on the app's side (plan 4.2, 4.5; the process itself is the
//! `winfer-desktop-helper` crate): found inside the bundle (or next to the binary in dev
//! builds), started on demand as its own responsible process, restarted when it crashed (a few
//! times a minute at most), and stopped with winfer (it quits on its own when winfer's end of
//! its stdin closes). Every call blocks on a local socket: call them off the UI thread, except
//! [`info`], which only reads what the last call saw.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use winfer_core::jarvis_policy::NeverTouchList;
use winfer_desktop_helper::client::{Connection, HelperProcess, Launch};
use winfer_desktop_helper::proto::Status;

/// Restarts allowed per [`RESTART_WINDOW`].
const MAX_STARTS: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// What the settings show about the helper.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// Found at all (bundled, or built next to the app in dev builds).
    pub present: bool,
    /// Inside the app bundle, so its signature is its own and the app's is checked on connect.
    pub bundled: bool,
    pub running: bool,
    /// Started as its own responsible process (its permissions aren't winfer's).
    pub disclaimed: bool,
    pub status: Option<Status>,
    pub error: Option<String>,
}

#[derive(Default)]
struct State {
    process: Option<HelperProcess>,
    conn: Option<Connection>,
    starts: VecDeque<Instant>,
    /// It was wanted once: a crash brings it back.
    wanted: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static INFO: Mutex<Option<Info>> = Mutex::new(None);

fn identifier() -> String {
    winfer_core::backend::identifier()
}

/// Where the helper is and keeps its things; `None` if there is none (other platforms, or a dev
/// build without it).
pub fn launch() -> Option<Launch> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let exe = winfer_desktop_helper::bundled_helper(&exe)
        .filter(|p| p.exists())
        .or_else(|| Some(exe.with_file_name(winfer_desktop_helper::HELPER_EXE)).filter(|p| cfg!(debug_assertions) && p.exists()))?;
    let id = identifier();
    Some(Launch {
        exe,
        // Short: a socket path holds 104 bytes. TMPDIR is the user's own.
        runtime_dir: std::env::temp_dir().join(format!("wdh-{id}")),
        data_dir: data_dir(&id),
    })
}

/// The helper bundle that runs (the copy outside winfer.app), once it was started; `None` for a
/// bare dev build. Shown in Finder so the user can add it to Screen Recording.
pub fn running_bundle() -> Option<PathBuf> {
    launch().and_then(|l| winfer_desktop_helper::client::staged_bundle(&l)).filter(|p| p.exists())
}

/// Shows the helper bundle in Finder (see [`running_bundle`]).
pub fn reveal_bundle() {
    if let Some(p) = running_bundle() {
        let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
    }
}

fn data_dir(id: &str) -> PathBuf {
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(format!("{id}.desktop-helper"))
}

/// The helper's never-touch list as it last said. Its file is sealed with a key only the
/// helper can read, so the app takes the list from the helper's answers, not the file.
static LIST: Mutex<Option<NeverTouchList>> = Mutex::new(None);
/// Settings → Jarvis → "Act without asking", as the helper last reported or saved.
static AUTO_APPROVE: AtomicBool = AtomicBool::new(false);

/// The never-touch list the app's own checks use: the helper's, or the shipped defaults until
/// it has said (never less than those).
pub fn never_touch() -> NeverTouchList {
    LIST.lock().clone().unwrap_or_else(NeverTouchList::with_defaults)
}

/// The helper answered with its list.
pub fn remember_list(list: &NeverTouchList) {
    *LIST.lock() = Some(list.clone());
}

/// Whether Settings → Jarvis → "Act without asking" is enabled, as last reported by the helper.
pub fn auto_approve() -> bool {
    AUTO_APPROVE.load(Ordering::Relaxed)
}

/// Remembers a change to Settings → Jarvis → "Act without asking" from the settings UI.
pub fn remember_auto_approve(on: bool) {
    AUTO_APPROVE.store(on, Ordering::Relaxed);
    if let Some(st) = INFO.lock().as_mut().and_then(|i| i.status.as_mut()) {
        st.auto_approve = on;
    }
}

fn fetch_list() {
    if let Ok(winfer_desktop_helper::proto::Response::NeverTouch { list, .. }) = with(|c| c.ui().never_touch()) {
        remember_list(&list);
    }
}

/// What the last call saw (never blocks on the helper).
pub fn info() -> Info {
    INFO.lock().clone().unwrap_or_else(|| {
        let l = launch();
        Info { present: l.is_some(), bundled: l.as_ref().is_some_and(|l| winfer_desktop_helper::containing_app(&l.exe).is_some()), ..Default::default() }
    })
}

fn set_info(s: &mut State, status: Option<Status>, error: Option<String>) {
    if let Some(st) = &status {
        AUTO_APPROVE.store(st.auto_approve, Ordering::Relaxed);
    }
    let l = launch();
    let running = s.process.as_mut().is_some_and(HelperProcess::alive);
    let mut info = INFO.lock();
    let old = info.take().unwrap_or_default();
    *info = Some(Info {
        present: l.is_some(),
        bundled: l.as_ref().is_some_and(|l| winfer_desktop_helper::containing_app(&l.exe).is_some()),
        running,
        disclaimed: s.process.as_ref().is_some_and(|p| p.disclaimed),
        status: status.or(old.status.filter(|_| running)),
        error,
    });
}

/// Starts it if it isn't running (or crashed), within the restart limit.
fn ensure(s: &mut State) -> Result<(), String> {
    s.wanted = true;
    if s.process.as_mut().is_some_and(HelperProcess::alive) {
        return Ok(());
    }
    s.conn = None;
    s.process = None;
    let launch = launch().ok_or(if cfg!(target_os = "macos") { "The desktop helper isn't part of this build." } else { "The desktop helper is not available on this platform." })?;
    let now = Instant::now();
    s.starts.retain(|t| now.duration_since(*t) < RESTART_WINDOW);
    if s.starts.len() >= MAX_STARTS {
        return Err("The desktop helper keeps stopping; it is started again in a minute.".into());
    }
    s.starts.push_back(now);
    let p = HelperProcess::start(&launch).map_err(|e| format!("Couldn't start the desktop helper: {e}"))?;
    s.process = Some(p);
    Ok(())
}

/// Runs `f` on a connection to the helper, starting (or restarting) it first; one retry on a
/// broken connection. Blocks.
pub fn with<R>(mut f: impl FnMut(&mut Connection) -> io::Result<R>) -> Result<R, String> {
    let mut guard = STATE.lock();
    let s = guard.get_or_insert_with(State::default);
    let mut last = String::new();
    for _ in 0..2 {
        if let Err(e) = ensure(s) {
            set_info(s, None, Some(e.clone()));
            return Err(e);
        }
        if s.conn.is_none() {
            match s.process.as_ref().map(HelperProcess::connect) {
                Some(Ok(c)) => s.conn = Some(c),
                Some(Err(e)) => {
                    last = format!("Couldn't reach the desktop helper: {e}");
                    continue;
                }
                None => continue,
            }
        }
        let conn = s.conn.as_mut().expect("connected");
        match f(conn) {
            Ok(r) => {
                set_info(s, None, None);
                return Ok(r);
            }
            Err(e) => {
                s.conn = None;
                last = format!("The desktop helper didn't answer: {e}");
            }
        }
    }
    set_info(s, None, Some(last.clone()));
    Err(last)
}

/// Asks for its status (starting it if needed) and keeps it for [`info`]. Blocks.
pub fn refresh() -> Info {
    fetch_list();
    let r = with(|c| c.ui().status());
    if let Ok(winfer_desktop_helper::proto::Response::Status(st)) = r {
        let mut guard = STATE.lock();
        if let Some(s) = guard.as_mut() {
            set_info(s, Some(st), None);
        }
    }
    info()
}

/// Brings it back if it was running once and crashed, and fetches its list + status on first sync.
/// Blocks (briefly when nothing's wrong).
pub fn keep_alive() {
    let wanted = STATE.lock().as_mut().is_some_and(|s| s.wanted && !s.process.as_mut().is_some_and(HelperProcess::alive));
    let needs_sync = launch().is_some() && (LIST.lock().is_none() || INFO.lock().as_ref().is_none_or(|i| i.status.is_none() && i.error.is_none()));
    if wanted || needs_sync {
        refresh();
    }
}

/// Stops it (winfer quits).
pub fn stop() {
    if let Some(s) = STATE.lock().as_mut() {
        s.wanted = false;
        s.conn = None;
        if let Some(mut p) = s.process.take() {
            p.stop();
        }
    }
}
