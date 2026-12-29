//! The command bus and keymap (port of `src/commands/bus.ts` and `keymap.ts`): every keyboard
//! shortcut, palette entry and button becomes a `Command` and runs through `Root::execute`.

use super::*;
use crate::model::Overlay;
use crate::model::layout::{Preset, PRESETS, build_preset, equalize, resize_pane, swap_leaves};
use std::sync::LazyLock;

#[path = "command_results.rs"]
mod results;
pub(in crate::ui) use results::{Checked, open_editor};

#[derive(Clone, Debug, PartialEq)]
pub enum PaneRef {
    Focused,
    Id(String),
    Index(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewTarget {
    Set(View),
    Toggle,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Spawn { provider: Option<String>, count: usize, prompt: Option<String>, worktree: Option<bool>, model: Option<String> },
    SetModel { target: PaneRef, model: Option<String> },
    Split { dir: SplitDir },
    Close(PaneRef),
    Focus(PaneRef),
    /// Opens a Home task's thread; `None`: Home's own chat.
    OpenThread(Option<String>),
    /// Opens a session of a paired machine (its thread; a shell's pane).
    OpenRemotePane { peer: String, pane: String },
    FocusDir(Direction),
    SwapDir(Direction),
    Resize { target: PaneRef, axis: SplitDir, delta: f64 },
    Zoom(PaneRef),
    Archive { target: PaneRef, restore: bool },
    ToggleArchiveFocused,
    InterruptAll,
    CloseAll,
    Interrupt(PaneRef),
    Approve(PaneRef),
    Broadcast { text: String, submit: bool, pane_ids: Option<Vec<String>> },
    Search,
    SendText { target: PaneRef, text: String, submit: bool },
    ShowChanges(PaneRef),
    MergeWorktree(PaneRef),
    DiscardWorktree(PaneRef),
    /// `MergeWorktree` without the dialog, for an orchestrator's tool once the user said yes to it;
    /// `commit`: the yes covered committing the worktree's uncommitted changes too.
    MergeNow { target: PaneRef, commit: bool },
    /// `DiscardWorktree` without the dialog, likewise.
    DiscardNow(PaneRef),
    EditorOpen { target: Option<PaneRef>, editor: Option<String> },
    NextAttention,
    LayoutEqualize,
    LayoutPreset(Option<Preset>),
    WorkspaceSwitchIndex(usize),
    WorkspaceSwitch(String),
    WorkspaceCreate,
    WorkspaceRemove(String),
    NewThread { workspace_id: Option<String> },
    /// Opens the sidebar's project filter (Lifecycle mode).
    FilterThreads,
    /// The title bar's workspace tab: the pane view, or the welcome screen when that shows.
    WorkspaceTab,
    /// The popover of the workspace tab.
    WorkspaceTabMenu,
    ToggleWorktrees,
    BrowserOpen { url: String, mode: crate::ui::browser::OpenMode },
    BrowserNewTab,
    BrowserCloseTab,
    BrowserHistory(i64),
    BrowserFocusUrl,
    BrowserPick,
    LiveVoice,
    /// Starts or stops transcribing in the background.
    Transcribe,
    CheckUpdates,
    /// WinferOS in a VM on this Mac, after a question.
    InstallWinferOs,
    /// Settings → Integrations → the provider, with the "New server" dialog.
    NewServer(winfer_core::cloud::api::Provider),
    DownloadUpdate,
    ShowUpdates,
    BrowserUndock,
    ToggleSidebar,
    ToggleBrowser,
    /// Shows or hides the agent bar above the panes (message, approve or interrupt a group).
    ToggleAgentBar,
    /// Shows (true) or hides the sidebar.
    SetSidebar(bool),
    /// How dense the sidebar's thread rows are (Comfortable two-line or Compact one-line rows).
    SetThreadDensity(crate::model::ThreadDensity),
    /// Shows (true) or hides the side panel.
    SetBrowser(bool),
    /// Whether new agents in the active workspace get their own worktree.
    SetWorktrees(bool),
    SidePanel { panel: SidePanel, show: bool },
    Palette(Option<String>),
    CheatSheet,
    Settings(Option<String>),
    Theme(String),
    Overlay { overlay: Overlay, provider: Option<String> },
    RaceResults(String),
    /// Carries a pane's task over to another agent.
    HandOff { pane: String, to: String },
    /// Uses a banked Codex reset of the account behind a usage key, after asking.
    RedeemReset { key: String, credit: Option<String> },
    /// Claude Code's `/limit-reset` for the account behind a usage key.
    ClaudeLimitReset(String),
    /// A plugin tool's palette entry with its fixed arguments.
    PluginTool { id: String, args: serde_json::Value },
    RecipeLoad(String),
    TerminalZoom(i32),
    View(ViewTarget),
    /// A command whose feature this build doesn't have yet.
    Unavailable(&'static str),
}

const IS_MAC: bool = cfg!(target_os = "macos");
const RESIZE_STEP: f64 = 0.05;

pub struct Binding {
    pub id: String,
    pub digit: Option<usize>,
    keys: String,
    win: Option<String>,
    pub title: String,
    pub group: &'static str,
    repeat: bool,
    command: Box<dyn Fn(&AppState) -> Option<Command> + Send + Sync>,
}

impl Binding {
    /// The command the binding runs in `state` (None: nothing to do there).
    pub fn run(&self, state: &AppState) -> Option<Command> {
        (self.command)(state)
    }
}

fn slug(text: &str) -> String {
    let mapped: String = text.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    mapped.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

/// Shortcuts renamed for thread-first wording keep their old ids, so saved overrides still apply.
const KEPT_IDS: &[(&str, &str)] = &[
    ("New session (default agent)", "new-pane-default-agent"),
    ("New session without worktree", "new-pane-without-worktree"),
    ("New session: pick agent", "new-pane-pick-provider"),
    ("New session with agent", "new-pane-with-provider"),
    ("Split right: new session beside", "split-right"),
    ("Split down: new session below", "split-down"),
    ("Close thread or pane", "close-pane"),
    ("Overview of all threads", "overview-of-all-workspaces"),
];

fn binding_id(title: &str) -> String {
    KEPT_IDS.iter().find(|(t, _)| *t == title).map_or_else(|| slug(title), |(_, id)| id.to_string())
}

fn focused() -> PaneRef {
    PaneRef::Focused
}

pub static BINDINGS: LazyLock<Vec<Binding>> = LazyLock::new(|| {
    use Command as C;
    let mut out: Vec<Binding> = Vec::new();
    let mut add = |keys: &str, win: Option<&str>, title: String, group: &'static str, repeat: bool, digit: Option<usize>, command: Box<dyn Fn(&AppState) -> Option<Command> + Send + Sync>| {
        let id = match digit {
            Some(_) => binding_id(title.rsplit_once(' ').map_or(title.as_str(), |(head, _)| head)),
            None => binding_id(&title),
        };
        out.push(Binding { id, digit, keys: keys.into(), win: win.map(str::to_string), title, group, repeat, command });
    };
    let fixed = |c: Command| -> Box<dyn Fn(&AppState) -> Option<Command> + Send + Sync> { Box::new(move |_| Some(c.clone())) };
    let spawn_default = |worktree| C::Spawn { provider: None, count: 1, prompt: None, worktree, model: None };

    add("Mod+T", None, "New session (default agent)".into(), "Threads and panes", false, None, fixed(C::Overlay { overlay: Overlay::NewPane, provider: None }));
    // Mod+Shift+N is "New thread in this project" (the New thread dialog); this moved over by Alt.
    add("Mod+Shift+Alt+N", Some("Ctrl+Shift+Alt+N"), "New session without worktree".into(), "Threads and panes", false, None, fixed(spawn_default(Some(false))));
    add("Mod+Shift+T", Some("Ctrl+Shift+Alt+T"), "New session: pick agent".into(), "Threads and panes", false, None, fixed(C::Palette(Some("New session: ".into()))));
    for n in 1..=9 {
        add(&format!("Mod+Alt+{n}"), None, format!("New session with agent {n}"), "Threads and panes", false, Some(n), Box::new(move |s| {
            let provider = s.providers.iter().filter(|p| p.installed).nth(n - 1)?;
            Some(C::Overlay { overlay: Overlay::NewPane, provider: Some(provider.id.clone()) })
        }));
    }
    add("Mod+D", None, "Split right: new session beside".into(), "Threads and panes", false, None, fixed(C::Split { dir: SplitDir::Row }));
    add("Mod+Shift+D", Some("Ctrl+Shift+Alt+D"), "Split down: new session below".into(), "Threads and panes", false, None, fixed(C::Split { dir: SplitDir::Col }));
    add("Mod+W", None, "Close thread or pane".into(), "Threads and panes", false, None, fixed(C::Close(focused())));
    for n in 1..=9 {
        add(&format!("Mod+{n}"), None, format!("Focus pane {n}"), "Threads and panes", false, Some(n), fixed(C::Focus(PaneRef::Index(n))));
    }
    let arrows = [("Left", "left", Direction::Left), ("Right", "right", Direction::Right), ("Up", "up", Direction::Up), ("Down", "down", Direction::Down)];
    for (key, name, dir) in arrows {
        add(&format!("Mod+Alt+{key}"), None, format!("Focus pane {name}"), "Threads and panes", true, None, fixed(C::FocusDir(dir)));
    }
    for (key, name, dir) in arrows {
        let win = format!("Ctrl+Alt+{key}");
        add(&format!("Mod+Shift+Alt+{key}"), Some(&win), format!("Swap pane {name}"), "Threads and panes", true, None, fixed(C::SwapDir(dir)));
    }
    let resize = |axis, delta| C::Resize { target: focused(), axis, delta };
    add("Mod+Ctrl+Right", None, "Make pane wider".into(), "Layout", true, None, fixed(resize(SplitDir::Row, RESIZE_STEP)));
    add("Mod+Ctrl+Left", None, "Make pane narrower".into(), "Layout", true, None, fixed(resize(SplitDir::Row, -RESIZE_STEP)));
    add("Mod+Ctrl+Down", None, "Make pane taller".into(), "Layout", true, None, fixed(resize(SplitDir::Col, RESIZE_STEP)));
    add("Mod+Ctrl+Up", None, "Make pane shorter".into(), "Layout", true, None, fixed(resize(SplitDir::Col, -RESIZE_STEP)));
    add("Mod+N", None, "New thread".into(), "Workspaces", false, None, fixed(C::NewThread { workspace_id: None }));
    // The New thread dialog with the project in view picked (Windows: Mod+Shift+N is Mod+N there).
    add("Mod+Shift+N", Some("Ctrl+Alt+N"), "New thread in this project".into(), "Workspaces", false, None, Box::new(|s| {
        Some(C::NewThread { workspace_id: s.active().filter(|w| !w.is_no_project()).map(|w| w.id.clone()) })
    }));
    add("Mod+Shift+M", Some("Ctrl+Shift+Alt+M"), "Home: orchestrator for every workspace".into(), "Workspaces", false, None, fixed(C::View(ViewTarget::Set(View::Home))));
    add("Mod+Shift+O", Some("Ctrl+Shift+Alt+O"), "Overview of all threads".into(), "Workspaces", false, None, fixed(C::View(ViewTarget::Toggle)));
    add("Mod+Shift+P", Some("Ctrl+Shift+Alt+P"), "Panes of this project".into(), "Workspaces", false, None, fixed(C::WorkspaceTab));
    add("Mod+Shift+Y", Some("Ctrl+Shift+Alt+Y"), "Archived sessions".into(), "Workspaces", false, None, fixed(C::View(ViewTarget::Set(View::Archive))));
    add("Mod+Shift+G", Some("Ctrl+Shift+Alt+G"), "Git: branches, worktrees, pull requests & pipelines".into(), "Workspaces", false, None, fixed(C::View(ViewTarget::Set(View::Branches))));
    add("Mod+Shift+A", Some("Ctrl+Shift+Alt+A"), "Archive or restore pane".into(), "Threads and panes", false, None, fixed(C::ToggleArchiveFocused));
    let overlay = |overlay| C::Overlay { overlay, provider: None };
    add("Mod+O", None, "Session progress".into(), "Threads and panes", false, None, fixed(overlay(Overlay::Progress)));
    add("Mod+Shift+H", Some("Ctrl+Shift+Alt+H"), "History of merged features".into(), "Threads and panes", false, None, fixed(overlay(Overlay::History)));
    add("Mod+Shift+E", Some("Ctrl+Shift+Alt+E"), "Open in code editor".into(), "Threads and panes", false, None, fixed(C::EditorOpen { target: Some(focused()), editor: None }));
    add("Mod+E", None, "Review finished work".into(), "Threads and panes", false, None, fixed(overlay(Overlay::Review)));
    add("Mod+J", None, "Next agent needing attention".into(), "Threads and panes", false, None, fixed(C::NextAttention));
    add("Mod+Shift+I", Some("Ctrl+Shift+Alt+I"), "Broadcast to all agents".into(), "Threads and panes", false, None, fixed(overlay(Overlay::Broadcast)));
    add("Mod+Shift+R", Some("Ctrl+Shift+Alt+R"), "Race mode".into(), "Threads and panes", false, None, fixed(overlay(Overlay::Race)));
    add("Mod+Shift+.", Some("Ctrl+Shift+Alt+."), "Stop all agents".into(), "Threads and panes", false, None, fixed(C::InterruptAll));
    add("Mod+.", None, "Interrupt agent".into(), "Threads and panes", false, None, fixed(C::Interrupt(focused())));
    add("Mod+F", None, "Search scrollback".into(), "Threads and panes", false, None, fixed(C::Search));
    add("Mod+Enter", None, "Zoom pane".into(), "Layout", false, None, fixed(C::Zoom(focused())));
    add("Mod+=", None, "Bigger text".into(), "Layout", true, None, fixed(C::TerminalZoom(1)));
    add("Mod+-", None, "Smaller text".into(), "Layout", true, None, fixed(C::TerminalZoom(-1)));
    add("Mod+0", None, "Default text size".into(), "Layout", false, None, fixed(C::TerminalZoom(0)));
    add("Mod+Ctrl+=", Some("Ctrl+Shift+Alt+="), "Equalize panes".into(), "Layout", false, None, fixed(C::LayoutEqualize));
    add("Mod+Ctrl+L", Some("Ctrl+Shift+Alt+L"), "Next layout preset".into(), "Layout", false, None, fixed(C::LayoutPreset(None)));
    for n in 1..=9 {
        let win = format!("Ctrl+Alt+{n}");
        add(&format!("Mod+Ctrl+{n}"), Some(&win), format!("Switch to workspace {n}"), "Workspaces", false, Some(n), fixed(C::WorkspaceSwitchIndex(n)));
    }
    add("Mod+K", None, "Command palette".into(), "App", false, None, fixed(C::Palette(None)));
    add("Mod+Alt+V", Some("Ctrl+Shift+Alt+V"), "Live voice conversation".into(), "App", false, None, fixed(C::LiveVoice));
    add("Mod+Shift+L", Some("Ctrl+Shift+Alt+K"), "Transcribe in the background: start or stop".into(), "App", false, None, fixed(C::Transcribe));
    add("Mod+B", None, "Toggle sidebar".into(), "App", false, None, fixed(C::ToggleSidebar));
    add("Mod+Shift+B", Some("Ctrl+Shift+Alt+B"), "Toggle browser".into(), "App", false, None, fixed(C::ToggleBrowser));
    add("Ctrl+`", None, "Toggle side terminal".into(), "App", false, None, fixed(C::SidePanel { panel: SidePanel::Terminal, show: false }));
    add("Mod+Shift+C", Some("Ctrl+Shift+Alt+C"), "Pick element for agent".into(), "App", false, None, fixed(C::BrowserPick));
    add("Mod+L", None, "Browser address bar".into(), "App", false, None, fixed(C::BrowserFocusUrl));
    add("Mod+Shift+U", Some("Ctrl+Shift+Alt+U"), "Undock / dock browser".into(), "App", false, None, fixed(C::BrowserUndock));
    add("Mod+,", None, "Settings".into(), "App", false, None, fixed(C::Settings(None)));
    add("Mod+/", None, "Keyboard shortcuts".into(), "App", false, None, fixed(C::CheatSheet));
    out
});

const MOD_ORDER: [&str; 4] = ["Ctrl", "Alt", "Shift", "Meta"];

fn canonical(parts: &[String]) -> String {
    let mut out: Vec<String> = MOD_ORDER.iter().filter(|m| parts.iter().any(|p| p == *m)).map(|m| m.to_string()).collect();
    out.extend(parts.iter().filter(|p| !MOD_ORDER.contains(&p.as_str())).cloned());
    out.join("+")
}

fn default_chord(b: &Binding) -> String {
    let spec = if !IS_MAC { b.win.as_deref().unwrap_or(&b.keys) } else { &b.keys };
    let mut parts: Vec<String> = Vec::new();
    for p in spec.split('+') {
        let expanded: &[&str] = if p == "Mod" { if IS_MAC { &["Meta"] } else { &["Ctrl", "Shift"] } } else { std::slice::from_ref(&p) };
        for e in expanded {
            if !parts.iter().any(|x| x == e) {
                parts.push(e.to_string());
            }
        }
    }
    canonical(&parts)
}

/// The chord a binding currently uses: user override or default; `None` when switched off.
pub fn chord_for(b: &Binding, overrides: &HashMap<String, String>) -> Option<String> {
    match overrides.get(&b.id) {
        None => Some(default_chord(b)),
        Some(o) if o.is_empty() => None,
        Some(o) => Some(match b.digit {
            Some(d) => o.replace('#', &d.to_string()),
            None => o.clone(),
        }),
    }
}

/// A keystroke as a canonical chord ("Ctrl+Shift+T"), by its physical key.
pub fn event_chord(k: &Keystroke) -> Option<String> {
    let key = match k.key.as_str() {
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "enter" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "escape" => "Escape".to_string(),
        "tab" => "Tab".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" => "Delete".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        k if k.starts_with('f') && k.len() <= 3 && k[1..].chars().all(|c| c.is_ascii_digit()) && k.len() > 1 => k.to_uppercase(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        _ => return None,
    };
    let m = k.modifiers;
    let mut parts: Vec<String> = Vec::new();
    for (on, name) in [(m.control, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift"), (m.platform, "Meta")] {
        if on {
            parts.push(name.to_string());
        }
    }
    parts.push(key);
    Some(canonical(&parts))
}

/// A canonical chord in this platform's notation.
pub fn format_chord(chord: &str) -> String {
    let chord = chord.replace('#', "1–9");
    if !IS_MAC {
        return chord.replace("Meta", "Win");
    }
    chord
        .split('+')
        .map(|p| match p {
            "Ctrl" => "⌃",
            "Alt" => "⌥",
            "Shift" => "⇧",
            "Meta" => "⌘",
            "Left" => "←",
            "Right" => "→",
            "Up" => "↑",
            "Down" => "↓",
            "Enter" => "↩",
            other => other,
        })
        .collect()
}

/// The shortcut shown next to a command, if a binding runs exactly it.
pub fn keys_for(cmd: &Command, state: &AppState) -> Option<String> {
    let binding = BINDINGS.iter().find(|b| (b.command)(state).as_ref() == Some(cmd))?;
    Some(format_chord(&chord_for(binding, &state.shortcuts)?))
}

/// Forces the split directly containing `id` into `dir`.
pub(super) fn force_split_dir(node: &LayoutNode, id: &str, dir: SplitDir) -> LayoutNode {
    match node {
        LayoutNode::Leaf { .. } => node.clone(),
        LayoutNode::Split { dir: d, sizes, children } => {
            if children.iter().any(|c| matches!(c, LayoutNode::Leaf { pane_id } if pane_id == id)) {
                return LayoutNode::Split { dir, sizes: sizes.clone(), children: children.clone() };
            }
            LayoutNode::Split { dir: *d, sizes: sizes.clone(), children: children.iter().map(|c| force_split_dir(c, id, dir)).collect() }
        }
    }
}

/// What a toast is about: picks its icon, colour and how long it stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToastKind {
    Success,
    Error,
    Info,
    Warning,
    /// Work in flight ("Pushing…"); replaced in place through its key when it's done.
    Progress,
    /// An agent or task event (a task finished, the orchestrator said something).
    Agent,
}

/// A chip under an agent toast's text, as on Home's task cards.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ToastChip {
    Workspace(SharedString),
    Machine(SharedString),
}

#[derive(Clone)]
pub(super) struct Toast {
    /// Unique per toast; clicks and expiry find it by this.
    pub id: u64,
    /// Set for toasts that later updates replace (`toast_update`, `toast_progress`).
    pub key: Option<SharedString>,
    pub kind: ToastKind,
    /// Markdown, one line.
    pub title: SharedString,
    /// Markdown; for errors the raw error text, shown in a copyable mono block.
    pub detail: Option<SharedString>,
    pub chips: Vec<ToastChip>,
    pub actions: Vec<(SharedString, Command)>,
    /// What a click on the card itself runs: opens what the toast is about.
    pub open: Option<Command>,
    /// Time left before it goes; `None` stays until dismissed.
    pub left: Option<Duration>,
    pub life: Option<Duration>,
}

impl Toast {
    pub(super) fn new(kind: ToastKind, title: impl Into<SharedString>) -> Self {
        Self { id: 0, key: None, kind, title: title.into(), detail: None, chips: Vec::new(), actions: Vec::new(), open: None, left: None, life: None }
    }

    /// A toast from the free text the old `toast(text)` calls pass: kind guessed from the wording,
    /// first line the title, the rest the detail (and for errors, what follows the first ": ").
    pub(super) fn from_text(text: &str) -> Self {
        let kind = infer_toast_kind(text);
        let (title, detail) = split_toast_text(text, kind);
        Self { detail: detail.map(Into::into), ..Self::new(kind, title) }
    }

    pub(super) fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let d: SharedString = detail.into();
        self.detail = (!d.trim().is_empty()).then_some(d);
        self
    }

    pub(super) fn action(mut self, label: impl Into<SharedString>, command: Command) -> Self {
        self.actions.push((label.into(), command));
        self
    }

    pub(super) fn opens(mut self, command: Command) -> Self {
        self.open = Some(command);
        self
    }

    pub(super) fn chip(mut self, chip: ToastChip) -> Self {
        self.chips.push(chip);
        self
    }

    /// Goes after 2 seconds.
    pub(super) fn brief(mut self) -> Self {
        self.life = Some(Duration::from_secs(2));
        self
    }

    pub(super) fn keyed(mut self, key: impl Into<SharedString>) -> Self {
        self.key = Some(key.into());
        self
    }
}

/// Errors and toasts with a button stay until dismissed; everything else goes after 4 seconds.
/// Keyed progress toasts are the exception: they stay until replaced (see `Toasts::push`).
pub(super) fn toast_lifetime(kind: ToastKind, has_actions: bool) -> Option<Duration> {
    match kind {
        ToastKind::Error => None,
        _ if has_actions => None,
        _ => Some(Duration::from_secs(4)),
    }
}

pub(super) fn infer_toast_kind(text: &str) -> ToastKind {
    let first = text.lines().next().unwrap_or("").trim();
    let lower = first.to_lowercase();
    let starts = |ps: &[&str]| ps.iter().any(|p| lower.starts_with(p));
    let has = |ps: &[&str]| ps.iter().any(|p| lower.contains(p));
    if starts(&["couldn't", "couldn’t", "could not", "can't", "can’t", "cannot", "unable", "error", "failed"])
        || has(&[" failed", "not possible", "error:", " can't run", " can’t run", "couldn't "])
    {
        return ToastKind::Error;
    }
    if first.ends_with('…') || first.ends_with("...") {
        return ToastKind::Progress;
    }
    if has(&["limit left", "% of the", "warning", "anymore", "no longer", "not paired"]) {
        return ToastKind::Warning;
    }
    const DONE: &[&str] = &[
        "merged", "discarded", "copied", "pushed", "unpaired", "paired", "saved", "installed", "reloaded", "removed", "created",
        "deleted", "renamed", "sent", "restored", "updated", "imported", "exported", "enabled", "disabled", "added", "applied", "finished",
    ];
    let words: Vec<String> = lower.split_whitespace().take(3).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).collect();
    if words.iter().any(|w| DONE.contains(&w.as_str())) || lower.contains("up to date") {
        return ToastKind::Success;
    }
    ToastKind::Info
}

pub(super) fn split_toast_text(text: &str, kind: ToastKind) -> (String, Option<String>) {
    let text = text.trim();
    let (first, rest) = match text.split_once('\n') {
        Some((a, b)) => (a.trim(), Some(b.trim()).filter(|b| !b.is_empty())),
        None => (text, None),
    };
    if kind == ToastKind::Error && rest.is_none()
        && let Some((head, tail)) = first.split_once(": ")
        && !head.is_empty()
        && !tail.trim().is_empty()
    {
        return (head.to_string(), Some(tail.trim().to_string()));
    }
    (first.to_string(), rest.map(str::to_string))
}

/// The toasts on screen and the deck's state.
#[derive(Default)]
pub(super) struct Toasts {
    pub items: Vec<Toast>,
    next_id: u64,
    /// The pointer is over the deck: it fans out and timers stop.
    pub hovered: bool,
    /// Fanned out by a click on the "+N more" pill.
    pub pinned: bool,
    ticking: bool,
}

impl Toasts {
    pub(super) fn spread(&self) -> bool {
        self.hovered || self.pinned
    }

    /// Adds `toast`, or replaces the one with the same key (or the same title and detail),
    /// restarting its timer. Returns its id.
    pub(super) fn push(&mut self, mut toast: Toast) -> u64 {
        // A keyed progress toast waits for its update, however long the work takes. Without a key
        // nothing can replace it, so it goes like any other. A preset `life` is kept.
        let waits = toast.kind == ToastKind::Progress && toast.key.is_some();
        toast.life = toast.life.or_else(|| toast_lifetime(toast.kind, !toast.actions.is_empty()).filter(|_| !waits));
        toast.left = toast.life;
        let same = |t: &Toast| match (&t.key, &toast.key) {
            (Some(a), Some(b)) => a == b,
            (None, None) => t.title == toast.title && t.detail == toast.detail,
            _ => false,
        };
        if let Some(i) = self.items.iter().position(same) {
            toast.id = self.items[i].id;
            self.items.remove(i);
        } else {
            self.next_id += 1;
            toast.id = self.next_id;
        }
        let id = toast.id;
        self.items.push(toast);
        id
    }

    pub(super) fn dismiss(&mut self, id: u64) {
        self.items.retain(|t| t.id != id);
        // The deck isn't drawn when empty, so it never reports the pointer leaving.
        if self.items.is_empty() {
            self.hovered = false;
        }
        if self.items.len() <= 3 {
            self.pinned = false;
        }
    }

    /// Counts timers down by `dt` unless the deck is spread; drops the ones that ran out.
    /// Returns whether any toast still has a timer.
    pub(super) fn tick(&mut self, dt: Duration) -> bool {
        if !self.spread() {
            for t in &mut self.items {
                if let Some(left) = &mut t.left {
                    *left = left.saturating_sub(dt);
                }
            }
            self.items.retain(|t| t.left.is_none_or(|l| !l.is_zero()));
        }
        if self.items.len() <= 3 {
            self.pinned = false;
        }
        self.items.iter().any(|t| t.left.is_some())
    }
}

/// Longest line typed into an agent as it is.
const MAX_TYPED: usize = 80;

/// `text` as it goes into a terminal. Several lines go as a paste, so that they don't submit one
/// by one; so does a long line for an agent: Claude Code takes such a burst for a paste anyway,
/// and the Enter after it as part of that, leaving the message unsent.
pub(super) fn typed(text: &str, shell: bool) -> String {
    if text.contains('\n') || (!shell && text.chars().count() > MAX_TYPED) {
        format!("\x1b[200~{}\x1b[201~", text.replace("\r\n", "\r").replace('\n', "\r"))
    } else {
        text.to_string()
    }
}

impl Root {
    pub(super) fn update_state(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut AppState)) {
        self.state.update(cx, |s, cx| {
            f(s);
            cx.notify();
        });
    }

    /// Applies a layout change to what's on screen: the active workspace or the overview.
    fn update_layout(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Option<LayoutNode>, &mut Option<String>, &mut usize)) {
        self.update_state(cx, |s| {
            if s.view() == View::Overview {
                let o = &mut s.overview;
                f(&mut o.layout, &mut o.zoomed_pane_id, &mut o.preset_index);
            } else if let Some(w) = s.active_mut() {
                f(&mut w.layout, &mut w.zoomed_pane_id, &mut w.preset_index);
            }
        });
    }

    /// "Focused" and positions refer to what's on screen; ids work in any workspace.
    pub(super) fn resolve_pane(&self, target: &PaneRef, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        let view = s.view();
        let ids: Vec<String> = if view == View::Archive {
            // Only the pane open full size; the list shows none.
            self.thread_ui.archive_open.iter().filter(|id| s.pane(id).is_some_and(|p| p.archived)).cloned().collect()
        } else if view == View::Overview {
            s.shown_layout(false).as_ref().map(leaves).unwrap_or_default()
        } else {
            // Settled threads' panes don't show on the project tab.
            let hidden = &self.thread_ui.project_hidden;
            s.active().map(|w| w.ordered_panes().into_iter().filter(|p| !p.archived && !hidden.contains(&p.id)).map(|p| p.id.clone()).collect()).unwrap_or_default()
        };
        match target {
            PaneRef::Focused => s.focused_pane_id.clone().filter(|id| ids.contains(id)),
            PaneRef::Id(id) => (s.pane(id).is_some() || (view == View::Overview && super::thread_overview::is_thread_tile(id) && ids.contains(id))).then(|| id.clone()),
            PaneRef::Index(n) => ids.get(n.wrapping_sub(1)).cloned(),
        }
    }

    pub(super) fn type_into(&self, id: &str, text: &str, submit: bool, cx: &mut Context<Self>) {
        let Some(session) = SESSIONS.get(id) else { return };
        let shell = self.state.read(cx).pane(id).is_some_and(|p| p.provider == "shell");
        session.send(&typed(text, shell));
        if submit {
            session.send("\r");
            status::set_task(&self.state, id, text, cx);
        }
    }

    fn pane_in_direction(&self, from: &str, dir: Direction, cx: &App) -> Option<String> {
        // Navigate the panes as they show (reflowed while the side panel is open).
        let (_, tree, _) = self.tile_layout(cx)?;
        let mut rects = Vec::new();
        place(&tree, self.tile_bounds, &mut Vec::new(), &mut rects, &mut Vec::new());
        let origin = rects.iter().find(|r| r.id == from)?.bounds;
        let (cx0, cy0) = (origin.center().x, origin.center().y);
        let score = |r: &Rect| {
            let b = r.bounds;
            let ok = match dir {
                Direction::Left => b.right() <= origin.left() + px(1.0),
                Direction::Right => b.left() >= origin.right() - px(1.0),
                Direction::Up => b.bottom() <= origin.top() + px(1.0),
                Direction::Down => b.top() >= origin.bottom() - px(1.0),
            };
            if !ok || r.id == from {
                return None;
            }
            let dx = (b.center().x - cx0).abs() / px(1.0);
            let dy = (b.center().y - cy0).abs() / px(1.0);
            Some(if matches!(dir, Direction::Left | Direction::Right) { dx + 2.0 * dy } else { dy + 2.0 * dx })
        };
        rects
            .iter()
            .filter_map(|r| score(r).map(|v| (v, r.id.clone())))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)
    }

    pub(super) fn toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.push_toast(Toast::from_text(&text.into()), cx);
    }

    pub(super) fn toast_action(&mut self, text: impl Into<SharedString>, label: &'static str, action: Command, cx: &mut Context<Self>) {
        self.push_toast(Toast::from_text(&text.into()).action(label, action), cx);
    }

    pub(super) fn toast_with_label(&mut self, text: impl Into<SharedString>, label: String, action: Command, cx: &mut Context<Self>) {
        self.push_toast(Toast::from_text(&text.into()).action(label, action), cx);
    }

    pub(super) fn toast_ok(&mut self, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.push_toast(Toast::new(ToastKind::Success, title), cx);
    }

    /// An error: `title` says what failed, `err` (shown raw, copyable) why. Stays until dismissed.
    pub(super) fn toast_err(&mut self, title: impl Into<SharedString>, err: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.push_toast(Toast::new(ToastKind::Error, title).detail(err.to_string()), cx);
    }

    /// Work in flight under `key`; a later `toast_update` with the same key replaces it.
    pub(super) fn toast_progress(&mut self, key: impl Into<SharedString>, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.push_toast(Toast::new(ToastKind::Progress, title).keyed(key), cx);
    }

    /// Replaces the toast under `key` (or shows a new one), e.g. "Pushing…" → "Pushed".
    pub(super) fn toast_update(&mut self, key: impl Into<SharedString>, kind: ToastKind, title: impl Into<SharedString>, detail: Option<String>, cx: &mut Context<Self>) {
        let mut toast = Toast::new(kind, title).keyed(key);
        if let Some(d) = detail {
            toast = toast.detail(d);
        }
        self.push_toast(toast, cx);
    }

    /// Ends the progress toast under `key` with a short "done".
    pub(super) fn toast_done(&mut self, key: impl Into<SharedString>, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.push_toast(Toast::new(ToastKind::Success, title).keyed(key).brief(), cx);
    }

    pub(super) fn push_toast(&mut self, toast: Toast, cx: &mut Context<Self>) -> u64 {
        if self.main_window_hidden() && !matches!(toast.kind, ToastKind::Progress) {
            let title = toast.title.to_string();
            self.desktop_notice(&title, cx);
        }
        let id = self.toasts.push(toast);
        self.tick_toasts(cx);
        cx.notify();
        id
    }

    pub(super) fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.dismiss(id);
        cx.notify();
    }

    /// One timer drives every toast's countdown (and its bar) while any has one.
    fn tick_toasts(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.toasts.ticking, true) {
            return;
        }
        const STEP: Duration = Duration::from_millis(100);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(STEP).await;
            let more = this.update(cx, |this, cx| {
                let more = this.toasts.tick(STEP);
                if !more {
                    this.toasts.ticking = false;
                }
                cx.notify();
                more
            });
            if !more.unwrap_or(false) {
                break;
            }
        })
        .detach();
    }

    /// Development aid (`WINFER_NATIVE_LAYER=toasts`): one of each kind of toast.
    #[cfg(debug_assertions)]
    pub(super) fn toast_demo(&mut self, cx: &mut Context<Self>) {
        self.toast("Plugins reloaded", cx);
        self.toast("studio-mac: 12% of the 5-hour limit left\nResets at 18:40", cx);
        self.toast_action("Merged winfer/winfer-4 into main", "Undo", Command::Palette(None), cx);
        self.toast_err("Push failed", "fatal: unable to access 'https://github.com/winfer/winfer.git/': Could not resolve host: github.com", cx);
        self.push_toast(
            Toast::new(ToastKind::Agent, "Task 7 finished")
                .detail("**Ready for review**: refactored `render_toasts` and added [tests](https://winfer.dev).")
                .chip(ToastChip::Workspace("winfer".into()))
                .chip(ToastChip::Machine("studio-mac".into()))
                .action("Review", Command::Palette(None)),
            cx,
        );
        self.toast_progress("demo-push", "Pushing `winfer/winfer-11`…", cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |this, cx| this.toast_update("demo-push", ToastKind::Success, "Pushed `winfer/winfer-11` to origin", Some("Opened PR [#412](https://winfer.dev)".into()), cx));
        })
        .detach();
    }

    fn worktree_of(&mut self, target: &PaneRef, cx: &mut Context<Self>) -> Option<Pane> {
        let id = self.resolve_pane(target, cx)?;
        let pane = self.state.read(cx).pane(&id).cloned()?;
        if pane.worktree.is_none() {
            self.toast("This pane isn't running in its own worktree.", cx);
            return None;
        }
        Some(pane)
    }

    /// Asks, in a native dialog; runs `then` if confirmed.
    pub(super) fn confirm(&self, title: &str, detail: String, ok: &'static str, window: &mut Window, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        let answer = window.prompt(PromptLevel::Warning, title, Some(&detail), &[PromptButton::Ok(ok.into()), PromptButton::Cancel("Cancel".into())], cx);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| then(this, cx));
            }
        })
        .detach();
    }

    pub(super) fn close_all_of(&mut self, ws: &str, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.state.read(cx).workspaces.iter().find(|w| w.id == ws).map(|w| w.panes.iter().map(|p| p.id.clone()).collect()).unwrap_or_default();
        for id in ids {
            terminal::close(&id);
            self.terminals.remove(&id);
            self.forget_code(&id);
            self.code_choice.remove(&id);
        }
    }

    fn merge_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let info = pane.worktree.clone().unwrap();
        let (branch, base) = (info.branch.clone(), info.base.clone());
        let commit_message = self.merge_commit_message(&pane, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (dirty, stats) = landing::probe(info).await;
            let (question, button) = if dirty {
                (format!("The agent left uncommitted changes in {branch}. Commit them and merge into {base}?"), "Commit and merge")
            } else {
                (format!("Merge {branch} into {base}?"), "Merge")
            };
            let Ok(answer) = cx.update(|window, cx| window.prompt(PromptLevel::Info, "Merge worktree", Some(&question), &[PromptButton::Ok(button.into()), PromptButton::Cancel("Cancel".into())], cx)) else { return };
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |this, cx| this.run_merge(pane, dirty.then_some(commit_message), stats, cx).detach());
        })
        .detach();
    }

    /// Closes a pane from a button or click: a local pane in its own worktree asks what to do with it.
    pub(super) fn close_pane_interactive(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.state.read(cx).pane(id).filter(|p| p.worktree.is_some() && p.remote.is_none()).cloned() {
            Some(pane) => self.close_pane_asking_worktree(pane, window, cx),
            None => self.execute(Command::Close(PaneRef::Id(id.to_string())), window, cx),
        }
    }

    /// Closes a pane that runs in its own worktree after asking whether the worktree goes too.
    pub(super) fn close_pane_asking_worktree(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = pane.worktree.clone() else { return self.close_pane(&pane.id, cx) };
        let detail = format!("Close this pane. Remove its worktree {} and the branch {} too? Unmerged work in a removed worktree is lost.", info.path, info.branch);
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close pane",
            Some(&detail),
            &[PromptButton::Ok("Close, keep worktree".into()), PromptButton::Other("Close and remove worktree".into()), PromptButton::Cancel("Cancel".into())],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let choice = answer.await.ok().filter(|i| *i < 2);
            let _ = this.update(cx, |this, cx| match choice {
                Some(1) => this.run_discard(pane, cx).detach(),
                Some(_) => this.close_pane(&pane.id, cx),
                None => {}
            });
        })
        .detach();
    }

    fn discard_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let info = pane.worktree.clone().unwrap();
        let detail = format!("Close this pane, delete {} and the branch {}? Unmerged work is lost.", info.path, info.branch);
        self.confirm("Discard worktree", detail, "Discard", window, cx, move |this, cx| this.run_discard(pane, cx).detach());
    }

    pub(super) fn execute(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        use Command as C;
        crate::telemetry::command_used(&cmd);
        match cmd {
            C::Spawn { provider, count, prompt, worktree, model } => {
                let provider = provider.unwrap_or_else(|| self.state.read(cx).default_provider_id());
                // Thread-first: chats start as threads, shells and terminal agents as panes (`thread_first.rs`).
                for _ in 0..count.max(1) {
                    self.open_session(&provider, AddPane { prompt: prompt.clone(), worktree, model: model.clone(), ..Default::default() }, None, window, cx);
                }
            }
            C::OpenThread(Some(task)) => self.open_thread(&task, None, cx),
            C::OpenThread(None) => self.open_home_chat(window, cx),
            C::OpenRemotePane { peer, pane } => self.open_remote_pane(&peer, &pane, window, cx),
            C::SetModel { target, model } => {
                let Some(id) = self.resolve_pane(&target, cx) else { return };
                if let Err(e) = self.set_pane_model(&id, model.as_deref(), false, cx) {
                    self.toast_err("Couldn't switch the model", e, cx);
                }
            }
            C::Split { dir } => {
                // A new session beside the focused tile: from a thread, a new thread next to it.
                let provider = self.state.read(cx).default_provider_id();
                let beside = self.focused_tile(cx).map(|tile| super::thread_first::Beside { tile, dir });
                let ws = self.focused_tile_workspace(cx);
                self.open_session(&provider, AddPane { workspace_id: ws, ..Default::default() }, beside, window, cx);
            }
            C::Close(target) => {
                // The shortcut and menus close the focused thread and ask about its worktree;
                // closing a given pane (the phone, a sub-agent's header) stays immediate.
                let asks = matches!(target, PaneRef::Focused);
                // The thread open in Home closes as a thread.
                if asks && self.state.read(cx).view() == View::Home {
                    if let Some(task) = self.home.thread.as_deref().and_then(|t| self.task(t)).filter(|t| t.stage.open() && t.mode != crate::ui::root::home::TaskMode::Remote).cloned() {
                        self.confirm_close_thread(&task.id, &task.title(), 0, window, cx);
                        return;
                    }
                }
                if let Some(id) = self.resolve_pane(&target, cx) {
                    if let Some(task_id) = super::thread_overview::parse_thread_tile_id(&id).map(str::to_string) {
                        self.request_close_thread_tile(&task_id, window, cx);
                        return;
                    }
                    // A pane that is a thread's agent closes the thread (asking about its worktree).
                    let task = if asks { self.home.tasks.iter().find(|t| t.stage.open() && t.mode != crate::ui::root::home::TaskMode::Remote && t.panes.contains(&id)).cloned() } else { None };
                    if let Some(task) = task {
                        let sub_count = {
                            let s = self.state.read(cx);
                            task.panes.iter().filter(|p| **p != id && s.pane(p).is_some_and(|p| !p.archived)).count()
                        };
                        self.confirm_close_thread(&task.id, &task.title(), sub_count, window, cx);
                        return;
                    }
                    // A plain pane in its own worktree asks what to do with it.
                    match self.state.read(cx).pane(&id).filter(|p| asks && p.worktree.is_some() && p.remote.is_none()).cloned() {
                        Some(pane) => self.close_pane_asking_worktree(pane, window, cx),
                        None => self.close_pane(&id, cx),
                    }
                }
            }
            C::Focus(target) => {
                let Some(id) = self.resolve_pane(&target, cx) else { return };
                if super::thread_overview::is_thread_tile(&id) {
                    // A thread's tile is the Overview's.
                    self.update_state(cx, |s| {
                        if s.view() != View::Overview {
                            s.set_view(View::Overview);
                        }
                        s.focus_pane(&id);
                    });
                    self.focused_view = None;
                    return;
                }
                let Some(pane) = self.state.read(cx).pane(&id).cloned() else { return };
                if pane.archived {
                    self.open_archived(&pane, cx);
                    return;
                }
                if pane.headless {
                    if self.show_in_home(&pane.id, cx) {
                        self.update_state(cx, |s| {
                            if let Some(p) = s.pane_mut(&pane.id) {
                                p.unseen = false;
                            }
                        });
                        self.focused_view = None;
                        return;
                    }
                    // Unowned headless pane: pop it back out so it is never unreachable.
                    self.update_state(cx, |s| {
                        s.pop_out(&pane.id);
                    });
                }
                self.update_state(cx, |s| {
                    let is_no_project = pane.workspace_id == crate::model::NO_PROJECT_WORKSPACE_ID;
                    if !is_no_project && pane.workspace_id != s.active_workspace_id {
                        s.set_active_workspace(&pane.workspace_id);
                    }
                    if is_no_project {
                        s.set_view(View::Overview);
                    } else if matches!(s.view(), View::Archive | View::Start | View::Branches | View::Transcripts) {
                        // The start page has no tiles: the pane shows among its project's.
                        s.set_view(View::Workspace);
                    }
                    s.focus_pane(&pane.id);
                });
                self.focused_view = None;
            }
            C::FocusDir(dir) => {
                if let Some(to) = self.resolve_pane(&PaneRef::Focused, cx).and_then(|from| self.pane_in_direction(&from, dir, cx)) {
                    self.update_state(cx, |s| s.focus_pane(&to));
                    self.focused_view = None;
                }
            }
            C::SwapDir(dir) => {
                let Some(from) = self.resolve_pane(&PaneRef::Focused, cx) else { return };
                if let Some(to) = self.pane_in_direction(&from, dir, cx) {
                    self.update_layout(cx, |layout, _, _| *layout = layout.as_ref().map(|l| swap_leaves(l, &from, &to)));
                }
            }
            C::Resize { target, axis, delta } => {
                if let Some(id) = self.resolve_pane(&target, cx) {
                    self.update_layout(cx, |layout, _, _| *layout = layout.as_ref().map(|l| resize_pane(l, &id, axis, delta)));
                }
            }
            C::Zoom(target) => {
                let Some(id) = self.resolve_pane(&target, cx) else { return };
                if super::thread_overview::is_thread_tile(&id) {
                    self.update_state(cx, |s| s.focus_pane(&id));
                    self.focused_view = None;
                    self.update_layout(cx, |_, zoomed, _| *zoomed = if zoomed.as_ref() == Some(&id) { None } else { Some(id.clone()) });
                    return;
                }
                let Some(pane) = self.state.read(cx).pane(&id).cloned().filter(|p| !p.archived) else { return };
                if pane.headless {
                    if self.show_in_home(&id, cx) {
                        self.update_state(cx, |s| {
                            if let Some(p) = s.pane_mut(&id) {
                                p.unseen = false;
                            }
                        });
                        self.focused_view = None;
                        return;
                    }
                    self.update_state(cx, |s| {
                        s.pop_out(&id);
                    });
                }
                self.update_state(cx, |s| s.focus_pane(&id));
                self.focused_view = None;
                self.update_layout(cx, |_, zoomed, _| *zoomed = if zoomed.as_ref() == Some(&id) { None } else { Some(id.clone()) });
            }
            C::Archive { target, restore } => {
                let Some(pane) = self.resolve_pane(&target, cx).and_then(|id| self.state.read(cx).pane(&id).cloned()) else { return };
                if let Some(remote) = pane.remote {
                    self.remote_archive(&remote.peer, &remote.pane, restore, cx);
                    return;
                }
                if pane.archived != restore {
                    return;
                }
                let name = self.state.read(cx).provider_name(&pane.provider);
                self.update_state(cx, |s| {
                    if restore {
                        s.unarchive_pane(&pane.id);
                        s.log_activity(&pane.workspace_id, format!("Restored {name} from the archive"), Some(pane.provider.clone()));
                    } else {
                        s.archive_pane(&pane.id);
                        s.log_activity(&pane.workspace_id, format!("Archived {name}"), Some(pane.provider.clone()));
                    }
                });
                if restore {
                    self.execute(C::Focus(PaneRef::Id(pane.id)), window, cx);
                }
            }
            C::ToggleArchiveFocused => {
                // The Archived list shows no pane to act on.
                if self.state.read(cx).view() == View::Archive && self.thread_ui.archive_open.is_none() {
                    return;
                }
                let s = self.state.read(cx);
                let Some(restore) = s.focused_pane_id.as_deref().and_then(|id| s.pane(id)).map(|p| {
                    p.remote.as_ref().and_then(|r| self.remote_pane_archived(r)).unwrap_or(p.archived)
                }) else { return };
                self.execute(C::Archive { target: PaneRef::Focused, restore }, window, cx);
            }
            C::InterruptAll => {
                let panes: Vec<String> = self.state.read(cx).active().map(|w| w.panes.iter().filter(|p| !p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default();
                for id in &panes {
                    let _ = self.interrupt_pane(id, cx);
                }
                self.update_state(cx, |s| {
                    let ws = s.active_workspace_id.clone();
                    s.log_activity(&ws, format!("Stopped all {} sessions", panes.len()), None);
                });
            }
            C::CloseAll => {
                let ids: Vec<String> = self.state.read(cx).active().map(|w| w.panes.iter().filter(|p| !p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default();
                for id in &ids {
                    self.close_pane(id, cx);
                }
            }
            C::Interrupt(target) => {
                if let Some(id) = self.resolve_pane(&target, cx) {
                    if let Some(task_id) = self.focused_thread_tile(&id, cx) {
                        self.interrupt_overview_thread_tile(&task_id, cx);
                    } else {
                        let _ = self.interrupt_pane(&id, cx);
                    }
                }
            }
            C::Approve(target) => {
                if let Some(id) = self.resolve_pane(&target, cx) {
                    let _ = self.approve_pane(&id, false, cx);
                }
            }
            C::Broadcast { text, submit, pane_ids } => {
                let targets = pane_ids.unwrap_or_else(|| self.broadcast_targets(cx));
                for id in targets {
                    let _ = self.send_text(&id, &text, submit, cx);
                }
            }
            C::Search => {
                let id = self.resolve_pane(&PaneRef::Focused, cx);
                self.update_state(cx, |s| s.search_pane_id = if s.search_pane_id == id { None } else { id });
            }
            C::SendText { target, text, submit } => {
                if let Some(id) = self.resolve_pane(&target, cx) {
                    let _ = self.send_text(&id, &text, submit, cx);
                }
            }
            C::ShowChanges(target) => {
                if let Some(id) = self.resolve_pane(&target, cx).filter(|id| self.pane_has_diff(id, cx)) {
                    self.update_state(cx, |s| {
                        s.diff_pane_id = Some(id);
                        s.palette_query = None;
                        s.cheat_sheet_open = false;
                    });
                }
            }
            C::MergeWorktree(target) => {
                if let Some(pane) = self.worktree_of(&target, cx) {
                    self.merge_pane(pane, window, cx);
                }
            }
            C::DiscardWorktree(target) => {
                if let Some(pane) = self.worktree_of(&target, cx) {
                    self.discard_pane(pane, window, cx);
                }
            }
            C::MergeNow { target, commit } => {
                if let Some(pane) = self.worktree_of(&target, cx) {
                    self.merge_confirmed(pane, commit, cx).detach();
                }
            }
            C::DiscardNow(target) => {
                if let Some(pane) = self.worktree_of(&target, cx) {
                    self.run_discard(pane, cx).detach();
                }
            }
            C::EditorOpen { target, editor } => {
                let path = match target.and_then(|t| self.resolve_pane(&t, cx)).and_then(|id| self.state.read(cx).pane(&id).cloned()) {
                    Some(p) => p.worktree.map_or(p.cwd, |t| t.path),
                    None => self.state.read(cx).active().map_or_else(|| "~".to_string(), |w| w.root_dir.clone()),
                };
                let editor = editor.or_else(|| self.state.read(cx).editor.clone());
                self.open_in_editor(path, editor, cx);
            }
            C::NextAttention => {
                self.next_attention(cx);
            }
            C::LayoutEqualize => self.update_layout(cx, |layout, _, _| *layout = layout.as_ref().map(equalize)),
            C::LayoutPreset(preset) => self.update_layout(cx, |layout, zoomed, index| {
                *index = match preset {
                    Some(p) => PRESETS.iter().position(|x| *x == p).unwrap_or(0),
                    None => (*index + 1) % PRESETS.len(),
                };
                *zoomed = None;
                if let Some(ids) = layout.as_ref().map(leaves) {
                    *layout = build_preset(PRESETS[*index], &ids);
                }
            }),
            C::WorkspaceSwitchIndex(n) => {
                let id = self.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).nth(n.wrapping_sub(1)).map(|w| w.id.clone());
                if let Some(id) = id {
                    self.execute(C::WorkspaceSwitch(id), window, cx);
                }
            }
            C::WorkspaceSwitch(id) => {
                self.update_state(cx, |s| {
                    s.set_active_workspace(&id);
                    s.set_view(View::Workspace);
                });
                self.focused_view = None;
            }
            C::WorkspaceCreate => {
                let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = paths.await {
                        if let Some(dir) = paths.first() {
                            let path = dir.display().to_string();
                            // A folder that's already a workspace is shown, not added again.
                            let _ = this.update(cx, |this, cx| this.update_state(cx, |s| {
                                let (id, _) = super::new_thread::find_or_create_workspace_for_folder(s, &path);
                                s.set_active_workspace(&id);
                            }));
                        }
                    }
                })
                .detach();
            }
            C::NewThread { workspace_id } => self.open_new_thread(workspace_id, window, cx),
            C::WorkspaceRemove(id) => {
                let s = self.state.read(cx);
                let Some(ws) = s.workspaces.iter().find(|w| w.id == id) else { return };
                let panes = match ws.panes.len() {
                    0 => String::new(),
                    1 => " Its 1 pane will be closed.".to_string(),
                    n => format!(" Its {n} panes will be closed."),
                };
                let detail = format!("Remove workspace “{}” from winfer?{panes} Files and worktrees stay on disk.", ws.name);
                self.confirm("Remove workspace", detail, "Remove", window, cx, move |this, cx| {
                    this.close_all_of(&id, cx);
                    this.close_side_terminal(&id, cx);
                    this.update_state(cx, |s| s.remove_workspace(&id));
                    this.focused_view = None;
                });
            }
            C::ToggleWorktrees => self.update_state(cx, |s| {
                if let Some(w) = s.active_mut() {
                    w.use_worktrees = !w.use_worktrees;
                }
            }),
            C::SetWorktrees(on) => self.update_state(cx, |s| {
                if let Some(w) = s.active_mut() {
                    w.use_worktrees = on;
                }
            }),
            C::BrowserOpen { url, mode } => {
                self.reveal_browser(cx);
                self.browser.update(cx, |b, cx| b.open_url(url, mode, None, cx)).detach();
            }
            C::BrowserNewTab => self.browser.update(cx, |b, cx| b.new_tab(cx)),
            C::BrowserCloseTab => self.browser.update(cx, |b, _| b.close_current()),
            C::BrowserHistory(delta) => self.browser.update(cx, |b, cx| b.go(delta, cx)),
            C::BrowserPick => {
                self.reveal_browser(cx);
                self.browser.update(cx, |b, cx| b.toggle_pick(cx));
            }
            C::LiveVoice => self.toggle_voice(window, cx),
            C::Transcribe => self.toggle_transcribing(window, cx),
            C::CheckUpdates => self.check_updates(false, cx),
            C::InstallWinferOs => self.ask_install_os(window, cx),
            C::NewServer(p) => self.new_server_from_anywhere(p, window, cx),
            C::DownloadUpdate => self.download_update(cx),
            C::ShowUpdates => self.open_updates(cx),
            C::BrowserUndock => self.toggle_browser_window(window, cx),
            C::BrowserFocusUrl => {
                if let Some(handle) = self.browser_window() {
                    // In its own window: bring that forward and focus the address bar there.
                    let browser = self.browser.clone();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            window.activate_window();
                            browser.update(cx, |b, cx| b.focus_address(window, cx));
                        });
                    });
                } else {
                    self.reveal_browser(cx);
                    self.browser.update(cx, |b, cx| b.focus_address(window, cx));
                }
            }
            C::WorkspaceTab => self.workspace_tab(cx),
            C::WorkspaceTabMenu => {
                let width = window.viewport_size().width;
                self.open_workspace_tab_menu(point(width / 2.0 - px(60.0), px(40.0)), cx);
            }
            C::FilterThreads => {
                if crate::model::ThreadGrouping::read(self.state.read(cx)) != crate::model::ThreadGrouping::Lifecycle {
                    self.toast("The project filter belongs to the Lifecycle view of the sidebar", cx);
                } else {
                    if !self.state.read(cx).sidebar_open {
                        self.update_state(cx, |s| s.sidebar_open = true);
                    }
                    self.open_thread_filter(point(px(150.0), px(140.0)), cx);
                }
            }
            C::ToggleSidebar => self.update_state(cx, |s| s.sidebar_open = !s.sidebar_open),
            C::ToggleBrowser => self.update_state(cx, |s| s.browser_open = !s.browser_open),
            C::ToggleAgentBar => {
                self.orchestration.bar_shown = !self.orchestration.bar_shown;
                cx.notify();
            }
            C::SetSidebar(show) => self.update_state(cx, |s| s.sidebar_open = show),
            C::SetThreadDensity(density) => self.update_state(cx, |s| density.write(s)),
            C::SetBrowser(show) => self.update_state(cx, |s| s.browser_open = show),
            // A module in its own window: that window comes forward (the side panel stays as it is).
            C::SidePanel { panel, .. } if self.panel_windows.contains_key(&panel) => self.raise_panel_window(panel, cx),
            C::SidePanel { panel, show } => self.update_state(cx, |s| {
                if !show && s.browser_open && s.side_panel() == panel {
                    s.browser_open = false;
                } else {
                    s.side_panel = Some(panel);
                    s.browser_open = true;
                }
            }),
            C::Palette(query) => {
                if self.state.read(cx).palette_query.is_some() {
                    self.close_palette(cx);
                } else {
                    self.open_palette(query.unwrap_or_default(), window, cx);
                }
            }
            C::CheatSheet => self.update_state(cx, |s| {
                s.cheat_sheet_open = !s.cheat_sheet_open;
                if s.cheat_sheet_open {
                    s.palette_query = None;
                    s.settings_open = false;
                    s.overlay = Overlay::None;
                }
            }),
            C::Settings(page) => self.update_state(cx, |s| match page {
                Some(page) => {
                    s.settings_open = true;
                    s.settings_page = page;
                }
                None => s.settings_open = !s.settings_open,
            }),
            // Choosing a theme ends following the system and becomes the pick for its mode.
            C::Theme(id) => self.update_state(cx, |s| {
                s.theme_mode = "manual".into();
                s.pick_theme(&id, false);
            }),
            C::Overlay { overlay, provider } => {
                let missing = match overlay {
                    _ => None,
                };
                if let Some(name) = missing {
                    return self.execute(C::Unavailable(name), window, cx);
                }
                let s = self.state.read(cx);
                let without_worktrees = s.active().is_some_and(|w| !w.use_worktrees);
                if overlay == Overlay::NewPane && s.overlay != Overlay::NewPane && without_worktrees {
                    return self.execute(C::Spawn { provider, count: 1, prompt: None, worktree: None, model: None }, window, cx);
                }
                let same = s.overlay == overlay && (overlay != Overlay::NewPane || s.new_pane_provider == provider);
                self.update_state(cx, |s| {
                    if same {
                        s.overlay = Overlay::None;
                        s.new_pane_provider = None;
                    } else {
                        s.overlay = overlay;
                        s.new_pane_provider = provider;
                        s.palette_query = None;
                        s.cheat_sheet_open = false;
                    }
                });
            }
            C::TerminalZoom(delta) => self.update_state(cx, |s| {
                let size = if delta == 0 { crate::model::DEFAULT_TERMINAL_FONT_SIZE } else { s.terminal_font_size + delta as f64 };
                s.set_terminal_font_size(size);
            }),
            C::View(target) => {
                let cur = self.state.read(cx).view();
                // From a group's view the overview shows every thread again.
                let in_group = self.state.read(cx).group_view().is_some();
                let next = match target {
                    ViewTarget::Set(v) => v,
                    ViewTarget::Toggle if cur == View::Overview && !in_group => self.thread_ui.prev_non_overview.clone().unwrap_or(View::Start),
                    ViewTarget::Toggle => View::Overview,
                };
                if next == View::Branches && cur != View::Branches {
                    // Opened: what's there is read again.
                    self.branches_page.mark_stale();
                }
                if next == View::Overview && cur != View::Overview {
                    self.thread_ui.prev_non_overview = Some(cur);
                }
                if next == View::Archive {
                    // The Archived tab shows its list, from a pane open in it too.
                    self.thread_ui.archive_open = None;
                    self.focused_view = None;
                }
                if next == View::Workspace {
                    // From the welcome screen asked for over panes too.
                    self.open_workspace_panes(cx);
                } else {
                    self.update_state(cx, |s| {
                        if next == View::Overview {
                            s.active_group = None;
                        }
                        s.set_view(next);
                    });
                }
            }
            C::RaceResults(race) => self.open_race_results(race, cx),
            C::HandOff { pane, to } => self.continue_in(&pane, &to, cx),
            C::RedeemReset { key, credit } => self.confirm_reset(key, credit, window, cx),
            C::ClaudeLimitReset(key) => self.claude_limit_reset(key, cx),
            C::PluginTool { id, args } => self.run_plugin_tool(&id, args, window, cx),
            C::RecipeLoad(id) => {
                if let Err(e) = self.load_recipe(&id, window, cx) {
                    self.toast(e, cx);
                }
            }
            C::Unavailable(name) => self.toast(format!("{name} isn't in the native build yet."), cx),
        }
        cx.notify();
    }

    /// Focuses the next pane that needs the user (asking first, then unseen results); which one.
    pub(super) fn next_attention(&mut self, cx: &mut Context<Self>) -> Option<Pane> {
        let s = self.state.read(cx);
        let in_home = s.view() == View::Home;
        let mut focused = s.looked_at_pane_id().map(str::to_string);
        // With Home open, the active pane is whichever agent chat Home currently shows (if any).
        if in_home {
            focused = self.home_shown_pane(cx);
        }
        let s = self.state.read(cx);
        let all: Vec<Pane> = s.workspaces.iter().flat_map(|w| w.ordered_panes().into_iter().filter(|p| !p.archived).cloned()).collect();
        let rank = |p: &Pane| if p.status == AgentStatus::NeedsInput { 0 } else if p.unseen { 1 } else { 2 };
        let start = all.iter().position(|p| Some(&p.id) == focused.as_ref()).map_or(-1, |i| i as i64);
        let len = all.len().max(1) as i64;
        let distance = |i: usize| {
            let d = (i as i64 - start).rem_euclid(len);
            if d == 0 { len } else { d }
        };
        let next = all.iter().enumerate().filter(|(_, p)| rank(p) < 2 && Some(&p.id) != focused.as_ref()).min_by_key(|(i, p)| (rank(p), distance(*i))).map(|(_, p)| p.clone());
        let next = next?;
        if next.headless {
            if self.show_in_home(&next.id, cx) {
                self.update_state(cx, |s| {
                    if let Some(p) = s.pane_mut(&next.id) {
                        p.unseen = false;
                    }
                });
                self.focused_view = None;
                return Some(next);
            }
            self.update_state(cx, |s| {
                s.pop_out(&next.id);
            });
        }
        self.update_state(cx, |s| {
            let is_no_project = next.workspace_id == crate::model::NO_PROJECT_WORKSPACE_ID;
            if !is_no_project && next.workspace_id != s.active_workspace_id {
                s.set_active_workspace(&next.workspace_id);
            }
            if is_no_project {
                s.set_view(View::Overview);
            }
            s.focus_pane(&next.id);
        });
        self.focused_view = None;
        self.show_in_home(&next.id, cx);
        Some(next)
    }

    pub(super) fn open_in_editor(&mut self, path: String, editor: Option<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Err(err) = open_editor(path, editor).await {
                let _ = this.update(cx, |this, cx| this.toast(err, cx));
            }
        })
        .detach();
    }

    /// Handles an app shortcut; true if the key press was one.
    pub(super) fn handle_shortcut(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // When the browser panel has keyboard focus, let it keep browser shortcuts (copy/paste,
        // tabs, find, zoom, navigation) instead of running pane/terminal bindings like ⌘T/⌘W/⌘F.
        if self.browser.read(cx).has_focus(window, cx)
            && crate::ui::browser::shortcuts::browser_owns_keystroke(&event.keystroke, crate::ui::browser::shortcuts::MAC)
        {
            return false;
        }
        let Some(chord) = event_chord(&event.keystroke) else { return false };
        let s = self.state.read(cx);
        // ⌘1–9 pick a model while a chat pane's or Overview thread tile's model picker is open.
        if chord.len() == 6 && chord.starts_with("Meta+") && chord.ends_with(|c: char| c.is_ascii_digit()) {
            let active_model = match s.view() {
                View::Home => match self.home.thread.as_deref() {
                    None => self.home_model(crate::voice::CONDUCTOR),
                    Some(tid) => self
                        .home
                        .agent
                        .get(tid)
                        .and_then(|pid| self.code_models.get(pid).cloned())
                        .or_else(|| self.home_model(&crate::voice::task_pane(tid)))
                        .or_else(|| {
                            self.task(tid)
                                .and_then(|t| t.panes.iter().find_map(|p| self.code_models.get(p).cloned()))
                        }),
                },
                _ => s.focused_pane_id.as_deref().and_then(|id| {
                    self.focused_thread_tile(id, cx)
                        .and_then(|tid| self.overview_tile_code_model(&tid, cx))
                        .or_else(|| self.code_models.get(id).cloned())
                }),
            };
            if active_model.is_some_and(|m| m.read(cx).state.sheet == Some(crate::code::state::Sheet::Model)) {
                return false;
            }
        }
        let Some(binding) = BINDINGS.iter().find(|b| chord_for(b, &s.shortcuts).as_deref() == Some(chord.as_str())) else { return false };
        if event.is_held && !binding.repeat {
            return true;
        }
        if let Some(cmd) = (binding.command)(s) {
            self.execute(cmd, window, cx);
        }
        true
    }
}

/// The backend's type for a pane's worktree (its fields are private; same JSON).
pub(super) fn worktree_info(info: &crate::model::WorktreeInfo) -> Result<winfer_backend::worktree::WorktreeInfo, String> {
    serde_json::to_value(info).and_then(serde_json::from_value).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{BINDINGS, Command, Toast, ToastKind, Toasts, canonical, chord_for, event_chord, format_chord, infer_toast_kind, slug, split_toast_text, toast_lifetime, typed};
    use std::time::Duration;

    #[test]
    fn long_lines_go_into_agents_as_a_paste() {
        let long = "a".repeat(200);
        assert_eq!(typed("hi", false), "hi");
        assert_eq!(typed(&long, false), format!("\x1b[200~{long}\x1b[201~"));
        assert_eq!(typed(&long, true), long);
        assert_eq!(typed("a\r\nb", true), "\x1b[200~a\rb\x1b[201~");
    }

    #[test]
    fn toast_kind_is_inferred_from_wording() {
        assert_eq!(infer_toast_kind("Couldn't remove worktree: busy"), ToastKind::Error);
        assert_eq!(infer_toast_kind("Merge not possible: conflict"), ToastKind::Error);
        assert_eq!(infer_toast_kind("Plugin “x” failed: boom"), ToastKind::Error);
        assert_eq!(infer_toast_kind("Merging winfer/winfer-4 into main…"), ToastKind::Progress);
        assert_eq!(infer_toast_kind("Merged winfer/winfer-4 into main"), ToastKind::Success);
        assert_eq!(infer_toast_kind("Pair link copied"), ToastKind::Success);
        assert_eq!(infer_toast_kind("winfer is up to date"), ToastKind::Success);
        assert_eq!(infer_toast_kind("studio: 12% of the 5-hour limit left"), ToastKind::Warning);
        assert_eq!(infer_toast_kind("No release notes to show"), ToastKind::Info);
    }

    #[test]
    fn toast_text_splits_into_title_and_detail() {
        assert_eq!(split_toast_text("Title\nmore\nlines", ToastKind::Info), ("Title".into(), Some("more\nlines".into())));
        assert_eq!(split_toast_text("Couldn't push: no route", ToastKind::Error), ("Couldn't push".into(), Some("no route".into())));
        assert_eq!(split_toast_text("Task 3: done", ToastKind::Info), ("Task 3: done".into(), None));
        assert_eq!(split_toast_text("Plain", ToastKind::Success), ("Plain".into(), None));
    }

    #[test]
    fn errors_and_actions_stay_until_dismissed() {
        assert_eq!(toast_lifetime(ToastKind::Error, false), None);
        assert_eq!(toast_lifetime(ToastKind::Info, true), None);
        assert_eq!(toast_lifetime(ToastKind::Success, false), Some(Duration::from_secs(4)));
        let mut t = Toasts::default();
        let err = t.push(Toast::from_text("Couldn't push: offline"));
        let act = t.push(Toast::from_text("Race finished").action("Results", Command::Palette(None)));
        t.push(Toast::from_text("Copied"));
        t.tick(Duration::from_secs(5));
        assert_eq!(t.items.iter().map(|x| x.id).collect::<Vec<_>>(), vec![err, act]);
        t.dismiss(err);
        assert_eq!(t.items.len(), 1);
    }

    #[test]
    fn spread_deck_pauses_timers() {
        let mut t = Toasts::default();
        t.push(Toast::from_text("Copied"));
        t.hovered = true;
        t.tick(Duration::from_secs(10));
        assert_eq!(t.items.len(), 1);
        t.hovered = false;
        t.tick(Duration::from_secs(4));
        assert!(t.items.is_empty());
    }

    #[test]
    fn progress_waits_for_its_update_then_done_goes_quickly() {
        let mut t = Toasts::default();
        t.push(Toast::new(ToastKind::Progress, "Removing…").keyed("remove"));
        t.tick(Duration::from_secs(600));
        assert_eq!(t.items.len(), 1);
        t.push(Toast::new(ToastKind::Success, "Removed").keyed("remove").brief());
        assert_eq!(t.items.len(), 1);
        t.tick(Duration::from_secs(2));
        assert!(t.items.is_empty());
        // Nothing can replace an unkeyed one, so it doesn't stay.
        t.push(Toast::from_text("Sending…"));
        t.tick(Duration::from_secs(4));
        assert!(t.items.is_empty());
    }

    #[test]
    fn updates_replace_by_key_and_keep_the_id() {
        let mut t = Toasts::default();
        let a = t.push(Toast::new(ToastKind::Progress, "Pushing…").keyed("push"));
        t.push(Toast::from_text("Other"));
        let b = t.push(Toast::new(ToastKind::Success, "Pushed").keyed("push"));
        assert_eq!(a, b);
        assert_eq!(t.items.len(), 2);
        let pushed = t.items.iter().find(|x| x.id == a).unwrap();
        assert_eq!((pushed.kind, pushed.title.as_ref()), (ToastKind::Success, "Pushed"));
        // Same text twice shows once.
        t.push(Toast::from_text("Other"));
        assert_eq!(t.items.len(), 2);
    }
    use gpui_kit::{Keystroke, Modifiers};
    use std::collections::HashMap;

    #[test]
    fn binding_ids_match_the_tauri_app() {
        assert_eq!(slug("New pane (default agent)"), "new-pane-default-agent");
        let focus: Vec<_> = BINDINGS.iter().filter(|b| b.id == "focus-pane").collect();
        assert_eq!(focus.len(), 9);
        assert_eq!(focus[2].digit, Some(3));
    }

    #[test]
    fn chords_are_canonical() {
        let parts: Vec<String> = ["Meta", "T", "Shift"].map(String::from).to_vec();
        assert_eq!(canonical(&parts), "Shift+Meta+T");
        let stroke = Keystroke { modifiers: Modifiers { platform: true, shift: true, ..Default::default() }, key: "t".into(), key_char: None };
        assert_eq!(event_chord(&stroke).as_deref(), Some("Shift+Meta+T"));
    }

    #[test]
    fn every_default_chord_is_unique_and_typeable() {
        let mut seen = std::collections::HashSet::new();
        for b in BINDINGS.iter() {
            let chord = chord_for(b, &HashMap::new()).unwrap();
            let key = chord.rsplit('+').next().filter(|k| !k.is_empty()).unwrap_or("+");
            assert!(!key.is_empty(), "{} has no key", b.title);
            // The chord a keystroke produces must be the chord the binding listens for.
            let (key_name, mods) = (chord.rsplit_once('+').map_or(chord.as_str(), |(_, k)| k), &chord);
            let stroke = Keystroke {
                modifiers: Modifiers { control: mods.contains("Ctrl"), alt: mods.contains("Alt"), shift: mods.contains("Shift"), platform: mods.contains("Meta"), ..Default::default() },
                key: match key_name { "Left" => "left", "Right" => "right", "Up" => "up", "Down" => "down", "Enter" => "enter", k => k }.to_lowercase(),
                key_char: None,
            };
            assert_eq!(event_chord(&stroke).as_deref(), Some(chord.as_str()), "{}", b.title);
            assert!(seen.insert(chord.clone()), "{chord} is bound twice ({})", b.title);
        }
        // Verify New thread (Mod+N) and Overview toggle (Mod+Shift+O) are both bound without clashes.
        assert!(BINDINGS.iter().any(|b| b.id == "new-thread" && b.keys == "Mod+N"));
        assert!(BINDINGS.iter().any(|b| b.id == "new-thread-in-this-project" && b.keys == "Mod+Shift+N"));
        assert!(BINDINGS.iter().any(|b| b.id == "overview-of-all-workspaces" && b.keys == "Mod+Shift+O"));
    }

    #[test]
    fn renamed_shortcuts_keep_their_ids_so_saved_overrides_still_apply() {
        for (title, id) in super::KEPT_IDS {
            let found: Vec<_> = BINDINGS.iter().filter(|b| b.id == *id).collect();
            assert!(!found.is_empty(), "{id} no longer bound");
            assert!(found.iter().all(|b| b.title.starts_with(title)), "{id}: {:?}", found.iter().map(|b| &b.title).collect::<Vec<_>>());
        }
        let ids: Vec<_> = BINDINGS.iter().map(|b| (b.id.as_str(), b.digit)).collect();
        assert_eq!(ids.len(), ids.iter().collect::<std::collections::HashSet<_>>().len(), "ids stay unique");
    }

    #[test]
    fn overrides_apply_and_switch_off() {
        let b = BINDINGS.iter().find(|b| b.id == "focus-pane" && b.digit == Some(2)).unwrap();
        let mut o = HashMap::new();
        o.insert("focus-pane".to_string(), "Ctrl+#".to_string());
        assert_eq!(chord_for(b, &o).as_deref(), Some("Ctrl+2"));
        o.insert("focus-pane".to_string(), String::new());
        assert_eq!(chord_for(b, &o), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_notation() {
        assert_eq!(format_chord("Ctrl+Alt+Shift+Meta+Left"), "⌃⌥⇧⌘←");
    }
}
