//! This machine's folders for other machines (Winfer Connect): listing them for the "New
//! workspace on ‹machine›" dialog, cloning a repository there, and the machine's deploy key.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_ENTRIES: usize = 500;

/// The one place a file URI's or link's `/C:/x` becomes `C:/x`. It lives in the backend, which
/// resolves paths too and can't depend on this crate.
pub use winfer_backend::files::strip_drive_slash;

/// Whether `path` is absolute on some OS (`/x`, `~/x`, `C:\x`, `\\server`): it may be another machine's.
pub fn is_absolute_anywhere(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with(['/', '~', '\\']) || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// `~`, `~/x` and relative paths (to home) made absolute.
pub fn expand(path: &str) -> PathBuf {
    let path = &*strip_drive_slash(path.trim());
    if path.is_empty() || path == "~" {
        return home();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home().join(rest);
    }
    let p = PathBuf::from(path);
    if p.is_absolute() { p } else { home().join(p) }
}

/// A folder path in one spelling, to tell whether two paths are the same folder: `~` expanded,
/// symlinks resolved when it exists, trailing separators dropped.
pub fn normalized(path: &str) -> String {
    let expanded = expand(path.trim());
    let resolved = std::fs::canonicalize(&expanded).unwrap_or(expanded).to_string_lossy().into_owned();
    if resolved.len() > 1 { resolved.trim_end_matches(['/', '\\']).to_string() } else { resolved }
}

/// Whether two folder paths name the same directory.
pub fn same_folder(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && !b.trim().is_empty() && normalized(a) == normalized(b)
}

/// The checkout `dir` is in: the nearest folder at or above it with a `.git`.
pub fn repo_root(dir: &str) -> Option<PathBuf> {
    if dir.trim().is_empty() {
        return None;
    }
    expand(dir).ancestors().find(|a| a.join(".git").exists()).map(Path::to_path_buf)
}

/// The branch checked out in `dir` or in the repository above it, a short commit when HEAD is
/// detached; None outside a repository. Only reads `.git`, so it's cheap to ask again and again.
pub fn head_branch(dir: &str) -> Option<String> {
    // A removed worktree isn't on the branch of whatever repository its folder was in.
    if !expand(dir).is_dir() {
        return None;
    }
    let at = repo_root(dir)?;
    let dot = at.join(".git");
    // A linked worktree's or submodule's `.git` is a file pointing at its git dir.
    let git_dir = if dot.is_dir() { dot } else { at.join(std::fs::read_to_string(&dot).ok()?.trim().strip_prefix("gitdir:")?.trim()) };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref:") {
        // ".invalid": a reftable repository keeps its HEAD elsewhere.
        Some(r) => r.trim().strip_prefix("refs/heads/").filter(|b| *b != ".invalid").map(str::to_string),
        None => head.get(..7).map(str::to_string),
    }
}

/// Shown with `~` for home, as the desktop does.
pub fn display(path: &Path) -> String {
    let home = home();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Windows' canonical `\\?\C:\x` as `C:\x`: the long form takes no `/` and never starts with home.
fn without_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// What went wrong, from git's stderr: its first line that says so (ssh's reason comes before
/// git's generic "Could not read from remote repository" and advice).
fn clone_error(stderr: &str) -> String {
    let noise = |l: &str| l.is_empty() || l.starts_with("Cloning into") || l.starts_with("Warning:") || l.starts_with("warning:") || l.starts_with("**");
    stderr.lines().map(str::trim).find(|l| !noise(l)).unwrap_or("git clone failed").to_string()
}

/// The folders in a folder (hidden ones last), and whether each is a git repository.
pub fn list(path: &str) -> Value {
    let dir = expand(path);
    let dir = dir.canonicalize().map(without_verbatim).unwrap_or(dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) => return json!({"t": "fs", "path": display(&dir), "error": e.to_string()}),
    };
    let mut dirs: Vec<(bool, String, bool)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) || e.path().is_dir())
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            (name.starts_with('.'), name, e.path().join(".git").exists())
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let truncated = dirs.len() > MAX_ENTRIES;
    dirs.truncate(MAX_ENTRIES);
    json!({
        "t": "fs", "path": display(&dir), "parent": dir.parent().map(display),
        "git": dir.join(".git").exists(),
        "dirs": dirs.into_iter().map(|(_, name, git)| json!({"name": name, "git": git})).collect::<Vec<_>>(),
        "truncated": truncated,
    })
}

/// The folder a clone of `url` gets: its last path segment without `.git`.
pub fn repo_name(url: &str) -> Option<String> {
    let last = url.trim().trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty() && name != "." && name != ".." && !name.contains(['\\', '\0'])).then(|| name.to_string())
}

pub fn looks_like_git_url(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("https://") || t.starts_with("http://") || t.starts_with("ssh://") || t.starts_with("git@") || t.starts_with("git://")) && !t.contains(char::is_whitespace)
}

/// Clones `url` (optionally a `branch`) into `parent`; returns the new folder.
pub fn clone(url: &str, branch: Option<&str>, parent: &str) -> Result<PathBuf, String> {
    if !looks_like_git_url(url) {
        return Err("That isn't a git URL.".into());
    }
    let name = repo_name(url).ok_or("Can't name a folder after that URL.")?;
    let parent = expand(parent);
    std::fs::create_dir_all(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let dest = parent.join(&name);
    if dest.exists() {
        return Err(format!("{} already exists.", display(&dest)));
    }
    let mut cmd = Command::new("git");
    winfer_backend::env::no_window(&mut cmd).arg("clone");
    if let Some(b) = branch.filter(|b| !b.trim().is_empty()) {
        cmd.args(["--branch", b.trim()]);
    }
    // Never stop to ask for a password: there's no one at this terminal.
    let out = cmd.arg("--").arg(url.trim()).arg(&dest).env("GIT_TERMINAL_PROMPT", "0").env("GIT_SSH_COMMAND", ssh_command()).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        // Later fetches and pulls there (by agents too) offer the deploy key as the clone did.
        let ssh = url.trim().starts_with("git@") || url.trim().starts_with("ssh://");
        if ssh && key_path().exists() {
            let _ = winfer_backend::env::no_window(std::process::Command::new("git").arg("-C").arg(&dest).args(["config", "core.sshCommand", &ssh_command()])).output();
        }
        Ok(dest)
    } else {
        let _ = std::fs::remove_dir_all(&dest);
        Err(clone_error(&String::from_utf8_lossy(&out.stderr)))
    }
}

/// This server's deploy key (made on first use), which git over ssh offers besides the user's own.
fn key_path() -> PathBuf {
    crate::backend::data_dir().join("ssh").join("id_ed25519")
}

/// git's ssh: never asks (no one is at this terminal), and offers the deploy key when there is one.
pub fn ssh_command() -> String {
    let key = key_path();
    let identity = if key.exists() { format!(" -i '{}'", key.display()) } else { String::new() };
    format!("ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new{identity}")
}

/// The deploy key's public half, to add to a private repository (read access) so this server
/// can clone it; made on first use.
pub fn deploy_key(name: &str) -> Result<String, String> {
    let key = key_path();
    if !key.exists() {
        let dir = key.parent().unwrap();
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let out = winfer_backend::env::no_window(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", &format!("winferd@{name}"), "-f"]).arg(&key)).output().map_err(|e| format!("ssh-keygen: {e} (is openssh-client installed?)"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
    }
    std::fs::read_to_string(key.with_extension("pub")).map(|k| k.trim().to_string()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_paths_lose_the_uri_slash() {
        for (given, want) in [
            ("/C:/a/b.png", "C:/a/b.png"),
            ("/C:/a", "C:/a"),
            ("/c%3A/a", "c:/a"),
            ("c%3a/a", "c:/a"),
            ("/C:\\a", "C:\\a"),
            ("C:\\a\\b", "C:\\a\\b"),
            ("C:/a", "C:/a"),
            // POSIX and relative paths stay as they are.
            ("/home/u/a.png", "/home/u/a.png"),
            ("/c/a", "/c/a"),
            ("/ab:/x", "/ab:/x"),
            ("/a:12", "/a:12"),
            ("src/x.rs", "src/x.rs"),
            ("~/x", "~/x"),
            ("/ü/x", "/ü/x"),
            ("", ""),
        ] {
            assert_eq!(strip_drive_slash(given), want, "{given}");
        }
        assert!(["/x", "~/x", "C:\\a", "C:/a"].iter().all(|p| is_absolute_anywhere(p)));
        assert!(!is_absolute_anywhere("src/x.rs"));
    }

    #[test]
    fn a_failed_clone_says_why() {
        let ssh = "Cloning into '/x'...\nWarning: Permanently added 'github.com' to the list of known hosts.\ngit@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.\n";
        assert_eq!(clone_error(ssh), "git@github.com: Permission denied (publickey).");
        assert_eq!(clone_error("Cloning into '/x'...\n"), "git clone failed");
    }

    #[test]
    fn windows_long_paths_are_shortened() {
        assert_eq!(without_verbatim(PathBuf::from(r"\\?\C:\Users\a")), PathBuf::from(r"C:\Users\a"));
        assert_eq!(without_verbatim(PathBuf::from(r"\\?\UNC\srv\a")), PathBuf::from(r"\\?\UNC\srv\a"));
        assert_eq!(without_verbatim(PathBuf::from("/a")), PathBuf::from("/a"));
    }

    #[test]
    fn head_branch_follows_the_checkout_from_any_folder_inside_it() {
        let root = std::env::temp_dir().join(format!("winfer-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let sub = repo.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        let branch = |dir: &std::path::Path| super::head_branch(&dir.to_string_lossy());
        assert_eq!(branch(&repo), None);
        git(&["init", "-q", "-b", "main"]);
        assert_eq!(branch(&sub).as_deref(), Some("main"), "unborn branch, from a subfolder");
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["switch", "-q", "-c", "feat/next"]);
        assert_eq!(branch(&repo).as_deref(), Some("feat/next"));
        let linked = root.join("linked");
        git(&["worktree", "add", "-q", &linked.to_string_lossy(), "-b", "side"]);
        assert_eq!(branch(&linked).as_deref(), Some("side"));
        git(&["switch", "-q", "--detach"]);
        assert_eq!(branch(&repo).map(|b| b.len()), Some(7), "detached: the short commit");
        assert_eq!(super::head_branch(""), None);
        assert_eq!(branch(&repo.join("removed")), None, "not the repository's around it");
        let _ = std::fs::remove_dir_all(&root);
    }
}
