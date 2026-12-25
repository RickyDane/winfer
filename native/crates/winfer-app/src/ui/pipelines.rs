//! A repository's pipeline runs, for the Git page: GitHub Actions through `gh`, Azure Pipelines
//! through `az` (its azure-devops extension). An Azure DevOps remote has only the latter; one on
//! GitHub can be built by both, so the checks on its latest commits are asked for the Azure project
//! behind them. Everything here blocks: call it off the UI thread.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use winfer_core::usage_auth::parse_rfc3339_ms;

use super::pull_requests::{AZ_TIMEOUT, AzureRepo, GH_TIMEOUT, SHARED_BRANCHES, azure_repo, remote_url, run};

/// The newest runs asked for, per provider.
const LIMIT: &str = "100";
/// Pipelines of one repository whose runs are asked for (they go on a command line).
const MAX_PIPELINES: usize = 100;
/// Which Azure projects build a repository on GitHub hardly ever changes.
const AZURE_KNOWN: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    /// Waiting for a runner.
    Queued,
    Running,
    /// Waiting for someone to approve it.
    Approval,
    Passed,
    /// Azure's "partially succeeded": something in it failed without failing it.
    Partial,
    Failed,
    Cancelled,
    Skipped,
}

impl Status {
    pub fn word(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Approval => "needs approval",
            Status::Passed => "passed",
            Status::Partial => "partially succeeded",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
            Status::Skipped => "skipped",
        }
    }

    /// It changes by itself soon: worth asking again.
    pub fn live(self) -> bool {
        matches!(self, Status::Queued | Status::Running)
    }

    /// How much it says about a commit when several pipelines ran on it; None: nothing.
    fn weight(self) -> Option<u8> {
        Some(match self {
            Status::Failed => 6,
            Status::Approval => 5,
            Status::Running => 4,
            Status::Queued => 3,
            Status::Partial => 2,
            Status::Cancelled => 1,
            Status::Passed => 0,
            Status::Skipped => return None,
        })
    }
}

/// Who runs it, and what is needed to ask for more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Provider {
    GitHub,
    /// Its organization and project, and the pipeline (definition) a new run is started from.
    Azure { org: String, project: String, pipeline: u64 },
}

impl Provider {
    pub fn name(&self) -> &'static str {
        match self {
            Provider::GitHub => "GitHub Actions",
            Provider::Azure { .. } => "Azure Pipelines",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Run {
    pub provider: Provider,
    pub id: u64,
    /// The workflow or pipeline.
    pub name: String,
    /// As its page shows it: "#344", or Azure's "20261225.2".
    pub number: String,
    /// What it ran for: a commit's or pull request's title. Can be empty.
    pub title: String,
    pub status: Status,
    /// It's over (one that needs approval may or may not be).
    pub done: bool,
    /// What started it: "push", "pull request", "schedule", …
    pub event: String,
    pub branch: String,
    /// What Azure starts it on again ("refs/pull/12/merge"); the branch on GitHub.
    pub git_ref: String,
    pub sha: String,
    /// From a fork: its branch is not this repository's branch of that name.
    pub fork: bool,
    pub url: String,
    pub created_at: Option<u64>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
}

impl Run {
    /// How long it took, or has been running.
    pub fn took(&self, now: u64) -> Option<String> {
        if matches!(self.status, Status::Queued | Status::Skipped | Status::Approval) {
            return None;
        }
        let end = if self.done { self.finished_at? } else { now };
        let secs = end.checked_sub(self.started_at?)? / 1000;
        Some(match secs {
            0..60 => format!("{secs}s"),
            60..3600 => format!("{}m {}s", secs / 60, secs % 60),
            _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
        })
    }

    /// The page with all of the repository's (on Azure: the project's) runs.
    pub fn all_url(&self) -> Option<String> {
        let cut = match self.provider {
            Provider::GitHub => self.url.find("/actions/runs/")? + "/actions".len(),
            Provider::Azure { .. } => self.url.find("/_build/results")? + "/_build".len(),
        };
        Some(self.url[..cut].to_string())
    }
}

/// What a repository's pipelines did lately, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Runs {
    pub runs: Vec<Run>,
    /// Why one provider's runs are missing beside the other's.
    pub missing: Option<String>,
}

impl Runs {
    pub fn live(&self) -> bool {
        self.runs.iter().any(|r| r.status.live())
    }

    /// How `branch` stands: of the pipelines that ran on the newest commit with any, each one's
    /// last run, the worst of them.
    pub fn of_branch(&self, branch: &str) -> Option<&Run> {
        let mine = || self.runs.iter().filter(|r| r.branch == branch && !r.fork && r.status.weight().is_some());
        let newest = mine().max_by_key(|r| r.created_at)?;
        let mut last: Vec<&Run> = Vec::new();
        for r in mine().filter(|r| r.sha == newest.sha) {
            let same = |o: &&mut &Run| o.name == r.name && o.provider.name() == r.provider.name();
            match last.iter_mut().find(same) {
                Some(o) if r.created_at > o.created_at => *o = r,
                Some(_) => {}
                None => last.push(r),
            }
        }
        last.into_iter().max_by_key(|r| (r.status.weight(), r.created_at))
    }
}

fn millis(at: Option<&str>) -> Option<u64> {
    // Never started is year 1 on both.
    at.and_then(parse_rfc3339_ms).and_then(|ms| u64::try_from(ms).ok())
}

// ---- GitHub Actions ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitHubRun {
    database_id: u64,
    number: u64,
    #[serde(default)]
    display_title: String,
    #[serde(default)]
    workflow_name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    event: String,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    head_sha: String,
    created_at: Option<String>,
    started_at: Option<String>,
    updated_at: Option<String>,
    url: String,
}

fn github_status(status: &str, conclusion: &str) -> Status {
    match (status, conclusion) {
        ("completed", "success" | "neutral") => Status::Passed,
        ("completed", "cancelled" | "stale") => Status::Cancelled,
        ("completed", "skipped") => Status::Skipped,
        ("completed", "action_required") | ("waiting", _) => Status::Approval,
        // "failure", "timed_out", "startup_failure".
        ("completed", _) => Status::Failed,
        ("in_progress", _) => Status::Running,
        // "queued", "requested", "pending".
        _ => Status::Queued,
    }
}

/// What `gh run list --json` printed; None when it isn't that.
fn parse_github(json: &str) -> Option<Vec<Run>> {
    let listed: Vec<GitHubRun> = serde_json::from_str(json).ok()?;
    Some(
        listed
            .into_iter()
            // It opens in the browser panel: web addresses only.
            .filter(|r| r.url.starts_with("https://"))
            .map(|r| {
                let branch = r.head_branch.unwrap_or_default();
                let done = r.status == "completed";
                Run {
                    provider: Provider::GitHub,
                    id: r.database_id,
                    name: if r.workflow_name.is_empty() { "Workflow".into() } else { r.workflow_name },
                    number: format!("#{}", r.number),
                    title: r.display_title,
                    status: github_status(&r.status, r.conclusion.as_deref().unwrap_or_default()),
                    done,
                    // `gh run list` doesn't tell forks (see `forked`), but nobody opens a pull
                    // request from our own `main`.
                    fork: r.event.starts_with("pull_request") && SHARED_BRANCHES.contains(&branch.as_str()),
                    event: r.event.replace('_', " "),
                    git_ref: branch.clone(),
                    branch,
                    sha: r.head_sha,
                    url: r.url,
                    created_at: millis(r.created_at.as_deref()),
                    started_at: millis(r.started_at.as_deref()),
                    // GitHub has no end time; a finished run was last updated then.
                    finished_at: millis(r.updated_at.as_deref()).filter(|_| done),
                }
            })
            .collect(),
    )
}

fn gh(root: &str, args: &[&str]) -> Result<String, String> {
    run(root, "gh", args, &[("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1")], GH_TIMEOUT)
}

fn list_github(root: &str) -> Result<Vec<Run>, String> {
    let fields = "databaseId,number,displayTitle,workflowName,status,conclusion,event,headBranch,headSha,createdAt,startedAt,updatedAt,url";
    let listed = gh(root, &["run", "list", "--limit", LIMIT, "--json", fields])?;
    let mut runs = parse_github(&listed).ok_or("gh printed no list of runs")?;
    if runs.iter().any(|r| r.event.starts_with("pull request") && !r.fork) {
        let forks = forked(root, &host_of(&runs));
        for r in runs.iter_mut() {
            r.fork |= forks.contains(&r.id);
        }
    }
    Ok(runs)
}

/// The host `gh` listed `runs` from: `gh api` fills `{owner}` and `{repo}` from the checkout, but
/// not the host.
fn host_of(runs: &[Run]) -> String {
    let host = runs.first().and_then(|r| url::Url::parse(&r.url).ok()?.host_str().map(str::to_string));
    host.unwrap_or_else(|| "github.com".into())
}

/// The newest runs that are a fork's (a deleted one's too); none when that can't be read.
fn forked(root: &str, host: &str) -> HashSet<u64> {
    let path = format!("repos/{{owner}}/{{repo}}/actions/runs?per_page={LIMIT}");
    let pick = ".workflow_runs[] | select(.head_repository.full_name != .repository.full_name) | .id";
    gh(root, &["api", "--hostname", host, &path, "--jq", pick]).map(|ids| ids.lines().filter_map(|l| l.trim().parse().ok()).collect()).unwrap_or_default()
}

// ---- Azure Pipelines ----

/// A project on Azure DevOps, and the repository whose pipelines are meant.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AzureProject {
    org: String,
    project: String,
    /// `--repository` and its type.
    repo: String,
    kind: &'static str,
}

#[derive(Deserialize)]
struct Definition {
    id: u64,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzureRun {
    id: u64,
    #[serde(default)]
    build_number: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    source_branch: Option<String>,
    #[serde(default)]
    source_version: Option<String>,
    #[serde(default)]
    trigger_info: Option<serde_json::Value>,
    definition: Definition,
    queue_time: Option<String>,
    start_time: Option<String>,
    finish_time: Option<String>,
}

fn azure_status(status: &str, result: &str) -> Status {
    match (status, result) {
        ("completed", "succeeded") => Status::Passed,
        ("completed", "partiallySucceeded") => Status::Partial,
        ("completed", "canceled") => Status::Cancelled,
        ("completed", _) => Status::Failed,
        ("inProgress" | "cancelling", _) => Status::Running,
        // "notStarted", "postponed".
        _ => Status::Queued,
    }
}

fn azure_event(reason: &str) -> &str {
    match reason {
        "individualCI" | "batchedCI" => "push",
        "pullRequest" => "pull request",
        "buildCompletion" | "resourceTrigger" => "another pipeline",
        "" | "none" => "",
        other => other,
    }
}

/// What `az pipelines runs list` printed; None when it isn't that.
fn parse_azure(json: &str, org: &str, project: &str) -> Option<Vec<Run>> {
    let listed: Vec<AzureRun> = serde_json::from_str(json).ok()?;
    let mut page = url::Url::parse("https://dev.azure.com").ok()?;
    page.path_segments_mut().ok()?.extend([org, project, "_build", "results"]);
    Some(
        listed
            .into_iter()
            .map(|r| {
                let info = |k: &str| r.trigger_info.as_ref().and_then(|t| t[k].as_str()).filter(|s| !s.is_empty()).map(str::to_string);
                let git_ref = r.source_branch.clone().unwrap_or_default();
                // A pull request is built merged ("refs/pull/12/merge"): its own branch and commit
                // are what the page knows.
                let own = info("pr.sourceBranch").map(|b| b.strip_prefix("refs/heads/").map_or(b.clone(), str::to_string));
                let plain = git_ref.strip_prefix("refs/heads/").or_else(|| git_ref.strip_prefix("refs/")).unwrap_or(&git_ref).to_string();
                let status = r.status.as_deref().unwrap_or_default();
                let mut url = page.clone();
                url.query_pairs_mut().append_pair("buildId", &r.id.to_string());
                Run {
                    provider: Provider::Azure { org: org.into(), project: project.into(), pipeline: r.definition.id },
                    id: r.id,
                    name: if r.definition.name.is_empty() { "Pipeline".into() } else { r.definition.name.clone() },
                    number: r.build_number.clone().unwrap_or_else(|| format!("#{}", r.id)),
                    title: info("pr.title").or_else(|| info("ci.message")).and_then(|t| t.lines().next().map(str::to_string)).unwrap_or_default(),
                    status: azure_status(status, r.result.as_deref().unwrap_or_default()),
                    done: status == "completed",
                    event: azure_event(r.reason.as_deref().unwrap_or_default()).into(),
                    branch: own.unwrap_or(plain),
                    git_ref,
                    sha: info("pr.sourceSha").or_else(|| r.source_version.clone()).unwrap_or_default(),
                    fork: info("pr.isFork").is_some_and(|f| f.eq_ignore_ascii_case("true")),
                    url: url.into(),
                    created_at: millis(r.queue_time.as_deref()),
                    started_at: millis(r.start_time.as_deref()),
                    finished_at: millis(r.finish_time.as_deref()),
                }
            })
            .collect(),
    )
}

/// `az pipelines …` for `org` and `project`. `--name=value`: no name can pass for an option.
fn az(root: &str, org: &str, project: &str, args: &[&str]) -> Result<String, String> {
    let at = AzureRepo { org: org.into(), project: project.into(), repo: String::new() };
    let (org, project) = (format!("--organization={}", at.org_url()), format!("--project={project}"));
    let args: Vec<&str> = ["pipelines"].iter().chain(args).copied().chain(["--detect", "false", "--output", "json", "--only-show-errors", &org, &project]).collect();
    // Without the extension it fails and says so, rather than installing it unasked.
    run(root, "az", &args, &[("AZURE_EXTENSION_USE_DYNAMIC_INSTALL", "no")], AZ_TIMEOUT)
}

/// The repository's pipelines, then their runs: `az` can't list runs by repository.
fn list_azure(root: &str, at: &AzureProject) -> Result<Vec<Run>, String> {
    let repo = format!("--repository={}", at.repo);
    let listed = az(root, &at.org, &at.project, &["list", &repo, "--repository-type", at.kind, "--query-order", "ModifiedDesc"])?;
    let pipelines: Vec<Definition> = serde_json::from_str(&listed).map_err(|_| "az printed no list of pipelines")?;
    if pipelines.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = pipelines.iter().take(MAX_PIPELINES).map(|p| p.id.to_string()).collect();
    let mut args = vec!["runs", "list", "--top", LIMIT, "--query-order", "QueueTimeDesc", "--pipeline-ids"];
    args.extend(ids.iter().map(String::as_str));
    let listed = az(root, &at.org, &at.project, &args)?;
    parse_azure(&listed, &at.org, &at.project).ok_or_else(|| "az printed no list of runs".into())
}

/// The organization and project of an Azure run's page, on dev.azure.com or visualstudio.com.
fn azure_page(url: &str) -> Option<(String, String)> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?.to_lowercase();
    let path: Vec<String> = url.path().split('/').filter(|p| !p.is_empty()).map(crate::ui::viewer::percent_decode).collect();
    let (org, rest) = match host.strip_suffix(".visualstudio.com") {
        Some(org) => (org.to_string(), &path[..]),
        None if host == "dev.azure.com" => (path.first()?.clone(), &path[1..]),
        None => return None,
    };
    let rest = if rest.first().is_some_and(|p| p == "DefaultCollection") { &rest[1..] } else { rest };
    match rest {
        [project, build, ..] if build == "_build" => Some((org, project.clone())),
        _ => None,
    }
}

/// The checks on the default branch's latest commits (the very last may be one Azure skipped).
const CHECKS_QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){nameWithOwner defaultBranchRef{target{... on Commit{history(first:10){nodes{checkSuites(first:30){nodes{app{slug} checkRuns(first:3){nodes{detailsUrl}}}}}}}}}}}";
/// From its answer: the repository's name, then the page of each of Azure Pipelines' checks.
const CHECKS_PICK: &str = ".data.repository | .nameWithOwner, (.defaultBranchRef.target.history.nodes[]?.checkSuites.nodes[]? | select(.app.slug == \"azure-pipelines\") | .checkRuns.nodes[]?.detailsUrl)";

/// The Azure projects in what [`CHECKS_PICK`] printed.
fn parse_checks(out: &str, host: &str) -> Vec<AzureProject> {
    let mut lines = out.lines();
    let name = lines.next().unwrap_or_default().trim();
    let kind = if host == "github.com" { "github" } else { "githubenterprise" };
    let mut found: Vec<AzureProject> = Vec::new();
    for (org, project) in lines.filter_map(azure_page) {
        let at = AzureProject { org, project, repo: name.into(), kind };
        if !found.contains(&at) {
            found.push(at);
        }
    }
    found
}

/// The Azure projects that build a repository on GitHub, as its checks link them; kept for a while.
fn azure_of_github(root: &str, host: &str) -> Vec<AzureProject> {
    static KNOWN: Mutex<Option<HashMap<String, (Instant, Vec<AzureProject>)>>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, found)) = known().as_ref().and_then(|k| k.get(root))
        && at.elapsed() < AZURE_KNOWN
    {
        return found.clone();
    }
    let query = format!("query={CHECKS_QUERY}");
    match gh(root, &["api", "graphql", "--hostname", host, "-f", &query, "-F", "owner={owner}", "-F", "name={repo}", "--jq", CHECKS_PICK]) {
        Ok(out) => {
            let found = parse_checks(&out, host);
            known().get_or_insert_default().insert(root.to_string(), (Instant::now(), found.clone()));
            found
        }
        // Most repositories have none: not worth a line on the page.
        Err(e) => {
            winfer_backend::diagnostics::warn("pipelines", &format!("couldn't look for Azure Pipelines of {root}: {e}"));
            Vec::new()
        }
    }
}

// ---- Both ----

/// The newest runs of the repository `root` is a checkout of, or why they can't be listed.
pub(super) fn list(root: &str) -> Result<Runs, String> {
    if let Some(at) = remote_url(root).as_deref().and_then(azure_repo) {
        let at = AzureProject { org: at.org, project: at.project, repo: at.repo, kind: "tfsgit" };
        return Ok(Runs { runs: list_azure(root, &at)?, missing: None });
    }
    let mut runs = list_github(root)?;
    let mut missing = None;
    for at in azure_of_github(root, &host_of(&runs)) {
        match list_azure(root, &at) {
            Ok(more) => runs.extend(more),
            Err(e) => missing = Some(format!("No Azure Pipelines runs: {e}")),
        }
    }
    runs.sort_by_key(|r| std::cmp::Reverse(r.created_at));
    Ok(Runs { runs, missing })
}

/// What can be asked of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// All of it again. Azure starts a new run on the branch as it is now.
    Again,
    /// Only the failed jobs, and those that need them (GitHub).
    FailedJobs,
    Cancel,
}

impl Action {
    /// What applies to `run` now.
    pub fn of(run: &Run) -> Vec<Action> {
        if !run.done {
            return vec![Action::Cancel];
        }
        match run.provider {
            // Never started: there's nothing to run again.
            _ if run.status == Status::Approval => Vec::new(),
            Provider::GitHub if run.status == Status::Failed || run.status == Status::Cancelled => vec![Action::FailedJobs, Action::Again],
            Provider::Azure { .. } if run.git_ref.is_empty() => Vec::new(),
            _ => vec![Action::Again],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Again => "Run again…",
            Action::FailedJobs => "Run failed jobs again…",
            Action::Cancel => "Cancel run…",
        }
    }

    /// The confirmation: its title, what it says, and its button.
    pub fn prompt(self, run: &Run) -> (String, String, &'static str) {
        let what = format!("{} {}", run.name, run.number);
        let on = if run.branch.is_empty() { String::new() } else { format!(" on {}", run.branch) };
        match self {
            Action::Cancel => (format!("Cancel {what}?"), format!("It stops{on}, for everyone waiting on it."), "Cancel run"),
            Action::FailedJobs => (format!("Run the failed jobs of {what} again?"), format!("They run again on the same commit{on}, with whatever they publish or deploy."), "Run again"),
            Action::Again => {
                let how = match run.provider {
                    Provider::GitHub => format!("All its jobs run again on the same commit{on}"),
                    Provider::Azure { .. } => format!("Azure Pipelines starts a new run{on} as it is now, with the pipeline's default variables and parameters"),
                };
                (format!("Run {what} again?"), format!("{how}, with whatever they publish or deploy."), "Run again")
            }
        }
    }

    /// (while it's asked for, once it was)
    pub fn told(self) -> (&'static str, &'static str) {
        match self {
            Action::Cancel => ("Cancelling", "Asked to cancel"),
            _ => ("Starting", "Started"),
        }
    }

    pub fn perform(self, root: &str, run: &Run) -> Result<(), String> {
        let id = run.id.to_string();
        match (&run.provider, self) {
            (Provider::GitHub, Action::Again) => gh(root, &["run", "rerun", &id]),
            (Provider::GitHub, Action::FailedJobs) => gh(root, &["run", "rerun", &id, "--failed"]),
            (Provider::GitHub, Action::Cancel) => gh(root, &["run", "cancel", &id]),
            (Provider::Azure { org, project, .. }, Action::Cancel) => az(root, org, project, &["build", "cancel", "--build-id", &id]),
            (Provider::Azure { org, project, pipeline }, _) => az(root, org, project, &["run", "--id", &pipeline.to_string(), &format!("--branch={}", run.git_ref)]),
        }
        .map(|_| ())
    }
}

/// `WINFER_NATIVE_PR_DEMO=1` (debug builds): made-up runs on `branches` in every state, for the
/// Git page's look without GitHub or Azure: of the provider `remote` (its URL) is on.
pub(super) fn demo_runs(branches: &[&str], remote: &str, now: u64) -> Option<Runs> {
    if !cfg!(debug_assertions) || std::env::var_os("WINFER_NATIVE_PR_DEMO").is_none() || branches.is_empty() {
        return None;
    }
    let states = [Status::Running, Status::Queued, Status::Failed, Status::Passed, Status::Partial, Status::Approval, Status::Cancelled, Status::Skipped];
    let names = ["build", "tests", "release"];
    let azure = azure_repo(remote).is_some();
    let runs = (0..14usize)
        .map(|i| {
            let status = states[i % states.len()];
            let branch = branches[i % branches.len()].to_string();
            let created = now.saturating_sub(i as u64 * 47 * 60_000 + 95_000);
            let done = !status.live() && status != Status::Approval;
            Run {
                provider: if azure { Provider::Azure { org: "contoso".into(), project: "Shop".into(), pipeline: 7 } } else { Provider::GitHub },
                id: 900 + i as u64,
                name: names[i % names.len()].into(),
                number: if azure { format!("20261225.{i}") } else { format!("#{}", 344 - i) },
                title: format!("Made-up change {}", 14 - i),
                status,
                done,
                event: ["push", "pull request", "schedule"][i % 3].into(),
                git_ref: branch.clone(),
                branch,
                sha: format!("{i:040x}"),
                fork: false,
                url: if azure { "https://dev.azure.com/contoso/Shop/_build/results?buildId=1".into() } else { "https://github.com/o/r/actions/runs/1".into() },
                created_at: Some(created),
                started_at: Some(created + 5_000),
                finished_at: done.then_some(created + 5_000 + i as u64 * 41_000),
            }
        })
        .collect();
    Some(Runs { runs, missing: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_on(branch: &str, name: &str, sha: &str, status: Status, at: u64) -> Run {
        Run {
            provider: Provider::GitHub,
            id: at,
            name: name.into(),
            number: format!("#{at}"),
            title: String::new(),
            status,
            done: !status.live(),
            event: "push".into(),
            branch: branch.into(),
            git_ref: branch.into(),
            sha: sha.into(),
            fork: false,
            url: format!("https://github.com/o/r/actions/runs/{at}"),
            created_at: Some(at),
            started_at: Some(at),
            finished_at: None,
        }
    }

    #[test]
    fn github_runs_are_read() {
        let runs = parse_github(r#"[
            {"conclusion":"","createdAt":"2026-12-25T13:35:33Z","databaseId":51793287521,"displayTitle":"Fix the chat","event":"push","headBranch":"main","headSha":"f3db","number":207,"startedAt":"2026-12-25T13:35:33Z","status":"in_progress","updatedAt":"2026-12-25T13:36:03Z","url":"https://github.com/o/r/actions/runs/51793287521","workflowName":"native"},
            {"conclusion":"failure","createdAt":"2026-12-25T13:00:00Z","databaseId":2,"displayTitle":"Patch","event":"pull_request","headBranch":"main","headSha":"aa","number":206,"startedAt":"2026-12-25T13:00:10Z","status":"completed","updatedAt":"2026-12-25T13:03:22Z","url":"https://github.com/o/r/actions/runs/2","workflowName":"native"},
            {"conclusion":"success","createdAt":null,"databaseId":3,"event":"push","headBranch":null,"headSha":"","number":1,"startedAt":null,"status":"completed","updatedAt":null,"url":"javascript:alert(1)","workflowName":"x"}
        ]"#).unwrap();
        assert_eq!(runs.len(), 2, "only web addresses");
        let live = &runs[0];
        assert_eq!((live.status, live.done, live.number.as_str(), live.fork), (Status::Running, false, "#207", false));
        assert_eq!(live.took(live.started_at.unwrap() + 65_000).as_deref(), Some("1m 5s"));
        assert_eq!(live.all_url().as_deref(), Some("https://github.com/o/r/actions"));
        let failed = &runs[1];
        assert_eq!((failed.status, failed.event.as_str()), (Status::Failed, "pull request"));
        assert!(failed.fork, "a pull request from `main` is a fork's");
        assert_eq!(failed.took(0).as_deref(), Some("3m 12s"));
        assert_eq!(parse_github("no runs found"), None);
        for (status, conclusion, want) in [
            ("pending", "", Status::Queued),
            ("waiting", "", Status::Approval),
            ("completed", "action_required", Status::Approval),
            ("completed", "timed_out", Status::Failed),
            ("completed", "startup_failure", Status::Failed),
            ("completed", "cancelled", Status::Cancelled),
            ("completed", "skipped", Status::Skipped),
            ("completed", "neutral", Status::Passed),
        ] {
            assert_eq!(github_status(status, conclusion), want, "{status} {conclusion}");
        }
    }

    #[test]
    fn azure_runs_are_read_and_linked_to_their_page() {
        let runs = parse_azure(r#"[
            {"id":1747108,"buildNumber":"20261225.2","status":"completed","result":"partiallySucceeded","reason":"pullRequest","sourceBranch":"refs/pull/12090/merge","sourceVersion":"692c","triggerInfo":{"pr.sourceBranch":"feature/x","pr.sourceSha":"e412","pr.title":"Sign it","pr.isFork":"False"},"definition":{"id":278,"name":"unified"},"queueTime":"2026-12-25T12:37:25.456524+00:00","startTime":"2026-12-25T12:41:06.024655+00:00","finishTime":"2026-12-25T13:41:07.024655+00:00"},
            {"id":5,"buildNumber":"5","status":"notStarted","result":null,"reason":"individualCI","sourceBranch":"refs/heads/main","sourceVersion":"aa","triggerInfo":{"ci.message":"Release\n\nMore"},"definition":{"id":1,"name":"ci"},"queueTime":"2026-12-25T12:37:25Z","startTime":null,"finishTime":null},
            {"id":6,"status":"completed","result":"canceled","reason":"pullRequest","sourceBranch":"refs/pull/3/merge","triggerInfo":{"pr.sourceBranch":"refs/heads/main","pr.isFork":"True"},"definition":{"id":1,"name":"ci"}}
        ]"#, "contoso", "My Shop").unwrap();
        let pr = &runs[0];
        assert_eq!((pr.branch.as_str(), pr.sha.as_str(), pr.git_ref.as_str()), ("feature/x", "e412", "refs/pull/12090/merge"));
        assert_eq!((pr.status, pr.event.as_str(), pr.title.as_str()), (Status::Partial, "pull request", "Sign it"));
        assert_eq!(pr.url, "https://dev.azure.com/contoso/My%20Shop/_build/results?buildId=1747108");
        assert_eq!(pr.all_url().as_deref(), Some("https://dev.azure.com/contoso/My%20Shop/_build"));
        assert_eq!(pr.took(0).as_deref(), Some("1h 0m"));
        assert_eq!((runs[1].branch.as_str(), runs[1].title.as_str(), runs[1].event.as_str(), runs[1].status), ("main", "Release", "push", Status::Queued));
        assert_eq!((runs[2].branch.as_str(), runs[2].fork, runs[2].status), ("main", true, Status::Cancelled));
        assert_eq!(parse_azure("ERROR: Please run 'az login'", "o", "p"), None);
    }

    #[test]
    fn a_check_names_its_azure_project() {
        let at = |o: &str, p: &str| Some((o.to_string(), p.to_string()));
        assert_eq!(azure_page("https://dev.azure.com/dnceng/cbb1-22/_build/results?buildId=17&view=logs"), at("dnceng", "cbb1-22"));
        assert_eq!(azure_page("https://contoso.visualstudio.com/My%20Shop/_build/results?buildId=1"), at("contoso", "My Shop"));
        assert_eq!(azure_page("https://dev.azure.com.evil.example/a/b/_build/results"), None);
        assert_eq!(azure_page("https://dev.azure.com/contoso"), None);
        let out = "o/r\nhttps://dev.azure.com/contoso/Shop/_build/results?buildId=2\nhttps://dev.azure.com/contoso/Shop/_build/results?buildId=1\n";
        assert_eq!(parse_checks(out, "github.com"), [AzureProject { org: "contoso".into(), project: "Shop".into(), repo: "o/r".into(), kind: "github" }]);
        assert_eq!(parse_checks(out, "git.corp.example")[0].kind, "githubenterprise");
        assert_eq!(parse_checks("o/r\n", "github.com"), []);
    }

    #[test]
    fn a_branch_stands_as_the_worst_of_its_newest_commit() {
        let of = |runs: Vec<Run>| Runs { runs, missing: None }.of_branch("main").map(|r| (r.name.clone(), r.status));
        use Status::*;
        // An older commit's failure doesn't count, nor does another branch's.
        assert_eq!(of(vec![run_on("main", "ci", "b", Passed, 9), run_on("main", "ci", "a", Failed, 5), run_on("x", "ci", "b", Failed, 10)]), Some(("ci".into(), Passed)));
        // Of one commit the worst, but only each pipeline's last run.
        assert_eq!(of(vec![run_on("main", "ci", "b", Passed, 9), run_on("main", "ci", "b", Failed, 8), run_on("main", "lint", "b", Running, 7)]), Some(("lint".into(), Running)));
        assert_eq!(of(vec![run_on("main", "ci", "b", Passed, 9), run_on("main", "lint", "b", Failed, 7)]), Some(("lint".into(), Failed)));
        // A skipped run says nothing; a fork's `main` isn't ours.
        assert_eq!(of(vec![run_on("main", "docs", "c", Skipped, 12), run_on("main", "ci", "b", Passed, 9)]), Some(("ci".into(), Passed)));
        assert_eq!(of(vec![Run { fork: true, ..run_on("main", "ci", "b", Failed, 9) }]), None);
    }

    #[test]
    fn only_what_applies_is_offered() {
        let gh = |s| run_on("main", "ci", "a", s, 1);
        assert_eq!(Action::of(&gh(Status::Running)), [Action::Cancel]);
        assert_eq!(Action::of(&gh(Status::Failed)), [Action::FailedJobs, Action::Again]);
        assert_eq!(Action::of(&gh(Status::Passed)), [Action::Again]);
        assert_eq!(Action::of(&gh(Status::Approval)), [], "a finished one never started");
        let azure = Run { provider: Provider::Azure { org: "o".into(), project: "p".into(), pipeline: 3 }, ..gh(Status::Failed) };
        assert_eq!(Action::of(&azure), [Action::Again]);
        let (title, detail, ok) = Action::Again.prompt(&azure);
        assert_eq!((title.as_str(), ok), ("Run ci #1 again?", "Run again"));
        assert!(detail.contains("a new run on main as it is now"), "{detail}");
    }
}
