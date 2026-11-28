//! Automatic cleanup of landed agent worktrees (`winfer_core::worktree_cleanup`): after merges,
//! when a task closes as merged, at start and every few minutes.

use super::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use winfer_backend::{diagnostics, pty::resolve_cwd};
use winfer_core::worktree_cleanup::{self as core, Report, Rules};

const SWEEP: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct Cleanup {
    last: Option<Instant>,
    running: bool,
    /// Asked for again while a pass ran.
    again: bool,
    /// (worktree folder, branch) of the merges winfer made since it started.
    merged_into: HashSet<(PathBuf, String)>,
    /// Why each worktree was last kept, so the log only says it when that changes.
    kept: HashMap<String, String>,
    /// Merges an orchestrator asked for: pane → the orchestrator to tell the outcome.
    pub merge_waiters: HashMap<String, String>,
}

pub(super) fn auto_clean(s: &AppState) -> bool {
    s.rest.get("worktrees").and_then(|w| w["autoClean"].as_bool()).unwrap_or(true)
}

impl Root {
    /// Every second: the periodic sweep, the first one as soon as the panes are loaded.
    pub(super) fn tick_cleanup(&mut self, cx: &mut Context<Self>) {
        if self.worktrees.cleanup.last.is_none_or(|at| at.elapsed() >= SWEEP) {
            self.cleanup_worktrees(cx);
        }
    }

    /// winfer merged a pane's worktree into `base`.
    pub(super) fn cleanup_after_merge(&mut self, path: &str, base: &str, cx: &mut Context<Self>) {
        self.worktrees.cleanup.merged_into.insert((PathBuf::from(path), base.to_string()));
        self.cleanup_worktrees(cx);
    }

    /// Tells the orchestrator that asked for a merge how it went.
    pub(super) fn merge_outcome(&mut self, pane_id: &str, outcome: String, cx: &mut Context<Self>) {
        if let Some(orch) = self.worktrees.cleanup.merge_waiters.remove(pane_id) {
            self.orchestrator_note(&orch, format!("[winfer] {outcome}"), cx);
        }
    }

    /// Fetches, then removes every landed worktree nothing uses.
    pub(super) fn cleanup_worktrees(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        if !s.hydrated || !auto_clean(s) {
            return;
        }
        let Ok(dir) = backend::app().path().app_data_dir().map(|d| d.join("worktrees")) else { return };
        let seeds: Vec<PathBuf> = s.workspaces.iter().filter(|w| w.remote.is_none()).map(|w| resolve_cwd(Some(&w.root_dir))).collect();
        let c = &mut self.worktrees.cleanup;
        if c.running {
            c.again = true;
            return;
        }
        c.running = true;
        c.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let found = dir.clone();
            let repos = backend::background(move || core::discover(&found, &seeds).into_iter().map(core::fetch).collect::<Vec<_>>()).await.unwrap_or_default();
            // What's in use is read after the (slow) fetches, right before removing.
            let Ok(rules) = this.update(cx, |this, cx| this.cleanup_rules(cx)) else { return };
            let report = match rules {
                Some(rules) => backend::background(move || {
                    let mut all = Report::default();
                    for repo in &repos {
                        let report = core::clean(repo, &dir, &rules);
                        all.cleaned.extend(report.cleaned);
                        all.skipped.extend(report.skipped);
                    }
                    all
                })
                .await
                .unwrap_or_default(),
                None => Report::default(),
            };
            let _ = this.update(cx, |this, cx| this.cleanup_done(report, cx));
        })
        .detach();
    }

    /// `None` when the setting was switched off meanwhile.
    fn cleanup_rules(&self, cx: &App) -> Option<Rules> {
        let s = self.state.read(cx);
        if !auto_clean(s) {
            return None;
        }
        let mut in_use: Vec<PathBuf> = s.workspaces.iter().filter(|w| w.remote.is_none()).map(|w| resolve_cwd(Some(&w.root_dir))).collect();
        let mut pending = false;
        for pane in s.workspaces.iter().flat_map(|w| &w.panes).filter(|p| p.remote.is_none()) {
            in_use.push(resolve_cwd(Some(&pane.cwd)));
            match &pane.worktree {
                Some(w) => in_use.push(PathBuf::from(&w.path)),
                None => pending |= pane.wants_worktree,
            }
        }
        let min_age = Duration::from_secs(if pending { 600 } else { 60 });
        Some(Rules { in_use, merged_into: self.worktrees.cleanup.merged_into.iter().cloned().collect(), min_age })
    }

    fn cleanup_done(&mut self, report: Report, cx: &mut Context<Self>) {
        let c = &mut self.worktrees.cleanup;
        c.running = false;
        for k in &report.skipped {
            if c.kept.insert(k.path.clone(), k.reason.clone()).as_ref() != Some(&k.reason) {
                diagnostics::info("worktree-cleanup", &format!("kept {} ({}): {}", k.branch, k.path, k.reason));
            }
        }
        for done in &report.cleaned {
            c.kept.remove(&done.path);
            diagnostics::info("worktree-cleanup", &format!("removed {} ({}): {}", done.branch, done.path, done.why));
        }
        let again = std::mem::take(&mut c.again);
        if let Some(text) = core::summary(&report.cleaned) {
            let workspaces = self.state.read(cx).workspaces.clone();
            for done in &report.cleaned {
                let repo = std::fs::canonicalize(&done.repo).ok();
                if let Some(ws) = workspaces.iter().find(|w| w.remote.is_none() && std::fs::canonicalize(resolve_cwd(Some(&w.root_dir))).ok() == repo) {
                    self.update_state(cx, |s| s.log_activity(&ws.id, format!("Cleaned up {}: {}", done.branch, done.why), None));
                }
            }
            self.toast_ok(text, cx);
            for ws in &workspaces {
                self.refresh_worktrees(ws, cx);
            }
            self.settle_home_tasks(cx);
        }
        if again {
            self.cleanup_worktrees(cx);
        }
    }
}
