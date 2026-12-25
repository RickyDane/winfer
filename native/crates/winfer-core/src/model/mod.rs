//! The app's state (port of `src/stores/workspaces.ts`). The saved JSON matches the Tauri app's
//! snapshot, so `data_export`/`data_import` move a setup between the two.

pub use crate::layout;
pub mod dedupe;
pub mod progress;

use layout::{GRID, LayoutNode, PRESETS, build_preset, insert_dwindle, leaves, remove_leaf};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use winfer_backend::providers::Provider;

pub const DEFAULT_BROWSER_WIDTH: f64 = 420.0;
pub const DEFAULT_SIDEBAR_WIDTH: f64 = 256.0;
pub const DEFAULT_VIEWER_TREE_WIDTH: f64 = 220.0;
pub const DEFAULT_TERMINAL_FONT_SIZE: f64 = 12.5;
/// The accent colour new installs start with (see `AppState::accent`).
pub const DEFAULT_ACCENT: &str = "blue";
/// The icon set new installs start with (see `AppState::icon_set`).
pub const DEFAULT_ICON_SET: &str = "lucide";
pub const MIN_TERMINAL_FONT_SIZE: f64 = 8.0;
pub const MAX_TERMINAL_FONT_SIZE: f64 = 28.0;
const MAX_RECENT_SESSIONS: usize = 200;

pub const BROWSER_SETTINGS_GROUP: &str = "browser";
/// The `ui` group the sidebar keeps its settings in (grouping, expanded tasks).
pub const SIDEBAR_GROUP: &str = "sidebar";
/// Key under `ui.sidebar` for the threads-first sidebar grouping (`"lifecycle"` | `"workspace"`).
pub const THREAD_GROUPING_KEY: &str = "threadGrouping";
/// Key under `ui.sidebar` for opening task sub-threads as tiled panes instead of headless.
pub const SUB_THREADS_AS_PANES_KEY: &str = "subThreadsAsPanes";
/// Well-known id of the hidden local workspace holding standalone "No project" chores.
pub const NO_PROJECT_WORKSPACE_ID: &str = "no-project";
/// Display name for standalone threads running without a project workspace.
pub const NO_PROJECT_LABEL: &str = "No project";

/// `ui` key of the projects threads were last started or worked in (most recent first).
pub const RECENT_WHERE_KEY: &str = "recentWhere";
const MAX_RECENT_WHERE: usize = 100;

/// A target's key in [`AppState::recent_where`]: a remote workspace's mirror names the machine's.
pub fn recent_where_key(w: &Workspace) -> String {
    match &w.remote {
        Some(r) => remote_where_key(&r.peer, &r.workspace),
        None => w.id.clone(),
    }
}

/// [`AppState::recent_where`]'s key of a paired machine's workspace.
pub fn remote_where_key(peer: &str, workspace: &str) -> String {
    format!("remote:{peer}:{workspace}")
}

/// How the threads-first sidebar groups live threads (`ui.sidebar.threadGrouping`).
/// Defaults to `Lifecycle`; safely reads legacy `ui.sidebar.grouping` values (`"tasks"`, `"agents"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadGrouping {
    /// Ready / Working / Settled lifecycle buckets.
    #[default]
    Lifecycle,
    /// Grouped by workspace, with Settled at the bottom.
    Workspace,
}

impl ThreadGrouping {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "lifecycle" => Some(Self::Lifecycle),
            "workspace" => Some(Self::Workspace),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Lifecycle => "lifecycle",
            Self::Workspace => "workspace",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Lifecycle => Self::Workspace,
            Self::Workspace => Self::Lifecycle,
        }
    }

    pub fn read(s: &AppState) -> Self {
        let group = s.rest.get(SIDEBAR_GROUP);
        if let Some(val) = group.and_then(|g| g.get(THREAD_GROUPING_KEY)).and_then(Value::as_str).and_then(Self::parse) {
            return val;
        }
        // Safely tolerate legacy `ui.sidebar.grouping` ("tasks" / "agents") or direct values.
        group
            .and_then(|g| g.get("grouping"))
            .and_then(Value::as_str)
            .and_then(Self::parse)
            .unwrap_or_default()
    }

    pub fn write(self, s: &mut AppState) {
        let entry = s.rest.entry(SIDEBAR_GROUP.to_string()).or_insert_with(|| Value::Object(Default::default()));
        if !entry.is_object() {
            *entry = Value::Object(Default::default());
        }
        entry.as_object_mut().expect("object").insert(THREAD_GROUPING_KEY.into(), Value::String(self.name().into()));
    }
}

/// Key under `ui.sidebar` for how dense the sidebar's thread rows are (`"comfortable"` | `"compact"`).
pub const THREAD_DENSITY_KEY: &str = "threadDensity";

/// How much room a sidebar thread row takes (`ui.sidebar.threadDensity`). Defaults to
/// `Comfortable` (two lines); `Compact` is one line, so about twice as many threads fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadDensity {
    #[default]
    Comfortable,
    Compact,
}

impl ThreadDensity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "comfortable" => Some(Self::Comfortable),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Comfortable => "comfortable",
            Self::Compact => "compact",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Comfortable => Self::Compact,
            Self::Compact => Self::Comfortable,
        }
    }

    pub fn read(s: &AppState) -> Self {
        s.rest
            .get(SIDEBAR_GROUP)
            .and_then(|g| g.get(THREAD_DENSITY_KEY))
            .and_then(Value::as_str)
            .and_then(Self::parse)
            .unwrap_or_default()
    }

    pub fn write(self, s: &mut AppState) {
        let entry = s.rest.entry(SIDEBAR_GROUP.to_string()).or_insert_with(|| Value::Object(Default::default()));
        if !entry.is_object() {
            *entry = Value::Object(Default::default());
        }
        entry.as_object_mut().expect("object").insert(THREAD_DENSITY_KEY.into(), Value::String(self.name().into()));
    }
}

/// `"Task 3 · goal"` (or `"Task · goal"`): a pane started as a task orchestrator.
pub fn is_task_title(title: &str) -> bool {
    title.strip_prefix("Task ").is_some_and(|rest| rest.contains(" · ") || rest.starts_with("· "))
}
pub const DEFAULT_BROWSER_QUALITY: u8 = winfer_backend::browser::DEFAULT_SCREENCAST_QUALITY;
pub const MIN_BROWSER_QUALITY: u8 = winfer_backend::browser::MIN_SCREENCAST_QUALITY;
pub const MAX_BROWSER_QUALITY: u8 = winfer_backend::browser::MAX_SCREENCAST_QUALITY;
pub const BROWSER_QUALITY_STEP: u8 = 5;

/// User-adjustable settings for the integrated browser panel, persisted under `ui.browser`.
/// Defaults match the unconfigured behavior.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrowserSettings {
    /// Local screencast JPEG quality (`20..=95`, default `80`).
    pub quality: u8,
    /// Maximum screencast frame rate (`0` = Auto/uncapped; otherwise `5..=120`).
    pub max_fps: u32,
    /// Display pixel scale override (`0.0` = Auto/display scale; otherwise `0.5..=3.0`).
    pub scale: f64,
    /// Paired server JPEG quality override (`None` = Auto/adaptive; `Some(q)` pins quality).
    pub remote_quality: Option<u8>,
    /// Launch headless Chromium with GPU/hardware acceleration enabled (default `true`).
    pub hardware_acceleration: bool,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            quality: DEFAULT_BROWSER_QUALITY,
            max_fps: 0,
            scale: 0.0,
            remote_quality: None,
            hardware_acceleration: true,
        }
    }
}

impl BrowserSettings {
    pub fn read(rest: &serde_json::Map<String, Value>) -> Self {
        let Some(b) = rest.get(BROWSER_SETTINGS_GROUP).and_then(Value::as_object) else {
            return Self::default();
        };
        let quality = b
            .get("quality")
            .and_then(Value::as_u64)
            .map(|q| winfer_backend::browser::clamp_quality(q.min(u8::MAX as u64) as u8))
            .unwrap_or(DEFAULT_BROWSER_QUALITY);
        let max_fps = match b.get("maxFps").and_then(Value::as_u64) {
            Some(0) | None => 0,
            Some(fps) => (fps as u32).clamp(5, 120),
        };
        let scale = b
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| s.clamp(0.5, 3.0))
            .unwrap_or(0.0);
        let remote_quality = b
            .get("remoteQuality")
            .and_then(Value::as_u64)
            .map(|q| winfer_backend::browser::clamp_quality(q.min(u8::MAX as u64) as u8));
        let hardware_acceleration = b
            .get("hardwareAcceleration")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Self { quality, max_fps, scale, remote_quality, hardware_acceleration }
    }

    /// Effective `deviceScaleFactor` for a tab: the explicit override if set, else `2.0` in mobile
    /// view or the window's scale factor.
    pub fn effective_scale(&self, window_scale: f64, mobile: bool) -> f64 {
        if self.scale > 0.0 {
            self.scale
        } else if mobile {
            2.0
        } else {
            window_scale
        }
    }
}

pub const DEFAULT_SYSTEM_PROMPT: &str = "Use your tools (MCP, browser, skills, subagents, shell) wherever they're faster or more reliable than by hand, and to verify your work. Prefer winfer's integrated tools over external ones. Open and test web pages only in winfer's browser (its browser tools or open_url), never via `open`/`xdg-open`/`start` or other browser automation. Keep tool output small, it fills your context: search with line numbers before reading, read only the lines you need (your file-read tool with an offset and limit rather than printing whole files with cat or sed), don't re-read a file you haven't changed, and trim long command output to the part you need. Change existing files with your edit tool (only the changed lines), not by rewriting whole files with Write or shell heredocs. Plan your changes first, then make them together: when the edit tool takes a list of edits (winfer's does, across files too), send every change you already know in one call instead of one call per change. Run dev servers, watchers, loops and other long-running commands with winfer's bg tool, not by backgrounding them in your shell (&, nohup, run_in_background, a kept-open terminal session): wait on them with bg read until and stop them when done.";

/// MCP tools agents rarely use, off by default (each one costs context in every request).
pub const OPTIONAL_TOOLS: [&str; 6] = ["browser_drag", "browser_drop", "browser_emulate_media", "browser_navigate_back", "kb_explain", "kb_save"];

/// The plugin that provides an optional tool; such tools are shown only while it's installed and enabled.
pub fn optional_tool_plugin(name: &str) -> Option<&'static str> {
    match name {
        "kb_explain" | "kb_save" => Some("knowledge-base"),
        _ => None,
    }
}

/// An agent and whether its CLI is installed.
#[derive(Clone, Debug)]
pub struct AgentProvider {
    pub info: Provider,
    pub installed: bool,
}

impl std::ops::Deref for AgentProvider {
    type Target = Provider;
    fn deref(&self) -> &Provider {
        &self.info
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentStatus {
    #[default]
    Idle,
    Working,
    NeedsInput,
    Done,
    Error,
}

impl AgentStatus {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "idle" => Self::Idle,
            "working" => Self::Working,
            "needs-input" => Self::NeedsInput,
            "done" => Self::Done,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub repo: String,
    pub path: String,
    pub branch: String,
    pub base: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pane {
    pub id: String,
    pub provider: String,
    pub title: String,
    pub cwd: String,
    #[serde(default)]
    pub worktree: Option<WorktreeInfo>,
    /// The goal of the Home task this pane works on: its new worktree is named after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_goal: Option<String>,
    #[serde(default)]
    pub race_id: Option<String>,
    #[serde(default)]
    pub plain: bool,
    #[serde(default)]
    pub model: Option<String>,
    /// The model its chat last reported running (a handoff or picker switch moves it), for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub agent_title: Option<String>,
    /// The name the agent (a Home orchestrator) that started it gave it. Grouped by task, it
    /// names the pane instead of smart naming; grouped by agent, only when nothing else does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_title: Option<String>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub account_id: Option<String>,
    /// Another machine's pane shown here (Winfer Connect); its process runs there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteRef>,
    /// Started or written to by "Local only" (Jarvis's local conductor, or such an agent): no
    /// cloud model gets what's in it. The user sees it like any other pane.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
    /// Headless sub-thread: lives in `Workspace.panes` and runs normally, but is excluded from
    /// workspace and overview tile layouts unless popped out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub headless: bool,
    /// Calling pane id when spawned as a sub-agent (used by `winferd` so connected desktops
    /// adopt child panes into their parent's thread rather than as top-level threads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_pane: Option<String>,
    /// Started because of someone else's message (Teams), not by the user: it never gets
    /// auto-approve, the browser, or winfer's tools beyond handing over its draft.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
    #[serde(skip)]
    pub workspace_id: String,
    #[serde(skip)]
    pub status: AgentStatus,
    #[serde(skip)]
    pub wants_worktree: bool,
    /// The branch the user named for the worktree a pane wants (the New thread dialog); None:
    /// winfer names it from the work.
    #[serde(skip)]
    pub worktree_branch: Option<String>,
    #[serde(skip)]
    pub resume: bool,
    #[serde(skip)]
    pub unseen: bool,
    #[serde(skip)]
    pub dev_url: Option<String>,
    #[serde(skip)]
    pub prompt: Option<String>,
    /// Images pasted on the welcome screen; a winfer code pane sends them with `prompt` as its first message.
    #[serde(skip)]
    pub attachments: Vec<crate::code::state::Attachment>,
    /// The permission mode a winfer code pane starts in (`Mode::id`); None: what it last ran.
    #[serde(skip)]
    pub mode: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub root_dir: String,
    pub panes: Vec<Pane>,
    #[serde(default)]
    pub layout: Option<LayoutNode>,
    #[serde(default)]
    pub zoomed_pane_id: Option<String>,
    #[serde(default)]
    pub preset_index: usize,
    #[serde(default = "yes")]
    pub use_worktrees: bool,
    /// Set on a workspace that holds tiles of a paired machine's workspace: listed under that
    /// machine in the sidebar, not with the local workspaces. Kept in the ui state
    /// (`remoteWorkspaces`): the workspaces table has no column for it.
    #[serde(skip)]
    pub remote: Option<RemoteWorkspace>,
}

impl Workspace {
    /// True for the hidden local workspace holding standalone "No project" chores running in `~`.
    pub fn is_no_project(&self) -> bool {
        self.id == NO_PROJECT_WORKSPACE_ID
    }

    /// True for a regular local user workspace (neither a remote mirror nor the hidden No-project holder).
    pub fn is_user_workspace(&self) -> bool {
        self.remote.is_none() && !self.is_no_project()
    }

    /// Every pane in stable addressing order: tiled (in layout order), then live headless
    /// sub-threads (in workspace order), then archived panes (in workspace order).
    pub fn ordered_panes(&self) -> Vec<&Pane> {
        let tiled = self.layout.as_ref().map(leaves).unwrap_or_default();
        let mut out: Vec<&Pane> = tiled
            .iter()
            .filter_map(|id| self.panes.iter().find(|p| p.id == *id && !p.archived && !p.headless))
            .collect();
        let in_tiled = |id: &str| tiled.iter().any(|t| t == id);
        // Any non-archived, non-headless pane missing from layout (defensive), then headless, then archived.
        out.extend(self.panes.iter().filter(|p| !p.archived && !p.headless && !in_tiled(&p.id)));
        out.extend(self.panes.iter().filter(|p| !p.archived && p.headless));
        out.extend(self.panes.iter().filter(|p| p.archived));
        out
    }

    /// Pane ids in stable addressing order: tiled, then headless, then archived.
    pub fn ordered_pane_ids(&self) -> Vec<String> {
        self.ordered_panes().into_iter().map(|p| p.id.clone()).collect()
    }
}

/// A paired machine's workspace that a local workspace shows tiles of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWorkspace {
    pub peer: String,
    /// The workspace's id on that machine.
    pub workspace: String,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    None,
    Race,
    AbTest,
    Broadcast,
    Recipes,
    Model,
    Review,
    Progress,
    History,
    Branch,
    NewPane,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// The start page: the welcome screen of the active project ("What should agents do in …?"),
    /// with its composer to start a thread. winfer always launches on it.
    Start,
    /// The active project's panes: its threads' agents (and its shells and terminal agents)
    /// tiled in the project's own layout.
    Workspace,
    /// Home: the orchestrator above every workspace (`ui/home_view.rs`).
    Home,
    Overview,
    Archive,
    /// The projects' branches, worktrees and pull requests, to look over and clean up
    /// (`ui/branches_page.rs`).
    Branches,
    /// What winfer transcribed in the background, and what was made of it (`ui/transcripts_ui.rs`).
    Transcripts,
    Page(String),
}

impl View {
    fn parse(s: &str) -> Self {
        match s {
            "home" => Self::Home,
            "overview" => Self::Overview,
            "archive" => Self::Archive,
            "branches" => Self::Branches,
            "transcripts" => Self::Transcripts,
            "start" => Self::Start,
            s => s.strip_prefix("page:").map_or(Self::Workspace, |p| Self::Page(p.to_string())),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Start => "start".into(),
            Self::Workspace => "workspace".into(),
            Self::Home => "home".into(),
            Self::Overview => "overview".into(),
            Self::Archive => "archive".into(),
            Self::Branches => "branches".into(),
            Self::Transcripts => "transcripts".into(),
            Self::Page(p) => format!("page:{p}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidePanel {
    Browser,
    Device,
    Terminal,
    Viewer,
}

impl SidePanel {
    /// Every side panel module, in the order its tabs show.
    pub const ALL: [Self; 4] = [Self::Browser, Self::Device, Self::Terminal, Self::Viewer];

    /// The module a saved name names, if any.
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }

    fn parse(s: &str) -> Self {
        match s {
            "device" => Self::Device,
            "terminal" => Self::Terminal,
            "viewer" => Self::Viewer,
            _ => Self::Browser,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Device => "device",
            Self::Terminal => "terminal",
            Self::Viewer => "viewer",
        }
    }
}

/// Where a remote tile's pane lives: the paired machine and its pane id there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRef {
    pub peer: String,
    pub pane: String,
    /// The machine's name when the tile was opened (shown while it's offline).
    pub machine: String,
    /// The thread's chat that started it there: this is its sub-agent, which reports back to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The last news told to the parent ("finished", ...), kept until the pane works again, so a
    /// restart doesn't tell it twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PaneTask {
    pub task: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct OverviewLayout {
    pub layout: Option<LayoutNode>,
    pub zoomed_pane_id: Option<String>,
    pub preset_index: usize,
}

/// Files open in the side panel's viewer. `activeByProject` remembers each project's shown file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerDocs {
    #[serde(default)]
    pub docs: Vec<String>,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub active_by_project: HashMap<String, String>,
}

/// Saved settings. Settings this build doesn't use yet stay in `rest`, so saving never drops them.
/// Prefix for thread-level tile leaves stored in `AppState::overview.layout`.
pub const THREAD_TILE_PREFIX: &str = "thread:";

/// Whether a layout leaf id represents a thread tile (rather than a raw pane id).
pub fn is_thread_tile_id(id: &str) -> bool {
    id.starts_with(THREAD_TILE_PREFIX)
}

#[derive(Clone, Debug, Default)]
pub struct AppState {
    /// Set while a call of "Local only" runs: the panes it adds are local-only.
    pub adding_local_only: bool,
    pub hydrated: bool,
    pub providers: Vec<AgentProvider>,
    pub workspaces: Vec<Workspace>,
    pub active_workspace_id: String,
    /// The selected tile: a pane, or a thread's tile ([`THREAD_TILE_PREFIX`]).
    pub focused_pane_id: Option<String>,
    /// The selected tile and the pane it shows, when it's drawn as a thread: its agent, or the
    /// sub-thread opened in it. The app keeps it, as it knows the threads (`Root::sync_tile_pane`).
    pub tile_pane: Option<(String, String)>,
    pub sidebar_open: bool,
    pub expanded_workspaces: Vec<String>,
    pub browser_open: bool,
    pub palette_query: Option<String>,
    pub cheat_sheet_open: bool,
    pub diff_pane_id: Option<String>,
    pub settings_open: bool,
    pub settings_page: String,
    pub overlay: Overlay,
    pub new_pane_provider: Option<String>,
    pub agent_models: HashMap<String, String>,
    /// A private note per pane, kept for the pane's life.
    pub pane_notes: HashMap<String, String>,
    pub auto_approve: Vec<String>,
    pub system_prompt: Option<String>,
    pub enabled_tools: Vec<String>,
    pub default_provider: Option<String>,
    pub editor: Option<String>,
    pub shortcuts: HashMap<String, String>,
    pub browser_width: f64,
    pub sidebar_width: f64,
    /// The file tree column beside the file viewer.
    pub viewer_tree_width: f64,
    /// The diff view lists changed files as a folder tree.
    pub diff_tree: bool,
    /// The Git page shows branches and pull requests as a grid of cards, not a list.
    pub git_grid: bool,
    /// Threads untouched for `auto_settle_hours` move to Settled by themselves.
    pub auto_settle: bool,
    pub auto_settle_hours: u32,
    /// When each thread was last touched, and which are settled.
    pub thread_marks: crate::settle::Marks,
    pub side_panel: Option<SidePanel>,
    pub viewer: ViewerDocs,
    pub theme: String,
    /// "system": the theme follows the system's light/dark setting, using `theme_picks`.
    pub theme_mode: String,
    /// The theme picked for "dark" and "light".
    pub theme_picks: HashMap<String, String>,
    /// The accent colour: a preset id (`blue`, `teal`, `lime`, `magenta`, `mono`, `violet`) or `#rrggbb`.
    pub accent: String,
    /// Themes with an accent of their own (Catppuccin, Nord…) keep it instead of [`Self::accent`].
    pub theme_accent: bool,
    /// The icon set's id (Appearance → Icons; the app's `icons::SETS`).
    pub icon_set: String,
    pub view: Option<View>,
    pub terminal_font_size: f64,
    pub overview: OverviewLayout,
    pub show_pane_cost: bool,
    pub page_tab_icons_only: bool,
    pub search_pane_id: Option<String>,
    pub recent_sessions: Vec<(String, String)>,
    pub pane_tasks: HashMap<String, PaneTask>,
    /// Per-pane initial worktree / agent setup progress, persisted so it survives view switches
    /// and shows as interrupted (never spinning forever) after a restart mid-setup.
    pub pane_setups: HashMap<String, crate::setup::ThreadSetup>,
    pub session_titles: HashMap<String, String>,
    /// Panes still starting: "worktree" or "process".
    pub starting: HashMap<String, &'static str>,
    /// The sidebar's "Latest" feed, newest first.
    pub activity: Vec<ActivityEvent>,
    pub progress: HashMap<String, progress::Progress>,
    /// Each pane's last agent reply, from its "done" hook (Claude Code, Codex).
    pub replies: HashMap<String, String>,
    /// Each pane's latest status message (the hook's or notify_user's).
    pub status_messages: HashMap<String, String>,
    /// Race and A/B agents' working time, in memory only.
    pub run_times: HashMap<String, progress::RunTime>,
    /// Panes explicitly promoted from headless sub-threads into tiled panes (`pop_out`).
    pub popped_out_panes: Vec<String>,
    /// Side panel modules shown in a window of their own instead of the side panel, kept across
    /// launches (their windows open again on start).
    pub popped_panels: Vec<SidePanel>,
    /// A popped-out module something asked to show: the root view brings its window forward.
    pub raise_panel: Option<SidePanel>,
    /// Threads grouped side by side from the sidebar (`groups.rs`).
    pub thread_groups: crate::groups::ThreadGroups,
    /// The group the overview shows instead of every thread (its group view).
    pub active_group: Option<String>,
    /// Workspaces merged on load because they were the same folder: `(removed id, kept id)`.
    pub merged_workspaces: Vec<dedupe::Merged>,
    pub rest: serde_json::Map<String, Value>,
}

/// `ui` fields the typed state above owns; everything else round-trips through `rest`.
const OWNED_UI: [&str; 41] = [
    "viewer", "remoteWorkspaces",
    "activeWorkspaceId", "sidebarOpen", "expandedWorkspaces", "browserOpen", "agentModels", "autoApprove",
    "systemPrompt", "enabledTools", "defaultProvider", "editor", "shortcuts", "browserWidth", "sidebarWidth", "sidePanel",
    "theme", "view", "terminalFontSize", "overviewLayout", "showPaneCost", "pageTabIconsOnly",
    "recentSessions", "paneTasks", "paneSetups", "sessionTitles", "activeView", "remoteTiles", "localOnlyPanes",
    "headlessPanes", "parentPanes", "poppedOutPanes", "poppedPanels", "paneModels", "diffTree", "autoSettle", "autoSettleHours", "threadMarks",
    "threadGroups", "activeGroup", "gitGrid",
];

#[derive(Clone, Debug)]
pub struct ActivityEvent {
    pub id: u64,
    pub at: std::time::SystemTime,
    pub workspace_id: String,
    pub provider: Option<String>,
    pub text: String,
}

const MAX_ACTIVITY: usize = 300;

pub fn new_id(prefix: &str) -> String {
    let n: u32 = rand::random();
    format!("{prefix}-{n:08x}")
}

fn new_workspace(name: &str, root: &str) -> Workspace {
    Workspace { id: new_id("ws"), name: name.into(), root_dir: root.into(), use_worktrees: true, ..Default::default() }
}

fn first_pane(ws: Option<&Workspace>) -> Option<String> {
    ws?.layout.as_ref().map(|l| leaves(l)[0].clone())
}

fn home() -> String {
    dirs::home_dir().map(|p| p.display().to_string()).unwrap_or_default()
}

/// Key of `recent_sessions`: the agent and the folder it ran in ("~" expanded).
pub fn session_key(provider: &str, path: &str) -> String {
    let home = home();
    let full = if !home.is_empty() && (path == "~" || path.starts_with("~/")) { format!("{home}{}", &path[1..]) } else { path.to_string() };
    let trimmed = if full.len() > 1 { full.trim_end_matches('/') } else { &full };
    format!("{provider}:{}", if trimmed.is_empty() { "/" } else { trimmed })
}

/// Cleans a terminal title set by an agent: drops spinner glyphs and titles that only repeat the
/// CLI's name or a program path.
pub fn clean_agent_title(raw: &str, names: &[&str]) -> Option<String> {
    let start = raw.char_indices().find(|(_, c)| c.is_alphanumeric()).map(|(i, _)| i)?;
    let title: String = raw[start..].split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    if title.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&title)) {
        return None;
    }
    let trimmed = raw.trim();
    let after_prefix = trimmed.split_once(": ").map_or(trimmed, |(_, r)| r);
    let is_path = !after_prefix.contains(char::is_whitespace)
        && (after_prefix.starts_with('/') || after_prefix.starts_with('\\') || after_prefix.as_bytes().get(1) == Some(&b':'));
    (!is_path && !trimmed.to_lowercase().ends_with(".exe")).then_some(title)
}

#[derive(Default, Clone)]
pub struct AddPane {
    pub split_from: Option<String>,
    pub worktree: Option<bool>,
    /// The new worktree's branch name, as the user typed it (see `Pane::worktree_branch`).
    pub worktree_branch: Option<String>,
    pub prompt: Option<String>,
    pub attachments: Vec<crate::code::state::Attachment>,
    /// The permission mode a winfer code pane starts in (`Mode::id`).
    pub mode: Option<String>,
    pub race_id: Option<String>,
    pub plain: bool,
    pub custom_title: Option<String>,
    /// The agent that starts it names it (see `Pane::orchestrator_title`).
    pub orchestrator_title: Option<String>,
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub existing_worktree: Option<WorktreeInfo>,
    pub cwd: Option<String>,
    pub resume_session: Option<String>,
    pub task_goal: Option<String>,
    /// Start as a headless sub-thread (in `Workspace.panes`, excluded from tile layouts).
    pub headless: bool,
    /// Calling pane id when spawned as a sub-agent (recorded by `winferd`).
    pub parent_pane: Option<String>,
    /// See `Pane::outside`.
    pub outside: bool,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            sidebar_open: true,
            browser_open: false,
            settings_page: "general".into(),
            browser_width: DEFAULT_BROWSER_WIDTH,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            viewer_tree_width: DEFAULT_VIEWER_TREE_WIDTH,
            diff_tree: false,
            git_grid: true,
            auto_settle: true,
            auto_settle_hours: crate::settle::DEFAULT_HOURS,
            thread_marks: Default::default(),
            side_panel: Some(SidePanel::Browser),
            theme: "dark".into(),
            theme_mode: "manual".into(),
            accent: DEFAULT_ACCENT.into(),
            theme_accent: true,
            icon_set: DEFAULT_ICON_SET.into(),
            view: Some(View::Start),
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            overview: OverviewLayout { preset_index: GRID, ..Default::default() },
            ..Default::default()
        }
    }

    pub fn view(&self) -> View {
        self.view.clone().unwrap_or(View::Start)
    }

    pub fn side_panel(&self) -> SidePanel {
        self.side_panel.unwrap_or(SidePanel::Browser)
    }

    /// Whether a side panel module is in a window of its own.
    pub fn is_popped(&self, panel: SidePanel) -> bool {
        self.popped_panels.contains(&panel)
    }

    /// Shows a side panel module: its own window while it's popped out (the side panel stays as
    /// it is), else the side panel on its tab.
    pub fn show_side_panel(&mut self, panel: SidePanel) {
        if self.is_popped(panel) {
            self.raise_panel = Some(panel);
        } else {
            self.side_panel = Some(panel);
            self.browser_open = true;
        }
    }

    pub fn browser_settings(&self) -> BrowserSettings {
        BrowserSettings::read(&self.rest)
    }

    /// Optional per-workspace worktree setup script configured under `ui.worktrees.setupScripts[ws_id]`.
    pub fn workspace_setup_script(&self, ws_id: &str) -> Option<String> {
        self.rest
            .get("worktrees")
            .and_then(|w| w.get("setupScripts"))
            .and_then(|m| m.get(ws_id))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn hydrate(&mut self, snapshot: Value) {
        let mut workspaces: Vec<Workspace> = snapshot["workspaces"]
            .as_array()
            .map(|a| a.iter().filter_map(|w| serde_json::from_value(w.clone()).ok()).collect())
            .unwrap_or_default();
        self.hydrated = true;
        // Nothing saved (a first launch): no workspace is made up. "No project", Home and the
        // welcome screen work without one, and a folder becomes a workspace when it's opened.
        if workspaces.is_empty() {
            self.active_workspace_id = String::new();
            self.expanded_workspaces = Vec::new();
            self.workspaces = Vec::new();
            return;
        }
        // Panes resume their own session by id. Without one, only one restored pane per provider
        // and folder resumes the folder's last session.
        let mut resumed = std::collections::HashSet::new();
        for w in &mut workspaces {
            for p in &mut w.panes {
                let key = format!("{}:{}", p.provider, p.cwd);
                p.resume = p.session_id.is_some() || !resumed.contains(&key);
                if p.session_id.is_none() {
                    resumed.insert(key);
                }
                p.workspace_id = w.id.clone();
            }
        }
        let mut ui = snapshot["ui"].as_object().cloned().unwrap_or_default();
        let remote_ws: HashMap<String, RemoteWorkspace> = ui.get("remoteWorkspaces").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        for w in &mut workspaces {
            if let Some(r) = remote_ws.get(&w.id) {
                w.remote = Some(r.clone());
            }
            if w.is_no_project() {
                w.name = NO_PROJECT_LABEL.to_string();
                w.use_worktrees = false;
                w.remote = None;
            }
        }
        // A folder added more than once (before adding checked for that) becomes one workspace.
        self.merged_workspaces = dedupe::merge_duplicate_workspaces(&mut workspaces, &mut ui, crate::folders::same_folder);
        let ui = ui;
        let str_of = |k: &str| ui.get(k).and_then(Value::as_str).map(str::to_string);
        let bool_of = |k: &str, d: bool| ui.get(k).and_then(Value::as_bool).unwrap_or(d);
        let num_of = |k: &str, d: f64| ui.get(k).and_then(Value::as_f64).unwrap_or(d);
        let list_of = |k: &str| -> Vec<String> { ui.get(k).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default() };
        let map_of = |k: &str| -> HashMap<String, String> { ui.get(k).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default() };

        // Also not a column of the panes table: restore before picking `focused_pane_id` so a
        // headless pane is never left in `w.layout` or focused as a tile on startup.
        let headless: Vec<String> = ui.get("headlessPanes").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        for w in &mut workspaces {
            for p in &mut w.panes {
                p.headless |= headless.contains(&p.id);
                if p.headless {
                    w.layout = remove_leaf(w.layout.as_ref(), &p.id);
                    if w.zoomed_pane_id.as_deref() == Some(p.id.as_str()) {
                        w.zoomed_pane_id = None;
                    }
                }
            }
        }

        // Only the hidden "No project" workspace and other machines' may be saved: still no
        // workspace of the user's own is made up (`active_workspace_id` then names none).
        let active = str_of("activeWorkspaceId")
            .and_then(|id| workspaces.iter().position(|w| w.id == id && !w.is_no_project()))
            .or_else(|| workspaces.iter().position(|w| w.is_user_workspace()));
        self.active_workspace_id = active.map_or_else(String::new, |i| workspaces[i].id.clone());
        self.focused_pane_id = active.and_then(|i| first_pane(Some(&workspaces[i])));
        self.sidebar_open = bool_of("sidebarOpen", true);
        self.diff_tree = bool_of("diffTree", false);
        self.git_grid = bool_of("gitGrid", true);
        self.auto_settle = bool_of("autoSettle", true);
        self.auto_settle_hours = ui.get("autoSettleHours").and_then(Value::as_u64).map_or(crate::settle::DEFAULT_HOURS, |h| h.clamp(1, 24 * 90) as u32);
        self.thread_marks = ui.get("threadMarks").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        self.expanded_workspaces = match ui.get("expandedWorkspaces") {
            Some(_) => list_of("expandedWorkspaces").into_iter().filter(|id| workspaces.iter().any(|w| &w.id == id && !w.is_no_project())).collect(),
            None => vec![self.active_workspace_id.clone()],
        };
        // The side panel starts closed on every launch, whatever was saved.
        self.browser_open = false;
        self.agent_models = map_of("agentModels");
        self.pane_notes = map_of("paneNotes");
        self.auto_approve = list_of("autoApprove");
        self.system_prompt = str_of("systemPrompt");
        self.enabled_tools = list_of("enabledTools");
        self.default_provider = str_of("defaultProvider");
        self.editor = str_of("editor");
        self.shortcuts = map_of("shortcuts");
        self.browser_width = num_of("browserWidth", DEFAULT_BROWSER_WIDTH);
        self.sidebar_width = num_of("sidebarWidth", DEFAULT_SIDEBAR_WIDTH);
        self.viewer_tree_width = num_of("viewerTreeWidth", DEFAULT_VIEWER_TREE_WIDTH);
        self.side_panel = Some(SidePanel::parse(&str_of("sidePanel").unwrap_or_default()));
        self.popped_panels = Vec::new();
        for p in list_of("poppedPanels").iter().filter_map(|n| SidePanel::from_name(n)) {
            if !self.popped_panels.contains(&p) {
                self.popped_panels.push(p);
            }
        }
        self.viewer = ui.get("viewer").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        self.theme = str_of("theme").unwrap_or_else(|| "dark".into());
        self.theme_mode = if str_of("themeMode").as_deref() == Some("system") { "system".into() } else { "manual".into() };
        self.theme_picks = map_of("themePicks");
        self.accent = str_of("accent").filter(|a| !a.is_empty()).unwrap_or_else(|| DEFAULT_ACCENT.into());
        self.theme_accent = bool_of("themeAccent", true);
        self.icon_set = str_of("iconSet").filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_ICON_SET.into());
        self.view = Some(View::parse(&str_of("view").unwrap_or_default()));
        self.terminal_font_size = num_of("terminalFontSize", DEFAULT_TERMINAL_FONT_SIZE);
        self.overview.layout = ui.get("overviewLayout").and_then(|v| serde_json::from_value(v.clone()).ok());
        self.show_pane_cost = bool_of("showPaneCost", false);
        self.page_tab_icons_only = bool_of("pageTabIconsOnly", false);
        // serde_json keeps object order here only if the map preserves it; newest-last isn't
        // guaranteed after a round trip through the backend, which only matters for pruning.
        self.recent_sessions = ui
            .get("recentSessions")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        self.pane_tasks = ui.get("paneTasks").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        let mut pane_setups: HashMap<String, crate::setup::ThreadSetup> = ui
            .get("paneSetups")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let open_ids: std::collections::HashSet<&str> = workspaces.iter().flat_map(|w| w.panes.iter().map(|p| p.id.as_str())).collect();
        pane_setups.retain(|id, _| open_ids.contains(id.as_str()));
        for setup in pane_setups.values_mut() {
            setup.mark_interrupted_on_restart();
        }
        for p in workspaces.iter_mut().flat_map(|w| w.panes.iter_mut()) {
            if let Some(setup) = pane_setups.get(&p.id)
                && setup.blocks_auto_spawn()
            {
                p.resume = false;
                if setup.kind == crate::setup::SetupKind::Worktree && p.worktree.is_none() {
                    p.wants_worktree = true;
                }
            }
        }
        self.pane_setups = pane_setups;
        self.session_titles = map_of("sessionTitles");
        // Tiles of another machine's panes: the panes table has no column for that, and without
        // it a tile would come back as an agent of this machine's own.
        let remote: HashMap<String, RemoteRef> = ui.get("remoteTiles").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        for p in workspaces.iter_mut().flat_map(|w| w.panes.iter_mut()) {
            if let Some(r) = remote.get(&p.id) {
                p.remote = Some(r.clone());
            }
        }
        // Also not a column of the panes table.
        let local: Vec<String> = ui.get("localOnlyPanes").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        for p in workspaces.iter_mut().flat_map(|w| w.panes.iter_mut()) {
            p.local_only |= local.contains(&p.id);
        }
        let mut models: HashMap<String, String> = ui.get("paneModels").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        let mut parents: HashMap<String, String> = ui.get("parentPanes").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        for p in workspaces.iter_mut().flat_map(|w| w.panes.iter_mut()) {
            p.current_model = models.remove(&p.id).or(p.current_model.take());
            p.parent_pane = parents.remove(&p.id).or(p.parent_pane.take());
        }
        let popped_out: Vec<String> = ui.get("poppedOutPanes").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        self.popped_out_panes = popped_out
            .into_iter()
            .filter(|id| workspaces.iter().flat_map(|w| &w.panes).any(|p| p.id == *id && !p.headless && !p.archived))
            .collect();
        self.thread_groups = crate::groups::ThreadGroups::from_value(ui.get("threadGroups"));
        self.active_group = str_of("activeGroup").filter(|id| self.thread_groups.get(id).is_some());
        self.rest = ui.into_iter().filter(|(k, _)| !OWNED_UI.contains(&k.as_str())).collect();
        // "Local only" holds before anything asks the network.
        winfer_backend::net_lock::set_locked(self.rest.get("voice").is_some_and(|v| v["allesLokal"] == true));
        // Hardware acceleration flag holds before Chromium launches.
        winfer_backend::browser::chrome::set_hardware_acceleration(self.browser_settings().hardware_acceleration);
        self.workspaces = workspaces;
        self.sync_overview();
        self.restore_tasks();
    }

    /// The `ui` settings of a fresh install. (`hydrate` stops early without a workspace, so it
    /// gets an empty one.)
    pub fn default_ui() -> Value {
        let mut state = AppState::default();
        state.hydrate(serde_json::json!({ "workspaces": [Workspace { id: "w".into(), ..Default::default() }], "ui": {} }));
        state.snapshot()["ui"].clone()
    }

    pub fn snapshot(&self) -> Value {
        let open: Vec<&str> = self.all_panes().map(|p| p.id.as_str()).collect();
        let tasks: HashMap<_, _> = self.pane_tasks.iter().filter(|(id, _)| open.contains(&id.as_str())).collect();
        let setups: HashMap<_, _> = self.pane_setups.iter().filter(|(id, _)| open.contains(&id.as_str())).collect();
        let recent: serde_json::Map<String, Value> = self.recent_sessions.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
        let mut ui = self.rest.clone();
        let owned = serde_json::json!({
            "activeWorkspaceId": self.active_workspace_id, "sidebarOpen": self.sidebar_open,
            "expandedWorkspaces": self.expanded_workspaces, "browserOpen": self.browser_open,
            "agentModels": self.agent_models, "paneNotes": self.pane_notes.iter().filter(|(id, _)| open.contains(&id.as_str())).collect::<HashMap<_, _>>(), "autoApprove": self.auto_approve,
            "systemPrompt": self.system_prompt, "enabledTools": self.enabled_tools,
            "defaultProvider": self.default_provider, "editor": self.editor, "shortcuts": self.shortcuts,
            "browserWidth": self.browser_width, "sidebarWidth": self.sidebar_width, "viewerTreeWidth": self.viewer_tree_width, "diffTree": self.diff_tree, "gitGrid": self.git_grid, "autoSettle": self.auto_settle, "autoSettleHours": self.auto_settle_hours, "threadMarks": self.thread_marks,
            "sidePanel": self.side_panel().name(), "poppedPanels": self.popped_panels.iter().map(|p| p.name()).collect::<Vec<_>>(), "viewer": self.viewer, "theme": self.theme, "themeMode": self.theme_mode, "themePicks": self.theme_picks, "accent": self.accent, "themeAccent": self.theme_accent, "iconSet": self.icon_set, "view": self.view().name(),
            "terminalFontSize": self.terminal_font_size, "overviewLayout": self.overview.layout,
            "showPaneCost": self.show_pane_cost,
            "pageTabIconsOnly": self.page_tab_icons_only, "recentSessions": recent, "paneTasks": tasks,
            "paneSetups": setups,
            "sessionTitles": self.session_titles,
            "remoteTiles": self.all_panes().filter_map(|p| Some((p.id.clone(), p.remote.clone()?))).collect::<HashMap<_, _>>(),
            "localOnlyPanes": self.all_panes().filter(|p| p.local_only).map(|p| p.id.clone()).collect::<Vec<_>>(),
            "headlessPanes": self.all_panes().filter(|p| p.headless).map(|p| p.id.clone()).collect::<Vec<_>>(),
            "parentPanes": self.all_panes().filter_map(|p| Some((p.id.clone(), p.parent_pane.clone()?))).collect::<HashMap<_, _>>(),
            "poppedOutPanes": self.popped_out_panes.iter().filter(|id| self.pane(id).is_some_and(|p| !p.headless && !p.archived)).cloned().collect::<Vec<_>>(),
            "paneModels": self.all_panes().filter_map(|p| Some((p.id.clone(), p.current_model.clone()?))).collect::<HashMap<_, _>>(),
            "remoteWorkspaces": self.workspaces.iter().filter_map(|w| Some((w.id.clone(), w.remote.clone()?))).collect::<HashMap<_, _>>(),
            "threadGroups": self.thread_groups, "activeGroup": self.group_view().map(|g| g.id.clone()),
        });
        ui.extend(owned.as_object().unwrap().clone());
        serde_json::json!({ "workspaces": self.workspaces, "ui": ui })
    }

    pub fn all_panes(&self) -> impl Iterator<Item = &Pane> {
        self.workspaces.iter().flat_map(|w| &w.panes)
    }

    pub fn pane(&self, id: &str) -> Option<&Pane> {
        self.all_panes().find(|p| p.id == id)
    }

    pub fn pane_mut(&mut self, id: &str) -> Option<&mut Pane> {
        self.workspaces.iter_mut().flat_map(|w| &mut w.panes).find(|p| p.id == id)
    }

    pub fn active(&self) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == self.active_workspace_id)
    }

    pub fn active_mut(&mut self) -> Option<&mut Workspace> {
        let id = self.active_workspace_id.clone();
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    pub fn provider_name(&self, id: &str) -> String {
        self.providers.iter().find(|p| p.id == id).map_or_else(
            || if id == "winfer" { "WinferCode".to_string() } else { id.to_string() },
            |p| p.name.clone(),
        )
    }

    /// Stores the discovered providers with `winfer` (WinferCode) always first and branded as `WinferCode`.
    pub fn set_providers(&mut self, mut providers: Vec<AgentProvider>) {
        if let Some(pos) = providers.iter().position(|p| p.id == "winfer") {
            providers[pos].info.name = "WinferCode".to_string();
            if pos > 0 {
                let winfer = providers.remove(pos);
                providers.insert(0, winfer);
            }
        }
        self.providers = providers;
    }

    pub fn has_hooks(&self, pane: &Pane) -> bool {
        self.providers.iter().find(|p| p.id == pane.provider).is_some_and(|p| p.status_hooks)
    }

    pub fn system_prompt_of(&self) -> String {
        self.system_prompt.clone().unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string())
    }

    pub fn hidden_tools(&self) -> Vec<String> {
        OPTIONAL_TOOLS.iter().filter(|t| !self.enabled_tools.iter().any(|e| e == *t)).map(|t| t.to_string()).collect()
    }

    /// The agent new panes open with: the chosen default if installed, else WinferCode, else Claude Code, else the shell.
    pub fn set_pane_note(&mut self, pane: &str, note: &str) {
        if note.is_empty() {
            self.pane_notes.remove(pane);
        } else {
            self.pane_notes.insert(pane.to_string(), note.to_string());
        }
    }

    pub fn default_provider_id(&self) -> String {
        let installed = |id: &str| self.providers.iter().any(|p| p.id == id && p.installed);
        match &self.default_provider {
            Some(p) if installed(p) => p.clone(),
            _ if installed("winfer") => "winfer".into(),
            _ if installed("claude") => "claude".into(),
            _ => "shell".into(),
        }
    }

    /// What to call a pane in lists.
    /// [`Self::pane_label`] for an agent on a cloud model: a local-only pane's title (it may
    /// quote its prompt) is only its provider.
    pub fn cloud_label(&self, pane: &Pane) -> String {
        if pane.local_only { self.provider_name(&pane.provider) } else { self.pane_label(pane) }
    }

    pub fn pane_label(&self, pane: &Pane) -> String {
        let task = self.pane_tasks.get(&pane.id);
        let session = pane.session_id.as_ref().and_then(|s| self.session_titles.get(s));
        let title = task.and_then(|t| t.title.as_ref());
        // Grouped by task, the orchestrator's name for its agent beats smart naming.
        let named = pane.orchestrator_title.clone().filter(|_| self.groups_by_task());
        pane.custom_title
            .clone()
            .or(named)
            .or_else(|| session.cloned())
            .or_else(|| title.cloned())
            .or_else(|| pane.agent_title.clone())
            .or_else(|| pane.orchestrator_title.clone())
            .or_else(|| {
                let fallback = task.and_then(|t| t.task.as_ref()).or(pane.prompt.as_ref())?;
                Some(fallback.lines().next().unwrap_or("").chars().take(80).collect())
            })
            .unwrap_or_else(|| self.provider_name(&pane.provider))
    }

    /// The sidebar lists Home's tasks with their agents under them (its default), not every
    /// agent on its own row (`ui.sidebar.grouping` = "agents").
    pub fn groups_by_task(&self) -> bool {
        self.rest.get(SIDEBAR_GROUP).and_then(|g| g.get("grouping")).and_then(Value::as_str) != Some("agents")
    }

    /// When true, task sub-threads open as tiled workspace panes instead of headless sub-threads
    /// (`ui.sidebar.subThreadsAsPanes`, default `false`).
    pub fn open_sub_threads_as_panes(&self) -> bool {
        self.rest
            .get(SIDEBAR_GROUP)
            .and_then(|g| g.get(SUB_THREADS_AS_PANES_KEY))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn set_open_sub_threads_as_panes(&mut self, on: bool) {
        let entry = self.rest.entry(SIDEBAR_GROUP.to_string()).or_insert_with(|| Value::Object(Default::default()));
        if !entry.is_object() {
            *entry = Value::Object(Default::default());
        }
        entry.as_object_mut().expect("object").insert(SUB_THREADS_AS_PANES_KEY.into(), Value::Bool(on));
    }

    pub fn log_activity(&mut self, workspace: &str, text: String, provider: Option<String>) {
        let id = self.activity.first().map_or(1, |e| e.id + 1);
        self.activity.insert(0, ActivityEvent { id, at: std::time::SystemTime::now(), workspace_id: workspace.to_string(), provider, text });
        self.activity.truncate(MAX_ACTIVITY);
    }

    pub fn set_active_workspace(&mut self, id: &str) {
        if id == NO_PROJECT_WORKSPACE_ID {
            return;
        }
        self.active_workspace_id = id.to_string();
        self.focused_pane_id = first_pane(self.active());
        if !self.expanded_workspaces.iter().any(|w| w == id) {
            self.expanded_workspaces.push(id.to_string());
        }
        if let Some(key) = self.workspaces.iter().find(|w| w.id == id).map(recent_where_key) {
            self.touch_recent_where(&key);
        }
    }

    /// Where threads were last started or worked, most recent first: local workspace ids and
    /// `remote:<peer>:<their workspace id>` (see [`recent_where_key`]).
    pub fn recent_where(&self) -> Vec<String> {
        self.rest.get(RECENT_WHERE_KEY).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }

    /// Puts `key` first in [`Self::recent_where`].
    pub fn touch_recent_where(&mut self, key: &str) {
        let mut list = self.recent_where();
        if list.first().map(String::as_str) == Some(key) {
            return;
        }
        list.retain(|k| k != key);
        list.insert(0, key.to_string());
        list.truncate(MAX_RECENT_WHERE);
        self.rest.insert(RECENT_WHERE_KEY.to_string(), serde_json::json!(list));
    }

    /// A state with one workspace, `home` on `~` (as a first launch used to have): for tests
    /// that need a workspace to work in.
    pub fn seed_home_workspace(&mut self) {
        self.hydrated = true;
        let home = new_workspace("home", "~");
        self.active_workspace_id = home.id.clone();
        self.expanded_workspaces = vec![home.id.clone()];
        self.workspaces = vec![home];
    }

    pub fn create_workspace(&mut self, name: &str, root: &str) -> String {
        let ws = new_workspace(name, root);
        let id = ws.id.clone();
        self.workspaces.push(ws);
        self.active_workspace_id = id.clone();
        self.focused_pane_id = None;
        self.expanded_workspaces.push(id.clone());
        id
    }

    pub fn remove_workspace(&mut self, id: &str) {
        self.workspaces.retain(|w| w.id != id);
        self.expanded_workspaces.retain(|w| w != id);
        if self.active_workspace_id == id {
            let next = self.workspaces.iter().find(|w| w.is_user_workspace()).map(|w| w.id.clone()).unwrap_or_default();
            self.active_workspace_id = next;
            self.focused_pane_id = first_pane(self.active());
        }
        self.sync_overview();
    }

    /// Returns the hidden "No project" workspace id (creating it if absent) without changing the
    /// active workspace or expanded list. Chores run in `~` with worktrees disabled.
    pub fn ensure_no_project_workspace(&mut self) -> String {
        if let Some(w) = self.workspaces.iter().find(|w| w.is_no_project()) {
            return w.id.clone();
        }
        self.workspaces.push(Workspace {
            id: NO_PROJECT_WORKSPACE_ID.to_string(),
            name: NO_PROJECT_LABEL.to_string(),
            root_dir: "~".to_string(),
            panes: Vec::new(),
            layout: None,
            zoomed_pane_id: None,
            preset_index: 0,
            use_worktrees: false,
            remote: None,
        });
        NO_PROJECT_WORKSPACE_ID.to_string()
    }

    /// Renames a local user workspace (ignoring empty names or non-user workspaces).
    pub fn rename_workspace(&mut self, id: &str, name: &str) {
        let clean: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
        if clean.is_empty() {
            return;
        }
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id && w.is_user_workspace()) {
            w.name = clean;
        }
    }

    /// The workspace for the folder `root` (the one already there, if any), made without
    /// switching to it: another machine or an agent asked, not the user here.
    pub fn workspace_for_folder(&mut self, root: &str, name: &str) -> String {
        if let Some(w) = self.workspaces.iter().find(|w| w.is_user_workspace() && crate::folders::same_folder(&w.root_dir, root)) {
            return w.id.clone();
        }
        let ws = new_workspace(name, root);
        let id = ws.id.clone();
        self.workspaces.push(ws);
        self.sync_overview();
        id
    }

    /// This machine's workspace with that id or name (any case).
    pub fn workspace_named(&self, key: &str) -> Option<&Workspace> {
        let key = key.trim();
        self.workspaces.iter().filter(|w| w.is_user_workspace()).find(|w| w.id == key).or_else(|| self.workspaces.iter().filter(|w| w.is_user_workspace()).find(|w| w.name.eq_ignore_ascii_case(key)))
    }

    /// The local workspace showing tiles of `peer`'s workspace `workspace`, made (and switched
    /// to) when there's none yet; `name` is what it's called.
    pub fn remote_workspace(&mut self, peer: &str, workspace: &str, name: &str) -> String {
        let want = RemoteWorkspace { peer: peer.to_string(), workspace: workspace.to_string() };
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.remote.as_ref() == Some(&want)) {
            w.name = name.to_string();
            let id = w.id.clone();
            self.set_active_workspace(&id);
            return id;
        }
        let mut ws = new_workspace(name, "");
        ws.use_worktrees = false;
        ws.remote = Some(want);
        let id = ws.id.clone();
        self.workspaces.push(ws);
        self.active_workspace_id = id.clone();
        self.focused_pane_id = None;
        id
    }

    /// Follows a rename on the machine itself (`names`: its workspaces' ids and names): they're
    /// called "name · machine" here. True when one changed.
    pub fn follow_remote_workspace_names(&mut self, peer: &str, names: &[(String, String)]) -> bool {
        let mut changed = false;
        for w in &mut self.workspaces {
            let Some(r) = w.remote.as_ref().filter(|r| r.peer == peer) else { continue };
            let Some((_, name)) = names.iter().find(|(id, name)| *id == r.workspace && !name.is_empty()) else { continue };
            if let Some((old, machine)) = w.name.rsplit_once(" · ")
                && old != name
            {
                w.name = format!("{name} · {machine}");
                changed = true;
            }
        }
        changed
    }

    /// A machine's workspace whose last tile closed goes away.
    fn drop_empty_remote_workspaces(&mut self) {
        let empty: Vec<String> = self.workspaces.iter().filter(|w| w.remote.is_some() && w.panes.iter().all(|p| p.archived)).map(|w| w.id.clone()).collect();
        for id in empty {
            self.remove_workspace(&id);
        }
    }

    pub fn toggle_workspace_expanded(&mut self, id: &str) {
        match self.expanded_workspaces.iter().position(|w| w == id) {
            Some(i) => {
                self.expanded_workspaces.remove(i);
            }
            None => self.expanded_workspaces.push(id.to_string()),
        }
    }

    pub fn focus_pane(&mut self, id: &str) {
        let headless = self.pane(id).is_some_and(|p| p.headless);
        if !headless {
            if self.overview.zoomed_pane_id.as_deref().is_some_and(|z| z != id) {
                self.overview.zoomed_pane_id = Some(id.to_string());
            }
            for w in &mut self.workspaces {
                if w.zoomed_pane_id.as_deref().is_some_and(|z| z != id) && w.panes.iter().any(|p| p.id == id) {
                    w.zoomed_pane_id = Some(id.to_string());
                }
            }
        }
        if let Some(ws_id) = self.workspaces.iter().find(|w| w.panes.iter().any(|p| p.id == id)).map(|w| w.id.clone())
            && ws_id != NO_PROJECT_WORKSPACE_ID
            && self.active_workspace_id != ws_id
        {
            self.active_workspace_id = ws_id.clone();
            if !self.expanded_workspaces.iter().any(|w| w == &ws_id) {
                self.expanded_workspaces.push(ws_id);
            }
        }
        self.focused_pane_id = Some(id.to_string());
        if let Some(p) = self.pane_mut(id) {
            p.unseen = false;
        }
    }

    pub fn add_pane(&mut self, provider: &str, opts: AddPane) -> String {
        if let Some(h) = crate::hooks::get() {
            h.pane_opened(provider, opts.effort.as_deref());
        }
        // A pane asked for with no workspace open (a new terminal on a fresh start) has to run
        // somewhere: that is the one case a workspace for `~` is made, as the user's own action.
        if opts.workspace_id.is_none() && self.active().is_none() {
            self.create_workspace("home", "~");
        }
        let workspace_id = opts.workspace_id.clone().unwrap_or_else(|| self.active_workspace_id.clone());
        let headless = opts.headless;
        let background = headless || workspace_id != self.active_workspace_id;
        let id = new_id("p");
        let model = opts.model.clone().or_else(|| self.agent_models.get(provider).cloned());
        let focused = self.focused_pane_id.clone();
        if !background {
            self.focused_pane_id = Some(id.clone());
            if self.view() == View::Archive {
                self.view = Some(View::Workspace);
            }
        }
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            let wants = opts.existing_worktree.is_none() && provider != "shell" && opts.worktree.unwrap_or(w.use_worktrees);
            let cwd = opts.existing_worktree.as_ref().map(|t| t.path.clone()).or(opts.cwd.clone()).unwrap_or_else(|| w.root_dir.clone());
            w.panes.push(Pane {
                id: id.clone(),
                workspace_id: w.id.clone(),
                provider: provider.to_string(),
                title: w.name.clone(),
                cwd,
                worktree: opts.existing_worktree,
                wants_worktree: wants,
                worktree_branch: opts.worktree_branch.filter(|b| wants && !b.trim().is_empty()),
                task_goal: opts.task_goal,
                resume: opts.resume_session.is_some(),
                session_id: opts.resume_session,
                custom_title: opts.custom_title,
                orchestrator_title: opts.orchestrator_title.map(|t| t.trim().chars().take(60).collect::<String>()).filter(|t| !t.is_empty()),
                race_id: opts.race_id,
                plain: opts.plain,
                prompt: opts.prompt,
                attachments: opts.attachments,
                mode: opts.mode,
                model,
                effort: opts.effort,
                local_only: self.adding_local_only,
                headless,
                parent_pane: opts.parent_pane,
                outside: opts.outside,
                ..Default::default()
            });
            if !headless {
                let target = opts.split_from.or(if background { None } else { focused });
                w.layout = Some(insert_dwindle(w.layout.as_ref(), &id, target.as_deref()));
                w.zoomed_pane_id = None;
            }
        }
        if !headless {
            self.sync_overview();
        }
        id
    }

    /// Promotes a headless sub-thread into a normal tiled pane in its workspace layout.
    /// Returns `true` if the pane existed and was headless.
    pub fn pop_out(&mut self, id: &str) -> bool {
        let active = self.active_workspace_id.clone();
        let in_tiles = self.view() == View::Workspace;
        let focused = self.focused_pane_id.clone();
        let mut changed = false;
        for w in &mut self.workspaces {
            if let Some(p) = w.panes.iter_mut().find(|p| p.id == id && p.headless) {
                p.headless = false;
                if !p.archived {
                    let target = if w.id == active && in_tiles { focused.as_deref() } else { None };
                    w.layout = Some(insert_dwindle(w.layout.as_ref(), id, target));
                    w.zoomed_pane_id = None;
                }
                changed = true;
            }
        }
        if changed {
            if !self.popped_out_panes.iter().any(|p| p == id) {
                self.popped_out_panes.push(id.to_string());
            }
            self.sync_overview();
        }
        changed
    }

    /// Tiles a thread's own agent among its workspace's panes (next to the focused pane while that
    /// workspace's panes show). Unlike [`Self::pop_out`] it stays part of its thread: the Overview
    /// keeps showing the thread's one tile, not a separate one for the pane.
    /// Returns `true` if the pane existed and was headless.
    pub fn tile_thread_pane(&mut self, id: &str) -> bool {
        let active = self.active_workspace_id.clone();
        let in_tiles = self.view() == View::Workspace;
        let focused = self.focused_pane_id.clone();
        let mut changed = false;
        for w in &mut self.workspaces {
            if let Some(p) = w.panes.iter_mut().find(|p| p.id == id && p.headless) {
                p.headless = false;
                if !p.archived {
                    let target = if w.id == active && in_tiles { focused.as_deref() } else { None };
                    w.layout = Some(insert_dwindle(w.layout.as_ref(), id, target));
                    w.zoomed_pane_id = None;
                }
                changed = true;
            }
        }
        if changed {
            self.sync_overview();
        }
        changed
    }

    /// Folds a tiled pane back into a headless sub-thread: removes it from workspace and overview
    /// layouts while keeping it in `Workspace.panes` and running.
    /// Returns `true` if the pane existed and was not headless.
    pub fn fold_back(&mut self, id: &str) -> bool {
        let mut changed = false;
        for w in &mut self.workspaces {
            if let Some(p) = w.panes.iter_mut().find(|p| p.id == id && !p.headless) {
                p.headless = true;
                w.layout = remove_leaf(w.layout.as_ref(), id);
                if w.zoomed_pane_id.as_deref() == Some(id) {
                    w.zoomed_pane_id = None;
                }
                changed = true;
            }
        }
        if changed {
            self.popped_out_panes.retain(|p| p != id);
            self.after_leaving_tiles(id);
            self.sync_overview();
        }
        changed
    }

    fn after_leaving_tiles(&mut self, id: &str) {
        if self.focused_pane_id.as_deref() == Some(id) {
            self.focused_pane_id = self.active().and_then(|w| w.layout.as_ref()).map(|l| leaves(l).last().unwrap().clone());
        }
    }

    pub fn remove_pane(&mut self, id: &str) {
        for w in &mut self.workspaces {
            if w.panes.iter().any(|p| p.id == id) {
                w.panes.retain(|p| p.id != id);
                w.layout = remove_leaf(w.layout.as_ref(), id);
                if w.zoomed_pane_id.as_deref() == Some(id) {
                    w.zoomed_pane_id = None;
                }
            }
        }
        self.popped_out_panes.retain(|p| p != id);
        self.thread_groups.remove(id);
        self.pane_setups.remove(id);
        self.after_leaving_tiles(id);
        self.drop_empty_remote_workspaces();
        self.sync_overview();
    }

    pub fn archive_pane(&mut self, id: &str) {
        for w in &mut self.workspaces {
            if let Some(p) = w.panes.iter_mut().find(|p| p.id == id && !p.archived) {
                p.archived = true;
                w.layout = remove_leaf(w.layout.as_ref(), id);
                if w.zoomed_pane_id.as_deref() == Some(id) {
                    w.zoomed_pane_id = None;
                }
            }
        }
        self.popped_out_panes.retain(|p| p != id);
        self.thread_groups.remove(id);
        if self.view() != View::Archive {
            self.after_leaving_tiles(id);
        }
        self.sync_overview();
    }

    pub fn unarchive_pane(&mut self, id: &str) {
        let active = self.active_workspace_id.clone();
        let in_tiles = self.view() == View::Workspace;
        let focused = self.focused_pane_id.clone();
        for w in &mut self.workspaces {
            if let Some(p) = w.panes.iter_mut().find(|p| p.id == id && p.archived) {
                p.archived = false;
                if !p.headless {
                    let target = if w.id == active && in_tiles { focused.as_deref() } else { None };
                    w.layout = Some(insert_dwindle(w.layout.as_ref(), id, target));
                    w.zoomed_pane_id = None;
                }
            }
        }
        self.sync_overview();
    }

    pub fn rename_pane(&mut self, id: &str, name: &str) {
        let clean: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
        if let Some(p) = self.pane_mut(id) {
            p.custom_title = (!clean.is_empty()).then_some(clean);
        }
    }

    pub fn set_pane_status(&mut self, id: &str, status: AgentStatus, window_focused: bool) {
        let visible = self.looked_at_pane_id() == Some(id) && window_focused;
        let was = self.pane(id).filter(|p| p.race_id.is_some() && p.status != status).map(|p| p.status);
        if let Some(was) = was {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            match progress::next_run_time(self.run_times.get(id).copied(), was, status, now) {
                Some(t) => self.run_times.insert(id.to_string(), t),
                None => self.run_times.remove(id),
            };
        }
        if let Some(p) = self.pane_mut(id) {
            p.status = status;
            p.unseen = !visible && matches!(status, AgentStatus::NeedsInput | AgentStatus::Done | AgentStatus::Error);
        }
    }

    /// The pane the user looks at while the main window has the focus: the selected one, or the one
    /// the selected thread's tile shows.
    pub fn looked_at_pane_id(&self) -> Option<&str> {
        let selected = self.focused_pane_id.as_deref()?;
        Some(self.tile_pane.as_ref().filter(|(tile, _)| tile == selected).map_or(selected, |(_, pane)| pane))
    }

    /// The main window has the focus again: what the selected pane reported meanwhile is on screen
    /// now. `true` if there was something.
    pub fn see_focused_pane(&mut self) -> bool {
        let Some(id) = self.looked_at_pane_id().map(str::to_string) else { return false };
        self.pane_mut(&id).is_some_and(|p| std::mem::take(&mut p.unseen))
    }

    pub fn set_pane_session(&mut self, id: &str, session: &str) {
        let Some(pane) = self.pane(id).filter(|p| p.provider != "shell") else { return };
        let key = session_key(&pane.provider, pane.worktree.as_ref().map_or(&pane.cwd, |t| &t.path));
        if let Some(p) = self.pane_mut(id) {
            p.session_id = Some(session.to_string());
        }
        self.recent_sessions.retain(|(k, _)| *k != key);
        self.recent_sessions.push((key, session.to_string()));
        if self.recent_sessions.len() > MAX_RECENT_SESSIONS {
            let drop = self.recent_sessions.len() - MAX_RECENT_SESSIONS;
            self.recent_sessions.drain(..drop);
        }
    }

    pub fn recent_session(&self, provider: &str, path: &str) -> Option<String> {
        let key = session_key(provider, path);
        let id = self.recent_sessions.iter().find(|(k, _)| *k == key)?.1.clone();
        (!self.all_panes().any(|p| p.session_id.as_deref() == Some(&id))).then_some(id)
    }

    pub fn set_view(&mut self, view: View) {
        let focused_off_tiles = self.focused_pane_id.as_deref().and_then(|id| self.pane(id)).is_some_and(|p| p.archived || p.headless);
        if view != View::Archive && focused_off_tiles {
            self.focused_pane_id = first_pane(self.active());
        }
        // Another view leaves a group's view; the overview itself keeps it (focusing a tile there).
        if self.view.as_ref() != Some(&view) {
            self.active_group = None;
        }
        self.view = Some(view);
    }

    /// The group the overview shows now, if it shows one.
    pub fn group_view(&self) -> Option<&crate::groups::ThreadGroup> {
        if self.view() != View::Overview {
            return None;
        }
        self.thread_groups.get(self.active_group.as_deref()?)
    }

    /// Shows a group's threads side by side (the overview, narrowed to the group).
    pub fn open_group(&mut self, id: &str) {
        if self.thread_groups.get(id).is_none() {
            return;
        }
        self.set_view(View::Overview);
        self.active_group = Some(id.to_string());
        if self.overview.zoomed_pane_id.as_ref().is_some_and(|z| self.thread_groups.get(id).is_some_and(|g| !g.members.contains(z))) {
            self.overview.zoomed_pane_id = None;
        }
    }

    /// The saved layout of what the tiles show: the group's columns, the overview's layout or
    /// the active workspace's. `narrow`: the tile area is narrower than a group of four needs.
    pub fn shown_layout(&self, narrow: bool) -> Option<LayoutNode> {
        if let Some(g) = self.group_view() {
            return g.layout(narrow);
        }
        if self.view() == View::Overview { self.overview.layout.clone() } else { self.active().and_then(|w| w.layout.clone()) }
    }

    /// Picks a theme for its light or dark mode. Following the system stays on, and the theme
    /// only changes when it is the one for the system's current mode; otherwise it takes over.
    pub fn pick_theme(&mut self, id: &str, system_dark: bool) {
        let def = crate::theme::meta(id);
        self.theme_picks.insert(def.mode.clone(), def.id.clone());
        if self.theme_mode != "system" || def.mode == if system_dark { "dark" } else { "light" } {
            self.theme = def.id.clone();
        }
    }

    /// The theme to show when following the system: the pick for its mode, else the current
    /// theme or its counterpart.
    pub fn theme_for_system(&self, system_dark: bool) -> String {
        let want = if system_dark { "dark" } else { "light" };
        if let Some(pick) = self.theme_picks.get(want).filter(|p| crate::theme::meta(p).mode == want) {
            return pick.clone();
        }
        let current = crate::theme::meta(&self.theme);
        if current.mode == want { current.id.clone() } else { current.pair.clone() }
    }

    pub fn set_terminal_font_size(&mut self, size: f64) {
        self.terminal_font_size = (size.clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE) * 2.0).round() / 2.0;
    }

    /// Every tiled session, grouped by workspace, each workspace in its own tile order.
    /// Archived and headless panes are excluded from tile layouts.
    pub fn overview_order(&self) -> Vec<String> {
        self.workspaces
            .iter()
            .flat_map(|w| match &w.layout {
                Some(l) => leaves(l)
                    .into_iter()
                    .filter(|id| w.panes.iter().find(|p| p.id == *id).is_none_or(|p| !p.archived && !p.headless))
                    .collect::<Vec<_>>(),
                None => w.panes.iter().filter(|p| !p.archived && !p.headless).map(|p| p.id.clone()).collect(),
            })
            .collect()
    }

    /// Keeps the overview's tiles in step with the sessions: closed ones leave (others keep their
    /// sizes); when sessions are added it re-tiles with its preset.
    /// When the layout already holds thread tiles (`"thread:*"`), pane-only sync only prunes gone
    /// pane leaves and leaves additions to thread-aware `sync_overview_ids` so custom thread
    /// splits survive restart intact before tasks load.
    pub fn sync_overview(&mut self) {
        let pane_ids = self.overview_order();
        if let Some(tree) = &self.overview.layout {
            let current = leaves(tree);
            if current.iter().any(|id| is_thread_tile_id(id)) {
                let keep: Vec<String> = current
                    .into_iter()
                    .filter(|id| is_thread_tile_id(id) || pane_ids.contains(id))
                    .collect();
                self.sync_overview_ids(&keep);
                return;
            }
        }
        self.sync_overview_ids(&pane_ids);
    }

    /// Reconciles `overview.layout` and `overview.zoomed_pane_id` against an explicit ordered set
    /// of tile ids (thread tile ids and/or standalone pane ids).
    pub fn sync_overview_ids(&mut self, ids: &[String]) {
        let current = self.overview.layout.as_ref().map(leaves).unwrap_or_default();
        if ids.len() == current.len() && ids.iter().all(|id| current.contains(id)) {
            return;
        }
        // Gone tiles leave (the others keep their place and size).
        let kept = current.iter().filter(|id| !ids.contains(id)).fold(self.overview.layout.clone(), |tree, id| remove_leaf(tree.as_ref(), id));
        let added: Vec<&String> = ids.iter().filter(|id| !current.contains(id)).collect();
        let preset = PRESETS[self.overview.preset_index.min(PRESETS.len() - 1)];
        self.overview.layout = match kept {
            // Nothing arranged yet (still the preset's tiling): re-tile with the preset.
            None => build_preset(preset, ids),
            Some(tree) if !added.is_empty() && crate::layout::is_preset_of(&tree, preset) => build_preset(preset, ids),
            // Arranged by the user: new tiles go in without moving the others.
            Some(tree) => Some(added.iter().fold(tree, |tree, id| crate::layout::add_tile(Some(&tree), id))),
        };
        if self.overview.zoomed_pane_id.as_ref().is_some_and(|z| !ids.contains(z)) {
            self.overview.zoomed_pane_id = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_titles() {
        assert_eq!(clean_agent_title("✳ Fix the bug", &["Claude Code"]).as_deref(), Some("Fix the bug"));
        assert_eq!(clean_agent_title("Claude Code", &["Claude Code"]), None);
        assert_eq!(clean_agent_title("C:\\WINDOWS\\system32\\cmd.exe", &[]), None);
        assert_eq!(clean_agent_title("Administrator: C:\\x\\cmd.exe", &[]), None);
        assert_eq!(clean_agent_title("⠂ ⠂", &[]), None);
    }

    #[test]
    fn a_result_in_an_unfocused_window_is_unseen_until_the_window_is_back() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let other = s.add_pane("claude", AddPane::default());
        let selected = s.add_pane("claude", AddPane::default());
        s.focus_pane(&selected);
        let unseen = |s: &AppState| [&selected, &other].map(|id| s.pane(id).unwrap().unseen);

        s.set_pane_status(&selected, AgentStatus::Done, true);
        assert_eq!(unseen(&s), [false, false], "the user is looking at it");
        assert!(!s.see_focused_pane());

        s.set_pane_status(&selected, AgentStatus::Done, false);
        s.set_pane_status(&other, AgentStatus::Done, false);
        assert_eq!(unseen(&s), [true, true], "the user is in another app");
        assert!(s.see_focused_pane());
        assert_eq!(unseen(&s), [false, true], "only the selected pane is looked at");
        assert_eq!(s.pane(&selected).unwrap().status, AgentStatus::Done);
    }

    #[test]
    fn a_selected_thread_tile_counts_as_looking_at_the_pane_it_shows() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let agent = s.add_pane("claude", AddPane::default());
        let sub = s.add_pane("claude", AddPane::default());
        let tile = format!("{THREAD_TILE_PREFIX}t1");
        s.focus_pane(&tile);
        let done_unseen = |s: &mut AppState, id: &str| {
            s.set_pane_status(id, AgentStatus::Done, true);
            s.pane(id).unwrap().unseen
        };
        assert!(done_unseen(&mut s, &agent), "not known to be in the tile");

        s.tile_pane = Some((tile.clone(), agent.clone()));
        assert!(s.see_focused_pane());
        assert!(!done_unseen(&mut s, &agent));
        assert!(done_unseen(&mut s, &sub));

        // The project tab draws a thread under its agent's id, also while a sub-thread is open in it.
        s.focus_pane(&agent);
        s.tile_pane = Some((agent.clone(), sub.clone()));
        assert!(done_unseen(&mut s, &agent));
        assert!(!done_unseen(&mut s, &sub));

        s.focus_pane(&sub);
        assert_eq!(s.looked_at_pane_id(), Some(sub.as_str()));
        s.focus_pane(&tile);
        assert_eq!(s.looked_at_pane_id(), Some(tile.as_str()), "what another tile showed doesn't count");
    }

    #[test]
    fn other_machines_tiles_get_their_own_workspace() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let home = s.active_workspace_id.clone();
        let ws = s.remote_workspace("peer", "w1", "web · server");
        assert_eq!(s.active_workspace_id, ws);
        let tile = s.add_pane("claude", AddPane { workspace_id: Some(ws.clone()), worktree: Some(false), ..Default::default() });
        assert_eq!(s.remote_workspace("peer", "w1", "web · server"), ws, "the same machine workspace is reused");
        assert_eq!(s.workspaces.len(), 2);
        // Kept across a restart.
        let snap = s.snapshot();
        let mut again = AppState::new();
        again.hydrate(snap);
        assert_eq!(again.workspaces.iter().find(|w| w.id == ws).and_then(|w| w.remote.clone()), Some(RemoteWorkspace { peer: "peer".into(), workspace: "w1".into() }));
        // The last tile closing takes it away, back to a local workspace.
        s.remove_pane(&tile);
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.active_workspace_id, home);
    }

    #[test]
    fn empty_snapshot_makes_home() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.workspaces[0].name, "home");
    }

    #[test]
    fn snapshot_round_trips_and_keeps_unknown_settings() {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({
            "workspaces": [{ "id": "w", "name": "n", "rootDir": "/r", "presetIndex": 0, "useWorktrees": true, "zoomedPaneId": null,
                "layout": { "kind": "leaf", "paneId": "p" },
                "panes": [{ "id": "p", "provider": "claude", "title": "t", "cwd": "/c", "sessionId": "abc" }] }],
            "ui": { "theme": "dracula", "voice": { "readback": true } },
        }));
        assert_eq!(s.theme, "dracula");
        assert!(s.workspaces[0].panes[0].resume);
        let out = s.snapshot();
        assert_eq!(out["ui"]["voice"]["readback"], true);
        assert_eq!(out["workspaces"][0]["rootDir"], "/r");
        assert_eq!(out["workspaces"][0]["panes"][0]["sessionId"], "abc");
        assert!(out["workspaces"][0]["panes"][0].get("status").is_none());
    }

    #[test]
    fn remote_tiles_survive_the_store() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let id = s.add_pane("claude", AddPane { cwd: Some(String::new()), ..Default::default() });
        s.pane_mut(&id).unwrap().remote = Some(RemoteRef { peer: "srv".into(), pane: "p-1".into(), machine: "box".into(), parent: None, told: None });
        let mut out = s.snapshot();
        // The store's panes table keeps no `remote`.
        for p in out["workspaces"][0]["panes"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().remove("remote");
        }
        let mut back = AppState::new();
        back.hydrate(out);
        assert_eq!(back.pane(&id).unwrap().remote.as_ref().map(|r| r.pane.as_str()), Some("p-1"));
    }

    #[test]
    fn local_only_panes_survive_the_store_and_hide_their_prompt_from_cloud_agents() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let cloud = s.add_pane("claude", AddPane { prompt: Some("fix the login".into()), ..Default::default() });
        s.adding_local_only = true;
        let local = s.add_pane("winfer", AddPane { prompt: Some("my diagnosis".into()), ..Default::default() });
        s.adding_local_only = false;
        let of = |s: &AppState, id: &str| s.pane(id).unwrap().clone();
        assert!(of(&s, &local).local_only && !of(&s, &cloud).local_only);
        assert!(!s.cloud_label(&of(&s, &local)).contains("diagnosis"));
        assert!(s.pane_label(&of(&s, &local)).contains("diagnosis"), "the user still sees it");
        assert!(s.cloud_label(&of(&s, &cloud)).contains("login"));
        let mut out = s.snapshot();
        // The store's panes table keeps no `localOnly`.
        for p in out["workspaces"][0]["panes"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().remove("localOnly");
        }
        let mut back = AppState::new();
        back.hydrate(out);
        assert!(of(&back, &local).local_only && !of(&back, &cloud).local_only);
    }

    #[test]
    fn panes_add_and_remove() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let a = s.add_pane("shell", AddPane::default());
        let b = s.add_pane("shell", AddPane::default());
        assert_eq!(s.focused_pane_id.as_ref(), Some(&b));
        assert_eq!(s.overview.layout.as_ref().map(leaves).unwrap().len(), 2);
        s.remove_pane(&b);
        assert_eq!(s.focused_pane_id.as_ref(), Some(&a));
        s.archive_pane(&a);
        assert!(s.active().unwrap().layout.is_none());
        s.unarchive_pane(&a);
        assert!(s.active().unwrap().layout.is_some());
    }

    #[test]
    fn session_keys_expand_home() {
        let home = home();
        assert_eq!(session_key("claude", "~/x/"), format!("claude:{home}/x"));
    }

    #[test]
    fn focus_pane_switches_to_panes_workspace() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws_a = s.active_workspace_id.clone();
        let pane_a = s.add_pane("claude", AddPane::default());
        let ws_b = s.create_workspace("other", "/tmp/other");
        let pane_b = s.add_pane("claude", AddPane::default());
        s.expanded_workspaces.retain(|w| w != &ws_a);
        s.set_view(View::Overview);
        assert_eq!(s.active_workspace_id, ws_b);
        assert_eq!(s.focused_pane_id.as_deref(), Some(pane_b.as_str()));

        s.focus_pane(&pane_a);
        assert_eq!(s.active_workspace_id, ws_a);
        assert_eq!(s.focused_pane_id.as_deref(), Some(pane_a.as_str()));
        assert_eq!(s.view(), View::Overview);
        assert!(s.expanded_workspaces.contains(&ws_a));

        s.focus_pane(&pane_b);
        assert_eq!(s.active_workspace_id, ws_b);
        assert_eq!(s.focused_pane_id.as_deref(), Some(pane_b.as_str()));
    }

    #[test]
    fn an_orchestrators_name_wins_only_when_grouped_by_task() {
        let mut s = AppState::new();
        let pane = Pane { id: "p1".into(), provider: "claude".into(), session_id: Some("s1".into()), orchestrator_title: Some("CSV export API".into()), ..Default::default() };
        s.session_titles.insert("s1".into(), "Add CSV export endpoint".into());
        // Grouped by task (the default): the orchestrator's name.
        assert!(s.groups_by_task());
        assert_eq!(s.pane_label(&pane), "CSV export API");
        // The user's own name beats it.
        let renamed = Pane { custom_title: Some("mine".into()), ..pane.clone() };
        assert_eq!(s.pane_label(&renamed), "mine");
        // Grouped by agent: smart naming, the orchestrator's name only as a fallback.
        s.rest.insert(SIDEBAR_GROUP.into(), serde_json::json!({ "grouping": "agents" }));
        assert!(!s.groups_by_task());
        assert_eq!(s.pane_label(&pane), "Add CSV export endpoint");
        let unnamed = Pane { session_id: None, ..pane };
        assert_eq!(s.pane_label(&unnamed), "CSV export API");
    }

    #[test]
    fn auto_settle_settings_and_marks_default_for_old_saves_and_round_trip() {
        let mut old = AppState::new();
        old.hydrate(serde_json::json!({ "workspaces": [Workspace { id: "w".into(), ..Default::default() }], "ui": {} }));
        assert!(old.auto_settle && old.auto_settle_hours == 24 && old.thread_marks.0.is_empty());

        let mut s = AppState::new();
        s.hydrate(serde_json::json!({
            "workspaces": [Workspace { id: "w".into(), ..Default::default() }],
            "ui": { "autoSettle": false, "autoSettleHours": 72, "threadMarks": { "task:a": { "last": 5, "settled": { "auto": true } } } }
        }));
        assert!(!s.auto_settle && s.auto_settle_hours == 72);
        assert_eq!(s.thread_marks.settled("task:a"), Some(crate::settle::Settled { auto: true }));
        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert!(!back.auto_settle && back.auto_settle_hours == 72 && back.thread_marks == s.thread_marks);
    }

    #[test]
    fn browser_settings_defaults_clamping_and_roundtrip() {
        let mut s = AppState::new();
        let def = s.browser_settings();
        assert_eq!(def, BrowserSettings::default());
        assert_eq!(def.quality, 80);
        assert_eq!(def.max_fps, 0);
        assert_eq!(def.scale, 0.0);
        assert_eq!(def.remote_quality, None);
        assert!(def.hardware_acceleration);
        assert_eq!(def.effective_scale(2.0, false), 2.0);
        assert_eq!(def.effective_scale(1.0, true), 2.0);

        s.hydrate(serde_json::json!({
            "workspaces": [Workspace { id: "w".into(), ..Default::default() }],
            "ui": {
                "browser": {
                    "quality": 99,
                    "maxFps": 30,
                    "scale": 1.5,
                    "remoteQuality": 10,
                    "hardwareAcceleration": false
                }
            }
        }));
        let cfg = s.browser_settings();
        assert_eq!(cfg.quality, 95);
        assert_eq!(cfg.max_fps, 30);
        assert_eq!(cfg.scale, 1.5);
        assert_eq!(cfg.remote_quality, Some(20));
        assert!(!cfg.hardware_acceleration);
        assert_eq!(cfg.effective_scale(2.0, true), 1.5);
        assert!(!winfer_backend::browser::chrome::hardware_acceleration());

        // Round-trips through snapshot -> hydrate.
        let snap = s.snapshot();
        let mut back = AppState::new();
        back.hydrate(snap);
        assert_eq!(back.browser_settings(), cfg);

        // Restore global GPU flag for other tests.
        winfer_backend::browser::chrome::set_hardware_acceleration(true);
    }

    #[test]
    fn headless_pane_excluded_from_layouts_and_does_not_steal_focus_or_unzoom() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let tiled = s.add_pane("claude", AddPane::default());
        s.active_mut().unwrap().zoomed_pane_id = Some(tiled.clone());
        s.set_view(View::Home);

        let sub = s.add_pane("winfer", AddPane { headless: true, prompt: Some("subtask".into()), ..Default::default() });
        assert!(s.pane(&sub).unwrap().headless);
        assert_eq!(s.active().unwrap().panes.len(), 2);
        // Must not enter workspace layout or overview layout.
        assert_eq!(s.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec![tiled.clone()]);
        assert_eq!(s.overview_order(), vec![tiled.clone()]);
        assert_eq!(s.overview.layout.as_ref().map(leaves).unwrap(), vec![tiled.clone()]);
        // Must not steal focus, un-zoom, or change view.
        assert_eq!(s.focused_pane_id.as_deref(), Some(tiled.as_str()));
        assert_eq!(s.active().unwrap().zoomed_pane_id.as_deref(), Some(tiled.as_str()));
        assert_eq!(s.view(), View::Home);
    }

    #[test]
    fn headless_only_workspace_has_empty_layout_and_overview() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        s.set_view(View::Archive);
        let sub = s.add_pane("winfer", AddPane { headless: true, ..Default::default() });
        assert!(s.pane(&sub).unwrap().headless);
        assert!(s.active().unwrap().layout.is_none());
        assert!(s.overview_order().is_empty());
        assert!(s.overview.layout.is_none());
        assert_eq!(s.view(), View::Archive);
        assert!(s.focused_pane_id.is_none());
    }

    #[test]
    fn headless_persists_across_store_roundtrip_and_old_state_loads_tiled() {
        // Old saved state without `headless` or `headlessPanes` loads tiled.
        let mut old = AppState::new();
        old.hydrate(serde_json::json!({
            "workspaces": [{
                "id": "w1", "name": "app", "rootDir": "/app", "presetIndex": 0, "useWorktrees": true,
                "layout": { "kind": "leaf", "paneId": "p1" },
                "panes": [{ "id": "p1", "provider": "claude", "title": "app", "cwd": "/app" }]
            }],
            "ui": {}
        }));
        assert!(!old.pane("p1").unwrap().headless);
        assert_eq!(old.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec!["p1"]);
        assert_eq!(old.overview_order(), vec!["p1"]);

        // Add a headless pane and round-trip through snapshot(), simulating SQLite store dropping `headless` column.
        let sub = old.add_pane("winfer", AddPane { headless: true, ..Default::default() });
        let mut snap = old.snapshot();
        assert_eq!(snap["workspaces"][0]["panes"][1]["headless"], true);
        assert!(snap["workspaces"][0]["panes"][0].get("headless").is_none(), "false is skipped");
        for p in snap["workspaces"][0]["panes"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().remove("headless");
        }
        let mut restored = AppState::new();
        restored.hydrate(snap);
        assert!(!restored.pane("p1").unwrap().headless);
        assert!(restored.pane(&sub).unwrap().headless);
        assert_eq!(restored.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec!["p1"]);
        assert_eq!(restored.overview_order(), vec!["p1"]);
    }

    #[test]
    fn pop_out_fold_back_archive_and_remove_headless() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let t1 = s.add_pane("claude", AddPane::default());
        let sub = s.add_pane("winfer", AddPane { headless: true, ..Default::default() });

        // Pop out inserts into layout and overview.
        assert!(s.pop_out(&sub));
        assert!(!s.pop_out(&sub), "second pop_out is a no-op");
        assert!(!s.pane(&sub).unwrap().headless);
        assert_eq!(s.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec![t1.clone(), sub.clone()]);
        assert_eq!(s.overview_order(), vec![t1.clone(), sub.clone()]);

        // Focus & zoom the popped-out pane, then fold back: removes from layout, clears zoom, moves focus.
        s.focus_pane(&sub);
        s.active_mut().unwrap().zoomed_pane_id = Some(sub.clone());
        assert!(s.fold_back(&sub));
        assert!(!s.fold_back(&sub), "second fold_back is a no-op");
        assert!(s.pane(&sub).unwrap().headless);
        assert_eq!(s.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec![t1.clone()]);
        assert_eq!(s.overview_order(), vec![t1.clone()]);
        assert!(s.active().unwrap().zoomed_pane_id.is_none());
        assert_eq!(s.focused_pane_id.as_deref(), Some(t1.as_str()));

        // Archiving and unarchiving a headless pane keeps it out of tile layouts.
        s.archive_pane(&sub);
        assert!(s.pane(&sub).unwrap().archived);
        assert!(s.pane(&sub).unwrap().headless);
        assert_eq!(s.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec![t1.clone()]);
        s.unarchive_pane(&sub);
        assert!(!s.pane(&sub).unwrap().archived);
        assert!(s.pane(&sub).unwrap().headless);
        assert_eq!(s.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec![t1.clone()]);
        assert_eq!(s.overview_order(), vec![t1.clone()]);

        // Removing a headless pane leaves tiled panes untouched.
        s.remove_pane(&sub);
        assert!(s.pane(&sub).is_none());
        assert_eq!(s.active().unwrap().layout.as_ref().map(leaves).unwrap(), vec![t1]);
    }

    #[test]
    fn ordered_panes_is_tiled_then_headless_then_archived() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let t1 = s.add_pane("claude", AddPane::default());
        let h1 = s.add_pane("winfer", AddPane { headless: true, ..Default::default() });
        let arch = s.add_pane("codex", AddPane::default());
        s.archive_pane(&arch);
        let t2 = s.add_pane("shell", AddPane::default());
        let h2 = s.add_pane("winfer", AddPane { headless: true, ..Default::default() });

        let ws = s.active().unwrap();
        assert_eq!(ws.ordered_pane_ids(), vec![t1, t2, h1, h2, arch]);
    }

    #[test]
    fn thread_grouping_and_sub_threads_as_panes_preferences() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Lifecycle);
        assert!(!s.open_sub_threads_as_panes());

        // Legacy `grouping` values ("tasks" / "agents") are read safely without breaking.
        s.rest.insert(SIDEBAR_GROUP.into(), serde_json::json!({ "grouping": "agents" }));
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Lifecycle);
        assert!(!s.groups_by_task());
        s.rest.insert(SIDEBAR_GROUP.into(), serde_json::json!({ "grouping": "tasks" }));
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Lifecycle);
        assert!(s.groups_by_task());

        // Writing new preferences persists across snapshot -> hydrate and leaves legacy key intact.
        ThreadGrouping::Workspace.write(&mut s);
        s.set_open_sub_threads_as_panes(true);
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Workspace);
        assert!(s.open_sub_threads_as_panes());
        assert!(s.groups_by_task());

        let snap = s.snapshot();
        let mut back = AppState::new();
        back.hydrate(snap);
        assert_eq!(ThreadGrouping::read(&back), ThreadGrouping::Workspace);
        assert!(back.open_sub_threads_as_panes());
        assert_eq!(ThreadGrouping::Workspace.other(), ThreadGrouping::Lifecycle);
        assert!(is_task_title("Task 3 · Fix auth"));
        assert!(is_task_title("Task · Quick fix"));
        assert!(!is_task_title("Fix Task 3"));
    }

    #[test]
    fn no_project_workspace_and_rename_workspace() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let main_id = s.workspaces[0].id.clone();
        s.rename_workspace(&main_id, "  my   project  ");
        assert_eq!(s.workspaces[0].name, "my project");

        let np = s.ensure_no_project_workspace();
        assert_eq!(np, NO_PROJECT_WORKSPACE_ID);
        assert_eq!(s.active_workspace_id, main_id);
        assert_eq!(s.workspaces.iter().filter(|w| w.is_user_workspace()).count(), 1);
        // Renaming no-project is ignored.
        s.rename_workspace(&np, "hacked");
        assert_eq!(s.workspaces.iter().find(|w| w.is_no_project()).unwrap().name, NO_PROJECT_LABEL);

        // Removing the only user workspace leaves none (no "home" is made up) and never
        // activates no-project, which stays hidden.
        s.remove_workspace(&main_id);
        assert!(s.active().is_none());
        assert!(s.workspaces.iter().all(|w| !w.is_user_workspace()));
        assert!(s.workspaces.iter().any(|w| w.is_no_project()));
        assert!(s.focused_pane_id.is_none());
    }

    #[test]
    fn no_workspace_is_made_up_and_a_pane_without_one_makes_home_on_demand() {
        // A first launch.
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [], "ui": null }));
        assert!(s.workspaces.is_empty() && s.active().is_none() && s.active_workspace_id.is_empty());
        // It survives a restart as nothing, too.
        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert!(back.workspaces.is_empty() && back.active().is_none());
        // "No project" threads work without any workspace.
        let np = back.ensure_no_project_workspace();
        let chore = back.add_pane("winfer", AddPane { workspace_id: Some(np), headless: true, ..Default::default() });
        assert!(back.pane(&chore).is_some());
        assert!(back.workspaces.iter().all(|w| !w.is_user_workspace()), "still no workspace of the user's");
        // Only a pane asked for with nowhere to run opens `~` as a workspace.
        let shell = back.add_pane("shell", AddPane::default());
        assert!(back.pane(&shell).is_some());
        let home = back.active().expect("home made for it");
        assert_eq!((home.name.as_str(), home.root_dir.as_str()), ("home", "~"));
        // Closing the last workspace and restarting leaves none again.
        let id = back.active_workspace_id.clone();
        back.remove_workspace(&id);
        let mut again = AppState::new();
        again.hydrate(back.snapshot());
        assert!(again.workspaces.iter().all(|w| !w.is_user_workspace()) && again.active().is_none());
        assert!(again.workspaces.iter().any(|w| w.is_no_project()), "its chores stay");
    }

    #[test]
    fn a_saved_home_workspace_stays_and_only_no_project_saved_leaves_none() {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [{ "id": "w-home", "name": "home", "rootDir": "~", "panes": [] }], "ui": null }));
        assert_eq!(s.active_workspace_id, "w-home", "a workspace the user has is kept");
        let mut only_np = AppState::new();
        only_np.hydrate(serde_json::json!({ "workspaces": [{ "id": NO_PROJECT_WORKSPACE_ID, "name": "x", "rootDir": "~", "panes": [] }], "ui": null }));
        assert!(only_np.active().is_none() && only_np.focused_pane_id.is_none());
        assert!(only_np.workspaces.iter().all(|w| !w.is_user_workspace()));
    }

    #[test]
    fn no_project_workspace_never_becomes_active_or_expanded_after_restart() {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({
            "workspaces": [{
                "id": NO_PROJECT_WORKSPACE_ID,
                "name": "tampered",
                "rootDir": "~",
                "presetIndex": 0,
                "useWorktrees": true,
                "panes": [
                    { "id": "chore-1", "provider": "winfer", "title": "chore", "cwd": "~", "headless": true }
                ],
                "layout": null
            }],
            "remoteWorkspaces": [{
                "id": "rws-1",
                "name": "api · mac-studio",
                "rootDir": "",
                "presetIndex": 0,
                "useWorktrees": true,
                "panes": [],
                "layout": null,
                "remote": { "peer": "p1", "workspace": "w1", "machine": "mac-studio" }
            }],
            "ui": {
                "activeWorkspaceId": NO_PROJECT_WORKSPACE_ID,
                "expandedWorkspaces": [NO_PROJECT_WORKSPACE_ID]
            }
        }));

        // No workspace is made up for it; no-project and remote ones are never active.
        assert!(s.active().is_none());
        assert!(!s.expanded_workspaces.contains(&NO_PROJECT_WORKSPACE_ID.to_string()));

        // No-project metadata is normalized and its pane survives.
        let np = s.workspaces.iter().find(|w| w.is_no_project()).unwrap();
        assert_eq!(np.name, NO_PROJECT_LABEL);
        assert!(!np.use_worktrees);
        assert!(np.remote.is_none());
        assert!(s.pane("chore-1").is_some_and(|p| p.headless));

        // Focusing a pane inside no-project or calling set_active_workspace must never activate or expand no-project.
        let real_active = s.active_workspace_id.clone();
        s.set_active_workspace(NO_PROJECT_WORKSPACE_ID);
        assert_eq!(s.active_workspace_id, real_active);
        assert!(!s.expanded_workspaces.contains(&NO_PROJECT_WORKSPACE_ID.to_string()));
        s.focus_pane("chore-1");
        assert_eq!(s.active_workspace_id, real_active);
        assert_eq!(s.focused_pane_id.as_deref(), Some("chore-1"));
        assert!(!s.expanded_workspaces.contains(&NO_PROJECT_WORKSPACE_ID.to_string()));
    }

    #[test]
    fn old_and_thread_overview_layouts_load_and_sync_cleanly() {
        // 1. Old persisted pane-only overviewLayout loads without breaking and keeps custom split sizes.
        let mut old = AppState::new();
        old.hydrate(serde_json::json!({
            "workspaces": [{
                "id": "w1",
                "name": "winfer",
                "rootDir": "/tmp",
                "presetIndex": 0,
                "useWorktrees": true,
                "panes": [
                    { "id": "p1", "provider": "shell", "title": "shell", "cwd": "/tmp" },
                    { "id": "p2", "provider": "claude", "title": "claude", "cwd": "/tmp" }
                ],
                "layout": {
                    "kind": "split", "dir": "row", "sizes": [0.5, 0.5],
                    "children": [{ "kind": "leaf", "paneId": "p1" }, { "kind": "leaf", "paneId": "p2" }]
                }
            }],
            "ui": {
                "view": "overview",
                "overviewLayout": {
                    "kind": "split", "dir": "row", "sizes": [0.3, 0.7],
                    "children": [
                        { "kind": "leaf", "paneId": "p1" },
                        { "kind": "leaf", "paneId": "p2" }
                    ]
                }
            }
        }));
        assert_eq!(old.view(), View::Overview);
        match old.overview.layout.as_ref().unwrap() {
            LayoutNode::Split { sizes, .. } => assert_eq!(sizes, &[0.3, 0.7]),
            other => panic!("expected preserved split, got {other:?}"),
        }

        // 2. When thread-aware sync replaces pane p2 with thread:t1, stale pane leaves are replaced cleanly.
        old.sync_overview_ids(&["thread:t1".into(), "p1".into()]);
        assert_eq!(leaves(old.overview.layout.as_ref().unwrap()), vec!["thread:t1", "p1"]);

        // 3. Thread-tile splits survive snapshot -> hydrate intact before tasks load.
        old.overview.layout = Some(LayoutNode::Split {
            dir: crate::layout::SplitDir::Row,
            children: vec![
                LayoutNode::Leaf { pane_id: "thread:t1".into() },
                LayoutNode::Leaf { pane_id: "p1".into() },
            ],
            sizes: vec![0.65, 0.35],
        });
        let snap = old.snapshot();
        let mut restored = AppState::new();
        restored.hydrate(snap);
        match restored.overview.layout.as_ref().unwrap() {
            LayoutNode::Split { sizes, .. } => assert_eq!(sizes, &[0.65, 0.35]),
            other => panic!("expected preserved thread split across hydrate, got {other:?}"),
        }

        // 4. Closing a thread removes only its leaf and clears stale zoom.
        restored.overview.zoomed_pane_id = Some("thread:t1".into());
        restored.sync_overview_ids(&["p1".into()]);
        assert_eq!(leaves(restored.overview.layout.as_ref().unwrap()), vec!["p1"]);
        assert_eq!(restored.overview.zoomed_pane_id, None);
    }

    #[test]
    fn popped_out_panes_track_pop_out_and_fold_back() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let sub = s.add_pane("winfer", AddPane { headless: true, ..Default::default() });
        assert!(s.popped_out_panes.is_empty());

        assert!(s.pop_out(&sub));
        assert_eq!(s.popped_out_panes, vec![sub.clone()]);

        let snap = s.snapshot();
        let mut back = AppState::new();
        back.hydrate(snap);
        assert_eq!(back.popped_out_panes, vec![sub.clone()]);

        assert!(back.fold_back(&sub));
        assert!(back.popped_out_panes.is_empty());
    }

    #[test]
    fn popped_panels_persist_and_show_raises_their_window() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        s.popped_panels = vec![SidePanel::Terminal, SidePanel::Viewer];

        // A popped-out module is raised in its window; the side panel stays as it was.
        s.show_side_panel(SidePanel::Viewer);
        assert_eq!(s.raise_panel, Some(SidePanel::Viewer));
        assert!(!s.browser_open);
        // One still docked opens in the side panel.
        s.show_side_panel(SidePanel::Device);
        assert_eq!((s.side_panel(), s.browser_open), (SidePanel::Device, true));

        let mut snap = s.snapshot();
        assert_eq!(snap["ui"]["poppedPanels"], serde_json::json!(["terminal", "viewer"]));
        let mut back = AppState::new();
        back.hydrate(snap.clone());
        assert_eq!(back.popped_panels, vec![SidePanel::Terminal, SidePanel::Viewer]);
        assert_eq!(back.raise_panel, None);
        assert!(!back.rest.contains_key("poppedPanels"), "owned, not kept as an unknown setting");

        // Unknown names and repeats are dropped.
        snap["ui"]["poppedPanels"] = serde_json::json!(["browser", "nope", "browser", "device"]);
        let mut odd = AppState::new();
        odd.hydrate(snap);
        assert_eq!(odd.popped_panels, vec![SidePanel::Browser, SidePanel::Device]);
    }

    #[test]
    fn an_arranged_overview_keeps_its_layout_and_both_layouts_survive_a_restart() {
        use crate::layout::{DropSide, move_pane, path_to};
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [Workspace { id: "w".into(), ..Default::default() }], "ui": {} }));
        let ids = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        s.sync_overview_ids(&ids(&["thread:a", "thread:b"]));
        // Untouched: a new tile re-tiles with the preset.
        s.sync_overview_ids(&ids(&["thread:a", "thread:b", "thread:s"]));
        assert!(crate::layout::is_preset_of(s.overview.layout.as_ref().unwrap(), PRESETS[s.overview.preset_index]));
        // Arranged: b under a, s beside them.
        let arranged = move_pane(s.overview.layout.as_ref().unwrap(), "thread:b", "thread:a", DropSide::Bottom);
        s.overview.layout = Some(arranged.clone());
        s.sync_overview_ids(&ids(&["thread:a", "thread:b", "thread:s", "thread:c"]));
        let tree = s.overview.layout.clone().unwrap();
        assert_eq!(crate::layout::remove_leaf(Some(&tree), "thread:c"), Some(arranged), "the others stay where they were");
        // A group arranged top/bottom.
        let g = s.thread_groups.join("thread:b", "thread:a").unwrap();
        assert!(s.thread_groups.move_member("thread:b", "thread:a", DropSide::Bottom, false));
        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert_eq!(back.overview.layout, s.overview.layout);
        assert_eq!(back.thread_groups, s.thread_groups);
        let shown = back.thread_groups.get(&g).unwrap().layout(false).unwrap();
        assert_eq!(path_to(&shown, "thread:b"), Some(vec![1]));
    }

    #[test]
    fn start_and_workspace_views_round_trip_and_winfer_starts_on_the_start_page() {
        for v in [View::Start, View::Workspace, View::Home, View::Overview, View::Archive, View::Page("p".into())] {
            assert_eq!(View::parse(&v.name()), v);
        }
        // Older saves name only the pane view; unknown names fall back to it.
        assert_eq!(View::parse("workspace"), View::Workspace);
        assert_eq!(View::parse(""), View::Workspace);
        assert_eq!(AppState::new().view(), View::Start);
    }

    #[test]
    fn thread_groups_persist_show_in_the_overview_and_lose_closed_panes() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let a = s.add_pane("shell", AddPane::default());
        let b = s.add_pane("shell", AddPane::default());
        let c = s.add_pane("shell", AddPane::default());
        let group = s.thread_groups.join(&b, &a).unwrap();
        s.thread_groups.join("thread:t1", &a).unwrap();
        s.thread_groups.join(&c, &a).unwrap();
        s.open_group(&group);
        assert_eq!(s.view(), View::Overview);
        assert_eq!(s.shown_layout(false).as_ref().map(leaves), Some(vec![a.clone(), b.clone(), "thread:t1".into(), c.clone()]));

        // Restart: the group and its view come back.
        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert_eq!(back.thread_groups, s.thread_groups);
        assert_eq!(back.group_view().map(|g| g.id.clone()), Some(group.clone()));

        // Closing a member takes it out; the overview itself keeps the group view.
        back.remove_pane(&b);
        assert_eq!(back.thread_groups.get(&group).unwrap().members, vec![a.clone(), "thread:t1".into(), c.clone()]);
        back.set_view(View::Overview);
        assert!(back.group_view().is_some());
        // Leaving the overview leaves the group's view, the group stays.
        back.set_view(View::Workspace);
        assert!(back.group_view().is_none() && back.active_group.is_none());
        assert_eq!(back.shown_layout(false), back.active().and_then(|w| w.layout.clone()));
        back.remove_pane(&a);
        back.remove_pane(&c);
        assert!(back.thread_groups.is_empty(), "a group of one dissolves");
    }

    #[test]
    fn a_named_worktree_branch_is_kept_only_for_a_pane_that_wants_a_worktree() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let named = s.add_pane("winfer", AddPane { worktree: Some(true), worktree_branch: Some("feature/x".into()), ..Default::default() });
        assert_eq!(s.pane(&named).unwrap().worktree_branch.as_deref(), Some("feature/x"));
        let shared = s.add_pane("winfer", AddPane { worktree: Some(false), worktree_branch: Some("feature/y".into()), ..Default::default() });
        assert_eq!(s.pane(&shared).unwrap().worktree_branch, None);
        let blank = s.add_pane("winfer", AddPane { worktree: Some(true), worktree_branch: Some("  ".into()), ..Default::default() });
        assert_eq!(s.pane(&blank).unwrap().worktree_branch, None);
    }

    #[test]
    fn pane_setups_persist_and_mark_interrupted_on_restart() {
        use crate::setup::{SetupPhase, SetupStepId, ThreadSetup};

        let mut s = AppState::new();
        s.seed_home_workspace();
        let pid = s.add_pane("winfer", AddPane { worktree: Some(true), ..Default::default() });
        let mut setup = ThreadSetup::new_worktree("/repo", 100);
        setup.start_step(SetupStepId::CheckoutFiles, 150);
        s.pane_setups.insert(pid.clone(), setup);

        let snap = s.snapshot();
        let mut restored = AppState::new();
        restored.hydrate(snap);

        let rsetup = restored.pane_setups.get(&pid).expect("setup persisted");
        assert_eq!(rsetup.phase, SetupPhase::Interrupted);
        assert!(rsetup.blocks_auto_spawn());
        let pane = restored.pane(&pid).unwrap();
        assert!(!pane.resume, "interrupted setup must not pretend to resume a session");
        assert!(pane.wants_worktree, "worktree setup without a worktree preserves wants_worktree");

        restored.remove_pane(&pid);
        assert!(!restored.pane_setups.contains_key(&pid));
    }
}

#[cfg(test)]
mod default_ui_tests {
    #[test]
    fn a_fresh_install_has_the_real_defaults() {
        let ui = super::AppState::default_ui();
        assert_eq!(ui["theme"], "dark");
        assert!(ui["sidebarWidth"].as_f64().is_some_and(|w| w > 0.0));
        assert!(ui["terminalFontSize"].as_f64().is_some_and(|w| w > 0.0));
    }
}
