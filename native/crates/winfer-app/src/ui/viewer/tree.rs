//! Pure logic behind the Files panel's file tree: which folders are open, their listings (read
//! lazily, one folder at a time, when it opens), the rows to draw, revealing the open file, and
//! the git marks (`git status --porcelain -z -b`). No GPUI here, so it's unit-tested directly.

use super::file_list::{self, FsEntry, Listing, ViewOptions};
use std::collections::{HashMap, HashSet};
use winfer_core::connect_files::join_remote_path;

/// A folder's listing.
#[derive(Clone, Debug, PartialEq)]
pub enum Dir {
    /// Asked for, nothing yet.
    Loading,
    Loaded { entries: Vec<FsEntry>, truncated: bool },
    Failed(String),
}

/// What a row of the tree is.
#[derive(Clone, Debug, PartialEq)]
pub enum RowKind {
    Entry { dir: bool, open: bool },
    /// An open folder whose listing hasn't arrived.
    Loading,
    Failed(String),
    /// An open folder with more entries than a listing holds.
    Truncated,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Full path of the entry (of its folder for the other kinds).
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub kind: RowKind,
}

/// The open folders of one root (a local or a paired machine's folder: paths are its own).
#[derive(Clone, Debug)]
pub struct Tree {
    pub root: String,
    dirs: HashMap<String, Dir>,
    expanded: HashSet<String>,
}

/// `path` without trailing separators and with `/` only, for comparing paths.
fn norm(path: &str) -> String {
    let p = path.replace('\\', "/");
    let t = p.trim_end_matches('/');
    if t.is_empty() { p } else { t.to_string() }
}

impl Tree {
    /// A tree on `root`, open (its listing still to read: [`Tree::to_load`]).
    pub fn new(root: &str) -> Self {
        let root = root.to_string();
        Self { expanded: HashSet::from([root.clone()]), dirs: HashMap::new(), root }
    }

    #[cfg(test)]
    pub fn is_open(&self, dir: &str) -> bool {
        self.expanded.contains(dir)
    }

    /// Opens or closes folder `dir`; true when it opened (read it again then: it may have changed).
    pub fn toggle(&mut self, dir: &str) -> bool {
        if self.expanded.remove(dir) {
            return false;
        }
        self.expanded.insert(dir.to_string());
        self.dirs.entry(dir.to_string()).or_insert(Dir::Loading);
        true
    }

    /// Open folders that have no listing yet, root first.
    pub fn to_load(&self) -> Vec<String> {
        let mut out: Vec<String> = self.expanded.iter().filter(|d| !self.dirs.contains_key(*d) || self.dirs.get(*d) == Some(&Dir::Loading)).cloned().collect();
        out.sort_by_key(|d| d.len());
        out
    }

    /// Marks `dir` as being read (keeps a listing it already has, shown until the new one comes).
    pub fn loading(&mut self, dir: &str) {
        self.dirs.entry(dir.to_string()).or_insert(Dir::Loading);
    }

    pub fn loaded(&mut self, dir: &str, listing: Result<Listing, String>) {
        let dir_state = match listing {
            Ok(l) => Dir::Loaded { entries: l.entries, truncated: l.truncated },
            Err(e) => Dir::Failed(e),
        };
        self.dirs.insert(dir.to_string(), dir_state);
    }

    /// Opens the folders from the root down to `file`'s (a path under the root); returns those
    /// without a listing yet. A file outside the root opens nothing.
    pub fn reveal(&mut self, file: &str) -> Vec<String> {
        let (root, file_n) = (norm(&self.root), norm(file));
        let Some(rest) = file_n.strip_prefix(&format!("{}/", root.trim_end_matches('/'))) else { return Vec::new() };
        let mut dir = self.root.clone();
        let parts: Vec<&str> = rest.split('/').collect();
        let mut out = Vec::new();
        for part in &parts[..parts.len().saturating_sub(1)] {
            dir = join_remote_path(&dir, part);
            self.expanded.insert(dir.clone());
            if !self.dirs.contains_key(&dir) {
                self.dirs.insert(dir.clone(), Dir::Loading);
                out.push(dir.clone());
            }
        }
        out
    }

    /// The rows to draw: the root's entries, and each open folder's under it, folders first.
    pub fn rows(&self, opts: &ViewOptions) -> Vec<Row> {
        let mut out = Vec::new();
        self.push_rows(&self.root, 0, opts, &mut out);
        out
    }

    fn push_rows(&self, dir: &str, depth: usize, opts: &ViewOptions, out: &mut Vec<Row>) {
        let note = |kind: RowKind| Row { path: dir.to_string(), name: String::new(), depth, kind };
        match self.dirs.get(dir) {
            None | Some(Dir::Loading) => out.push(note(RowKind::Loading)),
            Some(Dir::Failed(e)) => out.push(note(RowKind::Failed(e.clone()))),
            Some(Dir::Loaded { entries, truncated }) => {
                for e in file_list::visible(entries, opts, "") {
                    let path = join_remote_path(dir, &e.name);
                    let open = e.dir && self.expanded.contains(&path);
                    out.push(Row { path: path.clone(), name: e.name.clone(), depth, kind: RowKind::Entry { dir: e.dir, open } });
                    if open {
                        self.push_rows(&path, depth + 1, opts, out);
                    }
                }
                if *truncated {
                    out.push(note(RowKind::Truncated));
                }
            }
        }
    }
}

/// A file's state in git, as the tree marks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Modified,
    Added,
    Untracked,
    Deleted,
    Renamed,
    Conflict,
}

impl Mark {
    pub fn letter(self) -> &'static str {
        match self {
            Mark::Modified => "M",
            Mark::Added => "A",
            Mark::Untracked => "U",
            Mark::Deleted => "D",
            Mark::Renamed => "R",
            Mark::Conflict => "!",
        }
    }

    fn of(xy: &str) -> Option<Mark> {
        let (x, y) = (xy.chars().next()?, xy.chars().nth(1)?);
        Some(match (x, y) {
            ('?', _) => Mark::Untracked,
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => Mark::Conflict,
            ('R', _) | ('C', _) => Mark::Renamed,
            ('A', _) => Mark::Added,
            ('D', _) | (_, 'D') => Mark::Deleted,
            _ => Mark::Modified,
        })
    }
}

/// A repository's state: its branch and the marks of its changed files by full path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Git {
    pub branch: String,
    pub files: HashMap<String, Mark>,
    /// Folders (full paths) with a changed file somewhere below.
    pub dirty: HashSet<String>,
}

impl Git {
    /// Reads `git status --porcelain=v1 -z -b` run in a repository whose top folder is `top`.
    pub fn parse(top: &str, status: &str) -> Git {
        let top = norm(top);
        let mut git = Git::default();
        let mut parts = status.split('\0').filter(|p| !p.is_empty());
        while let Some(part) = parts.next() {
            if let Some(head) = part.strip_prefix("## ") {
                git.branch = branch_of(head);
                continue;
            }
            let (Some(xy), Some(rel)) = (part.get(..2), part.get(3..)) else { continue };
            let Some(mark) = Mark::of(xy) else { continue };
            // A rename's or copy's old name follows as its own part.
            if matches!(xy.chars().next(), Some('R' | 'C')) {
                parts.next();
            }
            let full = format!("{top}/{}", rel.trim_end_matches('/'));
            let mut dir = full.as_str();
            while let Some((parent, _)) = dir.rsplit_once('/') {
                if parent.len() < top.len() {
                    break;
                }
                git.dirty.insert(parent.to_string());
                dir = parent;
            }
            git.files.insert(full, mark);
        }
        git
    }

    /// `path`'s mark: its own, or an untracked folder's for everything in it.
    pub fn mark(&self, path: &str) -> Option<Mark> {
        let p = norm(path);
        if let Some(m) = self.files.get(&p) {
            return Some(*m);
        }
        let mut dir = p.as_str();
        while let Some((parent, _)) = dir.rsplit_once('/') {
            if self.files.get(parent) == Some(&Mark::Untracked) {
                return Some(Mark::Untracked);
            }
            dir = parent;
        }
        None
    }

    pub fn is_dirty(&self, dir: &str) -> bool {
        self.dirty.contains(&norm(dir))
    }

    /// How many files are changed and how many are new (added or untracked), for the footer.
    pub fn counts(&self) -> (usize, usize) {
        let new = self.files.values().filter(|m| matches!(m, Mark::Added | Mark::Untracked)).count();
        (self.files.len() - new, new)
    }
}

/// The branch of a `## ` status header: `main...origin/main [ahead 1]`, `HEAD (no branch)`,
/// `No commits yet on main`.
fn branch_of(head: &str) -> String {
    if let Some(b) = head.strip_prefix("No commits yet on ") {
        return b.to_string();
    }
    if head.starts_with("HEAD (no branch)") {
        return "detached HEAD".to_string();
    }
    head.split("...").next().unwrap_or(head).split(' ').next().unwrap_or(head).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(names: &[(&str, bool)]) -> Result<Listing, String> {
        Ok(Listing {
            display: String::new(),
            abs: String::new(),
            parent: None,
            entries: names.iter().map(|(n, dir)| FsEntry { name: n.to_string(), dir: *dir, size: 0, modified: None, git: false }).collect(),
            truncated: false,
        })
    }

    fn shown(tree: &Tree) -> Vec<String> {
        tree.rows(&ViewOptions::default())
            .into_iter()
            .map(|r| {
                let pad = "  ".repeat(r.depth);
                match r.kind {
                    RowKind::Entry { dir: true, open } => format!("{pad}{}{}", if open { "v " } else { "> " }, r.name),
                    RowKind::Entry { .. } => format!("{pad}{}", r.name),
                    RowKind::Loading => format!("{pad}…"),
                    RowKind::Failed(e) => format!("{pad}! {e}"),
                    RowKind::Truncated => format!("{pad}+"),
                }
            })
            .collect()
    }

    #[test]
    fn the_root_reads_first_and_lists_folders_first_without_dotfiles() {
        let mut t = Tree::new("/r");
        assert_eq!(t.to_load(), vec!["/r"]);
        assert_eq!(shown(&t), vec!["…"]);
        t.loaded("/r", listing(&[("b.rs", false), ("src", true), (".env", false), ("a.md", false)]));
        assert!(t.to_load().is_empty());
        assert_eq!(shown(&t), vec!["> src", "a.md", "b.rs"]);
    }

    #[test]
    fn folders_read_only_when_opened_and_keep_their_state_when_closed() {
        let mut t = Tree::new("/r");
        t.loaded("/r", listing(&[("src", true), ("README.md", false)]));
        assert!(t.toggle("/r/src"));
        assert_eq!(t.to_load(), vec!["/r/src"]);
        assert_eq!(shown(&t), vec!["v src", "  …", "README.md"]);
        t.loaded("/r/src", listing(&[("ui", true), ("main.rs", false)]));
        t.toggle("/r/src/ui");
        t.loaded("/r/src/ui", listing(&[("kit.rs", false)]));
        assert_eq!(shown(&t), vec!["v src", "  v ui", "    kit.rs", "  main.rs", "README.md"]);
        // Closing hides the folder's rows; opening again shows them as they were.
        assert!(!t.toggle("/r/src"));
        assert_eq!(shown(&t), vec!["> src", "README.md"]);
        assert!(t.toggle("/r/src"));
        assert!(t.to_load().is_empty());
        assert_eq!(shown(&t).len(), 5);
    }

    #[test]
    fn a_failed_or_cut_listing_says_so() {
        let mut t = Tree::new("/r");
        t.loaded("/r", listing(&[("locked", true)]));
        t.toggle("/r/locked");
        t.loaded("/r/locked", Err("Permission denied".into()));
        assert_eq!(shown(&t), vec!["v locked", "  ! Permission denied"]);
        let mut big = listing(&[("a", false)]).unwrap();
        big.truncated = true;
        t.loaded("/r", Ok(big));
        assert_eq!(shown(&t), vec!["a", "+"]);
    }

    #[test]
    fn revealing_a_file_opens_its_folders_and_asks_only_for_unread_ones() {
        let mut t = Tree::new("/r/");
        t.loaded("/r/", listing(&[("native", true)]));
        assert_eq!(t.reveal("/r/native/src/theme.rs"), vec!["/r/native", "/r/native/src"]);
        assert!(t.is_open("/r/native/src"));
        t.loaded("/r/native", listing(&[("src", true)]));
        t.loaded("/r/native/src", listing(&[("theme.rs", false)]));
        assert!(t.reveal("/r/native/src/theme.rs").is_empty());
        assert_eq!(shown(&t), vec!["v native", "  v src", "    theme.rs"]);
        // Outside the root, or the root's sibling with the same prefix: nothing.
        assert!(t.reveal("/elsewhere/x.rs").is_empty());
        assert!(t.reveal("/rx/y.rs").is_empty());
    }

    #[test]
    fn windows_paths_of_a_paired_machine_reveal_too() {
        let mut t = Tree::new("C:\\repo");
        assert_eq!(t.reveal("C:\\repo\\src\\main.rs"), vec!["C:\\repo\\src"]);
    }

    #[test]
    fn git_status_marks_files_and_their_folders() {
        let status = "## task/ui-polish...origin/task/ui-polish [ahead 2]\0 M native/src/theme.rs\0A  native/src/tokens.rs\0?? scratch/\0R  new.md\0old.md\0UU both.rs\0";
        let g = Git::parse("/r", status);
        assert_eq!(g.branch, "task/ui-polish");
        assert_eq!(g.mark("/r/native/src/theme.rs"), Some(Mark::Modified));
        assert_eq!(g.mark("/r/native/src/tokens.rs"), Some(Mark::Added));
        assert_eq!(g.mark("/r/scratch/notes/a.txt"), Some(Mark::Untracked));
        assert_eq!(g.mark("/r/new.md"), Some(Mark::Renamed));
        assert_eq!(g.mark("/r/old.md"), None);
        assert_eq!(g.mark("/r/both.rs"), Some(Mark::Conflict));
        assert_eq!(g.mark("/r/native/src/main.rs"), None);
        assert!(g.is_dirty("/r/native") && g.is_dirty("/r/native/src/") && g.is_dirty("/r"));
        assert!(!g.is_dirty("/r/native/src/theme.rs") && !g.is_dirty("/"));
        // Changed: theme, new.md, both.rs; new: tokens, scratch.
        assert_eq!(g.counts(), (3, 2));
    }

    #[test]
    fn branch_headers() {
        assert_eq!(branch_of("main"), "main");
        assert_eq!(branch_of("main...origin/main [behind 1]"), "main");
        assert_eq!(branch_of("No commits yet on trunk"), "trunk");
        assert_eq!(branch_of("HEAD (no branch)"), "detached HEAD");
    }
}
