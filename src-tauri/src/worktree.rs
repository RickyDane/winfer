//! One git worktree per agent pane, so parallel agents never edit the same checkout.
//!
//! Worktrees live under the app data dir (`worktrees/<repo>-<hash>/<name>`), on new branches
//! created from the repo's current branch. The native app names them after the work
//! (`fix/<slug>`, `agent/<workspace>-<n>`; see `create_named`), the Tauri app
//! `winfer/<provider>-<n>`. Branches winfer made are marked in the repo's git config.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::env::login_env;
use crate::pty::resolve_cwd;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    pub repo: String,
    pub path: String,
    pub branch: String,
    pub base: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiff {
    /// Unified diff of committed + uncommitted changes since the branch point.
    /// Capped at [`MAX_DIFF_BYTES`]: a turn that rewrites a huge tracked file
    /// otherwise returns gigabytes over IPC, which killed WebView2 on Windows
    /// (single ~2.95 GB allocation converting the reply, crash 2026-11-03).
    pub diff: String,
    /// Byte length of the full diff before capping.
    pub diff_bytes: u64,
    /// Whether `diff` was cut at the cap (stats derived from it undercount).
    pub diff_truncated: bool,
    pub untracked: Vec<String>,
    /// Lines in the untracked text files (new files the diff doesn't show).
    pub untracked_lines: u64,
    /// Lines of each untracked file, in `untracked`'s order.
    pub untracked_line_counts: Vec<u64>,
    /// Commits on the worktree branch that aren't on the base.
    pub ahead: u32,
    /// Uncommitted changes (tracked or untracked) in the worktree.
    pub dirty: bool,
}

/// Longest a git command may run. One stuck on an antivirus scan, a network drive or a
/// credential prompt must not hold its thread (and the UI waiting on it) forever.
const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Fetching talks to remotes, which can be slow on big repos.
const FETCH_TIMEOUT: Duration = Duration::from_secs(300);
/// `worktree add` checks out every file, and LFS smudge filters or a post-checkout hook can
/// take minutes on a big repo.
const WORKTREE_ADD_TIMEOUT: Duration = Duration::from_secs(300);

struct GitOutput {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Runs git in `dir`, killing it after `timeout`.
///
/// `GIT_OPTIONAL_LOCKS=0`: the sidebar polls `git status`, which would otherwise refresh the
/// index and take `index.lock`, making an agent's own git commands in that worktree fail with
/// "Another git process seems to be running".
fn run_git(dir: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput, String> {
    let mut child = crate::env::no_window(&mut Command::new(crate::env::program("git")))
        .arg("-C")
        .arg(dir)
        .args(args)
        .envs(login_env())
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run git: {e}"))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    // Most git calls take a few ms: poll often at first, then back off.
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                // The drain threads end once git's helpers let go of the pipes; not waited for.
                return Err(format!("git {} took longer than {}s and was stopped", args.first().unwrap_or(&""), timeout.as_secs()));
            }
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("couldn't run git: {e}")),
        }
    };
    Ok(GitOutput {
        code: status.code(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Reads a child's pipe to the end on its own thread, so a full pipe can't stall the child
/// while we wait for it.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    })
}

pub fn git_with_timeout(dir: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let out = run_git(dir, args, timeout)?;
    if out.code == Some(0) {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_with_timeout(dir, args, GIT_TIMEOUT)
}

/// The refs a worktree's changes are measured against: its base branch and, when it has one, that
/// branch's upstream (`main` and `origin/main`). A branch that merged the newer `origin/main` in
/// otherwise counted everything that landed there since the local `main` was last updated as its
/// own change, and kept showing files a PR had already removed.
pub fn base_refs(dir: &Path, base: &str) -> Vec<String> {
    let mut refs = vec![base.to_string()];
    let upstream = git(dir, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", &format!("{base}@{{upstream}}")]).ok().filter(|u| !u.is_empty()).or_else(|| {
        // No tracking set up: the usual remote's branch of that name.
        let name = base.strip_prefix("refs/heads/").unwrap_or(base);
        let candidate = format!("origin/{name}");
        git(dir, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{candidate}")]).ok().map(|_| candidate)
    });
    refs.extend(upstream.filter(|u| u != base));
    refs
}

/// Where HEAD branched off its base, counting the base's upstream: the newest common ancestor of
/// HEAD and either of [`base_refs`].
pub fn fork_point(dir: &Path, base: &str, timeout: Duration) -> Result<String, String> {
    let refs = base_refs(dir, base);
    let mut args = vec!["merge-base", "HEAD"];
    args.extend(refs.iter().map(String::as_str));
    git_with_timeout(dir, &args, timeout)
}

/// Commits on HEAD that neither the base nor its upstream has.
fn commits_ahead(dir: &Path, base: &str) -> Result<u32, String> {
    let refs = base_refs(dir, base);
    let mut args = vec!["rev-list", "--count", "HEAD", "--not"];
    args.extend(refs.iter().map(String::as_str));
    Ok(git(dir, &args)?.parse().unwrap_or(0))
}

fn repo_root(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(PathBuf::from)
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// Where winfer keeps a repo's worktrees: `<app data>/worktrees/<repo>-<hash>`.
fn worktrees_parent(worktrees_dir: &Path, repo: &Path) -> PathBuf {
    let repo_name = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let mut hasher = DefaultHasher::new();
    repo.hash(&mut hasher);
    worktrees_dir.join(format!("{repo_name}-{:08x}", hasher.finish() as u32))
}

/// The repo's main checkout (first in `git worktree list`), even from inside a linked worktree.
fn main_checkout(dir: &Path) -> Option<PathBuf> {
    let top = repo_root(dir)?;
    git(&top, &["worktree", "list", "--porcelain"])
        .ok()
        .and_then(|p| p.lines().next().and_then(|l| l.strip_prefix("worktree ")).map(PathBuf::from))
        .or(Some(top))
}

/// The branch checked out in `repo`'s main checkout (or its commit when detached).
fn current_branch(repo: &Path) -> Result<String, String> {
    git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"]).or_else(|_| git(repo, &["rev-parse", "HEAD"]))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    /// e.g. "feature/login" or, for remote ones, "origin/feature/login".
    pub name: String,
    pub remote: bool,
    /// Last commit, ms since the epoch.
    pub last_commit_at: Option<u64>,
    /// Folder where it's checked out (main checkout or a worktree), if anywhere.
    pub checked_out_at: Option<String>,
    /// The remote branch it can be brought up to date from ("origin/feature/login"): its
    /// upstream for a local branch, itself for a remote one.
    pub upstream: Option<String>,
}

/// Local branches (newest first), then remote ones without a local branch of the same name.
pub fn branches(dir: &Path) -> Result<Vec<Branch>, String> {
    let repo = main_checkout(dir).ok_or("not a git repository")?;
    let refs = git(
        &repo,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%09%(committerdate:unix)%09%(worktreepath)%09%(upstream:short)%09%(upstream:remotename)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for line in refs.lines() {
        let mut parts = line.split('\t');
        let (Some(refname), Some(date), worktree, upstream, upstream_remote) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let last_commit_at = date.trim().parse::<u64>().ok().map(|s| s * 1000);
        let checked_out_at = worktree.filter(|w| !w.is_empty()).map(String::from);
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            // An upstream that's another local branch (remote ".") has nothing to pull.
            let upstream = upstream.filter(|u| !u.is_empty() && upstream_remote.is_some_and(|r| !r.is_empty() && r != ".")).map(String::from);
            local.push(Branch { name: name.into(), remote: false, last_commit_at, checked_out_at, upstream });
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            if !name.ends_with("/HEAD") {
                remote.push(Branch { name: name.into(), remote: true, last_commit_at, checked_out_at: None, upstream: Some(name.into()) });
            }
        }
    }
    // A remote branch that already has a local twin is reached through the local one.
    let locals: std::collections::HashSet<String> = local.iter().map(|b| b.name.clone()).collect();
    remote.retain(|b| !b.name.split_once('/').is_some_and(|(_, short)| locals.contains(short)));
    local.extend(remote);
    Ok(local)
}

fn already_checked_out(branch: &str) -> String {
    format!("“{branch}” is already checked out in another folder. Open that worktree from the sidebar instead.")
}

/// Fetches the remote `branch` comes from and returns what to start the worktree from so it has
/// the remote's latest commits. A local branch behind its upstream is fast-forwarded (a new
/// branch starts from the upstream instead); one with unpushed commits on top is already up to
/// date; one that has diverged is an error.
fn pull_latest(repo: &Path, branch: &str, is_remote: bool, new_branch: bool) -> Result<String, String> {
    let (upstream, remote) = if is_remote {
        // "origin/x": the remote is the longest remote name the ref starts with.
        let remotes = git(repo, &["remote"])?;
        let remote = remotes
            .lines()
            .filter(|r| branch.strip_prefix(r).is_some_and(|rest| rest.starts_with('/')))
            .max_by_key(|r| r.len())
            .ok_or_else(|| format!("Couldn't tell which remote “{branch}” comes from."))?
            .to_string();
        (branch.to_string(), remote)
    } else {
        let local_ref = format!("refs/heads/{branch}");
        let up = git(repo, &["for-each-ref", "--format=%(upstream:short)%09%(upstream:remotename)", &local_ref])?;
        match up.split_once('\t') {
            Some((u, r)) if !u.is_empty() && !r.is_empty() && r != "." => (u.to_string(), r.to_string()),
            _ => return Err(format!("“{branch}” has no remote branch to pull from. Use the local branch instead.")),
        }
    };
    git_with_timeout(repo, &["fetch", "--quiet", "--prune", &remote], FETCH_TIMEOUT).map_err(|e| format!("Fetching {remote} failed: {e}"))?;
    let latest = git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{upstream}^{{commit}}")])
        .map_err(|_| format!("“{upstream}” is gone from {remote}."))?;
    if is_remote {
        return Ok(branch.to_string());
    }

    let current = git(repo, &["rev-parse", &format!("refs/heads/{branch}")])?;
    let is_ancestor = |a: &str, b: &str| git(repo, &["merge-base", "--is-ancestor", a, b]).is_ok();
    if current == latest || is_ancestor(&latest, &current) {
        // Up to date, or ahead with unpushed commits.
        return Ok(branch.to_string());
    }
    if !is_ancestor(&current, &latest) {
        return Err(format!("“{branch}” and “{upstream}” have diverged. Pull it by hand, or use the local branch."));
    }
    // Behind. A new branch just starts from the upstream, leaving the local one alone.
    if new_branch {
        return Ok(upstream);
    }
    // Otherwise fast-forward it, unless it's checked out (moving the ref under its files would
    // make them look changed; the worktree couldn't be made anyway).
    let checked_out = !git(repo, &["for-each-ref", "--format=%(worktreepath)", &format!("refs/heads/{branch}")])?.is_empty();
    if checked_out {
        return Err(already_checked_out(branch));
    }
    git(repo, &["update-ref", "-m", "winfer: fast-forward to remote", &format!("refs/heads/{branch}"), &latest, &current])?;
    Ok(branch.to_string())
}

/// A worktree for an existing branch, or — with `new_branch` — for a new branch started from it.
/// Remote branches ("origin/x") get a local tracking branch "x". With `latest`, the branch is
/// first brought up to date with its remote (see `pull_latest`); otherwise it's used as it is.
pub fn create_from_branch(
    worktrees_dir: &Path,
    dir: &Path,
    branch: &str,
    new_branch: Option<&str>,
    latest: bool,
) -> Result<WorktreeInfo, String> {
    let repo = main_checkout(dir).ok_or("not a git repository")?;
    let base = current_branch(&repo)?;
    let is_remote = git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{branch}")]).is_ok()
        && !branch_exists(&repo, branch);
    let new_branch = new_branch.map(str::trim).filter(|b| !b.is_empty());
    if let Some(name) = new_branch {
        git(&repo, &["check-ref-format", "--branch", name]).map_err(|_| format!("“{name}” isn't a valid branch name"))?;
        if branch_exists(&repo, name) {
            return Err(format!("A branch named “{name}” already exists. Pick it from the list instead."));
        }
    }
    let start = if latest { pull_latest(&repo, branch, is_remote, new_branch.is_some())? } else { branch.to_string() };
    let local = match (new_branch, is_remote) {
        (Some(name), _) => name.to_string(),
        (None, true) => branch.split_once('/').map_or(branch, |(_, short)| short).to_string(),
        (None, false) => branch.to_string(),
    };

    let parent = worktrees_parent(worktrees_dir, &repo);
    let leaf = local.replace(['/', '\\', ' '], "-");
    let path = (1..)
        .map(|n| if n == 1 { parent.join(&leaf) } else { parent.join(format!("{leaf}-{n}")) })
        .find(|p| !p.exists())
        .expect("unbounded range");
    std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    let path_str = path.to_string_lossy().into_owned();
    match (new_branch, is_remote) {
        // --no-track: started from a remote branch, it would otherwise track one of another name.
        (Some(name), _) => git_with_timeout(&repo, &["worktree", "add", "--no-track", "-b", name, &path_str, &start], WORKTREE_ADD_TIMEOUT),
        (None, true) => git_with_timeout(&repo, &["worktree", "add", "--track", "-b", &local, &path_str, &start], WORKTREE_ADD_TIMEOUT),
        (None, false) => git_with_timeout(&repo, &["worktree", "add", &path_str, &start], WORKTREE_ADD_TIMEOUT),
    }
    .map_err(|e| {
        if e.contains("already checked out") || e.contains("is already used by worktree") {
            already_checked_out(branch)
        } else {
            e
        }
    })?;
    seed_codegraph(&repo, &path);
    Ok(WorktreeInfo {
        repo: repo.to_string_lossy().into_owned(),
        path: path_str,
        branch: local,
        base,
    })
}

/// Files of a codegraph index (`.codegraph/`, gitignored); its daemon's socket and pid stay behind.
const CODEGRAPH_FILES: [&str; 4] = ["codegraph.db", "codegraph.db-wal", "codegraph.db-shm", ".gitignore"];

/// Gives a new worktree a copy of the main checkout's codegraph index, so agents in it get
/// codegraph too (see `mcp::codegraph_server`): `.codegraph/` is gitignored, so `git worktree
/// add` leaves it out. codegraph re-syncs the copy against the worktree's files when its server
/// starts. On APFS (and reflink filesystems) the copy is a clone, instant at any size.
fn seed_codegraph(repo: &Path, worktree: &Path) {
    let (from, to) = (repo.join(".codegraph"), worktree.join(".codegraph"));
    if !from.join("codegraph.db").is_file() || to.exists() {
        return;
    }
    let copied = std::fs::create_dir_all(&to).is_ok()
        && CODEGRAPH_FILES.iter().all(|f| !from.join(f).is_file() || std::fs::copy(from.join(f), to.join(f)).is_ok());
    // A partial index is worse than none: codegraph would trust it.
    if !copied {
        let _ = std::fs::remove_dir_all(&to);
    }
}

/// Updates remote branches (`git fetch --all --prune`).
pub fn fetch(dir: &Path) -> Result<(), String> {
    let repo = main_checkout(dir).ok_or("not a git repository")?;
    git_with_timeout(&repo, &["fetch", "--all", "--prune", "--quiet"], FETCH_TIMEOUT).map(|_| ())
}

/// Creates a worktree for `provider` in the repo containing `dir`. `Ok(None)` if not a git repo.
pub fn create(
    worktrees_dir: &Path,
    dir: &Path,
    provider: &str,
) -> Result<Option<WorktreeInfo>, String> {
    add_new(worktrees_dir, dir, |_, n| (format!("winfer/{provider}-{n}"), format!("{provider}-{n}")))
}

/// Like `create`, named after what the worktree is for: `<type>/<slug>` from `work` (a task's
/// goal or a pane's first prompt), else `agent/<workspace>-<n>`. The folder is the part after
/// the slash; taken names get `-2`, `-3`…
#[allow(dead_code)] // The native app's.
pub fn create_named(worktrees_dir: &Path, dir: &Path, work: Option<&str>, workspace: &str) -> Result<Option<WorktreeInfo>, String> {
    let named = work.and_then(branch_slug);
    // Every word of the workspace's name counts, filler or not.
    let workspace: String = words(workspace).join("-").chars().take(MAX_SLUG).collect();
    let workspace = match workspace.trim_end_matches('-') {
        "" => "pane".to_string(),
        w => w.to_string(),
    };
    add_new(worktrees_dir, dir, |taken, n| {
        let (kind, leaf) = match &named {
            Some((kind, slug)) if n == 1 => (*kind, slug.clone()),
            Some((kind, slug)) => (*kind, format!("{slug}-{n}")),
            None => ("agent", format!("{workspace}-{n}")),
        };
        // A branch called `fix` leaves no room for `fix/…`.
        let separator = if taken.contains(&kind.to_string()) { '-' } else { '/' };
        (format!("{kind}{separator}{leaf}"), leaf)
    })
}

const MAX_SLUG: usize = 40;

const FILLER: &[&str] = &[
    "a", "an", "the", "and", "or", "to", "of", "for", "in", "on", "at", "as", "soon", "is", "are", "be", "been", "it", "its", "that", "this",
    "these", "those", "with", "from", "by", "into", "so", "please", "we", "i", "you", "our", "my", "can", "should", "would", "some", "just",
    "also", "task",
];

/// Words starting a side clause: once the name says enough, the rest is left out.
const CLAUSE: &[&str] = &["when", "once", "because", "while", "instead", "after", "before", "so", "as", "if", "which", "but"];

/// Lowercase ascii words of `text` (apostrophes join, anything else separates).
fn words(text: &str) -> Vec<String> {
    let mut plain = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            '\'' | '’' => {}
            'ä' => plain.push_str("ae"),
            'ö' => plain.push_str("oe"),
            'ü' => plain.push_str("ue"),
            'ß' => plain.push_str("ss"),
            'à' | 'á' | 'â' => plain.push('a'),
            'è' | 'é' | 'ê' => plain.push('e'),
            'ç' => plain.push('c'),
            c if c.is_ascii_alphanumeric() => plain.push(c),
            _ => plain.push(' '),
        }
    }
    plain.split_whitespace().map(String::from).collect()
}

/// Up to `max` characters of hyphenated words, without filler, cut between words.
fn slugify(text: &str, max: usize) -> String {
    let mut slug = String::new();
    let mut kept = 0;
    for word in words(text) {
        if kept >= 3 && CLAUSE.contains(&word.as_str()) {
            break;
        }
        if FILLER.contains(&word.as_str()) {
            continue;
        }
        if slug.is_empty() {
            slug = word.chars().take(max).collect();
        } else if slug.len() + 1 + word.len() <= max {
            slug.push('-');
            slug.push_str(&word);
        } else {
            break;
        }
        kept += 1;
    }
    slug
}

/// The branch type a goal reads like; `task` when it doesn't say.
fn branch_kind(words: &[String]) -> &'static str {
    let first = words.iter().map(String::as_str).find(|w| !matches!(*w, "please" | "task" | "can" | "you")).unwrap_or_default();
    let any = |set: &[&str]| words.iter().any(|w| set.contains(&w.as_str()));
    match first {
        "fix" | "repair" | "resolve" | "correct" | "stop" | "prevent" | "dismiss" | "debug" => "fix",
        "refactor" | "simplify" | "extract" | "restructure" | "deduplicate" => "refactor",
        "document" | "docs" => "docs",
        _ if any(&["docs", "readme", "documentation", "changelog"]) => "docs",
        _ if any(&["bug", "crash", "crashes", "broken", "regression", "fix"]) => "fix",
        "add" | "implement" | "create" | "build" | "support" | "show" | "allow" | "enable" | "introduce" | "make" => "feat",
        "chore" | "bump" | "update" | "upgrade" | "remove" | "delete" | "clean" | "release" | "rename" => "chore",
        _ if any(&["refactor"]) => "refactor",
        _ => "task",
    }
}

/// `(type, slug)` for the first line of `work`; `None` when nothing in it can be spelled.
fn branch_slug(work: &str) -> Option<(&'static str, String)> {
    let line = work.lines().map(str::trim).find(|l| !l.is_empty())?;
    let all = words(line);
    let kind = branch_kind(&all);
    // "fix/fix-login" says it twice.
    let mut rest: &[String] = &all;
    while let Some((head, tail)) = rest.split_first()
        && (FILLER.contains(&head.as_str()) || head == kind || (head == "document" && kind == "docs"))
        && !tail.is_empty()
    {
        rest = tail;
    }
    let slug = slugify(&rest.join(" "), MAX_SLUG);
    (!slug.is_empty()).then_some((kind, slug))
}

/// Every local and remote-tracking branch name, lowercased (macOS and Windows ref files ignore
/// case), along with each of its `/` prefixes, which can't be branches themselves.
fn taken_names(repo: &Path) -> Result<(HashSet<String>, HashSet<String>), String> {
    let refs = git(repo, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"])?;
    let (mut branches, mut used) = (HashSet::new(), HashSet::new());
    for full in refs.lines().map(str::to_lowercase) {
        let name = full.strip_prefix("refs/heads/").or_else(|| full.strip_prefix("refs/remotes/").and_then(|r| r.split_once('/')).map(|(_, n)| n));
        let Some(name) = name else { continue };
        branches.insert(name.to_string());
        used.insert(name.to_string());
        used.extend(name.match_indices('/').map(|(i, _)| name[..i].to_string()));
    }
    Ok((branches, used))
}

/// Git config key marking a branch winfer made, whatever its name.
fn mark_key(branch: &str) -> String {
    format!("branch.{branch}.winfermade")
}

/// Whether winfer made `branch` (`winfer/…` ones predate the mark).
pub fn is_winfer_branch(repo: &Path, branch: &str) -> bool {
    branch.starts_with("winfer/") || git(repo, &["config", "--type=bool", "--get", &mark_key(branch)]).is_ok_and(|v| v == "true")
}

/// Serializes picking a free worktree/branch name so parallel panes don't collide.
static CREATE_LOCK: Mutex<()> = Mutex::new(());

/// Adds a worktree on a new branch off the current one, under the first free name `name` gives
/// for 1, 2, … (it also gets the existing branch names).
fn add_new(
    worktrees_dir: &Path,
    dir: &Path,
    name: impl Fn(&HashSet<String>, u32) -> (String, String),
) -> Result<Option<WorktreeInfo>, String> {
    let Some(repo) = repo_root(dir) else {
        return Ok(None);
    };

    let base = match git(&repo, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Ok(branch) => branch,
        // Detached HEAD: branch from the commit itself.
        Err(_) => git(&repo, &["rev-parse", "HEAD"])?,
    };

    let parent = worktrees_parent(worktrees_dir, &repo);
    std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;

    // Race and A/B panes start at the same moment, often with the same name. Picking a free
    // one and claiming it must not interleave, or both pick it and one fails with "already
    // exists". The lock covers this process; the retry covers anything else (another winfer,
    // a manual `git worktree add`) taking the name in between.
    let _guard = CREATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let (branches, used) = taken_names(&repo)?;
    // Bounded so an unexpected "already exists" can't loop forever.
    for n in 1..1000 {
        let (branch, leaf) = name(&branches, n);
        let path = parent.join(leaf);
        if used.contains(&branch.to_lowercase()) || branch_exists(&repo, &branch) || path.exists() {
            continue;
        }
        match git_with_timeout(
            &repo,
            &[
                "worktree",
                "add",
                "--no-track",
                "-b",
                &branch,
                &path.to_string_lossy(),
                &base,
            ],
            WORKTREE_ADD_TIMEOUT,
        ) {
            Ok(_) => {
                // Without the mark it's treated as the user's: kept, never cleaned up.
                if let Err(e) = git(&repo, &["config", &mark_key(&branch), "true"]) {
                    crate::diagnostics::warn("worktree", &format!("couldn't mark {branch} as winfer's: {e}"));
                }
                seed_codegraph(&repo, &path);
                return Ok(Some(WorktreeInfo {
                    repo: repo.to_string_lossy().into_owned(),
                    path: path.to_string_lossy().into_owned(),
                    branch,
                    base,
                }))
            }
            Err(e) if e.contains("already exists") => continue,
            Err(e) => return Err(e),
        }
    }
    Err("couldn't find a free worktree name".into())
}

/// Largest diff sent to the webview. Far above any diff a human reviews in
/// the diff view, far below the gigabyte replies that killed WebView2.
pub const MAX_DIFF_BYTES: usize = 8 * 1024 * 1024;

/// Cuts `text` to at most `max` bytes on a char boundary. Returns the cut
/// text and whether anything was dropped.
pub fn cap_diff(mut text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}

pub fn diff(info: &WorktreeInfo) -> Result<WorktreeDiff, String> {
    let path = Path::new(&info.path);
    let merge_base = fork_point(path, &info.base, GIT_TIMEOUT)?;
    // Diffing against the merge base with no second commit compares to the working tree,
    // so committed and uncommitted changes show together.
    // Fixed prefixes and rename detection whatever the user's git config says.
    let diff = git(path, &["-c", "core.quotepath=off", "diff", "--no-color", "--no-ext-diff", "-M", "--src-prefix=a/", "--dst-prefix=b/", &merge_base])?;
    let diff_bytes = diff.len() as u64;
    let (diff, diff_truncated) = cap_diff(diff, MAX_DIFF_BYTES);
    if diff_truncated {
        crate::diagnostics::warn("payload", &format!("worktree diff capped: {diff_bytes} bytes, sending first {MAX_DIFF_BYTES}"));
        crate::diagnostics::breadcrumb(format!("worktree diff capped {diff_bytes}B"));
    }
    let untracked = git(path, &["-c", "core.quotepath=off", "ls-files", "--others", "--exclude-standard"])?
        .lines()
        .map(String::from)
        .collect::<Vec<_>>();
    let untracked_line_counts: Vec<u64> = untracked.iter().map(|f| text_lines(&path.join(f))).collect();
    let untracked_lines = untracked_line_counts.iter().sum();
    let ahead = commits_ahead(path, &info.base)?;
    let dirty = !git(path, &["status", "--porcelain"])?.is_empty();
    Ok(WorktreeDiff {
        diff,
        diff_bytes,
        diff_truncated,
        untracked,
        untracked_lines,
        untracked_line_counts,
        ahead,
        dirty,
    })
}

/// Lines in a text file; 0 for binaries, unreadable and very large files.
fn text_lines(file: &Path) -> u64 {
    const MAX_BYTES: u64 = 2 * 1024 * 1024;
    if std::fs::metadata(file).map_or(true, |m| !m.is_file() || m.len() > MAX_BYTES) {
        return 0;
    }
    match std::fs::read(file) {
        Ok(bytes) if !bytes.contains(&0) => {
            let newlines = bytes.iter().filter(|&&b| b == b'\n').count() as u64;
            newlines + u64::from(bytes.last().is_some_and(|&b| b != b'\n'))
        }
        _ => 0,
    }
}

/// Merges the worktree branch into its base in the main checkout. Refuses instead of
/// guessing when either side has uncommitted changes; aborts cleanly on conflicts.
pub fn merge(info: &WorktreeInfo) -> Result<String, String> {
    let path = Path::new(&info.path);
    let repo = Path::new(&info.repo);

    if !git(path, &["status", "--porcelain"])?.is_empty() {
        return Err(
            "The worktree has uncommitted changes. Ask the agent to commit them first.".into(),
        );
    }
    // The agent may have switched branches: merging `info.branch` would leave its commits out
    // and still report success.
    let working_on = git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_default();
    if working_on != info.branch {
        let now = if working_on.is_empty() { "a detached commit".to_string() } else { format!("“{working_on}”") };
        return Err(format!("The worktree is on {now}, not “{}”. Switch it back first.", info.branch));
    }
    let current = git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_default();
    if current != info.base {
        return Err(format!(
            "The main checkout is on “{current}”, not “{}”. Switch it back first.",
            info.base
        ));
    }
    if !git(repo, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err(
            "The main checkout has uncommitted changes. Commit or stash them first.".into(),
        );
    }

    match git(repo, &["merge", "--no-ff", "--no-edit", &info.branch]) {
        Ok(out) => {
            git(repo, &["merge-base", "--is-ancestor", &info.branch, "HEAD"])
                .map_err(|_| format!("git reported success, but “{}” isn't in “{}”.", info.branch, info.base))?;
            Ok(out)
        }
        Err(err) => {
            let _ = git(repo, &["merge", "--abort"]);
            Err(format!("Merge failed and was aborted:\n{err}"))
        }
    }
}

/// Files a worktree changed since it branched off, committed or not (untracked included).
fn changed_files(info: &WorktreeInfo) -> Result<Vec<String>, String> {
    let path = Path::new(&info.path);
    let merge_base = fork_point(path, &info.base, GIT_TIMEOUT)?;
    let mut files: Vec<String> = git(path, &["diff", "--name-only", "--no-renames", &merge_base])?
        .lines()
        .chain(git(path, &["ls-files", "--others", "--exclude-standard"])?.lines())
        .map(String::from)
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Files that conflict when `theirs` is merged into `ours` (both commits or branches), without
/// touching any checkout. Empty when it merges cleanly.
fn merge_conflicts(repo: &Path, ours: &str, theirs: &str) -> Result<Vec<String>, String> {
    let out = run_git(repo, &["merge-tree", "--write-tree", "--name-only", "--no-messages", ours, theirs], GIT_TIMEOUT)?;
    match out.code {
        Some(0) => Ok(Vec::new()),
        // Exit 1: conflicts. The tree id comes first, then the conflicted files.
        Some(1) => {
            let mut files: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().skip(1).filter(|l| !l.is_empty()).map(String::from).collect();
            files.dedup();
            Ok(files)
        }
        _ => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConflictItem {
    pub path: String,
    pub branch: String,
    /// Files changed since branching off (committed or not).
    pub files: Vec<String>,
    /// Commits on the base the branch doesn't have yet: the base moved on since.
    pub behind: u32,
    /// Files that conflict if the committed work is merged into the base now.
    pub base_conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConflictPair {
    /// Worktree paths.
    pub a: String,
    pub b: String,
    /// Files both changed.
    pub overlap: Vec<String>,
    /// Of those, the ones whose committed changes actually conflict.
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConflictReport {
    pub items: Vec<ConflictItem>,
    /// Pairs of worktrees (of the same repo) that touch the same files.
    pub pairs: Vec<ConflictPair>,
}

/// Which worktrees would collide: with their base as it is now, and with each other once one
/// of them is merged. Worktrees that are gone are left out.
pub fn conflicts(infos: &[WorktreeInfo]) -> ConflictReport {
    let mut items: Vec<(WorktreeInfo, ConflictItem)> = Vec::new();
    for info in infos {
        let path = Path::new(&info.path);
        let Ok(files) = changed_files(info) else { continue };
        let behind = git(path, &["rev-list", "--count", &format!("HEAD..{}", info.base)]).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        // Run from the worktree, so HEAD is its branch's tip.
        let base_conflicts = merge_conflicts(path, &info.base, "HEAD").unwrap_or_default();
        items.push((info.clone(), ConflictItem { path: info.path.clone(), branch: info.branch.clone(), files, behind, base_conflicts }));
    }
    let mut pairs = Vec::new();
    for (i, (a, ia)) in items.iter().enumerate() {
        for (b, ib) in &items[i + 1..] {
            if a.repo != b.repo {
                continue;
            }
            let overlap: Vec<String> = ia.files.iter().filter(|f| ib.files.binary_search(f).is_ok()).cloned().collect();
            if overlap.is_empty() {
                continue;
            }
            let conflicts = merge_conflicts(Path::new(&a.path), "HEAD", &b.branch).unwrap_or_default();
            pairs.push(ConflictPair { a: a.path.clone(), b: b.path.clone(), overlap, conflicts });
        }
    }
    ConflictReport { items: items.into_iter().map(|(_, item)| item).collect(), pairs }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SyncOutcome {
    /// The branch already has everything on the base.
    UpToDate,
    /// The base was merged into the branch.
    Synced { commits: u32 },
    /// Merging the base in conflicts; nothing was changed.
    Conflicts { files: Vec<String> },
}

/// Brings the base's new commits into the worktree branch (a merge, so the agent's history stays
/// as it is), so tests can run on what the base will look like after merging. On conflicts it
/// backs out and names the files.
pub fn sync_with_base(info: &WorktreeInfo) -> Result<SyncOutcome, String> {
    let path = Path::new(&info.path);
    let behind: u32 = git(path, &["rev-list", "--count", &format!("HEAD..{}", info.base)])?.parse().unwrap_or(0);
    if behind == 0 {
        return Ok(SyncOutcome::UpToDate);
    }
    if !git(path, &["status", "--porcelain"])?.is_empty() {
        return Err("The worktree has uncommitted changes. Commit them first.".into());
    }
    let message = format!("Merge {} into {}", info.base, info.branch);
    match git(path, &["-c", "user.name=winfer", "-c", "user.email=winfer@localhost", "merge", "--no-edit", "-m", &message, &info.base]) {
        Ok(_) => Ok(SyncOutcome::Synced { commits: behind }),
        Err(err) => {
            let files: Vec<String> = git(path, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default().lines().map(String::from).collect();
            let _ = git(path, &["merge", "--abort"]);
            if files.is_empty() {
                Err(err)
            } else {
                Ok(SyncOutcome::Conflicts { files })
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExistingWorktree {
    /// What a pane needs to work in it (diff, merge, review use `base`).
    pub info: WorktreeInfo,
    /// On a branch winfer made (see `is_winfer_branch`), as opposed to by hand or another tool.
    pub by_winfer: bool,
    /// Its folder is gone (`git worktree prune` would drop it).
    pub prunable: bool,
    /// When the folder was created (ms since the epoch), if known.
    pub created_at: Option<u64>,
    /// When the branch was last committed to (ms since the epoch).
    pub last_commit_at: Option<u64>,
    /// Commits on the branch that aren't on the base.
    pub ahead: u32,
    /// Uncommitted changes in the folder.
    pub dirty: bool,
    /// Everything on the branch is already in the base: nothing is lost by removing it.
    pub merged: bool,
    /// The repo's main checkout (the project folder itself), listed first.
    #[serde(default)]
    pub is_main: bool,
}

/// The linked worktrees of the repo containing `dir` (not the main checkout itself).
/// Their base for diffs and merges is the main checkout's current branch.
pub fn list(dir: &Path) -> Result<Vec<ExistingWorktree>, String> {
    let Some(top) = repo_root(dir) else {
        return Ok(Vec::new());
    };
    let porcelain = git(&top, &["worktree", "list", "--porcelain"])?;
    // The main checkout is always listed first, even when `dir` is inside a linked worktree.
    let repo = porcelain
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .unwrap_or(top);
    let base = git(&repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .or_else(|_| git(&repo, &["rev-parse", "HEAD"]))?;
    let mut found = parse_worktree_list(&porcelain, &repo, &base);
    for wt in &mut found {
        describe(&repo, wt);
        wt.by_winfer = is_winfer_branch(&repo, &wt.info.branch);
    }
    // The project folder itself comes first: agents can work there directly, without a worktree.
    let mut main = ExistingWorktree {
        info: WorktreeInfo {
            repo: repo.to_string_lossy().into_owned(),
            path: repo.to_string_lossy().into_owned(),
            branch: base.clone(),
            base: base.clone(),
        },
        by_winfer: false,
        prunable: false,
        created_at: None,
        last_commit_at: None,
        ahead: 0,
        dirty: false,
        merged: false,
        is_main: true,
    };
    main.last_commit_at = git(&repo, &["log", "-1", "--format=%ct"]).ok().and_then(|s| s.trim().parse::<u64>().ok()).map(|s| s * 1000);
    main.dirty = git(&repo, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty());
    found.insert(0, main);
    Ok(found)
}

/// Fills in age and state, for deciding whether a worktree can go.
fn describe(repo: &Path, wt: &mut ExistingWorktree) {
    let path = Path::new(&wt.info.path);
    let to_ms = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64);
    wt.created_at = std::fs::metadata(path)
        .ok()
        .and_then(|m| m.created().or_else(|_| m.modified()).ok())
        .and_then(to_ms);
    if wt.prunable {
        return;
    }
    let branch = &wt.info.branch;
    wt.last_commit_at = git(repo, &["log", "-1", "--format=%ct", branch])
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|secs| secs * 1000);
    wt.ahead = git(repo, &["rev-list", "--count", &format!("{}..{branch}", wt.info.base)])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    wt.dirty = git(path, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty());
    wt.merged = wt.ahead == 0 && !wt.dirty;
}

fn parse_worktree_list(porcelain: &str, repo: &Path, base: &str) -> Vec<ExistingWorktree> {
    let same = |a: &Path, b: &Path| {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        canon(a) == canon(b)
    };
    porcelain
        .split("\n\n")
        .filter_map(|block| {
            let mut path = None;
            let mut branch = None;
            let mut detached_head = None;
            let mut prunable = false;
            let mut bare = false;
            for line in block.lines() {
                if let Some(p) = line.strip_prefix("worktree ") {
                    path = Some(PathBuf::from(p));
                } else if let Some(b) = line.strip_prefix("branch ") {
                    branch = Some(b.trim_start_matches("refs/heads/").to_string());
                } else if let Some(h) = line.strip_prefix("HEAD ") {
                    detached_head = Some(h.chars().take(8).collect::<String>());
                } else if line.starts_with("prunable") {
                    prunable = true;
                } else if line == "bare" {
                    bare = true;
                }
            }
            let path = path?;
            if bare || same(&path, repo) {
                return None;
            }
            let branch = branch.or(detached_head)?;
            Some(ExistingWorktree {
                by_winfer: false,
                prunable,
                created_at: None,
                last_commit_at: None,
                ahead: 0,
                dirty: false,
                merged: false,
                is_main: false,
                info: WorktreeInfo {
                    repo: repo.to_string_lossy().into_owned(),
                    path: path.to_string_lossy().into_owned(),
                    branch,
                    base: base.to_string(),
                },
            })
        })
        .collect()
}

/// Commits everything the agent left uncommitted in its worktree (no-op when clean), so the
/// branch can be merged.
pub fn commit_all(info: &WorktreeInfo, message: &str) -> Result<(), String> {
    let path = Path::new(&info.path);
    if git(path, &["status", "--porcelain"])?.is_empty() {
        return Ok(());
    }
    git(path, &["add", "-A"])?;
    git(path, &["commit", "--no-verify", "-m", message]).map(|_| ())
}

pub fn remove(info: &WorktreeInfo, delete_branch: bool) -> Result<(), String> {
    let repo = Path::new(&info.repo);
    git(repo, &["worktree", "remove", "--force", &info.path])?;
    if delete_branch {
        git(repo, &["branch", "-D", &info.branch])?;
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveRequest {
    pub info: WorktreeInfo,
    pub delete_branch: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoveFailure {
    pub path: String,
    pub branch: String,
    pub error: String,
}

/// Removes several worktrees one after another (git locks its admin files, so not in parallel).
/// One failing doesn't stop the rest; the failures come back.
pub fn remove_many(items: &[RemoveRequest]) -> Vec<RemoveFailure> {
    items
        .iter()
        .filter_map(|item| {
            remove(&item.info, item.delete_branch).err().map(|error| RemoveFailure {
                path: item.info.path.clone(),
                branch: item.info.branch.clone(),
                error,
            })
        })
        .collect()
}

fn worktrees_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("worktrees"))
}

/// Runs git work on a blocking thread. Async commands share a few runtime threads with the rest
/// of the app; git calls that take seconds (big repos, Windows process start-up, antivirus)
/// would starve every other command and freeze the UI.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn worktree_create(
    app: AppHandle,
    dir: String,
    provider: String,
) -> Result<Option<WorktreeInfo>, String> {
    let worktrees = worktrees_dir(&app)?;
    blocking(move || create(&worktrees, &resolve_cwd(Some(&dir)), &provider)).await
}

/// `create_named` for the native app.
#[allow(dead_code)] // The native app's.
pub async fn worktree_create_named(app: AppHandle, dir: String, work: Option<String>, workspace: String) -> Result<Option<WorktreeInfo>, String> {
    let worktrees = worktrees_dir(&app)?;
    blocking(move || create_named(&worktrees, &resolve_cwd(Some(&dir)), work.as_deref(), &workspace)).await
}

#[tauri::command]
pub async fn worktree_diff(info: WorktreeInfo) -> Result<WorktreeDiff, String> {
    let result = blocking(move || diff(&info)).await;
    if let Ok(done) = &result {
        crate::diagnostics::log_large_payload("invoke", "worktree_diff", done.diff.len());
    }
    result
}

/// Just the names of the files a worktree changed: for callers that don't need the diff itself.
#[tauri::command]
pub async fn worktree_changed_files(info: WorktreeInfo) -> Result<Vec<String>, String> {
    blocking(move || changed_files(&info)).await
}

#[tauri::command]
pub async fn worktree_merge(info: WorktreeInfo) -> Result<String, String> {
    blocking(move || merge(&info)).await
}

#[tauri::command]
pub async fn worktree_list(dir: String) -> Result<Vec<ExistingWorktree>, String> {
    blocking(move || list(&resolve_cwd(Some(&dir)))).await
}

#[tauri::command]
pub async fn worktree_branches(dir: String) -> Result<Vec<Branch>, String> {
    blocking(move || branches(&resolve_cwd(Some(&dir)))).await
}

#[tauri::command]
pub async fn worktree_from_branch(
    app: AppHandle,
    dir: String,
    branch: String,
    new_branch: Option<String>,
    latest: Option<bool>,
) -> Result<WorktreeInfo, String> {
    let worktrees = worktrees_dir(&app)?;
    let latest = latest.unwrap_or(false);
    blocking(move || create_from_branch(&worktrees, &resolve_cwd(Some(&dir)), &branch, new_branch.as_deref(), latest)).await
}

#[tauri::command]
pub async fn worktree_fetch(dir: String) -> Result<(), String> {
    blocking(move || fetch(&resolve_cwd(Some(&dir)))).await
}

#[tauri::command]
pub async fn worktree_commit(info: WorktreeInfo, message: String) -> Result<(), String> {
    blocking(move || commit_all(&info, &message)).await
}

#[tauri::command]
pub async fn worktree_conflicts(infos: Vec<WorktreeInfo>) -> Result<ConflictReport, String> {
    blocking(move || Ok(conflicts(&infos))).await
}

#[tauri::command]
pub async fn worktree_sync(info: WorktreeInfo) -> Result<SyncOutcome, String> {
    blocking(move || sync_with_base(&info)).await
}

#[tauri::command]
pub async fn worktree_remove(info: WorktreeInfo, delete_branch: bool) -> Result<(), String> {
    blocking(move || remove(&info, delete_branch)).await
}

#[tauri::command]
pub async fn worktree_remove_many(items: Vec<RemoveRequest>) -> Result<Vec<RemoveFailure>, String> {
    blocking(move || Ok(remove_many(&items))).await
}

// ---- stepped worktree setup primitives (native app & winferd) ----

/// Public wrapper so callers in `winfer-core` resolve the same worktrees directory.
#[allow(dead_code)]
pub fn worktrees_dir_for(app: &AppHandle) -> Result<PathBuf, String> {
    worktrees_dir(app)
}

enum GitStepError {
    Cancelled,
    Failed(String),
}

fn run_git_cancellable(dir: &Path, args: &[&str], timeout: Duration, cancel: &AtomicBool) -> Result<GitOutput, GitStepError> {
    if cancel.load(Ordering::Acquire) {
        return Err(GitStepError::Cancelled);
    }
    let mut child = crate::env::no_window(&mut Command::new(crate::env::program("git")))
        .arg("-C")
        .arg(dir)
        .args(args)
        .envs(login_env())
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| GitStepError::Failed(format!("couldn't run git: {e}")))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(5);
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GitStepError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitStepError::Failed(format!(
                    "git {} took longer than {}s and was stopped",
                    args.first().unwrap_or(&""),
                    timeout.as_secs()
                )));
            }
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            Err(e) => return Err(GitStepError::Failed(format!("couldn't run git: {e}"))),
        }
    };
    Ok(GitOutput {
        code: status.code(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn combined_output(out: &GitOutput) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.trim_end().to_string(),
        (true, false) => stderr.trim_end().to_string(),
        (false, false) => format!("{}\n{}", stdout.trim_end(), stderr.trim_end()),
    }
}

fn error_line(out: &GitOutput, fallback: &str) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let trimmed = stderr.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let trimmed = stdout.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    fallback.to_string()
}

#[derive(Debug, Clone)]
pub enum FetchBaseOutcome {
    NotAGitRepo,
    Skipped {
        repo: String,
        base: String,
        start_ref: String,
        output: String,
    },
    Fetched {
        repo: String,
        base: String,
        start_ref: String,
        output: String,
    },
    Failed {
        repo: String,
        base: String,
        error: String,
        output: String,
    },
    Cancelled,
}

/// Step 1 of worktree setup: fetches the base branch's upstream remote if one exists.
/// Skips cleanly when the repo has no remote or when network is locked ("Alles lokal").
/// If the local base is strictly behind its upstream, `start_ref` points at the upstream so
/// the new worktree gets the latest commits without modifying the user's checked-out branch.
#[allow(dead_code)]
pub fn fetch_base_for_worktree(dir: &Path, cancel: &AtomicBool) -> FetchBaseOutcome {
    if cancel.load(Ordering::Acquire) {
        return FetchBaseOutcome::Cancelled;
    }
    let Some(repo) = repo_root(dir) else {
        return FetchBaseOutcome::NotAGitRepo;
    };
    let repo_str = repo.to_string_lossy().into_owned();
    let base = match current_branch(&repo) {
        Ok(b) => b,
        Err(e) => {
            return FetchBaseOutcome::Failed {
                repo: repo_str,
                base: String::new(),
                error: e,
                output: String::new(),
            };
        }
    };
    if crate::net_lock::locked() {
        return FetchBaseOutcome::Skipped {
            repo: repo_str,
            base: base.clone(),
            start_ref: base,
            output: "Network locked (Alles lokal); using local base branch.".into(),
        };
    }
    let local_ref = format!("refs/heads/{base}");
    let upstream_info = git(
        &repo,
        &[
            "for-each-ref",
            "--format=%(upstream:short)%09%(upstream:remotename)%09%(upstream:remoteref)",
            &local_ref,
        ],
    )
    .ok()
    .and_then(|line| {
        let mut parts = line.split('\t');
        let short = parts.next()?.trim();
        let remote = parts.next()?.trim();
        let rref = parts.next().unwrap_or_default().trim();
        if short.is_empty() || remote.is_empty() || remote == "." {
            return None;
        }
        let remote_branch = rref
            .strip_prefix("refs/heads/")
            .or_else(|| short.strip_prefix(&format!("{remote}/")))
            .unwrap_or(&base);
        Some((short.to_string(), remote.to_string(), remote_branch.to_string()))
    })
    .or_else(|| {
        // Fallback: `origin/<base>` exists as a remote-tracking ref even without explicit upstream config.
        let candidate = format!("origin/{base}");
        let has_origin = git(&repo, &["remote"]).ok()?.lines().any(|r| r.trim() == "origin");
        if has_origin && git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{candidate}")]).is_ok() {
            Some((candidate, "origin".to_string(), base.clone()))
        } else {
            None
        }
    });

    let Some((upstream, remote, remote_branch)) = upstream_info else {
        return FetchBaseOutcome::Skipped {
            repo: repo_str,
            base: base.clone(),
            start_ref: base,
            output: "No remote tracking branch configured; using local HEAD.".into(),
        };
    };

    let refspec = format!("+refs/heads/{remote_branch}:refs/remotes/{remote}/{remote_branch}");
    let cmd_header = format!("$ git fetch --no-tags {remote} {remote_branch}");
    match run_git_cancellable(&repo, &["fetch", "--no-tags", &remote, &refspec], FETCH_TIMEOUT, cancel) {
        Err(GitStepError::Cancelled) => FetchBaseOutcome::Cancelled,
        Err(GitStepError::Failed(error)) => FetchBaseOutcome::Failed {
            repo: repo_str,
            base,
            output: format!("{cmd_header}\n{error}"),
            error,
        },
        Ok(out) if out.code != Some(0) => {
            let error = error_line(&out, "git fetch failed");
            let body = combined_output(&out);
            let output = if body.is_empty() { cmd_header } else { format!("{cmd_header}\n{body}") };
            FetchBaseOutcome::Failed { repo: repo_str, base, error, output }
        }
        Ok(out) => {
            let body = combined_output(&out);
            let output = if body.is_empty() {
                format!("{cmd_header}\nUp to date.")
            } else {
                format!("{cmd_header}\n{body}")
            };
            let latest = git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{upstream}^{{commit}}")]).ok();
            let current = git(&repo, &["rev-parse", "--verify", "--quiet", &local_ref]).ok();
            let start_ref = match (current.as_deref(), latest.as_deref()) {
                (Some(cur), Some(lat)) if cur != lat && git(&repo, &["merge-base", "--is-ancestor", cur, lat]).is_ok() => upstream,
                _ => base.clone(),
            };
            FetchBaseOutcome::Fetched { repo: repo_str, base, start_ref, output }
        }
    }
}

#[derive(Debug, Clone)]
pub struct PartialWorktree {
    pub repo: String,
    pub path: String,
    pub branch: String,
    pub base: String,
    pub created_branch: bool,
    pub created_worktree: bool,
}

#[derive(Debug, Clone)]
pub enum CheckoutOutcome {
    NotAGitRepo,
    Created {
        info: WorktreeInfo,
        initial_head: Option<String>,
        output: String,
    },
    Failed {
        error: String,
        output: String,
        partial: Option<PartialWorktree>,
    },
    Cancelled {
        partial: Option<PartialWorktree>,
    },
}

/// A branch name the user typed, made usable: trimmed, inner whitespace turned into `-`.
/// `Ok(None)` when empty (winfer names the branch itself); `Err` says what git won't take
/// (the rules of `git check-ref-format --branch`).
pub fn normalize_branch_name(input: &str) -> Result<Option<String>, String> {
    let name = input.split_whitespace().collect::<Vec<_>>().join("-");
    if name.is_empty() {
        return Ok(None);
    }
    let bad = |why: &str| Err(format!("“{name}” can't be a branch name: {why}."));
    if let Some(c) = name.chars().find(|c| c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')) {
        return bad(&format!("it has “{c}”"));
    }
    if name.starts_with('-') {
        return bad("it starts with “-”");
    }
    if name == "@" || name.contains("@{") {
        return bad("it has “@{” or is “@”");
    }
    if name.contains("..") {
        return bad("it has “..”");
    }
    if name.ends_with('.') {
        return bad("it ends with “.”");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return bad("a “/” starts, ends or doubles it");
    }
    if name.split('/').any(|part| part.starts_with('.') || part.ends_with(".lock")) {
        return bad("a part starts with “.” or ends with “.lock”");
    }
    Ok(Some(name))
}

/// Step 2 of worktree setup: creates a new worktree and branch from `start_ref` (or current HEAD).
#[allow(dead_code)]
pub fn checkout_worktree_named_from(
    worktrees_dir: &Path,
    dir: &Path,
    work: Option<&str>,
    workspace: &str,
    start_ref: Option<&str>,
    cancel: &AtomicBool,
) -> CheckoutOutcome {
    checkout_worktree_branch_from(worktrees_dir, dir, work, workspace, None, start_ref, cancel)
}

/// [`checkout_worktree_named_from`] with the branch named by the user: `branch` (see
/// [`normalize_branch_name`]) is used as is, or with `-2`, `-3`… when it's taken; its worktree
/// folder is the name with `/` as `-`. `None` names it from `work` or `workspace`.
#[allow(dead_code)]
pub fn checkout_worktree_branch_from(
    worktrees_dir: &Path,
    dir: &Path,
    work: Option<&str>,
    workspace: &str,
    branch: Option<&str>,
    start_ref: Option<&str>,
    cancel: &AtomicBool,
) -> CheckoutOutcome {
    let exact = match branch.map(normalize_branch_name).transpose() {
        Ok(b) => b.flatten(),
        Err(error) => return CheckoutOutcome::Failed { error, output: String::new(), partial: None },
    };
    if cancel.load(Ordering::Acquire) {
        return CheckoutOutcome::Cancelled { partial: None };
    }
    let Some(repo) = repo_root(dir) else {
        return CheckoutOutcome::NotAGitRepo;
    };
    let repo_str = repo.to_string_lossy().into_owned();
    let base = match current_branch(&repo) {
        Ok(b) => b,
        Err(e) => {
            return CheckoutOutcome::Failed { error: e, output: String::new(), partial: None };
        }
    };
    let start = start_ref.filter(|s| !s.trim().is_empty()).unwrap_or(&base);
    let named = work.and_then(branch_slug);
    let ws_slug: String = words(workspace).join("-").chars().take(MAX_SLUG).collect();
    let ws_slug = match ws_slug.trim_end_matches('-') {
        "" => "pane".to_string(),
        w => w.to_string(),
    };

    let parent = worktrees_parent(worktrees_dir, &repo);
    if let Err(e) = std::fs::create_dir_all(&parent) {
        return CheckoutOutcome::Failed { error: e.to_string(), output: String::new(), partial: None };
    }

    let _guard = CREATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let (branches, used) = match taken_names(&repo) {
        Ok(v) => v,
        Err(e) => return CheckoutOutcome::Failed { error: e, output: String::new(), partial: None },
    };

    if let Some(name) = &exact {
        // Git keeps `a/b` under `a`: a branch `a` leaves no room for it, whatever the suffix.
        let lower = name.to_lowercase();
        if let Some(clash) = lower.match_indices('/').map(|(i, _)| &lower[..i]).find(|p| branches.contains(*p)) {
            let error = format!("Branch “{clash}” already exists, so “{name}” can't be made. Pick another name.");
            return CheckoutOutcome::Failed { error, output: String::new(), partial: None };
        }
    }

    for n in 1..1000u32 {
        let (branch, leaf) = if let Some(name) = &exact {
            let branch = if n == 1 { name.clone() } else { format!("{name}-{n}") };
            let leaf = branch.replace('/', "-");
            (branch, leaf)
        } else {
            let (kind, leaf) = match &named {
                Some((kind, slug)) if n == 1 => (*kind, slug.clone()),
                Some((kind, slug)) => (*kind, format!("{slug}-{n}")),
                None => ("agent", format!("{ws_slug}-{n}")),
            };
            let separator = if branches.contains(&kind.to_string()) { '-' } else { '/' };
            (format!("{kind}{separator}{leaf}"), leaf)
        };
        let path = parent.join(&leaf);
        if used.contains(&branch.to_lowercase()) || branch_exists(&repo, &branch) || path.exists() {
            continue;
        }
        let path_str = path.to_string_lossy().into_owned();
        let cmd_header = format!("$ git worktree add --no-track -b {branch} {path_str} {start}");
        match run_git_cancellable(
            &repo,
            &["worktree", "add", "--no-track", "-b", &branch, &path_str, start],
            WORKTREE_ADD_TIMEOUT,
            cancel,
        ) {
            Err(GitStepError::Cancelled) => {
                let partial_branch = branch_exists(&repo, &branch);
                let partial_dir = path.exists();
                let partial = (partial_branch || partial_dir).then(|| {
                    if partial_branch {
                        let _ = git(&repo, &["config", &mark_key(&branch), "true"]);
                    }
                    PartialWorktree {
                        repo: repo_str.clone(),
                        path: path_str.clone(),
                        branch: branch.clone(),
                        base: base.clone(),
                        created_branch: partial_branch,
                        created_worktree: partial_dir,
                    }
                });
                return CheckoutOutcome::Cancelled { partial };
            }
            Err(GitStepError::Failed(error)) => {
                let partial_branch = branch_exists(&repo, &branch);
                let partial_dir = path.exists();
                let partial = (partial_branch || partial_dir).then(|| {
                    if partial_branch {
                        let _ = git(&repo, &["config", &mark_key(&branch), "true"]);
                    }
                    PartialWorktree {
                        repo: repo_str.clone(),
                        path: path_str.clone(),
                        branch: branch.clone(),
                        base: base.clone(),
                        created_branch: partial_branch,
                        created_worktree: partial_dir,
                    }
                });
                return CheckoutOutcome::Failed {
                    output: format!("{cmd_header}\n{error}"),
                    error,
                    partial,
                };
            }
            Ok(out) if out.code == Some(0) => {
                if let Err(e) = git(&repo, &["config", &mark_key(&branch), "true"]) {
                    crate::diagnostics::warn("worktree", &format!("couldn't mark {branch} as winfer's: {e}"));
                }
                let initial_head = git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).ok();
                seed_codegraph(&repo, &path);
                let body = combined_output(&out);
                let output = if body.is_empty() { cmd_header } else { format!("{cmd_header}\n{body}") };
                return CheckoutOutcome::Created {
                    info: WorktreeInfo {
                        repo: repo_str,
                        path: path_str,
                        branch,
                        base,
                    },
                    initial_head,
                    output,
                };
            }
            Ok(out) => {
                let err = error_line(&out, "git worktree add failed");
                if err.contains("already exists") {
                    continue;
                }
                let partial_branch = branch_exists(&repo, &branch);
                let partial_dir = path.exists();
                let partial = (partial_branch || partial_dir).then(|| {
                    if partial_branch {
                        let _ = git(&repo, &["config", &mark_key(&branch), "true"]);
                    }
                    PartialWorktree {
                        repo: repo_str.clone(),
                        path: path_str.clone(),
                        branch: branch.clone(),
                        base: base.clone(),
                        created_branch: partial_branch,
                        created_worktree: partial_dir,
                    }
                });
                let body = combined_output(&out);
                let output = if body.is_empty() { cmd_header } else { format!("{cmd_header}\n{body}") };
                return CheckoutOutcome::Failed { error: err, output, partial };
            }
        }
    }
    CheckoutOutcome::Failed {
        error: "couldn't find a free worktree name".into(),
        output: String::new(),
        partial: None,
    }
}

#[derive(Debug, Clone)]
pub enum SubmodulesOutcome {
    None,
    Done { output: String },
    Failed { error: String, output: String },
    Cancelled,
}

/// Step 3 of worktree setup: initializes submodules if `.gitmodules` declares any.
#[allow(dead_code)]
pub fn init_submodules_in(worktree_dir: &Path, cancel: &AtomicBool) -> SubmodulesOutcome {
    if cancel.load(Ordering::Acquire) {
        return SubmodulesOutcome::Cancelled;
    }
    let gitmodules = worktree_dir.join(".gitmodules");
    let has_submodules = std::fs::read_to_string(&gitmodules)
        .ok()
        .is_some_and(|s| s.lines().any(|l| l.trim_start().starts_with("[submodule")));
    if !has_submodules {
        return SubmodulesOutcome::None;
    }
    let cmd_header = "$ git submodule update --init --recursive";
    match run_git_cancellable(worktree_dir, &["submodule", "update", "--init", "--recursive"], WORKTREE_ADD_TIMEOUT, cancel) {
        Err(GitStepError::Cancelled) => SubmodulesOutcome::Cancelled,
        Err(GitStepError::Failed(error)) => SubmodulesOutcome::Failed {
            output: format!("{cmd_header}\n{error}"),
            error,
        },
        Ok(out) if out.code == Some(0) => {
            let body = combined_output(&out);
            let output = if body.is_empty() { cmd_header.to_string() } else { format!("{cmd_header}\n{body}") };
            SubmodulesOutcome::Done { output }
        }
        Ok(out) => {
            let error = error_line(&out, "git submodule update failed");
            let body = combined_output(&out);
            let output = if body.is_empty() { cmd_header.to_string() } else { format!("{cmd_header}\n{body}") };
            SubmodulesOutcome::Failed { error, output }
        }
    }
}

/// Ownership proof for safe setup cleanup: never removes a directory outside `worktrees_dir`
/// and never deletes a branch that already existed or has commits.
#[derive(Debug, Clone)]
pub struct SafeCleanupTarget {
    pub repo: String,
    pub path: String,
    pub branch: String,
    pub base: String,
    pub initial_head: Option<String>,
    pub created_branch: bool,
    pub created_worktree: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub removed_worktree: bool,
    pub removed_branch: bool,
    pub kept_branch_reason: Option<String>,
    pub error: Option<String>,
}

impl CleanupReport {
    #[allow(dead_code)]
    pub fn summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.removed_worktree && self.removed_branch {
            parts.push("Removed half-made worktree and branch.".to_string());
        } else if self.removed_worktree {
            parts.push("Removed half-made worktree.".to_string());
        } else if self.removed_branch {
            parts.push("Removed half-made branch.".to_string());
        }
        if let Some(reason) = &self.kept_branch_reason {
            parts.push(reason.clone());
        }
        if let Some(err) = &self.error {
            parts.push(format!("Cleanup warning: {err}"));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

fn path_is_inside(path: &Path, root: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p).unwrap_or_else(|_| {
            // Canonicalize the nearest existing ancestor when the leaf was already removed or partial.
            let mut cur = p;
            let mut tail = Vec::new();
            while !cur.exists() {
                if let Some(name) = cur.file_name() {
                    tail.push(name.to_os_string());
                }
                let Some(parent) = cur.parent() else { break };
                cur = parent;
            }
            let mut base = std::fs::canonicalize(cur).unwrap_or_else(|_| cur.to_path_buf());
            for seg in tail.into_iter().rev() {
                base.push(seg);
            }
            base
        })
    };
    let np = norm(path);
    let nr = norm(root);
    np != nr && np.starts_with(&nr)
}

/// Safely cleans up ONLY the half-made worktree and branch that this setup created.
/// - Never deletes any directory outside `worktrees_dir` or equal to `repo`.
/// - Never deletes a branch that already existed (`!created_branch`), isn't marked as winfer's,
///   is checked out elsewhere, or has commits added after creation.
#[allow(dead_code)]
pub fn safe_cleanup_created(worktrees_dir: &Path, target: &SafeCleanupTarget) -> CleanupReport {
    let mut report = CleanupReport::default();
    let repo = Path::new(&target.repo);
    let wt_path = Path::new(&target.path);

    if target.created_worktree && !target.path.is_empty() && wt_path != repo && path_is_inside(wt_path, worktrees_dir) {
        if wt_path.exists() {
            match git(repo, &["worktree", "remove", "--force", &target.path]) {
                Ok(_) => report.removed_worktree = true,
                Err(_) => {
                    // Partial/unregistered checkout directory: only remove if strictly inside worktrees_dir.
                    match std::fs::remove_dir_all(wt_path) {
                        Ok(_) => {
                            let _ = git(repo, &["worktree", "prune"]);
                            report.removed_worktree = true;
                        }
                        Err(e) => {
                            report.error = Some(format!("Couldn't remove half-made worktree: {e}"));
                        }
                    }
                }
            }
        } else {
            let _ = git(repo, &["worktree", "prune"]);
        }
    }

    if target.branch.is_empty() {
        return report;
    }

    if !target.created_branch {
        report.kept_branch_reason = Some(format!("Kept branch “{}” because it already existed.", target.branch));
        return report;
    }
    if !branch_exists(repo, &target.branch) {
        return report;
    }
    if !is_winfer_branch(repo, &target.branch) {
        report.kept_branch_reason = Some(format!("Kept branch “{}” because it wasn't created by this setup.", target.branch));
        return report;
    }
    let checked_out = git(
        repo,
        &["for-each-ref", "--format=%(worktreepath)", &format!("refs/heads/{}", target.branch)],
    )
    .ok()
    .is_some_and(|p| !p.trim().is_empty());
    if checked_out {
        report.kept_branch_reason = Some(format!("Kept branch “{}” because it's checked out in a worktree.", target.branch));
        return report;
    }
    let current_head = git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", target.branch)]).ok();
    let has_commits = match (target.initial_head.as_deref(), current_head.as_deref()) {
        (Some(init), Some(cur)) => cur != init,
        _ => {
            if target.base.is_empty() {
                true
            } else {
                git(repo, &["rev-list", "--count", &format!("{}..{}", target.base, target.branch)])
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .is_none_or(|n| n > 0)
            }
        }
    };
    if has_commits {
        report.kept_branch_reason = Some(format!("Kept branch “{}” because it has commits.", target.branch));
        return report;
    }
    match git(repo, &["branch", "-D", &target.branch]) {
        Ok(_) => report.removed_branch = true,
        Err(e) => {
            report.kept_branch_reason = Some(format!("Kept branch “{}” ({e}).", target.branch));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, script: &str) {
        let ok = Command::new("sh")
            .arg("-c")
            .arg(script)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "failed: {script}");
    }

    #[test]
    fn cap_diff_cuts_on_char_boundary_and_flags_it() {
        let (kept, cut) = cap_diff("hello".to_string(), 10);
        assert_eq!((kept.as_str(), cut), ("hello", false));
        // 'é' is two bytes: a 4-byte cap must not split it.
        let (kept, cut) = cap_diff("abécd".to_string(), 4);
        assert_eq!((kept.as_str(), cut), ("abé", true));
        assert!(kept.len() <= 4);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("winfer-test-{name}-{:x}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn repo() -> PathBuf {
        let dir = temp_dir("repo");
        sh(
            &dir,
            "git init -q -b main && git config user.email t@t && git config user.name t \
             && echo one > a.txt && git add . && git commit -qm init",
        );
        dir
    }

    #[test]
    fn changes_are_measured_from_the_upstream_base_too() {
        // A remote with a newer main than the local one; the branch merged it in, then removed
        // a file it had added.
        let origin = repo();
        let dir = temp_dir("clone");
        sh(&dir, &format!("git clone -q '{}' c && cd c && git config user.email t@t && git config user.name t", origin.display()));
        let clone = dir.join("c");
        sh(&clone, "git switch -q -c work && echo mine > mine.txt && echo tmp > tmp.txt && git add . && git commit -qm mine");
        sh(&origin, "echo up > upstream.txt && git add . && git commit -qm upstream");
        sh(&clone, "git fetch -q && git merge -q --no-edit origin/main && git rm -q tmp.txt && git commit -qm 'drop tmp'");
        let info = WorktreeInfo { repo: clone.display().to_string(), path: clone.display().to_string(), branch: "work".into(), base: "main".into() };
        assert_eq!(base_refs(&clone, "main"), vec!["main".to_string(), "origin/main".to_string()]);
        let d = diff(&info).unwrap();
        // Only this branch's own file: not upstream.txt (landed on origin/main), not the removed tmp.txt.
        assert!(d.diff.contains("b/mine.txt"), "{}", d.diff);
        assert!(!d.diff.contains("upstream.txt") && !d.diff.contains("tmp.txt"), "{}", d.diff);
        assert_eq!(changed_files(&info).unwrap(), vec!["mine.txt".to_string()]);
        // Its own two commits; the merge of origin/main counts as one of its own too.
        assert_eq!(d.ahead, 3);
        // A base with no upstream is measured against itself alone.
        assert_eq!(base_refs(&origin, "main"), vec!["main".to_string()]);
    }

    #[test]
    fn new_worktrees_get_a_copy_of_the_codegraph_index() {
        let plain = repo();
        let indexed = repo();
        std::fs::create_dir_all(indexed.join(".codegraph")).unwrap();
        std::fs::write(indexed.join(".codegraph/codegraph.db"), "db").unwrap();
        std::fs::write(indexed.join(".codegraph/daemon.pid"), "1").unwrap();
        let wt = create(&temp_dir("wt"), &indexed, "claude").unwrap().unwrap();
        let index = Path::new(&wt.path).join(".codegraph");
        assert_eq!(std::fs::read_to_string(index.join("codegraph.db")).unwrap(), "db");
        assert!(!index.join("daemon.pid").exists());
        // No index in the repo: none in the worktree.
        let wt = create(&temp_dir("wt"), &plain, "claude").unwrap().unwrap();
        assert!(!Path::new(&wt.path).join(".codegraph").exists());
    }

    #[test]
    fn typed_branch_names_are_tidied_or_refused() {
        assert_eq!(normalize_branch_name("  "), Ok(None));
        assert_eq!(normalize_branch_name(" feature/login fix "), Ok(Some("feature/login-fix".into())));
        for bad in ["-x", "a..b", "a:b", "a~1", "x/", "/x", "a//b", "a/.b", "a.lock", "a.", "@", "a@{b", "a[b", "a\\b"] {
            assert!(normalize_branch_name(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn checkout_uses_the_typed_branch_and_suffixes_it_when_taken() {
        let repo = repo();
        let wts = temp_dir("wt");
        let cancel = AtomicBool::new(false);
        let made = |name: &str| match checkout_worktree_branch_from(&wts, &repo, Some("Fix login"), "app", Some(name), None, &cancel) {
            CheckoutOutcome::Created { info, .. } => info,
            other => panic!("not created: {other:?}"),
        };
        let first = made("feature/my login");
        assert_eq!(first.branch, "feature/my-login");
        assert!(first.path.ends_with("feature-my-login"));
        assert_eq!(made("feature/my-login").branch, "feature/my-login-2");
        // `main` is a branch: `main/x` can't be one.
        match checkout_worktree_branch_from(&wts, &repo, None, "app", Some("main/x"), None, &cancel) {
            CheckoutOutcome::Failed { error, partial: None, .. } => assert!(error.contains("main"), "{error}"),
            other => panic!("should fail: {other:?}"),
        }
        match checkout_worktree_branch_from(&wts, &repo, None, "app", Some("a..b"), None, &cancel) {
            CheckoutOutcome::Failed { partial: None, .. } => {}
            other => panic!("should fail: {other:?}"),
        }
    }

    #[test]
    fn non_repo_returns_none() {
        assert_eq!(
            create(&temp_dir("wt"), &temp_dir("plain"), "claude").unwrap(),
            None
        );
    }

    #[test]
    fn concurrent_creates_get_distinct_worktrees() {
        // A/B tests start both agents at once with the same provider.
        let repo = repo();
        let wts = temp_dir("wt");
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (repo, wts) = (repo.clone(), wts.clone());
                std::thread::spawn(move || create(&wts, &repo, "claude").unwrap().unwrap())
            })
            .collect();
        let mut branches: Vec<_> = handles.into_iter().map(|h| h.join().unwrap().branch).collect();
        branches.sort();
        assert_eq!(
            branches,
            ["winfer/claude-1", "winfer/claude-2", "winfer/claude-3", "winfer/claude-4"]
        );
    }

    #[test]
    fn slugs_say_what_the_work_is() {
        let slug = |goal: &str| branch_slug(goal).map(|(kind, slug)| format!("{kind}/{slug}"));
        let is = |goal: &str, want: &str| assert_eq!(slug(goal).as_deref(), Some(want), "{goal}");
        is("Dismiss 'Removing worktree…' toast as soon as removal finishes", "fix/dismiss-removing-worktree-toast");
        is("Fix the login crash", "fix/login-crash");
        is("Add a dark mode toggle\nDetails follow.", "feat/add-dark-mode-toggle");
        is("Update the README for Windows", "docs/update-readme-windows");
        is("Refactor session storage", "refactor/session-storage");
        is("Bump gpui", "chore/bump-gpui");
        is("Über die Größe", "task/ueber-die-groesse");
        is("Investigate memory usage of terminals and browser tabs in long sessions", "task/investigate-memory-usage-terminals");
        is(&"x".repeat(60), &format!("task/{}", "x".repeat(40)));
        assert_eq!(slug("  \n "), None);
        assert_eq!(slug("日本語 …"), None);
    }

    #[test]
    fn named_worktrees_skip_taken_branches_and_folders() {
        let repo = repo();
        let wts = temp_dir("wt");
        let make = |work: Option<&str>| create_named(&wts, &repo, work, "My App").unwrap().unwrap();
        let leaf = |w: &WorktreeInfo| Path::new(&w.path).file_name().unwrap().to_string_lossy().into_owned();
        // Taken locally, and only on a remote.
        git(&repo, &["branch", "fix/login-crash"]).unwrap();
        git(&repo, &["update-ref", "refs/remotes/origin/fix/login-crash-2", "HEAD"]).unwrap();
        let a = make(Some("Fix login crash"));
        assert_eq!((a.branch.as_str(), leaf(&a).as_str()), ("fix/login-crash-3", "login-crash-3"));
        let b = make(Some("Fix login crash"));
        assert_eq!(b.branch, "fix/login-crash-4");

        let c = make(None);
        assert_eq!((c.branch.as_str(), leaf(&c).as_str()), ("agent/my-app-1", "my-app-1"));
        assert_eq!(make(Some("…")).branch, "agent/my-app-2");

        // A branch named like the type.
        git(&repo, &["branch", "feat"]).unwrap();
        assert_eq!(make(Some("Add search")).branch, "feat-add-search");

        // Marked as winfer's, unlike the user's own; the mark goes with the branch.
        assert!(is_winfer_branch(&repo, &a.branch));
        assert!(!is_winfer_branch(&repo, "fix/login-crash"));
        assert!(list(&repo).unwrap().iter().filter(|w| !w.is_main).all(|w| w.by_winfer));
        remove(&a, true).unwrap();
        assert!(!is_winfer_branch(&repo, &a.branch));
    }

    #[test]
    fn create_diff_merge_remove() {
        let repo = repo();
        let wts = temp_dir("wt");

        let a = create(&wts, &repo, "claude").unwrap().unwrap();
        let b = create(&wts, &repo, "claude").unwrap().unwrap();
        assert_eq!(
            (a.branch.as_str(), b.branch.as_str()),
            ("winfer/claude-1", "winfer/claude-2")
        );
        assert_eq!(a.base, "main");

        // Uncommitted + untracked changes show up and block merging.
        let path = PathBuf::from(&a.path);
        sh(&path, "echo two >> a.txt && echo new > b.txt");
        let d = diff(&a).unwrap();
        assert!(d.diff.contains("+two"), "{}", d.diff);
        assert_eq!(d.untracked, vec!["b.txt"]);
        assert!(d.dirty);
        assert!(merge(&a).unwrap_err().contains("uncommitted"));

        // Once committed, it merges into main.
        sh(
            &path,
            "git add . && git -c user.email=t@t -c user.name=t commit -qm work",
        );
        assert_eq!(diff(&a).unwrap().ahead, 1);
        merge(&a).unwrap();
        sh(&repo, "grep -q two a.txt && test -f b.txt");

        remove(&a, true).unwrap();
        assert!(!path.exists());
        assert!(!branch_exists(&repo, "winfer/claude-1"));
        remove(&b, true).unwrap();
    }

    #[test]
    fn removes_many_and_reports_the_ones_that_fail() {
        let repo = repo();
        let wts = temp_dir("wt");
        let a = create(&wts, &repo, "claude").unwrap().unwrap();
        let b = create(&wts, &repo, "claude").unwrap().unwrap();
        let gone = WorktreeInfo { path: wts.join("nope").to_string_lossy().into_owned(), branch: "winfer/nope".into(), ..a.clone() };
        let failed = remove_many(&[
            RemoveRequest { info: a.clone(), delete_branch: true },
            RemoveRequest { info: gone.clone(), delete_branch: true },
            RemoveRequest { info: b.clone(), delete_branch: false },
        ]);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].path, gone.path);
        assert!(!Path::new(&a.path).exists() && !Path::new(&b.path).exists());
        assert!(!branch_exists(&repo, &a.branch));
        // Only the branches asked for go.
        assert!(branch_exists(&repo, &b.branch));
    }

    #[test]
    fn lists_the_main_checkout_first_then_worktrees() {
        let repo = repo();
        let wts = temp_dir("wt");
        let ours = create(&wts, &repo, "codex").unwrap().unwrap();
        // One made by hand, outside winfer.
        let manual = wts.join("hotfix");
        git(&repo, &["worktree", "add", "-b", "hotfix", &manual.to_string_lossy()]).unwrap();

        let mut found = list(&repo).unwrap();
        // The project folder itself comes first, on its own branch.
        let main = found.remove(0);
        assert!(main.is_main && main.info.branch == "main", "{main:?}");
        assert_eq!(std::fs::canonicalize(&main.info.path).unwrap(), std::fs::canonicalize(&repo).unwrap());
        assert!(found.iter().all(|w| !w.is_main));
        found.sort_by(|a, b| a.info.branch.cmp(&b.info.branch));
        let branches: Vec<_> = found.iter().map(|w| (w.info.branch.as_str(), w.by_winfer)).collect();
        assert_eq!(branches, vec![("hotfix", false), ("winfer/codex-1", true)]);
        assert!(found.iter().all(|w| w.info.base == "main" && !w.prunable));
        // Fresh worktrees have nothing new yet, so they count as merged (safe to remove)…
        assert!(found.iter().all(|w| w.merged && w.ahead == 0 && w.last_commit_at.is_some() && w.created_at.is_some()));
        // …until they get work: uncommitted first, then a commit the base doesn't have.
        sh(Path::new(&ours.path), "echo more >> a.txt");
        let state = |l: Vec<ExistingWorktree>| l.into_iter().find(|w| w.info.branch == ours.branch && !w.is_main).map(|w| (w.dirty, w.ahead, w.merged)).unwrap();
        assert_eq!(state(list(&repo).unwrap()), (true, 0, false));
        sh(Path::new(&ours.path), "git -c user.email=t@t -c user.name=t commit -qam work");
        assert_eq!(state(list(&repo).unwrap()), (false, 1, false));
        // Works from inside a worktree too, and hands back what create() made.
        let from_inside = list(Path::new(&ours.path)).unwrap();
        assert!(from_inside.iter().any(|w| w.info.branch == ours.branch));

        remove(&ours, true).unwrap();
        assert!(list(&repo).unwrap().iter().all(|w| w.info.branch != ours.branch));
    }

    #[test]
    fn worktrees_from_local_new_and_remote_branches() {
        let origin = repo();
        sh(&origin, "git branch feature/login && git branch release");
        // A clone, so the origin's branches show up as remote ones.
        let clone = temp_dir("clone");
        // Quoted with forward slashes: sh would eat a Windows path's backslashes.
        let origin_path = origin.display().to_string().replace('\\', "/");
        sh(&clone, &format!("git clone -q '{origin_path}' . && git config user.email t@t && git config user.name t"));
        sh(&clone, "git branch local-only");
        let wts = temp_dir("wt");

        let names: Vec<_> = branches(&clone).unwrap().into_iter().map(|b| (b.name, b.remote)).collect();
        assert!(names.contains(&("main".into(), false)) && names.contains(&("local-only".into(), false)));
        assert!(names.contains(&("origin/feature/login".into(), true)));
        // origin/main has a local twin, so it isn't offered twice.
        assert!(!names.iter().any(|(n, _)| n == "origin/main"));

        // Remote branch: a local tracking branch with the short name.
        let login = create_from_branch(&wts, &clone, "origin/feature/login", None, false).unwrap();
        assert_eq!((login.branch.as_str(), login.base.as_str()), ("feature/login", "main"));
        assert!(git(Path::new(&login.path), &["rev-parse", "--abbrev-ref", "@{u}"]).unwrap().contains("origin/feature/login"));

        // Existing local branch, and a new branch started from one.
        let local = create_from_branch(&wts, &clone, "local-only", None, false).unwrap();
        assert_eq!(local.branch, "local-only");
        let fresh = create_from_branch(&wts, &clone, "main", Some("spike/idea"), false).unwrap();
        assert_eq!(fresh.branch, "spike/idea");
        assert!(fresh.path.ends_with("spike-idea"));

        // The checked-out branch (main) can't get a second worktree; a clear error instead.
        assert!(create_from_branch(&wts, &clone, "main", None, false).unwrap_err().contains("already checked out"));
        assert!(create_from_branch(&wts, &clone, "main", Some("bad name"), false).unwrap_err().contains("valid branch name"));
        assert!(create_from_branch(&wts, &clone, "main", Some("local-only"), false).unwrap_err().contains("already exists"));

        // Branches now show where they're checked out; works from inside a worktree too.
        let from_inside = branches(Path::new(&local.path)).unwrap();
        let local_only = from_inside.iter().find(|b| b.name == "local-only").unwrap();
        assert!(local_only.checked_out_at.as_deref().is_some_and(|p| p.ends_with("local-only")));
    }

    #[test]
    fn worktrees_from_the_latest_remote_branch() {
        let origin = repo();
        sh(&origin, "git branch release && git branch feature/login && git branch wip");
        let clone = temp_dir("clone");
        let origin_path = origin.display().to_string().replace('\\', "/");
        sh(&clone, &format!("git clone -q '{origin_path}' . && git config user.email t@t && git config user.name t"));
        sh(&clone, "git branch release origin/release && git branch wip origin/wip && git branch local-only");
        // The remote moves on after the clone; wip also gets a local commit, so it diverges.
        sh(&origin, "for b in release feature/login wip; do git checkout -q $b && echo $b >> a.txt && git commit -qam $b; done && git checkout -q main");
        sh(&clone, "git checkout -q wip && echo mine >> a.txt && git commit -qam mine && git checkout -q main");
        let wts = temp_dir("wt");
        let head = |p: &str| git(Path::new(p), &["rev-parse", "HEAD"]).unwrap();
        let tip = |b: &str| git(&origin, &["rev-parse", b]).unwrap();

        let ups: Vec<_> = branches(&clone).unwrap().into_iter().map(|b| (b.name, b.upstream)).collect();
        assert!(ups.contains(&("release".into(), Some("origin/release".into()))));
        assert!(ups.contains(&("local-only".into(), None)));

        // As it is locally: the old commit. Latest: the remote's, fetched first.
        let stale = create_from_branch(&wts, &clone, "release", Some("r-old"), false).unwrap();
        assert_ne!(head(&stale.path), tip("release"));
        let fresh = create_from_branch(&wts, &clone, "release", Some("r-new"), true).unwrap();
        assert_eq!(head(&fresh.path), tip("release"));
        // A new branch doesn't track the remote one it started from.
        assert!(git(Path::new(&fresh.path), &["rev-parse", "--abbrev-ref", "@{u}"]).is_err());
        // Working on the branch itself fast-forwards it.
        let release = create_from_branch(&wts, &clone, "release", None, true).unwrap();
        assert_eq!(head(&release.path), tip("release"));
        // Remote branches too.
        let login = create_from_branch(&wts, &clone, "origin/feature/login", None, true).unwrap();
        assert_eq!(head(&login.path), tip("feature/login"));

        assert!(create_from_branch(&wts, &clone, "local-only", None, true).unwrap_err().contains("no remote branch"));
        assert!(create_from_branch(&wts, &clone, "wip", None, true).unwrap_err().contains("diverged"));
        // The checked-out branch isn't moved under its files.
        sh(&origin, "echo more >> a.txt && git commit -qam more");
        let main_before = git(&clone, &["rev-parse", "main"]).unwrap();
        assert!(create_from_branch(&wts, &clone, "main", None, true).unwrap_err().contains("already checked out"));
        assert_eq!(git(&clone, &["rev-parse", "main"]).unwrap(), main_before);
        // …but a new branch can still start from the remote's latest.
        let spike = create_from_branch(&wts, &clone, "main", Some("spike"), true).unwrap();
        assert_eq!(head(&spike.path), tip("main"));
    }

    #[test]
    fn previews_conflicts_with_the_base_and_between_worktrees() {
        let repo = repo();
        sh(&repo, "printf 'a\\nb\\nc\\n' > lines.txt && git add . && git commit -qm lines");
        let wts = temp_dir("wt");
        let commit = "git -c user.email=t@t -c user.name=t commit -qam";
        let a = create(&wts, &repo, "claude").unwrap().unwrap();
        let b = create(&wts, &repo, "codex").unwrap().unwrap();
        let c = create(&wts, &repo, "opencode").unwrap().unwrap();
        // a and b edit the same line; c edits another file, uncommitted.
        sh(Path::new(&a.path), &format!("sed -i.bak 's/^b$/from-a/' lines.txt && rm lines.txt.bak && {commit} a"));
        sh(Path::new(&b.path), &format!("sed -i.bak 's/^b$/from-b/' lines.txt && rm lines.txt.bak && {commit} b"));
        sh(Path::new(&c.path), "echo c >> a.txt");

        let r = conflicts(&[a.clone(), b.clone(), c.clone()]);
        assert_eq!(r.items.len(), 3);
        assert!(r.items.iter().all(|i| i.behind == 0 && i.base_conflicts.is_empty()), "{r:?}");
        assert_eq!(r.items[2].files, vec!["a.txt"]);
        assert_eq!(r.pairs, vec![ConflictPair { a: a.path.clone(), b: b.path.clone(), overlap: vec!["lines.txt".into()], conflicts: vec!["lines.txt".into()] }]);

        // Once a is merged, b conflicts with the base and can't be synced; c syncs cleanly.
        merge(&a).unwrap();
        let r = conflicts(&[b.clone(), c.clone()]);
        assert_eq!((r.items[0].behind, r.items[0].base_conflicts.clone()), (2, vec!["lines.txt".to_string()]));
        assert_eq!(sync_with_base(&b).unwrap(), SyncOutcome::Conflicts { files: vec!["lines.txt".into()] });
        sh(Path::new(&b.path), "test -z \"$(git status --porcelain)\" && grep -q from-b lines.txt");
        assert!(sync_with_base(&c).unwrap_err().contains("uncommitted"));
        sh(Path::new(&c.path), &format!("{commit} c"));
        assert_eq!(sync_with_base(&c).unwrap(), SyncOutcome::Synced { commits: 2 });
        assert_eq!(sync_with_base(&c).unwrap(), SyncOutcome::UpToDate);
        sh(Path::new(&c.path), "grep -q from-a lines.txt");
        merge(&c).unwrap();
    }

    #[test]
    fn merge_refuses_a_worktree_that_switched_branches() {
        let repo = repo();
        let info = create(&temp_dir("trees"), &repo, "claude").unwrap().unwrap();
        sh(Path::new(&info.path), "git switch -qc other && echo x > x.txt && git add . && git commit -qm x");
        assert!(merge(&info).unwrap_err().contains("other"));
    }

    #[test]
    fn merge_conflict_is_aborted() {
        let repo = repo();
        let a = create(&temp_dir("wt"), &repo, "codex").unwrap().unwrap();
        sh(
            Path::new(&a.path),
            "echo theirs > a.txt && git -c user.email=t@t -c user.name=t commit -qam theirs",
        );
        sh(&repo, "echo ours > a.txt && git commit -qam ours");

        assert!(merge(&a).unwrap_err().contains("aborted"));
        // Main checkout is left clean, not mid-merge.
        sh(
            &repo,
            "test -z \"$(git status --porcelain)\" && grep -q ours a.txt",
        );
    }
}
