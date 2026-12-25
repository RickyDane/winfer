//! The pull request of a thread's branch, shown on its sidebar row. `gh pr list` (for an Azure
//! DevOps remote `az repos pr list`) once per local repository that has a thread on a branch of its
//! own, off the UI thread, one at a time, and kept for a few minutes. No `gh` or `az`, not signed
//! in, a remote of another host: nothing is shown, and the reason is in winfer's log.

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::threads::{ThreadItem, ThreadKind};
use super::*;
use crate::model::{AppState, Pane};

/// How long a repository's list is good for.
const REFRESH: Duration = Duration::from_secs(120);
/// After a failure (offline, signed out, another host), the wait before asking again.
const RETRY: Duration = Duration::from_secs(600);
pub(super) const GH_TIMEOUT: Duration = Duration::from_secs(20);
/// `az` is a Python program: its first start takes many seconds on a slow or virus-scanned disk.
pub(super) const AZ_TIMEOUT: Duration = Duration::from_secs(60);
/// Branches nobody opens a pull request from: a fork's `main` must not mark a thread on ours.
pub(super) const SHARED_BRANCHES: [&str; 3] = ["main", "master", "develop"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrState {
    Draft,
    Open,
    Merged,
    Closed,
}

impl PrState {
    pub fn word(self) -> &'static str {
        match self {
            PrState::Draft => "draft",
            PrState::Open => "open",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        }
    }
}

/// A pull request's checks, summed up: any failed, else any still running, else all passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Checks {
    Passed,
    Running,
    Failed,
}

impl Checks {
    pub fn word(self) -> &'static str {
        match self {
            Checks::Passed => "checks passed",
            Checks::Running => "checks running",
            Checks::Failed => "checks failed",
        }
    }
}

/// Sums up `statusCheckRollup` (check runs and commit statuses); None without any.
fn rollup(items: &[serde_json::Value]) -> Option<Checks> {
    let mut running = false;
    for item in items {
        let text = |k: &str| item[k].as_str().unwrap_or_default().to_ascii_uppercase();
        // A check run has a status and, once completed, a conclusion; a commit status a state.
        let (status, conclusion, state) = (text("status"), text("conclusion"), text("state"));
        let failed = matches!(conclusion.as_str(), "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE")
            || matches!(state.as_str(), "FAILURE" | "ERROR");
        if failed {
            return Some(Checks::Failed);
        }
        running |= (!status.is_empty() && status != "COMPLETED") || matches!(state.as_str(), "PENDING" | "EXPECTED");
    }
    if items.is_empty() { None } else { Some(if running { Checks::Running } else { Checks::Passed }) }
}

/// What a pull request's author still has to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Waiting {
    ChangesRequested,
    Comments,
}

/// The colour a pull request's link takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Merged,
    /// Merge conflicts or failed checks.
    Blocked,
    /// Waiting on its author.
    Waiting,
    Plain,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Checked {
    number: u64,
    #[serde(default)]
    status_check_rollup: Vec<serde_json::Value>,
    #[serde(default)]
    mergeable: String,
    #[serde(default)]
    review_decision: Option<String>,
}

/// What `gh pr list --json number,statusCheckRollup,mergeable,reviewDecision` printed.
fn parse_checks(json: &str) -> Option<HashMap<u64, Checked>> {
    let listed: Vec<Checked> = serde_json::from_str(json).ok()?;
    Some(listed.into_iter().map(|l| (l.number, l)).collect())
}

/// The open pull requests' comments, which `gh pr list` can't tell are resolved.
const COMMENTS_QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){pullRequests(states:OPEN,first:100,orderBy:{field:UPDATED_AT,direction:DESC}){nodes{number author{login} comments(last:1){nodes{author{login __typename}}} reviewThreads(last:50){nodes{isResolved comments(last:1){nodes{author{login __typename}}}}}}}}}";

/// From [`COMMENTS_QUERY`]'s answer: the pull requests where someone else had the last word, in
/// an unresolved review thread (true) or only in the conversation (false). Bots don't count.
fn parse_comments(json: &str) -> Option<HashMap<u64, bool>> {
    let answer: serde_json::Value = serde_json::from_str(json).ok()?;
    let nodes = answer["data"]["repository"]["pullRequests"]["nodes"].as_array()?;
    Some(
        nodes
            .iter()
            .filter_map(|pr| {
                let author = &pr["author"]["login"];
                let other = |comments: &serde_json::Value| {
                    let by = &comments["nodes"][0]["author"];
                    by["login"].is_string() && by["login"] != *author && by["__typename"] != "Bot"
                };
                let thread = pr["reviewThreads"]["nodes"].as_array().is_some_and(|t| t.iter().any(|t| t["isResolved"] == false && other(&t["comments"])));
                if !thread && !other(&pr["comments"]) {
                    return None;
                }
                Some((pr["number"].as_u64()?, thread))
            })
            .collect(),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pr {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PrState,
    /// Its checks, as GitHub sums them up; None when it has none or they couldn't be read
    /// (only open pull requests are asked).
    pub checks: Option<Checks>,
    /// It can't merge as it is (only known of open ones).
    pub conflicts: bool,
    pub waiting: Option<Waiting>,
    pub branch: String,
    /// Opened from a fork.
    fork: bool,
}

impl Pr {
    fn running(&self) -> bool {
        matches!(self.state, PrState::Open | PrState::Draft)
    }

    pub fn tone(&self) -> Tone {
        match self.state {
            PrState::Merged => Tone::Merged,
            PrState::Closed => Tone::Plain,
            _ if self.conflicts || self.checks == Some(Checks::Failed) => Tone::Blocked,
            _ if self.waiting.is_some() => Tone::Waiting,
            _ => Tone::Plain,
        }
    }

    /// Why it has that colour, and how its checks stand.
    pub fn notes(&self) -> Vec<&'static str> {
        if !self.running() {
            return Vec::new();
        }
        let waiting = self.waiting.map(|w| match w {
            Waiting::ChangesRequested => "changes requested",
            Waiting::Comments => "unanswered comments",
        });
        self.conflicts.then_some("merge conflicts").into_iter().chain(waiting).chain(self.checks.map(Checks::word)).collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    number: u64,
    url: String,
    #[serde(default)]
    title: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    head_ref_name: String,
    #[serde(default)]
    is_cross_repository: bool,
}

/// What `gh pr list --json` printed; None when it isn't that.
fn parse_prs(json: &str) -> Option<Vec<Pr>> {
    let listed: Vec<Listed> = serde_json::from_str(json).ok()?;
    Some(
        listed
            .into_iter()
            // The link opens in the browser panel: web addresses only.
            .filter(|l| l.url.starts_with("https://"))
            .map(|l| {
                let state = match l.state.as_str() {
                    "MERGED" => PrState::Merged,
                    "CLOSED" => PrState::Closed,
                    _ if l.is_draft => PrState::Draft,
                    _ => PrState::Open,
                };
                Pr { number: l.number, url: l.url, title: l.title, state, checks: None, conflicts: false, waiting: None, branch: l.head_ref_name, fork: l.is_cross_repository }
            })
            .collect(),
    )
}

/// An Azure DevOps repository, as its remote names it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct AzureRepo {
    pub org: String,
    pub project: String,
    pub repo: String,
}

/// The Azure DevOps repository a git remote points at, over https or ssh, on dev.azure.com or the
/// older visualstudio.com; None for any other host.
pub(super) fn azure_repo(remote: &str) -> Option<AzureRepo> {
    // `git@host:path` is ssh's short form of a URL.
    let short = || remote.split_once(':').map(|(host, path)| format!("ssh://{host}/{path}"));
    let url = if remote.contains("://") { remote.to_string() } else { short()? };
    let url = url::Url::parse(url.trim()).ok()?;
    let host = url.host_str()?.to_lowercase();
    let path: Vec<String> = url.path().split('/').filter(|p| !p.is_empty()).map(crate::ui::viewer::percent_decode).collect();
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    let (org, project, repo) = if host == "ssh.dev.azure.com" || host == "vs-ssh.visualstudio.com" {
        match path[..] {
            ["v3", org, project, repo] => (org, project, repo),
            _ => return None,
        }
    } else {
        let (org, rest) = match host.strip_suffix(".visualstudio.com") {
            Some(org) => (org, &path[..]),
            None if host == "dev.azure.com" => (*path.first()?, &path[1..]),
            None => return None,
        };
        let rest = rest.strip_prefix(&["DefaultCollection"]).unwrap_or(rest);
        match rest {
            [project, "_git", repo] | [project, "_git", "_full" | "_optimized", repo] => (org, *project, *repo),
            // A project's repository of the same name.
            ["_git", repo] => (org, *repo, *repo),
            _ => return None,
        }
    };
    Some(AzureRepo { org: org.into(), project: project.into(), repo: repo.into() })
}

/// An Azure DevOps remote's repository as shown (`dev.azure.com/org/project/_git/repo`) and its
/// web page; None for any other host.
pub(super) fn azure_web(remote: &str) -> Option<(String, String)> {
    let at = azure_repo(remote)?;
    let mut url = url::Url::parse("https://dev.azure.com").ok()?;
    url.path_segments_mut().ok()?.extend([&at.org, &at.project, "_git", &at.repo]);
    Some((format!("dev.azure.com/{}/{}/_git/{}", at.org, at.project, at.repo), url.into()))
}

impl AzureRepo {
    pub fn org_url(&self) -> String {
        format!("https://dev.azure.com/{}", self.org)
    }

    /// The pull request's page: `az` lists only its API address.
    fn pr_url(&self, number: u64) -> Option<String> {
        let mut url = url::Url::parse("https://dev.azure.com").ok()?;
        url.path_segments_mut().ok()?.extend([&self.org, &self.project, "_git", &self.repo, "pullrequest", &number.to_string()]);
        Some(url.into())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzureListed {
    pull_request_id: u64,
    status: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    is_draft: Option<bool>,
    source_ref_name: String,
    #[serde(default)]
    fork_source: Option<serde_json::Value>,
    #[serde(default)]
    merge_status: Option<String>,
    #[serde(default)]
    reviewers: Option<Vec<serde_json::Value>>,
}

/// What `az repos pr list` printed; None when it isn't that.
fn parse_azure_prs(json: &str, at: &AzureRepo) -> Option<Vec<Pr>> {
    let listed: Vec<AzureListed> = serde_json::from_str(json).ok()?;
    Some(
        listed
            .into_iter()
            .filter_map(|l| {
                let state = match l.status.as_str() {
                    "completed" => PrState::Merged,
                    "abandoned" => PrState::Closed,
                    _ if l.is_draft == Some(true) => PrState::Draft,
                    _ => PrState::Open,
                };
                Some(Pr {
                    number: l.pull_request_id,
                    url: at.pr_url(l.pull_request_id)?,
                    title: l.title.unwrap_or_default(),
                    state,
                    checks: None,
                    conflicts: matches!(state, PrState::Open | PrState::Draft) && l.merge_status.as_deref() == Some("conflicts"),
                    // A reviewer's vote: -5 waiting for the author, -10 rejected.
                    waiting: l.reviewers.iter().flatten().any(|r| r["vote"].as_i64().is_some_and(|v| v < 0)).then_some(Waiting::ChangesRequested),
                    branch: l.source_ref_name.strip_prefix("refs/heads/")?.to_string(),
                    fork: l.fork_source.is_some(),
                })
            })
            .collect(),
    )
}

/// The one to show for `branch`: from this repository before a fork's, a running one before a
/// finished one, then the newest.
pub(super) fn pick<'a>(prs: &'a [Pr], branch: &str) -> Option<&'a Pr> {
    if SHARED_BRANCHES.contains(&branch) {
        return None;
    }
    prs.iter().filter(|p| p.branch == branch).max_by_key(|p| (!p.fork, matches!(p.state, PrState::Open | PrState::Draft), p.number))
}

struct Repo {
    prs: Vec<Pr>,
    at: Instant,
    /// Why the last listing failed.
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct PrCache {
    /// Each folder's checkout, None outside a repository.
    roots: HashMap<String, Option<String>>,
    repos: HashMap<String, Repo>,
    busy: bool,
}

impl PrCache {
    pub fn get(&self, dir: &str, branch: &str) -> Option<&Pr> {
        let root = self.roots.get(dir)?.as_ref()?;
        pick(&self.repos.get(root)?.prs, branch)
    }

    /// The repository to ask next: one never asked, else the one that has been due the longest.
    fn due(&self, dirs: &HashSet<String>, now: Instant) -> Option<String> {
        let mut roots: Vec<&String> = dirs.iter().filter_map(|d| self.roots.get(d)?.as_ref()).collect();
        roots.sort();
        if let Some(new) = roots.iter().find(|r| !self.repos.contains_key(**r)) {
            return Some((*new).clone());
        }
        roots
            .into_iter()
            .filter_map(|r| {
                let repo = &self.repos[r];
                let wait = if repo.error.is_some() { RETRY } else { REFRESH };
                now.duration_since(repo.at).checked_sub(wait).map(|over| (over, r))
            })
            .max_by_key(|(over, _)| *over)
            .map(|(_, r)| r.clone())
    }

    /// Keeps what was listed; after a failure the last good list stays, and a new reason is logged.
    fn store(&mut self, root: String, found: Result<Vec<Pr>, String>, now: Instant) -> bool {
        let repo = self.repos.entry(root.clone()).or_insert_with(|| Repo { prs: Vec::new(), at: now, error: None });
        repo.at = now;
        match found {
            Ok(prs) => {
                repo.error = None;
                let changed = prs != repo.prs;
                repo.prs = prs;
                changed
            }
            Err(e) => {
                if repo.error.as_ref() != Some(&e) {
                    winfer_backend::diagnostics::warn("pull requests", &format!("none shown for {root}: {e}"));
                }
                repo.error = Some(e);
                false
            }
        }
    }
}

/// `WINFER_NATIVE_PR_DEMO=1` (debug builds): every row shows a made-up pull request, cycling
/// through open/draft and passed/running/failed checks, to check the links' look without GitHub.
pub(super) fn demo_pr(row: &str) -> Option<Pr> {
    if !cfg!(debug_assertions) || std::env::var_os("WINFER_NATIVE_PR_DEMO").is_none() {
        return None;
    }
    let n = row.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    let checks = [Some(Checks::Passed), Some(Checks::Running), Some(Checks::Failed), None][(n % 4) as usize];
    let state = [PrState::Draft, PrState::Open, PrState::Open, PrState::Merged][(n / 4 % 4) as usize];
    let waiting = (n % 4 == 1).then_some(Waiting::Comments);
    Some(Pr { number: 400 + n % 100, url: "https://github.com/".into(), title: "Demo".into(), state, checks, conflicts: false, waiting, branch: String::new(), fork: false })
}

/// `WINFER_NATIVE_PR_DEMO=1` (debug builds): made-up pull requests from `branches`, for the
/// Branches page's look without GitHub: open, draft, merged and closed in turn.
pub(super) fn demo_prs(branches: &[&str]) -> Option<Vec<Pr>> {
    if !cfg!(debug_assertions) || std::env::var_os("WINFER_NATIVE_PR_DEMO").is_none() {
        return None;
    }
    let states = [PrState::Open, PrState::Draft, PrState::Open, PrState::Merged, PrState::Closed];
    let checks = [Some(Checks::Passed), None, Some(Checks::Failed), None, None];
    Some(
        branches
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let title = b.rsplit('/').next().unwrap_or(b).replace('-', " ");
                let mut chars = title.chars();
                let title: String = chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or_default();
                Pr { number: 412 - i as u64 * 7, url: "https://github.com/".into(), title, state: states[i % 5], checks: checks[i % 5], conflicts: false, waiting: (i % 5 == 0).then_some(Waiting::ChangesRequested), branch: b.to_string(), fork: false }
            })
            .collect(),
    )
}

/// Where a pane works and on which branches, when that is on this machine. In a worktree that is
/// the branch checked out there now (agents rename theirs, or switch to another, before they open a
/// pull request), then the one it was made with.
fn pane_targets(p: &Pane, heads: &HashMap<String, Option<String>>) -> Vec<(String, String)> {
    if p.remote.is_some() {
        return Vec::new();
    }
    let head = |dir: &str| heads.get(dir).cloned().flatten();
    match &p.worktree {
        Some(w) => {
            let now = head(&w.path).filter(|b| *b != w.branch);
            now.into_iter().chain([w.branch.clone()]).map(|b| (w.repo.clone(), b)).collect()
        }
        None => head(&p.cwd).map(|b| (p.cwd.clone(), b)).into_iter().collect(),
    }
}

/// The folders worth asking about: a thread there is on a branch of its own.
fn wanted_dirs(s: &AppState, heads: &HashMap<String, Option<String>>) -> HashSet<String> {
    s.workspaces
        .iter()
        .filter(|w| w.remote.is_none() && !w.is_no_project())
        .flat_map(|w| {
            let root = heads.get(&w.root_dir).cloned().flatten().map(|b| (w.root_dir.clone(), b));
            w.panes.iter().filter(|p| !p.archived).flat_map(|p| pane_targets(p, heads)).chain(root)
        })
        .filter(|(dir, branch)| !dir.is_empty() && !SHARED_BRANCHES.contains(&branch.as_str()))
        .map(|(dir, _)| dir)
        .collect()
}

/// The (folder, branch) pairs a row may show a pull request of, its agents' own worktrees first.
/// A thread of another machine or without a project has none.
pub(super) fn pr_targets(s: &AppState, item: &ThreadItem, heads: &HashMap<String, Option<String>>) -> Vec<(String, String)> {
    if item.remote_machine.is_some() || item.is_no_project() {
        return Vec::new();
    }
    let mut panes: Vec<&Pane> = match &item.kind {
        ThreadKind::Pane { pane_id, .. } => s.pane(pane_id).into_iter().collect(),
        ThreadKind::Task { .. } => item.sub_threads.iter().filter_map(|t| s.pane(&t.pane_id)).collect(),
    };
    panes.sort_by_key(|p| p.worktree.is_none());
    let mut out: Vec<(String, String)> = panes.into_iter().flat_map(|p| pane_targets(p, heads)).collect();
    // A running task with no agents yet works in its project's folder. A finished one doesn't:
    // whatever is checked out there now isn't its own.
    if out.is_empty()
        && matches!(&item.kind, ThreadKind::Task { stage, .. } if stage.open())
        && let Some(w) = item.workspace_id.as_deref().and_then(|id| s.workspaces.iter().find(|w| w.id == id && w.remote.is_none()))
        && let Some(branch) = heads.get(&w.root_dir).cloned().flatten()
    {
        out.push((w.root_dir.clone(), branch));
    }
    out
}

/// The pull requests of the repository `root` is a checkout of, or why they can't be listed. Blocks.
pub(super) fn list(root: &str) -> Result<Vec<Pr>, String> {
    match remote_url(root).as_deref().and_then(azure_repo) {
        Some(at) => list_azure(root, &at),
        None => list_github(root),
    }
}

/// Where `origin` points, else the first remote there is.
pub(super) fn remote_url(root: &str) -> Option<String> {
    let git = |args: &[&str]| winfer_backend::worktree::git_with_timeout(std::path::Path::new(root), args, GH_TIMEOUT).ok();
    git(&["remote", "get-url", "origin"]).or_else(|| git(&["remote", "get-url", git(&["remote"])?.lines().next()?]))
}

/// Asks GitHub's `gh` about the project in `root`. Blocks.
pub(super) fn github(root: &str, args: &[&str]) -> Result<String, String> {
    run(root, "gh", args, &[("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1")], GH_TIMEOUT)
}

/// `gh pr list`, then the open ones' checks, conflicts and reviews (asked apart: a list with every
/// check of 200 pull requests is slow and big, and without them the links still show), then their
/// comments.
fn list_github(root: &str) -> Result<Vec<Pr>, String> {
    let gh = |args: &[&str]| github(root, args);
    let listed = gh(&["pr", "list", "--state", "all", "--limit", "200", "--json", "number,url,title,state,isDraft,headRefName,isCrossRepository"])?;
    let mut prs = parse_prs(&listed).ok_or("gh printed no list of pull requests")?;
    let Some(host) = prs.iter().find(|p| p.running()).and_then(|p| url::Url::parse(&p.url).ok()?.host_str().map(str::to_string)) else { return Ok(prs) };
    let checked = gh(&["pr", "list", "--state", "open", "--limit", "100", "--json", "number,statusCheckRollup,mergeable,reviewDecision"]).ok().as_deref().and_then(parse_checks).unwrap_or_default();
    // `gh` fills `{owner}` and `{repo}` from the checkout, but not the host.
    let query = format!("query={COMMENTS_QUERY}");
    let comments = gh(&["api", "graphql", "--hostname", &host, "-f", &query, "-F", "owner={owner}", "-F", "name={repo}"]).ok().as_deref().and_then(parse_comments).unwrap_or_default();
    for pr in prs.iter_mut().filter(|p| p.running()) {
        let found = checked.get(&pr.number);
        let review = found.and_then(|c| c.review_decision.as_deref());
        pr.checks = found.and_then(|c| rollup(&c.status_check_rollup));
        pr.conflicts = found.is_some_and(|c| c.mergeable == "CONFLICTING");
        pr.waiting = if review == Some("CHANGES_REQUESTED") {
            Some(Waiting::ChangesRequested)
        } else {
            // A remark under an approved one asks for nothing.
            comments.get(&pr.number).filter(|&&thread| thread || review != Some("APPROVED")).map(|_| Waiting::Comments)
        };
    }
    Ok(prs)
}

/// `az repos pr list` (its azure-devops extension). Without checks: `az` tells those only one pull
/// request at a time.
fn list_azure(root: &str, at: &AzureRepo) -> Result<Vec<Pr>, String> {
    // `--name=value`: no name can pass for an option.
    let (org, project, repo) = (format!("--organization={}", at.org_url()), format!("--project={}", at.project), format!("--repository={}", at.repo));
    let args = ["repos", "pr", "list", "--status", "all", "--top", "200", "--detect", "false", "--output", "json", "--only-show-errors", &org, &project, &repo];
    // Without the extension it fails and says so, rather than installing it unasked.
    let listed = run(root, "az", &args, &[("AZURE_EXTENSION_USE_DYNAMIC_INSTALL", "no")], AZ_TIMEOUT)?;
    parse_azure_prs(&listed, at).ok_or_else(|| "az printed no list of pull requests".into())
}

/// Reads a child's pipe to its end on a thread of its own: a long list would fill the pipe and the
/// child never exit.
fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut out);
        }
        out
    })
}

/// A program's output as text. `az` on Windows prints in the system's code page, not UTF-8: read
/// as Latin-1 then, which gets Western European titles right.
fn text(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}

/// Runs `program` from the login PATH in `root` and returns what it printed, or why there's
/// nothing. Blocks.
pub(super) fn run(root: &str, program: &str, args: &[&str], env: &[(&str, &str)], timeout: Duration) -> Result<String, String> {
    let path = winfer_backend::env::find_command(program).ok_or_else(|| format!("{program} isn't installed or not on the PATH"))?;
    let mut cmd = std::process::Command::new(path);
    cmd.args(args)
        .current_dir(root)
        .envs(winfer_backend::env::login_env())
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    winfer_backend::env::no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("couldn't run {program}: {e}"))?;
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| format!("couldn't run {program}: {e}"))? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} took longer than {}s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if status.success() {
        return Ok(text(out.join().unwrap_or_default()));
    }
    let said = text(err.join().unwrap_or_default());
    let said: String = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    Err(format!("{program} failed ({status}): {said}"))
}

impl Root {
    /// The pull request a paired phone shows for a pane (`Pane.pr`, feature `pr`).
    pub(super) fn pane_pr_json(&self, pane: &Pane) -> Option<serde_json::Value> {
        let pr = match demo_pr(&pane.id) {
            Some(pr) => pr,
            None => {
                let targets = pane_targets(pane, &self.sidebar.heads);
                targets.iter().find_map(|(dir, branch)| self.sidebar.prs.get(dir, branch))?.clone()
            }
        };
        Some(serde_json::json!({
            "number": pr.number, "title": pr.title, "url": pr.url, "state": pr.state.word(),
            "checks": pr.checks.map(|c| match c { Checks::Passed => "passed", Checks::Running => "running", Checks::Failed => "failed" }),
        }))
    }

    /// Once a second, while the sidebar shows: finds new folders' checkouts, else asks about the
    /// one repository that is due.
    pub(super) fn tick_prs(&mut self, cx: &mut Context<Self>) {
        // A connected phone shows them too (its thread rows and headers).
        if self.sidebar.prs.busy || !(self.state.read(cx).sidebar_open || super::mobile_panel::any_phone()) {
            return;
        }
        let dirs = wanted_dirs(self.state.read(cx), &self.sidebar.heads);
        let unknown: Vec<String> = dirs.iter().filter(|d| !self.sidebar.prs.roots.contains_key(*d)).cloned().collect();
        let next = unknown.is_empty().then(|| self.sidebar.prs.due(&dirs, Instant::now())).flatten();
        if unknown.is_empty() && next.is_none() {
            return;
        }
        self.sidebar.prs.busy = true;
        cx.spawn(async move |this, cx| {
            if let Some(root) = next {
                let ask = root.clone();
                let found = cx.background_executor().spawn(async move { list(&ask) }).await;
                let _ = this.update(cx, |this, cx| {
                    this.sidebar.prs.busy = false;
                    if this.sidebar.prs.store(root, found, Instant::now()) {
                        cx.notify();
                    }
                });
            } else {
                let find = async move { unknown.into_iter().map(|d| { let root = winfer_core::folders::repo_root(&d).map(|r| r.display().to_string()); (d, root) }).collect::<Vec<_>>() };
                let found = cx.background_executor().spawn(find).await;
                let _ = this.update(cx, |this, _| {
                    this.sidebar.prs.busy = false;
                    this.sidebar.prs.roots.extend(found);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = r#"[
        {"number":7,"url":"https://github.com/o/r/pull/7","title":"Old try","state":"CLOSED","isDraft":false,"headRefName":"feat/x","isCrossRepository":false},
        {"number":9,"url":"https://github.com/o/r/pull/9","title":"Do x","state":"OPEN","isDraft":true,"headRefName":"feat/x","isCrossRepository":false},
        {"number":12,"url":"https://github.com/o/r/pull/12","title":"A fork's","state":"OPEN","isDraft":false,"headRefName":"feat/x","isCrossRepository":true},
        {"number":3,"url":"https://github.com/o/r/pull/3","title":"Landed","state":"MERGED","headRefName":"feat/done"},
        {"number":4,"url":"https://github.com/o/r/pull/4","title":"From a fork's main","state":"OPEN","headRefName":"main","isCrossRepository":true},
        {"number":5,"url":"javascript:alert(1)","title":"Not a link","state":"OPEN","headRefName":"feat/bad"}
    ]"#;

    #[::core::prelude::v1::test]
    fn a_branch_shows_its_own_running_pull_request_and_shared_branches_none() {
        let prs = parse_prs(LISTED).unwrap();
        let shown = |b| pick(&prs, b).map(|p| (p.number, p.state));
        assert_eq!(shown("feat/x"), Some((9, PrState::Draft)), "ours and running, before an older closed one and a fork's");
        assert_eq!(shown("feat/done"), Some((3, PrState::Merged)));
        assert_eq!(shown("main"), None);
        assert_eq!(shown("feat/none"), None);
        assert_eq!(shown("feat/bad"), None, "only web links are kept");
        assert_eq!(parse_prs("gh: not signed in"), None);
    }

    #[::core::prelude::v1::test]
    fn checks_sum_up_to_failed_else_running_else_passed() {
        let checks = parse_checks(r#"[
            {"number":1,"statusCheckRollup":[{"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},{"__typename":"StatusContext","state":"SUCCESS"},{"status":"COMPLETED","conclusion":"SKIPPED"}]},
            {"number":2,"statusCheckRollup":[{"status":"IN_PROGRESS","conclusion":""},{"status":"COMPLETED","conclusion":"SUCCESS"}]},
            {"number":3,"statusCheckRollup":[{"status":"IN_PROGRESS"},{"status":"COMPLETED","conclusion":"FAILURE"}]},
            {"number":4,"statusCheckRollup":[{"__typename":"StatusContext","state":"PENDING"}]},
            {"number":5,"statusCheckRollup":[{"__typename":"StatusContext","state":"ERROR"}]},
            {"number":6,"statusCheckRollup":[]},
            {"number":7}
        ]"#).unwrap();
        let sum = |n| rollup(&checks[&n].status_check_rollup);
        assert_eq!(sum(1), Some(Checks::Passed));
        assert_eq!(sum(2), Some(Checks::Running));
        assert_eq!(sum(3), Some(Checks::Failed));
        assert_eq!(sum(4), Some(Checks::Running));
        assert_eq!(sum(5), Some(Checks::Failed));
        assert_eq!(sum(6), None, "no checks");
        assert_eq!(sum(7), None);
        assert!(parse_checks("gh: not signed in").is_none());
    }

    #[::core::prelude::v1::test]
    fn the_colour_says_merged_blocked_or_waiting_on_the_author() {
        let mut pr = parse_prs(LISTED).unwrap().remove(1);
        assert_eq!(pr.tone(), Tone::Plain);
        pr.waiting = Some(Waiting::Comments);
        assert_eq!(pr.tone(), Tone::Waiting);
        pr.conflicts = true;
        assert_eq!(pr.tone(), Tone::Blocked, "before waiting");
        assert_eq!(pr.notes(), ["merge conflicts", "unanswered comments"]);
        pr.state = PrState::Merged;
        assert_eq!(pr.tone(), Tone::Merged);
        assert!(pr.notes().is_empty());
    }

    #[::core::prelude::v1::test]
    fn comments_wait_on_the_author_until_answered_or_resolved() {
        let by = |login: &str, kind: &str| serde_json::json!({ "nodes": [{ "author": { "login": login, "__typename": kind } }] });
        let pr = |number: u64, last: serde_json::Value, threads: Vec<(bool, &str)>| {
            let threads: Vec<_> = threads.into_iter().map(|(resolved, who)| serde_json::json!({ "isResolved": resolved, "comments": by(who, "User") })).collect();
            serde_json::json!({ "number": number, "author": { "login": "me" }, "comments": last, "reviewThreads": { "nodes": threads } })
        };
        let nodes = [
            pr(1, by("me", "User"), vec![(false, "rev")]),
            pr(2, by("rev", "User"), vec![(true, "rev"), (false, "me")]),
            pr(3, by("ci", "Bot"), vec![(true, "rev")]),
        ];
        let answer = serde_json::json!({ "data": { "repository": { "pullRequests": { "nodes": nodes } } } });
        assert_eq!(parse_comments(&answer.to_string()), Some(HashMap::from([(1, true), (2, false)])));
        assert_eq!(parse_comments("gh: not signed in"), None);
    }

    #[::core::prelude::v1::test]
    fn repositories_are_asked_once_then_when_stale_and_failures_wait_longer() {
        let mut cache = PrCache::default();
        cache.roots.insert("/a/sub".into(), Some("/a".into()));
        cache.roots.insert("/b".into(), Some("/b".into()));
        cache.roots.insert("/plain".into(), None);
        let dirs: HashSet<String> = ["/a/sub", "/b", "/plain"].map(String::from).into();
        let start = Instant::now();
        assert_eq!(cache.due(&dirs, start).as_deref(), Some("/a"));
        assert!(cache.store("/a".into(), Ok(parse_prs(LISTED).unwrap()), start));
        assert_eq!(cache.due(&dirs, start).as_deref(), Some("/b"));
        assert!(!cache.store("/b".into(), Err("offline".into()), start), "nothing to redraw");
        assert_eq!(cache.due(&dirs, start + Duration::from_secs(5)), None);
        assert_eq!(cache.due(&dirs, start + REFRESH).as_deref(), Some("/a"));
        assert_eq!(cache.get("/a/sub", "feat/done").map(|p| p.number), Some(3));
        assert_eq!(cache.get("/plain", "feat/done"), None);
        // A failed refresh keeps the last list and backs off.
        cache.store("/a".into(), Err("offline".into()), start + REFRESH);
        assert_eq!(cache.get("/a/sub", "feat/done").map(|p| p.number), Some(3));
        assert_eq!(cache.due(&dirs, start + REFRESH * 2), None);
        assert!(cache.due(&dirs, start + REFRESH + RETRY).is_some());
    }

    #[::core::prelude::v1::test]
    fn only_local_threads_on_a_branch_of_their_own_are_looked_up() {
        let mut s = AppState::new();
        let ws = s.create_workspace("api", "/tmp/winfer-pr-api");
        let on_root = s.add_pane("shell", crate::model::AddPane { workspace_id: Some(ws.clone()), worktree: Some(false), ..Default::default() });
        let cwd = s.pane(&on_root).unwrap().cwd.clone();
        let heads = |branch: &str| HashMap::from([(cwd.clone(), Some(branch.to_string())), ("/tmp/winfer-pr-api".to_string(), Some(branch.to_string()))]);
        assert!(wanted_dirs(&s, &heads("main")).is_empty());
        assert!(wanted_dirs(&s, &heads("feat/x")).contains(&cwd));
        assert!(wanted_dirs(&s, &HashMap::new()).is_empty(), "not a repository, or not read yet");
        let pane = s.pane(&on_root).unwrap();
        assert_eq!(pane_targets(pane, &heads("feat/x")), [(cwd.clone(), "feat/x".into())]);
    }

    #[::core::prelude::v1::test]
    fn a_worktree_thread_is_looked_up_by_the_branch_checked_out_there_now() {
        let mut s = AppState::new();
        let ws = s.create_workspace("api", "/r");
        let info = crate::model::WorktreeInfo { repo: "/r".into(), path: "/wt/api-1".into(), branch: "agent/api-1".into(), base: "main".into() };
        let id = s.add_pane("shell", crate::model::AddPane { workspace_id: Some(ws), existing_worktree: Some(info), ..Default::default() });
        let pane = s.pane(&id).unwrap();
        let target = |b: &str| ("/r".to_string(), b.to_string());
        let heads = |b: Option<&str>| HashMap::from([("/wt/api-1".to_string(), b.map(str::to_string))]);
        assert_eq!(pane_targets(pane, &heads(Some("feature/login"))), [target("feature/login"), target("agent/api-1")]);
        assert_eq!(pane_targets(pane, &heads(Some("agent/api-1"))), [target("agent/api-1")]);
        assert_eq!(pane_targets(pane, &heads(None)), [target("agent/api-1")], "its folder is gone");
        assert_eq!(pane_targets(pane, &HashMap::new()), [target("agent/api-1")], "not read yet");
    }

    #[::core::prelude::v1::test]
    fn azure_remotes_are_told_from_others() {
        let at = |org: &str, project: &str, repo: &str| Some(AzureRepo { org: org.into(), project: project.into(), repo: repo.into() });
        for (remote, want) in [
            ("https://contoso@dev.azure.com/contoso/My%20Shop/_git/web", at("contoso", "My Shop", "web")),
            ("https://dev.azure.com/contoso/_git/web", at("contoso", "web", "web")),
            ("git@ssh.dev.azure.com:v3/contoso/My%20Shop/web", at("contoso", "My Shop", "web")),
            ("https://contoso.visualstudio.com/DefaultCollection/Shop/_git/web", at("contoso", "Shop", "web")),
            ("https://contoso.visualstudio.com/Shop/_git/_optimized/web", at("contoso", "Shop", "web")),
            ("contoso@vs-ssh.visualstudio.com:v3/contoso/Shop/web", at("contoso", "Shop", "web")),
            ("https://github.com/o/r.git", None),
            ("git@github.com:o/r.git", None),
            ("https://dev.azure.com.evil.example/contoso/Shop/_git/web", None),
            ("C:\\repos\\web.git", None),
            ("../web", None),
        ] {
            assert_eq!(azure_repo(remote), want, "{remote}");
        }
    }

    #[::core::prelude::v1::test]
    fn azure_pull_requests_are_read_and_linked_to_their_page() {
        let at = AzureRepo { org: "contoso".into(), project: "My Shop".into(), repo: "web".into() };
        let prs = parse_azure_prs(r#"[
            {"pullRequestId":31,"status":"active","isDraft":true,"title":"Login","sourceRefName":"refs/heads/feature/login","forkSource":null,"url":"https://dev.azure.com/contoso/_apis/git/repositories/x/pullRequests/31"},
            {"pullRequestId":30,"status":"completed","title":"Landed","sourceRefName":"refs/heads/feature/done"},
            {"pullRequestId":29,"status":"abandoned","title":"Old try","sourceRefName":"refs/heads/feature/login"},
            {"pullRequestId":28,"status":"active","isDraft":false,"title":"Cart","sourceRefName":"refs/heads/feature/cart"}
        ]"#, &at).unwrap();
        let shown = |b| pick(&prs, b).map(|p| (p.number, p.state));
        assert_eq!(shown("feature/login"), Some((31, PrState::Draft)));
        assert_eq!(shown("feature/done"), Some((30, PrState::Merged)));
        assert_eq!(shown("feature/cart"), Some((28, PrState::Open)));
        assert_eq!(prs[0].url, "https://dev.azure.com/contoso/My%20Shop/_git/web/pullrequest/31");
        assert_eq!(parse_azure_prs("ERROR: Please run 'az login'", &at), None);
    }

    #[::core::prelude::v1::test]
    fn a_failed_listing_says_why() {
        let dir = std::env::temp_dir().display().to_string();
        let run = |program: &str, args: &[&str]| run(&dir, program, args, &[], GH_TIMEOUT);
        assert!(run("git", &["--version"]).unwrap().starts_with("git version"));
        assert_eq!(run("winfer-no-such-program", &[]).unwrap_err(), "winfer-no-such-program isn't installed or not on the PATH");
        let failed = run("git", &["no-such-command"]).unwrap_err();
        assert!(failed.starts_with("git failed") && failed.contains("no-such-command"), "{failed}");
    }

    #[::core::prelude::v1::test]
    fn output_that_is_not_utf8_is_still_read() {
        assert_eq!(text("Größe".into()), "Größe");
        assert_eq!(text(b"Gr\xf6\xdfe".to_vec()), "Größe");
    }
}
