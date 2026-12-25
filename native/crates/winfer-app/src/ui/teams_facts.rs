//! `project_status`: what an agent on a Teams message can't read from the files, as it is now:
//! releases with their downloads, commits, pull requests and builds. winfer looks it up itself, with
//! fixed commands and no input, so it works without letting the agent run any, and a message can't
//! steer it to anything else.

use super::pull_requests::github;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

pub(super) const TOOL: &str = winfer_backend::media::PROJECT_STATUS;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "For answering a Teams message only: the project's current state, looked up right now on GitHub: the latest stable release and pre-releases with dates and download sizes, recent commits, pull requests and builds. Call it before answering anything about versions, releases, downloads, app sizes, what was changed or fixed, or whether something is out: files and tags in the checkout may be old.",
        "inputSchema": { "type": "object", "properties": {} },
        "annotations": { "readOnlyHint": true }
    })
}

/// Looks it up for the project in `root`. Blocks on the network.
pub(super) fn look_up(root: &str) -> Result<String, String> {
    let ask = |args: &'static [&'static str]| move || github(root, args).and_then(|out| serde_json::from_str::<Value>(&out).map_err(|e| e.to_string()));
    let [stable, releases, commits, prs, runs] = std::thread::scope(|s| {
        [
            s.spawn(ask(&["api", "repos/{owner}/{repo}/releases/latest"])),
            s.spawn(ask(&["api", "repos/{owner}/{repo}/releases?per_page=10"])),
            s.spawn(ask(&["api", "repos/{owner}/{repo}/commits?per_page=20"])),
            s.spawn(ask(&["pr", "list", "--state", "all", "--limit", "15", "--json", "number,title,state,mergedAt"])),
            s.spawn(ask(&["run", "list", "--limit", "8", "--json", "workflowName,displayTitle,status,conclusion,headBranch,createdAt"])),
        ]
        .map(|t| t.join().unwrap_or_else(|_| Err("the lookup failed".into())))
    });
    // A project without a stable release answers 404 there; the commits tell whether GitHub answers.
    match commits {
        Ok(commits) => Ok(words(&stable.unwrap_or_default(), &releases.unwrap_or_default(), &commits, &prs.unwrap_or_default(), &runs.unwrap_or_default())),
        Err(why) => from_git(root, &why),
    }
}

/// Without GitHub: the remote's tags and the checkout's commits.
fn from_git(root: &str, why: &str) -> Result<String, String> {
    let git = |args: &[&str]| winfer_backend::worktree::git_with_timeout(Path::new(root), args, GIT_TIMEOUT).ok().filter(|t| !t.trim().is_empty());
    let mut parts = Vec::new();
    if let Some(tags) = git(&["ls-remote", "--tags", "--refs", "--sort=-v:refname", "origin"]) {
        let tags: Vec<&str> = tags.lines().filter_map(|l| l.split("refs/tags/").nth(1)).take(15).collect();
        parts.push(format!("Highest version tags on the server right now: {}", tags.join(", ")));
    }
    if let Some(log) = git(&["log", "-20", "--format=- %cs %s"]) {
        parts.push(format!("Last commits in the checkout:\n{}", log.trim()));
    }
    if parts.is_empty() {
        return Err(format!("Couldn't look up the project's state: {why}"));
    }
    Ok(format!("GitHub didn't answer for this project ({why}).\n\n{}", parts.join("\n\n")))
}

fn words(stable: &Value, releases: &Value, commits: &Value, prs: &Value, runs: &Value) -> String {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let day = |v: &Value| v.as_str().unwrap_or_default().chars().take(16).collect::<String>().replace('T', " ");
    let line = |v: &Value| v.as_str().unwrap_or_default().lines().next().unwrap_or_default().chars().take(120).collect::<String>();
    let mut parts = vec!["Looked up on GitHub just now; times are UTC.".to_string()];
    let release = |r: &Value| {
        let files = downloads(r);
        let files = if files.is_empty() { "  no app downloads (yet)".to_string() } else { files.join("\n") };
        format!("{}, published {}\n{files}", line(&r["tag_name"]), day(&r["published_at"]))
    };
    let out: Vec<Value> = list(releases).into_iter().filter(|r| r["draft"] != true).collect();
    let pre: Vec<&Value> = out.iter().filter(|r| r["prerelease"] == true).collect();
    parts.push(if stable["tag_name"].is_string() { format!("Latest stable release: {}", release(stable)) } else { "No stable release.".into() });
    if let Some(r) = pre.first() {
        parts.push(format!("Latest pre-release: {}", release(r)));
    }
    // While a build still uploads, its files are missing: the newest that has them, by how many the
    // others have.
    let most = pre.iter().map(|r| downloads(r).len()).max().unwrap_or_default();
    if let Some(at) = pre.iter().position(|r| downloads(r).len() * 2 > most)
        && at > 0
    {
        parts.push(format!("Latest pre-release with all its downloads: {}", release(pre[at])));
    }
    let mut section = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            parts.push(format!("{title}:\n{}", lines.join("\n")));
        }
    };
    section("Last releases", out.iter().map(|r| format!("- {}{} {}", line(&r["tag_name"]), if r["prerelease"] == true { " (pre-release)" } else { "" }, day(&r["published_at"]))).collect());
    section("Last commits on the main branch", list(commits).iter().map(|c| format!("- {} {}", day(&c["commit"]["committer"]["date"]), line(&c["commit"]["message"]))).collect());
    section("Last pull requests", list(prs).iter().map(|p| format!("- #{} {} ({})", p["number"], line(&p["title"]), line(&p["state"]).to_lowercase())).collect());
    section("Last builds", list(runs).iter().map(|r| {
        let how = [&r["conclusion"], &r["status"]].into_iter().map(line).find(|t| !t.is_empty()).unwrap_or_default();
        format!("- {} {} on {}: {how} ({})", day(&r["createdAt"]), line(&r["workflowName"]), line(&r["headBranch"]), line(&r["displayTitle"]))
    }).collect());
    parts.join("\n\n")
}

/// A release's files with their sizes, without signatures and the like.
fn downloads(release: &Value) -> Vec<String> {
    let extra = [".sig", ".sha256", ".json", ".txt", ".sh", ".blockmap", ".yml"];
    release["assets"].as_array().into_iter().flatten().filter_map(|a| {
        let name = a["name"].as_str().filter(|n| !extra.iter().any(|e| n.ends_with(e)))?;
        Some(format!("  - {name}: {:.1} MB", a["size"].as_f64()? / 1e6))
    }).take(20).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_tells_the_current_versions_and_sizes() {
        let release = |tag: &str, pre: bool, files: Value| json!({ "tag_name": tag, "prerelease": pre, "draft": false, "published_at": "2026-01-02T03:04:05Z", "assets": files });
        let app = json!([{ "name": "app-setup.exe", "size": 29_823_355 }, { "name": "app-setup.exe.sig", "size": 440 }]);
        let stable = release("v1.0", false, app.clone());
        let mut hidden = release("v9.9", false, json!([]));
        hidden["draft"] = json!(true);
        let commits = json!([{ "commit": { "message": "Fix login\n\nlong story", "committer": { "date": "2026-01-02T03:04:05Z" } } }]);
        let prs = json!([{ "number": 7, "title": "Faster start", "state": "OPEN" }]);
        let runs = json!([{ "workflowName": "ci", "displayTitle": "Fix login", "status": "in_progress", "conclusion": "", "headBranch": "main", "createdAt": "2026-01-02T03:04:05Z" }]);
        let said = words(&stable, &json!([hidden, release("v1.1-2", true, json!([])), release("v1.1-1", true, app)]), &commits, &prs, &runs);
        assert!(said.contains("Latest stable release: v1.0, published 2026-01-02 03:04\n  - app-setup.exe: 29.8 MB\n"), "{said}");
        assert!(said.contains("Latest pre-release: v1.1-2, published 2026-01-02 03:04\n  no app downloads (yet)"), "{said}");
        assert!(said.contains("with all its downloads: v1.1-1,") && said.contains("- #7 Faster start (open)") && said.contains("ci on main: in_progress"), "{said}");
        assert!(!said.contains(".sig") && !said.contains("v9.9") && !said.contains("long story"), "{said}");
        assert!(words(&Value::Null, &Value::Null, &commits, &Value::Null, &Value::Null).contains("No stable release."));
    }

    /// `WINFER_FACTS_ROOT=<a checkout> cargo test -p winfer-app --bins shows_a_real_project -- --ignored --nocapture`
    #[test]
    #[ignore = "asks GitHub"]
    fn shows_a_real_project() {
        println!("{}", look_up(&std::env::var("WINFER_FACTS_ROOT").unwrap()).unwrap());
    }
}
