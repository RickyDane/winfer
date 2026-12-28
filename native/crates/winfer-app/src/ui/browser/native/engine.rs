//! Runs `winfer-cef` for the panel. GPUI is in the middle of an update wherever the panel calls in
//! here, so whatever may come back into it goes through [`winfer_cef::on_main`].

use super::super::context_menu::{self, ContextProbe, MenuItemEntry};
use super::{Edit, Event};
use crate::ui::hole::Hole;
use gpui_kit::{App, Bounds, DispatchPhase, Hitbox, Hsla, MouseMoveEvent, MouseUpEvent, Pixels, Rgba, Window, WindowId};
#[cfg(target_os = "macos")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use winfer_backend::browser::{embedded, log};

mod guard;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{cover, paints_still, shielded, toasts_at};

#[cfg(target_os = "macos")]
const FRAMEWORK: &str = "Chromium Embedded Framework.framework";
#[cfg(target_os = "macos")]
const HELPER: &str = "winfer-browser-helper";
/// Starting takes well under a second; the main thread may be busy before it.
const START_WITHIN: Duration = Duration::from_secs(30);

static AVAILABLE: AtomicBool = AtomicBool::new(false);

type Events = (async_channel::Sender<Event>, async_channel::Receiver<Event>);
static EVENTS: LazyLock<Events> = LazyLock::new(async_channel::unbounded);

struct Parts {
    framework: PathBuf,
    helper: PathBuf,
}

/// The Chromium beside this app (`native/scripts` puts it there).
#[cfg(target_os = "macos")]
fn bundled() -> Option<Parts> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let contents = exe.parent()?.parent()?;
    let parts = Parts { framework: contents.join("Frameworks").join(FRAMEWORK), helper: contents.join("MacOS").join(HELPER) };
    (parts.framework.is_dir() && parts.helper.is_file()).then_some(parts)
}

/// WebView2 is the system's: nothing comes with the app.
#[cfg(windows)]
fn bundled() -> Option<Parts> {
    Some(Parts { framework: PathBuf::new(), helper: PathBuf::new() })
}

/// What to run, if pages are to be native views here.
fn parts() -> Option<Parts> {
    if std::env::var("WINFER_BROWSER_ENGINE").is_ok_and(|v| v == "stream") {
        return None;
    }
    bundled().filter(|_| winfer_cef::supported())
}

fn dir() -> PathBuf {
    crate::backend::data_dir().join("browser").join("engine")
}

/// Loads Chromium, without starting it. Before the app starts any threads: see [`winfer_cef::load`].
pub fn load() {
    let Some(parts) = parts() else { return };
    let dir = dir();
    if guard::tripped(&dir) || std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    guard::starting(&dir);
    winfer_cef::load(&parts.framework);
    guard::loaded(&dir);
}

/// Offers the engine to the backend, which starts it with the first page. Before the app's first
/// window opens.
pub fn setup(cx: &mut App) {
    let Some(parts) = parts() else { return };
    let dir = dir();
    if guard::tripped(&dir) {
        log::write("error", "the browser brought winfer down twice as it started: pages are streamed until the next update");
        return;
    }
    winfer_cef::log_to(log::write);
    winfer_cef::prepare();
    AVAILABLE.store(true, Ordering::SeqCst);
    #[cfg(windows)]
    windows::register(cx);
    cx.on_window_closed(|_, id| forget(id)).detach();
    let started: Mutex<Option<Result<u16, String>>> = Mutex::default();
    embedded::offer(move || started.lock().unwrap().get_or_insert_with(|| start(&parts, &dir)).clone());
}

fn start(parts: &Parts, dir: &Path) -> Result<u16, String> {
    let config = winfer_cef::Config {
        framework: parts.framework.clone(),
        helper: parts.helper.clone(),
        log_file: dir.join("chromium.log"),
        data_dir: dir.join("data"),
        switches: embedded::switches()?,
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("no folder for the browser: {e}"))?;
    guard::starting(dir);
    let (tx, rx) = std::sync::mpsc::channel();
    winfer_cef::on_main(move || _ = tx.send(winfer_cef::start(config, Arc::new(Host))));
    let port = rx.recv_timeout(START_WITHIN).map_err(|_| "the browser didn't start in time".to_string())?;
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        // Long enough for its first pages and its GPU process.
        std::thread::sleep(Duration::from_secs(10));
        guard::fine(&dir);
    });
    port
}

/// Whether windows are made for pages to show in them.
pub fn available() -> bool {
    AVAILABLE.load(Ordering::SeqCst)
}

/// Whether this machine's pages are native views.
pub fn active() -> bool {
    available() && embedded::active()
}

/// Runs `rest`, which ends what else the app runs and saves the pages' cookies, then ends the
/// browser. It works on the main thread, which is here: `rest` gets one of its own.
pub fn shutdown(rest: impl FnOnce() + Send + 'static) {
    if !winfer_cef::is_running() {
        return rest();
    }
    #[cfg(windows)]
    winfer_cef::ending();
    let rest = std::thread::spawn(rest);
    let until = std::time::Instant::now() + Duration::from_secs(10);
    winfer_cef::run_until(|| rest.is_finished() || std::time::Instant::now() > until);
    winfer_cef::stop();
    guard::fine(&dir());
}

pub fn events() -> Option<async_channel::Receiver<Event>> {
    available().then(|| EVENTS.1.clone())
}

struct Host;

fn probe(at: &winfer_cef::MenuAt) -> ContextProbe {
    ContextProbe {
        link_url: at.link.clone().unwrap_or_default(),
        has_image: at.image.is_some(),
        image_src: at.image.clone().unwrap_or_default(),
        editable: at.editable,
        has_selection: at.selection.is_some(),
        can_go_back: at.can_go_back,
        can_go_forward: at.can_go_forward,
    }
}

impl winfer_cef::Host for Host {
    fn event(&self, event: winfer_cef::Event) {
        let event = match event {
            winfer_cef::Event::Popup { opened, opener, foreground } => Event::Popup { target: opened.target, opener, foreground },
            winfer_cef::Event::Found { target, count, index } => Event::Found { target, count: count.max(0) as u64, index: index.max(0) as u64 },
            winfer_cef::Event::Menu { target, command, at } => Event::Menu { target, command, at: (at.x as f32, at.y as f32), info: probe(&at) },
            winfer_cef::Event::Focused { target } => Event::Focused { target },
            winfer_cef::Event::Closed { .. } => return,
            #[cfg(windows)]
            winfer_cef::Event::Cursor { target } => Event::Cursor { target },
        };
        _ = EVENTS.0.try_send(event);
    }

    fn menu(&self, at: &winfer_cef::MenuAt) -> Vec<winfer_cef::MenuEntry> {
        context_menu::native_entries(&probe(at))
            .into_iter()
            .map(|entry| match entry {
                MenuItemEntry::Separator => winfer_cef::MenuEntry::Separator,
                MenuItemEntry::Action { label, disabled, action, .. } => winfer_cef::MenuEntry::Item { command: action as i32, label: label.into(), enabled: !disabled },
            })
            .collect()
    }
}

/// A window's GPUI view, as a number: it goes to jobs that run while the window is there, or find
/// that it isn't.
type HostView = usize;

#[cfg(windows)]
fn host_view(window: &Window) -> Option<HostView> {
    windows::host(window)
}

#[cfg(target_os = "macos")]
fn host_view(window: &Window) -> Option<HostView> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr() as HostView),
        _ => None,
    }
}

#[derive(Clone, PartialEq)]
struct Placed {
    target: String,
    host: HostView,
    frame: winfer_cef::ViewFrame,
}

thread_local! {
    static PLACED: RefCell<HashMap<WindowId, Placed>> = RefCell::default();
    static BACKDROPS: RefCell<HashMap<WindowId, Hsla>> = RefCell::default();
    /// Whether the panel last wanted the keyboard for its page.
    static WANTS_KEYS: Cell<bool> = const { Cell::new(false) };
}

/// Colours what is behind everything in the window.
pub fn backdrop(window: &Window, color: Hsla) {
    if !available() {
        return;
    }
    let id = window.window_handle().window_id();
    if BACKDROPS.with_borrow_mut(|b| b.insert(id, color)) == Some(color) {
        return;
    }
    let Some(host) = host_view(window) else { return };
    #[cfg(debug_assertions)]
    NEWEST.set(host);
    let c = Rgba::from(color);
    winfer_cef::on_main(move || winfer_cef::set_backdrop(host as *mut c_void, [c.r, c.g, c.b].map(f64::from)));
}

/// Puts the page into the hole the window was drawn with, or takes it out of the window.
pub fn settle(window: &Window, hole: Option<Hole>) {
    if !available() {
        return;
    }
    let id = window.window_handle().window_id();
    // A window shows pages once it is composed for them.
    #[cfg(windows)]
    if let Some(hole) = &hole {
        if host_view(window).is_none() {
            return windows::ensure(window);
        }
        windows::frame(window, hole.bounds);
    }
    let next = hole.and_then(|hole| {
        let (at, size) = (hole.bounds.origin, hole.bounds.size);
        let frame = winfer_cef::ViewFrame { x: at.x.as_f32().into(), y: at.y.as_f32().into(), width: size.width.as_f32().into(), height: size.height.as_f32().into(), radius: hole.radius.as_f32().into() };
        Some(Placed { target: hole.target, host: host_view(window)?, frame })
    });
    let before = PLACED.with_borrow_mut(|p| match next.clone() {
        Some(next) => p.insert(id, next),
        None => p.remove(&id),
    });
    if before == next {
        return;
    }
    #[cfg(windows)]
    if before.as_ref().map(|b| &b.target) != next.as_ref().map(|n| &n.target) {
        windows::swapped(id, next.is_none());
    }
    // Another window may show it by now.
    let gone = before.filter(|b| next.as_ref().is_none_or(|n| n.target != b.target) && !PLACED.with_borrow(|p| p.values().any(|o| o.target == b.target)));
    winfer_cef::on_main(move || {
        if let Some(Placed { target, host, frame }) = next {
            winfer_cef::place(&target, Some((host as *mut c_void, frame)));
        }
        if let Some(gone) = gone {
            winfer_cef::place(&gone.target, None);
        }
    });
}

fn forget(id: WindowId) {
    #[cfg(windows)]
    windows::forget(id);
    BACKDROPS.with_borrow_mut(|b| b.remove(&id));
    let Some(gone) = PLACED.with_borrow_mut(|p| p.remove(&id)) else { return };
    if !PLACED.with_borrow(|p| p.values().any(|o| o.target == gone.target)) {
        winfer_cef::on_main(move || winfer_cef::place(&gone.target, None));
    }
}

/// Lets the page have the mouse where nothing of the window is over it, unless `keep`. While the
/// page's element paints.
pub fn mouse(window: &mut Window, hitbox: Hitbox, keep: bool) {
    let Some(host) = host_view(window) else { return };
    #[cfg(windows)]
    {
        windows::cursor(window, &hitbox);
        windows::listen(window, host, &hitbox, keep);
    }
    let covered = keep || !hitbox.is_hovered(window);
    winfer_cef::on_main(move || winfer_cef::set_covered(host as *mut c_void, covered));
    window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, _| {
        if phase == DispatchPhase::Capture {
            winfer_cef::set_covered(host as *mut c_void, keep || !hitbox.is_hovered(window));
        }
    });
    // A press on a button of the window's takes the keyboard from the page, without the panel
    // losing GPUI's focus: it goes back.
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
        if phase == DispatchPhase::Bubble {
            winfer_cef::on_main(move || {
                if WANTS_KEYS.get()
                    && let Some(target) = shown_in(host)
                    && !winfer_cef::page_has_focus(host as *mut c_void)
                    && !winfer_cef::other_has_focus(host as *mut c_void)
                {
                    winfer_cef::focus(&target, true);
                }
            });
        }
    });
}

/// Where the page is (`rect`, `hitbox`): what the window paints there, after all else of the page's
/// element. On Windows the page is above all of it; while something is over the page, it paints a
/// still of the page there instead.
pub fn paint_still(window: &mut Window, rect: Bounds<Pixels>, hitbox: &Hitbox) {
    #[cfg(windows)]
    windows::paint_still(window, rect, hitbox.clone());
    #[cfg(not(windows))]
    let _ = (window, rect, hitbox);
}

/// After a frame the app's root view drew: whether something is over the page now (Windows).
pub fn watch(window: &mut Window) {
    #[cfg(windows)]
    windows::watch(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Whether the window has something unseen over all of it, for a resize (Windows).
#[cfg(not(windows))]
pub fn shielded(_: &Window, _: bool) {}

/// Whether the window is composed for a page, so one can show in it.
#[cfg(windows)]
pub fn shows_pages(window: &Window) -> bool {
    host_view(window).is_some()
}

/// Whether the window's page shows above all the window paints, as it does on Windows but for while
/// a still stands in for it: what is to show over it goes in a window of its own ([`cover`]).
pub fn page_on_top(window: &Window) -> bool {
    #[cfg(windows)]
    return host_view(window).is_some() && !windows::stilled(window);
    #[cfg(not(windows))]
    {
        _ = window;
        false
    }
}

fn shown_in(host: HostView) -> Option<String> {
    PLACED.with_borrow(|p| p.values().find(|p| p.host == host).map(|p| p.target.clone()))
}

/// Gives the page the keyboard, or takes it. While the page's element paints.
///
/// Only while its window is the active one: GPUI keeps an inactive window's focus, and handing
/// the page the keyboard there (WebView2's `MoveFocus`, say) would activate that window, taking
/// it from the one the user is typing in (the undocked browser stole the composer's clicks so).
/// The window repaints as it's activated again, and the page gets the keyboard back then.
///
/// Nor from another page in the window (a plugin's, an HTML file's): a click into one doesn't
/// reach GPUI, so the panel still has GPUI's focus, and any repaint would take the keyboard back.
/// A click on something of GPUI's takes it from that page first (`Root::reclaim_keyboard`).
pub fn keyboard(window: &Window, target: &str, wanted: bool) {
    let Some(host) = host_view(window) else { return };
    let active = window.is_window_active();
    WANTS_KEYS.set(wanted);
    let target = target.to_string();
    winfer_cef::on_main(move || {
        #[cfg(windows)]
        winfer_cef::wants_keys(host as *mut c_void, wanted);
        // Meanwhile it may be elsewhere, or the panel may have changed its mind.
        if WANTS_KEYS.get() != wanted || shown_in(host).is_none_or(|t| t != target) {
            return;
        }
        match (wanted, winfer_cef::page_has_focus(host as *mut c_void)) {
            (true, false) if active && !winfer_cef::other_has_focus(host as *mut c_void) => winfer_cef::focus(&target, true),
            (false, true) => winfer_cef::focus_host(host as *mut c_void),
            _ => {}
        }
    });
}

fn with(target: &str, f: impl FnOnce(&str) + Send + 'static) {
    let target = target.to_string();
    winfer_cef::on_main(move || f(&target));
}

pub fn set_zoom(target: &str, factor: f32) {
    with(target, move |t| winfer_cef::set_zoom(t, factor.into()));
}

pub fn edit(target: &str, command: Edit) {
    let command = match command {
        Edit::Undo => winfer_cef::Edit::Undo,
        Edit::Redo => winfer_cef::Edit::Redo,
        Edit::Cut => winfer_cef::Edit::Cut,
        Edit::Copy => winfer_cef::Edit::Copy,
        Edit::Paste => winfer_cef::Edit::Paste,
        Edit::SelectAll => winfer_cef::Edit::SelectAll,
    };
    with(target, move |t| winfer_cef::edit(t, command));
}

/// `again`: on to the next match (or the one before) of the same text.
pub fn find(target: &str, query: &str, forward: bool, again: bool) {
    let query = query.to_string();
    with(target, move |t| winfer_cef::find(t, &query, forward, again));
}

pub fn stop_finding(target: &str) {
    with(target, winfer_cef::stop_finding);
}

/// On the element at a point of the view, if one is given.
pub fn show_dev_tools(target: &str, at: Option<(f32, f32)>) {
    with(target, move |t| winfer_cef::show_dev_tools(t, at.map(|(x, y)| (x as i32, y as i32))));
}

// The window made last, or that shows a page.
#[cfg(debug_assertions)]
thread_local!(static NEWEST: Cell<HostView> = const { Cell::new(0) });

/// Development aid: `line` is run as `winfer_cef::drive` says, in the window that shows a page (or
/// last did), and answered in `answers`.
#[cfg(debug_assertions)]
pub fn drive(line: &str, answers: PathBuf) {
    let line = line.to_string();
    winfer_cef::on_main(move || {
        if let Some(host) = PLACED.with_borrow(|p| p.values().next().map(|p| p.host)) {
            NEWEST.set(host);
        }
        let answer = match NEWEST.get() {
            0 => None,
            host => winfer_cef::drive::run(host as *mut c_void, &line),
        };
        let shown = PLACED.with_borrow(|p| p.values().map(|p| format!("{} {:?}", p.target, p.frame)).collect::<Vec<_>>().join("; "));
        _ = std::fs::write(answers, format!("{} shown=[{shown}]", answer.unwrap_or_else(|| "unknown".into())));
    });
}
