//! Automatic cleanup of landed agent worktrees (`winfer_core::worktree_cleanup`): after merges,
//! when a task closes as merged, at start and every few minutes.

use super::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use winfer_backend::{diagnostics, pty::resolve_cwd};
use super::home::{Activity, all_merged};
use winfer_core::worktree_cleanup::{self as core, Report, Rules};

/// A pane of a finished task that may close if its worktree holds nothing unsaved.
struct Candidate {
    task: u32,
    pane: String,
    path: String,
    repo: PathBuf,
    /// Local branches the work counts as merged into besides the default one.
    merged_into: Vec<String>,
}

/// A pane closed for a finished task.
struct Closed {
    task: u32,
}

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
            // Panes of finished tasks whose worktrees hold nothing unsaved close first.
            let Ok(found) = this.update(cx, |this, cx| this.close_candidates(cx)) else { return };
            let repos = std::sync::Arc::new(repos);
            let checked = {
                let repos = repos.clone();
                backend::background(move || found.into_iter().map(|c| (verdict(&repos, &c), c)).collect::<Vec<_>>()).await.unwrap_or_default()
            };
            let Ok(closed) = this.update(cx, |this, cx| this.close_checked(checked, cx)) else { return };
            // What's in use is read after the (slow) fetches, right before removing.
            let Ok(rules) = this.update(cx, |this, cx| this.cleanup_rules(cx)) else { return };
            let report = match rules {
                Some(rules) => backend::background(move || {
                    let mut all = Report::default();
                    for repo in repos.iter() {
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
            let _ = this.update(cx, |this, cx| this.cleanup_done(report, closed, cx));
        })
        .detach();
    }

    /// Local, idle panes of finished Home tasks, with the worktree each works in. Panes that share
    /// their folder with one that stays are left out.
    fn close_candidates(&mut self, cx: &mut Context<Self>) -> Vec<Candidate> {
        self.load_home(cx);
        let s = self.state.read(cx);
        let exists = |w: &str| std::path::Path::new(w).exists();
        let mut out: Vec<Candidate> = Vec::new();
        for t in self.home.tasks.iter().filter(|t| !t.stage.open() || all_merged(t, exists)) {
            for pane in t.panes.iter().filter_map(|p| s.pane(p)).filter(|p| p.remote.is_none()) {
                let Some(w) = &pane.worktree else { continue };
                let waiting = self.unit_activity(&pane.id, cx) != Some(Activity::Quiet);
                if core::agent_safe_to_close(pane.status, waiting).is_ok() {
                    let mut merged_into: Vec<String> = self.worktrees.cleanup.merged_into.iter().filter(|(p, _)| p.as_path() == std::path::Path::new(&w.path)).map(|(_, b)| b.clone()).collect();
                    merged_into.push(w.base.clone());
                    out.push(Candidate { task: t.number, pane: pane.id.clone(), path: w.path.clone(), repo: PathBuf::from(&w.repo), merged_into });
                } else {
                    // The agent that stays keeps its folder: no other pane there closes either.
                    out.retain(|c| c.path != w.path);
                    out.push(Candidate { task: 0, pane: String::new(), path: w.path.clone(), repo: PathBuf::new(), merged_into: Vec::new() });
                }
            }
        }
        // A pane outside the task, or one that stays, in the same folder keeps it open.
        let ours: HashSet<&str> = out.iter().filter(|c| !c.pane.is_empty()).map(|c| c.pane.as_str()).collect();
        let blocked: Vec<PathBuf> = out.iter().filter(|c| c.pane.is_empty()).map(|c| PathBuf::from(&c.path)).collect();
        let others: Vec<PathBuf> = s
            .workspaces
            .iter()
            .flat_map(|w| &w.panes)
            .filter(|p| p.remote.is_none() && !ours.contains(p.id.as_str()))
            .flat_map(|p| [resolve_cwd(Some(&p.cwd))].into_iter().chain(p.worktree.as_ref().map(|w| PathBuf::from(&w.path))))
            .chain(blocked)
            .collect();
        out.retain(|c| !c.pane.is_empty() && !others.iter().any(|o| o.starts_with(&c.path) || std::path::Path::new(&c.path).starts_with(o) && o != std::path::Path::new("/")));
        out
    }

    /// Closes the checked panes whose agents are still quiet; logs why the others stay.
    fn close_checked(&mut self, checked: Vec<(Result<String, String>, Candidate)>, cx: &mut Context<Self>) -> Vec<Closed> {
        let mut closed = Vec::new();
        for (verdict, c) in checked {
            let key = format!("pane {}", c.pane);
            match verdict {
                // Checked again: the agent may have started since.
                Ok(why) if self.state.read(cx).pane(&c.pane).is_some_and(|p| core::agent_safe_to_close(p.status, self.unit_activity(&p.id, cx) != Some(Activity::Quiet)).is_ok()) => {
                    diagnostics::info("worktree-cleanup", &format!("closing {} of task {} ({}): {why}", c.pane, c.task, c.path));
                    self.worktrees.cleanup.kept.remove(&key);
                    self.close_pane(&c.pane, cx);
                    closed.push(Closed { task: c.task });
                }
                Ok(_) => {}
                Err(why) => {
                    if self.worktrees.cleanup.kept.insert(key, why.clone()).as_ref() != Some(&why) {
                        diagnostics::info("worktree-cleanup", &format!("kept {} of task {} ({}): {why}", c.pane, c.task, c.path));
                    }
                }
            }
        }
        closed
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

    fn cleanup_done(&mut self, report: Report, closed: Vec<Closed>, cx: &mut Context<Self>) {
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
        if let Some(text) = cleaned_text(&report, &closed) {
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
        }
        self.settle_home_tasks(cx);
        if again {
            self.cleanup_worktrees(cx);
        }
    }
}

/// The pane's verdict: whether its worktree, in its repo, holds nothing unsaved.
fn verdict(repos: &[core::Repo], c: &Candidate) -> Result<String, String> {
    let repo = std::fs::canonicalize(&c.repo).unwrap_or_else(|_| c.repo.clone());
    let repo = repos.iter().find(|r| r.path == repo).ok_or("its repo isn't known")?;
    core::safe_to_close(repo, &c.path, &c.merged_into)
}

/// "Cleaned up task 3: closed 2 panes, removed winfer-7 (merged into main)"; without closed panes,
/// the plain worktree summary. `None` when nothing was done.
fn cleaned_text(report: &Report, closed: &[Closed]) -> Option<String> {
    if closed.is_empty() {
        return core::summary(&report.cleaned);
    }
    let mut tasks: Vec<u32> = closed.iter().map(|c| c.task).collect();
    tasks.sort_unstable();
    tasks.dedup();
    let list = tasks.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    let mut text = format!("Cleaned up task{} {list}: closed {} pane{}", if tasks.len() == 1 { "" } else { "s" }, closed.len(), if closed.len() == 1 { "" } else { "s" });
    if let [one] = report.cleaned.as_slice() {
        text += &format!(", removed {} ({})", one.branch.trim_start_matches("winfer/"), one.why);
    } else if !report.cleaned.is_empty() {
        text += &format!(", removed {} worktrees", report.cleaned.len());
    }
    Some(text)
}
