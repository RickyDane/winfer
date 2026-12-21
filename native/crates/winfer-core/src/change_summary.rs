//! "What changed" in a task's worktrees: merge-base..branch tip plus uncommitted and untracked
//! files, as the numbers Home's summary card shows and the patch behind "Open full diff".

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use winfer_backend::worktree::git_with_timeout;

const TIMEOUT: Duration = Duration::from_secs(60);
/// Files a card names; the rest are "+ N more".
pub const TOP_FILES: usize = 5;
const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    /// None for binary files.
    pub lines: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Edited,
    Added,
    Deleted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Summary {
    pub edited: usize,
    pub added: usize,
    pub deleted: usize,
    pub insertions: u64,
    pub deletions: u64,
    /// The files with the most changed lines.
    pub top: Vec<FileChange>,
}

impl Summary {
    pub fn files(&self) -> usize {
        self.edited + self.added + self.deleted
    }

    pub fn from_files(mut files: Vec<(Kind, FileChange)>) -> Self {
        let mut s = Summary::default();
        for (kind, f) in &files {
            match kind {
                Kind::Edited => s.edited += 1,
                Kind::Added => s.added += 1,
                Kind::Deleted => s.deleted += 1,
            }
            let (a, d) = f.lines.unwrap_or_default();
            s.insertions += a;
            s.deletions += d;
        }
        files.sort_by_key(|(_, f)| (std::cmp::Reverse(f.lines.map_or(0, |(a, d)| a + d)), f.path.clone()));
        s.top = files.into_iter().take(TOP_FILES).map(|(_, f)| f).collect();
        s
    }
}

/// A Home chat's "what changed" card for a task, kept with the app's state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChangeCard {
    pub id: String,
    /// Text of the chat message whose turn the card follows (restored chats have no times or
    /// stable keys). A conversation without it doesn't show the card.
    pub anchor: String,
    pub task_id: String,
    pub task: u32,
    pub title: String,
    pub summary: Summary,
    /// The patch file "Open full diff" shows.
    pub patch: Option<String>,
}

/// `git diff --numstat -z --no-renames`: "added\tdeleted\tpath\0", "-\t-" for binary files.
pub fn parse_numstat(out: &str) -> Vec<FileChange> {
    out.split('\0')
        .filter_map(|rec| {
            let mut parts = rec.splitn(3, '\t');
            let (a, d, path) = (parts.next()?, parts.next()?, parts.next()?);
            let lines = a.trim().parse().ok().zip(d.parse().ok());
            Some(FileChange { path: path.to_string(), lines })
        })
        .collect()
}

/// `git diff --name-status -z --no-renames`: "status\0path\0" pairs.
pub fn parse_name_status(out: &str) -> HashMap<String, Kind> {
    let mut fields = out.split('\0');
    let mut kinds = HashMap::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        let kind = match status.trim().chars().next() {
            Some('A') => Kind::Added,
            Some('D') => Kind::Deleted,
            _ => Kind::Edited,
        };
        kinds.insert(path.to_string(), kind);
    }
    kinds
}

/// `path` cut from the left at a folder to at most `max` characters: "…/ui/home.rs".
pub fn shorten_path(path: &str, max: usize) -> String {
    if path.chars().count() <= max {
        return path.to_string();
    }
    for (i, _) in path.match_indices('/') {
        let tail = &path[i..];
        if tail.chars().count() + 1 <= max {
            return format!("…{tail}");
        }
    }
    // Even the file name is too long: keep its end.
    let name = path.rsplit('/').next().unwrap_or(path);
    let skip = name.chars().count().saturating_sub(max.saturating_sub(1));
    format!("…{}", name.chars().skip(skip).collect::<String>())
}

/// The branch the main checkout of `worktree`'s repository is on, for a worktree whose pane (and
/// so its recorded base) is gone.
fn default_base(worktree: &Path) -> Result<String, String> {
    let list = git_with_timeout(worktree, &["worktree", "list", "--porcelain"], TIMEOUT)?;
    let main = list.split("\n\n").next().unwrap_or_default();
    let field = |name: &str| main.lines().find_map(|l| l.strip_prefix(name));
    field("branch ").or_else(|| field("HEAD ")).map(str::to_string).ok_or_else(|| "No main checkout.".into())
}

/// A new untracked file: its line count and its part of the patch.
fn untracked(root: &Path, path: &str, patch: &mut String) -> FileChange {
    let file = root.join(path);
    let small = std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= MAX_PATCH_BYTES as u64);
    let text = small.then(|| std::fs::read(&file).ok()).flatten().filter(|b| !b.contains(&0));
    patch.push_str(&format!("diff --git a/{path} b/{path}\nnew file\n"));
    let Some(bytes) = text else {
        patch.push_str("Binary or very large file\n");
        return FileChange { path: path.to_string(), lines: None };
    };
    let text = String::from_utf8_lossy(&bytes);
    let n = text.lines().count() as u64;
    patch.push_str(&format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{n} @@\n"));
    for line in text.lines() {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    FileChange { path: path.to_string(), lines: Some((n, 0)) }
}

/// One worktree's changed files and patch. `base`: the branch it started from, if known.
pub fn worktree_changes(root: &Path, base: Option<&str>) -> Result<(Vec<(Kind, FileChange)>, String), String> {
    let git = |args: &[&str]| git_with_timeout(root, args, TIMEOUT);
    let base = match base.filter(|b| !b.is_empty()) {
        Some(b) => b.to_string(),
        None => default_base(root)?,
    };
    let merge_base = winfer_backend::worktree::fork_point(root, &base, TIMEOUT)?;
    // No second commit: the working tree, so committed and uncommitted changes show together.
    let diff = |extra: &[&str]| {
        let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames"];
        args.extend_from_slice(extra);
        args.push(&merge_base);
        git(&args)
    };
    let kinds = parse_name_status(&diff(&["--name-status", "-z"])?);
    let mut files: Vec<(Kind, FileChange)> = parse_numstat(&diff(&["--numstat", "-z"])?)
        .into_iter()
        .map(|f| (kinds.get(&f.path).copied().unwrap_or_default(), f))
        .collect();
    let mut patch = diff(&[])?;
    if !patch.is_empty() {
        patch.push('\n');
    }
    for path in git(&["ls-files", "--others", "--exclude-standard", "-z"])?.split('\0').filter(|p| !p.is_empty()) {
        // Past the cap the patch is cut anyway, but the file still counts.
        let mut part = String::new();
        files.push((Kind::Added, untracked(root, path, &mut part)));
        if patch.len() < MAX_PATCH_BYTES {
            patch.push_str(&part);
        }
    }
    Ok((files, patch))
}

/// A thread's changed files for the phone's "Changed" tab (`changes`): kind, lines added and
/// removed per file (`binary` instead for files without lines), and the totals.
pub fn phone_changes(files: &[(Kind, FileChange)]) -> serde_json::Value {
    use serde_json::json;
    let (mut add, mut del) = (0, 0);
    let list: Vec<serde_json::Value> = files
        .iter()
        .map(|(kind, f)| {
            let kind = match kind {
                Kind::Edited => "M",
                Kind::Added => "A",
                Kind::Deleted => "D",
            };
            let (a, d) = f.lines.unwrap_or_default();
            add += a;
            del += d;
            let mut v = json!({ "path": f.path, "kind": kind, "add": a, "del": d });
            if f.lines.is_none() {
                v["binary"] = json!(true);
            }
            v
        })
        .collect();
    json!({ "files": list, "add": add, "del": del })
}

/// One file's part of a patch (from its `diff --git` line to the next), None when it has none.
pub fn file_patch(patch: &str, path: &str) -> Option<String> {
    let head = format!("diff --git a/{path} b/{path}\n");
    let start = if patch.starts_with(&head) { 0 } else { patch.find(&format!("\n{head}"))? + 1 };
    let rest = &patch[start..];
    let end = rest[head.len()..].find("\ndiff --git ").map_or(rest.len(), |i| head.len() + i + 1);
    Some(rest[..end].to_string())
}

/// The summary and patch of a task's worktrees (folder, base). None when there is nothing to show:
/// no worktree left, git failed, or no changes.
pub fn summarize(worktrees: &[(String, Option<String>)]) -> Option<(Summary, String)> {
    let mut files = Vec::new();
    let mut patch = String::new();
    for (path, base) in worktrees {
        let root = Path::new(path);
        if !root.is_dir() {
            continue;
        }
        if let Ok((f, p)) = worktree_changes(root, base.as_deref()) {
            files.extend(f);
            patch.push_str(&p);
        }
    }
    if files.is_empty() {
        return None;
    }
    if patch.len() > MAX_PATCH_BYTES {
        let mut end = MAX_PATCH_BYTES;
        while !patch.is_char_boundary(end) {
            end -= 1;
        }
        patch.truncate(end);
        patch.push_str("\n… diff cut off here\n");
    }
    Some((Summary::from_files(files), patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numstat_and_name_status_parse() {
        let files = parse_numstat("12\t3\tsrc/a.rs\0-\t-\timg.png\0".to_owned().as_str());
        assert_eq!(files, [FileChange { path: "src/a.rs".into(), lines: Some((12, 3)) }, FileChange { path: "img.png".into(), lines: None }]);
        let kinds = parse_name_status("M\0src/a.rs\0A\0img.png\0D\0old name.txt\0");
        assert_eq!(kinds["src/a.rs"], Kind::Edited);
        assert_eq!(kinds["img.png"], Kind::Added);
        assert_eq!(kinds["old name.txt"], Kind::Deleted);
        assert!(parse_numstat("").is_empty() && parse_name_status("").is_empty());
    }

    #[test]
    fn summary_counts_and_orders() {
        let f = |k, p: &str, lines| (k, FileChange { path: p.into(), lines });
        let s = Summary::from_files(vec![f(Kind::Edited, "a", Some((1, 1))), f(Kind::Added, "b", None), f(Kind::Deleted, "c", Some((0, 9)))]);
        assert_eq!((s.files(), s.edited, s.added, s.deleted, s.insertions, s.deletions), (3, 1, 1, 1, 1, 10));
        assert_eq!(s.top.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["c", "a", "b"]);
    }

    #[test]
    fn long_paths_lose_their_front() {
        assert_eq!(shorten_path("src/a.rs", 20), "src/a.rs");
        assert_eq!(shorten_path("native/crates/winfer-app/src/ui/home.rs", 20), "…/src/ui/home.rs");
        assert_eq!(shorten_path("x/abcdefghijklmnop.rs", 8), "…mnop.rs");
    }

    #[test]
    fn committed_uncommitted_and_untracked_all_count() {
        let dir = std::env::temp_dir().join(format!("winfer-change-summary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| git_with_timeout(&dir, args, TIMEOUT).unwrap();
        let commit = || git(&["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qam", "c"]);
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a"), "1\n2\n").unwrap();
        std::fs::write(dir.join("gone"), "x\n").unwrap();
        git(&["add", "."]);
        commit();
        let at = |base: &str| summarize(&[(dir.to_string_lossy().into_owned(), Some(base.into()))]);
        assert!(at("main").is_none(), "no changes");
        git(&["checkout", "-qb", "task"]);
        git(&["rm", "-q", "gone"]);
        commit();
        std::fs::write(dir.join("a"), "1\n3\n").unwrap();
        std::fs::write(dir.join("new"), "n\n").unwrap();
        let (s, patch) = at("main").unwrap();
        assert_eq!((s.edited, s.added, s.deleted, s.insertions, s.deletions), (1, 1, 1, 2, 2));
        assert!(patch.contains("+++ b/new") && patch.contains("+3"));
        assert!(at("nope").is_none(), "git failures show nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
