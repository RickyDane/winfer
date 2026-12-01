//! Computer control in the helper (plan 2.5, 4.2, 4.3), the part that needs no permission and no
//! screen: which windows a picture leaves out, how the accessibility tree is pruned (secure
//! fields never carry a value), key combinations, what each tool needs, and its arguments. The
//! macOS side (`macos_computer.rs`, `computer.swift`) feeds it what the system reports.
//!
//! Coordinates are global points with the origin at the top left of the primary screen and y
//! growing downwards: the space of Accessibility frames and of the window server's window list.

use serde::{Deserialize, Serialize};
use winfer_core::jarvis_policy::{BlockReason, ComputerAction, ComputerKind, NeverTouchList, Target, is_browser};
use winfer_core::observe::{Privacy, browser_privacy};

use crate::proto::Permission;

/// A rectangle in global points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Frame {
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn intersects(&self, o: &Frame) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

/// An on-screen window as the window server lists it (front to back), plus the address and
/// chrome controls a browser window shows (read through Accessibility; `None` when it couldn't be).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowInfo {
    pub id: u32,
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub app_name: Option<String>,
    pub title: Option<String>,
    pub frame: Frame,
    /// 0: normal app windows; higher: menu bar, Dock, panels, the cursor.
    pub layer: i32,
    pub url: Option<String>,
    /// Whether Accessibility reports this as its app's focused window (`kAXFocusedWindowAttribute`).
    pub focused: bool,
    /// Labels of the window's own chrome controls (never page content), for private-window checks.
    pub controls: Vec<String>,
    /// Set if an earlier title (e.g. from CGWindowList before AX merged) already marked it private.
    pub private_hint: bool,
}

impl WindowInfo {
    /// Whether this window is a private / incognito browser window (by bundle id, title or chrome controls).
    pub fn is_private_browser(&self) -> bool {
        if self.private_hint {
            return true;
        }
        let base = Target { bundle_id: self.bundle_id.clone(), app_name: self.app_name.clone(), ..Default::default() };
        is_browser(&base) && browser_privacy(self.bundle_id.as_deref(), self.title.as_deref(), &self.controls, "") == Privacy::Private
    }

    pub fn target(&self) -> Target {
        if self.is_private_browser() {
            // Never carry a private/incognito window's title or URL into policy logs or responses.
            return Target { bundle_id: self.bundle_id.clone(), app_name: self.app_name.clone(), private_window: true, ..Default::default() };
        }
        Target { bundle_id: self.bundle_id.clone(), app_name: self.app_name.clone(), window_title: self.title.clone(), url: self.url.clone(), ..Default::default() }
    }

    /// winfer's own windows (the app, its overlay and bubble) and the helper's.
    pub fn is_winfer(&self) -> bool {
        self.bundle_id.as_deref().is_some_and(|b| b == "dev.winfer" || b.starts_with("dev.winfer."))
            || self.app_name.as_deref().is_some_and(|n| {
                let n = n.trim();
                n.eq_ignore_ascii_case("winfer") || n.eq_ignore_ascii_case("winfer-app")
            })
    }
}

/// Apps never in a picture besides the never-touch list: Notification Center's banners show
/// message texts (plan 4.3).
const NEVER_CAPTURED: &[&str] = &["com.apple.notificationcenterui", "com.apple.UserNotificationCenter"];

/// The front window: the first normal window that isn't winfer's (winfer is in front while the
/// user types to Jarvis in it; what they look at is behind it).
pub fn front_window(windows: &[WindowInfo]) -> Option<&WindowInfo> {
    windows.iter().find(|w| w.layer == 0 && !w.frame.is_empty() && !w.is_winfer())
}

/// The user's currently focused window, ignoring winfer's own windows (including its non-activating
/// floating bubble and desktop cards). Prefers the frontmost non-winfer app's AX-focused window,
/// then its topmost normal window, then falls back to [`front_window`].
pub fn focused_window(windows: &[WindowInfo], frontmost_pid: Option<i32>) -> Option<&WindowInfo> {
    if let Some(pid) = frontmost_pid.filter(|&p| p > 0) {
        let mut own = windows.iter().filter(|w| w.pid == pid && w.layer == 0 && !w.frame.is_empty() && !w.is_winfer());
        let first = own.next();
        if let Some(first) = first {
            if first.focused {
                return Some(first);
            }
            return own.find(|w| w.focused).or(Some(first));
        }
    }
    front_window(windows)
}

/// Structured metadata for the user's currently focused window (`computer_active_window`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveWindow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub bounds: Frame,
}

/// Resolves the currently focused window's metadata, strictly enforcing the never-touch list,
/// private/incognito browser window refusal, and unreadable browser URL refusal without leaking
/// blocked titles or URLs.
pub fn active_window(windows: &[WindowInfo], frontmost_pid: Option<i32>, list: &NeverTouchList) -> Result<Option<ActiveWindow>, BlockReason> {
    let Some(w) = focused_window(windows, frontmost_pid) else { return Ok(None) };
    let target = w.target();
    if let Some(b) = list.blocks_window(&target) {
        return Err(b);
    }
    let title = w.title.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let url = is_browser(&target).then(|| w.url.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)).flatten();
    Ok(Some(ActiveWindow { app: w.app_name.clone(), bundle_id: w.bundle_id.clone(), title, url, bounds: w.frame }))
}

/// The topmost normal window under a point.
pub fn window_at(windows: &[WindowInfo], x: f64, y: f64) -> Option<&WindowInfo> {
    windows.iter().find(|w| w.layer == 0 && w.frame.contains(x, y))
}

/// What a picture leaves out, as ScreenCaptureKit takes it: these apps' processes are excluded
/// whole, except the listed windows of theirs. New windows of an excluded app (one that opens
/// between the decision and the picture) stay out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CapturePlan {
    pub exclude_pids: Vec<i32>,
    pub except_windows: Vec<u32>,
    /// Windows left out, for the result ("3 windows hidden").
    pub hidden: usize,
}

impl CapturePlan {
    /// Whether the window is in the picture.
    pub fn shows(&self, w: &WindowInfo) -> bool {
        !self.exclude_pids.contains(&w.pid) || self.except_windows.contains(&w.id)
    }
}

/// Which windows a screenshot (or OCR) may show (plan 4.2, 4.3): never-touch apps not at all,
/// winfer's own windows and notification banners neither; of browsers (and apps with some
/// blocked window, e.g. System Settings on a privacy pane) only windows whose address was read
/// and isn't blocked (and not private/incognito). Refuses the whole picture when `front` is blocked.
pub fn capture_plan_for(windows: &[WindowInfo], front: Option<&WindowInfo>, list: &NeverTouchList) -> Result<CapturePlan, BlockReason> {
    if let Some(front) = front
        && let Some(b) = list.blocks_window(&front.target())
    {
        return Err(b);
    }
    let mut plan = CapturePlan::default();
    let mut pids: Vec<i32> = windows.iter().map(|w| w.pid).collect();
    pids.sort_unstable();
    pids.dedup();
    for pid in pids {
        let own: Vec<&WindowInfo> = windows.iter().filter(|w| w.pid == pid).collect();
        let first = own[0];
        let whole = first.is_winfer()
            || first.bundle_id.as_deref().is_some_and(|b| NEVER_CAPTURED.iter().any(|n| n.eq_ignore_ascii_case(b)))
            || list.check_app(first.bundle_id.as_deref(), first.app_name.as_deref()).is_some();
        if whole {
            plan.exclude_pids.push(pid);
            plan.hidden += own.len();
            continue;
        }
        let blocked: Vec<bool> = own.iter().map(|w| list.blocks_window(&w.target()).is_some()).collect();
        if is_browser(&first.target()) || blocked.iter().any(|b| *b) {
            plan.exclude_pids.push(pid);
            for (w, b) in own.iter().zip(&blocked) {
                if *b {
                    plan.hidden += 1;
                } else {
                    plan.except_windows.push(w.id);
                }
            }
        }
    }
    Ok(plan)
}

/// [`capture_plan_for`] using [`front_window`] as the front window.
pub fn capture_plan(windows: &[WindowInfo], list: &NeverTouchList) -> Result<CapturePlan, BlockReason> {
    capture_plan_for(windows, front_window(windows), list)
}

/// An accessibility element as `computer.swift` walks it. A secure text field's value is never
/// read there; [`prune`] drops it again regardless.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct RawNode {
    pub id: String,
    pub role: Option<String>,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub placeholder: Option<String>,
    pub help: Option<String>,
    pub value: Option<String>,
    pub identifier: Option<String>,
    pub frame: Option<Frame>,
    pub enabled: Option<bool>,
    pub focused: Option<bool>,
    pub actions: Vec<String>,
    pub children: Vec<RawNode>,
}

/// A node of the tree as the model gets it (through the app, which gives it a short ref).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeNode {
    /// The helper's element id (`generation.index`).
    pub id: String,
    pub depth: u16,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focused: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// A password field: what's typed there is never shown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secure: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_nodes: usize,
    pub max_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_nodes: 250, max_depth: 25 }
    }
}

impl Limits {
    pub const MAX_NODES: usize = 600;
    pub const MAX_DEPTH: usize = 40;

    /// From the tool's arguments, within bounds.
    pub fn of(max_nodes: Option<u64>, max_depth: Option<u64>) -> Self {
        let d = Self::default();
        Self {
            max_nodes: max_nodes.map_or(d.max_nodes, |n| (n as usize).clamp(10, Self::MAX_NODES)),
            max_depth: max_depth.map_or(d.max_depth, |n| (n as usize).clamp(2, Self::MAX_DEPTH)),
        }
    }
}

pub fn is_secure(role: Option<&str>, subrole: Option<&str>) -> bool {
    [role, subrole].into_iter().flatten().any(|r| r.eq_ignore_ascii_case("AXSecureTextField"))
}

/// Layout containers that say nothing on their own: unless labeled or actionable, their
/// children stand in for them.
const CONTAINERS: &[&str] = &["AXGroup", "AXUnknown", "AXSplitGroup", "AXLayoutArea", "AXLayoutItem", "AXScrollArea", "AXGenericElement"];
/// Actions worth naming (others, like AXScrollToVisible, every element has).
const ACTIONS: &[&str] = &["AXPress", "AXConfirm", "AXCancel", "AXIncrement", "AXDecrement", "AXPick", "AXShowMenu", "AXRaise", "AXOpen"];
const LABEL_CHARS: usize = 120;
const VALUE_CHARS: usize = 200;

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}

fn some(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// The tree as a flat list in reading order, small enough for a model: secure values gone,
/// empty containers folded into their children, hidden leaves dropped, within `limits`. True
/// when something was cut off.
pub fn prune(root: &RawNode, limits: Limits) -> (Vec<TreeNode>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    walk(root, 0, 0, limits, &mut out, &mut truncated);
    (out, truncated)
}

fn walk(n: &RawNode, raw_depth: usize, depth: u16, limits: Limits, out: &mut Vec<TreeNode>, truncated: &mut bool) {
    if out.len() >= limits.max_nodes {
        *truncated = true;
        return;
    }
    let secure = is_secure(n.role.as_deref(), n.subrole.as_deref());
    let role = n.role.clone().unwrap_or_else(|| "AXUnknown".into());
    let mut label = some(&n.title).or(some(&n.description)).or(some(&n.placeholder)).or(some(&n.help)).map(|s| clip(s, LABEL_CHARS));
    let mut value = if secure { None } else { some(&n.value).map(|v| clip(v, VALUE_CHARS)) };
    if role == "AXStaticText" && label.is_none() {
        label = value.take().map(|v| clip(&v, LABEL_CHARS));
    }
    let actions: Vec<String> = n.actions.iter().filter(|a| ACTIONS.contains(&a.as_str())).cloned().collect();
    let hidden = n.frame.is_some_and(|f| f.is_empty());
    let says_nothing = label.is_none() && value.is_none() && actions.iter().all(|a| a == "AXShowMenu");
    let folded = CONTAINERS.contains(&role.as_str()) && says_nothing && !secure;
    let shown = !folded && !(hidden && n.children.is_empty()) && !(role == "AXUnknown" && says_nothing);
    if shown {
        out.push(TreeNode {
            id: n.id.clone(),
            depth,
            role,
            subrole: some(&n.subrole).map(str::to_string),
            label,
            value,
            frame: n.frame,
            enabled: n.enabled.unwrap_or(true),
            focused: n.focused.unwrap_or(false),
            actions,
            secure,
        });
    }
    if n.children.is_empty() {
        return;
    }
    if raw_depth + 1 >= limits.max_depth {
        *truncated = true;
        return;
    }
    let child_depth = if shown { depth.saturating_add(1) } else { depth };
    for c in &n.children {
        walk(c, raw_depth + 1, child_depth, limits, out, truncated);
        if out.len() >= limits.max_nodes {
            if !std::ptr::eq(c, n.children.last().expect("non-empty")) || !c.children.is_empty() {
                *truncated = true;
            }
            return;
        }
    }
}

/// A key as `computer_key` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A macOS virtual key code (layout independent: Return, arrows, F-keys).
    Code(u16),
    /// A character, found on the current keyboard layout.
    Char(char),
}

/// A key with its modifiers (`cmd+shift+t`, `enter`, `ctrl+alt+delete`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo {
    pub key: Key,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
    pub function: bool,
}

impl Combo {
    /// CGEventFlags.
    pub fn flags(&self) -> u64 {
        let mut f = 0;
        if self.shift {
            f |= 0x0002_0000;
        }
        if self.control {
            f |= 0x0004_0000;
        }
        if self.option {
            f |= 0x0008_0000;
        }
        if self.command {
            f |= 0x0010_0000;
        }
        if self.function {
            f |= 0x0080_0000;
        }
        f
    }
}

fn named_key(k: &str) -> Option<u16> {
    Some(match k {
        "return" | "enter" | "↩" | "⏎" => 36,
        "tab" | "⇥" => 48,
        "space" | "spacebar" => 49,
        "delete" | "backspace" | "⌫" => 51,
        "escape" | "esc" | "⎋" => 53,
        "forwarddelete" | "del" | "⌦" => 117,
        "home" => 115,
        "end" => 119,
        "pageup" | "pgup" => 116,
        "pagedown" | "pgdn" => 121,
        "left" | "arrowleft" | "←" => 123,
        "right" | "arrowright" | "→" => 124,
        "down" | "arrowdown" | "↓" => 125,
        "up" | "arrowup" | "↑" => 126,
        "keypadenter" => 76,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        _ => return None,
    })
}

pub fn parse_combo(s: &str) -> Result<Combo, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("`combo` is empty: name a key, e.g. \"enter\" or \"cmd+shift+t\".".into());
    }
    // "+" alone, or as the last part ("cmd++"), is the plus key.
    let (mods, key) = match s.strip_suffix("++") {
        Some(rest) => (rest, "+"),
        None if s == "+" => ("", "+"),
        None => s.rsplit_once('+').map_or(("", s), |(m, k)| (m, k)),
    };
    let mut c = Combo { key: Key::Code(0), command: false, shift: false, option: false, control: false, function: false };
    for m in mods.split('+').map(|m| m.trim().to_lowercase()).filter(|m| !m.is_empty()) {
        match m.as_str() {
            "cmd" | "command" | "meta" | "super" | "win" | "⌘" => c.command = true,
            "shift" | "⇧" => c.shift = true,
            "alt" | "option" | "opt" | "⌥" => c.option = true,
            "ctrl" | "control" | "ctl" | "⌃" => c.control = true,
            "fn" => c.function = true,
            other => return Err(format!("Unknown modifier “{other}” (cmd, shift, option, ctrl, fn).")),
        }
    }
    let key = key.trim();
    let lower = key.to_lowercase();
    c.key = match named_key(&lower) {
        Some(code) => Key::Code(code),
        None => {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => Key::Char(ch.to_lowercase().next().unwrap_or(ch)),
                _ => return Err(format!("Unknown key “{key}”: use a single character or enter, tab, space, delete, esc, arrows, home, end, pageup, pagedown, f1–f12.")),
            }
        }
    };
    Ok(c)
}

/// What a tool needs of the helper's permissions.
pub fn required(kind: ComputerKind) -> &'static [Permission] {
    match kind {
        ComputerKind::Screenshot | ComputerKind::ScreenText => &[Permission::ScreenRecording],
        ComputerKind::ActiveWindow | ComputerKind::UiTree | ComputerKind::Click | ComputerKind::Type | ComputerKind::Key | ComputerKind::Scroll | ComputerKind::Drag | ComputerKind::Action | ComputerKind::Focus => {
            &[Permission::Accessibility]
        }
        ComputerKind::Script => &[Permission::Automation],
        ComputerKind::Open | ComputerKind::Apps => &[],
    }
}

/// The area of a picture (`computer_screenshot`, `computer_screen_text`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotArgs {
    /// Global points; `None` with `window`: the front window.
    pub rect: Option<Frame>,
    /// `"front"`: the front window.
    pub window: Option<String>,
    /// The picture's longest side in pixels (it's scaled down to it).
    pub max_edge: Option<u32>,
    /// PNG instead of JPEG (pictures the user marked).
    pub png: bool,
    /// Also how much contrast the picture has (the self-test's blank check).
    pub stats: bool,
}

impl ShotArgs {
    pub const DEFAULT_EDGE: u32 = 1568;
    pub fn edge(&self) -> u32 {
        self.max_edge.unwrap_or(Self::DEFAULT_EDGE).clamp(256, 4096)
    }
}

/// Where an input goes: a point (global points) for coordinate clicks and scrolls.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputArgs {
    pub point: Option<[f64; 2]>,
    /// `right` for a context click.
    pub button: Option<String>,
    /// 2: a double click.
    pub count: Option<u32>,
    /// Lines to scroll; positive: right / down.
    pub dx: Option<f64>,
    pub dy: Option<f64>,
    /// `computer_type`: replace the field's text (sets its value) instead of typing at the cursor.
    pub replace: bool,
    pub max_nodes: Option<u64>,
    pub max_depth: Option<u64>,
}

impl InputArgs {
    pub fn of(action: &ComputerAction) -> Self {
        serde_json::from_value(action.args.clone()).unwrap_or_default()
    }
}

/// An element (by ref, at a point, or focused) as `computer.swift` reads it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ElementInfo {
    pub exists: bool,
    pub pid: i32,
    pub role: Option<String>,
    pub subrole: Option<String>,
    pub label: Option<String>,
    pub identifier: Option<String>,
    pub frame: Option<Frame>,
    pub actions: Vec<String>,
    pub value_settable: bool,
    pub window_title: Option<String>,
    pub url: Option<String>,
    pub file_dialog: bool,
}

/// The target as the screen has it: the element's facts and its app's, nothing of what the
/// model claimed (only the helper's element id stays).
pub fn target_of(info: &ElementInfo, bundle_id: Option<String>, app_name: Option<String>, element: Option<String>) -> Target {
    Target {
        bundle_id,
        app_name,
        window_title: info.window_title.clone(),
        url: info.url.clone(),
        role: info.role.clone(),
        subrole: info.subrole.clone(),
        label: info.label.clone(),
        identifier: info.identifier.clone(),
        element,
        file: None,
        file_dialog: info.file_dialog,
        secure_field: is_secure(info.role.as_deref(), info.subrole.as_deref()),
        private_window: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn win(id: u32, pid: i32, bundle: &str, name: &str, url: Option<&str>) -> WindowInfo {
        WindowInfo { id, pid, bundle_id: Some(bundle.into()), app_name: Some(name.into()), title: Some(format!("{name} window")), frame: Frame { x: 0.0, y: 0.0, w: 800.0, h: 600.0 }, layer: 0, url: url.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn never_touch_apps_and_winfer_stay_out_of_pictures() {
        let list = NeverTouchList::with_defaults();
        let windows = vec![
            win(1, 10, "dev.winfer.native", "winfer", None),
            win(2, 20, "com.apple.TextEdit", "TextEdit", None),
            win(3, 30, "com.1password.1password", "1Password", None),
            win(4, 30, "com.1password.1password", "1Password", None),
            WindowInfo { layer: 25, ..win(5, 40, "com.apple.notificationcenterui", "Notification Center", None) },
        ];
        let plan = capture_plan(&windows, &list).unwrap();
        assert_eq!(plan.exclude_pids, vec![10, 30, 40]);
        assert!(plan.except_windows.is_empty());
        assert_eq!(plan.hidden, 4);
        assert!(plan.shows(&windows[1]));
        assert!(!plan.shows(&windows[2]));
        // A new 1Password window, opened after the plan was made, is still out.
        assert!(!plan.shows(&win(9, 30, "com.1password.1password", "1Password", None)));
    }

    #[test]
    fn browser_windows_show_only_with_a_readable_allowed_address() {
        let list = NeverTouchList::with_defaults();
        let windows = vec![
            win(1, 10, "com.apple.TextEdit", "TextEdit", None),
            win(2, 20, "com.google.Chrome", "Google Chrome", Some("https://github.com/")),
            win(3, 20, "com.google.Chrome", "Google Chrome", Some("https://www.paypal.com/myaccount")),
            win(4, 20, "com.google.Chrome", "Google Chrome", None),
        ];
        let plan = capture_plan(&windows, &list).unwrap();
        assert_eq!(plan.exclude_pids, vec![20]);
        assert_eq!(plan.except_windows, vec![2]);
        assert_eq!(plan.hidden, 2);
        // A browser window that opens later is out until its address is read.
        assert!(!plan.shows(&win(5, 20, "com.google.Chrome", "Google Chrome", Some("https://github.com/"))));
    }

    #[test]
    fn a_blocked_front_window_refuses_the_picture() {
        let list = NeverTouchList::with_defaults();
        // winfer in front doesn't count; WhatsApp behind it does.
        let windows = vec![win(1, 10, "dev.winfer.native", "winfer", None), win(2, 20, "net.whatsapp.WhatsApp", "WhatsApp", None), win(3, 30, "com.apple.TextEdit", "TextEdit", None)];
        assert!(capture_plan(&windows, &list).is_err());
        assert_eq!(front_window(&windows).unwrap().id, 2);
        // A browser in front whose address can't be read: refused too.
        let windows = vec![win(1, 20, "com.apple.Safari", "Safari", None), win(2, 30, "com.apple.TextEdit", "TextEdit", None)];
        assert!(capture_plan(&windows, &list).is_err());
        let windows = vec![win(1, 30, "com.apple.TextEdit", "TextEdit", None), win(2, 20, "net.whatsapp.WhatsApp", "WhatsApp", None)];
        assert!(capture_plan(&windows, &list).is_ok());
    }

    #[test]
    fn windows_under_a_point() {
        let mut back = win(2, 20, "com.apple.TextEdit", "TextEdit", None);
        back.frame = Frame { x: 0.0, y: 0.0, w: 2000.0, h: 2000.0 };
        let mut menu = win(3, 30, "com.apple.systemuiserver", "SystemUIServer", None);
        menu.layer = 25;
        let windows = vec![menu, win(1, 10, "com.apple.Notes", "Notes", None), back];
        assert_eq!(window_at(&windows, 10.0, 10.0).unwrap().id, 1);
        assert_eq!(window_at(&windows, 1500.0, 10.0).unwrap().id, 2);
        assert!(window_at(&windows, 3000.0, 10.0).is_none());
    }

    fn node(v: serde_json::Value) -> RawNode {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn secure_fields_never_carry_a_value() {
        let root = node(json!({ "id": "1.0", "role": "AXWindow", "title": "Sign in", "children": [
            { "id": "1.1", "role": "AXTextField", "description": "User", "value": "dane" },
            { "id": "1.2", "role": "AXSecureTextField", "description": "Password", "value": "hunter2" },
            { "id": "1.3", "role": "AXTextField", "subrole": "AXSecureTextField", "value": "hunter2" }
        ] }));
        let (nodes, truncated) = prune(&root, Limits::default());
        assert!(!truncated);
        assert_eq!(nodes[1].value.as_deref(), Some("dane"));
        assert!(nodes[2].secure && nodes[2].value.is_none());
        assert!(nodes[3].secure && nodes[3].value.is_none());
        let text = serde_json::to_string(&nodes).unwrap();
        assert!(!text.contains("hunter2"), "{text}");
    }

    #[test]
    fn empty_containers_fold_and_hidden_leaves_go() {
        let f = |w: f64| json!({ "x": 0, "y": 0, "w": w, "h": 20 });
        let root = node(json!({ "id": "1.0", "role": "AXWindow", "title": "Mail", "frame": f(800.0), "children": [
            { "id": "1.1", "role": "AXGroup", "frame": f(800.0), "children": [
                { "id": "1.2", "role": "AXButton", "title": "Send", "frame": f(60.0), "actions": ["AXPress", "AXScrollToVisible"] },
                { "id": "1.3", "role": "AXButton", "title": "Hidden", "frame": f(0.0) }
            ] },
            { "id": "1.4", "role": "AXGroup", "description": "Toolbar", "frame": f(800.0) },
            { "id": "1.5", "role": "AXStaticText", "value": "Hello" }
        ] }));
        let (nodes, _) = prune(&root, Limits::default());
        let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["1.0", "1.2", "1.4", "1.5"]);
        // The folded group's child sits where the group would have.
        assert_eq!(nodes[1].depth, 1);
        assert_eq!(nodes[1].actions, vec!["AXPress"]);
        // Static text says its value as its label.
        assert_eq!(nodes[3].label.as_deref(), Some("Hello"));
        assert!(nodes[3].value.is_none());
    }

    #[test]
    fn trees_stay_within_limits() {
        let children: Vec<serde_json::Value> = (0..50).map(|i| json!({ "id": format!("1.{}", i + 1), "role": "AXButton", "title": format!("B{i}") })).collect();
        let root = node(json!({ "id": "1.0", "role": "AXWindow", "title": "W", "children": children }));
        let (nodes, truncated) = prune(&root, Limits { max_nodes: 10, max_depth: 25 });
        assert_eq!(nodes.len(), 10);
        assert!(truncated);
        let deep = node(json!({ "id": "a", "role": "AXWindow", "title": "W", "children": [{ "id": "b", "role": "AXList", "title": "L", "children": [{ "id": "c", "role": "AXButton", "title": "X" }] }] }));
        let (nodes, truncated) = prune(&deep, Limits { max_nodes: 100, max_depth: 2 });
        assert_eq!(nodes.len(), 2);
        assert!(truncated);
        assert_eq!(Limits::of(Some(100_000), Some(0)), Limits { max_nodes: Limits::MAX_NODES, max_depth: 2 });
        let long = node(json!({ "id": "a", "role": "AXTextArea", "value": "x".repeat(1000) }));
        assert!(prune(&long, Limits::default()).0[0].value.as_ref().unwrap().chars().count() <= VALUE_CHARS + 1);
    }

    #[test]
    fn key_combinations() {
        let c = parse_combo("cmd+shift+t").unwrap();
        assert_eq!(c.key, Key::Char('t'));
        assert!(c.command && c.shift && !c.option);
        assert_eq!(c.flags(), 0x0010_0000 | 0x0002_0000);
        assert_eq!(parse_combo("Enter").unwrap().key, Key::Code(36));
        assert_eq!(parse_combo("⌘ + ←").unwrap().key, Key::Code(123));
        assert_eq!(parse_combo("ctrl+alt+Delete").unwrap().flags(), 0x0004_0000 | 0x0008_0000);
        assert_eq!(parse_combo("cmd++").unwrap().key, Key::Char('+'));
        assert_eq!(parse_combo("F5").unwrap().key, Key::Code(96));
        assert!(parse_combo("hyper+x").is_err());
        assert!(parse_combo("cmd+hello").is_err());
        assert!(parse_combo(" ").is_err());
    }

    #[test]
    fn each_tool_names_what_it_needs() {
        assert_eq!(required(ComputerKind::ActiveWindow), [Permission::Accessibility]);
        assert_eq!(required(ComputerKind::Screenshot), [Permission::ScreenRecording]);
        assert_eq!(required(ComputerKind::ScreenText), [Permission::ScreenRecording]);
        assert_eq!(required(ComputerKind::UiTree), [Permission::Accessibility]);
        assert_eq!(required(ComputerKind::Click), [Permission::Accessibility]);
        assert!(required(ComputerKind::Open).is_empty());
    }

    #[test]
    fn active_window_ignores_winfer_and_prefers_focused_window() {
        let list = NeverTouchList::with_defaults();
        let mut bubble = win(1, 10, "dev.winfer.native", "winfer", None);
        bubble.layer = 26;
        let main_winfer = win(2, 10, "dev.winfer.native", "winfer", None);
        let mut chrome_bg = win(3, 20, "com.google.Chrome", "Google Chrome", Some("https://example.org/"));
        chrome_bg.title = Some("Background Tab".into());
        let mut chrome_focused = win(4, 20, "com.google.Chrome", "Google Chrome", Some("https://doc.rust-lang.org/book/"));
        chrome_focused.title = Some("The Rust Book".into());
        chrome_focused.focused = true;
        chrome_focused.frame = Frame { x: 1440.0, y: 25.0, w: 1200.0, h: 850.0 };
        let preview = win(5, 30, "com.apple.Preview", "Preview", Some("file:///tmp/paper.pdf"));
        let windows = vec![bubble, main_winfer, chrome_bg, chrome_focused.clone(), preview.clone()];

        // Clicking Jarvis's non-activating bubble leaves Chrome frontmost -> picks Chrome's AX-focused window.
        let got = active_window(&windows, Some(20), &list).unwrap().unwrap();
        assert_eq!(got.app.as_deref(), Some("Google Chrome"));
        assert_eq!(got.bundle_id.as_deref(), Some("com.google.Chrome"));
        assert_eq!(got.title.as_deref(), Some("The Rust Book"));
        assert_eq!(got.url.as_deref(), Some("https://doc.rust-lang.org/book/"));
        assert_eq!(got.bounds, chrome_focused.frame);

        // If winfer itself was activated (pid 10), falls back to the first non-winfer normal window.
        let got = active_window(&windows, Some(10), &list).unwrap().unwrap();
        assert_eq!(got.title.as_deref(), Some("Background Tab"));

        // Non-browser app returns metadata without a browser URL.
        let got = active_window(&windows, Some(30), &list).unwrap().unwrap();
        assert_eq!(got.app.as_deref(), Some("Preview"));
        assert_eq!(got.url, None);

        // Only winfer windows open -> Ok(None).
        let only_winfer = vec![win(1, 10, "dev.winfer.native", "winfer", None)];
        assert_eq!(active_window(&only_winfer, Some(10), &list).unwrap(), None);
    }

    #[test]
    fn active_window_redacts_never_touch_and_private_windows() {
        let list = NeverTouchList::with_defaults();

        // Never-touch app: refused, title never leaked.
        let mut onepass = win(1, 20, "com.1password.1password", "1Password", None);
        onepass.title = Some("Master Vault Secret".into());
        let err = active_window(&[onepass], Some(20), &list).unwrap_err();
        assert!(!err.reason.contains("Master Vault Secret"), "{err:?}");

        // Never-touch URL: refused, title and URL never leaked.
        let mut bank = win(2, 21, "com.apple.Safari", "Safari", Some("https://www.paypal.com/myaccount/secret"));
        bank.title = Some("PayPal Balance 9999".into());
        let err = active_window(&[bank], Some(21), &list).unwrap_err();
        assert!(!err.reason.contains("9999") && !err.reason.contains("myaccount/secret"), "{err:?}");

        // Private browser window via chrome control badge (e.g. Safari "Private" or Chrome "Inkognito"):
        // refused, and WindowInfo::target() strips title and URL.
        let mut safari_private = win(3, 22, "com.apple.Safari", "Safari", Some("https://example.com/private-page"));
        safari_private.title = Some("Sensitive Medical Page".into());
        safari_private.controls = vec!["Private".into()];
        let t = safari_private.target();
        assert!(t.private_window && t.window_title.is_none() && t.url.is_none());
        let err = active_window(&[safari_private.clone()], Some(22), &list).unwrap_err();
        assert_eq!(err.kind, winfer_core::jarvis_policy::BlockKind::PrivateWindow);
        assert!(!err.reason.contains("Sensitive") && !err.reason.contains("private-page"), "{err:?}");
        // Screenshot capture plan also refuses a private front window.
        assert!(capture_plan_for(std::slice::from_ref(&safari_private), Some(&safari_private), &list).is_err());

        // Chrome Incognito via window title: refused without leaking title/URL.
        let mut incognito = win(4, 23, "com.google.Chrome", "Google Chrome", Some("https://example.com/hidden"));
        incognito.title = Some("Top Secret - Google Chrome (Incognito)".into());
        let err = active_window(&[incognito], Some(23), &list).unwrap_err();
        assert_eq!(err.kind, winfer_core::jarvis_policy::BlockKind::PrivateWindow);
        assert!(!err.reason.contains("Top Secret") && !err.reason.contains("hidden"), "{err:?}");

        // Browser whose URL couldn't be read: refused.
        let unread = win(5, 24, "com.apple.Safari", "Safari", None);
        let err = active_window(&[unread], Some(24), &list).unwrap_err();
        assert_eq!(err.kind, winfer_core::jarvis_policy::BlockKind::UnreadableUrl);
    }

    #[test]
    fn targets_come_from_the_screen() {
        let info = ElementInfo { exists: true, pid: 3, role: Some("AXSecureTextField".into()), label: Some("Password".into()), url: Some("https://x.example/".into()), ..Default::default() };
        let t = target_of(&info, Some("com.apple.Safari".into()), Some("Safari".into()), Some("4.2".into()));
        assert!(t.secure_field);
        assert_eq!(t.element.as_deref(), Some("4.2"));
        assert_eq!(t.url.as_deref(), Some("https://x.example/"));
    }
}
