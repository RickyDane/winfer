//! A worktree's changes as files, for the diff view: the unified diff split per file, with
//! each file's status and line counts, and the rows its list and body show.

use std::collections::HashSet;

use serde_json::Value;

/// Longer lines are cut: shaping a minified file on every frame would stall the view.
const MAX_LINE: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl Status {
    pub fn badge(self) -> &'static str {
        match self {
            Status::Added => "A",
            Status::Modified => "M",
            Status::Deleted => "D",
            Status::Renamed => "R",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Added,
    Removed,
    Hunk,
    /// Said about the file or the line, not part of its text.
    Note,
    Context,
}

#[derive(Debug, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug)]
pub struct File {
    pub path: String,
    /// Where a renamed file came from.
    pub old_path: Option<String>,
    pub status: Status,
    pub adds: u64,
    pub dels: u64,
    pub binary: bool,
    pub lines: Vec<Line>,
}

#[derive(Debug, Default)]
pub struct Diff {
    /// Sorted by path, so a folder's files are next to each other.
    pub files: Vec<File>,
    /// The diff was cut: its full size in MB.
    pub truncated_mb: Option<u64>,
    /// Characters of the longest line, for horizontal scrolling.
    pub width: usize,
}

/// Undoes git's quoting of unusual paths (`"a/\303\274"`).
fn unquote(path: &str) -> String {
    let Some(inner) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) else { return path.to_string() };
    let mut out = Vec::new();
    let mut bytes = inner.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(d @ b'0'..=b'7') => {
                let mut n = u32::from(d - b'0');
                for _ in 0..2 {
                    if let Some(d) = bytes.next_if(|d| (b'0'..=b'7').contains(d)) {
                        n = n * 8 + u32::from(d - b'0');
                    }
                }
                out.push(n as u8);
            }
            Some(b't') => out.push(b'\t'),
            Some(b'n') => out.push(b'\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A header's path without its `a/` or `b/`.
fn side(path: &str) -> String {
    let path = unquote(path.trim_end_matches('\t'));
    path.strip_prefix("a/").or_else(|| path.strip_prefix("b/")).map(str::to_string).unwrap_or(path)
}

/// The path in `diff --git a/X b/X`: the only place it is when a file has no hunks.
fn header_path(rest: &str) -> String {
    // The same path twice (renames say their paths on lines of their own): split in the middle.
    let half = rest.len() / 2;
    if rest.len() % 2 == 1 && rest.is_char_boundary(half) && rest.as_bytes()[half] == b' ' {
        let (a, b) = (side(&rest[..half]), side(&rest[half + 1..]));
        if a == b {
            return a;
        }
    }
    rest.rsplit_once(" b/").map(|(_, b)| b.trim_end_matches('"').to_string()).unwrap_or_else(|| side(rest))
}

fn shown(line: &str) -> String {
    let line = line.trim_end_matches('\r');
    let mut out: String = line.chars().take(MAX_LINE).collect::<String>().replace('\t', "    ");
    if line.chars().nth(MAX_LINE).is_some() {
        out.push('…');
    }
    out
}

fn note(text: impl Into<String>) -> Line {
    Line { kind: LineKind::Note, old: None, new: None, text: text.into() }
}

/// The first line number of `-12,3` or `+12`, and how many lines follow.
fn range(part: &str) -> (u32, u32) {
    let (start, count) = part[1..].split_once(',').unwrap_or((&part[1..], "1"));
    (start.parse().unwrap_or(0), count.parse().unwrap_or(0))
}

#[derive(Default)]
struct Pending {
    path: String,
    old_path: Option<String>,
    status: Option<Status>,
    binary: bool,
    modes: (Option<String>, Option<String>),
    adds: u64,
    dels: u64,
    lines: Vec<Line>,
}

impl Pending {
    fn finish(self) -> File {
        let status = self.status.unwrap_or(Status::Modified);
        let mut lines = self.lines;
        let mut notes = Vec::new();
        if let (Some(from), Some(to)) = &self.modes {
            notes.push(note(format!("Mode changed: {from} → {to}")));
        }
        if self.binary {
            notes.push(note("Binary file: no text to compare."));
        } else if lines.is_empty() && notes.is_empty() {
            notes.push(note(match status {
                Status::Added => "Empty file added.",
                Status::Deleted => "Empty file deleted.",
                Status::Renamed => "Renamed without changes.",
                Status::Modified => "No text changes.",
            }));
        }
        lines.splice(0..0, notes);
        File { path: self.path, old_path: self.old_path, status, adds: self.adds, dels: self.dels, binary: self.binary, lines }
    }
}

impl Diff {
    /// `diff`: git's unified diff. `untracked`: files git doesn't track yet, with their line
    /// counts where known (they aren't in the diff).
    pub fn parse(diff: &str, untracked: &[String], untracked_lines: &[u64], truncated_mb: Option<u64>) -> Self {
        let mut files = Vec::new();
        let mut file: Option<Pending> = None;
        // Lines the current hunk still has on each side: until then `--- x` is a removed line.
        let (mut old_left, mut new_left, mut old, mut new) = (0u32, 0u32, 0u32, 0u32);
        for line in diff.lines() {
            if let Some(f) = file.as_mut()
                && (old_left > 0 || new_left > 0 || line.starts_with('\\'))
            {
                let (kind, o, n) = match line.as_bytes().first() {
                    Some(b'+') => (LineKind::Added, None, Some(new)),
                    Some(b'-') => (LineKind::Removed, Some(old), None),
                    Some(b'\\') => (LineKind::Note, None, None),
                    _ => (LineKind::Context, Some(old), Some(new)),
                };
                match kind {
                    LineKind::Added => f.adds += 1,
                    LineKind::Removed => f.dels += 1,
                    _ => {}
                }
                if o.is_some() {
                    (old, old_left) = (old + 1, old_left.saturating_sub(1));
                }
                if n.is_some() {
                    (new, new_left) = (new + 1, new_left.saturating_sub(1));
                }
                f.lines.push(Line { kind, old: o, new: n, text: shown(line) });
                continue;
            }
            if let Some(rest) = line.strip_prefix("diff --git ") {
                files.extend(file.take().map(Pending::finish));
                file = Some(Pending { path: header_path(rest), ..Default::default() });
                continue;
            }
            let Some(f) = file.as_mut() else { continue };
            if line.starts_with("@@") {
                let mut parts = line.split(' ').skip(1);
                (old, old_left) = parts.next().filter(|p| p.starts_with('-')).map(range).unwrap_or_default();
                (new, new_left) = parts.next().filter(|p| p.starts_with('+')).map(range).unwrap_or_default();
                f.lines.push(Line { kind: LineKind::Hunk, old: None, new: None, text: shown(line) });
            } else if line.starts_with("new file mode") {
                f.status = Some(Status::Added);
            } else if line.starts_with("deleted file mode") {
                f.status = Some(Status::Deleted);
            } else if let Some(mode) = line.strip_prefix("old mode ") {
                f.modes.0 = Some(mode.to_string());
            } else if let Some(mode) = line.strip_prefix("new mode ") {
                f.modes.1 = Some(mode.to_string());
            } else if let Some(from) = line.strip_prefix("rename from ").or_else(|| line.strip_prefix("copy from ")) {
                (f.old_path, f.status) = (Some(unquote(from)), Some(Status::Renamed));
            } else if let Some(to) = line.strip_prefix("rename to ").or_else(|| line.strip_prefix("copy to ")) {
                f.path = unquote(to);
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                f.binary = true;
            } else if let Some(to) = line.strip_prefix("+++ ").filter(|p| *p != "/dev/null") {
                f.path = side(to);
            }
        }
        files.extend(file.take().map(Pending::finish));
        for (i, path) in untracked.iter().enumerate() {
            let adds = untracked_lines.get(i).copied().unwrap_or(0);
            let lines = vec![note("New file that git doesn't track yet: its contents aren't shown.")];
            files.push(File { path: unquote(path), old_path: None, status: Status::Added, adds, dels: 0, binary: false, lines });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let width = files.iter().flat_map(|f| &f.lines).filter(|l| l.kind != LineKind::Note).map(|l| l.text.chars().count()).max().unwrap_or(0);
        Diff { files, truncated_mb, width }
    }

    /// A `worktree_diff` reply, local or a server's.
    pub fn from_value(v: &Value) -> Self {
        let untracked: Vec<String> = serde_json::from_value(v["untracked"].clone()).unwrap_or_default();
        let counts: Vec<u64> = serde_json::from_value(v["untrackedLineCounts"].clone()).unwrap_or_default();
        let truncated = (v["diffTruncated"] == true).then(|| (v["diffBytes"].as_f64().unwrap_or(0.0) / 1_048_576.0).round() as u64);
        Self::parse(v["diff"].as_str().unwrap_or_default(), &untracked, &counts, truncated)
    }

    pub fn totals(&self) -> (u64, u64) {
        self.files.iter().fold((0, 0), |(a, d), f| (a + f.adds, d + f.dels))
    }

    pub fn index_of(&self, path: &str) -> Option<usize> {
        self.files.binary_search_by(|f| f.path.as_str().cmp(path)).ok()
    }
}

/// A row of the diff's body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Header(usize),
    Line(usize, usize),
}

impl Row {
    pub fn file(self) -> usize {
        match self {
            Row::Header(f) | Row::Line(f, _) => f,
        }
    }
}

/// The body's rows, and where each file's header is among them.
pub fn body_rows(diff: &Diff, collapsed: &HashSet<String>) -> (Vec<Row>, Vec<usize>) {
    let (mut rows, mut headers) = (Vec::new(), Vec::new());
    for (f, file) in diff.files.iter().enumerate() {
        headers.push(rows.len());
        rows.push(Row::Header(f));
        if !collapsed.contains(&file.path) {
            rows.extend((0..file.lines.len()).map(|l| Row::Line(f, l)));
        }
    }
    (rows, headers)
}

/// The next or previous file, stopping at the ends.
pub fn step(current: usize, delta: isize, len: usize) -> usize {
    current.saturating_add_signed(delta).min(len.saturating_sub(1))
}

/// A row of the changed-files list.
#[derive(Debug, PartialEq, Eq)]
pub enum Entry {
    /// `path`: the folder's whole path; `name`: what its row says (single-child chains joined).
    Folder { path: String, name: String, depth: usize },
    File { file: usize, depth: usize },
}

/// The list as a folder tree, in the same order as the flat list. Closed folders hide theirs.
pub fn tree(diff: &Diff, closed: &HashSet<String>) -> Vec<Entry> {
    fn walk(files: &[File], at: std::ops::Range<usize>, prefix: usize, depth: usize, closed: &HashSet<String>, out: &mut Vec<Entry>) {
        let mut i = at.start;
        while i < at.end {
            let rest = &files[i].path[prefix..];
            let Some(slash) = rest.find('/') else {
                out.push(Entry::File { file: i, depth });
                i += 1;
                continue;
            };
            let mut dir = &files[i].path[..prefix + slash + 1];
            let end = i + files[i..at.end].iter().take_while(|f| f.path.starts_with(dir)).count();
            // A folder holding only one folder joins it: sorted, so the first and last tell.
            while let Some(next) = files[i].path[dir.len()..].find('/') {
                let longer = &files[i].path[..dir.len() + next + 1];
                if !files[end - 1].path.starts_with(longer) {
                    break;
                }
                dir = longer;
            }
            let path = dir.trim_end_matches('/').to_string();
            let open = !closed.contains(&path);
            out.push(Entry::Folder { name: dir[prefix..].trim_end_matches('/').to_string(), path, depth });
            if open {
                walk(files, i..end, dir.len(), depth + 1, closed, out);
            }
            i = end;
        }
    }
    let mut out = Vec::new();
    walk(&diff.files, 0..diff.files.len(), 0, 0, closed, &mut out);
    out
}

/// `src/ui/` and `a.rs`.
pub fn split_path(path: &str) -> (&str, &str) {
    path.rfind('/').map_or(("", path), |i| path.split_at(i + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs
index 1..2 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -3,3 +3,3 @@ fn a() {
 ctx
--- a SQL comment that goes
+++ and one that comes
 ctx
diff --git a/old name.txt b/new name.txt
similarity index 90%
rename from old name.txt
rename to new name.txt
--- a/old name.txt\t
+++ b/new name.txt\t
@@ -1 +1,2 @@
 one
+two
\\ No newline at end of file
diff --git a/icon.png b/icon.png
new file mode 100644
index 0..1
Binary files /dev/null and b/icon.png differ
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
diff --git a/src/empty b/src/empty
deleted file mode 100644
index e69de29..0000000
diff --git \"a/\\303\\274.txt\" \"b/\\303\\274.txt\"
new file mode 100644
index 0..e69de29
diff --git a/moved.rs b/lib/moved.rs
similarity index 100%
rename from moved.rs
rename to lib/moved.rs";

    #[test]
    fn files_counts_and_totals() {
        let d = Diff::parse(DIFF, &["notes.md".into()], &[4], None);
        let list: Vec<_> = d.files.iter().map(|f| (f.status.badge(), f.path.as_str(), f.adds, f.dels)).collect();
        assert_eq!(list, [("A", "icon.png", 0, 0), ("R", "lib/moved.rs", 0, 0), ("R", "new name.txt", 1, 0), ("A", "notes.md", 4, 0), ("M", "run.sh", 0, 0), ("M", "src/a.rs", 1, 1), ("D", "src/empty", 0, 0), ("A", "ü.txt", 0, 0)]);
        assert_eq!(d.totals(), (6, 1));
        assert_eq!(d.index_of("run.sh"), Some(4));
    }

    #[test]
    fn renames_binaries_modes_and_empty_files_say_so() {
        let d = Diff::parse(DIFF, &["notes.md".into()], &[], None);
        let file = |p: &str| &d.files[d.index_of(p).unwrap()];
        let said = |p: &str| file(p).lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>();
        assert_eq!((file("new name.txt").old_path.as_deref(), file("lib/moved.rs").old_path.as_deref()), (Some("old name.txt"), Some("moved.rs")));
        assert!(file("icon.png").binary);
        assert_eq!(said("icon.png"), ["Binary file: no text to compare."]);
        assert_eq!(said("run.sh"), ["Mode changed: 100644 → 100755"]);
        assert_eq!(said("src/empty"), ["Empty file deleted."]);
        assert_eq!(said("ü.txt"), ["Empty file added."]);
        assert_eq!(said("lib/moved.rs"), ["Renamed without changes."]);
        assert!(said("notes.md")[0].contains("doesn't track"));
        // Line numbers follow the hunk; `---`/`+++` inside it are lines of the file.
        let lines = &file("src/a.rs").lines;
        assert_eq!(lines.iter().map(|l| (l.kind, l.old, l.new)).skip(1).collect::<Vec<_>>(), [(LineKind::Context, Some(3), Some(3)), (LineKind::Removed, Some(4), None), (LineKind::Added, None, Some(4)), (LineKind::Context, Some(5), Some(5))]);
    }

    #[test]
    fn rows_skip_collapsed_files_and_steps_stop_at_the_ends() {
        let d = Diff::parse(DIFF, &[], &[], None);
        let (rows, headers) = body_rows(&d, &HashSet::new());
        let a = d.index_of("src/a.rs").unwrap();
        assert_eq!(rows[headers[a]], Row::Header(a));
        assert_eq!(rows[headers[a] + 1].file(), a);
        let (fewer, headers) = body_rows(&d, &["src/a.rs".to_string()].into());
        assert_eq!(rows.len() - fewer.len(), d.files[a].lines.len());
        assert_eq!(fewer[headers[a] + 1], Row::Header(a + 1));
        assert_eq!((step(0, -1, 3), step(0, 1, 3), step(2, 1, 3), step(0, 1, 0)), (0, 1, 2, 0));
    }

    #[test]
    fn the_tree_joins_single_folders_and_keeps_the_list_order() {
        let paths = ["a.txt", "a/b/c/one", "a/b/c/two", "src/main.rs", "src/ui/x.rs"].map(String::from);
        let d = Diff::parse("", &paths, &[], None);
        let folder = |path: &str, name: &str, depth| Entry::Folder { path: path.into(), name: name.into(), depth };
        let file = |file, depth| Entry::File { file, depth };
        assert_eq!(tree(&d, &HashSet::new()), [file(0, 0), folder("a/b/c", "a/b/c", 0), file(1, 1), file(2, 1), folder("src", "src", 0), file(3, 1), folder("src/ui", "ui", 1), file(4, 2)]);
        assert_eq!(tree(&d, &["src".to_string()].into()).len(), 5);
        assert_eq!(split_path("src/ui/x.rs"), ("src/ui/", "x.rs"));
    }
}
