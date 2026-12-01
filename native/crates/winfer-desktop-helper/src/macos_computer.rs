//! macOS computer control (plan 2.5): reads the actual target of an action from the screen
//! ([`resolve`]), and runs authorized actions ([`perform`]) through `computer.swift`. The
//! decisions (what a picture leaves out, how the tree is pruned) are in [`crate::computer`].
//! Accessibility actions (AXPress, setting a value) are preferred over synthetic clicks.

use std::ffi::{CString, c_char, c_void};

use serde_json::{Value, json};
use winfer_core::jarvis_policy::{ComputerAction, ComputerKind, NeverTouchList, Target, is_browser};

use winfer_core::observe::Outcome;

use crate::observe;
use crate::computer::{self, ElementInfo, Frame, InputArgs, Key, Limits, RawNode, ShotArgs, WindowInfo, capture_plan_for, focused_window, target_of, window_at};
use crate::proto::Permission;
use crate::service::CapError;

type JsonCallback = extern "C" fn(*mut c_void, *const c_char);

unsafe extern "C" {
    fn wf_cu_windows(ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_app_info(pid: i32, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_app_windows(pid: i32, is_browser: bool, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_tree(pid: i32, max_depth: i32, max_nodes: i32, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_element(id: *const c_char, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_element_at(x: f64, y: f64, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_focused(ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_ax_action(id: *const c_char, action: *const c_char) -> i32;
    fn wf_cu_ax_set_value(id: *const c_char, text: *const c_char) -> i32;
    fn wf_cu_ax_focus(id: *const c_char) -> i32;
    fn wf_cu_click(x: f64, y: f64, button: i32, count: i32) -> bool;
    fn wf_cu_key(code: u16, ch: u32, flags: u64, pid: i32) -> bool;
    fn wf_cu_type(text: *const c_char, pid: i32) -> bool;
    fn wf_cu_activate(pid: i32) -> bool;
    fn wf_cu_open_url(url: *const c_char, bundle: *const c_char, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_scroll(x: f64, y: f64, dx: i32, dy: i32) -> bool;
    fn wf_cu_find_app(name: *const c_char, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_open_app(bundle: *const c_char, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_capture(request: *const c_char, ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_frontmost(ctx: *mut c_void, cb: JsonCallback);
    fn wf_cu_run_main();
    fn wf_ob_state(ctx: *mut c_void, cb: JsonCallback);
    fn wf_ob_front(pid: i32, max_nodes: i32, ctx: *mut c_void, cb: JsonCallback);
}

/// Runs NSApplication's main run loop on this (the main) thread, as an accessory app (no Dock
/// icon); never returns. AppKit, NSWorkspace, Accessibility and ScreenCaptureKit work is sent
/// here from the IPC threads.
pub fn run_main_loop() -> ! {
    unsafe { wf_cu_run_main() };
    std::process::exit(0)
}

/// The never-touch apps with windows on screen now (names), for the self-test.
pub fn never_touch_on_screen(list: &NeverTouchList) -> Vec<String> {
    let mut names: Vec<String> = windows(ax_trusted_now())
        .iter()
        .filter(|w| w.layer == 0 && list.check_app(w.bundle_id.as_deref(), w.app_name.as_deref()).is_some())
        .map(|w| w.app_name.clone().or_else(|| w.bundle_id.clone()).unwrap_or_default())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn ax_trusted_now() -> bool {
    crate::macos::ax_trusted()
}

/// The front app: (bundle id, name, pid).
pub fn frontmost() -> (Option<String>, Option<String>, i32) {
    let v = ask(|ctx, cb| unsafe { wf_cu_frontmost(ctx, cb) });
    (v["bundle_id"].as_str().map(str::to_string), v["app_name"].as_str().map(str::to_string), v["pid"].as_i64().unwrap_or(0) as i32)
}

extern "C" fn on_json(ctx: *mut c_void, json: *const c_char) {
    // Called back before the Swift function returns, with the string it was given.
    let out = unsafe { &mut *(ctx as *mut String) };
    *out = unsafe { std::ffi::CStr::from_ptr(json) }.to_string_lossy().into_owned();
}

/// Runs a Swift function that answers with JSON.
fn ask(f: impl FnOnce(*mut c_void, JsonCallback)) -> Value {
    let mut out = String::new();
    f((&raw mut out).cast(), on_json);
    serde_json::from_str(&out).unwrap_or(Value::Null)
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

fn app_of(pid: i32) -> (Option<String>, Option<String>) {
    let v = ask(|ctx, cb| unsafe { wf_cu_app_info(pid, ctx, cb) });
    (v["bundle_id"].as_str().map(str::to_string), v["app_name"].as_str().map(str::to_string))
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct AxWindow {
    id: Option<u32>,
    title: Option<String>,
    frame: Option<Frame>,
    url: Option<String>,
    focused: bool,
    controls: Vec<String>,
}

fn frontmost_pid() -> Option<i32> {
    let (_, _, pid) = frontmost();
    (pid > 0).then_some(pid)
}

/// Enriches all windows of `pid` in `list` with Accessibility title, focus flag, and (when
/// `browser` is true) active tab URL and chrome controls for private-window detection.
fn enrich_pid(list: &mut [WindowInfo], pid: i32, browser: bool) {
    let ax: Vec<AxWindow> = serde_json::from_value(ask(|ctx, cb| unsafe { wf_cu_app_windows(pid, browser, ctx, cb) })).unwrap_or_default();
    for w in list.iter_mut().filter(|w| w.pid == pid) {
        // By window id, else by frame and title.
        let hit = ax.iter().find(|a| a.id == Some(w.id)).or_else(|| ax.iter().find(|a| a.frame == Some(w.frame) && (a.title.is_none() || a.title == w.title)));
        if let Some(a) = hit {
            if browser && w.is_private_browser() {
                w.private_hint = true;
            }
            if let Some(t) = a.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                w.title = Some(t.to_string());
            }
            w.focused = a.focused;
            if browser {
                w.url = a.url.clone();
                w.controls = a.controls.clone();
            }
        }
    }
}

/// The on-screen windows, front to back; browser windows (and the focused non-winfer app) with
/// their Accessibility title, focus state, URL and chrome controls where Accessibility can read them.
fn windows(trusted: bool) -> Vec<WindowInfo> {
    let mut list: Vec<WindowInfo> = serde_json::from_value(ask(|ctx, cb| unsafe { wf_cu_windows(ctx, cb) })).unwrap_or_default();
    if !trusted {
        return list;
    }
    let mut browsers: Vec<i32> = list.iter().filter(|w| w.layer == 0 && is_browser(&w.target())).map(|w| w.pid).collect();
    browsers.sort_unstable();
    browsers.dedup();
    for pid in &browsers {
        enrich_pid(&mut list, *pid, true);
    }
    let front_pid = frontmost_pid();
    if let Some(pid) = focused_window(&list, front_pid).map(|w| w.pid)
        && !browsers.contains(&pid)
    {
        enrich_pid(&mut list, pid, false);
    }
    list
}

/// Fast single-app path for `computer_active_window` / front-window resolution: enriches only the
/// user's focused non-winfer app via Accessibility instead of walking every background browser.
fn windows_for_front(trusted: bool) -> (Vec<WindowInfo>, Option<i32>) {
    let mut list: Vec<WindowInfo> = serde_json::from_value(ask(|ctx, cb| unsafe { wf_cu_windows(ctx, cb) })).unwrap_or_default();
    let front_pid = frontmost_pid();
    if trusted && let Some((pid, browser)) = focused_window(&list, front_pid).map(|w| (w.pid, is_browser(&w.target()))) {
        enrich_pid(&mut list, pid, browser);
    }
    (list, front_pid)
}

fn element(id: &str) -> ElementInfo {
    let id = c(id);
    serde_json::from_value(ask(|ctx, cb| unsafe { wf_cu_element(id.as_ptr(), ctx, cb) })).unwrap_or_default()
}

fn element_at(x: f64, y: f64) -> ElementInfo {
    serde_json::from_value(ask(|ctx, cb| unsafe { wf_cu_element_at(x, y, ctx, cb) })).unwrap_or_default()
}

fn focused() -> ElementInfo {
    serde_json::from_value(ask(|ctx, cb| unsafe { wf_cu_focused(ctx, cb) })).unwrap_or_default()
}

fn element_target(info: &ElementInfo, id: Option<String>) -> Target {
    let (bundle, name) = if info.exists { app_of(info.pid) } else { (None, None) };
    target_of(info, bundle, name, id)
}

/// An app by bundle id or name: (bundle id, name), if installed or running.
fn find_app(bundle_id: Option<&str>, name: Option<&str>) -> Option<(String, Option<String>)> {
    if let Some(b) = bundle_id.map(str::trim).filter(|b| !b.is_empty()) {
        return Some((b.to_string(), name.map(str::to_string)));
    }
    let name = c(name?.trim());
    let v = ask(|ctx, cb| unsafe { wf_cu_find_app(name.as_ptr(), ctx, cb) });
    Some((v["bundle_id"].as_str()?.to_string(), v["app_name"].as_str().map(str::to_string)))
}

/// The window an action about "the screen" or an app is about: the named app's front window,
/// else the user's focused window (ignoring winfer's own windows/bubble).
fn window_for(action: &ComputerAction, list: &[WindowInfo], front_pid: Option<i32>) -> Option<WindowInfo> {
    let t = &action.target;
    if action.kind == ComputerKind::UiTree && (t.bundle_id.is_some() || t.app_name.is_some()) {
        let (bundle, name) = find_app(t.bundle_id.as_deref(), t.app_name.as_deref())?;
        return list.iter().find(|w| w.layer == 0 && w.bundle_id.as_deref() == Some(bundle.as_str())).cloned().or_else(|| {
            // An app without a window on screen: its name for the policy still.
            Some(WindowInfo { bundle_id: Some(bundle), app_name: name, ..Default::default() })
        });
    }
    focused_window(list, front_pid).cloned()
}

fn front_target(trusted: bool) -> Target {
    let (list, front_pid) = windows_for_front(trusted);
    focused_window(&list, front_pid).map(WindowInfo::target).unwrap_or_default()
}

/// The target as the screen has it right now; what the model claimed is dropped (an element
/// id of the helper's own, and the app to open, are kept).
pub fn resolve(action: &mut ComputerAction, trusted: bool) {
    let args = InputArgs::of(action);
    let element_id = action.target.element.clone();
    action.target = match action.kind {
        ComputerKind::ActiveWindow => front_target(trusted),
        ComputerKind::Screenshot | ComputerKind::ScreenText | ComputerKind::UiTree => {
            let (list, front_pid) = if action.kind == ComputerKind::UiTree && (action.target.bundle_id.is_some() || action.target.app_name.is_some()) {
                (windows(trusted), frontmost_pid())
            } else {
                windows_for_front(trusted)
            };
            window_for(action, &list, front_pid).map(|w| w.target()).unwrap_or_default()
        }
        ComputerKind::Open | ComputerKind::Apps => {
            let t = &action.target;
            match find_app(t.bundle_id.as_deref(), t.app_name.as_deref()) {
                // A web address to open in it stays part of the target (the list checks the site).
                Some((bundle, name)) => Target { bundle_id: Some(bundle), app_name: name.or_else(|| t.app_name.clone()), url: t.url.clone(), ..Default::default() },
                None => Target { app_name: t.app_name.clone(), url: t.url.clone(), ..Default::default() },
            }
        }
        _ => match (&element_id, args.point) {
            (Some(id), _) if trusted => element_target(&element(id), Some(id.clone())),
            (None, Some([x, y])) => {
                let info = if trusted { element_at(x, y) } else { ElementInfo::default() };
                if info.exists {
                    element_target(&info, None)
                } else {
                    window_at(&windows(trusted), x, y).map(WindowInfo::target).unwrap_or_default()
                }
            }
            (None, None) if trusted && matches!(action.kind, ComputerKind::Type | ComputerKind::Key) => {
                let info = focused();
                if info.exists { element_target(&info, None) } else { front_target(trusted) }
            }
            (id, _) => Target { element: id.clone(), ..front_target(trusted) },
        },
    };
}

/// Where the action lands: its element's frame, or a point.
pub fn locate(action: &ComputerAction, trusted: bool) -> Option<Frame> {
    if !trusted {
        return None;
    }
    let args = InputArgs::of(action);
    let info = match (&action.target.element, args.point) {
        (Some(id), _) => element(id),
        (None, Some([x, y])) => return Some(Frame { x, y, w: 0.0, h: 0.0 }),
        (None, None) if matches!(action.kind, ComputerKind::Type | ComputerKind::Key) => focused(),
        _ => return None,
    };
    info.frame.filter(|_| info.exists)
}

fn ax_ok(code: i32, what: &str) -> Result<(), String> {
    match code {
        0 => Ok(()),
        -1 => Err("That element ref is gone (the window changed): call computer_ui_tree again.".into()),
        -25204 => Err(format!("{what}: the app didn't answer in time")),
        -25205 => Err(format!("{what}: the element doesn't do that")),
        -25202 => Err("That element is gone (the window changed): call computer_ui_tree again.".into()),
        n => Err(format!("{what} failed (Accessibility error {n})")),
    }
}

fn live(id: &str) -> Result<ElementInfo, String> {
    let info = element(id);
    if info.exists { Ok(info) } else { Err("That element ref is gone (the window changed): call computer_ui_tree again.".into()) }
}

fn done(how: &str) -> Value {
    json!({ "ok": true, "how": how })
}

/// The app keys and text go to: the element's, else the one with the keyboard focus, else the
/// front window's; it must be the app the policy checked (`action.target`). It is brought to the
/// front, and the keys are then sent to its process: posted to the system, they would go to
/// whatever window holds the keyboard, such as winfer's own bubble after the user typed there,
/// and be lost while the tool says it typed. (pid, app name)
fn keyboard_app(action: &ComputerAction, id: Option<&str>) -> Result<(i32, String), CapError> {
    let pid = match id {
        Some(id) => live(id).map_err(CapError::Failed)?.pid,
        None => {
            let f = focused();
            if f.exists && f.pid > 0 {
                f.pid
            } else {
                let (list, front_pid) = windows_for_front(true);
                focused_window(&list, front_pid).map_or(0, |w| w.pid)
            }
        }
    };
    if pid <= 0 {
        return Err(CapError::Failed("No app has the keyboard focus; click into the field first.".into()));
    }
    let (bundle, name) = app_of(pid);
    if bundle.is_none() || bundle != action.target.bundle_id {
        return Err(CapError::Failed("The front app changed; try again.".into()));
    }
    let name = name.or(bundle).unwrap_or_default();
    if !unsafe { wf_cu_activate(pid) } {
        return Err(CapError::Failed(format!("{name} didn't come to the front, so nothing was typed; open it with computer_open_app and try again.")));
    }
    Ok((pid, name))
}

/// Runs an action the service authorized at its resolved target.
pub fn perform(action: &ComputerAction, list: &NeverTouchList) -> Result<Value, CapError> {
    let args = InputArgs::of(action);
    let id = action.target.element.as_deref();
    let failed = |s: &str| CapError::Failed(s.to_string());
    match action.kind {
        ComputerKind::ActiveWindow => active_window_result(list),
        ComputerKind::Screenshot | ComputerKind::ScreenText => picture(action, list),
        ComputerKind::UiTree => tree(action, &args),
        ComputerKind::Click => {
            let button = i32::from(args.button.as_deref() == Some("right"));
            let count = args.count.unwrap_or(1).clamp(1, 3) as i32;
            if let Some(id) = id {
                let info = live(id)?;
                if button == 0 && count == 1 && info.actions.iter().any(|a| a == "AXPress") {
                    let cid = c(id);
                    if ax_ok(unsafe { wf_cu_ax_action(cid.as_ptr(), c("AXPress").as_ptr()) }, "AXPress").is_ok() {
                        return Ok(done("AXPress"));
                    }
                }
                let f = info.frame.filter(|f| !f.is_empty()).ok_or_else(|| failed("That element has no place on screen to click."))?;
                let (x, y) = f.center();
                return if unsafe { wf_cu_click(x, y, button, count) } { Ok(done("click")) } else { Err(failed("macOS didn't take the click")) };
            }
            let [x, y] = args.point.ok_or_else(|| failed("computer_click needs element_ref or x, y"))?;
            if unsafe { wf_cu_click(x, y, button, count) } { Ok(done("click")) } else { Err(failed("macOS didn't take the click")) }
        }
        ComputerKind::Type => {
            let text = action.text.as_deref().unwrap_or_default();
            if let Some(id) = id {
                let info = live(id)?;
                let cid = c(id);
                if args.replace && info.value_settable {
                    ax_ok(unsafe { wf_cu_ax_set_value(cid.as_ptr(), c(text).as_ptr()) }, "Setting the value")?;
                    return Ok(json!({ "ok": true, "how": "set value", "characters": text.chars().count() }));
                }
                ax_ok(unsafe { wf_cu_ax_focus(cid.as_ptr()) }, "Focusing the field")?;
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            let (pid, app) = keyboard_app(action, id)?;
            if unsafe { wf_cu_type(c(text).as_ptr(), pid) } { Ok(json!({ "ok": true, "how": "typed", "app": app, "characters": text.chars().count() })) } else { Err(failed("macOS didn't take the typing")) }
        }
        ComputerKind::Key => {
            let combo = computer::parse_combo(action.text.as_deref().unwrap_or_default()).map_err(CapError::Failed)?;
            let (code, ch) = match combo.key {
                Key::Code(code) => (code, 0),
                Key::Char(ch) => (ansi_code(ch).unwrap_or(0), ch as u32),
            };
            if let Some(id) = id {
                ax_ok(unsafe { wf_cu_ax_focus(c(id).as_ptr()) }, "Focusing the element")?;
            }
            let (pid, app) = keyboard_app(action, id)?;
            if unsafe { wf_cu_key(code, ch, combo.flags(), pid) } { Ok(json!({ "ok": true, "how": "key", "app": app })) } else { Err(failed("macOS didn't take the key")) }
        }
        ComputerKind::Scroll => {
            let (x, y) = match (id, args.point) {
                (Some(id), _) => live(id)?.frame.map(|f| f.center()).unwrap_or((-1.0, -1.0)),
                (None, Some([x, y])) => (x, y),
                (None, None) => (-1.0, -1.0),
            };
            let (dx, dy) = (args.dx.unwrap_or(0.0).round() as i32, args.dy.unwrap_or(if args.dx.is_some() { 0.0 } else { 3.0 }).round() as i32);
            if unsafe { wf_cu_scroll(x, y, dx.clamp(-50, 50), dy.clamp(-50, 50)) } { Ok(done("scroll")) } else { Err(failed("macOS didn't take the scrolling")) }
        }
        ComputerKind::Action => {
            let id = id.ok_or_else(|| failed("computer_action needs element_ref"))?;
            live(id)?;
            let name = action.text.as_deref().unwrap_or("AXPress");
            ax_ok(unsafe { wf_cu_ax_action(c(id).as_ptr(), c(name).as_ptr()) }, name)?;
            Ok(done(name))
        }
        ComputerKind::Focus if id.is_some() => {
            let id = id.unwrap_or_default();
            live(id)?;
            ax_ok(unsafe { wf_cu_ax_focus(c(id).as_ptr()) }, "Focusing")?;
            Ok(done("focus"))
        }
        ComputerKind::Open if action.target.url.is_some() => {
            // A web address in a browser (or the default one): no typing into an address bar.
            let url = action.target.url.as_deref().unwrap_or_default();
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(failed("Only http and https addresses are opened this way."));
            }
            let bundle = action.target.bundle_id.as_deref().unwrap_or_default();
            if bundle.is_empty() && action.target.app_name.is_some() {
                return Err(failed("No such app is installed (give its bundle id or exact name)."));
            }
            let v = ask(|ctx, cb| unsafe { wf_cu_open_url(c(url).as_ptr(), c(bundle).as_ptr(), ctx, cb) });
            if v["ok"] == true { Ok(json!({ "ok": true, "app": v["app_name"], "url": url })) } else { Err(CapError::Failed(v["error"].as_str().unwrap_or("couldn't open it").to_string())) }
        }
        ComputerKind::Open | ComputerKind::Focus => {
            let bundle = action.target.bundle_id.as_deref().ok_or_else(|| failed("No such app is installed (give its bundle id or exact name)."))?;
            let v = ask(|ctx, cb| unsafe { wf_cu_open_app(c(bundle).as_ptr(), ctx, cb) });
            if v["ok"] == true { Ok(json!({ "ok": true, "app": v["app_name"], "bundle_id": bundle })) } else { Err(CapError::Failed(v["error"].as_str().unwrap_or("couldn't open it").to_string())) }
        }
        ComputerKind::Drag | ComputerKind::Apps | ComputerKind::Script => Err(CapError::Failed(format!("{} isn't available yet", action.kind.tool_name()))),
    }
}

fn active_window_result(list: &NeverTouchList) -> Result<Value, CapError> {
    let (wins, front_pid) = windows_for_front(true);
    match computer::active_window(&wins, front_pid, list) {
        Err(b) => Err(CapError::Failed(format!("refused: {}", b.reason))),
        Ok(Some(info)) => serde_json::to_value(info).map_err(|e| CapError::Failed(format!("couldn't serialize active window: {e}"))),
        Ok(None) => Ok(json!({ "none": true })),
    }
}

fn tree(action: &ComputerAction, args: &InputArgs) -> Result<Value, CapError> {
    let list = windows(true);
    let w = window_for(action, &list, frontmost_pid()).filter(|w| w.pid != 0).ok_or_else(|| CapError::Failed("That app has no window on screen.".into()))?;
    // Checked for this app: if another came to the front since, not this one.
    if w.bundle_id != action.target.bundle_id {
        return Err(CapError::Failed("The front app changed; try again.".into()));
    }
    let limits = Limits::of(args.max_nodes, args.max_depth);
    // Swift walks more than is shown: pruning folds containers away.
    let raw = ask(|ctx, cb| unsafe { wf_cu_tree(w.pid, limits.max_depth as i32, (limits.max_nodes * 3).min(2000) as i32, ctx, cb) });
    let root: RawNode = serde_json::from_value(raw).map_err(|e| CapError::Failed(format!("couldn't read the accessibility tree: {e}")))?;
    let (nodes, truncated) = computer::prune(&root, limits);
    Ok(json!({ "app": w.app_name, "bundle_id": w.bundle_id, "window": w.title, "url": w.url, "nodes": nodes, "truncated": truncated }))
}

fn picture(action: &ComputerAction, list: &NeverTouchList) -> Result<Value, CapError> {
    let shot: ShotArgs = serde_json::from_value(action.args.clone()).unwrap_or_default();
    let ocr = action.kind == ComputerKind::ScreenText;
    let trusted = crate::macos::ax_trusted();
    let wins = windows(trusted);
    let front = focused_window(&wins, frontmost_pid()).cloned();
    let plan = capture_plan_for(&wins, front.as_ref(), list).map_err(|b| CapError::Failed(format!("refused: {} (the front window is never captured)", b.reason)))?;
    let mut req = json!({ "exclude_pids": plan.exclude_pids, "except_windows": plan.except_windows, "max_edge": shot.edge(), "ocr": ocr, "image": !ocr, "png": shot.png, "stats": shot.stats });
    match (&shot.rect, shot.window.as_deref()) {
        (Some(r), _) => req["rect"] = json!(r),
        (None, Some(_)) | (None, None) if ocr || shot.window.is_some() => {
            let w = front.as_ref().ok_or_else(|| CapError::Failed("No window is in front.".into()))?;
            // Capture the focused window itself (never winfer's floating bubble/cards or overlapping windows).
            req["window_id"] = json!(w.id);
        }
        _ => {}
    }
    let v = ask(|ctx, cb| {
        let r = c(&req.to_string());
        unsafe { wf_cu_capture(r.as_ptr(), ctx, cb) }
    });
    if v["ok"] != true {
        let e = v["error"].as_str().unwrap_or("no picture");
        // ScreenCaptureKit says so when the permission went away since the check.
        if e.to_lowercase().contains("declined") || e.to_lowercase().contains("permission") {
            return Err(CapError::Missing(Permission::ScreenRecording));
        }
        return Err(CapError::Failed(format!("couldn't take the picture: {e}")));
    }
    let mut out = json!({ "frame": v["frame"], "hidden_windows": plan.hidden, "method": v["method"] });
    if ocr {
        out["lines"] = v["lines"].clone();
    } else {
        for k in ["image", "mime", "width", "height", "contrast"] {
            out[k] = v[k].clone();
        }
    }
    Ok(out)
}

/// How far a window is searched for password fields.
const OBSERVE_NODES: i32 = 6_000;

/// Observation's look at the real screen (`observe.rs` decides what may be read).
struct Screen;

impl observe::Probe for Screen {
    fn system(&mut self) -> observe::System {
        // An unreadable answer counts as locked.
        serde_json::from_value(ask(|ctx, cb| unsafe { wf_ob_state(ctx, cb) })).unwrap_or(observe::System { locked: true, ..Default::default() })
    }

    fn windows(&mut self) -> Vec<WindowInfo> {
        // Without addresses: only the front window is asked for its own.
        windows(false)
    }

    fn details(&mut self, pid: i32) -> observe::Details {
        serde_json::from_value(ask(|ctx, cb| unsafe { wf_ob_front(pid, OBSERVE_NODES, ctx, cb) })).unwrap_or_default()
    }

    fn text(&mut self, window: u32) -> Result<Vec<String>, String> {
        // No image: the picture is dropped in Swift right after recognition.
        let req = c(&json!({ "window_id": window, "ocr": true, "image": false }).to_string());
        let v = ask(|ctx, cb| unsafe { wf_cu_capture(req.as_ptr(), ctx, cb) });
        if v["ok"] != true {
            return Err(format!("couldn't read the window: {}", v["error"].as_str().unwrap_or("no picture")));
        }
        Ok(v["lines"].as_array().map(|l| l.iter().filter_map(|x| x["text"].as_str().map(str::to_string)).collect()).unwrap_or_default())
    }
}

pub fn observe(list: &NeverTouchList, text: bool) -> Result<Outcome, CapError> {
    observe::observe(&mut Screen, list, text).map_err(CapError::Failed)
}

/// The US key code of a character, for shortcuts (the character itself is set on the event).
fn ansi_code(ch: char) -> Option<u16> {
    const KEYS: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
    if ch == '`' {
        return Some(50);
    }
    KEYS.chars().position(|k| k == ch && k != '\0').map(|i| i as u16)
}

#[cfg(test)]
mod tests {
    use super::ansi_code;

    #[test]
    fn us_key_codes() {
        assert_eq!(ansi_code('a'), Some(0));
        assert_eq!(ansi_code('z'), Some(6));
        assert_eq!(ansi_code('q'), Some(12));
        assert_eq!(ansi_code('t'), Some(17));
        assert_eq!(ansi_code('1'), Some(18));
        assert_eq!(ansi_code('o'), Some(31));
        assert_eq!(ansi_code('p'), Some(35));
        assert_eq!(ansi_code('l'), Some(37));
        assert_eq!(ansi_code('n'), Some(45));
        assert_eq!(ansi_code('.'), Some(47));
        assert_eq!(ansi_code('`'), Some(50));
        assert_eq!(ansi_code('ä'), None);
    }
}
