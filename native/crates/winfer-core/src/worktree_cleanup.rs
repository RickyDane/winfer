//! Removes agent worktrees (and the branches winfer made for them) once their work has landed: merged
//! into the default branch, published to a remote, or applied upstream by a squash or rebase.
//!
//! Only worktrees winfer made are touched, only clean and unused ones, and never a remote branch.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::model::AgentStatus;
use winfer_backend::worktree::{self, ExistingWorktree, git_with_timeout};

const TIMEOUT: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_with_timeout(dir, args, TIMEOUT)
}

/// A repo whose worktrees are up for cleanup.
#[derive(Debug, Clone, PartialEq)]
pub struct Repo {
    pub path: PathBuf,
    /// Remotes fetched just now. Only their branches count: a stale one may be long deleted.
    pub fresh: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cleaned {
    pub repo: String,
    pub path: String,
    pub branch: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub path: String,
    pub branch: String,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub cleaned: Vec<Cleaned>,
    pub skipped: Vec<Skipped>,
}

/// Deletes worktrees and their branches, unmerged work included: the user asked to close their
/// agents without keeping them. One at a time (git locks its admin files) and each folder once, as
/// agents can share one; one failing doesn't stop the rest.
pub fn discard(trees: &[crate::model::WorktreeInfo]) -> Result<(), String> {
    static ONE_AT_A_TIME: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock();
    let mut seen = BTreeSet::new();
    let failed: Vec<String> = trees
        .iter()
        .filter(|t| seen.insert(t.path.as_str()))
        .filter_map(|t| {
            let info = serde_json::to_value(t).and_then(serde_json::from_value).map_err(|e| e.to_string());
            info.and_then(|info| worktree::remove(&info, true)).err().map(|e| format!("{}: {e}", t.branch))
        })
        .collect();
    if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| {
        // A folder that's gone: resolve what's left of its path, so it still compares equal.
        match (p.parent(), p.file_name()) {
            (Some(parent), Some(name)) => canon(parent).join(name),
            _ => p.to_path_buf(),
        }
    })
}

/// The repos with worktrees under `worktrees_dir`, plus those containing a `seeds` folder (which
/// finds a repo whose worktree folders were all deleted by hand).
pub fn discover(worktrees_dir: &Path, seeds: &[PathBuf]) -> Vec<PathBuf> {
    let subdirs = |dir: &Path| -> Vec<PathBuf> { std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect() };
    let folders = subdirs(worktrees_dir).iter().flat_map(|repo| subdirs(repo)).collect::<Vec<_>>();
    let mut repos = BTreeSet::new();
    for dir in folders.iter().chain(seeds).filter(|d| d.is_dir()) {
        // The main checkout is always listed first.
        if let Ok(list) = git(dir, &["worktree", "list", "--porcelain"])
            && let Some(main) = list.lines().next().and_then(|l| l.strip_prefix("worktree "))
        {
            repos.insert(canon(Path::new(main)));
        }
    }
    repos.into_iter().collect()
}

/// Fetches each remote quietly; the ones that answered are the repo's fresh remotes.
pub fn fetch(path: PathBuf) -> Repo {
    let fresh = git(&path, &["remote"])
        .unwrap_or_default()
        .lines()
        .filter(|r| git_with_timeout(&path, &["-c", "credential.interactive=false", "fetch", "--prune", "--quiet", r], FETCH_TIMEOUT).is_ok())
        .map(String::from)
        .collect();
    Repo { path, fresh }
}

fn is_ancestor(repo: &Path, tip: &str, of: &str) -> bool {
    git(repo, &["merge-base", "--is-ancestor", tip, of]).is_ok()
}

fn exists(repo: &Path, rev: &str) -> bool {
    git(repo, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]).is_ok()
}

/// The default branch, locally and on the fresh remotes.
fn default_refs(repo: &Repo) -> Vec<String> {
    let dir = &repo.path;
    let mut names: Vec<String> = Vec::new();
    for remote in git(dir, &["remote"]).unwrap_or_default().lines() {
        let prefix = format!("refs/remotes/{remote}/");
        if let Ok(head) = git(dir, &["symbolic-ref", "--quiet", &format!("{prefix}HEAD")])
            && let Some(name) = head.strip_prefix(&prefix)
        {
            names.push(name.to_string());
        }
    }
    if names.is_empty() {
        names = vec!["main".into(), "master".into()];
    }
    names.sort();
    names.dedup();
    let mut refs = Vec::new();
    for name in &names {
        refs.push(format!("refs/heads/{name}"));
        refs.extend(repo.fresh.iter().map(|r| format!("refs/remotes/{r}/{name}")));
    }
    refs.retain(|r| exists(dir, r));
    refs
}

/// Whether `target` already has the branch's changes under other commits (squash or rebase).
fn applied_upstream(repo: &Path, tip: &str, target: &str) -> bool {
    let Ok(base) = git(repo, &["merge-base", target, tip]) else { return false };
    // A branch that changes nothing overall (work and its revert) has nothing to find upstream.
    if git(repo, &["diff", "--quiet", &base, tip]).is_ok() {
        return false;
    }
    let all_upstream = |head: &str| git(repo, &["cherry", target, head]).is_ok_and(|out| !out.is_empty() && !out.lines().any(|l| l.starts_with('+')));
    // `cherry` leaves merge commits out, so with one on the branch it can't vouch for everything.
    let no_merges = git(repo, &["rev-list", "--merges", "--count", &format!("{target}..{tip}")]).is_ok_and(|n| n == "0");
    if no_merges && all_upstream(tip) {
        return true;
    }
    // Merging the branch would leave the target's tree as it is.
    let merged_tree = git(repo, &["merge-tree", "--write-tree", target, tip]);
    let target_tree = git(repo, &["rev-parse", &format!("{target}^{{tree}}")]);
    if let (Ok(merged), Ok(tree)) = (merged_tree, target_tree)
        && merged.lines().next() == Some(tree.as_str())
    {
        return true;
    }
    // Squashed, and the target moved on in the same places: compare the branch as one commit.
    git(repo, &["-c", "user.name=winfer", "-c", "user.email=winfer@localhost", "commit-tree", &format!("{tip}^{{tree}}"), "-p", &base, "-m", "squash probe"])
        .is_ok_and(|probe| all_upstream(&probe))
}

/// Why the work up to `tip` counts as landed; `None` when it doesn't. `merged_into`: local
/// branches winfer itself merged worktrees into.
pub fn landed(repo: &Repo, branch: &str, tip: &str, merged_into: &[String]) -> Option<String> {
    landed_with(repo, branch, tip, merged_into, true)
}

/// `landed`; `published`: whether being on a fetched remote branch counts.
fn landed_with(repo: &Repo, branch: &str, tip: &str, merged_into: &[String], published: bool) -> Option<String> {
    let dir = &repo.path;
    let short = |r: &str| r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string();
    let mut targets = default_refs(repo);
    targets.extend(merged_into.iter().map(|b| format!("refs/heads/{b}")).filter(|r| exists(dir, r)));
    if let Some(t) = targets.iter().find(|t| is_ancestor(dir, tip, t)) {
        return Some(format!("merged into {}", short(t)));
    }
    // Published: its upstream on a fetched remote, or any other branch there.
    for remote in repo.fresh.iter().filter(|_| published) {
        let prefix = format!("refs/remotes/{remote}/");
        if let Ok(found) = git(dir, &["for-each-ref", "--count=1", "--format=%(refname)", &format!("--contains={tip}"), &prefix])
            && !found.is_empty()
        {
            return Some(format!("pushed to {}", short(&found)));
        }
    }
    // A local upstream (a branch set to track another local branch).
    if git(dir, &["config", "--get", &format!("branch.{branch}.remote")]).is_ok_and(|r| r == ".")
        && let Ok(up) = git(dir, &["rev-parse", "--symbolic-full-name", &format!("{branch}@{{upstream}}")])
        && up != format!("refs/heads/{branch}")
        && !up.strip_prefix("refs/heads/").is_some_and(|b| worktree::is_winfer_branch(dir, b))
        && is_ancestor(dir, tip, &up)
    {
        return Some(format!("merged into {}", short(&up)));
    }
    targets.iter().find(|t| applied_upstream(dir, tip, t)).map(|t| format!("its changes are in {}", short(t)))
}

/// What the app knows that git doesn't.
#[derive(Debug, Default, Clone)]
pub struct Rules {
    /// Folders panes, agents and workspaces work in.
    pub in_use: Vec<PathBuf>,
    /// (worktree folder, local branch) for the merges winfer itself made.
    pub merged_into: Vec<(PathBuf, String)>,
    /// Younger worktrees stay: their pane may not know its folder yet.
    pub min_age: Duration,
}

/// Why a worktree must stay even if its work landed.
fn blocked(wt: &ExistingWorktree, rules: &Rules) -> Option<String> {
    let path = canon(Path::new(&wt.info.path));
    let cwd = std::env::current_dir().ok();
    if rules.in_use.iter().chain(&cwd).any(|p| canon(p).starts_with(&path)) {
        return Some("a pane, agent or workspace is using it".into());
    }
    unsaved(wt, rules.min_age)
}

/// Why a worktree's folder holds something that could be lost: it is new, or has changes.
fn unsaved(wt: &ExistingWorktree, min_age: Duration) -> Option<String> {
    let path = canon(Path::new(&wt.info.path));
    if wt.prunable {
        return None;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    if wt.created_at.is_some_and(|at| now.saturating_sub(Duration::from_millis(at)) < min_age) {
        return Some("it was only just created".into());
    }
    // Asked outright: `status.showUntrackedFiles=no` would hide new files, from git's own check too.
    match git(&path, &["status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=none"]) {
        Ok(s) if s.is_empty() => None,
        Ok(_) => Some("uncommitted or untracked changes".into()),
        Err(e) => Some(format!("couldn't check for changes: {e}")),
    }
}

/// Whether the worktree at `path` holds nothing that could be lost, ignoring who uses it:
/// winfer made it, no uncommitted or untracked files, and its branch is merged into a default or
/// base branch, has no commits of its own, or was applied upstream by a squash or rebase. Merely
/// being pushed to a remote does not count. `Ok`: why it is safe; `Err`: why it is kept.
pub fn safe_to_close(repo: &Repo, path: &str, merged_into: &[String]) -> Result<String, String> {
    let list = worktree::list(&repo.path).map_err(|e| format!("couldn't list worktrees: {e}"))?;
    let folder = canon(Path::new(path));
    let wt = list.iter().find(|w| canon(Path::new(&w.info.path)) == folder).ok_or("it isn't a worktree of this repo")?;
    if wt.is_main || !wt.by_winfer {
        return Err("winfer didn't make it".into());
    }
    if let Some(reason) = unsaved(wt, Duration::ZERO) {
        return Err(reason);
    }
    let branch = &wt.info.branch;
    let tip = git(&repo.path, &["rev-parse", "--verify", &format!("refs/heads/{branch}")])?;
    landed_with(repo, branch, &tip, merged_into, false).ok_or_else(|| "its work isn't merged (a push alone doesn't count)".into())
}

/// Whether an agent may be closed: idle or done, not working and not waiting for the user.
/// `waiting`: Home sees it waiting for input, held by a usage limit or about to wake.
pub fn agent_safe_to_close(status: AgentStatus, waiting: bool) -> Result<(), String> {
    match status {
        AgentStatus::Working => Err("the agent is working".into()),
        AgentStatus::NeedsInput => Err("the agent needs input".into()),
        AgentStatus::Error => Err("the agent failed; its output may matter".into()),
        _ if waiting => Err("the agent is waiting for input or a usage limit".into()),
        AgentStatus::Idle | AgentStatus::Done => Ok(()),
    }
}

/// Removes the worktree, then its branch, unless either changed since it was checked.
fn remove(repo: &Path, wt: &ExistingWorktree, tip: &str) -> Result<(), String> {
    let branch = &wt.info.branch;
    // No `--force`: git refuses a dirty or locked worktree.
    git(repo, &["-c", "status.showUntrackedFiles=normal", "worktree", "remove", &wt.info.path])?;
    if git(repo, &["branch", "-d", branch]).is_err() {
        // `-d` only knows about merges into HEAD or the upstream. Delete the ref only if it
        // still points at the commit that was found to have landed.
        git(repo, &["update-ref", "-d", &format!("refs/heads/{branch}"), tip]).map_err(|e| format!("removed the worktree, but kept the branch: {e}"))?;
        let _ = git(repo, &["config", "--remove-section", &format!("branch.{branch}")]);
    }
    Ok(())
}

/// Cleans up the repo's landed worktrees under `worktrees_dir`.
pub fn clean(repo: &Repo, worktrees_dir: &Path, rules: &Rules) -> Report {
    let mut report = Report::default();
    let Ok(list) = worktree::list(&repo.path) else { return report };
    let ours = canon(worktrees_dir);
    for wt in list.iter().filter(|w| !w.is_main && w.by_winfer && canon(Path::new(&w.info.path)).starts_with(&ours)) {
        let (path, branch) = (wt.info.path.clone(), wt.info.branch.clone());
        let outcome = (|| {
            if let Some(reason) = blocked(wt, rules) {
                return Err(reason);
            }
            let tip = git(&repo.path, &["rev-parse", "--verify", &format!("refs/heads/{branch}")])?;
            let folder = canon(Path::new(&path));
            let merged_into: Vec<String> = rules.merged_into.iter().filter(|(p, _)| canon(p) == folder).map(|(_, base)| base.clone()).collect();
            let why = landed(repo, &branch, &tip, &merged_into).ok_or("its work hasn't landed")?;
            remove(&repo.path, wt, &tip)?;
            Ok(why)
        })();
        match outcome {
            Ok(why) => report.cleaned.push(Cleaned { repo: repo.path.to_string_lossy().into_owned(), path, branch, why }),
            Err(reason) => report.skipped.push(Skipped { path, branch, reason }),
        }
    }
    report
}

/// "Cleaned up 3 worktrees: winfer-1, winfer-2, …"; `None` when nothing was.
pub fn summary(cleaned: &[Cleaned]) -> Option<String> {
    const NAMED: usize = 5;
    if cleaned.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = cleaned.iter().take(NAMED).map(|c| c.branch.trim_start_matches("winfer/")).collect();
    if cleaned.len() > NAMED {
        names.push("…");
    }
    let what = if cleaned.len() == 1 { "worktree" } else { "worktrees" };
    Some(format!("Cleaned up {} {what}: {}", cleaned.len(), names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh(dir: &Path, script: &str) {
        let ok = Command::new("sh").arg("-ec").arg(script).current_dir(dir).status().unwrap().success();
        assert!(ok, "failed: {script}");
    }

    /// A repo on `main` with an identity, and a folder for its worktrees.
    struct Fixture {
        root: PathBuf,
        repo: PathBuf,
        trees: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("winfer-cleanup-{:x}", rand::random::<u64>()));
            let (repo, trees) = (root.join("repo"), root.join("worktrees"));
            std::fs::create_dir_all(&repo).unwrap();
            sh(&repo, "git init -q -b main && git config user.email t@t && git config user.name t && git config commit.gpgsign false && echo one > a.txt && git add . && git commit -qm init");
            Fixture { root, repo, trees }
        }

        /// A worktree on `winfer/<name>` with two commits.
        fn worktree(&self, name: &str) -> PathBuf {
            let path = self.fresh(name);
            sh(&path, &format!("echo {name} > {name}.txt && git add . && git commit -qm {name} && echo more >> {name}.txt && git commit -qam more"));
            path
        }

        /// A worktree with no commits of its own.
        fn fresh(&self, name: &str) -> PathBuf {
            let path = self.trees.join("repo-1").join(name);
            sh(&self.repo, &format!("git worktree add -q -b winfer/{name} '{}' main", path.display()));
            path
        }

        fn remote(&self) {
            sh(&self.root, "git init -q --bare -b main remote.git");
            sh(&self.repo, &format!("git remote add origin '{}' && git push -q origin main", self.root.join("remote.git").display()));
        }

        fn clean(&self, in_use: &[PathBuf]) -> Report {
            self.clean_with(Rules { in_use: in_use.to_vec(), ..Default::default() })
        }

        fn clean_with(&self, rules: Rules) -> Report {
            clean(&fetch(canon(&self.repo)), &self.trees, &rules)
        }

        fn has_branch(&self, name: &str) -> bool {
            exists(&self.repo, &format!("refs/heads/winfer/{name}"))
        }

        fn assert_cleaned(&self, path: &Path, name: &str, why: &str) {
            let report = self.clean(&[]);
            assert_eq!(report.cleaned.len(), 1, "{report:?}");
            assert!(report.cleaned[0].why.starts_with(why), "{report:?}");
            assert!(!path.exists() && !self.has_branch(name));
        }

        fn assert_kept(&self, report: Report, path: &Path, name: &str, reason: &str) {
            assert!(report.cleaned.is_empty(), "{report:?}");
            assert!(report.skipped.iter().any(|s| s.reason.contains(reason)), "{report:?}");
            assert!(path.exists() && self.has_branch(name));
        }
    }

    #[test]
    fn merged_worktrees_go() {
        let f = Fixture::new();
        let wt = f.worktree("claude-1");
        sh(&f.repo, "git merge -q --no-ff --no-edit winfer/claude-1");
        f.assert_cleaned(&wt, "claude-1", "merged into main");
    }

    #[test]
    fn squash_merged_worktrees_go_even_after_main_moves_on() {
        let f = Fixture::new();
        let wt = f.worktree("claude-1");
        sh(&f.repo, "git merge -q --squash winfer/claude-1 && git commit -qm squashed && echo later >> claude-1.txt && git commit -qam later");
        f.assert_cleaned(&wt, "claude-1", "its changes are in main");
    }

    #[test]
    fn rebase_merged_worktrees_go() {
        let f = Fixture::new();
        let wt = f.worktree("claude-1");
        sh(&f.repo, "echo two > b.txt && git add . && git commit -qm other && git cherry-pick main..winfer/claude-1 >/dev/null");
        f.assert_cleaned(&wt, "claude-1", "its changes are in main");
    }

    #[test]
    fn pushed_only_worktrees_go_and_the_remote_branch_stays() {
        let f = Fixture::new();
        f.remote();
        let wt = f.worktree("claude-1");
        sh(&wt, "git push -q origin HEAD:feature");
        f.assert_cleaned(&wt, "claude-1", "pushed to origin/feature");
        assert!(exists(&f.root.join("remote.git"), "refs/heads/feature"));
    }

    #[test]
    fn work_pushed_to_the_remote_default_branch_counts() {
        let f = Fixture::new();
        f.remote();
        let wt = f.worktree("claude-1");
        sh(&wt, "git push -q origin HEAD:main");
        f.assert_cleaned(&wt, "claude-1", "merged into origin/main");
    }

    #[test]
    fn remote_branches_that_cannot_be_fetched_do_not_count() {
        let f = Fixture::new();
        f.remote();
        let wt = f.worktree("claude-1");
        sh(&wt, "git push -q origin HEAD:feature");
        sh(&f.repo, "git remote set-url origin ../gone.git");
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "hasn't landed");
    }

    #[test]
    fn a_deleted_remote_branch_does_not_count() {
        let f = Fixture::new();
        f.remote();
        let wt = f.worktree("claude-1");
        sh(&wt, "git push -q origin HEAD:feature");
        sh(&f.root.join("remote.git"), "git branch -q -D feature");
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "hasn't landed");
    }

    #[test]
    fn unmerged_and_partly_merged_worktrees_stay() {
        let f = Fixture::new();
        let wt = f.worktree("claude-1");
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "hasn't landed");
        sh(&f.repo, "git cherry-pick winfer/claude-1~1 >/dev/null");
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "hasn't landed");
    }

    #[test]
    fn a_change_and_its_revert_stay() {
        let f = Fixture::new();
        let wt = f.fresh("claude-1");
        sh(&wt, "echo x > x.txt && git add . && git commit -qm x && git revert --no-edit HEAD >/dev/null");
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "hasn't landed");
    }

    #[test]
    fn dirty_and_untracked_worktrees_stay() {
        let f = Fixture::new();
        sh(&f.repo, "git config status.showUntrackedFiles no");
        let wt = f.fresh("claude-1");
        std::fs::write(wt.join("new.txt"), "new").unwrap();
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "untracked");
        std::fs::remove_file(wt.join("new.txt")).unwrap();
        std::fs::write(wt.join("a.txt"), "changed").unwrap();
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "uncommitted");
    }

    #[test]
    fn worktrees_in_use_stay() {
        let f = Fixture::new();
        let wt = f.fresh("claude-1");
        std::fs::create_dir(wt.join(".git-sub")).unwrap();
        f.assert_kept(f.clean(&[wt.join(".git-sub")]), &wt, "claude-1", "using it");
        f.assert_cleaned(&wt, "claude-1", "merged into main");
    }

    #[test]
    fn new_worktrees_stay_for_a_while() {
        let f = Fixture::new();
        let wt = f.fresh("claude-1");
        let report = f.clean_with(Rules { min_age: Duration::from_secs(600), ..Default::default() });
        f.assert_kept(report, &wt, "claude-1", "just created");
    }

    #[test]
    fn only_winfers_own_worktrees_are_touched() {
        let f = Fixture::new();
        let outside = f.root.join("elsewhere");
        sh(&f.repo, &format!("git worktree add -q -b winfer/claude-9 '{}' main", outside.display()));
        let named = f.trees.join("repo-1").join("feature");
        sh(&f.repo, &format!("git worktree add -q -b feature '{}' main", named.display()));
        let report = f.clean(&[]);
        assert!(report.cleaned.is_empty() && report.skipped.is_empty(), "{report:?}");
        assert!(outside.exists() && named.exists());
    }

    #[test]
    fn named_worktrees_are_cleaned_by_their_mark() {
        let f = Fixture::new();
        let ours = worktree::create_named(&f.trees, &f.repo, Some("Fix login"), "app").unwrap().unwrap();
        // The user's branch with a name like ours, checked out in winfer's folder.
        let theirs = f.trees.join("repo-1").join("signup");
        sh(&f.repo, &format!("git worktree add -q -b fix/signup '{}' main", theirs.display()));
        let report = f.clean(&[]);
        assert_eq!(report.cleaned.len(), 1, "{report:?}");
        assert_eq!(report.cleaned[0].branch, "fix/login");
        assert!(report.skipped.is_empty(), "{report:?}");
        assert!(!Path::new(&ours.path).exists() && theirs.exists());
        assert!(!exists(&f.repo, "refs/heads/fix/login") && exists(&f.repo, "refs/heads/fix/signup"));
    }

    #[test]
    fn a_merge_into_another_branch_counts_when_winfer_made_it() {
        let f = Fixture::new();
        sh(&f.repo, "git switch -qc develop");
        let wt = f.worktree("claude-1");
        sh(&f.repo, "git merge -q --no-ff --no-edit winfer/claude-1");
        f.assert_kept(f.clean(&[]), &wt, "claude-1", "hasn't landed");
        let report = f.clean_with(Rules { merged_into: vec![(wt.clone(), "develop".into())], ..Default::default() });
        assert_eq!(report.cleaned.len(), 1, "{report:?}");
    }

    #[test]
    fn deleted_folders_are_found_through_a_seed_and_forgotten() {
        let f = Fixture::new();
        let wt = f.fresh("claude-1");
        std::fs::remove_dir_all(&wt).unwrap();
        assert_eq!(discover(&f.trees, std::slice::from_ref(&f.repo)), vec![canon(&f.repo)]);
        f.assert_cleaned(&wt, "claude-1", "merged into main");
    }

    #[test]
    fn summaries_name_the_worktrees() {
        let one = Cleaned { repo: "/r".into(), path: "/w".into(), branch: "winfer/winfer-1".into(), why: String::new() };
        assert_eq!(summary(&[]), None);
        assert_eq!(summary(std::slice::from_ref(&one)).unwrap(), "Cleaned up 1 worktree: winfer-1");
        assert!(summary(&vec![one; 7]).unwrap().ends_with("winfer-1, …"));
    }

    #[test]
    fn safe_to_close_checks_the_work() {
        let f = Fixture::new();
        f.remote();
        let repo = fetch(canon(&f.repo));
        let check = |wt: &Path| safe_to_close(&repo, &wt.to_string_lossy(), &[]);
        let fresh = f.fresh("a");
        assert!(check(&fresh).unwrap().starts_with("merged into main"), "no commits ahead");
        std::fs::write(fresh.join("new.txt"), "x").unwrap();
        assert!(check(&fresh).unwrap_err().contains("untracked"));
        std::fs::remove_file(fresh.join("new.txt")).unwrap();
        std::fs::write(fresh.join("a.txt"), "changed").unwrap();
        assert!(check(&fresh).unwrap_err().contains("uncommitted"));
        let ahead = f.worktree("b");
        assert!(check(&ahead).is_err());
        sh(&ahead, "git push -q origin HEAD:feature");
        let repo2 = fetch(canon(&f.repo));
        assert!(safe_to_close(&repo2, &ahead.to_string_lossy(), &[]).unwrap_err().contains("push"));
        sh(&f.repo, "git merge -q --no-ff --no-edit winfer/b");
        assert!(check(&ahead).unwrap().starts_with("merged into"));
        let squashed = f.worktree("c");
        sh(&f.repo, "git merge -q --squash winfer/c && git commit -qm squashed");
        assert!(check(&squashed).unwrap().contains("in main"));
    }

    #[test]
    fn only_idle_or_done_agents_may_close() {
        use AgentStatus::*;
        assert!(agent_safe_to_close(Idle, false).is_ok() && agent_safe_to_close(Done, false).is_ok());
        assert!(agent_safe_to_close(Working, false).is_err() && agent_safe_to_close(NeedsInput, false).is_err());
        assert!(agent_safe_to_close(Error, false).is_err() && agent_safe_to_close(Idle, true).is_err());
    }

    #[test]
    fn discard_removes_each_worktree_once_and_carries_on_after_a_failure() {
        let f = Fixture::new();
        let tree = |name: &str| {
            let path = f.trees.join(name).to_string_lossy().to_string();
            sh(&f.repo, &format!("git worktree add -q -b agent/{name} '{path}'"));
            crate::model::WorktreeInfo { repo: f.repo.to_string_lossy().to_string(), path, branch: format!("agent/{name}"), base: "main".into() }
        };
        let (a, b) = (tree("a"), tree("b"));
        // Unsaved work goes too.
        std::fs::write(Path::new(&a.path).join("new.txt"), "x").unwrap();
        let gone = crate::model::WorktreeInfo { path: f.trees.join("gone").to_string_lossy().to_string(), branch: "agent/gone".into(), ..a.clone() };
        let failed = discard(&[a.clone(), gone, a.clone(), b.clone()]).unwrap_err();
        assert!(failed.starts_with("agent/gone: "), "{failed}");
        assert!(!failed.contains("agent/a"), "{failed}");
        assert!(!Path::new(&a.path).exists() && !Path::new(&b.path).exists());
        assert_eq!(git(&f.repo, &["branch", "--format=%(refname:short)"]).unwrap().trim(), "main");
    }
}
