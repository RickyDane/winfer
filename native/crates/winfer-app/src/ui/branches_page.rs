//! The Git page: every local project's branches, worktrees, pull requests and pipeline runs on one
//! page, to look over and clean up. Each project leads with where it comes from (its remote,
//! default branch and how its pipelines stand, the branch its folder is on), then its Local
//! branches (and the worktrees they're checked out in), its Remote branches, its Pull requests, or
//! its Pipelines (GitHub Actions and Azure Pipelines, asked again while one runs). Deleting asks first and says what would be lost; a
//! branch on a remote goes for everyone who uses it, so that asks on its own. Shown as a list or
//! a grid of cards (the default); in the list, projects start folded and open on their header.
//! Each project reads on its own, with a spinner while it does.

use super::*;
use super::commands::{ToastKind, ViewTarget};
use super::pipelines::{Action, Provider, Run, Runs, Status};
use super::pull_requests::{Pr, PrState};
use super::settings_kit::{badge, checkbox, count_pill, seg_item, seg_track, utab, utab_bar};
use super::sidebar::monogram_tile;
use crate::model::{Pane, Workspace};
use crate::theme::{H_BTN_SM, ICON_SM, ICON_XS, R_LG, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, T_LG, T_MD, T_SM, T_XS, alpha};
use crate::ui::code_view::{spinner, tip};
use crate::ui::kit::{self, Look, Size};
use super::menu::MenuItem;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;
use winfer_backend::worktree;

/// A project as the page shows it: its repository (or why not) and pull requests, and what's
/// being read for it right now.
struct Section {
    project: Project,
    repo: Option<RepoView>,
    error: Option<String>,
    reading: bool,
    fetching: bool,
    prs_reading: bool,
    prs: Option<Result<Vec<Pr>, String>>,
    ci_reading: bool,
    ci: Option<Result<Runs, String>>,
}
/// The page's column: header, tabs and list line up in it. Wider as a grid.
const PAGE_W: f32 = 960.0;
const GRID_PAGE_W: f32 = 1320.0;
/// The narrowest a grid card gets: the column count follows from it.
const CARD_W: f32 = 290.0;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Deleting on a remote goes over the network.
const PUSH_TIMEOUT: Duration = Duration::from_secs(60);
/// A project's listing is read again when the page shows it after this long.
const REREAD: Duration = Duration::from_secs(90);
const PR_REFRESH: Duration = Duration::from_secs(120);
/// Closed and merged pull requests shown under the open ones.
const RECENT_PRS: usize = 8;
const CI_REFRESH: Duration = Duration::from_secs(120);
/// While a pipeline runs, its project's are asked again this often: `gh` is quick, `az` starts Python.
const CI_LIVE_REFRESH: Duration = Duration::from_secs(20);
const CI_LIVE_REFRESH_AZURE: Duration = Duration::from_secs(60);
/// After a run was cancelled or started from here it's asked this often, for this long: neither
/// provider shows it at once.
const CI_WATCH_REFRESH: Duration = Duration::from_secs(5);
const CI_WATCH: Duration = Duration::from_secs(30);
/// Finished pipeline runs shown (a search looks through all that were read).
const RECENT_RUNS: usize = 20;
const ROW_H: f32 = 46.0;

// ---- What a project's repository holds ----

/// Where a branch is checked out.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Tree {
    pub path: String,
    /// The project folder itself (the repository's own checkout), not a linked worktree.
    pub is_main: bool,
    /// Uncommitted changes in it.
    pub dirty: bool,
    /// Its folder is gone (git still lists it).
    pub missing: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct LocalBranch {
    pub name: String,
    pub last_commit_at: Option<u64>,
    pub subject: String,
    pub upstream: Option<String>,
    /// How it stands against its upstream: "ahead 1, behind 2", "gone", or empty (even).
    pub track: String,
    /// Everything on it is on the default branch already.
    pub merged: bool,
    pub by_winfer: bool,
    pub tree: Option<Tree>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct RemoteBranch {
    /// "origin/feature/x".
    pub name: String,
    pub remote: String,
    /// "feature/x".
    pub short: String,
    pub last_commit_at: Option<u64>,
    pub subject: String,
    pub merged: bool,
    /// What the remote's HEAD points at: never deleted from here.
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct RepoView {
    /// The repository's own checkout (the project folder, or the one it's a worktree of).
    pub main: String,
    /// The branch the project folder is on (a short commit when detached).
    pub head: String,
    /// The default branch ("main"): origin's HEAD, else the project folder's branch.
    pub default_branch: String,
    /// Remotes and where they point (fetch URLs), origin first.
    pub remotes: Vec<(String, String)>,
    /// The project folder's branch first, then the newest.
    pub local: Vec<LocalBranch>,
    pub remote: Vec<RemoteBranch>,
    /// Worktrees on no branch (a detached HEAD, shown as its commit): only their folder can go.
    pub detached: Vec<(String, Tree)>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    worktree::git_with_timeout(dir, args, GIT_TIMEOUT)
}

/// `git remote -v`: each remote once, with its fetch URL; origin first.
pub(super) fn parse_remotes(out: &str) -> Vec<(String, String)> {
    let mut remotes: Vec<(String, String)> = Vec::new();
    for line in out.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(url)) = (parts.next(), parts.next()) else { continue };
        if !remotes.iter().any(|(n, _)| n == name) {
            remotes.push((name.to_string(), url.to_string()));
        }
    }
    remotes.sort_by_key(|(n, _)| n != "origin");
    remotes
}

/// The remote a remote-tracking branch ("origin/x") is of: the longest remote name it starts with.
fn split_remote<'a>(name: &'a str, remotes: &[(String, String)]) -> Option<(String, &'a str)> {
    remotes
        .iter()
        .filter_map(|(r, _)| name.strip_prefix(r.as_str()).and_then(|rest| rest.strip_prefix('/')).map(|short| (r.clone(), short)))
        .max_by_key(|(r, _)| r.len())
        .or_else(|| name.split_once('/').map(|(r, short)| (r.to_string(), short)))
}

/// `for-each-ref` lines (refname, commit date, worktree path, upstream, upstream track, subject)
/// into local and remote branches. `merged`: the refs already on the default branch; `winfer`:
/// the branches winfer made; `default_remote`: what the remote's HEAD points at ("origin/main").
pub(super) fn parse_refs(
    refs: &str,
    main: &str,
    remotes: &[(String, String)],
    merged: &HashSet<String>,
    winfer: &HashSet<String>,
    default_remote: Option<&str>,
) -> (Vec<LocalBranch>, Vec<RemoteBranch>) {
    let (mut local, mut remote) = (Vec::new(), Vec::new());
    for line in refs.lines() {
        let mut f = line.splitn(6, '\t');
        let (Some(refname), Some(date)) = (f.next(), f.next()) else { continue };
        let (path, upstream, track, subject) = (f.next().unwrap_or_default(), f.next().unwrap_or_default(), f.next().unwrap_or_default(), f.next().unwrap_or_default());
        let last_commit_at = date.trim().parse::<u64>().ok().map(|s| s * 1000);
        let is_merged = merged.contains(refname);
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            let tree = (!path.is_empty()).then(|| Tree { path: path.to_string(), is_main: same_folder(path, main), ..Default::default() });
            local.push(LocalBranch {
                name: name.to_string(),
                last_commit_at,
                subject: subject.to_string(),
                upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
                track: track.to_string(),
                merged: is_merged,
                by_winfer: winfer.contains(name),
                tree,
            });
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            if name.ends_with("/HEAD") {
                continue;
            }
            let Some((remote_name, short)) = split_remote(name, remotes) else { continue };
            remote.push(RemoteBranch {
                name: name.to_string(),
                remote: remote_name,
                short: short.to_string(),
                last_commit_at,
                subject: subject.to_string(),
                merged: is_merged,
                is_default: default_remote == Some(name),
            });
        }
    }
    // The project folder's branch leads.
    local.sort_by_key(|b| !b.tree.as_ref().is_some_and(|t| t.is_main));
    (local, remote)
}

/// The branches winfer made (`git config --get-regexp` of their mark).
fn parse_winfer_marks(out: &str) -> HashSet<String> {
    out.lines()
        .filter_map(|l| l.split_whitespace().next()?.strip_prefix("branch.")?.strip_suffix(".winfermade").map(str::to_string))
        .collect()
}

/// Reads a project's repository: its branches (local and remote), worktrees and remotes.
pub(super) fn read_repo(dir: &Path) -> Result<RepoView, String> {
    let trees = worktree::list(dir)?;
    let main_tree = trees.iter().find(|t| t.is_main).ok_or("Not a git repository")?;
    let (main, head) = (main_tree.info.path.clone(), main_tree.info.branch.clone());
    let at = Path::new(&main);
    let remotes = parse_remotes(&git(at, &["remote", "-v"]).unwrap_or_default());
    let default_remote = remotes.first().and_then(|(r, _)| git(at, &["symbolic-ref", "--quiet", "--short", &format!("refs/remotes/{r}/HEAD")]).ok());
    let default_branch = default_remote.as_deref().and_then(|r| split_remote(r, &remotes)).map_or_else(|| head.clone(), |(_, b)| b.to_string());
    let refs = git(at, &["for-each-ref", "--sort=-committerdate", "--format=%(refname)%09%(committerdate:unix)%09%(worktreepath)%09%(upstream:short)%09%(upstream:track,nobracket)%09%(contents:subject)", "refs/heads", "refs/remotes"])?;
    // Merged: into the default branch as it is here, else as the remote has it, else the folder's HEAD.
    let has_local_default = git(at, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{default_branch}")]).is_ok();
    let into = if has_local_default { default_branch.clone() } else { default_remote.clone().unwrap_or_else(|| "HEAD".into()) };
    let merged: HashSet<String> = git(at, &["for-each-ref", &format!("--merged={into}"), "--format=%(refname)", "refs/heads", "refs/remotes"]).map(|s| s.lines().map(str::to_string).collect()).unwrap_or_default();
    let winfer = parse_winfer_marks(&git(at, &["config", "--get-regexp", r"^branch\..*\.winfermade$"]).unwrap_or_default());
    let (mut local, remote) = parse_refs(&refs, &main, &remotes, &merged, &winfer, default_remote.as_deref());
    // What the worktree listing knows: changes in them, folders gone.
    for b in &mut local {
        let Some(tree) = b.tree.as_mut() else { continue };
        if tree.is_main {
            tree.dirty = git(at, &["status", "--porcelain", "--untracked-files=no"]).is_ok_and(|s| !s.is_empty());
        } else if let Some(t) = trees.iter().find(|t| same_folder(&t.info.path, &tree.path)) {
            tree.dirty = t.dirty;
            tree.missing = t.prunable;
        }
    }
    let detached = trees
        .iter()
        .filter(|t| !t.is_main && !local.iter().any(|b| b.name == t.info.branch))
        .map(|t| (t.info.branch.clone(), Tree { path: t.info.path.clone(), is_main: false, dirty: t.dirty, missing: t.prunable }))
        .collect();
    Ok(RepoView { main, head, default_branch, remotes, local, remote, detached })
}

/// How a remote's URL reads ("github.com/owner/repo"), and its web page when it's on a known host.
pub(super) fn remote_web(url: &str) -> (String, Option<String>) {
    if let Some((shown, web)) = super::pull_requests::azure_web(url) {
        return (shown, Some(web));
    }
    let trimmed = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let shown = if let Some(rest) = trimmed.strip_prefix("git@") {
        rest.replacen(':', "/", 1)
    } else if let Some((_, rest)) = trimmed.split_once("://") {
        // Credentials in the URL ("https://user:token@host/…") are never shown.
        rest.rsplit_once('@').map_or(rest, |(_, host)| host).to_string()
    } else {
        trimmed.to_string()
    };
    let web = ["github.com/", "gitlab.com/", "bitbucket.org/", "codeberg.org/"].iter().any(|h| shown.starts_with(h)).then(|| format!("https://{shown}"));
    (shown, web)
}

// ---- Deleting ----

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Target {
    /// A local branch, with the worktree it's checked out in (removed with it).
    Branch { repo: String, name: String, tree: Option<String> },
    /// Only a worktree's folder; its branch (if any) stays.
    Worktree { repo: String, path: String, label: String },
    /// A branch on a remote, deleted there.
    Remote { repo: String, remote: String, branch: String },
}

impl Target {
    fn repo(&self) -> &str {
        match self {
            Target::Branch { repo, .. } | Target::Worktree { repo, .. } | Target::Remote { repo, .. } => repo,
        }
    }

    fn label(&self) -> String {
        match self {
            Target::Branch { name, tree: Some(_), .. } => format!("{name} (and its worktree)"),
            Target::Branch { name, .. } => name.clone(),
            Target::Worktree { label, .. } => format!("the worktree of {label}"),
            Target::Remote { remote, branch, .. } => format!("{remote}/{branch}"),
        }
    }
}

/// A row picked to delete, and what deleting it would lose.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pick {
    pub target: Target,
    /// Commits not on the default branch would be gone.
    pub unmerged: bool,
    /// Uncommitted changes in its worktree would be gone.
    pub dirty: bool,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The confirmation for deleting `picks`: its title, what it says, and its button.
pub(super) fn delete_prompt(picks: &[Pick]) -> (String, String, &'static str) {
    let remote = picks.iter().all(|p| matches!(p.target, Target::Remote { .. }));
    let mut lines: Vec<String> = picks.iter().take(12).map(|p| format!("• {}", p.target.label())).collect();
    if picks.len() > 12 {
        lines.push(format!("• …and {} more", picks.len() - 12));
    }
    lines.push(String::new());
    if remote {
        let title = match picks {
            [one] => format!("Delete {} on {}?", one.target.label(), match &one.target { Target::Remote { remote, .. } => remote.as_str(), _ => "the remote" }),
            _ => format!("Delete {} on their remotes?", plural(picks.len(), "branch", "branches")),
        };
        let unmerged = picks.iter().filter(|p| p.unmerged).count();
        lines.push("They're deleted for everyone who uses the remote, and open pull requests from them are closed. winfer can't bring them back.".into());
        if unmerged > 0 {
            lines.push(format!("{} not merged into the default branch.", plural(unmerged, "has commits", "have commits")));
        }
        return (title, lines.join("\n"), "Delete on remote");
    }
    let only_trees = picks.iter().all(|p| matches!(p.target, Target::Worktree { .. }));
    let title = match picks {
        [Pick { target: Target::Branch { name, tree: Some(_), .. }, .. }] => format!("Delete branch {name} and its worktree?"),
        [Pick { target: Target::Branch { name, .. }, .. }] => format!("Delete branch {name}?"),
        [Pick { target: Target::Worktree { label, .. }, .. }] => format!("Remove the worktree of {label}?"),
        _ if only_trees => format!("Remove {}?", plural(picks.len(), "worktree", "worktrees")),
        _ => format!("Delete {}?", plural(picks.len(), "branch", "branches")),
    };
    let unmerged = picks.iter().filter(|p| p.unmerged && matches!(p.target, Target::Branch { .. })).count();
    let dirty = picks.iter().filter(|p| p.dirty).count();
    let mut lost = Vec::new();
    if unmerged > 0 {
        lost.push(format!("{} with commits not merged", plural(unmerged, "branch", "branches")));
    }
    if dirty > 0 {
        lost.push(format!("{} with uncommitted changes", plural(dirty, "worktree", "worktrees")));
    }
    lines.push(if lost.is_empty() {
        if only_trees { "Their branches stay.".to_string() } else { "Everything on them is merged already.".to_string() }
    } else {
        format!("Lost for good: {}.", lost.join(" and "))
    });
    (title, lines.join("\n"), if only_trees { "Remove" } else { "Delete" })
}

/// Removes a worktree's folder (or, when it's gone already, git's record of it).
fn remove_tree(repo: &Path, path: &str) -> Result<(), String> {
    if Path::new(path).exists() {
        git(repo, &["worktree", "remove", "--force", path]).map(|_| ())
    } else {
        git(repo, &["worktree", "prune"]).map(|_| ())
    }
}

fn delete_target(t: &Target) -> Result<(), String> {
    let repo = Path::new(t.repo());
    match t {
        Target::Branch { name, tree, .. } => {
            if let Some(path) = tree {
                remove_tree(repo, path)?;
            }
            git(repo, &["branch", "-D", name]).map(|_| ())
        }
        Target::Worktree { path, .. } => remove_tree(repo, path),
        // `--` ends the options: no branch name can pass for one.
        Target::Remote { remote, branch, .. } => worktree::git_with_timeout(repo, &["push", "--quiet", remote, "--delete", "--", branch], PUSH_TIMEOUT).map(|_| ()),
    }
}

// ---- The page's state ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Local,
    Remote,
    Prs,
    Ci,
}

/// A project's listing on the page.
#[derive(Default)]
struct Slot {
    dir: String,
    reading: bool,
    fetching: bool,
    read_at: Option<Instant>,
    repo: Option<Result<RepoView, String>>,
    prs_reading: bool,
    prs_at: Option<Instant>,
    prs: Option<Result<Vec<Pr>, String>>,
    ci_reading: bool,
    ci_at: Option<Instant>,
    /// When a run was last changed from here.
    ci_changed: Option<Instant>,
    /// The last asking failed (`ci` keeps the last good answer).
    ci_failed: bool,
    ci: Option<Result<Runs, String>>,
}

impl Slot {
    /// Whether to ask for its pipeline runs by itself: one is running (or was just changed), and
    /// the last answer is old.
    fn ci_live_due(&self) -> bool {
        let Some(Ok(ci)) = &self.ci else { return false };
        let changed = self.ci_changed.is_some_and(|t| t.elapsed() < CI_WATCH);
        let every = if changed {
            CI_WATCH_REFRESH
        } else if self.ci_failed {
            CI_REFRESH
        } else if ci.runs.iter().any(|r| r.provider != Provider::GitHub) {
            CI_LIVE_REFRESH_AZURE
        } else {
            CI_LIVE_REFRESH
        };
        (changed || ci.live()) && !self.ci_reading && self.ci_at.is_none_or(|t| t.elapsed() > every)
    }
}

#[derive(Default)]
pub(super) struct BranchesPage {
    tab: Tab,
    /// The project shown (a workspace id); `None`: all of them.
    project: Option<String>,
    search: Option<Entity<InputState>>,
    /// Each project's listing, by workspace id.
    repos: HashMap<String, Slot>,
    selected: HashMap<Target, Pick>,
    /// Projects (workspace ids) unfolded in the list; the rest show their header only.
    expanded: HashSet<String>,
    deleting: HashSet<Target>,
    /// Pipeline runs (their pages) being cancelled or run again.
    ci_asking: HashSet<String>,
    #[cfg(debug_assertions)]
    dev_applied: bool,
    #[cfg(debug_assertions)]
    dev_select: bool,
}

impl BranchesPage {
    /// Read everything again when the page shows next (what's there stays until then).
    pub(super) fn mark_stale(&mut self) {
        for slot in self.repos.values_mut() {
            slot.read_at = None;
            slot.prs_at = None;
            slot.ci_at = None;
        }
    }
}

/// A project the page lists: workspace id, name, folder.
type Project = (String, String, String);

/// What a local branch's row can't do, and why.
fn local_blocked(b: &LocalBranch, repo: &RepoView, busy: bool, used: bool) -> Option<&'static str> {
    if busy {
        Some("Being deleted")
    } else if b.tree.as_ref().is_some_and(|t| t.is_main) {
        Some("Checked out in the project folder")
    } else if b.name == repo.default_branch {
        Some("The default branch")
    } else if used {
        Some("A thread works on it: close it first")
    } else {
        None
    }
}

fn age(at: Option<u64>) -> Option<String> {
    at.map(|ms| super::dialogs::relative_time(ms as f64)).map(|a| if a == "now" { "just now".into() } else { a })
}

fn folder_name(p: &str) -> String {
    p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p).to_string()
}

impl Root {
    /// Shows the Branches page, on `project` (a workspace id) or all of them.
    pub(super) fn open_branches_page(&mut self, project: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.branches_page.project = project;
        self.branches_page.selected.clear();
        self.execute(Command::View(ViewTarget::Set(View::Branches)), window, cx);
    }

    fn branch_projects(&self, cx: &App) -> Vec<Project> {
        self.state
            .read(cx)
            .workspaces
            .iter()
            .filter(|w| w.is_user_workspace() && w.remote.is_none() && !w.root_dir.trim().is_empty())
            .map(|w| (w.id.clone(), w.name.clone(), w.root_dir.clone()))
            .collect()
    }

    /// Reads the shown projects' listings that aren't read (or are old).
    fn sync_branch_repos(&mut self, shown: &[Project], cx: &mut Context<Self>) {
        for (id, _, dir) in shown {
            let slot = self.branches_page.repos.entry(id.clone()).or_default();
            if slot.dir != *dir {
                *slot = Slot { dir: dir.clone(), ..Default::default() };
            }
            if !slot.reading && slot.read_at.is_none_or(|t| t.elapsed() > REREAD) {
                slot.reading = true;
                self.read_branch_repo(id.clone(), dir.clone(), cx);
            }
        }
    }

    fn read_branch_repo(&mut self, id: String, dir: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let at = dir.clone();
            let read = tauri::async_runtime::spawn_blocking(move || read_repo(Path::new(&at))).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.branches_page.repos.get_mut(&id).filter(|s| s.dir == dir) else { return };
                slot.reading = false;
                slot.read_at = Some(Instant::now());
                let prs_due = !slot.prs_reading && slot.prs_at.is_none_or(|t| t.elapsed() > PR_REFRESH);
                let ci_due = !slot.ci_reading && slot.ci_at.is_none_or(|t| t.elapsed() > CI_REFRESH);
                let ask = read.as_ref().ok().map(|r| (r.main.clone(), r.local.iter().map(|b| b.name.clone()).collect::<Vec<_>>()));
                slot.repo = Some(read);
                if let Some((main, names)) = ask {
                    slot.prs_reading |= prs_due;
                    if prs_due {
                        this.read_branch_prs(id.clone(), dir.clone(), main, names, cx);
                    }
                    if ci_due {
                        this.read_branch_ci(id.clone(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_branch_prs(&mut self, id: String, dir: String, main: String, names: Vec<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = tauri::async_runtime::spawn_blocking(move || {
                let names: Vec<&str> = names.iter().map(String::as_str).filter(|n| !["main", "master", "develop"].contains(n)).collect();
                super::pull_requests::demo_prs(&names).map_or_else(|| super::pull_requests::list(&main), Ok)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.branches_page.repos.get_mut(&id).filter(|s| s.dir == dir) else { return };
                slot.prs_reading = false;
                slot.prs_at = Some(Instant::now());
                // A failure keeps the last good list.
                if found.is_ok() || !matches!(slot.prs, Some(Ok(_))) {
                    slot.prs = Some(found);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for a project's pipeline runs (once its repository is read).
    fn read_branch_ci(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(slot) = self.branches_page.repos.get_mut(&id) else { return };
        let Some(Ok(repo)) = &slot.repo else { return };
        let (dir, main) = (slot.dir.clone(), repo.main.clone());
        let names: Vec<String> = repo.local.iter().map(|b| b.name.clone()).collect();
        let remote = repo.remotes.first().map(|(_, url)| url.clone()).unwrap_or_default();
        slot.ci_reading = true;
        cx.spawn(async move |this, cx| {
            let found = tauri::async_runtime::spawn_blocking(move || {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                super::pipelines::demo_runs(&names, &remote, now_ms()).map_or_else(|| super::pipelines::list(&main), Ok)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.branches_page.repos.get_mut(&id).filter(|s| s.dir == dir) else { return };
                slot.ci_reading = false;
                slot.ci_failed = found.is_err();
                slot.ci_at = Some(Instant::now());
                // A failure keeps the last good list.
                if found.is_ok() || !matches!(slot.ci, Some(Ok(_))) {
                    slot.ci = Some(found);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Once a second: while the page shows, projects with a pipeline running are asked again.
    pub(super) fn tick_pipelines(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).view() != View::Branches {
            return;
        }
        let page = &self.branches_page;
        let projects = self.branch_projects(cx);
        let only = page.project.as_ref().filter(|p| projects.iter().any(|(id, _, _)| id == *p));
        let mut seen = HashSet::new();
        let due: Vec<String> = projects
            .iter()
            .filter(|(id, _, _)| only.is_none_or(|p| p == id))
            .filter_map(|(id, _, _)| {
                let slot = page.repos.get(id)?;
                let main = &slot.repo.as_ref()?.as_ref().ok()?.main;
                // Two projects can be folders of one repository: only the first shows.
                (seen.insert(main.clone()) && slot.ci_live_due()).then(|| id.clone())
            })
            .collect();
        for id in due {
            self.read_branch_ci(id, cx);
        }
    }

    /// Cancels a pipeline run or runs it again, after a confirmation; then its project's are watched.
    fn act_on_run(&mut self, id: String, main: String, run: Run, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let (title, detail, ok) = action.prompt(&run);
        self.confirm(&title, detail, ok, window, cx, move |this, cx| {
            if !this.branches_page.ci_asking.insert(run.url.clone()) {
                return;
            }
            let what = format!("{} {}", run.name, run.number);
            let key = format!("branches-run:{}", run.url);
            let (doing, done) = action.told();
            this.toast_progress(key.clone(), format!("{doing} {what}…"), cx);
            cx.notify();
            cx.spawn(async move |this, cx| {
                let url = run.url.clone();
                let result = tauri::async_runtime::spawn_blocking(move || action.perform(&main, &run)).await.map_err(|e| e.to_string()).and_then(|r| r);
                let _ = this.update(cx, |this, cx| {
                    this.branches_page.ci_asking.remove(&url);
                    match result {
                        Ok(()) => {
                            this.toast_done(key, format!("{done} {what}"), cx);
                            // The ticker asks how it goes.
                            if let Some(slot) = this.branches_page.repos.get_mut(&id) {
                                slot.ci_changed = Some(Instant::now());
                            }
                        }
                        Err(e) => this.toast_update(key, ToastKind::Error, format!("{what} didn't change"), Some(e), cx),
                    }
                    cx.notify();
                });
            })
            .detach();
        });
    }

    /// `git fetch --all --prune` for a project, then its listing again.
    fn fetch_branch_repo(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(slot) = self.branches_page.repos.get_mut(&id) else { return };
        if slot.fetching {
            return;
        }
        slot.fetching = true;
        let dir = slot.dir.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let at = dir.clone();
            let result = tauri::async_runtime::spawn_blocking(move || worktree::fetch(Path::new(&at))).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if let Some(slot) = this.branches_page.repos.get_mut(&id).filter(|s| s.dir == dir) {
                    slot.fetching = false;
                    slot.read_at = None;
                    slot.prs_at = None;
                    slot.ci_at = None;
                }
                if let Err(e) = result {
                    this.toast_update(format!("branches-fetch:{dir}"), ToastKind::Error, "Fetch failed", Some(e), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Deletes `picks` after one confirmation that says what goes and what would be lost.
    fn delete_branch_picks(&mut self, picks: Vec<Pick>, window: &mut Window, cx: &mut Context<Self>) {
        if picks.is_empty() {
            return;
        }
        let (title, detail, ok) = delete_prompt(&picks);
        self.confirm(&title, detail, ok, window, cx, move |this, cx| {
            let targets: Vec<Target> = picks.iter().map(|p| p.target.clone()).collect();
            this.branches_page.deleting.extend(targets.iter().cloned());
            let what = match targets.as_slice() {
                [one] => one.label(),
                many => plural(many.len(), "item", "items"),
            };
            let key = format!("branches-delete:{}", targets.iter().map(Target::label).collect::<Vec<_>>().join("\n"));
            this.toast_progress(key.clone(), format!("Deleting {what}…"), cx);
            cx.notify();
            cx.spawn(async move |this, cx| {
                let all = targets.clone();
                let failed: Vec<(Target, String)> = tauri::async_runtime::spawn_blocking(move || all.iter().filter_map(|t| delete_target(t).err().map(|e| (t.clone(), e))).collect())
                    .await
                    .unwrap_or_else(|e| targets.iter().map(|t| (t.clone(), e.to_string())).collect());
                let _ = this.update(cx, |this, cx| {
                    let page = &mut this.branches_page;
                    for t in &targets {
                        page.deleting.remove(t);
                        if !failed.iter().any(|(f, _)| f == t) {
                            page.selected.remove(t);
                        }
                    }
                    let repos: HashSet<&str> = targets.iter().map(Target::repo).collect();
                    for slot in page.repos.values_mut() {
                        if slot.repo.as_ref().and_then(|r| r.as_ref().ok()).is_some_and(|r| repos.contains(r.main.as_str())) {
                            slot.read_at = None;
                        }
                    }
                    let done = targets.len() - failed.len();
                    if failed.is_empty() {
                        this.toast_done(key, format!("Deleted {what}"), cx);
                    } else {
                        let detail = failed.iter().map(|(t, e)| format!("{}: {e}", t.label())).collect::<Vec<_>>().join("\n");
                        let head = if done > 0 { format!("Deleted {done} of {}", targets.len()) } else { "Couldn't delete".to_string() };
                        this.toast_update(key, ToastKind::Error, head, Some(detail), cx);
                    }
                    // The sidebar's lists of those projects' worktrees, and the tasks in them.
                    let touched: Vec<Workspace> = this.state.read(cx).workspaces.iter().filter(|w| this.branches_page.repos.get(&w.id).and_then(|s| s.repo.as_ref()?.as_ref().ok()).is_some_and(|r| repos.contains(r.main.as_str()))).cloned().collect();
                    for w in &touched {
                        this.refresh_worktrees(w, cx);
                    }
                    this.settle_home_tasks(cx);
                    cx.notify();
                });
            })
            .detach();
        });
    }

    fn toggle_branch_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        let page = &mut self.branches_page;
        if page.selected.remove(&pick.target).is_none() {
            page.selected.insert(pick.target.clone(), pick);
        }
        cx.notify();
    }

    fn branch_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.branches_page.search {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find a branch…"));
        cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        self.branches_page.search = Some(input.clone());
        input
    }

    pub(super) fn render_branches_page(&mut self, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = *c;
        #[cfg(debug_assertions)]
        if !self.branches_page.dev_applied {
            // Development aid: `WINFER_NATIVE_VIEW=branches[:remote|prs|pipelines|select|grid]` (select: two local
            // branches picked, once they're read).
            self.branches_page.dev_applied = true;
            match std::env::var("WINFER_NATIVE_VIEW").ok().as_deref().and_then(|v| v.strip_prefix("branches:")) {
                Some("remote") => self.branches_page.tab = Tab::Remote,
                Some("prs") => self.branches_page.tab = Tab::Prs,
                Some("pipelines") => {
                    self.branches_page.tab = Tab::Ci;
                    // Unfolded, should it show as a list.
                    self.branches_page.expanded = self.branch_projects(cx).into_iter().map(|(id, _, _)| id).collect();
                }
                Some("select") => self.branches_page.dev_select = true,
                Some("grid") => self.update_state(cx, |s| s.git_grid = true),
                _ => {}
            }
        }
        let projects = self.branch_projects(cx);
        let project = self.branches_page.project.clone().filter(|p| projects.iter().any(|(id, _, _)| id == p));
        let shown: Vec<Project> = projects.iter().filter(|(id, _, _)| project.as_ref().is_none_or(|p| p == id)).cloned().collect();
        self.sync_branch_repos(&shown, cx);
        let search = self.branch_search_input(window, cx);
        let query = search.read(cx).value().to_lowercase();
        let words: Vec<String> = query.split_whitespace().map(str::to_string).collect();
        let hit = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        };
        let tab = self.branches_page.tab;
        let mono = crate::fonts::mono(cx);
        let grid = self.state.read(cx).git_grid;
        let page_w = if grid { GRID_PAGE_W } else { PAGE_W };

        // Each shown project once per repository (two projects can be folders of one).
        let mut seen = HashSet::new();
        let sections: Vec<Section> = shown
            .iter()
            .filter_map(|p| {
                let slot = self.branches_page.repos.get(&p.0)?;
                let (repo, error) = match &slot.repo {
                    Some(Ok(r)) => (Some(r.clone()), None),
                    Some(Err(e)) => (None, Some(e.clone())),
                    None => (None, None),
                };
                if let Some(r) = &repo
                    && !seen.insert(r.main.clone())
                {
                    return None;
                }
                Some(Section { project: p.clone(), repo, error, reading: slot.reading, fetching: slot.fetching, prs_reading: slot.prs_reading, prs: slot.prs.clone(), ci_reading: slot.ci_reading, ci: slot.ci.clone() })
            })
            .collect();
        #[cfg(debug_assertions)]
        if self.branches_page.dev_select
            && let Some(r) = sections.iter().find_map(|s| s.repo.as_ref())
        {
            self.branches_page.dev_select = false;
            for b in r.local.iter().filter(|b| local_blocked(b, r, false, false).is_none()).take(2) {
                let pick = local_pick(b, r);
                self.branches_page.selected.insert(pick.target.clone(), pick);
            }
        }
        let (mut n_local, mut n_remote, mut n_prs, mut n_ci) = (0, 0, 0, 0);
        // Counts still coming in spin beside their tab.
        let (mut branches_due, mut prs_due, mut ci_due) = (false, false, false);
        for s in &sections {
            if let Some(r) = &s.repo {
                n_local += r.local.len() + r.detached.len();
                n_remote += r.remote.len();
            }
            if let Some(Ok(list)) = &s.prs {
                n_prs += list.iter().filter(|p| matches!(p.state, PrState::Open | PrState::Draft)).count();
            }
            branches_due |= s.repo.is_none() && s.reading;
            prs_due |= s.prs.is_none() && (s.reading || s.prs_reading);
            if let Some(Ok(ci)) = &s.ci {
                n_ci += ci.runs.iter().filter(|r| !r.done).count();
            }
            ci_due |= s.ci.is_none() && (s.reading || s.ci_reading);
        }

        // ---- Header: what this is, search, the project shown ----
        let search_focused = search.read(cx).focus_handle(cx).is_focused(window);
        let search_box = kit::focused(
            kit::field_box(c, false)
                .w(px(240.0))
                .child(Icon::new(IconName::Search).size(ICON_SM).text_color(c.subtle))
                .child(div().flex_1().min_w_0().child(Input::new(&search).appearance(false).text_size(T_MD))),
            c,
            search_focused,
        );
        let project_label = project.as_ref().and_then(|id| projects.iter().find(|(p, _, _)| p == id)).map_or_else(|| "All projects".to_string(), |(_, n, _)| n.clone());
        let picker_items = {
            let mut items = vec![MenuItem::run("All projects", |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                this.branches_page.project = None;
                this.branches_page.selected.clear();
                cx.notify();
            })];
            items.push(MenuItem::Separator);
            for (id, name, _) in &projects {
                let id = id.clone();
                items.push(MenuItem::run(name.clone(), move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                    this.branches_page.project = Some(id.clone());
                    this.branches_page.selected.clear();
                    cx.notify();
                }));
            }
            items
        };
        let picker = kit::btn(c, "branches-project", Look::Line, Size::Md, true)
            .when_some(project.as_ref().map(|_| project_label.clone()), |d, name| d.child(monogram_tile(&name).size(px(16.0)).rounded(px(4.0)).text_size(px(8.5)).line_height(px(16.0))))
            .when(project.is_none(), |d| d.child(Icon::new(IconName::Layers).size(ICON_SM)))
            .child(project_label)
            .child(Icon::new(IconName::ChevronDown).size(ICON_XS).text_color(c.subtle))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.open_menu(e.position(), Some("Show branches of".into()), picker_items.clone(), cx)));
        let refresh = kit::icon_button(c, "branches-refresh", false)
            .tooltip(tip("Read again"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.branches_page.mark_stale();
                cx.notify();
            }))
            .child(Icon::new(IconName::RotateCw).size(ICON_SM));
        let header = div()
            .w_full()
            .max_w(px(page_w))
            .flex()
            .items_center()
            .gap(SP_5)
            .pt(px(18.0))
            .pb(SP_4)
            .flex_shrink_0()
            .child(
                div().size(px(34.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(9.0)).bg(c.raised).border_1().border_color(c.border_strong).shadow(kit::shadow_xs(c))
                    .child(Icon::new(IconName::GitBranch).size(px(17.0)).text_color(c.fg)),
            )
            .child(
                div().flex_1().min_w_0().flex().flex_col()
                    .child(div().text_size(T_LG).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("Git"))
                    .child(div().text_size(T_SM).text_color(c.muted).truncate().child("Your projects' branches, worktrees, pull requests and pipelines. Clean up what's done.")),
            )
            .child(search_box)
            .child(picker)
            .child(refresh);

        // ---- Tabs, and list or grid ----
        let tab_item = |id: &'static str, icon: IconName, label: &'static str, which: Tab, n: usize, due: bool| {
            let extra = div().flex().items_center().gap(SP_3)
                .child(count_pill(c, n, false))
                .when(due, |d| d.child(spinner(c.subtle, 11.0, SharedString::from(format!("{id}-spin")))));
            utab(c, id, Some(icon), label, tab == which, Some(extra.into_any_element())).on_click(cx.listener(move |this, _, _, cx| {
                this.branches_page.tab = which;
                this.branches_page.selected.clear();
                cx.notify();
            }))
        };
        let view_item = |id: &'static str, icon: IconName, label: &'static str, which: bool| {
            seg_item(c, id, grid == which)
                .px(SP_3)
                .tooltip(tip(label))
                .child(Icon::new(icon).size(ICON_SM))
                .on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| s.git_grid = which)))
        };
        let view = seg_track(c)
            .child(view_item("branches-view-list", IconName::LayoutList, "List", false))
            .child(view_item("branches-view-grid", IconName::LayoutGrid, "Grid", true));
        let tabs = div().w_full().max_w(px(page_w)).flex_shrink_0().child(
            utab_bar(c)
                .mb(px(0.0))
                .child(tab_item("branches-tab-local", IconName::GitBranch, "Local", Tab::Local, n_local, branches_due))
                .child(tab_item("branches-tab-remote", IconName::Cloud, "Remote", Tab::Remote, n_remote, branches_due))
                .child(tab_item("branches-tab-prs", IconName::GitPullRequest, "Pull requests", Tab::Prs, n_prs, prs_due))
                .child(tab_item("branches-tab-ci", IconName::Workflow, "Pipelines", Tab::Ci, n_ci, ci_due))
                .child(div().flex_1())
                .child(div().self_center().child(view)),
        );

        // ---- Body: a section per project ----
        let panes: Vec<Pane> = self.state.read(cx).all_panes().cloned().collect();
        let mut body = div().w_full().max_w(px(page_w)).flex_shrink_0().flex().flex_col().gap(if grid { px(26.0) } else { SP_4 });
        if projects.is_empty() {
            body = body.child(div().py(px(60.0)).text_center().text_size(T_SM).text_color(c.subtle).child("No projects on this machine yet. Open a folder to see its branches."));
        }
        for (i, s) in sections.into_iter().enumerate() {
            let (ws_id, ws_name, dir) = s.project.clone();
            let ws = self.state.read(cx).workspaces.iter().find(|w| w.id == ws_id).cloned();
            // A project that isn't a repository says so only when it's the one shown.
            if s.error.is_some() && project.is_none() {
                continue;
            }
            let busy = if s.fetching {
                Some("Fetching…")
            } else if s.reading {
                Some("Reading branches…")
            } else if s.prs_reading {
                Some("Reading pull requests…")
            } else if s.ci_reading && s.ci.is_none() {
                // Later readings are quiet: while one runs they come every few seconds.
                Some("Reading pipelines…")
            } else {
                None
            };
            // Folded unless opened: in the list of all projects, and not while searching (a match
            // has to show).
            let fold = (!grid && project.is_none() && words.is_empty()).then(|| self.branches_page.expanded.contains(&ws_id));
            let strip = self.branch_repo_strip(i, &ws_id, &ws_name, &dir, s.repo.as_ref(), s.prs.as_ref(), s.ci.as_ref(), s.fetching, busy, fold, c, cx);
            let mut section = div().flex().flex_col().child(strip);
            if fold != Some(false) {
                let (prs, ci) = (s.prs.as_ref(), s.ci.as_ref());
                let runs = ci.and_then(|ci| ci.as_ref().ok());
                let items: Vec<Item> = match (&s.repo, tab) {
                    // While it reads, the header's spinner says so.
                    (None, _) => s.error.iter().filter(|_| !s.reading).map(|e| Item::Full(note(c, e).into_any_element())).collect(),
                    (Some(r), Tab::Local) => self.local_rows(i, ws.as_ref(), r, prs, runs, &panes, &hit, &mono, grid, c, cx),
                    (Some(r), Tab::Remote) => self.remote_rows(i, &ws_id, r, prs, runs, &hit, &mono, grid, c, cx),
                    (Some(r), Tab::Prs) => self.pr_rows(i, &ws_id, r, prs, &hit, &mono, grid, c, cx),
                    (Some(r), Tab::Ci) => self.ci_rows(i, &ws_id, r, ci, &hit, &mono, grid, c, cx),
                };
                let items = if items.is_empty() && busy.is_none() { vec![Item::Full(note(c, if words.is_empty() { "Nothing here." } else { "Nothing matches." }).into_any_element())] } else { items };
                section = section.child(div().flex().flex_col().when(fold.is_some(), |d| d.pb(SP_5)).children(arrange(items, grid)));
            }
            body = body.child(section);
        }
        let list = div().id("branches-list").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().items_center().px(px(20.0)).pt(SP_6).pb(px(80.0)).child(body);

        // ---- What's picked, and deleting it ----
        let picks: Vec<Pick> = self.branches_page.selected.values().cloned().collect();
        let selection = (!picks.is_empty()).then(|| {
            let remote = picks.iter().all(|p| matches!(p.target, Target::Remote { .. }));
            let n = picks.len();
            div().absolute().bottom(px(18.0)).left_0().right_0().flex().justify_center().child(
                div().flex().items_center().gap(SP_5).pl(SP_6).pr(SP_3).py(SP_3).rounded(R_LG).bg(c.float).border_1().border_color(c.border_strong).shadow_lg()
                    .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(format!("{n} selected")))
                    .child(kit::btn(c, "branches-clear", Look::Ghost, Size::Md, true).child("Clear").on_click(cx.listener(|this, _, _, cx| {
                        this.branches_page.selected.clear();
                        cx.notify();
                    })))
                    .child(kit::btn(c, "branches-delete-picked", Look::DangerSolid, Size::Md, true)
                        .child(Icon::new(IconName::Trash).size(ICON_SM))
                        .child(if remote { format!("Delete {n} on remote…") } else { format!("Delete {n}…") })
                        .on_click(cx.listener(move |this, _, window, cx| this.delete_branch_picks(picks.clone(), window, cx)))),
            )
        });

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(R_LG)
            .border_1()
            .border_color(c.edge)
            .bg(c.panel)
            // Header, tabs and list share one centered column.
            .child(div().flex_shrink_0().flex().flex_col().items_center().px(px(20.0)).child(header).child(tabs))
            .child(list)
            .children(selection)
    }

    /// A project's lead: its name and folder, where it comes from, and what it holds.
    #[allow(clippy::too_many_arguments)]
    fn branch_repo_strip(&self, i: usize, ws_id: &str, name: &str, dir: &str, repo: Option<&RepoView>, prs: Option<&Result<Vec<Pr>, String>>, ci: Option<&Result<Runs, String>>, fetching: bool, busy: Option<&'static str>, fold: Option<bool>, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut facts = div().flex().flex_wrap().items_center().gap_x(SP_5).gap_y(SP_1).text_size(T_SM).text_color(c.muted);
        let fact = |icon: IconName, text: String| div().flex().items_center().gap(SP_2).child(Icon::new(icon).size(ICON_XS).text_color(c.subtle)).child(text);
        if let Some(r) = repo {
            match r.remotes.first() {
                Some((remote, url)) => {
                    let (shown, web) = remote_web(url);
                    let link = div().id(("branches-origin", i)).flex().items_center().gap(SP_2).max_w(px(320.0))
                        .child(Icon::new(IconName::Globe).size(ICON_XS).text_color(c.subtle))
                        .child(div().truncate().child(format!("{remote} · {shown}")))
                        .when_some(web, |d, url| {
                            d.cursor_pointer().hover(|d| d.text_color(c.fg).underline()).tooltip(tip(format!("Open {url}"))).on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx);
                            }))
                        });
                    facts = facts.child(link);
                }
                None => facts = facts.child(fact(IconName::CloudOff, "no remote".into())),
            }
            facts = facts.child(fact(IconName::Flag, format!("default {}", r.default_branch)));
            // How the default branch's pipelines stand, beside its name.
            if let Some(run) = ci.and_then(|ci| ci.as_ref().ok()).and_then(|ci| ci.of_branch(&r.default_branch)) {
                facts = facts.child(run_mark(c, SharedString::from(format!("branches-ci-{i}")), run, true, cx));
            }
            if r.head != r.default_branch {
                facts = facts.child(fact(IconName::House, format!("folder on {}", r.head)));
            }
            let trees = r.local.iter().filter(|b| b.tree.as_ref().is_some_and(|t| !t.is_main)).count() + r.detached.len();
            facts = facts.child(fact(IconName::FolderGit2, plural(trees, "worktree", "worktrees")));
            if let Some(Ok(list)) = prs {
                let open = list.iter().filter(|p| matches!(p.state, PrState::Open | PrState::Draft)).count();
                facts = facts.child(fact(IconName::GitPullRequest, format!("{open} open")));
            }
        }
        let id = ws_id.to_string();
        let fetch = kit::btn(c, ("branches-fetch", i), Look::Ghost, Size::Sm, !fetching && repo.is_some_and(|r| !r.remotes.is_empty()))
            .tooltip(tip("Get the remotes' branches and drop deleted ones (git fetch --all --prune)"))
            .child(Icon::new(IconName::RefreshCw).size(ICON_XS))
            .child(if fetching { "Fetching…" } else { "Fetch" })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.fetch_branch_repo(id.clone(), cx);
            }));
        let (id, main) = (ws_id.to_string(), repo.map(|r| r.main.clone()));
        div()
            .id(("branches-strip", i))
            .flex()
            .items_center()
            .gap(SP_5)
            .pb(SP_4)
            .when(fold != Some(false), |d| d.mb(SP_2))
            .border_b_1()
            .border_color(c.border)
            .when_some(fold, |d, open| {
                d.cursor_pointer()
                    .pt(SP_3)
                    .hover(|d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let page = &mut this.branches_page;
                        if !page.expanded.insert(id.clone()) {
                            page.expanded.remove(&id);
                            // Nothing stays picked out of sight.
                            page.selected.retain(|t, _| main.as_deref() != Some(t.repo()));
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(ICON_SM).text_color(c.subtle))
            })
            .child(monogram_tile(name).size(px(26.0)).rounded(px(7.0)).text_size(px(12.0)).line_height(px(26.0)))
            .child(
                div().flex_1().min_w_0().flex().flex_col().gap(px(3.0))
                    .child(div().flex().items_baseline().gap(SP_4)
                        .child(div().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(name.to_string()))
                        .child(div().min_w_0().truncate().text_size(T_XS).text_color(c.subtle).child(super::where_picker::short_folder(name, dir)))
                        .when_some(busy, |d, what| d.child(
                            div().flex().flex_shrink_0().self_center().items_center().gap(SP_2).text_size(T_XS).text_color(c.muted)
                                .child(spinner(c.accent, 12.0, ("branches-spin", i)))
                                .child(what),
                        )))
                    .child(facts),
            )
            .child(fetch)
    }

    #[allow(clippy::too_many_arguments)]
    fn local_rows(&self, i: usize, ws: Option<&Workspace>, r: &RepoView, prs: Option<&Result<Vec<Pr>, String>>, runs: Option<&Runs>, panes: &[Pane], hit: &dyn Fn(&str) -> bool, mono: &SharedString, grid: bool, c: Colors, cx: &mut Context<Self>) -> Vec<Item> {
        let pane_refs: Vec<&Pane> = panes.iter().collect();
        let ws_id = ws.map(|w| w.id.clone()).unwrap_or_default();
        let pr_list: &[Pr] = match prs {
            Some(Ok(list)) => list,
            _ => &[],
        };
        let mut out = Vec::new();
        // Picks every merged branch that can go (the toolbar of the list).
        let mergeable: Vec<Pick> = r
            .local
            .iter()
            .filter(|b| b.merged && b.name != r.default_branch)
            .filter(|b| local_blocked(b, r, false, self.branch_in_use(b, r, &pane_refs, &ws_id)).is_none())
            .map(|b| local_pick(b, r))
            .collect();
        if !mergeable.is_empty() {
            let n = mergeable.len();
            out.push(Item::Full(
                div().flex().items_center().justify_end().pb(SP_2)
                    .child(kit::btn(c, ("branches-select-merged", i), Look::Ghost, Size::Sm, true)
                        .tooltip(tip("Select the branches already merged into the default branch"))
                        .child(Icon::new(IconName::ListChecks).size(ICON_XS))
                        .child(format!("Select {n} merged"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            for p in &mergeable {
                                this.branches_page.selected.insert(p.target.clone(), p.clone());
                            }
                            cx.notify();
                        })))
                    .into_any_element(),
            ));
        }
        for (j, b) in r.local.iter().enumerate().filter(|(_, b)| hit(&b.name)) {
            let used = self.branch_in_use(b, r, &pane_refs, &ws_id);
            let pick = local_pick(b, r);
            let busy = self.branches_page.deleting.contains(&pick.target);
            let blocked = local_blocked(b, r, busy, used);
            let selected = self.branches_page.selected.contains_key(&pick.target);
            let tree = b.tree.clone();
            let mut tags: Vec<AnyElement> = Vec::new();
            if let Some(t) = &tree {
                if t.is_main {
                    tags.push(badge(c.accent, "project folder").into_any_element());
                }
                if t.missing {
                    tags.push(badge(c.danger, "folder missing").into_any_element());
                } else if t.dirty {
                    tags.push(badge(c.warning, "uncommitted").into_any_element());
                }
            }
            if b.name == r.default_branch && !tree.as_ref().is_some_and(|t| t.is_main) {
                tags.push(badge(c.muted, "default").into_any_element());
            }
            if b.merged && b.name != r.default_branch {
                tags.push(badge(c.success, "merged").into_any_element());
            }
            if used {
                tags.push(badge(c.accent, "in use").into_any_element());
            }
            if b.by_winfer {
                tags.push(badge(c.subtle, "winfer").into_any_element());
            }
            let pr = super::pull_requests::pick(pr_list, &b.name).cloned();
            // The second line: where it's checked out, how it stands against its remote, its last commit.
            let mut meta: Vec<String> = Vec::new();
            if let Some(t) = tree.as_ref().filter(|t| !t.is_main) {
                meta.push(format!("worktree {}", folder_name(&t.path)));
            }
            match (b.upstream.as_deref(), b.track.as_str()) {
                (Some(up), "gone") => meta.push(format!("{up} deleted")),
                (Some(up), "") => meta.push(format!("= {up}")),
                (Some(up), track) => meta.push(format!("{} {up}", track.replace("ahead ", "↑").replace("behind ", "↓").replace(", ", " "))),
                (None, _) => meta.push("local only".into()),
            }
            // Its menu: open it, look at it, remove only the worktree, delete.
            let mut items: Vec<MenuItem> = Vec::new();
            if let (Some(w), Some(t)) = (ws, tree.as_ref().filter(|t| !t.missing)) {
                let wt = json!({ "info": { "repo": r.main, "path": t.path, "branch": b.name, "base": r.default_branch }, "isMain": t.is_main });
                let provider = self.state.read(cx).default_provider_id();
                let (w1, t1) = (w.clone(), wt.clone());
                items.push(MenuItem::run("Open an agent here", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.open_in_worktree(&w1, &t1, &provider, false, cx)));
                let (w2, t2) = (w.clone(), wt);
                items.push(MenuItem::run("Open a shell here", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.open_in_worktree(&w2, &t2, "shell", false, cx)));
                let (edit, reveal) = (t.path.clone(), t.path.clone());
                items.push(MenuItem::run("Open in code editor", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                    let editor = this.state.read(cx).editor.clone();
                    this.open_in_editor(edit.clone(), editor, cx);
                }));
                items.push(MenuItem::run(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in Explorer" }, move |_: &mut Root, _: &mut Window, _: &mut Context<Root>| super::sidebar::reveal_path(&reveal)));
            } else if !ws_id.is_empty() {
                let (w, name) = (ws_id.clone(), b.name.clone());
                items.push(MenuItem::run("New thread on this branch…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_new_thread_on_branch(w.clone(), &name, window, cx)));
            }
            let copy = b.name.clone();
            items.push(MenuItem::run("Copy branch name", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.copy_with_toast(copy.clone(), cx)));
            if let Some(t) = tree.as_ref().filter(|t| !t.is_main) {
                let only = Pick { target: Target::Worktree { repo: r.main.clone(), path: t.path.clone(), label: b.name.clone() }, unmerged: false, dirty: t.dirty };
                items.push(MenuItem::Separator);
                items.push(MenuItem::run(if t.missing { "Forget the missing worktree…" } else { "Remove only the worktree…" }, move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.delete_branch_picks(vec![only.clone()], window, cx)).disabled(used || busy).danger());
            }
            let del = pick.clone();
            items.push(MenuItem::run(if tree.as_ref().is_some_and(|t| !t.is_main) { "Delete branch and worktree…" } else { "Delete branch…" }, move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.delete_branch_picks(vec![del.clone()], window, cx)).disabled(blocked.is_some()).danger());
            let icon = match &tree {
                Some(t) if t.is_main => IconName::House,
                Some(_) => IconName::FolderGit2,
                None => IconName::GitBranch,
            };
            let row = branch_row(
                c,
                SharedString::from(format!("branches-local-{i}-{j}")),
                RowLook { icon, name: b.name.clone(), mono: mono.clone(), tags, pr, run: runs.and_then(|ci| ci.of_branch(&b.name)).cloned(), meta: meta.join("  ·  "), subject: b.subject.clone(), age: age(b.last_commit_at), selected, blocked, busy, grid },
                cx.listener({
                    let pick = pick.clone();
                    move |this, _: &ClickEvent, _, cx| this.toggle_branch_pick(pick.clone(), cx)
                }),
                cx.listener(move |this, e: &ClickEvent, _, cx| this.open_menu(e.position(), None, super::menu::with_icons(items.clone()), cx)),
                cx.listener(move |this, _: &ClickEvent, window, cx| this.delete_branch_picks(vec![pick.clone()], window, cx)),
                cx,
            );
            out.push(Item::Card(row.into_any_element()));
        }
        for (j, (commit, t)) in r.detached.iter().enumerate().filter(|(_, (commit, t))| hit(commit) || hit(&t.path)) {
            let pick = Pick { target: Target::Worktree { repo: r.main.clone(), path: t.path.clone(), label: commit.clone() }, unmerged: false, dirty: t.dirty };
            let busy = self.branches_page.deleting.contains(&pick.target);
            let selected = self.branches_page.selected.contains_key(&pick.target);
            let mut tags = vec![badge(c.muted, "detached").into_any_element()];
            if t.missing {
                tags.push(badge(c.danger, "folder missing").into_any_element());
            } else if t.dirty {
                tags.push(badge(c.warning, "uncommitted").into_any_element());
            }
            let copy = t.path.clone();
            let items = vec![MenuItem::run("Copy worktree path", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.copy_with_toast(copy.clone(), cx))];
            let row = branch_row(
                c,
                SharedString::from(format!("branches-detached-{i}-{j}")),
                RowLook { icon: IconName::FolderGit2, name: commit.clone(), mono: mono.clone(), tags, pr: None, run: None, meta: format!("worktree {} on no branch", folder_name(&t.path)), subject: String::new(), age: None, selected, blocked: busy.then_some("Being deleted"), busy, grid },
                cx.listener({
                    let pick = pick.clone();
                    move |this, _: &ClickEvent, _, cx| this.toggle_branch_pick(pick.clone(), cx)
                }),
                cx.listener(move |this, e: &ClickEvent, _, cx| this.open_menu(e.position(), None, super::menu::with_icons(items.clone()), cx)),
                cx.listener(move |this, _: &ClickEvent, window, cx| this.delete_branch_picks(vec![pick.clone()], window, cx)),
                cx,
            );
            out.push(Item::Card(row.into_any_element()));
        }
        out
    }

    /// Whether an open pane works on `b` (in its worktree, or on the branch in this repository).
    fn branch_in_use(&self, b: &LocalBranch, r: &RepoView, panes: &[&Pane], ws_id: &str) -> bool {
        let path = b.tree.as_ref().map(|t| t.path.clone()).unwrap_or_default();
        let wt = json!({ "info": { "repo": r.main, "path": path, "branch": b.name } });
        b.tree.is_some() && super::worktrees::in_use(&wt, panes, ws_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn remote_rows(&self, i: usize, ws_id: &str, r: &RepoView, prs: Option<&Result<Vec<Pr>, String>>, runs: Option<&Runs>, hit: &dyn Fn(&str) -> bool, mono: &SharedString, grid: bool, c: Colors, cx: &mut Context<Self>) -> Vec<Item> {
        let pr_list: &[Pr] = match prs {
            Some(Ok(list)) => list,
            _ => &[],
        };
        let mut out = Vec::new();
        let mergeable: Vec<Pick> = r.remote.iter().filter(|b| b.merged && !b.is_default).map(remote_pick(r)).collect();
        if !mergeable.is_empty() {
            let n = mergeable.len();
            out.push(Item::Full(
                div().flex().items_center().justify_end().pb(SP_2)
                    .child(kit::btn(c, ("branches-select-merged-remote", i), Look::Ghost, Size::Sm, true)
                        .tooltip(tip("Select the remote branches already merged into the default branch"))
                        .child(Icon::new(IconName::ListChecks).size(ICON_XS))
                        .child(format!("Select {n} merged"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            for p in &mergeable {
                                this.branches_page.selected.insert(p.target.clone(), p.clone());
                            }
                            cx.notify();
                        })))
                    .into_any_element(),
            ));
        }
        for (j, b) in r.remote.iter().enumerate().filter(|(_, b)| hit(&b.name)) {
            let pick = remote_pick(r)(b);
            let busy = self.branches_page.deleting.contains(&pick.target);
            let blocked = if busy { Some("Being deleted") } else if b.is_default { Some("The remote's default branch") } else { None };
            let selected = self.branches_page.selected.contains_key(&pick.target);
            let mut tags: Vec<AnyElement> = Vec::new();
            if b.is_default {
                tags.push(badge(c.muted, "default").into_any_element());
            } else if b.merged {
                tags.push(badge(c.success, "merged").into_any_element());
            }
            let local = r.local.iter().any(|l| l.name == b.short || l.upstream.as_deref() == Some(b.name.as_str()));
            if local {
                tags.push(badge(c.subtle, "local copy").into_any_element());
            }
            let pr = super::pull_requests::pick(pr_list, &b.short).cloned();
            let mut items: Vec<MenuItem> = Vec::new();
            if !ws_id.is_empty() {
                let (w, name) = (ws_id.to_string(), b.name.clone());
                items.push(MenuItem::run("New thread on this branch…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_new_thread_on_branch(w.clone(), &name, window, cx)));
            }
            let copy = b.name.clone();
            items.push(MenuItem::run("Copy branch name", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.copy_with_toast(copy.clone(), cx)));
            items.push(MenuItem::Separator);
            let del = pick.clone();
            items.push(MenuItem::run(format!("Delete on {}…", b.remote), move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.delete_branch_picks(vec![del.clone()], window, cx)).disabled(blocked.is_some()).danger());
            let row = branch_row(
                c,
                SharedString::from(format!("branches-remote-{i}-{j}")),
                RowLook { icon: IconName::Cloud, name: b.name.clone(), mono: mono.clone(), tags, pr, run: runs.filter(|_| r.remotes.first().is_some_and(|(n, _)| *n == b.remote)).and_then(|ci| ci.of_branch(&b.short)).cloned(), meta: String::new(), subject: b.subject.clone(), age: age(b.last_commit_at), selected, blocked, busy, grid },
                cx.listener({
                    let pick = pick.clone();
                    move |this, _: &ClickEvent, _, cx| this.toggle_branch_pick(pick.clone(), cx)
                }),
                cx.listener(move |this, e: &ClickEvent, _, cx| this.open_menu(e.position(), None, super::menu::with_icons(items.clone()), cx)),
                cx.listener(move |this, _: &ClickEvent, window, cx| this.delete_branch_picks(vec![pick.clone()], window, cx)),
                cx,
            );
            out.push(Item::Card(row.into_any_element()));
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn pr_rows(&self, i: usize, ws_id: &str, r: &RepoView, prs: Option<&Result<Vec<Pr>, String>>, hit: &dyn Fn(&str) -> bool, mono: &SharedString, grid: bool, c: Colors, cx: &mut Context<Self>) -> Vec<Item> {
        let list = match prs {
            None => return Vec::new(),
            Some(Err(e)) => return vec![Item::Full(note(c, &format!("No pull requests: {e}")).into_any_element())],
            Some(Ok(list)) => list,
        };
        let mut open: Vec<&Pr> = list.iter().filter(|p| matches!(p.state, PrState::Open | PrState::Draft)).collect();
        open.sort_by_key(|p| std::cmp::Reverse(p.number));
        let mut done: Vec<&Pr> = list.iter().filter(|p| !matches!(p.state, PrState::Open | PrState::Draft)).collect();
        done.sort_by_key(|p| std::cmp::Reverse(p.number));
        done.truncate(RECENT_PRS);
        let mut out = Vec::new();
        for (group, prs) in [("Open", open), ("Recently merged or closed", done)] {
            let shown: Vec<&Pr> = prs.into_iter().filter(|p| hit(&p.title) || hit(&p.branch) || hit(&format!("#{}", p.number))).collect();
            if shown.is_empty() {
                continue;
            }
            out.push(Item::Full(div().pt(SP_4).pb(SP_2).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child(group.to_uppercase()).into_any_element()));
            for (j, pr) in shown.into_iter().enumerate() {
                let (icon, color, tip_text) = super::sidebar::pr_look(pr, c);
                let local = r.local.iter().find(|b| b.name == pr.branch);
                let where_ = match local {
                    Some(b) if b.tree.as_ref().is_some_and(|t| !t.is_main) => "worktree here",
                    Some(_) => "local branch",
                    None => "",
                };
                let url = pr.url.clone();
                let (w, branch) = (ws_id.to_string(), pr.branch.clone());
                let can_open_thread = !ws_id.is_empty() && local.is_none_or(|b| b.tree.as_ref().is_none_or(|t| !t.is_main)) && pr.state != PrState::Merged && pr.state != PrState::Closed;
                let remote_name = r.remotes.first().map(|(n, _)| n.clone()).unwrap_or_else(|| "origin".into());
                let thread_branch = if local.is_some() { branch.clone() } else { format!("{remote_name}/{branch}") };
                let id = SharedString::from(format!("branches-pr-{i}-{group}-{j}"));
                let status = div().w(px(16.0)).flex_shrink_0().flex().justify_center().text_color(color).child(icon);
                let number = div().flex_shrink_0().font_family(mono.clone()).text_size(T_SM).text_color(c.muted).child(format!("#{}", pr.number));
                let title = div().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(pr.title.clone());
                let draft = (pr.state == PrState::Draft).then(|| badge(c.muted, "draft"));
                let branch_name = div().min_w_0().truncate().font_family(mono.clone()).child(pr.branch.clone());
                let place = (!where_.is_empty()).then(|| badge(c.subtle, where_));
                let notes = pr.notes();
                let checks = (!notes.is_empty()).then(|| div().flex_shrink_0().text_color(color).child(notes.join(" · ")));
                let thread = can_open_thread.then(|| {
                    kit::btn(c, SharedString::from(format!("branches-pr-thread-{i}-{group}-{j}")), Look::Ghost, Size::Sm, true)
                        .tooltip(tip("A new thread in a worktree on this branch"))
                        .child(Icon::new(IconName::MessageSquarePlus).size(ICON_XS))
                        .child("Thread")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_new_thread_on_branch(w.clone(), &thread_branch, window, cx);
                        }))
                });
                let external = Icon::new(IconName::ExternalLink).size(ICON_XS).text_color(c.subtle);
                let open_pr = cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx);
                });
                let el = if grid {
                    card(c, id, false)
                        .child(div().flex().items_center().gap(SP_3).child(status).child(number).children(draft).child(div().flex_1()).child(external))
                        .child(title)
                        .child(div().flex().items_center().gap(SP_3).min_w_0().text_size(T_SM).text_color(c.subtle).child(branch_name))
                        .child(div().flex().items_center().gap(SP_3).min_h(H_BTN_SM).mt_auto().text_size(T_SM).text_color(c.subtle)
                            .children(place)
                            .children(checks)
                            .child(div().flex_1())
                            .children(thread))
                } else {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(SP_5)
                        .min_h(px(ROW_H))
                        .px(SP_4)
                        .rounded(R_SM)
                        .hover(|d| d.bg(c.hover))
                        .child(status)
                        .child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(2.0))
                                .child(div().flex().items_center().gap(SP_3).child(number).child(title).children(draft))
                                .child(div().flex().items_center().gap(SP_3).text_size(T_SM).text_color(c.subtle).child(branch_name).children(place).children(checks)),
                        )
                        .children(thread)
                        .child(external)
                };
                out.push(Item::Card(el.cursor_pointer().tooltip(tip(tip_text)).on_click(open_pr).into_any_element()));
            }
        }
        out
    }

    /// A project's pipeline runs: the ones going on, then the newest finished ones.
    #[allow(clippy::too_many_arguments)]
    fn ci_rows(&self, i: usize, ws_id: &str, r: &RepoView, ci: Option<&Result<Runs, String>>, hit: &dyn Fn(&str) -> bool, mono: &SharedString, grid: bool, c: Colors, cx: &mut Context<Self>) -> Vec<Item> {
        let ci = match ci {
            None => return Vec::new(),
            Some(Err(e)) => return vec![Item::Full(note(c, &format!("No pipelines: {e}")).into_any_element())],
            Some(Ok(ci)) => ci,
        };
        let mut out: Vec<Item> = ci.missing.iter().map(|e| Item::Full(note(c, e).into_any_element())).collect();
        let shown = ci.runs.iter().filter(|r| hit(&[r.title.as_str(), &r.branch, &r.name, &r.number, &r.event, r.status.word(), r.provider.name()].join(" ")));
        let (going, mut done): (Vec<&Run>, Vec<&Run>) = shown.partition(|r| !r.done);
        // A search finds the older ones too.
        if hit("") {
            done.truncate(RECENT_RUNS);
        }
        // Where the rest are: the page of the provider they run on (both, only if both have runs).
        let mut pages: Vec<(&'static str, String)> = Vec::new();
        for run in &ci.runs {
            if let Some(url) = run.all_url()
                && !pages.iter().any(|(_, u)| *u == url)
            {
                pages.push((run.provider.name(), url));
            }
        }
        if !pages.is_empty() {
            out.push(Item::Full(
                div().flex().items_center().justify_end().gap(SP_2)
                    .children(pages.into_iter().enumerate().map(|(j, (name, url))| {
                        kit::btn(c, SharedString::from(format!("branches-ci-all-{i}-{j}")), Look::Ghost, Size::Sm, true)
                            .tooltip(tip(format!("Open {url}")))
                            .child(name)
                            .child(Icon::new(IconName::ExternalLink).size(ICON_XS))
                            .on_click(cx.listener(move |this, _, window, cx| this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx)))
                    }))
                    .into_any_element(),
            ));
        }
        for (group, runs) in [("Running", going), ("Finished", done)] {
            if runs.is_empty() {
                continue;
            }
            out.push(Item::Full(div().pt(SP_4).pb(SP_2).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child(group.to_uppercase()).into_any_element()));
            out.extend(runs.into_iter().map(|run| Item::Card(self.ci_row(i, ws_id, r, run, mono, grid, c, cx))));
        }
        // Only a search or an empty list leaves just the links: say so, as the other tabs do.
        if !out.iter().any(|item| matches!(item, Item::Card(_))) && ci.missing.is_none() {
            return Vec::new();
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn ci_row(&self, i: usize, ws_id: &str, r: &RepoView, run: &Run, mono: &SharedString, grid: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let id = SharedString::from(format!("branches-run-{i}-{}-{}", run.provider.name(), run.id));
        let (icon, color) = run_look(run.status, c, 13.0, SharedString::from(format!("{id}-spin")));
        let asking = self.branches_page.ci_asking.contains(&run.url);
        // Its menu: its page, again or cancel, a thread on its branch.
        let url = run.url.clone();
        let mut items = vec![MenuItem::run("Open run", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
            this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx);
        })];
        let local = r.local.iter().find(|b| b.name == run.branch);
        let remote = r.remote.iter().find(|b| b.short == run.branch);
        let thread_branch = match (local, remote) {
            // The project folder's own branch can't be in a worktree too.
            (Some(b), _) if b.tree.as_ref().is_some_and(|t| t.is_main) => None,
            (Some(b), _) => Some(b.name.clone()),
            (None, remote) => remote.map(|b| b.name.clone()),
        };
        if let Some(branch) = thread_branch.filter(|_| !ws_id.is_empty() && !run.fork) {
            let w = ws_id.to_string();
            items.push(MenuItem::run("New thread on this branch…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_new_thread_on_branch(w.clone(), &branch, window, cx)));
        }
        let copy = run.url.clone();
        items.push(MenuItem::run("Copy link", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.copy_with_toast(copy.clone(), cx)));
        let actions = Action::of(run);
        if !actions.is_empty() {
            items.push(MenuItem::Separator);
        }
        for action in actions {
            let (w, main, run) = (ws_id.to_string(), r.main.clone(), run.clone());
            let item = MenuItem::run(action.label(), move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.act_on_run(w.clone(), main.clone(), run.clone(), action, window, cx)).disabled(asking);
            items.push(if action == Action::Cancel { item.danger() } else { item });
        }
        let menu = kit::icon_button(c, SharedString::from(format!("{id}-menu")), true).tooltip(tip("More"))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.open_menu(e.position(), None, items.clone(), cx);
            }))
            .child(Icon::new(IconName::Ellipsis).size(ICON_SM));
        let status = div().w(px(16.0)).flex_shrink_0().flex().justify_center().text_color(color).child(icon);
        let title = div().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(if run.title.is_empty() { run.name.clone() } else { run.title.clone() });
        let name = div().flex_shrink_0().max_w(px(220.0)).truncate().child(format!("{} {}", run.name, run.number));
        let branch = (!run.branch.is_empty()).then(|| div().min_w_0().truncate().font_family(mono.clone()).child(run.branch.clone()));
        // What isn't plain from the icon, then what started it and how long it took.
        let word = (!matches!(run.status, Status::Passed | Status::Running)).then(|| div().flex_shrink_0().text_color(color).child(run.status.word()));
        let how = [Some(run.event.clone()).filter(|e| !e.is_empty()), run.took(now_ms())].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let how = (!how.is_empty()).then(|| div().flex_shrink_0().child(how));
        let when = age(run.created_at);
        let tip_text = format!("Open {} {} on {}: {}", run.name, run.number, run.provider.name(), run.status.word());
        let url = run.url.clone();
        let open = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx);
        });
        let el = if grid {
            card(c, id, false)
                .child(div().flex().items_center().gap(SP_3).child(status).child(div().flex_1().min_w_0().flex().text_size(T_SM).text_color(c.muted).child(name)).child(menu))
                .child(title)
                .child(div().flex().items_center().min_w_0().text_size(T_SM).text_color(c.subtle).children(branch))
                .child(div().flex().items_center().gap(SP_3).mt_auto().text_size(T_SM).text_color(c.subtle).children(word).children(how).child(div().flex_1()).children(when))
        } else {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(SP_5)
                .min_h(px(ROW_H))
                .px(SP_4)
                .rounded(R_SM)
                .hover(|d| d.bg(c.hover))
                .child(status)
                .child(
                    div().flex_1().min_w_0().flex().flex_col().gap(px(2.0))
                        .child(div().flex().items_center().min_w_0().child(title))
                        .child(div().flex().items_center().gap(SP_3).min_w_0().text_size(T_SM).text_color(c.subtle).child(name).children(branch).children(word).children(how)),
                )
                .when_some(when, |d, a| d.child(div().flex_shrink_0().w(px(56.0)).text_right().text_size(T_SM).text_color(c.subtle).child(a)))
                .child(menu)
        };
        el.when(asking, |d| d.opacity(0.5)).cursor_pointer().tooltip(tip(tip_text)).on_click(open).into_any_element()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A pipeline run's icon (a spinner while it runs) and its colour.
fn run_look(status: Status, c: Colors, size: f32, id: SharedString) -> (AnyElement, Hsla) {
    let (icon, color) = match status {
        Status::Running => return (spinner(c.accent, size, id).into_any_element(), c.accent),
        Status::Queued => (IconName::CircleDashed, c.muted),
        Status::Approval => (IconName::Clock, c.warning),
        Status::Passed => (IconName::CircleCheck, c.success),
        Status::Partial => (IconName::CircleAlert, c.warning),
        Status::Failed => (IconName::CircleX, c.danger),
        Status::Cancelled => (IconName::CircleStop, c.muted),
        Status::Skipped => (IconName::CircleSlash, c.subtle),
    };
    (Icon::new(icon).size(px(size)).into_any_element(), color)
}

/// How a branch's pipelines stand: the icon of the run that decides it (`word`: and its state in
/// words); opens that run.
fn run_mark(c: Colors, id: SharedString, run: &Run, word: bool, cx: &mut Context<Root>) -> Stateful<Div> {
    let (icon, color) = run_look(run.status, c, 12.0, SharedString::from(format!("{id}-spin")));
    let url = run.url.clone();
    div().id(id).flex().flex_shrink_0().items_center().gap(SP_2).text_size(T_SM).text_color(color).cursor_pointer()
        .hover(|d| d.underline())
        .tooltip(tip(format!("{}: {} {} {}", run.provider.name(), run.name, run.number, run.status.word())))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx);
        }))
        .child(icon)
        .when(word, |d| d.child(run.status.word()))
}

fn local_pick(b: &LocalBranch, r: &RepoView) -> Pick {
    let tree = b.tree.as_ref().filter(|t| !t.is_main);
    Pick { target: Target::Branch { repo: r.main.clone(), name: b.name.clone(), tree: tree.map(|t| t.path.clone()) }, unmerged: !b.merged, dirty: tree.is_some_and(|t| t.dirty) }
}

fn remote_pick(r: &RepoView) -> impl Fn(&RemoteBranch) -> Pick + '_ {
    move |b| Pick { target: Target::Remote { repo: r.main.clone(), remote: b.remote.clone(), branch: b.short.clone() }, unmerged: !b.merged, dirty: false }
}

/// Two spellings of one folder (a trailing slash, a symlink like macOS's /tmp).
fn same_folder(a: &str, b: &str) -> bool {
    let trim = |p: &str| p.trim_end_matches(['/', '\\']).to_string();
    trim(a) == trim(b) || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn note(c: Colors, text: &str) -> Div {
    div().px(SP_4).py(SP_5).text_size(T_SM).text_color(c.subtle).child(text.to_string())
}

/// Part of a project's listing: a line across it, or one branch or pull request.
enum Item {
    Full(AnyElement),
    Card(AnyElement),
}

/// The listing as laid out: one under the other, or (`grid`) runs of cards side by side.
fn arrange(items: Vec<Item>, grid: bool) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let mut cards = Vec::new();
    for item in items {
        match item {
            Item::Card(el) if grid => cards.push(el),
            Item::Card(el) => out.push(el),
            Item::Full(el) => {
                if !cards.is_empty() {
                    out.push(card_grid(std::mem::take(&mut cards)));
                }
                out.push(el);
            }
        }
    }
    if !cards.is_empty() {
        out.push(card_grid(cards));
    }
    out
}

/// Cards in as many equal columns as fit. Empty fillers keep a short last row in its columns
/// (padded and edged like a card at the sides, so they take the same width).
fn card_grid(cards: Vec<AnyElement>) -> AnyElement {
    let fillers = (0..(GRID_PAGE_W / CARD_W) as usize - 1).map(|_| div().flex_1().min_w(px(CARD_W)).h(px(0.0)).px(SP_4).border_l_1().border_r_1().border_color(gpui_kit::transparent_black()));
    div().flex().flex_wrap().gap_x(SP_4).gap_y(SP_4).py(SP_2).children(cards).children(fillers).into_any_element()
}

/// One card of a [`card_grid`]: outlined, no fill until hovered or picked.
fn card(c: Colors, id: SharedString, selected: bool) -> Stateful<Div> {
    div().id(id).flex_1().min_w(px(CARD_W)).flex().flex_col().gap(SP_3).p(SP_4).rounded(R_MD).border_1()
        .border_color(if selected { alpha(c.accent, 0.6) } else { c.border })
        .when(selected, |d| d.bg(alpha(c.accent, 0.08)))
        .when(!selected, |d| d.hover(|d| d.bg(c.hover).border_color(c.border_strong)))
}

/// What a branch row shows.
struct RowLook {
    icon: IconName,
    name: String,
    mono: SharedString,
    tags: Vec<AnyElement>,
    pr: Option<Pr>,
    /// The pipeline run that says how it stands.
    run: Option<Run>,
    /// Where it's checked out and how it stands against its remote.
    meta: String,
    /// Its last commit.
    subject: String,
    age: Option<String>,
    selected: bool,
    /// Why it can't be deleted.
    blocked: Option<&'static str>,
    busy: bool,
    /// A card of the grid, not a row of the list.
    grid: bool,
}

/// One branch: a checkbox, its name, tags and pull request, a line about it, its age, its menu
/// and delete.
fn branch_row(
    c: Colors,
    id: SharedString,
    row: RowLook,
    on_pick: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_menu: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_delete: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let RowLook { icon, name, mono, tags, pr, run, meta, subject, age, selected, blocked, busy, grid } = row;
    let can_pick = blocked.is_none();
    let pr_el = pr.map(|pr| {
        let (icon, color, tip_text) = super::sidebar::pr_look(&pr, c);
        let url = pr.url.clone();
        div().id(SharedString::from(format!("{id}-pr"))).flex().flex_shrink_0().items_center().gap(px(3.0)).font_family(mono.clone()).text_size(T_SM).text_color(color).cursor_pointer()
            .hover(|d| d.underline())
            .tooltip(tip(tip_text))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.execute(Command::BrowserOpen { url: url.clone(), mode: crate::ui::browser::OpenMode::ReuseSite }, window, cx);
            }))
            .child(icon)
            .child(format!("#{}", pr.number))
    });
    let run_el = run.map(|run| run_mark(c, SharedString::from(format!("{id}-run")), &run, false, cx));
    let pick_box = div().id(SharedString::from(format!("{id}-pick"))).flex_shrink_0().p(SP_1).rounded(px(5.0))
        .when(can_pick, |d| d.cursor_pointer().hover(|d| d.bg(c.hover)).on_click(on_pick))
        .when(!can_pick, |d| d.opacity(0.35).when_some(blocked, |d, why| d.tooltip(tip(why))))
        .child(checkbox(c, selected));
    // Like the kit's small icon button, but it warms to danger on hover (and only when it can delete).
    let delete = div().id(SharedString::from(format!("{id}-del"))).size(H_BTN_SM).flex_shrink_0().flex().items_center().justify_center().rounded(px(5.0)).text_color(c.muted)
        .when(can_pick, |d| d.cursor_pointer().hover(move |d| d.bg(alpha(c.danger, 0.12)).text_color(c.danger)).tooltip(tip("Delete…")).on_click(on_delete))
        .when(!can_pick, |d| d.opacity(0.3).when_some(blocked, |d, why| d.tooltip(tip(why))))
        .child(Icon::new(IconName::Trash).size(ICON_SM));
    let menu = kit::icon_button(c, SharedString::from(format!("{id}-menu")), true).tooltip(tip("More")).on_click(on_menu).child(Icon::new(IconName::Ellipsis).size(ICON_SM));
    let icon = div().flex_shrink_0().text_color(c.subtle).child(Icon::new(icon).size(ICON_SM));
    if grid {
        let has_tags = !tags.is_empty() || pr_el.is_some() || run_el.is_some();
        return card(c, id, selected)
            .when(busy, |d| d.opacity(0.5))
            .child(div().flex().items_center().gap(SP_3)
                .child(pick_box)
                .child(icon)
                .child(div().flex_1().min_w_0().truncate().font_family(mono).text_size(T_MD).text_color(c.fg).child(name))
                .child(menu))
            .when(has_tags, |d| d.child(div().flex().flex_wrap().items_center().gap(SP_3).children(tags).children(pr_el).children(run_el)))
            .when(!meta.is_empty(), |d| d.child(div().truncate().text_size(T_SM).text_color(c.subtle).child(meta)))
            .when(!subject.is_empty(), |d| d.child(div().truncate().text_size(T_SM).text_color(c.muted).child(subject)))
            .child(div().flex().items_center().mt_auto()
                .child(div().flex_1().text_size(T_SM).text_color(c.subtle).children(age))
                .child(delete));
    }
    let meta = [meta, subject].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(SP_4)
        .min_h(px(ROW_H))
        .px(SP_2)
        .rounded(R_SM)
        .when(selected, |d| d.bg(alpha(c.accent, 0.08)))
        .when(!selected, |d| d.hover(|d| d.bg(c.hover)))
        .when(busy, |d| d.opacity(0.5))
        .child(pick_box)
        .child(icon)
        .child(
            div().flex_1().min_w_0().flex().flex_col().gap(px(2.0))
                .child(div().flex().items_center().gap(SP_3).min_w_0()
                    .child(div().min_w_0().truncate().font_family(mono).text_size(T_MD).text_color(c.fg).child(name))
                    .children(tags)
                    .children(pr_el)
                    .children(run_el))
                .when(!meta.is_empty(), |d| d.child(div().truncate().text_size(T_SM).text_color(c.subtle).child(meta))),
        )
        .when_some(age, |d, a| d.child(div().flex_shrink_0().w(px(56.0)).text_right().text_size(T_SM).text_color(c.subtle).child(a)))
        .child(div().flex().flex_shrink_0().items_center().gap(SP_1).child(menu).child(delete))
}

#[cfg(test)]
mod tests {
    use super::{Pick, Target, delete_prompt, delete_target, local_pick, parse_refs, parse_remotes, parse_winfer_marks, read_repo, remote_pick, remote_web, same_folder};
    use std::collections::HashSet;
    use std::path::Path;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn remotes_are_read_once_each_origin_first() {
        let out = "upstream\thttps://github.com/o/r.git (fetch)\nupstream\thttps://github.com/o/r.git (push)\norigin\tgit@github.com:me/r.git (fetch)\norigin\tgit@github.com:me/r.git (push)\n";
        assert_eq!(parse_remotes(out), vec![("origin".to_string(), "git@github.com:me/r.git".to_string()), ("upstream".to_string(), "https://github.com/o/r.git".to_string())]);
    }

    #[test]
    fn refs_split_into_local_and_remote_branches() {
        let remotes = vec![("origin".to_string(), String::new()), ("my/fork".to_string(), String::new())];
        let refs = [
            "refs/heads/feature/x\t1700000000\t/wt/x\torigin/feature/x\tahead 2\tAdd x",
            "refs/heads/main\t1700000100\t/repo\torigin/main\t\tRelease",
            "refs/heads/old\t1600000000\t\t\t\tOld work\twith a tab",
            "refs/remotes/origin/HEAD\t1700000100\t\t\t\tRelease",
            "refs/remotes/origin/main\t1700000100\t\t\t\tRelease",
            "refs/remotes/my/fork/feature/y\t1700000050\t\t\t\tY",
        ]
        .join("\n");
        let merged = set(&["refs/heads/main", "refs/heads/old", "refs/remotes/origin/main"]);
        let (local, remote) = parse_refs(&refs, "/repo", &remotes, &merged, &set(&["feature/x"]), Some("origin/main"));
        // The project folder's branch first.
        assert_eq!(local.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["main", "feature/x", "old"]);
        assert!(local[0].tree.as_ref().is_some_and(|t| t.is_main));
        let x = &local[1];
        assert_eq!((x.upstream.as_deref(), x.track.as_str(), x.by_winfer, x.merged), (Some("origin/feature/x"), "ahead 2", true, false));
        assert_eq!(x.tree.as_ref().map(|t| (t.path.as_str(), t.is_main)), Some(("/wt/x", false)));
        assert_eq!(local[2].subject, "Old work\twith a tab");
        assert!(local[2].merged && local[2].tree.is_none());
        assert_eq!(remote.len(), 2, "origin/HEAD is left out");
        assert!(remote[0].is_default && remote[0].merged);
        assert_eq!((remote[1].remote.as_str(), remote[1].short.as_str()), ("my/fork", "feature/y"));
    }

    #[test]
    fn winfer_marks_name_their_branches() {
        assert_eq!(parse_winfer_marks("branch.agent/fix-1.winfermade true\nbranch.feat/Login.winfermade true\n"), set(&["agent/fix-1", "feat/Login"]));
    }

    #[test]
    fn remote_urls_read_short_and_never_show_credentials() {
        assert_eq!(remote_web("git@github.com:me/repo.git"), ("github.com/me/repo".into(), Some("https://github.com/me/repo".into())));
        assert_eq!(remote_web("https://user:token@gitlab.com/g/p.git"), ("gitlab.com/g/p".into(), Some("https://gitlab.com/g/p".into())));
        assert_eq!(remote_web("/srv/git/origin.git"), ("/srv/git/origin".into(), None));
        // Azure DevOps, over ssh or https (with its user name), links its repository's page.
        let azure = ("dev.azure.com/acme/Web%20App/_git/site".replace("%20", " "), Some("https://dev.azure.com/acme/Web%20App/_git/site".to_string()));
        assert_eq!(remote_web("git@ssh.dev.azure.com:v3/acme/Web%20App/site"), azure);
        assert_eq!(remote_web("https://acme@dev.azure.com/acme/Web%20App/_git/site"), azure);
    }

    #[test]
    fn the_prompt_says_what_goes_and_what_is_lost() {
        let branch = |name: &str, tree: Option<&str>, unmerged, dirty| Pick { target: Target::Branch { repo: "/r".into(), name: name.into(), tree: tree.map(String::from) }, unmerged, dirty };
        let (title, detail, ok) = delete_prompt(&[branch("feat/x", Some("/wt/x"), true, true)]);
        assert_eq!((title.as_str(), ok), ("Delete branch feat/x and its worktree?", "Delete"));
        assert!(detail.contains("Lost for good: 1 branch with commits not merged and 1 worktree with uncommitted changes."), "{detail}");
        let (title, detail, _) = delete_prompt(&[branch("a", None, false, false), branch("b", None, false, false)]);
        assert_eq!(title, "Delete 2 branches?");
        assert!(detail.ends_with("Everything on them is merged already."), "{detail}");
        let tree = Pick { target: Target::Worktree { repo: "/r".into(), path: "/wt/y".into(), label: "feat/y".into() }, unmerged: false, dirty: false };
        let (title, detail, ok) = delete_prompt(&[tree]);
        assert_eq!((title.as_str(), ok), ("Remove the worktree of feat/y?", "Remove"));
        assert!(detail.ends_with("Their branches stay."));
        let remote = Pick { target: Target::Remote { repo: "/r".into(), remote: "origin".into(), branch: "feat/z".into() }, unmerged: true, dirty: false };
        let (title, detail, ok) = delete_prompt(&[remote]);
        assert_eq!((title.as_str(), ok), ("Delete origin/feat/z on origin?", "Delete on remote"));
        assert!(detail.contains("for everyone who uses the remote"));
    }

    #[test]
    fn reads_and_deletes_in_a_real_repository() {
        let dir = std::env::temp_dir().join(format!("winfer-branches-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (origin, repo) = (dir.join("origin.git"), dir.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(at).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&dir, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        run(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        run(&repo, &["branch", "done"]);
        run(&repo, &["checkout", "-q", "-b", "wip"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "wip"]);
        run(&repo, &["checkout", "-q", "main"]);
        run(&repo, &["push", "-q", "origin", "main", "wip", "done"]);
        run(&repo, &["remote", "set-head", "origin", "main"]);
        let tree = dir.join("wip-tree");
        run(&repo, &["worktree", "add", "-q", tree.to_str().unwrap(), "wip"]);

        let r = read_repo(&repo).expect("a repository");
        assert_eq!((r.head.as_str(), r.default_branch.as_str()), ("main", "main"));
        let find = |n: &str| r.local.iter().find(|b| b.name == n).unwrap().clone();
        assert!(find("main").tree.as_ref().is_some_and(|t| t.is_main));
        assert!(find("done").merged && find("done").tree.is_none());
        let wip = find("wip");
        assert!(!wip.merged && wip.tree.as_ref().is_some_and(|t| same_folder(&t.path, tree.to_str().unwrap())));
        assert!(r.remote.iter().any(|b| b.name == "origin/main" && b.is_default));

        // A local branch with its worktree, then one on the remote.
        delete_target(&local_pick(&wip, &r).target).unwrap();
        assert!(!tree.exists());
        delete_target(&remote_pick(&r)(r.remote.iter().find(|b| b.short == "done").unwrap()).target).unwrap();
        let after = read_repo(&repo).unwrap();
        assert!(!after.local.iter().any(|b| b.name == "wip"));
        assert!(!after.remote.iter().any(|b| b.short == "done"), "deleted on the remote, and its tracking branch with it");
        assert!(read_repo(&dir).is_err(), "not a repository");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
