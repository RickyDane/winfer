//! Pure logic behind the Files panel browser: listing a local folder, parsing a paired machine's
//! `file.call "list"` reply, hidden/filter/sort, breadcrumbs, metadata labels and download names.
//! No GPUI here, so it's unit-tested directly.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Same cap as a paired machine's `list` reply.
pub const MAX_ENTRIES: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct FsEntry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Last modified, ms since the epoch (unknown for older paired machines until stat'ed).
    pub modified: Option<u64>,
    /// A folder that is a git repository.
    pub git: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// `~/project`, `/etc`.
    pub display: String,
    /// Canonical absolute path.
    pub abs: String,
    pub parent: Option<String>,
    pub entries: Vec<FsEntry>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Size,
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Modified => "Modified",
            SortKey::Size => "Size",
        }
    }

    /// Natural first direction: names A→Z, newest first, largest first.
    pub fn default_desc(self) -> bool {
        !matches!(self, SortKey::Name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewOptions {
    pub sort: SortKey,
    pub desc: bool,
    pub show_hidden: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self { sort: SortKey::Name, desc: false, show_hidden: false }
    }
}

impl ViewOptions {
    /// Picking the current key flips its direction; another key starts in its natural direction.
    pub fn pick(&mut self, key: SortKey) {
        if self.sort == key {
            self.desc = !self.desc;
        } else {
            self.sort = key;
            self.desc = key.default_desc();
        }
    }
}

pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Entries to show: hidden ones dropped unless asked for, filtered by a case-insensitive
/// substring, folders first, then sorted by the chosen key (ties by name).
pub fn visible<'a>(entries: &'a [FsEntry], opts: &ViewOptions, filter: &str) -> Vec<&'a FsEntry> {
    let q = filter.trim().to_lowercase();
    let mut out: Vec<&FsEntry> = entries
        .iter()
        .filter(|e| opts.show_hidden || !is_hidden(&e.name))
        .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
        .collect();
    out.sort_by(|a, b| {
        let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name));
        let key = match opts.sort {
            SortKey::Name => by_name(),
            // Unknown times sort as oldest.
            SortKey::Modified => a.modified.unwrap_or(0).cmp(&b.modified.unwrap_or(0)),
            // Folders have no size: they keep name order among themselves.
            SortKey::Size => a.size.cmp(&b.size),
        };
        let key = if opts.desc { key.reverse() } else { key };
        b.dir.cmp(&a.dir).then(key).then_with(by_name)
    });
    out
}

fn modified_ms(meta: &std::fs::Metadata) -> Option<u64> {
    meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// Lists a local folder (`~` expanded), skipping `.git` and `.DS_Store` like a paired machine does.
pub fn list_local(path: &str) -> Result<Listing, String> {
    let dir = winfer_core::folders::expand(path);
    let dir = dir.canonicalize().unwrap_or(dir);
    let read = std::fs::read_dir(&dir).map_err(|e| format!("Can't open {}: {e}", dir.display()))?;
    let mut entries: Vec<FsEntry> = read
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".DS_Store" || name == ".git" {
                return None;
            }
            let p = e.path();
            // Follows symlinks; a broken one still lists, as a file.
            let meta = std::fs::metadata(&p).or_else(|_| e.metadata()).ok();
            let dir = meta.as_ref().is_some_and(|m| m.is_dir());
            Some(FsEntry {
                size: if dir { 0 } else { meta.as_ref().map_or(0, |m| m.len()) },
                modified: meta.as_ref().and_then(modified_ms),
                git: dir && p.join(".git").exists(),
                dir,
                name,
            })
        })
        .collect();
    let opts = ViewOptions { show_hidden: true, ..Default::default() };
    let truncated = entries.len() > MAX_ENTRIES;
    if truncated {
        let keep: Vec<FsEntry> = visible(&entries, &opts, "").into_iter().take(MAX_ENTRIES).cloned().collect();
        entries = keep;
    }
    Ok(Listing {
        display: winfer_core::folders::display(&dir),
        abs: dir.to_string_lossy().into_owned(),
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
        entries,
        truncated,
    })
}

/// A paired machine's `list` reply. `modified` per entry is optional (newer machines send it).
pub fn parse_remote_listing(v: &Value, requested: &str) -> Listing {
    let display = v["path"].as_str().unwrap_or(requested).to_string();
    Listing {
        abs: v["absPath"].as_str().unwrap_or(&display).to_string(),
        display,
        parent: v["parent"].as_str().map(str::to_string),
        truncated: v["truncated"] == true,
        entries: v["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                Some(FsEntry {
                    name: e["name"].as_str()?.to_string(),
                    dir: e["dir"] == true,
                    size: e["size"].as_u64().unwrap_or(0),
                    modified: e["modified"].as_u64().filter(|m| *m > 0),
                    git: e["git"] == true,
                })
            })
            .collect(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Crumb {
    pub label: String,
    pub path: String,
}

/// Clickable path segments for `abs`, each with the absolute path it leads to. When `display`
/// is `~/…` (the folder is under home) the trail starts at `~`, else at the filesystem root
/// (`/`, `C:`, or a `\\server\share` UNC root).
pub fn breadcrumbs(abs: &str, display: &str) -> Vec<Crumb> {
    let is_sep = |c: char| c == '/' || c == '\\';
    let mut crumbs = Vec::new();
    // Where segments start in `abs`, after the root (or home) crumb.
    let mut start = 0;
    let home_rest = display.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with(is_sep));
    let home = home_rest.and_then(|rest| {
        let rest_norm = rest.replace('\\', "/");
        let abs_norm = abs.trim_end_matches(is_sep).replace('\\', "/");
        abs_norm.strip_suffix(rest_norm.trim_end_matches('/')).map(|h| h.len()).filter(|n| *n > 0)
    });
    if let Some(n) = home {
        crumbs.push(Crumb { label: "~".into(), path: abs[..n].to_string() });
        start = n;
    } else if let Some(rest) = abs.strip_prefix("\\\\").or_else(|| abs.strip_prefix("//")) {
        // UNC: `\\server\share` is the root.
        let mut parts = rest.splitn(3, is_sep);
        let (server, share) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let n = 2 + server.len() + if share.is_empty() { 0 } else { 1 + share.len() };
        crumbs.push(Crumb { label: abs[..n].to_string(), path: abs[..n].to_string() });
        start = n;
    } else if abs.len() >= 2 && abs.as_bytes()[1] == b':' && abs.as_bytes()[0].is_ascii_alphabetic() {
        let sep = abs[2..].chars().next().filter(|c| is_sep(*c)).unwrap_or('\\');
        crumbs.push(Crumb { label: abs[..2].to_string(), path: format!("{}{sep}", &abs[..2]) });
        start = 2;
    } else if abs.starts_with(is_sep) {
        crumbs.push(Crumb { label: "/".into(), path: abs[..1].to_string() });
        start = 1;
    }
    let mut i = start;
    while i < abs.len() {
        let seg_start = i;
        let len = abs[i..].find(is_sep).unwrap_or(abs.len() - i);
        let end = i + len;
        if end > seg_start {
            crumbs.push(Crumb { label: abs[seg_start..end].to_string(), path: abs[..end].to_string() });
        }
        i = end + 1;
    }
    crumbs
}

pub fn format_size(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < K * K {
        format!("{:.1} KB", b / K)
    } else if b < K * K * K {
        format!("{:.1} MB", b / (K * K))
    } else {
        format!("{:.2} GB", b / (K * K * K))
    }
}

/// `(year, month, day)` of days since 1970-01-01 (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Short "modified" label: relative when recent, else the (UTC) date.
pub fn format_modified(ms: u64, now_ms: u64) -> String {
    let ago = now_ms.saturating_sub(ms) / 1000;
    match ago {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", ago / 60),
        3600..86_400 => format!("{} h ago", ago / 3600),
        86_400..604_800 => format!("{} d ago", ago / 86_400),
        _ => {
            let (y, m, d) = civil((ms / 86_400_000) as i64);
            format!("{y}-{m:02}-{d:02}")
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A file name that's safe to save locally: no path parts, no reserved characters.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base.chars().map(|c| if matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() { "download".into() } else { cleaned }
}

/// `dir/name`, or `dir/name (1).ext`, `dir/name (2).ext`… when taken (`exists` decides).
pub fn unique_path(dir: &Path, name: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let name = safe_file_name(name);
    let first = dir.join(&name);
    if !exists(&first) {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !exists(p))
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(name: &str, dir: bool, size: u64, modified: Option<u64>) -> FsEntry {
        FsEntry { name: name.into(), dir, size, modified, git: false }
    }

    fn names(v: Vec<&FsEntry>) -> Vec<&str> {
        v.into_iter().map(|e| e.name.as_str()).collect()
    }

    fn sample() -> Vec<FsEntry> {
        vec![
            e("b.txt", false, 300, Some(3)),
            e("src", true, 0, Some(1)),
            e(".env", false, 10, Some(9)),
            e("A.md", false, 50, Some(5)),
            e(".config", true, 0, Some(2)),
            e("docs", true, 0, Some(7)),
            e("c.bin", false, 9000, None),
        ]
    }

    #[test]
    fn hides_dotfiles_unless_asked() {
        let entries = sample();
        let mut opts = ViewOptions::default();
        assert_eq!(names(visible(&entries, &opts, "")), ["docs", "src", "A.md", "b.txt", "c.bin"]);
        opts.show_hidden = true;
        assert_eq!(names(visible(&entries, &opts, "")), [".config", "docs", "src", ".env", "A.md", "b.txt", "c.bin"]);
        assert!(is_hidden(".git") && !is_hidden("a.b"));
    }

    #[test]
    fn filters_case_insensitively() {
        let entries = sample();
        let opts = ViewOptions { show_hidden: true, ..Default::default() };
        assert_eq!(names(visible(&entries, &opts, " a.M ")), ["A.md"]);
        assert_eq!(names(visible(&entries, &opts, "c")), [".config", "docs", "src", "c.bin"]);
        assert!(visible(&entries, &opts, "zzz").is_empty());
    }

    #[test]
    fn sorts_folders_first_by_each_key() {
        let entries = sample();
        let mut opts = ViewOptions::default();
        opts.pick(SortKey::Size);
        assert!(opts.desc);
        assert_eq!(names(visible(&entries, &opts, "")), ["docs", "src", "c.bin", "b.txt", "A.md"]);
        opts.pick(SortKey::Size);
        assert!(!opts.desc);
        assert_eq!(names(visible(&entries, &opts, "")), ["docs", "src", "A.md", "b.txt", "c.bin"]);
        opts.pick(SortKey::Modified);
        assert_eq!(names(visible(&entries, &opts, "")), ["docs", "src", "A.md", "b.txt", "c.bin"]);
        opts.pick(SortKey::Modified);
        assert_eq!(names(visible(&entries, &opts, "")), ["src", "docs", "c.bin", "b.txt", "A.md"]);
        opts.pick(SortKey::Name);
        assert!(!opts.desc);
        opts.pick(SortKey::Name);
        assert_eq!(names(visible(&entries, &opts, "")), ["src", "docs", "c.bin", "b.txt", "A.md"]);
    }

    #[test]
    fn lists_a_local_folder() {
        let dir = std::env::temp_dir().join(format!("winfer-file-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub/.git")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        std::fs::write(dir.join(".hidden"), b"").unwrap();
        std::fs::write(dir.join(".DS_Store"), b"").unwrap();
        let l = list_local(&dir.to_string_lossy()).unwrap();
        let mut got: Vec<_> = l.entries.iter().map(|e| (e.name.as_str(), e.dir, e.size, e.git)).collect();
        got.sort();
        assert_eq!(got, [(".hidden", false, 0, false), ("a.txt", false, 5, false), ("sub", true, 0, true)]);
        assert!(l.entries.iter().all(|e| e.modified.is_some()));
        assert!(!l.truncated && l.parent.is_some());
        assert!(list_local(&dir.join("missing").to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_remote_listings() {
        let v = json!({
            "path": "~/app", "absPath": "/home/me/app", "parent": "/home/me", "truncated": true,
            "entries": [
                { "name": "src", "dir": true, "git": true },
                { "name": "a.rs", "dir": false, "size": 12, "modified": 1700000000000u64 },
                { "dir": false },
            ],
        });
        let l = parse_remote_listing(&v, "~/x");
        assert_eq!((l.display.as_str(), l.abs.as_str(), l.parent.as_deref(), l.truncated), ("~/app", "/home/me/app", Some("/home/me"), true));
        assert_eq!(l.entries, [
            FsEntry { name: "src".into(), dir: true, size: 0, modified: None, git: true },
            FsEntry { name: "a.rs".into(), dir: false, size: 12, modified: Some(1_700_000_000_000), git: false },
        ]);
        let empty = parse_remote_listing(&json!({}), "~/x");
        assert_eq!((empty.display.as_str(), empty.abs.as_str(), empty.entries.len()), ("~/x", "~/x", 0));
    }

    fn crumbs(abs: &str, display: &str) -> Vec<(String, String)> {
        breadcrumbs(abs, display).into_iter().map(|c| (c.label, c.path)).collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn builds_breadcrumbs() {
        assert_eq!(crumbs("/home/me/app/src", "~/app/src"), pairs(&[("~", "/home/me"), ("app", "/home/me/app"), ("src", "/home/me/app/src")]));
        assert_eq!(crumbs("/home/me", "~"), pairs(&[("~", "/home/me")]));
        assert_eq!(crumbs("/etc/nginx", "/etc/nginx"), pairs(&[("/", "/"), ("etc", "/etc"), ("nginx", "/etc/nginx")]));
        assert_eq!(crumbs("/", "/"), pairs(&[("/", "/")]));
        assert_eq!(crumbs("C:\\Users\\me\\code", "C:\\Users\\me\\code"), pairs(&[("C:", "C:\\"), ("Users", "C:\\Users"), ("me", "C:\\Users\\me"), ("code", "C:\\Users\\me\\code")]));
        assert_eq!(crumbs("C:\\Users\\me\\code", "~\\code"), pairs(&[("~", "C:\\Users\\me"), ("code", "C:\\Users\\me\\code")]));
        assert_eq!(crumbs("\\\\srv\\share\\x", "\\\\srv\\share\\x"), pairs(&[("\\\\srv\\share", "\\\\srv\\share"), ("x", "\\\\srv\\share\\x")]));
        // `~something` isn't home.
        assert_eq!(crumbs("/tmp/~x", "~x"), pairs(&[("/", "/"), ("tmp", "/tmp"), ("~x", "/tmp/~x")]));
    }

    #[test]
    fn formats_metadata() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.00 GB");
        let now = 1_765_000_000_000;
        assert_eq!(format_modified(now - 5_000, now), "just now");
        assert_eq!(format_modified(now - 600_000, now), "10 min ago");
        assert_eq!(format_modified(now - 7_200_000, now), "2 h ago");
        assert_eq!(format_modified(now - 3 * 86_400_000, now), "3 d ago");
        assert_eq!(format_modified(1_700_000_000_000, now), "2023-11-14");
        assert_eq!(format_modified(0, now), "1970-01-01");
    }

    #[test]
    fn picks_safe_unique_download_names() {
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(safe_file_name(".."), "download");
        let dir = Path::new("/dl");
        let taken = |p: &Path| ["/dl/a.tar.gz", "/dl/a.tar (1).gz", "/dl/README"].iter().any(|t| Path::new(t) == p);
        assert_eq!(unique_path(dir, "new.txt", taken), Path::new("/dl/new.txt"));
        assert_eq!(unique_path(dir, "a.tar.gz", taken), Path::new("/dl/a.tar (2).gz"));
        assert_eq!(unique_path(dir, "README", taken), Path::new("/dl/README (1)"));
    }
}
