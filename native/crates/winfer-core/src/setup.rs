//! Initial worktree and thread setup progress: state machine, real setup-script execution,
//! bounded step output, restart recovery, and safe cancel/retry planning.
//!
//! Shared by both the desktop GPUI app (`winfer-app`) and the headless remote daemon (`winferd`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use winfer_backend::env::{login_env, no_window};
use winfer_backend::worktree::{CleanupReport, SafeCleanupTarget, safe_cleanup_created};

/// Per-step raw output cap so `Details` and persisted state stay bounded.
pub const MAX_STEP_OUTPUT_BYTES: usize = 16 * 1024;
pub const MAX_STEP_OUTPUT_LINES: usize = 200;
const TRUNCATED_PREFIX: &str = "(earlier output truncated)\n";
const SETUP_SCRIPT_TIMEOUT: Duration = Duration::from_secs(300);
const WORKTREE_HOOK_TIMEOUT: Duration = Duration::from_secs(60);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupKind {
    Worktree,
    Direct,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupStepId {
    FetchBase,
    CheckoutFiles,
    InitSubmodules,
    RunSetupScript,
    StartAgent,
}

impl SetupStepId {
    pub fn label(self) -> &'static str {
        match self {
            Self::FetchBase => "Fetch base branch",
            Self::CheckoutFiles => "Check out files",
            Self::InitSubmodules => "Init submodules",
            Self::RunSetupScript => "Run setup script",
            Self::StartAgent => "Start agent",
        }
    }

    /// Order index within a worktree setup pipeline.
    pub fn order(self) -> usize {
        match self {
            Self::FetchBase => 0,
            Self::CheckoutFiles => 1,
            Self::InitSubmodules => 2,
            Self::RunSetupScript => 3,
            Self::StartAgent => 4,
        }
    }

    pub fn next_worktree_step(self) -> Option<Self> {
        match self {
            Self::FetchBase => Some(Self::CheckoutFiles),
            Self::CheckoutFiles => Some(Self::InitSubmodules),
            Self::InitSubmodules => Some(Self::RunSetupScript),
            Self::RunSetupScript => Some(Self::StartAgent),
            Self::StartAgent => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum StepStatus {
    Pending,
    Running {
        started_ms: u64,
    },
    Done {
        duration_ms: u64,
    },
    /// Right-aligned muted reason, e.g. `"none"` (no submodules) or `"skipped"` (no setup script).
    Skipped {
        reason: String,
    },
    Failed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        error: String,
    },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStep {
    pub id: SetupStepId,
    pub label: String,
    pub status: StepStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_truncated: bool,
}

impl SetupStep {
    pub fn pending(id: SetupStepId) -> Self {
        Self {
            id,
            label: id.label().to_string(),
            status: StepStatus::Pending,
            output: String::new(),
            output_truncated: false,
        }
    }

    /// Right-aligned muted result string for this step (`"758ms"`, `"1.2s"`, `"none"`, `"skipped"`).
    pub fn result_text(&self) -> Option<String> {
        match &self.status {
            StepStatus::Done { duration_ms } => Some(format_duration(*duration_ms)),
            StepStatus::Skipped { reason } => Some(reason.clone()),
            StepStatus::Failed { duration_ms: Some(ms), .. } => Some(format_duration(*ms)),
            StepStatus::Cancelled => Some("cancelled".into()),
            StepStatus::Pending | StepStatus::Running { .. } | StepStatus::Failed { duration_ms: None, .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupPhase {
    Running,
    Done,
    Failed,
    Interrupted,
    Cancelled,
}

/// Ownership proof of the worktree/branch created during THIS setup run, so Cancel and
/// from-scratch Retry never remove anything that already existed or has commits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedWorktree {
    pub repo: String,
    pub path: String,
    pub branch: String,
    pub base: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_head: Option<String>,
    #[serde(default)]
    pub created_branch: bool,
    #[serde(default)]
    pub created_worktree: bool,
}

impl CreatedWorktree {
    pub fn as_cleanup_target(&self) -> SafeCleanupTarget {
        SafeCleanupTarget {
            repo: self.repo.clone(),
            path: self.path.clone(),
            branch: self.branch.clone(),
            base: self.base.clone(),
            initial_head: self.initial_head.clone(),
            created_branch: self.created_branch,
            created_worktree: self.created_worktree,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryPlan {
    /// Safe to resume directly from this step without re-running earlier succeeded steps.
    ResumeFrom(SetupStepId),
    /// Must safely clean up any half-made worktree/branch first, then re-run from this step.
    CleanupAndRunFrom(SetupStepId),
}

impl RetryPlan {
    pub fn start_step(self) -> SetupStepId {
        match self {
            Self::ResumeFrom(s) | Self::CleanupAndRunFrom(s) => s,
        }
    }

    pub fn needs_cleanup(self) -> bool {
        matches!(self, Self::CleanupAndRunFrom(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSetup {
    pub kind: SetupKind,
    pub phase: SetupPhase,
    pub steps: Vec<SetupStep>,
    pub started_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
    /// Auto-collapses to one muted line once done; stays expanded on failure/interruption/cancel.
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<CreatedWorktree>,
    /// Status/cleanup note (e.g., why a branch was kept during Cancel cleanup).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Original workspace directory before `cwd` was switched to the worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_cwd: Option<String>,
    /// Resolved ref from `FetchBase` (`upstream` if behind, else local `base`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ref: Option<String>,
    /// UI-only toggle for the `"› Details"` raw output panel (not persisted across restarts).
    #[serde(skip)]
    pub details_open: bool,
}

impl ThreadSetup {
    pub fn new_worktree(source_cwd: impl Into<String>, now: u64) -> Self {
        Self {
            kind: SetupKind::Worktree,
            phase: SetupPhase::Running,
            steps: vec![
                SetupStep::pending(SetupStepId::FetchBase),
                SetupStep::pending(SetupStepId::CheckoutFiles),
                SetupStep::pending(SetupStepId::InitSubmodules),
                SetupStep::pending(SetupStepId::RunSetupScript),
                SetupStep::pending(SetupStepId::StartAgent),
            ],
            started_ms: now,
            finished_ms: None,
            collapsed: false,
            created: None,
            note: None,
            source_cwd: Some(source_cwd.into()),
            start_ref: None,
            details_open: false,
        }
    }

    pub fn new_direct(source_cwd: impl Into<String>, now: u64) -> Self {
        Self {
            kind: SetupKind::Direct,
            phase: SetupPhase::Running,
            steps: vec![SetupStep::pending(SetupStepId::StartAgent)],
            started_ms: now,
            finished_ms: None,
            collapsed: false,
            created: None,
            note: None,
            source_cwd: Some(source_cwd.into()),
            start_ref: None,
            details_open: false,
        }
    }

    pub fn step(&self, id: SetupStepId) -> Option<&SetupStep> {
        self.steps.iter().find(|s| s.id == id)
    }

    pub fn step_mut(&mut self, id: SetupStepId) -> Option<&mut SetupStep> {
        self.steps.iter_mut().find(|s| s.id == id)
    }

    pub fn start_step(&mut self, id: SetupStepId, now: u64) {
        self.phase = SetupPhase::Running;
        self.finished_ms = None;
        self.collapsed = false;
        if let Some(step) = self.step_mut(id) {
            step.status = StepStatus::Running { started_ms: now };
        }
    }

    pub fn append_output(&mut self, id: SetupStepId, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if let Some(step) = self.step_mut(id) {
            let (bounded, truncated) = clean_and_bound_output(&step.output, chunk, step.output_truncated);
            step.output = bounded;
            step.output_truncated = truncated;
        }
    }

    pub fn complete_step(&mut self, id: SetupStepId, now: u64, output: Option<&str>) {
        if let Some(out) = output {
            self.append_output(id, out);
        }
        if let Some(step) = self.step_mut(id) {
            let duration_ms = match step.status {
                StepStatus::Running { started_ms } => now.saturating_sub(started_ms),
                _ => 0,
            };
            step.status = StepStatus::Done { duration_ms };
        }
        if id == SetupStepId::StartAgent {
            self.phase = SetupPhase::Done;
            self.finished_ms = Some(now);
            self.collapsed = true;
        }
    }

    pub fn skip_step(&mut self, id: SetupStepId, reason: impl Into<String>, output: Option<&str>) {
        if let Some(out) = output {
            self.append_output(id, out);
        }
        if let Some(step) = self.step_mut(id) {
            step.status = StepStatus::Skipped { reason: reason.into() };
        }
    }

    pub fn fail_step(&mut self, id: SetupStepId, error: impl Into<String>, now: u64, output: Option<&str>) {
        if let Some(out) = output {
            self.append_output(id, out);
        }
        let err = error.into();
        if let Some(step) = self.step_mut(id) {
            let duration_ms = match step.status {
                StepStatus::Running { started_ms } => Some(now.saturating_sub(started_ms)),
                _ => None,
            };
            step.status = StepStatus::Failed { duration_ms, error: err };
        }
        self.phase = SetupPhase::Failed;
        self.finished_ms = Some(now);
        self.collapsed = false;
    }

    pub fn mark_cancelled(&mut self, note: Option<String>, now: u64) {
        let mut marked_any = false;
        for step in &mut self.steps {
            if matches!(step.status, StepStatus::Running { .. }) {
                step.status = StepStatus::Cancelled;
                marked_any = true;
            }
        }
        if !marked_any {
            if let Some(step) = self.steps.iter_mut().find(|s| matches!(s.status, StepStatus::Pending)) {
                step.status = StepStatus::Cancelled;
            }
        }
        self.phase = SetupPhase::Cancelled;
        self.finished_ms = Some(now);
        self.collapsed = false;
        self.note = note;
    }

    /// Called on app/winferd startup when hydrating persisted setups: an in-flight setup whose
    /// background process died with the previous run must show as interrupted, never spinning.
    pub fn mark_interrupted_on_restart(&mut self) {
        if self.phase != SetupPhase::Running {
            return;
        }
        let mut found_running = false;
        for step in &mut self.steps {
            if matches!(step.status, StepStatus::Running { .. }) {
                step.status = StepStatus::Failed {
                    duration_ms: None,
                    error: "Interrupted when Winfer closed.".into(),
                };
                found_running = true;
            }
        }
        if !found_running {
            if let Some(step) = self.steps.iter_mut().find(|s| matches!(s.status, StepStatus::Pending)) {
                step.status = StepStatus::Failed {
                    duration_ms: None,
                    error: "Interrupted when Winfer closed.".into(),
                };
            }
        }
        self.phase = SetupPhase::Interrupted;
        self.collapsed = false;
    }

    /// True if this pane must NOT auto-spawn its agent on startup/render (e.g., setup failed,
    /// was interrupted mid-run by a restart, or was cancelled by the user).
    pub fn blocks_auto_spawn(&self) -> bool {
        matches!(self.phase, SetupPhase::Failed | SetupPhase::Interrupted | SetupPhase::Cancelled)
            && !matches!(
                self.step(SetupStepId::StartAgent).map(|s| &s.status),
                Some(StepStatus::Done { .. })
            )
    }

    /// Whether the setup block should render in the thread UI.
    /// Shared-folder (`Direct`) threads only show while starting/failed, disappearing once ready.
    pub fn should_display(&self) -> bool {
        match self.kind {
            SetupKind::Worktree => true,
            SetupKind::Direct => self.phase != SetupPhase::Done,
        }
    }

    /// The first failed step, if any.
    pub fn failed_step(&self) -> Option<SetupStepId> {
        self.steps.iter().find_map(|s| matches!(s.status, StepStatus::Failed { .. }).then_some(s.id))
    }

    /// Whether `"Start anyway"` is safe for the current failure:
    /// - `FetchBase`: safe (continues with local base branch)
    /// - `InitSubmodules`: safe (continues without submodules initialized)
    /// - `RunSetupScript`: safe (continues without running the setup script)
    /// - `CheckoutFiles` / `StartAgent` / `Cancelled`: NOT safe (returns `None`)
    pub fn can_start_anyway(&self) -> Option<SetupStepId> {
        if !matches!(self.phase, SetupPhase::Failed | SetupPhase::Interrupted) {
            return None;
        }
        let step = self.failed_step()?;
        match step {
            SetupStepId::FetchBase | SetupStepId::InitSubmodules | SetupStepId::RunSetupScript => Some(step),
            SetupStepId::CheckoutFiles | SetupStepId::StartAgent => None,
        }
    }

    /// Plans a safe Retry: resumes from the failed step when safe, or cleans up any half-made
    /// worktree/branch and restarts cleanly from `CheckoutFiles` / scratch.
    pub fn retry_plan(&self, worktree_exists: bool) -> RetryPlan {
        if self.kind == SetupKind::Direct {
            return RetryPlan::ResumeFrom(SetupStepId::StartAgent);
        }
        if self.phase == SetupPhase::Cancelled {
            return if self.created.is_some() {
                RetryPlan::CleanupAndRunFrom(SetupStepId::FetchBase)
            } else {
                RetryPlan::ResumeFrom(SetupStepId::FetchBase)
            };
        }
        match self.failed_step() {
            Some(SetupStepId::FetchBase) => RetryPlan::ResumeFrom(SetupStepId::FetchBase),
            Some(SetupStepId::CheckoutFiles) => {
                if self.created.is_some() {
                    RetryPlan::CleanupAndRunFrom(SetupStepId::CheckoutFiles)
                } else {
                    RetryPlan::ResumeFrom(SetupStepId::CheckoutFiles)
                }
            }
            Some(step @ (SetupStepId::InitSubmodules | SetupStepId::RunSetupScript | SetupStepId::StartAgent)) => {
                if worktree_exists {
                    RetryPlan::ResumeFrom(step)
                } else if self.created.is_some() {
                    RetryPlan::CleanupAndRunFrom(SetupStepId::CheckoutFiles)
                } else {
                    RetryPlan::ResumeFrom(SetupStepId::CheckoutFiles)
                }
            }
            None => RetryPlan::ResumeFrom(SetupStepId::FetchBase),
        }
    }

    /// Resets steps from `from` onward to `Pending` for a retry run.
    pub fn prepare_retry(&mut self, from: SetupStepId, now: u64) {
        self.phase = SetupPhase::Running;
        self.finished_ms = None;
        self.collapsed = false;
        self.note = None;
        if from == SetupStepId::FetchBase {
            self.started_ms = now;
            self.start_ref = None;
        }
        for step in &mut self.steps {
            if step.id.order() >= from.order() {
                step.status = StepStatus::Pending;
                step.output.clear();
                step.output_truncated = false;
            }
        }
    }

    /// Total duration across the setup run (sum of completed step durations, falling back to
    /// wall-clock elapsed if recorded).
    pub fn total_duration_ms(&self) -> u64 {
        let sum: u64 = self
            .steps
            .iter()
            .filter_map(|s| match s.status {
                StepStatus::Done { duration_ms } => Some(duration_ms),
                _ => None,
            })
            .sum();
        if sum > 0 {
            sum
        } else {
            self.finished_ms.unwrap_or(self.started_ms).saturating_sub(self.started_ms)
        }
    }

    /// Header title while expanded.
    pub fn header_title(&self) -> String {
        match (self.kind, self.phase) {
            (SetupKind::Worktree, SetupPhase::Running) => "Setting up worktree…".into(),
            (SetupKind::Worktree, SetupPhase::Done) => self.collapsed_summary(),
            (SetupKind::Worktree, SetupPhase::Failed) => "Worktree setup failed".into(),
            (SetupKind::Worktree, SetupPhase::Interrupted) => "Worktree setup interrupted".into(),
            (SetupKind::Worktree, SetupPhase::Cancelled) => "Worktree setup cancelled".into(),
            (SetupKind::Direct, SetupPhase::Running) => "Starting agent…".into(),
            (SetupKind::Direct, SetupPhase::Done) => format!("Started agent in {}", format_duration(self.total_duration_ms())),
            (SetupKind::Direct, SetupPhase::Failed) => "Couldn't start agent".into(),
            (SetupKind::Direct, SetupPhase::Interrupted) => "Agent start interrupted".into(),
            (SetupKind::Direct, SetupPhase::Cancelled) => "Agent start cancelled".into(),
        }
    }

    /// Single-line muted summary shown when collapsed after completion.
    pub fn collapsed_summary(&self) -> String {
        format!("Set up worktree in {}", format_duration(self.total_duration_ms()))
    }

    /// True if any step has captured output, an error, or there is a status note.
    pub fn has_details(&self) -> bool {
        self.note.is_some()
            || self.steps.iter().any(|s| {
                !s.output.is_empty() || matches!(s.status, StepStatus::Failed { .. })
            })
    }

    /// Formats combined details log across all steps that produced output or errors.
    pub fn details_text(&self) -> String {
        let mut sections = Vec::new();
        for step in &self.steps {
            let mut body = String::new();
            if !step.output.is_empty() {
                body.push_str(&step.output);
            }
            if let StepStatus::Failed { error, .. } = &step.status
                && !error.is_empty()
                && !body.contains(error)
            {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(error);
            }
            if !body.is_empty() {
                sections.push(format!("── {} ──\n{}", step.label, body));
            }
        }
        if let Some(note) = &self.note {
            sections.push(note.clone());
        }
        if sections.is_empty() {
            "No output recorded yet.".into()
        } else {
            sections.join("\n\n")
        }
    }
}

/// Compact human duration: `"0ms"`, `"758ms"`, `"1.1s"`, `"1m 12s"`.
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 { format!("{m}m") } else { format!("{m}m {s}s") }
    }
}

/// Normalizes carriage-return progress overwrites and bounds output by both line count and
/// UTF-8 byte length, keeping the most recent lines.
pub fn clean_and_bound_output(existing: &str, chunk: &str, already_truncated: bool) -> (String, bool) {
    let normalize = |raw: &str| -> String {
        let mut out = String::with_capacity(raw.len());
        for raw_line in raw.split('\n') {
            let line = raw_line.trim_end_matches('\r');
            // Collapse `\r`-overwritten progress lines (e.g. git Receiving objects) to their last segment.
            let visible = line.rsplit('\r').next().unwrap_or(line);
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(visible);
        }
        out
    };

    let clean_chunk = normalize(chunk);
    let base = existing.strip_prefix(TRUNCATED_PREFIX).unwrap_or(existing);
    let mut combined = if base.is_empty() {
        clean_chunk
    } else if clean_chunk.is_empty() {
        base.to_string()
    } else {
        format!("{base}\n{clean_chunk}")
    };

    let mut truncated = already_truncated;

    let lines: Vec<&str> = combined.lines().collect();
    if lines.len() > MAX_STEP_OUTPUT_LINES {
        combined = lines[lines.len() - MAX_STEP_OUTPUT_LINES..].join("\n");
        truncated = true;
    }

    let budget = MAX_STEP_OUTPUT_BYTES.saturating_sub(TRUNCATED_PREFIX.len());
    if combined.len() > budget {
        let mut start = combined.len() - budget;
        while start < combined.len() && !combined.is_char_boundary(start) {
            start += 1;
        }
        // Prefer starting on a clean line boundary when one is nearby.
        if let Some(nl) = combined[start..].find('\n')
            && nl < 256
        {
            start += nl + 1;
        }
        combined = combined[start..].to_string();
        truncated = true;
    }

    if truncated {
        (format!("{TRUNCATED_PREFIX}{combined}"), true)
    } else {
        (combined, false)
    }
}

// ---- setup script discovery and execution ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupScriptSpec {
    ShellCommand(String),
    ScriptFile(PathBuf),
}

/// Discovers a worktree setup script from (in order):
/// 1. Explicit workspace-configured script command
/// 2. `.winfer/setup.sh` inside the worktree
/// 3. `.winfer.json` (`"setup"` or `"worktreeSetup"`) inside the worktree
pub fn discover_setup_script(worktree_dir: &Path, configured: Option<&str>) -> Option<SetupScriptSpec> {
    if let Some(cmd) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(SetupScriptSpec::ShellCommand(cmd.to_string()));
    }
    let sh_path = worktree_dir.join(".winfer").join("setup.sh");
    if sh_path.is_file() {
        return Some(SetupScriptSpec::ScriptFile(sh_path));
    }
    let cfg_path = worktree_dir.join(".winfer.json");
    if let Ok(raw) = std::fs::read_to_string(&cfg_path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        let cmd = val
            .get("setup")
            .or_else(|| val.get("worktreeSetup"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(cmd) = cmd {
            return Some(SetupScriptSpec::ShellCommand(cmd.to_string()));
        }
    }
    None
}

#[derive(Debug, Clone)]
pub enum ScriptOutcome {
    Skipped,
    Done { output: String },
    Failed { error: String, output: String },
    Cancelled,
}

fn drain_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let mut chunk = [0u8; 4096];
            // Cap raw in-memory read at 256 KB so a runaway script can't OOM the app.
            const READ_CAP: usize = 256 * 1024;
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if buf.len() + n <= READ_CAP {
                    buf.extend_from_slice(&chunk[..n]);
                } else {
                    let keep = READ_CAP / 2;
                    if buf.len() > keep {
                        let drop = buf.len() - keep;
                        buf.drain(..drop);
                    }
                    let take = n.min(READ_CAP.saturating_sub(buf.len()));
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
        }
        buf
    })
}

/// Step 4 of worktree setup, off the UI thread: the machine's own script for new worktrees
/// (`WINFER_WORKTREE_HOOK`, which WinferOS sets to copy a sibling's dependencies), then the
/// project's setup script.
pub fn run_setup_script(
    worktree_dir: &Path,
    created: Option<&CreatedWorktree>,
    configured: Option<&str>,
    cancel: &AtomicBool,
) -> ScriptOutcome {
    let hook = std::env::var_os("WINFER_WORKTREE_HOOK").map(PathBuf::from).filter(|p| p.is_file());
    run_setup_scripts(worktree_dir, created, configured, hook.as_deref(), cancel)
}

fn run_setup_scripts(
    worktree_dir: &Path,
    created: Option<&CreatedWorktree>,
    configured: Option<&str>,
    hook: Option<&Path>,
    cancel: &AtomicBool,
) -> ScriptOutcome {
    // It only saves time, so the agent starts without it when it fails.
    let hooked = hook.map(|hook| {
        run_script(worktree_dir, created, format!("$ {}", hook.display()), Command::new(hook), WORKTREE_HOOK_TIMEOUT, cancel)
    });
    let hooked = match hooked {
        Some(ScriptOutcome::Done { output } | ScriptOutcome::Failed { output, .. }) => Some(output),
        _ => None,
    };
    let with_hook = |output: String| match &hooked {
        Some(first) => format!("{first}\n{output}"),
        None => output,
    };
    match run_project_script(worktree_dir, created, configured, cancel) {
        ScriptOutcome::Skipped => hooked.map_or(ScriptOutcome::Skipped, |output| ScriptOutcome::Done { output }),
        ScriptOutcome::Done { output } => ScriptOutcome::Done { output: with_hook(output) },
        ScriptOutcome::Failed { error, output } => ScriptOutcome::Failed { error, output: with_hook(output) },
        ScriptOutcome::Cancelled => ScriptOutcome::Cancelled,
    }
}

fn run_project_script(
    worktree_dir: &Path,
    created: Option<&CreatedWorktree>,
    configured: Option<&str>,
    cancel: &AtomicBool,
) -> ScriptOutcome {
    if cancel.load(Ordering::Acquire) {
        return ScriptOutcome::Cancelled;
    }
    let Some(spec) = discover_setup_script(worktree_dir, configured) else {
        return ScriptOutcome::Skipped;
    };

    let (header, cmd) = match &spec {
        SetupScriptSpec::ScriptFile(path) => {
            let header = format!("$ sh {}", path.display());
            let mut c = Command::new(winfer_backend::env::program("sh"));
            c.arg(path);
            (header, c)
        }
        SetupScriptSpec::ShellCommand(script) => {
            let header = format!("$ {script}");
            #[cfg(windows)]
            let c = {
                let mut c = Command::new("cmd");
                c.args(["/C", script]);
                c
            };
            #[cfg(not(windows))]
            let c = {
                let mut c = Command::new("/bin/sh");
                c.args(["-c", script]);
                c
            };
            (header, c)
        }
    };
    run_script(worktree_dir, created, header, cmd, SETUP_SCRIPT_TIMEOUT, cancel)
}

/// Ends a script of `run_script`'s and what it started, which would go on writing into a worktree that's
/// about to be removed.
fn kill_script(child: &mut std::process::Child) {
    #[cfg(unix)]
    let group = child.id() as i32;
    #[cfg(unix)]
    // SAFETY: signals the group made for this child, which hasn't been waited for.
    unsafe {
        libc::killpg(group, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    #[cfg(unix)]
    for _ in 0..200 {
        // SAFETY: signal 0 only asks whether anybody is left in the group.
        if unsafe { libc::killpg(group, 0) } != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Runs one script in a new worktree and collects its output, below `header`.
fn run_script(
    worktree_dir: &Path,
    created: Option<&CreatedWorktree>,
    header: String,
    mut cmd: Command,
    timeout: Duration,
    cancel: &AtomicBool,
) -> ScriptOutcome {
    if cancel.load(Ordering::Acquire) {
        return ScriptOutcome::Cancelled;
    }
    no_window(&mut cmd);
    cmd.current_dir(worktree_dir)
        .envs(login_env())
        .env("WINFER_WORKTREE_PATH", worktree_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(wt) = created {
        cmd.env("WINFER_REPO_ROOT", &wt.repo)
            .env("WINFER_BRANCH", &wt.branch)
            .env("WINFER_BASE_BRANCH", &wt.base);
    }

    // Its own group, so that `kill_script` ends what it started, too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ScriptOutcome::Failed {
                error: format!("Couldn't start setup script: {e}"),
                output: format!("{header}\n{e}"),
            };
        }
    };

    let stdout = drain_pipe(child.stdout.take());
    let stderr = drain_pipe(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(10);

    let status = loop {
        if cancel.load(Ordering::Acquire) {
            kill_script(&mut child);
            return ScriptOutcome::Cancelled;
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() >= deadline => {
                kill_script(&mut child);
                let error = format!("Setup script timed out after {}s.", timeout.as_secs());
                return ScriptOutcome::Failed { output: format!("{header}\n{error}"), error };
            }
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            Err(e) => {
                return ScriptOutcome::Failed {
                    error: format!("Setup script wait failed: {e}"),
                    output: header,
                };
            }
        }
    };

    let out_bytes = stdout.join().unwrap_or_default();
    let err_bytes = stderr.join().unwrap_or_default();
    let out_s = String::from_utf8_lossy(&out_bytes);
    let err_s = String::from_utf8_lossy(&err_bytes);
    let body = match (out_s.trim().is_empty(), err_s.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => out_s.trim_end().to_string(),
        (true, false) => err_s.trim_end().to_string(),
        (false, false) => format!("{}\n{}", out_s.trim_end(), err_s.trim_end()),
    };
    let full = if body.is_empty() { header } else { format!("{header}\n{body}") };

    if status.success() {
        ScriptOutcome::Done { output: full }
    } else {
        let code = status.code().map_or_else(|| "signal".to_string(), |c| format!("exit code {c}"));
        let first_err = err_s
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .or_else(|| out_s.lines().rev().find(|l| !l.trim().is_empty()))
            .map(str::trim);
        let error = match first_err {
            Some(line) => format!("Setup script failed ({code}): {line}"),
            None => format!("Setup script failed ({code})."),
        };
        ScriptOutcome::Failed { error, output: full }
    }
}

/// Safely cleans up a created worktree/branch (delegating to `winfer_backend::worktree::safe_cleanup_created`).
pub fn cleanup_created(worktrees_dir: &Path, created: &CreatedWorktree) -> CleanupReport {
    safe_cleanup_created(worktrees_dir, &created.as_cleanup_target())
}

#[cfg(test)]
mod tests {
    use super::*;
    use winfer_backend::worktree::{
        CheckoutOutcome, FetchBaseOutcome, SubmodulesOutcome, checkout_worktree_named_from,
        fetch_base_for_worktree, init_submodules_in,
    };

    fn sh(dir: &Path, script: &str) {
        let out = Command::new("sh")
            .args(["-c", script])
            .current_dir(dir)
            .output()
            .expect("sh");
        assert!(
            out.status.success(),
            "script failed: {script}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winfer-setup-test-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn format_duration_ranges() {
        assert_eq!(format_duration(0), "0ms");
        assert_eq!(format_duration(758), "758ms");
        assert_eq!(format_duration(999), "999ms");
        assert_eq!(format_duration(1000), "1.0s");
        assert_eq!(format_duration(1120), "1.1s");
        assert_eq!(format_duration(1250), "1.2s");
        assert_eq!(format_duration(60_000), "1m");
        assert_eq!(format_duration(75_000), "1m 15s");
    }

    #[test]
    fn worktree_setup_state_machine_timings_skips_and_collapse() {
        let mut s = ThreadSetup::new_worktree("/repo", 1000);
        assert_eq!(s.steps.len(), 5);
        assert_eq!(s.phase, SetupPhase::Running);
        assert!(!s.collapsed);
        assert!(s.should_display());
        assert_eq!(s.header_title(), "Setting up worktree…");

        s.start_step(SetupStepId::FetchBase, 1000);
        s.complete_step(SetupStepId::FetchBase, 1758, Some("Up to date."));
        assert_eq!(s.step(SetupStepId::FetchBase).unwrap().result_text().as_deref(), Some("758ms"));

        s.start_step(SetupStepId::CheckoutFiles, 1758);
        s.complete_step(SetupStepId::CheckoutFiles, 2000, None);
        assert_eq!(s.step(SetupStepId::CheckoutFiles).unwrap().result_text().as_deref(), Some("242ms"));

        s.skip_step(SetupStepId::InitSubmodules, "none", None);
        assert_eq!(s.step(SetupStepId::InitSubmodules).unwrap().result_text().as_deref(), Some("none"));

        s.skip_step(SetupStepId::RunSetupScript, "skipped", None);
        assert_eq!(s.step(SetupStepId::RunSetupScript).unwrap().result_text().as_deref(), Some("skipped"));

        s.start_step(SetupStepId::StartAgent, 2000);
        s.complete_step(SetupStepId::StartAgent, 2100, None);

        assert_eq!(s.phase, SetupPhase::Done);
        assert!(s.collapsed, "should auto-collapse once agent starts");
        assert_eq!(s.total_duration_ms(), 1100);
        assert_eq!(s.collapsed_summary(), "Set up worktree in 1.1s");
        assert!(s.should_display());
        assert!(!s.blocks_auto_spawn());
    }

    #[test]
    fn direct_setup_hides_once_done_but_stays_visible_on_failure() {
        let mut s = ThreadSetup::new_direct("/folder", 100);
        assert_eq!(s.steps.len(), 1);
        assert!(s.should_display());
        s.start_step(SetupStepId::StartAgent, 100);
        s.fail_step(SetupStepId::StartAgent, "binary not found", 150, None);
        assert_eq!(s.phase, SetupPhase::Failed);
        assert!(s.should_display());
        assert!(!s.collapsed);
        assert!(s.blocks_auto_spawn());
        assert_eq!(s.can_start_anyway(), None);

        s.prepare_retry(SetupStepId::StartAgent, 200);
        s.start_step(SetupStepId::StartAgent, 200);
        s.complete_step(SetupStepId::StartAgent, 250, None);
        assert_eq!(s.phase, SetupPhase::Done);
        assert!(!s.should_display());
    }

    #[test]
    fn failure_start_anyway_and_retry_plans() {
        // FetchBase failed -> safe to start anyway, retry resumes from FetchBase
        let mut s = ThreadSetup::new_worktree("/repo", 0);
        s.start_step(SetupStepId::FetchBase, 0);
        s.fail_step(SetupStepId::FetchBase, "offline", 500, None);
        assert_eq!(s.can_start_anyway(), Some(SetupStepId::FetchBase));
        assert_eq!(s.retry_plan(false), RetryPlan::ResumeFrom(SetupStepId::FetchBase));
        assert!(s.blocks_auto_spawn());

        // CheckoutFiles failed with partial worktree -> NOT safe to start anyway, retry cleans up
        let mut s = ThreadSetup::new_worktree("/repo", 0);
        s.skip_step(SetupStepId::FetchBase, "skipped", None);
        s.start_step(SetupStepId::CheckoutFiles, 10);
        s.created = Some(CreatedWorktree {
            repo: "/repo".into(),
            path: "/wt/a".into(),
            branch: "feat/a".into(),
            base: "main".into(),
            initial_head: None,
            created_branch: true,
            created_worktree: true,
        });
        s.fail_step(SetupStepId::CheckoutFiles, "disk full", 100, None);
        assert_eq!(s.can_start_anyway(), None);
        assert_eq!(s.retry_plan(false), RetryPlan::CleanupAndRunFrom(SetupStepId::CheckoutFiles));

        // RunSetupScript failed with existing worktree -> safe to start anyway, retry resumes at RunSetupScript
        let mut s = ThreadSetup::new_worktree("/repo", 0);
        s.skip_step(SetupStepId::FetchBase, "skipped", None);
        s.complete_step(SetupStepId::CheckoutFiles, 50, None);
        s.skip_step(SetupStepId::InitSubmodules, "none", None);
        s.start_step(SetupStepId::RunSetupScript, 60);
        s.fail_step(SetupStepId::RunSetupScript, "npm ci failed", 500, Some("ERR! E404"));
        assert_eq!(s.can_start_anyway(), Some(SetupStepId::RunSetupScript));
        assert_eq!(s.retry_plan(true), RetryPlan::ResumeFrom(SetupStepId::RunSetupScript));
        // If worktree vanished on disk, retry falls back to CheckoutFiles cleanly.
        assert_eq!(s.retry_plan(false), RetryPlan::ResumeFrom(SetupStepId::CheckoutFiles));

        // prepare_retry preserves earlier steps and clears from failed step onward
        s.prepare_retry(SetupStepId::RunSetupScript, 600);
        assert_eq!(s.phase, SetupPhase::Running);
        assert!(matches!(s.step(SetupStepId::CheckoutFiles).unwrap().status, StepStatus::Done { .. }));
        assert_eq!(s.step(SetupStepId::RunSetupScript).unwrap().status, StepStatus::Pending);
        assert!(s.step(SetupStepId::RunSetupScript).unwrap().output.is_empty());
    }

    #[test]
    fn restart_mid_setup_marks_interrupted_and_blocks_auto_spawn() {
        let mut s = ThreadSetup::new_worktree("/repo", 100);
        s.complete_step(SetupStepId::FetchBase, 200, None);
        s.start_step(SetupStepId::CheckoutFiles, 200);

        // Round-trip through JSON as persisted in state.json / SQLite ui.
        let json = serde_json::to_value(&s).unwrap();
        let mut restored: ThreadSetup = serde_json::from_value(json).unwrap();
        restored.mark_interrupted_on_restart();

        assert_eq!(restored.phase, SetupPhase::Interrupted);
        assert!(!restored.collapsed);
        assert!(restored.blocks_auto_spawn());
        assert_eq!(restored.failed_step(), Some(SetupStepId::CheckoutFiles));
        assert_eq!(restored.header_title(), "Worktree setup interrupted");
    }

    #[test]
    fn output_is_bounded_and_strips_cr_progress() {
        let (out, trunc) = clean_and_bound_output("", "Counting: 10%\rCounting: 100%\nDone", false);
        assert!(!trunc);
        assert_eq!(out, "Counting: 100%\nDone");

        let big = (0..350).map(|i| format!("line-{i:04}-xxxxxxxxxxxxxxxxxxxx")).collect::<Vec<_>>().join("\n");
        let (out, trunc) = clean_and_bound_output("", &big, false);
        assert!(trunc);
        assert!(out.starts_with(TRUNCATED_PREFIX));
        assert!(out.len() <= MAX_STEP_OUTPUT_BYTES);
        assert!(out.contains("line-0349"));
        assert!(!out.contains("line-0000"));
    }

    #[test]
    fn real_git_steps_and_safe_cancel_cleanup() {
        let root = temp_dir("git-flow");
        let origin = root.join("origin.git");
        let repo = root.join("repo");
        let wt_dir = root.join("worktrees");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&wt_dir).unwrap();

        sh(&origin, "git init --bare -b main");
        sh(
            &repo,
            "git init -b main && git config user.email t@t && git config user.name t && echo hi > a.txt && git add . && git commit -m init",
        );

        let cancel = AtomicBool::new(false);

        // 1. Without a remote, FetchBase skips cleanly.
        match fetch_base_for_worktree(&repo, &cancel) {
            FetchBaseOutcome::Skipped { base, .. } => assert_eq!(base, "main"),
            other => panic!("expected Skipped without remote, got {other:?}"),
        }

        // 2. Add remote, push, add a commit on remote via second clone -> FetchBase fetches it!
        sh(&repo, &format!("git remote add origin '{}' && git push -u origin main", origin.display()));
        let other = root.join("other");
        sh(&root, &format!("git clone '{}' '{}'", origin.display(), other.display()));
        sh(
            &other,
            "git config user.email t@t && git config user.name t && echo remote > r.txt && git add . && git commit -m remote && git push origin main",
        );

        let start_ref = match fetch_base_for_worktree(&repo, &cancel) {
            FetchBaseOutcome::Fetched { start_ref, base, .. } => {
                assert_eq!(base, "main");
                assert_eq!(start_ref, "origin/main");
                start_ref
            }
            other => panic!("expected Fetched, got {other:?}"),
        };

        // 3. Checkout worktree from fetched origin/main.
        let (info, initial_head) = match checkout_worktree_named_from(&wt_dir, &repo, Some("Fix login"), "app", Some(&start_ref), &cancel) {
            CheckoutOutcome::Created { info, initial_head, .. } => (info, initial_head),
            other => panic!("expected Created, got {other:?}"),
        };
        assert!(Path::new(&info.path).join("r.txt").exists(), "worktree should include fetched remote commit");
        assert!(initial_head.is_some());

        // 4. Init submodules -> None when there is no .gitmodules.
        assert!(matches!(init_submodules_in(Path::new(&info.path), &cancel), SubmodulesOutcome::None));

        // 5. Setup script -> Skipped when absent; runs .winfer/setup.sh when present.
        assert!(matches!(run_setup_script(Path::new(&info.path), None, None, &cancel), ScriptOutcome::Skipped));
        std::fs::create_dir_all(Path::new(&info.path).join(".winfer")).unwrap();
        std::fs::write(Path::new(&info.path).join(".winfer/setup.sh"), "echo setup-ok > .setup-ran && echo hello-setup\n").unwrap();
        let created = CreatedWorktree {
            repo: info.repo.clone(),
            path: info.path.clone(),
            branch: info.branch.clone(),
            base: info.base.clone(),
            initial_head: initial_head.clone(),
            created_branch: true,
            created_worktree: true,
        };
        match run_setup_script(Path::new(&info.path), Some(&created), None, &cancel) {
            ScriptOutcome::Done { output } => {
                assert!(output.contains("hello-setup"));
                assert!(Path::new(&info.path).join(".setup-ran").exists());
            }
            other => panic!("expected ScriptOutcome::Done, got {other:?}"),
        }

        // 6. Safe cancel cleanup removes half-made worktree & untouched branch.
        let report = cleanup_created(&wt_dir, &created);
        assert!(report.removed_worktree);
        assert!(report.removed_branch);
        assert!(report.kept_branch_reason.is_none());
        assert!(!Path::new(&info.path).exists());

        // 7. Safe cancel cleanup KEEPS a branch that has commits and says so.
        let (info2, head2) = match checkout_worktree_named_from(&wt_dir, &repo, Some("Add feat"), "app", None, &cancel) {
            CheckoutOutcome::Created { info, initial_head, .. } => (info, initial_head),
            other => panic!("expected Created, got {other:?}"),
        };
        sh(Path::new(&info2.path), "echo work > work.txt && git add . && git commit -m wip");
        let created2 = CreatedWorktree {
            repo: info2.repo.clone(),
            path: info2.path.clone(),
            branch: info2.branch.clone(),
            base: info2.base.clone(),
            initial_head: head2,
            created_branch: true,
            created_worktree: true,
        };
        let report2 = cleanup_created(&wt_dir, &created2);
        assert!(report2.removed_worktree);
        assert!(!report2.removed_branch, "must NOT delete branch with commits");
        assert!(report2.kept_branch_reason.as_deref().unwrap_or_default().contains("has commits"));

        // 8. Safe cancel cleanup KEEPS a branch that already existed (`created_branch: false`)
        //    and NEVER deletes a directory outside `worktrees_dir`.
        let pre_existing = CreatedWorktree {
            repo: repo.to_string_lossy().into_owned(),
            path: repo.to_string_lossy().into_owned(),
            branch: "main".into(),
            base: "main".into(),
            initial_head: None,
            created_branch: false,
            created_worktree: true,
        };
        let report3 = cleanup_created(&wt_dir, &pre_existing);
        assert!(!report3.removed_worktree, "must never delete repo root outside worktrees_dir");
        assert!(!report3.removed_branch, "must never delete pre-existing branch");
        assert!(report3.kept_branch_reason.as_deref().unwrap_or_default().contains("already existed"));
        assert!(repo.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn the_machines_hook_runs_first_and_cannot_stop_the_agent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("worktree-hook");
        let cancel = AtomicBool::new(false);
        let hook = dir.join("hook");
        let write = |script: &str| {
            std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let run = |project: Option<&str>| run_setup_scripts(&dir, None, project, Some(&hook), &cancel);

        write("echo warm > warmed; echo copied; pwd");
        match run(None) {
            ScriptOutcome::Done { output } => assert!(output.contains("copied"), "{output}"),
            other => panic!("expected Done, got {other:?}"),
        }
        // The project's own script finds what the hook made, and both are in the log.
        match run(Some("cat warmed")) {
            ScriptOutcome::Done { output } => assert!(output.contains("copied") && output.ends_with("warm"), "{output}"),
            other => panic!("expected Done, got {other:?}"),
        }
        // A failing hook only shows in the log; a failing project script still counts.
        write("echo no space >&2; exit 3");
        match run(None) {
            ScriptOutcome::Done { output } => assert!(output.contains("no space"), "{output}"),
            other => panic!("expected Done, got {other:?}"),
        }
        assert!(matches!(run(Some("true")), ScriptOutcome::Done { .. }));
        assert!(matches!(run(Some("false")), ScriptOutcome::Failed { .. }));
        cancel.store(true, Ordering::Release);
        assert!(matches!(run(None), ScriptOutcome::Cancelled));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn what_a_script_started_ends_with_it() {
        let dir = std::env::temp_dir().join(format!("winfer-setup-group-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "(sleep 1; touch late) & (sleep 1; touch late) & wait"]);
        let out = run_script(&dir, None, "$ hook".into(), cmd, Duration::from_millis(200), &AtomicBool::new(false));
        assert!(matches!(&out, ScriptOutcome::Failed { output, .. } if output.contains("timed out")), "{out:?}");
        std::thread::sleep(Duration::from_millis(1300));
        assert!(!dir.join("late").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn setup_script_failure_and_cancellation() {
        let dir = temp_dir("script-fail-cancel");
        let cancel = AtomicBool::new(false);

        // .winfer.json failing script returns Failed with exit code & stderr line.
        std::fs::write(dir.join(".winfer.json"), r#"{"setup": "echo boom >&2; exit 7"}"#).unwrap();
        match run_setup_script(&dir, None, None, &cancel) {
            ScriptOutcome::Failed { error, output } => {
                assert!(error.contains("exit code 7"), "error={error}");
                assert!(error.contains("boom"), "error={error}");
                assert!(output.contains("boom"), "output={output}");
            }
            other => panic!("expected ScriptOutcome::Failed, got {other:?}"),
        }

        // Pre-cancelled flag aborts before running.
        cancel.store(true, Ordering::Release);
        assert!(matches!(run_setup_script(&dir, None, None, &cancel), ScriptOutcome::Cancelled));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
