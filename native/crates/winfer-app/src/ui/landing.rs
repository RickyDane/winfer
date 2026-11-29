//! Merging and discarding a pane's worktree: what the dialog behind the Merge and Discard buttons
//! runs once confirmed, and what an orchestrator's `merge_worktree` / `discard_worktree` runs
//! right away, the user's yes to the orchestrator being the confirmation.

use super::commands::{ToastKind, worktree_info};
use super::*;
use crate::model::WorktreeInfo as PaneWorktree;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use winfer_backend::worktree::{self, WorktreeInfo, git_with_timeout};

/// One merge at a time: a second one failing on git's lock would abort the first.
static MERGING: Mutex<()> = Mutex::new(());

#[derive(Debug)]
struct Landed {
    /// The merge commit (short id); `None` when the base already had everything.
    merge: Option<String>,
    /// The worktree's uncommitted changes were committed first.
    committed: bool,
}

fn git(dir: &str, args: &[&str]) -> Result<String, String> {
    git_with_timeout(Path::new(dir), args, Duration::from_secs(120))
}

fn mid_merge(dir: &str) -> bool {
    git(dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok()
}

/// Commits what's uncommitted in the worktree (given a message), then merges its branch into the
/// base. All or nothing: when it fails, the merge is aborted and that commit is taken back.
fn land(info: &WorktreeInfo, commit_message: Option<&str>) -> Result<Landed, String> {
    let _one_at_a_time = MERGING.lock().unwrap_or_else(|e| e.into_inner());
    // Merging now would fail, and the abort that follows would throw that merge away.
    if mid_merge(&info.repo) {
        return Err("The main checkout is in the middle of another merge. Finish or abort it first.".into());
    }
    let before = git(&info.repo, &["rev-parse", "HEAD"])?;
    let undo = match commit_message {
        Some(message) if !git(&info.path, &["status", "--porcelain"])?.is_empty() => Some(commit(info, message)?),
        _ => None,
    };
    if let Err(mut err) = worktree::merge(info) {
        if let Some(undo) = &undo {
            if let Err(e) = undo.run(&info.path) {
                err.push_str(&format!("\nThe commit of the uncommitted changes stays on {}: {e}", info.branch));
            }
        }
        if mid_merge(&info.repo) {
            err.push_str("\nThe main checkout is still mid-merge: run `git merge --abort` there.");
        }
        return Err(err);
    }
    let after = git(&info.repo, &["rev-parse", "HEAD"])?;
    let merge = (after != before).then(|| after.chars().take(8).collect());
    Ok(Landed { merge, committed: undo.is_some() })
}

/// What takes a worktree's commit back, leaving the changes as they were, staged or not.
struct Undo {
    head: String,
    commit: String,
    index_path: std::path::PathBuf,
    index: Vec<u8>,
}

impl Undo {
    fn run(&self, dir: &str) -> Result<(), String> {
        if git(dir, &["rev-parse", "HEAD"])? != self.commit {
            return Err("something else was committed since".into());
        }
        git(dir, &["reset", "--soft", &self.head])?;
        std::fs::write(&self.index_path, &self.index).map_err(|e| e.to_string())
    }
}

fn commit(info: &WorktreeInfo, message: &str) -> Result<Undo, String> {
    if mid_merge(&info.path) || !git(&info.path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty() {
        return Err("The worktree has an unfinished merge or unresolved conflicts. Finish or abort that there first.".into());
    }
    let head = git(&info.path, &["rev-parse", "HEAD"])?;
    let index_path = Path::new(&info.path).join(git(&info.path, &["rev-parse", "--git-path", "index"])?);
    let index = std::fs::read(&index_path).map_err(|e| format!("couldn't read the worktree's index: {e}"))?;
    if let Err(e) = worktree::commit_all(info, message) {
        let _ = std::fs::write(&index_path, &index);
        return Err(format!("Couldn't commit the uncommitted changes:\n{e}"));
    }
    let commit = git(&info.path, &["rev-parse", "HEAD"])?;
    Ok(Undo { head, commit, index_path, index })
}

/// Whether the worktree has uncommitted changes, and its diff's size (read before merging empties it).
pub(super) async fn probe(info: PaneWorktree) -> (bool, Option<review::DiffStats>) {
    let diff = tauri::async_runtime::spawn(async move { worktree::worktree_diff(worktree_info(&info)?).await }).await;
    let diff = diff.ok().and_then(Result::ok).and_then(|d| serde_json::to_value(d).ok());
    (diff.as_ref().is_some_and(|v| v["dirty"] == true), diff.as_ref().map(review::diff_stats))
}

/// What the orchestrator hears when the worktree's changes aren't covered by the user's yes.
fn uncommitted(branch: &str, base: &str) -> String {
    format!("Not merged: {branch} has uncommitted changes. Ask the user whether to commit them and merge into {base}, and after their yes call merge_worktree with confirmed: true and commit: true (or have the agent commit them first).")
}

fn report(branch: &str, base: &str, landed: &Landed) -> String {
    let first = if landed.committed { " The uncommitted changes were committed first." } else { "" };
    match &landed.merge {
        Some(id) => format!("Merged {branch} into {base}: merge commit {id}.{first}"),
        None => format!("Nothing to merge: {base} already contains everything on {branch}, so there's no new commit."),
    }
}

impl Root {
    pub(super) fn merge_commit_message(&self, pane: &Pane, cx: &App) -> String {
        self.commit_message_for(&pane.id).unwrap_or_else(|| format!("Changes by {}", self.state.read(cx).provider_name(&pane.provider)))
    }

    /// Merges without asking (the user already said yes); `commit`: to uncommitted changes too.
    pub(super) fn merge_confirmed(&mut self, pane: Pane, commit: bool, cx: &mut Context<Self>) -> Task<Result<String, String>> {
        let Some(info) = pane.worktree.clone() else { return Task::ready(Err("That pane isn't in a worktree.".into())) };
        let message = self.merge_commit_message(&pane, cx);
        cx.spawn(async move |this, cx| {
            let (dirty, stats) = probe(info.clone()).await;
            if dirty && !commit {
                return Err(uncommitted(&info.branch, &info.base));
            }
            this.update(cx, |this, cx| this.run_merge(pane, dirty.then_some(message), stats, cx)).map_err(|e| e.to_string())?.await
        })
    }

    /// The merge itself, in the background, with its toast and everything that follows a merge.
    pub(super) fn run_merge(&mut self, pane: Pane, commit_message: Option<String>, stats: Option<review::DiffStats>, cx: &mut Context<Self>) -> Task<Result<String, String>> {
        let Some(info) = pane.worktree.clone() else { return Task::ready(Err("That pane isn't in a worktree.".into())) };
        let (branch, base) = (info.branch.clone(), info.base.clone());
        let key = format!("merge:{branch}");
        self.toast_progress(key.clone(), format!("Merging `{branch}` into `{base}`…"), cx);
        cx.spawn(async move |this, cx| {
            let result = tauri::async_runtime::spawn_blocking(move || land(&worktree_info(&info)?, commit_message.as_deref()))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            this.update(cx, |this, cx| match result {
                Ok(landed) => {
                    this.toast_done(key, format!("Merged `{branch}` into `{base}`"), cx);
                    this.record_merge_of(&pane, stats, cx);
                    this.set_review_status_for(&pane.id, review::ReviewStatus::Merged, cx);
                    this.update_state(cx, |s| s.log_activity(&pane.workspace_id, format!("Merged {branch} into {base}"), None));
                    this.home_worktree_merged(&pane, cx);
                    Ok(report(&branch, &base, &landed))
                }
                Err(err) => {
                    this.toast_update(key, ToastKind::Error, "Merge not possible", Some(err.clone()), cx);
                    Err(format!("{branch} was not merged into {base}: {err}"))
                }
            })
            .map_err(|e| e.to_string())?
        })
    }

    /// Closes the pane and deletes its worktree and branch.
    pub(super) fn run_discard(&mut self, pane: Pane, cx: &mut Context<Self>) -> Task<Result<String, String>> {
        let Some(info) = pane.worktree.clone() else { return Task::ready(Err("That pane isn't in a worktree.".into())) };
        let (branch, path) = (info.branch.clone(), info.path.clone());
        let key = format!("discard:{branch}");
        self.close_pane(&pane.id, cx);
        self.set_review_status_for(&pane.id, review::ReviewStatus::Discarded, cx);
        self.update_state(cx, |s| s.log_activity(&pane.workspace_id, format!("Discarded {branch}"), None));
        self.toast_progress(key.clone(), format!("Discarding `{branch}`…"), cx);
        cx.spawn(async move |this, cx| {
            let result = tauri::async_runtime::spawn(async move { worktree::worktree_remove(worktree_info(&info)?, true).await.map_err(|e| e.to_string()) })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            this.update(cx, |this, cx| {
                let done = match result {
                    Ok(_) => {
                        this.toast_done(key, format!("Discarded `{branch}`"), cx);
                        Ok(format!("Discarded {branch}: closed its pane and deleted {path} and the branch."))
                    }
                    Err(err) => {
                        this.toast_update(key, ToastKind::Error, "Couldn't remove worktree", Some(err.clone()), cx);
                        Err(format!("Closed the pane, but couldn't remove the worktree of {branch}: {err}"))
                    }
                };
                this.settle_home_tasks(cx);
                done
            })
            .map_err(|e| e.to_string())?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Landed, WorktreeInfo, land, mid_merge, report, uncommitted, worktree};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn sh(dir: &str, script: &str) -> String {
        let out = Command::new("sh").arg("-c").arg(script).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "failed: {script}\n{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim_end().to_string()
    }

    /// A repo on `main` with one commit, and a worktree of it; removed when dropped.
    struct Fixture {
        root: PathBuf,
        wt: WorktreeInfo,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn fixture(name: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("winfer-landing-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(repo.to_str().unwrap(), "git init -q -b main && git config user.email t@t && git config user.name t && git config commit.gpgsign false && echo one > a.txt && git add . && git commit -qm init");
        let wt = worktree::create(&root.join("trees"), Path::new(&repo), "claude").unwrap().unwrap();
        Fixture { root, wt }
    }

    /// Everything a failed merge must leave alone, in both checkouts.
    fn snapshot(wt: &WorktreeInfo) -> Vec<String> {
        [&wt.repo, &wt.path].iter().map(|d| sh(d, "git rev-parse HEAD && git status --porcelain && git diff --cached && git diff && cat a.txt")).collect()
    }

    #[test]
    fn merges_with_a_merge_commit() {
        let f = fixture("clean");
        sh(&f.wt.path, "echo two > b.txt && git add . && git commit -qm b");
        let landed = land(&f.wt, None).unwrap();
        let id = landed.merge.clone().unwrap();
        assert!(sh(&f.wt.repo, "git rev-parse HEAD").starts_with(&id));
        assert_eq!(sh(&f.wt.repo, "git rev-list --parents -1 HEAD").split(' ').count(), 3);
        let said = report(&f.wt.branch, "main", &landed);
        assert!(said.contains("into main") && said.contains(&id), "{said}");
        // Again: nothing new, and it says so.
        let again = land(&f.wt, None).unwrap();
        assert!(again.merge.is_none() && report("b", "main", &again).starts_with("Nothing to merge"));
    }

    #[test]
    fn a_dirty_worktree_is_left_alone_without_a_commit_message() {
        let f = fixture("dirty");
        sh(&f.wt.path, "echo changed > a.txt");
        let before = snapshot(&f.wt);
        assert!(land(&f.wt, None).unwrap_err().contains("uncommitted"));
        assert_eq!(snapshot(&f.wt), before);
        assert!(uncommitted("x", "main").contains("commit: true"));
    }

    #[test]
    fn a_dirty_worktree_is_committed_and_merged_with_a_commit_message() {
        let f = fixture("commit");
        sh(&f.wt.path, "echo changed > a.txt && echo new > n.txt");
        let landed = land(&f.wt, Some("Changes by Claude")).unwrap();
        assert!(matches!(landed, Landed { merge: Some(_), committed: true }));
        assert_eq!(sh(&f.wt.repo, "cat a.txt n.txt && git status --porcelain").replace("\r\n", "\n"), "changed\nnew");
        assert_eq!(sh(&f.wt.repo, "git log -1 --format=%s HEAD^2"), "Changes by Claude");
    }

    #[test]
    fn a_conflict_is_aborted() {
        let f = fixture("conflict");
        sh(&f.wt.path, "echo theirs > a.txt && git commit -qam theirs");
        sh(&f.wt.repo, "echo ours > a.txt && git commit -qam ours");
        let before = snapshot(&f.wt);
        assert!(land(&f.wt, None).unwrap_err().contains("aborted"));
        assert!(!mid_merge(&f.wt.repo));
        assert_eq!(snapshot(&f.wt), before);
    }

    #[test]
    fn a_conflict_takes_the_commit_back_with_staging_as_it_was() {
        let f = fixture("undo");
        sh(&f.wt.repo, "echo ours > a.txt && git commit -qam ours");
        sh(&f.wt.path, "echo theirs > a.txt && git add a.txt && echo loose > n.txt");
        let before = snapshot(&f.wt);
        assert!(land(&f.wt, Some("wip")).unwrap_err().contains("aborted"));
        assert!(!mid_merge(&f.wt.repo));
        assert_eq!(snapshot(&f.wt), before);
    }

    #[test]
    fn a_dirty_main_checkout_takes_the_commit_back() {
        let f = fixture("main-dirty");
        sh(&f.wt.path, "echo two > b.txt");
        sh(&f.wt.repo, "echo local > a.txt");
        let before = snapshot(&f.wt);
        assert!(land(&f.wt, Some("wip")).unwrap_err().contains("main checkout has uncommitted"));
        assert_eq!(snapshot(&f.wt), before);
    }

    #[test]
    fn someone_elses_unfinished_merge_survives() {
        let f = fixture("mid-merge");
        sh(&f.wt.repo, "git branch side && git switch -q side && echo s > s.txt && git add . && git commit -qm s && git switch -q main && git merge -q --no-ff --no-commit side");
        assert!(land(&f.wt, None).unwrap_err().contains("another merge"));
        assert!(mid_merge(&f.wt.repo));
    }
}
