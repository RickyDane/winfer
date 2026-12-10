//! The pull request of a thread's branch, shown on its sidebar row. `gh pr list` once per local
//! repository that has a thread on a branch of its own, off the UI thread, one at a time, and kept
//! for a few minutes. No `gh`, not signed in, not a GitHub remote: nothing is shown.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::threads::{ThreadItem, ThreadKind};
use super::*;
use crate::model::{AppState, Pane};

/// How long a repository's list is good for.
const REFRESH: Duration = Duration::from_secs(120);
/// After a failure (offline, signed out, not GitHub), the wait before asking again.
const RETRY: Duration = Duration::from_secs(600);
const TIMEOUT: Duration = Duration::from_secs(20);
/// Branches nobody opens a pull request from: a fork's `main` must not mark a thread on ours.
const SHARED_BRANCHES: [&str; 3] = ["main", "master", "develop"];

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Checked {
    number: u64,
    #[serde(default)]
    status_check_rollup: Vec<serde_json::Value>,
}

/// What `gh pr list --json number,statusCheckRollup` printed: each pull request's checks.
fn parse_checks(json: &str) -> Option<HashMap<u64, Checks>> {
    let listed: Vec<Checked> = serde_json::from_str(json).ok()?;
    Some(listed.into_iter().filter_map(|l| Some((l.number, rollup(&l.status_check_rollup)?))).collect())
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
    branch: String,
    /// Opened from a fork.
    fork: bool,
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
                Pr { number: l.number, url: l.url, title: l.title, state, checks: None, branch: l.head_ref_name, fork: l.is_cross_repository }
            })
            .collect(),
    )
}

/// The one to show for `branch`: from this repository before a fork's, a running one before a
/// finished one, then the newest.
fn pick<'a>(prs: &'a [Pr], branch: &str) -> Option<&'a Pr> {
    if SHARED_BRANCHES.contains(&branch) {
        return None;
    }
    prs.iter().filter(|p| p.branch == branch).max_by_key(|p| (!p.fork, matches!(p.state, PrState::Open | PrState::Draft), p.number))
}

struct Repo {
    prs: Vec<Pr>,
    at: Instant,
    failed: bool,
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
                let wait = if repo.failed { RETRY } else { REFRESH };
                now.duration_since(repo.at).checked_sub(wait).map(|over| (over, r))
            })
            .max_by_key(|(over, _)| *over)
            .map(|(_, r)| r.clone())
    }

    /// Keeps what was listed; after a failure the last good list stays.
    fn store(&mut self, root: String, found: Option<Vec<Pr>>, now: Instant) -> bool {
        let repo = self.repos.entry(root).or_insert_with(|| Repo { prs: Vec::new(), at: now, failed: false });
        repo.at = now;
        repo.failed = found.is_none();
        match found {
            Some(prs) if prs != repo.prs => {
                repo.prs = prs;
                true
            }
            _ => false,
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
    let state = if n % 3 == 0 { PrState::Draft } else { PrState::Open };
    Some(Pr { number: 400 + n % 100, url: "https://github.com/".into(), title: "Demo".into(), state, checks, branch: String::new(), fork: false })
}

/// Where a pane works and on which branch, when that is on this machine.
fn pane_target(p: &Pane, heads: &HashMap<String, Option<String>>) -> Option<(String, String)> {
    if p.remote.is_some() {
        return None;
    }
    match &p.worktree {
        Some(w) => Some((w.repo.clone(), w.branch.clone())),
        None => Some((p.cwd.clone(), heads.get(&p.cwd)?.clone()?)),
    }
}

/// The folders worth asking about: a thread there is on a branch of its own.
fn wanted_dirs(s: &AppState, heads: &HashMap<String, Option<String>>) -> HashSet<String> {
    s.workspaces
        .iter()
        .filter(|w| w.remote.is_none() && !w.is_no_project())
        .flat_map(|w| {
            let root = heads.get(&w.root_dir).cloned().flatten().map(|b| (w.root_dir.clone(), b));
            w.panes.iter().filter(|p| !p.archived).filter_map(|p| pane_target(p, heads)).chain(root)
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
    let mut out: Vec<(String, String)> = panes.into_iter().filter_map(|p| pane_target(p, heads)).collect();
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

/// `gh pr list` in `root`, then the open ones' checks (asked apart: a list with every check of
/// 200 pull requests is slow and big, and without checks the links still show); None when there's
/// no `gh`, it fails or takes too long. Blocks.
fn list(root: &str) -> Option<Vec<Pr>> {
    let mut prs = parse_prs(&gh(root, &["pr", "list", "--state", "all", "--limit", "200", "--json", "number,url,title,state,isDraft,headRefName,isCrossRepository"])?)?;
    if prs.iter().any(|p| matches!(p.state, PrState::Open | PrState::Draft))
        && let Some(checks) = gh(root, &["pr", "list", "--state", "open", "--limit", "100", "--json", "number,statusCheckRollup"]).as_deref().and_then(parse_checks)
    {
        for pr in &mut prs {
            pr.checks = checks.get(&pr.number).copied();
        }
    }
    Some(prs)
}

/// Runs `gh` with `args` in `root` and returns what it printed; None when there's no `gh`, it
/// fails or takes too long. Blocks.
fn gh(root: &str, args: &[&str]) -> Option<String> {
    let gh = winfer_backend::env::find_command("gh")?;
    let mut cmd = std::process::Command::new(gh);
    cmd.args(args)
        .current_dir(root)
        .envs(winfer_backend::env::login_env())
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    winfer_backend::env::no_window(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    // Drained while waiting: a long list would fill the pipe and never exit.
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        out.read_to_string(&mut text).map(|_| text)
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = reader.join().ok()?.ok()?;
    status.success().then_some(text)
}

impl Root {
    /// The pull request a paired phone shows for a pane (`Pane.pr`, feature `pr`).
    pub(super) fn pane_pr_json(&self, pane: &Pane) -> Option<serde_json::Value> {
        let pr = match demo_pr(&pane.id) {
            Some(pr) => pr,
            None => {
                let (dir, branch) = pane_target(pane, &self.sidebar.heads)?;
                self.sidebar.prs.get(&dir, &branch)?.clone()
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
        assert_eq!(checks.get(&1), Some(&Checks::Passed));
        assert_eq!(checks.get(&2), Some(&Checks::Running));
        assert_eq!(checks.get(&3), Some(&Checks::Failed));
        assert_eq!(checks.get(&4), Some(&Checks::Running));
        assert_eq!(checks.get(&5), Some(&Checks::Failed));
        assert_eq!(checks.get(&6), None, "no checks, no colour");
        assert_eq!(checks.get(&7), None);
        assert_eq!(parse_checks("gh: not signed in"), None);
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
        assert!(cache.store("/a".into(), parse_prs(LISTED), start));
        assert_eq!(cache.due(&dirs, start).as_deref(), Some("/b"));
        assert!(!cache.store("/b".into(), None, start), "nothing to redraw");
        assert_eq!(cache.due(&dirs, start + Duration::from_secs(5)), None);
        assert_eq!(cache.due(&dirs, start + REFRESH).as_deref(), Some("/a"));
        assert_eq!(cache.get("/a/sub", "feat/done").map(|p| p.number), Some(3));
        assert_eq!(cache.get("/plain", "feat/done"), None);
        // A failed refresh keeps the last list and backs off.
        cache.store("/a".into(), None, start + REFRESH);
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
        assert_eq!(pane_target(pane, &heads("feat/x")), Some((cwd.clone(), "feat/x".into())));
    }
}
