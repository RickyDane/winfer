//! `winfer-desktop-helper --self-test`: checks, after the permissions are granted, that the
//! helper's capabilities work on this Mac. It takes one picture of the main screen, reads the
//! front app's accessibility tree, recognizes the text on the screen, opens Calculator and goes
//! back to the app that was in front, and reads the permission and calendar status. It never
//! clicks or types. Everything goes through the helper's own policy (the never-touch list
//! applies), as the app's requests do. The checks of the results are plain functions, tested
//! without permissions; [`run`] does the real thing (macOS).

use serde_json::Value;

use crate::computer::TreeNode;
use crate::proto::{Access, Permission};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Permissions,
    Screenshot,
    UiTree,
    OpenApp,
    ScreenText,
    Calendar,
}

pub const ALL: [Step; 6] = [Step::Permissions, Step::Screenshot, Step::UiTree, Step::OpenApp, Step::ScreenText, Step::Calendar];

impl Step {
    pub fn key(self) -> &'static str {
        match self {
            Self::Permissions => "permissions",
            Self::Screenshot => "screenshot",
            Self::UiTree => "ui-tree",
            Self::OpenApp => "open-app",
            Self::ScreenText => "ocr",
            Self::Calendar => "calendar",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Permissions => "Permission status",
            Self::Screenshot => "Screenshot of the main screen",
            Self::UiTree => "Accessibility tree of the front app",
            Self::OpenApp => "Open Calculator, then return focus",
            Self::ScreenText => "Text recognition (OCR) on the screen",
            Self::Calendar => "Calendar access",
        }
    }

    /// What it can't run without.
    pub fn needs(self) -> &'static [Permission] {
        match self {
            Self::Screenshot | Self::ScreenText => &[Permission::ScreenRecording],
            Self::UiTree => &[Permission::Accessibility],
            Self::Permissions | Self::OpenApp | Self::Calendar => &[],
        }
    }

    fn of_key(key: &str) -> Option<Self> {
        ALL.into_iter().find(|s| s.key() == key.trim())
    }
}

/// The steps to run: all, or `--only a,b`, minus `--skip c,d`.
pub fn select(args: &[String]) -> Result<Vec<Step>, String> {
    let list = |flag: &str| -> Result<Option<Vec<Step>>, String> {
        let Some(i) = args.iter().position(|a| a == flag) else { return Ok(None) };
        let value = args.get(i + 1).ok_or_else(|| format!("{flag} needs a list of steps ({})", keys()))?;
        value.split(',').filter(|k| !k.trim().is_empty()).map(|k| Step::of_key(k).ok_or_else(|| format!("unknown step “{k}” (steps: {})", keys()))).collect::<Result<Vec<_>, _>>().map(Some)
    };
    let only = list("--only")?;
    let skip = list("--skip")?.unwrap_or_default();
    let steps: Vec<Step> = ALL.into_iter().filter(|s| only.as_ref().is_none_or(|o| o.contains(s)) && !skip.contains(s)).collect();
    if steps.is_empty() {
        return Err("no steps left to run".into());
    }
    Ok(steps)
}

fn keys() -> String {
    ALL.iter().map(|s| s.key()).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub step: Step,
    pub status: Status,
    pub detail: String,
}

impl Outcome {
    pub fn pass(step: Step, detail: impl Into<String>) -> Self {
        Self { step, status: Status::Pass, detail: detail.into() }
    }
    pub fn fail(step: Step, detail: impl Into<String>) -> Self {
        Self { step, status: Status::Fail, detail: detail.into() }
    }
    pub fn skip(step: Step, detail: impl Into<String>) -> Self {
        Self { step, status: Status::Skip, detail: detail.into() }
    }
    fn of(step: Step, r: Result<String, String>) -> Self {
        match r {
            Ok(d) => Self::pass(step, d),
            Err(e) => Self::fail(step, e),
        }
    }
}

fn access_text(a: Access) -> &'static str {
    match a {
        Access::Granted => "granted",
        Access::Denied => "denied",
        Access::NotDetermined => "not asked yet",
        Access::Restricted => "restricted",
        Access::Unknown => "unknown",
        Access::Unavailable => "not available",
    }
}

fn access_of(perms: &[(Permission, Access)], p: Permission) -> Access {
    perms.iter().find(|(q, _)| *q == p).map_or(Access::Unknown, |(_, a)| *a)
}

/// A step that lacks a permission is skipped, saying where to grant it.
pub fn missing(step: Step, perms: &[(Permission, Access)]) -> Option<Outcome> {
    let p = step.needs().iter().find(|p| access_of(perms, **p) != Access::Granted)?;
    Some(Outcome::skip(step, format!("needs {0}: System Settings → Privacy & Security → {0} → allow \"winfer Desktop Helper\"", p.label())))
}

/// Passes when what computer control needs (Accessibility, Screen Recording) is granted.
pub fn check_permissions(perms: &[(Permission, Access)]) -> Outcome {
    let line = perms.iter().map(|(p, a)| format!("{} {}", p.label(), access_text(*a))).collect::<Vec<_>>().join(", ");
    let lacking: Vec<&str> = [Permission::Accessibility, Permission::ScreenRecording].into_iter().filter(|p| access_of(perms, *p) != Access::Granted).map(Permission::label).collect();
    if lacking.is_empty() { Outcome::pass(Step::Permissions, line) } else { Outcome::fail(Step::Permissions, format!("{line}; missing: {}", lacking.join(", "))) }
}

/// Below this, a picture counts as blank (all black without the permission, or one color).
pub const MIN_CONTRAST: i64 = 8;

/// A screenshot: a picture of plausible size, not blank, with the never-touch filter's count.
/// `never_touch_apps`: never-touch apps with windows on screen right then.
pub fn check_screenshot(r: &Value, never_touch_apps: &[String]) -> Result<String, String> {
    let (w, h) = (r["width"].as_u64().unwrap_or(0), r["height"].as_u64().unwrap_or(0));
    let (pw, ph) = (r["pixel_width"].as_u64().unwrap_or(w), r["pixel_height"].as_u64().unwrap_or(h));
    if w < 64 || h < 64 || r["image"].as_str().is_none_or(str::is_empty) {
        return Err(format!("no usable picture ({w}×{h})"));
    }
    let contrast = r["contrast"].as_i64().unwrap_or(-1);
    if (0..MIN_CONTRAST).contains(&contrast) {
        return Err(format!("the picture is blank (contrast {contrast}): Screen Recording isn't really granted to the helper, or the screen is one color"));
    }
    let hidden = r["hidden_windows"].as_u64().unwrap_or(0);
    let method = r["method"].as_str().unwrap_or("?");
    let filter = if never_touch_apps.is_empty() {
        format!("never-touch filter on ({hidden} window(s) left out; no never-touch app on screen)")
    } else if hidden == 0 {
        return Err(format!("never-touch apps on screen ({}) but no window was left out", never_touch_apps.join(", ")));
    } else {
        format!("never-touch filter left out {hidden} window(s) ({})", never_touch_apps.join(", "))
    };
    Ok(format!("{w}×{h} (from {pw}×{ph} pixels, {method}), contrast {}, {filter}", if contrast < 0 { "?".to_string() } else { contrast.to_string() }))
}

/// A tree: some nodes, and no secure field with a value.
pub fn check_tree(r: &Value) -> Result<String, String> {
    let nodes: Vec<TreeNode> = serde_json::from_value(r["nodes"].clone()).map_err(|e| format!("unreadable tree: {e}"))?;
    if nodes.is_empty() {
        return Err("the tree is empty".into());
    }
    let secure = nodes.iter().filter(|n| n.secure).count();
    if let Some(n) = nodes.iter().find(|n| n.secure && n.value.is_some()) {
        return Err(format!("a password field's value came through ({})", n.id));
    }
    let app = r["app"].as_str().or(r["bundle_id"].as_str()).unwrap_or("the front app");
    Ok(format!("{app}: {} node(s){}, {secure} password field(s), none with a value", nodes.len(), if r["truncated"] == true { " (cut off at the limit)" } else { "" }))
}

/// OCR: it ran; how many lines it found.
pub fn check_ocr(r: &Value) -> Result<String, String> {
    let lines = r["lines"].as_array().ok_or("no text recognition result")?;
    let sample = lines.iter().filter_map(|l| l["text"].as_str()).find(|t| t.chars().count() >= 3).map(|t| t.chars().take(40).collect::<String>());
    Ok(match (lines.len(), sample) {
        (0, _) => "ran, no text on the screen".into(),
        (n, Some(s)) => format!("{n} line(s), e.g. “{s}”"),
        (n, None) => format!("{n} line(s)"),
    })
}

/// The calendar's status (and today's event count when it could be read).
pub fn check_calendar(access: Access, events: Option<Result<usize, String>>) -> Outcome {
    match (access, events) {
        (Access::Granted, Some(Ok(n))) => Outcome::pass(Step::Calendar, format!("granted, {n} event(s) today")),
        (Access::Granted, Some(Err(e))) => Outcome::fail(Step::Calendar, format!("granted, but reading failed: {e}")),
        (Access::Granted, None) => Outcome::pass(Step::Calendar, "granted"),
        (a, _) => Outcome::fail(Step::Calendar, format!("{}: System Settings → Privacy & Security → Calendars → allow \"winfer Desktop Helper\"", access_text(a))),
    }
}

/// The report: one line per step, then the summary.
pub fn report(outcomes: &[Outcome]) -> String {
    let mut out = vec!["winfer Desktop Helper self-test (no clicks, no typing)".to_string()];
    for o in outcomes {
        let tag = match o.status {
            Status::Pass => "PASS",
            Status::Fail => "FAIL",
            Status::Skip => "SKIP",
        };
        out.push(format!("[{tag}] {:<38} {}", o.step.title(), o.detail));
    }
    let n = |s: Status| outcomes.iter().filter(|o| o.status == s).count();
    out.push(format!("{} passed, {} failed, {} skipped", n(Status::Pass), n(Status::Fail), n(Status::Skip)));
    out.join("\n")
}

/// 0 when nothing failed or was skipped, 1 otherwise.
pub fn exit_code(outcomes: &[Outcome]) -> i32 {
    i32::from(outcomes.iter().any(|o| o.status != Status::Pass))
}

#[cfg(target_os = "macos")]
pub use mac::run;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use crate::computer::Frame;
    use crate::proto::{Request, Response, TurnInfo};
    use crate::service::{Capabilities, Service};
    use serde_json::json;
    use std::time::{Duration, Instant};
    use winfer_core::jarvis_policy::{ComputerAction, ComputerKind, NeverTouchList, ProposedAction, Target};

    const CALCULATOR: &str = "com.apple.calculator";

    fn action(kind: ComputerKind, target: Target, args: Value) -> ProposedAction {
        ProposedAction::Computer(ComputerAction { kind, target, intent: "self-test".into(), text: None, args })
    }

    fn perform(s: &mut Service<crate::macos::MacCaps>, a: ProposedAction) -> Result<Value, String> {
        match s.handle(Request::Perform { action: a, turn: TurnInfo::default(), grant: None }) {
            Response::Done { result } => Ok(result),
            Response::Denied(d) => Err(format!("refused by the policy: {d}")),
            Response::Missing { reason, .. } | Response::Unavailable { reason } => Err(reason),
            Response::Error { message } => Err(message),
            other => Err(format!("unexpected answer {other:?}")),
        }
    }

    fn main_screen() -> Frame {
        let b = unsafe { core_graphics_main_bounds() };
        Frame { x: b[0], y: b[1], w: b[2], h: b[3] }
    }

    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> CGRect;
    }

    #[repr(C)]
    struct CGRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    unsafe fn core_graphics_main_bounds() -> [f64; 4] {
        let r = unsafe { CGDisplayBounds(CGMainDisplayID()) };
        [r.x, r.y, r.w, r.h]
    }

    /// Waits up to 3 s for `bundle` to be in front.
    fn front_becomes(bundle: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if crate::macos_computer::frontmost().0.as_deref() == Some(bundle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn open_app(s: &mut Service<crate::macos::MacCaps>) -> Result<String, String> {
        let (before, before_name, _) = crate::macos_computer::frontmost();
        let target = |b: &str| Target { bundle_id: Some(b.into()), ..Default::default() };
        perform(s, action(ComputerKind::Open, target(CALCULATOR), Value::Null))?;
        if !front_becomes(CALCULATOR) {
            return Err("Calculator opened but didn't come to the front within 3 s".into());
        }
        let Some(before) = before.filter(|b| b != CALCULATOR) else {
            return Ok("Calculator opened and focused (it was in front already: nothing to return to)".into());
        };
        let name = before_name.unwrap_or_else(|| before.clone());
        perform(s, action(ComputerKind::Focus, target(&before), Value::Null)).map_err(|e| format!("Calculator opened; returning to {name} failed: {e}"))?;
        if !front_becomes(&before) {
            return Err(format!("Calculator opened; {name} didn't come back to the front within 3 s"));
        }
        Ok(format!("Calculator opened and focused, then {name} focused again"))
    }

    fn today() -> (i64, i64) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        (now - 12 * 3_600_000, now + 12 * 3_600_000)
    }

    /// `--request`: shows macOS's prompt for each permission computer control and the calendar
    /// need that isn't granted yet (as winfer's "Ask" buttons do), waits a moment for the calendar's
    /// answer, and returns the permissions as they are then.
    fn ask_missing(caps: &crate::macos::MacCaps, perms: Vec<(Permission, Access)>) -> Vec<(Permission, Access)> {
        let mut calendar = false;
        for p in [Permission::Accessibility, Permission::ScreenRecording, Permission::Calendar] {
            let a = access_of(&perms, p);
            let ask = match p {
                Permission::Calendar => a == Access::NotDetermined,
                _ => a != Access::Granted,
            };
            if !ask {
                if a == Access::Unavailable {
                    println!("{}: not available in this helper (not bundled: no usage text)", p.label());
                } else if a != Access::Granted {
                    println!("{}: {} (macOS asks only once: allow it in System Settings → Privacy & Security → {})", p.label(), access_text(a), p.label());
                }
                continue;
            }
            match caps.request_permission(p) {
                Ok(()) => {
                    println!("{}: asked macOS for it; answer its prompt (or turn the helper on in System Settings → Privacy & Security → {})", p.label(), p.label());
                    calendar |= p == Permission::Calendar;
                }
                Err(e) => println!("{}: couldn't ask: {e}", p.label()),
            }
        }
        // The calendar's prompt answers here; Accessibility and Screen Recording are switched on in
        // System Settings (Screen Recording counts from the helper's next start).
        let until = Instant::now() + Duration::from_secs(if calendar { 60 } else { 2 });
        loop {
            let now = caps.permissions();
            if Instant::now() >= until || (calendar && access_of(&now, Permission::Calendar) != Access::NotDetermined) {
                // macOS only shows an alert for Screen Recording and doesn't list the helper: it is
                // added by hand, so show it in Finder.
                if access_of(&now, Permission::ScreenRecording) != Access::Granted
                    && let Some(bundle) = std::env::current_exe().ok().and_then(|e| crate::helper_bundle(&e))
                {
                    println!("Screen Recording: macOS doesn't list the helper by itself. In System Settings → Privacy & Security → Screen Recording click + and choose\n  {}\n(⌘⇧G pastes a path), or drag it from the Finder window that opens now into the list; then turn it on.", bundle.display());
                    let _ = std::process::Command::new("open").arg("-R").arg(&bundle).status();
                    let _ = std::process::Command::new("open").arg(Permission::ScreenRecording.settings_url()).status();
                }
                println!();
                return now;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Runs `steps` and prints the report; the exit code. `request`: first ask for the
    /// permissions that are missing ([`ask_missing`]).
    pub fn run(steps: &[Step], request: bool) -> i32 {
        let caps = crate::macos::MacCaps::for_this_process();
        let mut perms = caps.permissions();
        if request {
            perms = ask_missing(&caps, perms);
        }
        let list = NeverTouchList::default();
        let mut s = Service::new(caps, None, false);
        let screen = main_screen();
        let mut outcomes = Vec::new();
        for &step in steps {
            if let Some(skip) = missing(step, &perms) {
                outcomes.push(skip);
                continue;
            }
            let o = match step {
                Step::Permissions => check_permissions(&perms),
                Step::Screenshot => {
                    let on_screen = crate::macos_computer::never_touch_on_screen(&list);
                    let args = json!({ "rect": screen, "stats": true });
                    Outcome::of(step, perform(&mut s, action(ComputerKind::Screenshot, Target::default(), args)).and_then(|r| check_screenshot(&r, &on_screen)))
                }
                Step::UiTree => Outcome::of(step, perform(&mut s, action(ComputerKind::UiTree, Target::default(), Value::Null)).and_then(|r| check_tree(&r))),
                Step::OpenApp => Outcome::of(step, open_app(&mut s)),
                Step::ScreenText => Outcome::of(step, perform(&mut s, action(ComputerKind::ScreenText, Target::default(), json!({ "rect": screen }))).and_then(|r| check_ocr(&r))),
                Step::Calendar => {
                    let access = perms.iter().find(|(p, _)| *p == Permission::Calendar).map_or(Access::Unknown, |(_, a)| *a);
                    let events = (access == Access::Granted).then(|| {
                        let (from, to) = today();
                        match s.handle(Request::CalendarEvents { from, to }) {
                            Response::CalendarEvents { events } => Ok(events.len()),
                            Response::Error { message } | Response::Unavailable { reason: message } => Err(message),
                            other => Err(format!("unexpected answer {other:?}")),
                        }
                    });
                    check_calendar(access, events)
                }
            };
            println!("{}", report(std::slice::from_ref(&o)).lines().nth(1).unwrap_or_default());
            outcomes.push(o);
        }
        println!();
        println!("{}", report(&outcomes));
        exit_code(&outcomes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steps_are_chosen_with_only_and_skip() {
        let args = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(select(&args("--self-test")).unwrap(), ALL.to_vec());
        assert_eq!(select(&args("--self-test --only screenshot,ocr")).unwrap(), vec![Step::Screenshot, Step::ScreenText]);
        assert_eq!(select(&args("--skip open-app,calendar")).unwrap(), vec![Step::Permissions, Step::Screenshot, Step::UiTree, Step::ScreenText]);
        assert!(select(&args("--only click")).unwrap_err().contains("unknown step"));
        assert!(select(&args("--only")).is_err());
        assert!(select(&args("--only ocr --skip ocr")).is_err());
    }

    #[test]
    fn steps_without_their_permission_are_skipped_with_the_way_to_grant_it() {
        let perms = vec![(Permission::Accessibility, Access::Granted), (Permission::ScreenRecording, Access::Denied)];
        assert!(missing(Step::Screenshot, &perms).unwrap().detail.contains("Screen Recording"));
        assert!(missing(Step::UiTree, &perms).is_none());
        assert!(missing(Step::OpenApp, &[]).is_none());
        let p = check_permissions(&perms);
        assert_eq!(p.status, Status::Fail);
        assert!(p.detail.contains("Accessibility granted") && p.detail.ends_with("missing: Screen Recording"));
        assert_eq!(check_permissions(&[(Permission::Accessibility, Access::Granted), (Permission::ScreenRecording, Access::Granted)]).status, Status::Pass);
    }

    #[test]
    fn screenshots_must_be_real_pictures_with_the_filter_applied() {
        let shot = |w: u64, contrast: i64, hidden: u64| json!({ "width": w, "height": 900, "pixel_width": 2880, "pixel_height": 1800, "image": "QUJD", "contrast": contrast, "hidden_windows": hidden, "method": "screencapturekit" });
        let ok = check_screenshot(&shot(1440, 120, 0), &[]).unwrap();
        assert!(ok.contains("1440×900") && ok.contains("2880×1800") && ok.contains("no never-touch app on screen"), "{ok}");
        assert!(check_screenshot(&shot(1440, 3, 0), &[]).unwrap_err().contains("blank"));
        assert!(check_screenshot(&shot(10, 120, 0), &[]).is_err());
        let apps = vec!["1Password".to_string()];
        assert!(check_screenshot(&shot(1440, 120, 0), &apps).unwrap_err().contains("no window was left out"));
        assert!(check_screenshot(&shot(1440, 120, 2), &apps).unwrap().contains("left out 2 window(s) (1Password)"));
    }

    #[test]
    fn trees_must_hide_password_values() {
        let tree = |value: Value| json!({ "app": "Safari", "nodes": [
            { "id": "1.1", "depth": 0, "role": "AXWindow", "label": "Login" },
            { "id": "1.2", "depth": 1, "role": "AXSecureTextField", "secure": true, "value": value },
        ] });
        let ok = check_tree(&tree(Value::Null)).unwrap();
        assert_eq!(ok, "Safari: 2 node(s), 1 password field(s), none with a value");
        assert!(check_tree(&tree(json!("hunter2"))).unwrap_err().contains("1.2"));
        assert!(check_tree(&json!({ "nodes": [] })).is_err());
    }

    #[test]
    fn ocr_and_calendar_results_read_plainly() {
        assert_eq!(check_ocr(&json!({ "lines": [] })).unwrap(), "ran, no text on the screen");
        assert_eq!(check_ocr(&json!({ "lines": [{ "text": "ok" }, { "text": "Finder File Edit" }] })).unwrap(), "2 line(s), e.g. “Finder File Edit”");
        assert!(check_ocr(&json!({})).is_err());
        assert_eq!(check_calendar(Access::Granted, Some(Ok(3))).detail, "granted, 3 event(s) today");
        assert_eq!(check_calendar(Access::NotDetermined, None).status, Status::Fail);
    }

    #[test]
    fn the_report_has_a_line_per_step_and_a_summary() {
        let outcomes = vec![Outcome::pass(Step::Permissions, "all granted"), Outcome::fail(Step::Screenshot, "blank"), Outcome::skip(Step::UiTree, "needs Accessibility")];
        let text = report(&outcomes);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[1].starts_with("[PASS] Permission status") && lines[1].ends_with("all granted"));
        assert!(lines[2].starts_with("[FAIL] Screenshot of the main screen"));
        assert!(lines[3].starts_with("[SKIP]"));
        assert_eq!(lines[4], "1 passed, 1 failed, 1 skipped");
        assert_eq!(exit_code(&outcomes), 1);
        assert_eq!(exit_code(&outcomes[..1]), 0);
    }
}
