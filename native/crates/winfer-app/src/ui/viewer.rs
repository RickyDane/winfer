//! The side panel's file viewer: markdown and HTML rendered, images shown, videos played, other
//! text files with line numbers, with live reload, editing and review comments
//! (port of `src/features/viewer/ViewerPanel.tsx`, `viewer.ts`, `projects.ts` and `comments.ts`).

use crate::theme::{ICON_SM, R_LG, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_6, T_SM, T_XS};
use crate::backend;
use crate::ui::kit;
use crate::model::{AppState, Workspace};
use crate::terminal::SESSIONS;
use crate::theme::{self, Colors};
use super::zoom_image::{self, ZoomImage};
use base64::Engine as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Editor, EditorState, Position};
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use regex::Regex;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use winfer_backend::files;
use winfer_core::connect_files;

mod diff;
mod download;
mod file_list;
mod html;
mod remote_browser;
mod tree;
mod tree_view;
mod video;

const IMAGE: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"];
const POLL: Duration = Duration::from_millis(1500);
const REMOTE_POLL: Duration = Duration::from_millis(3000);

static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--\s*@([\w.-]+):\s*(.*?)\s*-->").unwrap());

#[derive(Clone, Debug, PartialEq)]
pub struct DocComment {
    pub author: String,
    pub body: String,
    pub start: usize,
    pub end: usize,
}

pub fn find_comments(text: &str) -> Vec<DocComment> {
    COMMENT
        .captures_iter(text)
        .map(|c| {
            let whole = c.get(0).unwrap();
            DocComment { author: c[1].to_string(), body: c[2].to_string(), start: whole.start(), end: whole.end() }
        })
        .collect()
}

pub fn format_comment(body: &str, author: &str) -> String {
    format!("<!-- @{author}: {} -->", body.trim().replace("-->", "-- >").replace("--!>", "-- !>"))
}

/// `text` with a comment added on its own after line `after_line` (1-based; 0 puts it first),
/// set apart by blank lines so markdown keeps it out of the block above.
pub fn insert_comment(text: &str, after_line: usize, body: &str, author: &str) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let at = after_line.min(lines.len());
    let mut add = vec![format_comment(body, author)];
    if at > 0 && !lines[at - 1].trim().is_empty() {
        add.insert(0, String::new());
    }
    if at < lines.len() && !lines[at].trim().is_empty() {
        add.push(String::new());
    }
    lines.splice(at..at, add);
    lines.join("\n")
}

/// `text` without the comment starting at `start`, along with its line when it had one to itself.
pub fn remove_comment(text: &str, start: usize) -> String {
    let Some(c) = find_comments(text).into_iter().find(|x| x.start == start) else { return text.to_string() };
    let line_start = text[..c.start].rfind('\n').map_or(0, |i| i + 1);
    let newline = text[c.end..].find('\n').map(|i| i + c.end);
    let line_end = newline.unwrap_or(text.len());
    let alone = text[line_start..c.start].trim().is_empty() && text[c.end..line_end].trim().is_empty();
    if !alone {
        return format!("{}{}", text[..c.start].trim_end_matches([' ', '\t']), &text[c.end..]);
    }
    let mut from = line_start;
    let mut to = newline.map_or(text.len(), |i| i + 1);
    let rest = &text[to..];
    let blank_len = rest.find('\n').filter(|i| rest[..*i].trim().is_empty()).map(|i| i + 1);
    if let Some(blank) = blank_len.filter(|_| to < text.len()) {
        to += blank;
    } else if from >= 2 {
        let before = &text[..from];
        if let Some(previous) = before[..before.len() - 1].rfind('\n') {
            if before[previous + 1..before.len() - 1].trim().is_empty() {
                from = previous + 1;
            }
        }
    }
    format!("{}{}", &text[..from], &text[to..])
}

/// A GitHub-style alert / callout blockquote (`> [!NOTE]`, `> [!IMPORTANT]`, …).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    fn parse(tag: &str) -> Option<Self> {
        match tag.to_ascii_uppercase().as_str() {
            "NOTE" => Some(Self::Note),
            "TIP" => Some(Self::Tip),
            "IMPORTANT" => Some(Self::Important),
            "WARNING" => Some(Self::Warning),
            "CAUTION" => Some(Self::Caution),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Note => IconName::Info,
            Self::Tip => IconName::Lightbulb,
            Self::Important => IconName::MessageSquareWarning,
            Self::Warning => IconName::TriangleAlert,
            Self::Caution => IconName::OctagonAlert,
        }
    }

    fn color(self, c: Colors) -> Hsla {
        match self {
            Self::Note => theme::hex(if c.light { "#0969da" } else { "#58a6ff" }),
            Self::Tip => c.success,
            Self::Important => theme::hex(if c.light { "#8250df" } else { "#a371f7" }),
            Self::Warning => c.warning,
            Self::Caution => c.danger,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertBlock {
    pub kind: AlertKind,
    pub body: String,
}

fn strip_quote_prefix(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let rest = trimmed.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn parse_alert_opener(line: &str) -> Option<(AlertKind, &str)> {
    let inner = strip_quote_prefix(line)?.trim_start();
    let rest = inner.strip_prefix("[!")?;
    let (tag, after) = rest.split_once(']')?;
    let kind = AlertKind::parse(tag)?;
    let trailing = if after.is_empty() {
        ""
    } else if after.starts_with(char::is_whitespace) {
        after.trim_start()
    } else {
        return None;
    };
    Some((kind, trailing))
}

/// Parses a GitHub-style alert blockquote (`> [!NOTE]` / `[!TIP]` / `[!IMPORTANT]` / `[!WARNING]` / `[!CAUTION]`).
pub fn parse_alert(source: &str) -> Option<AlertBlock> {
    let mut lines = source.lines();
    let first = lines.next()?;
    let (kind, first_rest) = parse_alert_opener(first)?;
    let mut body_lines: Vec<&str> = Vec::new();
    if !first_rest.is_empty() {
        body_lines.push(first_rest);
    }
    for line in lines {
        if let Some(quoted) = strip_quote_prefix(line) {
            body_lines.push(quoted);
        } else {
            let t = line.trim_start();
            if t.starts_with('#') || t.starts_with("```") || t.starts_with("~~~") {
                return None;
            }
            body_lines.push(line);
        }
    }
    while body_lines.first().is_some_and(|l| l.trim().is_empty()) {
        body_lines.remove(0);
    }
    Some(AlertBlock { kind, body: body_lines.join("\n") })
}

/// Extracts the inner diagram markup of a closed `mermaid` fenced code block.
pub fn parse_mermaid_fence(source: &str) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    if lines.len() < 2 {
        return None;
    }
    let first = lines[0].trim();
    let ch = first.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = first.chars().take_while(|c| *c == ch).count();
    if n < 3 {
        return None;
    }
    let lang = first[n..].trim().split_whitespace().next()?;
    if !lang.eq_ignore_ascii_case("mermaid") {
        return None;
    }
    let last = lines.last()?.trim();
    let close_n = last.chars().take_while(|c| *c == ch).count();
    if close_n < n || !last[close_n..].trim().is_empty() {
        return None;
    }
    Some(lines[1..lines.len() - 1].join("\n"))
}

/// A top-level block of a markdown file: its lines (1-based, inclusive) and source, or a review
/// comment standing on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct MdBlock {
    pub start_line: usize,
    pub end_line: usize,
    pub source: String,
    pub comment: Option<DocComment>,
}

/// Splits markdown into the blocks a reader can comment on: runs of lines set apart by blank
/// lines, with fenced code kept whole and GitHub alerts / top-level fences isolated.
pub fn md_blocks(text: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut start = 1;
    let mut fence: Option<String> = None;
    let mut offset = 0;
    let mut starts: Vec<usize> = Vec::new();
    let flush = |current: &mut Vec<&str>, start: usize, blocks: &mut Vec<MdBlock>, starts: &mut Vec<usize>| {
        if current.is_empty() {
            return;
        }
        let source = current.join("\n");
        let end_line = start + current.len() - 1;
        let comment = COMMENT.captures(&source).filter(|c| c.get(0).is_some_and(|m| m.as_str().trim() == source.trim())).and_then(|c| {
            let whole = c.get(0)?;
            Some(DocComment { author: c[1].to_string(), body: c[2].to_string(), start: starts.get(blocks.len()).copied().unwrap_or(0) + whole.start(), end: 0 })
        });
        blocks.push(MdBlock { start_line: start, end_line, source, comment });
        current.clear();
    };
    for (i, raw) in text.split('\n').enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if let Some(open) = &fence {
            current.push(line);
            if trimmed.starts_with(open.as_str()) && trimmed.trim_start_matches(open.chars().next().unwrap_or('`')).trim().is_empty() {
                fence = None;
                flush(&mut current, start, &mut blocks, &mut starts);
            }
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if !current.is_empty() && !line.starts_with(' ') && !line.starts_with('\t') {
                flush(&mut current, start, &mut blocks, &mut starts);
            }
            if current.is_empty() {
                start = i + 1;
                starts.push(offset);
            }
            let ch = trimmed.chars().next().unwrap_or('`');
            let n = trimmed.chars().take_while(|c| *c == ch).count();
            fence = Some(ch.to_string().repeat(n));
            current.push(line);
        } else if line.trim().is_empty() {
            flush(&mut current, start, &mut blocks, &mut starts);
        } else {
            let in_alert = current.first().is_some_and(|l| parse_alert_opener(l).is_some());
            let starts_new_alert = parse_alert_opener(line).is_some();
            let breaks_alert = in_alert
                && strip_quote_prefix(line).is_none()
                && (trimmed.starts_with('#')
                    || trimmed.starts_with("- ")
                    || trimmed.starts_with("* ")
                    || trimmed.starts_with("+ ")
                    || trimmed.starts_with("---")
                    || trimmed.starts_with("***")
                    || trimmed.starts_with("___"));
            if !current.is_empty() && (starts_new_alert || breaks_alert) {
                flush(&mut current, start, &mut blocks, &mut starts);
            }
            if current.is_empty() {
                start = i + 1;
                starts.push(offset);
            }
            current.push(line);
        }
        offset += raw.len() + 1;
    }
    flush(&mut current, start, &mut blocks, &mut starts);
    // Comments know where they start in the file; recompute so remove_comment can find them.
    let all = find_comments(text);
    for b in &mut blocks {
        if let Some(c) = &mut b.comment {
            if let Some(found) = all.iter().find(|x| x.author == c.author && x.body == c.body && x.start >= c.start) {
                *c = found.clone();
            }
        }
    }
    blocks
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewerProject {
    pub id: String,
    pub name: String,
    pub root: Option<String>,
    /// Paired machine id when this project's files live on a remote machine.
    pub peer: Option<String>,
    pub docs: Vec<String>,
}

pub(super) fn normalized(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_string()
}

/// Groups files by project: the most specific root wins, a worktree belongs to its project.
/// Remote files are grouped by remote machine (and remote workspace when known).
pub fn viewer_projects(docs: &[String], workspaces: &[Workspace]) -> Vec<ViewerProject> {
    // Only this machine's workspaces: a paired machine's can have the same folder (its own files).
    let mut roots: Vec<(&Workspace, String)> = workspaces
        .iter()
        .filter(|w| w.is_user_workspace() && !w.root_dir.is_empty())
        .flat_map(|w| std::iter::once(w.root_dir.clone()).chain(w.panes.iter().filter_map(|p| p.worktree.as_ref().map(|t| t.path.clone()))).map(move |r| (w, normalized(&expand(&r)))))
        .collect();
    roots.sort_by_key(|(_, r)| std::cmp::Reverse(r.len()));
    let mut groups: Vec<ViewerProject> = Vec::new();
    for path in docs {
        if let (Some(peer), rpath) = connect_files::split_doc(path) {
            let file = normalized(rpath);
            let mut remote_ws = connect_files::workspaces_of(peer);
            remote_ws.sort_by_key(|w| std::cmp::Reverse(normalized(&w.root_dir).len()));
            let owner = remote_ws.iter().find(|w| {
                let r = normalized(&w.root_dir);
                !r.is_empty() && file.starts_with(&format!("{r}/"))
            });
            let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "Remote".to_string());
            let (id, name, root) = match owner {
                Some(w) => (format!("remote:{peer}:{}", w.id), format!("{machine} · {}", w.name), Some(w.root_dir.clone())),
                None => (format!("remote:{peer}"), machine, None),
            };
            match groups.iter_mut().find(|g| g.id == id) {
                Some(g) => g.docs.push(path.clone()),
                None => groups.push(ViewerProject { id, name, root, peer: Some(peer.to_string()), docs: vec![path.clone()] }),
            }
            continue;
        }
        let file = normalized(path);
        let owner = roots.iter().find(|(_, r)| file.starts_with(&format!("{r}/"))).map(|(w, _)| *w);
        let id = owner.map_or_else(|| "__other_files__".to_string(), |w| w.id.clone());
        match groups.iter_mut().find(|g| g.id == id) {
            Some(g) => g.docs.push(path.clone()),
            None => groups.push(ViewerProject {
                id,
                name: owner.map_or_else(|| "Other files".to_string(), |w| w.name.clone()),
                root: owner.map(|w| w.root_dir.clone()),
                peer: None,
                docs: vec![path.clone()],
            }),
        }
    }
    groups
}

pub(crate) fn expand(path: &str) -> String {
    match (path, dirs::home_dir()) {
        ("~", Some(h)) => h.display().to_string(),
        (p, Some(h)) if p.starts_with("~/") => format!("{}{}", h.display(), &p[1..]),
        (p, _) => p.to_string(),
    }
}

fn doc_path(doc: &str) -> &str {
    connect_files::split_doc(doc).1
}

fn extension(path: &str) -> String {
    file_name(path).rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map_or(String::new(), |(_, e)| e.to_lowercase())
}

fn file_name(path: &str) -> &str {
    let actual = doc_path(path);
    actual.rsplit(['/', '\\']).next().unwrap_or(actual)
}

fn language_for(path: &str) -> String {
    let name = file_name(path);
    match name {
        "Makefile" | "makefile" | "GNUmakefile" => "make".to_string(),
        "Dockerfile" | "Containerfile" => "dockerfile".to_string(),
        ".bashrc" | ".bash_profile" | ".zshrc" | ".zprofile" | ".profile" => "bash".to_string(),
        _ => {
            let ext = extension(path);
            if ext.is_empty() { name.to_string() } else { ext }
        }
    }
}

/// A tab's name: the file name, with its folder when another open file shares it.
fn tab_label(path: &str, docs: &[String]) -> String {
    let name = file_name(path);
    if docs.iter().filter(|d| file_name(d) == name).count() < 2 {
        return name.to_string();
    }
    let parts: Vec<&str> = doc_path(path).split(['/', '\\']).collect();
    parts.len().checked_sub(2).map_or(name.to_string(), |i| format!("{}/{name}", parts[i]))
}

/// The file a markdown link points at, resolved from the document's folder: `None` for web links
/// and in-page anchors. Keeps a `:12` or `#L12` line suffix, like terminal links.
fn link_target(href: &str, doc: &str) -> Option<(String, Option<usize>)> {
    let file = href.strip_prefix("file://");
    let scheme = href.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) && !s.contains('.'));
    if href.starts_with('#') || (scheme && file.is_none() && !href.split_once(':').is_some_and(|(_, r)| r.chars().next().is_some_and(|c| c.is_ascii_digit()))) {
        return None;
    }
    let raw = file.unwrap_or(href).split('?').next().unwrap_or_default();
    let (raw, line) = match raw.rsplit_once("#L").or_else(|| raw.rsplit_once(':')) {
        Some((p, n)) if n.parse::<usize>().is_ok() => (p, n.parse().ok()),
        _ => (raw.split('#').next().unwrap_or_default(), None),
    };
    let decoded = winfer_core::folders::strip_drive_slash(&percent_decode(raw)).into_owned();
    if decoded.is_empty() { return None; }
    if let (Some(peer), rdoc) = connect_files::split_doc(doc) {
        let resolved = connect_files::resolve_remote_link(rdoc, &decoded)?;
        return Some((connect_files::remote_doc(peer, &resolved), line));
    }
    let path = std::path::Path::new(&decoded);
    let full = if path.is_absolute() { path.to_path_buf() } else { std::path::Path::new(doc).parent()?.join(path) };
    Some((full.to_string_lossy().into_owned(), line))
}

/// Wraps link destinations that hold spaces or parentheses (`[a](file:///Dir (X)/a.rs)`) in `<…>`
/// so the markdown parser reads them as links; fenced code is left alone.
fn fix_link_destinations(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut fenced = false;
    for line in src.split_inclusive('\n') {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
        }
        if fenced || !line.contains("](") {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(i) = rest.find("](") {
            let (head, tail) = rest.split_at(i + 2);
            out.push_str(head);
            let mut depth = 1usize;
            let end = tail.char_indices().find_map(|(j, ch)| {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 { return Some(j); }
                    }
                    _ => {}
                }
                None
            });
            match end {
                Some(j) if !tail.starts_with('<') && !tail[..j].contains(['<', '>', '"', '\n']) && tail[..j].contains([' ', '(']) => {
                    out.push('<');
                    out.push_str(&tail[..j]);
                    out.push('>');
                    rest = &tail[j..];
                }
                _ => rest = tail,
            }
        }
        out.push_str(rest);
    }
    out
}

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex { Some(b) => { out.push(b); i += 3; } None => { out.push(bytes[i]); i += 1; } }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn image_format_for(path: &str) -> ImageFormat {
    match extension(path).as_str() {
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "bmp" => ImageFormat::Bmp,
        "svg" => ImageFormat::Svg,
        "ico" => ImageFormat::Ico,
        _ => ImageFormat::Png,
    }
}

enum Content {
    Loading,
    Failed(String),
    Text { text: SharedString, modified: u64, line_count: usize, comments: Vec<DocComment> },
    Image(Entity<ZoomImage>),
    Video { modified: u64 },
    Pdf(PdfView),
}

#[derive(Clone, Hash, Eq, PartialEq)]
struct MermaidKey {
    theme: String,
    source: String,
    /// Quantized raster scale in 0.5x steps (e.g. 4 => 2.0x).
    scale_half: u32,
}

/// Computes the quantized Mermaid raster scale (in 0.5x steps) for `scale_factor` and `zoom`.
fn mermaid_scale_half(scale_factor: f32, zoom: Option<f32>) -> u32 {
    let sf = if scale_factor.is_finite() && scale_factor > 0.0 { scale_factor } else { 1.0 };
    let effective = (sf * zoom.unwrap_or(1.0)).clamp(1.0, 6.0);
    (effective * 2.0).ceil() as u32
}

enum MermaidState {
    Pending,
    Ready { image: Arc<Image>, width: f32, height: f32 },
    Failed(String),
}

pub struct ViewerPanel {
    state: Entity<AppState>,
    /// The file of the picture or PDF shown, so reloading it keeps its zoom (and page).
    zoom_path: Option<String>,
    shown: Option<String>,
    content: Content,
    source: bool,
    editor: Option<Entity<EditorState>>,
    editor_synced: Option<(String, u64)>,
    editing: bool,
    edit_base: u64,
    conflict: bool,
    composing: Option<Entity<EditorState>>,
    comment_line: usize,
    /// A file and the line to put the cursor on once its source shows.
    jump: Option<(String, usize)>,
    send_open: bool,
    poll: Option<Task<()>>,
    mermaid_cache: HashMap<MermaidKey, MermaidState>,
    mermaid_source: HashSet<usize>,
    mermaid_zoom: HashMap<usize, f32>,
    html: html::HtmlView,
    diff: diff::DiffView,
    remote_browser: Option<remote_browser::FileBrowser>,
    /// Sort and dotfile choices of the Files browser, kept across openings.
    browser_opts: file_list::ViewOptions,
    downloads: Vec<remote_browser::Download>,
    /// The file tree beside the viewer.
    tree: tree_view::TreeUi,
    download_seq: u64,
    /// In a window of its own: the header then has the button that docks it back.
    pub popped: bool,
    /// The open file's "⋯" menu, and when a click outside closed it.
    more: bool,
    more_closed: Option<std::time::Instant>,
    /// The header's tabs, and the file and tab area width they were last scrolled for.
    tabs_scroll: ScrollHandle,
    tabs_at: Option<(String, Pixels)>,
}

/// The header's dock button was pressed (in the viewer's own window).
pub struct DockViewer;

impl EventEmitter<DockViewer> for ViewerPanel {}

/// Space around a picture or PDF page at 100%.
const ZOOM_INSET: f32 = 8.0;
/// How long a PDF page's size has to stay the same before it's drawn anew in it.
const PDF_SETTLE: Duration = Duration::from_millis(150);

/// A PDF and which page of it shows.
struct PdfView {
    bytes: Arc<Vec<u8>>,
    /// The size of each page.
    pages: Vec<(f32, f32)>,
    modified: u64,
    /// 1-based.
    page: usize,
    /// Fits, zooms and scrolls the page.
    view: Entity<ZoomImage>,
    /// The page `view` has.
    drawn: Option<usize>,
    /// The page and size in pixels last drawn or being drawn.
    wanted: Option<(usize, (u32, u32))>,
    render: Option<Task<()>>,
    error: Option<String>,
}

impl ViewerPanel {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |this, _, cx| this.sync(cx)).detach();
        let mut diff = diff::DiffView::default();
        // Development aid: start in the diff mode (`inline` or `split`).
        if cfg!(debug_assertions) && let Ok(mode) = std::env::var("WINFER_NATIVE_VIEWER_DIFF") {
            diff.on = true;
            diff.split = mode == "split";
        }
        Self { state, zoom_path: None, shown: None, content: Content::Loading, source: false, editor: None, editor_synced: None, editing: false, edit_base: 0, conflict: false, composing: None, comment_line: 0, jump: None, send_open: false, poll: None, mermaid_cache: HashMap::new(), mermaid_source: HashSet::new(), mermaid_zoom: HashMap::new(), html: Default::default(), diff, remote_browser: None, browser_opts: Default::default(), downloads: Vec::new(), download_seq: 0, tree: tree_view::TreeUi::new(), popped: false, more: false, more_closed: None, tabs_scroll: ScrollHandle::new(), tabs_at: None }
    }

    /// Shows `path` (absolute local path or `remote:<peer>:<path>`), opening its tab;
    /// `background` leaves the side panel as it is.
    /// A file with a preview opens in it, whatever `line` says.
    pub fn open(&mut self, path: String, line: Option<usize>, background: bool, cx: &mut Context<Self>) {
        if !background {
            self.remote_browser = None;
        }
        self.jump = line.map(|line| (path.clone(), line));
        self.source = false;
        self.state.update(cx, |s, cx| {
            let groups = viewer_projects(&s.viewer.docs, &s.workspaces);
            if !s.viewer.docs.contains(&path) {
                s.viewer.docs.push(path.clone());
            }
            let fresh = viewer_projects(&s.viewer.docs, &s.workspaces);
            let previous = groups.iter().find(|g| s.viewer.active.as_ref().is_some_and(|a| g.docs.contains(a)));
            let target = fresh.iter().find(|g| g.docs.contains(&path));
            if let (Some(previous), Some(target), Some(active)) = (previous, target, s.viewer.active.clone()) {
                if previous.id != target.id {
                    s.viewer.active_by_project.insert(previous.id.clone(), active);
                }
            }
            s.viewer.active = Some(path.clone());
            if !background {
                s.show_side_panel(crate::model::SidePanel::Viewer);
            }
            cx.notify();
        });
        // `sync` only redraws when another file is picked.
        cx.notify();
    }

    /// Opens a file located on a paired remote machine in the right side panel.
    pub fn open_remote(&mut self, peer: &str, path: String, line: Option<usize>, background: bool, cx: &mut Context<Self>) {
        self.open(connect_files::remote_doc(peer, &winfer_core::folders::strip_drive_slash(&path)), line, background, cx);
    }

    /// A paired machine came back online: retry if we're currently showing a failed doc from it.
    pub fn on_peer_up(&mut self, peer: &str, cx: &mut Context<Self>) {
        if matches!(self.content, Content::Failed(_))
            && self.shown.as_deref().and_then(|d| connect_files::split_doc(d).0) == Some(peer)
        {
            self.load(cx);
        }
        cx.notify();
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let active = self.state.read(cx).viewer.active.clone();
        if active != self.shown {
            self.shown = active;
            self.editor = None;
            self.editor_synced = None;
            self.editing = false;
            self.composing = None;
            self.conflict = false;
            self.source = false;
            self.send_open = false;
            self.more = false;
            self.tree.menu = false;
            self.mermaid_source.clear();
            self.mermaid_zoom.clear();
            self.load(cx);
            self.start_polling(cx);
        }
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.shown.clone() else {
            self.poll = None;
            return;
        };
        if IMAGE.contains(&extension(&path).as_str()) {
            self.poll = None;
            return;
        }
        let remote = connect_files::split_doc(&path).0.map(|p| (p.to_string(), connect_files::split_doc(&path).1.to_string()));
        let interval = if remote.is_some() { REMOTE_POLL } else { POLL };
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                let modified = match &remote {
                    Some((peer, rpath)) => {
                        match connect_files::call(peer, "stat", json!({ "path": rpath })).await {
                            Ok(v) => v["modified"].as_u64(),
                            Err(_) => continue,
                        }
                    }
                    None => {
                        let p = path.clone();
                        match backend::background(move || files::files_modified(p)).await {
                            Ok(m) => m,
                            Err(_) => continue,
                        }
                    }
                };
                let stale = this.update(cx, |this, _| match &this.content {
                    Content::Text { modified: known, .. } => !this.editing && modified.is_some_and(|m| m != *known),
                    Content::Pdf(pdf) => modified.is_some_and(|m| m != pdf.modified),
                    Content::Video { modified: known } => modified.is_some_and(|m| m != *known),
                    _ => false,
                });
                match stale {
                    Ok(true) => {
                        let _ = this.update(cx, |this, cx| this.load(cx));
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        }));
    }

    fn show_image(&mut self, source: zoom_image::Source, cx: &mut Context<Self>) {
        match &self.content {
            Content::Image(image) if self.zoom_path == self.shown => image.update(cx, |image, cx| image.set_source(source, cx)),
            _ => {
                let app = self.state.clone();
                self.content = Content::Image(cx.new(|cx| ZoomImage::new(app, source, ZOOM_INSET, true, cx)));
                self.zoom_path = self.shown.clone();
            }
        }
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.shown.clone() else {
            self.content = Content::Loading;
            return cx.notify();
        };
        let remote = connect_files::split_doc(&path).0.map(|p| (p.to_string(), connect_files::split_doc(&path).1.to_string()));
        if IMAGE.contains(&extension(&path).as_str()) {
            match remote {
                None => {
                    self.show_image(zoom_image::Source::File(PathBuf::from(&path)), cx);
                    return cx.notify();
                }
                Some((peer, rpath)) => {
                    if !matches!(self.content, Content::Image(_)) {
                        self.content = Content::Loading;
                    }
                    cx.notify();
                    cx.spawn(async move |this, cx| {
                        let read = match connect_files::call(&peer, "read_bytes", json!({ "path": rpath })).await {
                            Ok(v) => match v["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) {
                                Some(bytes) => Ok(Arc::new(Image::from_bytes(image_format_for(&rpath), bytes))),
                                None => Err("Invalid image response from remote machine.".to_string()),
                            },
                            Err(e) => Err(e),
                        };
                        let _ = this.update(cx, |this, cx| {
                            if this.shown.as_ref() != Some(&path) {
                                return;
                            }
                            match read {
                                Ok(image) => this.show_image(zoom_image::Source::Data(image), cx),
                                Err(err) => this.content = Content::Failed(err),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    return;
                }
            }
        }
        if extension(&path) == "pdf" {
            return self.load_pdf(path, cx);
        }
        // The player reads the file itself, a part at a time.
        if video::is_video(&path) {
            match remote {
                None => {
                    self.content = match files::files_modified(expand(&path)) {
                        Some(modified) => Content::Video { modified },
                        None => Content::Failed(format!("can't open {path}")),
                    };
                    return cx.notify();
                }
                Some((peer, rpath)) => {
                    if !matches!(self.content, Content::Video { .. }) {
                        self.content = Content::Loading;
                    }
                    cx.notify();
                    cx.spawn(async move |this, cx| {
                        let stat = connect_files::call(&peer, "stat", json!({ "path": rpath })).await;
                        let _ = this.update(cx, |this, cx| {
                            if this.shown.as_ref() != Some(&path) {
                                return;
                            }
                            this.content = match stat {
                                Ok(v) if v["exists"] == true && v["isFile"] == true => Content::Video { modified: v["modified"].as_u64().unwrap_or(0) },
                                Ok(_) => Content::Failed(format!("can't open {rpath}")),
                                Err(err) => Content::Failed(err),
                            };
                            cx.notify();
                        });
                    })
                    .detach();
                    return;
                }
            }
        }
        if matches!(self.content, Content::Failed(_)) {
            self.content = Content::Loading;
        }
        cx.spawn(async move |this, cx| {
            let read = match remote {
                Some((peer, rpath)) => connect_files::call(&peer, "read_text", json!({ "path": rpath })).await.map(|v| {
                    let text = v["text"].as_str().unwrap_or_default().to_string();
                    (text, v["modified"].as_u64().unwrap_or(0))
                }),
                None => {
                    let target = path.clone();
                    tauri::async_runtime::spawn(async move {
                        let file = files::files_read_text(target).await?;
                        let v = serde_json::to_value(file).map_err(|e| e.to_string())?;
                        let text = v["text"].as_str().unwrap_or_default().to_string();
                        Ok::<_, String>((text, v["modified"].as_u64().unwrap_or(0)))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.shown.as_ref() != Some(&path) {
                    return;
                }
                this.content = match read {
                    Ok((text, modified)) => {
                        let line_count = text.split('\n').count();
                        let comments = find_comments(&text);
                        Content::Text { text: text.into(), modified, line_count, comments }
                    }
                    Err(err) => Content::Failed(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn load_pdf(&mut self, path: String, cx: &mut Context<Self>) {
        if !matches!(self.content, Content::Pdf(_)) || self.zoom_path != self.shown {
            self.content = Content::Loading;
        }
        let remote = connect_files::split_doc(&path).0.map(|p| (p.to_string(), connect_files::split_doc(&path).1.to_string()));
        cx.spawn(async move |this, cx| {
            let read = match remote {
                Some((peer, rpath)) => match connect_files::call(&peer, "read_bytes", json!({ "path": rpath })).await {
                    Ok(v) => {
                        let modified = v["modified"].as_u64().unwrap_or(0);
                        let raw = v["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok());
                        match raw {
                            Some(bytes) => {
                                let bytes = Arc::new(bytes);
                                let b = bytes.clone();
                                backend::background(move || crate::pdf::page_sizes(&b))
                                    .await
                                    .map_err(|e| e.to_string())
                                    .and_then(|r| r)
                                    .map(|pages| (bytes, pages, modified))
                            }
                            None => Err("Invalid PDF response from remote machine.".to_string()),
                        }
                    }
                    Err(e) => Err(e),
                },
                None => {
                    let target = path.clone();
                    backend::background(move || {
                        let modified = files::files_modified(target.clone()).unwrap_or(0);
                        let len = std::fs::metadata(expand(&target)).map_err(|e| format!("can't open {target}: {e}"))?.len();
                        if len > 200 * 1024 * 1024 {
                            return Err(format!("{target} is too big"));
                        }
                        let bytes = Arc::new(std::fs::read(expand(&target)).map_err(|e| e.to_string())?);
                        let pages = crate::pdf::page_sizes(&bytes)?;
                        Ok::<_, String>((bytes, pages, modified))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.shown.as_ref() != Some(&path) {
                    return;
                }
                match read {
                    Ok((bytes, pages, modified)) => this.show_pdf(bytes, pages, modified, cx),
                    Err(err) => this.content = Content::Failed(format!("Couldn't display PDF: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows a PDF with pages of the sizes `pages` (at least one).
    fn show_pdf(&mut self, bytes: Arc<Vec<u8>>, pages: Vec<(f32, f32)>, modified: u64, cx: &mut Context<Self>) {
        match &mut self.content {
            Content::Pdf(pdf) if self.zoom_path == self.shown => {
                pdf.page = pdf.page.clamp(1, pages.len());
                (pdf.bytes, pdf.pages, pdf.modified, pdf.wanted) = (bytes, pages, modified, None);
            }
            _ => {
                let app = self.state.clone();
                let blank = zoom_image::Source::Page { size: pages[0], raster: None };
                let view = cx.new(|cx| ZoomImage::new(app, blank, ZOOM_INSET, true, cx));
                cx.subscribe(&view, |this, _, _: &zoom_image::Rescaled, cx| this.render_pdf(cx)).detach();
                self.content = Content::Pdf(PdfView { bytes, pages, modified, page: 1, view, drawn: None, wanted: None, render: None, error: None });
                self.zoom_path = self.shown.clone();
            }
        }
        self.render_pdf(cx);
        cx.notify();
    }

    /// Draws the current page in the size it's shown at, unless it has it. While that size keeps
    /// changing (a panel being dragged) the page is only scaled, and drawn once it's settled.
    fn render_pdf(&mut self, cx: &mut Context<Self>) {
        let Content::Pdf(pdf) = &mut self.content else { return };
        let (page, size) = (pdf.page, pdf.pages[pdf.page - 1]);
        let Some(pixels) = pdf.view.read(cx).device_size(size) else { return };
        if pdf.wanted == Some((page, pixels)) {
            return;
        }
        let settle = pdf.wanted.is_some_and(|(p, _)| p == page);
        pdf.wanted = Some((page, pixels));
        pdf.error = None;
        let bytes = pdf.bytes.clone();
        pdf.render = Some(cx.spawn(async move |this, cx| {
            if settle {
                cx.background_executor().timer(PDF_SETTLE).await;
            }
            let drawn = cx.background_spawn(async move {
                crate::pdf::render_page(&bytes, page - 1, pixels).map(|bgra| Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(bgra)])))
            });
            let drawn = drawn.await;
            let _ = this.update(cx, |this, cx| {
                let Content::Pdf(pdf) = &mut this.content else { return };
                match drawn {
                    Ok(raster) => {
                        pdf.drawn = Some(page);
                        pdf.view.update(cx, |view, cx| view.set_source(zoom_image::Source::Page { size, raster: Some(raster) }, cx));
                    }
                    Err(err) => pdf.error = Some(err),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn pdf_go(&mut self, page: usize, cx: &mut Context<Self>) {
        let Content::Pdf(pdf) = &mut self.content else { return };
        pdf.page = page.clamp(1, pdf.pages.len());
        self.render_pdf(cx);
    }

    /// The row over a picture or PDF page.
    fn zoom_bar(c: Colors) -> Div {
        div().flex().flex_shrink_0().items_center().justify_center().gap_2().px_2().py_1().overflow_hidden().whitespace_nowrap().text_xs().text_color(c.muted)
    }

    fn zoom_bar_button(c: Colors, id: &'static str, icon: IconName, enabled: bool) -> Stateful<Div> {
        div().id(id).flex_shrink_0().p_1().rounded_md().text_color(if enabled { c.muted } else { c.subtle }).when(enabled, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover))).child(Icon::new(icon).size(px(14.0)))
    }

    /// Zoom out, back to 100% (all of it in view) and in.
    fn zoom_buttons(view: &Entity<ZoomImage>, c: Colors, cx: &App) -> [Stateful<Div>; 3] {
        let (percent, out, further) = { let v = view.read(cx); (v.percent(), v.can_zoom_out(), v.can_zoom_in()) };
        let zoom = |by: f32| {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| view.update(cx, |v, cx| v.zoom_by(by, None, cx))
        };
        let fit = view.clone();
        [
            Self::zoom_bar_button(c, "zoom-out", IconName::Minus, out).on_click(zoom(1.0 / zoom_image::STEP)),
            div().id("zoom-fit").flex_shrink_0().min_w(px(36.0)).px_1().text_center().rounded_sm().cursor_pointer().hover(move |d| d.bg(c.hover))
                .tooltip(kit::tip("Show all of it (100%)"))
                .on_click(move |_, _, cx| fit.update(cx, |v, cx| v.reset(cx)))
                .child(format!("{percent}%")),
            Self::zoom_bar_button(c, "zoom-in", IconName::Plus, further).on_click(zoom(zoom_image::STEP)),
        ]
    }

    fn render_image(view: &Entity<ZoomImage>, c: Colors, cx: &App) -> AnyElement {
        div().size_full().flex().flex_col()
            .child(Self::zoom_bar(c).children(Self::zoom_buttons(view, c, cx)))
            .child(div().flex_1().min_h_0().child(view.clone()))
            .into_any_element()
    }

    fn render_pdf_view(pdf: &PdfView, c: Colors, cx: &Context<Self>) -> AnyElement {
        let (page, pages) = (pdf.page, pdf.pages.len());
        let bar = Self::zoom_bar(c)
            .child(Self::zoom_bar_button(c, "pdf-prev", IconName::ChevronLeft, page > 1).on_click(cx.listener(move |this, _, _, cx| this.pdf_go(page - 1, cx))))
            .child(format!("Page {page} of {pages}"))
            .child(Self::zoom_bar_button(c, "pdf-next", IconName::ChevronRight, page < pages).on_click(cx.listener(move |this, _, _, cx| this.pdf_go(page + 1, cx))))
            .child(div().flex_shrink_0().h(px(12.0)).w(px(1.0)).bg(c.border))
            .children(Self::zoom_buttons(&pdf.view, c, cx))
            // Not while a page that shows is drawn sharper: it would flicker as the panel is resized.
            .when(pdf.drawn != Some(page) && pdf.error.is_none(), |d| d.child(div().text_color(c.subtle).child("Rendering…")));
        let body = match &pdf.error {
            Some(err) => div().p_4().text_xs().text_color(c.danger).child(format!("Couldn't display PDF: {err}")).into_any_element(),
            None => pdf.view.clone().into_any_element(),
        };
        div().size_full().flex().flex_col().child(bar).child(div().flex_1().min_h_0().child(body)).into_any_element()
    }

    pub fn close(&mut self, path: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let group = viewer_projects(&s.viewer.docs, &s.workspaces).into_iter().find(|g| g.docs.iter().any(|d| d == path));
            let siblings: Vec<String> = group.as_ref().map(|g| g.docs.iter().filter(|d| *d != path).cloned().collect()).unwrap_or_default();
            let index = if siblings.is_empty() { s.viewer.docs.iter().position(|d| d == path) } else { group.as_ref().and_then(|g| g.docs.iter().position(|d| d == path)) }.unwrap_or(0);
            s.viewer.docs.retain(|d| d != path);
            let candidates = if siblings.is_empty() { s.viewer.docs.clone() } else { siblings };
            if s.viewer.active.as_deref() == Some(path) {
                s.viewer.active = candidates.get(index.min(candidates.len().saturating_sub(1))).cloned();
            }
            s.viewer.active_by_project.retain(|_, v| v != path);
            cx.notify();
        });
    }

    fn select_project(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let groups = viewer_projects(&s.viewer.docs, &s.workspaces);
            let Some(target) = groups.iter().find(|g| g.id == id) else { return };
            if let Some(active) = s.viewer.active.clone() {
                if let Some(current) = groups.iter().find(|g| g.docs.contains(&active)) {
                    s.viewer.active_by_project.insert(current.id.clone(), active);
                }
            }
            let remembered = s.viewer.active_by_project.get(id).filter(|r| target.docs.contains(r)).cloned();
            s.viewer.active = remembered.or_else(|| target.docs.first().cloned());
            cx.notify();
        });
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Open".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |this, cx| {
                    for path in paths {
                        this.open(path.display().to_string(), None, false, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn sync_editor(&mut self, path: &str, text: &SharedString, modified: u64, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        if let Some(editor) = self.editor.clone() {
            let synced = self.editor_synced.as_ref().is_some_and(|(p, m)| p == path && *m == modified);
            if !self.editing && !synced {
                let next = text.to_string();
                editor.update(cx, |state, cx| {
                    if state.value().as_ref() != next.as_str() {
                        state.set_value(next, window, cx);
                    }
                });
                self.editor_synced = Some((path.to_string(), modified));
            }
            return editor;
        }
        let lang = language_for(path);
        let initial = text.to_string();
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).language(lang).soft_wrap(false);
            state.set_value(initial, window, cx);
            state
        });
        self.editor = Some(editor.clone());
        self.editor_synced = Some((path.to_string(), modified));
        editor
    }

    fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Content::Text { text, modified, .. }) = (self.shown.clone(), &self.content) else { return };
        let (text, modified) = (text.clone(), *modified);
        let editor = self.sync_editor(&path, &text, modified, window, cx);
        editor.update(cx, |state, cx| {
            state.set_readonly(false, cx);
            state.focus(window, cx);
        });
        self.edit_base = modified;
        self.editing = true;
        self.conflict = false;
        self.composing = None;
        cx.notify();
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = false;
        self.conflict = false;
        if let (Some(editor), Some(path), Content::Text { text, modified, .. }) = (self.editor.clone(), self.shown.clone(), &self.content) {
            let (text, modified) = (text.clone(), *modified);
            editor.update(cx, |state, cx| {
                state.set_readonly(true, cx);
                if state.value().as_ref() != text.as_ref() {
                    state.set_value(text.to_string(), window, cx);
                }
            });
            self.editor_synced = Some((path, modified));
        }
        cx.notify();
    }

    fn save_draft(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        let (Some(editor), Some(path)) = (self.editor.clone(), self.shown.clone()) else { return };
        let text = editor.read(cx).value().to_string();
        let expected = (!overwrite).then_some(self.edit_base);
        self.write(path, text, expected, true, cx);
    }

    /// Saves `text`; a changed file reports a conflict instead of being overwritten.
    fn write(&mut self, path: String, text: String, expected: Option<u64>, from_editor: bool, cx: &mut Context<Self>) {
        let remote = connect_files::split_doc(&path).0.map(|p| (p.to_string(), connect_files::split_doc(&path).1.to_string()));
        cx.spawn(async move |this, cx| {
            let saved = match remote {
                Some((peer, rpath)) => connect_files::call(&peer, "write_text", json!({ "path": rpath, "text": text, "expected": expected }))
                    .await
                    .map(|v| v["modified"].as_u64().unwrap_or(0)),
                None => tauri::async_runtime::spawn(async move { files::files_write_text(path, text, expected).await })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r),
            };
            let _ = this.update(cx, |this, cx| {
                match saved {
                    Ok(_) => {
                        if from_editor {
                            this.editing = false;
                        }
                        this.conflict = false;
                        this.load(cx);
                    }
                    Err(err) if from_editor && err == "changed" => this.conflict = true,
                    Err(err) if from_editor => {
                        this.editing = false;
                        this.conflict = false;
                        this.content = Content::Failed(err);
                    }
                    Err(err) => this.content = Content::Failed(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_comment(&mut self, after_line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| EditorState::new(window, cx));
        editor.read(cx).focus_handle(cx).focus(window, cx);
        self.comment_line = after_line;
        self.composing = Some(editor);
        cx.notify();
    }

    fn submit_comment(&mut self, cx: &mut Context<Self>) {
        let (Some(composer), Some(path), Content::Text { text, modified, .. }) = (self.composing.take(), self.shown.clone(), &self.content) else { return };
        let body = composer.read(cx).value().to_string();
        if body.trim().is_empty() {
            return cx.notify();
        }
        let updated = insert_comment(text, self.comment_line, &body, "user");
        let modified = *modified;
        self.write(path, updated, Some(modified), false, cx);
    }

    fn remove_comment_at(&mut self, start: usize, cx: &mut Context<Self>) {
        let (Some(path), Content::Text { text, modified, .. }) = (self.shown.clone(), &self.content) else { return };
        let updated = remove_comment(text, start);
        let modified = *modified;
        self.write(path, updated, Some(modified), false, cx);
    }

    fn send_comments(&mut self, pane: String, count: usize, cx: &mut Context<Self>) {
        let Some(path) = self.shown.clone() else { return };
        let display = doc_path(&path);
        self.send_open = false;
        let what = if count == 1 { "a review comment".to_string() } else { format!("{count} review comments") };
        let text = format!("I left {what} in {display} (HTML comments like <!-- @user: … --> after the part they're about). Read the file, address them, and remove each comment once it's handled (or reply with <!-- @agent: … -->).");
        if let Some(session) = SESSIONS.get(&pane) {
            session.send(&format!("\x1b[200~{text}\x1b[201~"));
            cx.spawn(async move |_, cx| {
                // Lets the paste land before submitting it.
                cx.background_executor().timer(Duration::from_millis(80)).await;
                session.send("\r");
            })
            .detach();
        }
        cx.notify();
    }

    fn ensure_mermaid(&mut self, theme_id: &str, code: &str, scale_half: u32, cx: &mut Context<Self>) -> &MermaidState {
        let key = MermaidKey { theme: theme_id.to_string(), source: code.to_string(), scale_half };
        if !self.mermaid_cache.contains_key(&key) {
            if self.mermaid_cache.len() >= 64 {
                self.mermaid_cache.clear();
            }
            self.mermaid_cache.insert(key.clone(), MermaidState::Pending);
            let k = key.clone();
            let scale = scale_half as f32 / 2.0;
            cx.spawn(async move |this, cx| {
                let (src, th) = (k.source.clone(), k.theme.clone());
                let res = backend::background(move || crate::mermaid::render_png_scaled(&src, &th, scale))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                let _ = this.update(cx, |this, cx| {
                    let state = match res {
                        Ok(d) => MermaidState::Ready {
                            image: Arc::new(Image::from_bytes(ImageFormat::Png, d.png)),
                            width: d.width,
                            height: d.height,
                        },
                        Err(err) => MermaidState::Failed(err),
                    };
                    this.mermaid_cache.insert(k, state);
                    cx.notify();
                });
            })
            .detach();
        }
        // If the requested resolution is still rendering, keep showing any already-cached scale
        // for the same diagram so zooming or moving displays does not flicker.
        if matches!(self.mermaid_cache.get(&key), Some(MermaidState::Pending)) {
            if let Some((_, fallback)) = self
                .mermaid_cache
                .iter()
                .filter(|(k, v)| k.theme == theme_id && k.source == code && matches!(v, MermaidState::Ready { .. }))
                .max_by_key(|(k, _)| k.scale_half)
            {
                return fallback;
            }
        }
        self.mermaid_cache.get(&key).expect("mermaid state inserted")
    }

    fn render_alert(&self, id: SharedString, alert: AlertBlock, doc: String, link_panel: WeakEntity<Self>, c: Colors) -> AnyElement {
        let accent = alert.kind.color(c);
        let bg = theme::blend(c.panel, accent, if c.light { 0.06 } else { 0.09 });
        let border = Hsla { a: if c.light { 0.25 } else { 0.22 }, ..accent };
        let mut inner = div()
            .flex_1()
            .min_w_0()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(accent)
                    .child(Icon::new(alert.kind.icon()).size(px(14.0)).text_color(accent))
                    .child(alert.kind.label()),
            );
        if !alert.body.trim().is_empty() {
            inner = inner.child(
                TextView::markdown(id, SharedString::from(fix_link_destinations(&alert.body)))
                    .selectable(true)
                    .on_link_click(move |href, _, _, cx| match link_target(href, &doc) {
                        Some((target, line)) => {
                            link_panel.update(cx, |this, cx| this.open(target, line, false, cx)).ok();
                        }
                        None if !href.starts_with('#') => cx.open_url(href),
                        None => {}
                    }),
            );
        }
        div()
            .w_full()
            .rounded_md()
            .overflow_hidden()
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .flex_row()
            .child(div().w(px(3.0)).flex_shrink_0().bg(accent))
            .child(inner)
            .into_any_element()
    }

    fn render_mermaid_card(
        &mut self,
        key_id: String,
        block_line: usize,
        raw_fence: String,
        code: &str,
        theme_id: &str,
        scale_factor: f32,
        allow_source_toggle: bool,
        pad_right_for_comment: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let show_source = allow_source_toggle && self.mermaid_source.contains(&block_line);
        let zoom = self.mermaid_zoom.get(&block_line).copied();
        let copy = code.to_string();
        let mut actions = div().flex().items_center().gap_1().when(pad_right_for_comment, |d| d.mr_6());
        if !show_source {
            let cur = zoom.unwrap_or(1.0);
            let can_out = zoom.map_or(true, |z| z > 0.25);
            let can_in = cur < 3.0;
            let zoom_label = match zoom {
                None => "Fit".to_string(),
                Some(z) => format!("{}%", (z * 100.0).round()),
            };
            let zoom_tip = SharedString::from(if zoom.is_none() { "Actual size (100%)" } else { "Fit to width" });
            actions = actions
                .child(
                    div()
                        .id(SharedString::from(format!("{key_id}-zout")))
                        .rounded_sm()
                        .p_1()
                        .text_color(if can_out { c.subtle } else { Hsla { a: 0.35, ..c.subtle } })
                        .when(can_out, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !can_out {
                                return;
                            }
                            let next = (this.mermaid_zoom.get(&block_line).copied().unwrap_or(1.0) - 0.25).clamp(0.25, 3.0);
                            this.mermaid_zoom.insert(block_line, next);
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::Minus).size(px(11.0))),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{key_id}-zfit")))
                        .rounded_sm()
                        .px_1()
                        .py_0p5()
                        .text_size(px(10.5))
                        .text_color(if zoom.is_some() { c.accent } else { c.muted })
                        .cursor_pointer()
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .tooltip(move |window, cx| Tooltip::new(zoom_tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.mermaid_zoom.remove(&block_line).is_none() {
                                this.mermaid_zoom.insert(block_line, 1.0);
                            }
                            cx.notify();
                        }))
                        .child(zoom_label),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{key_id}-zin")))
                        .rounded_sm()
                        .p_1()
                        .text_color(if can_in { c.subtle } else { Hsla { a: 0.35, ..c.subtle } })
                        .when(can_in, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !can_in {
                                return;
                            }
                            let next = (this.mermaid_zoom.get(&block_line).copied().unwrap_or(1.0) + 0.25).clamp(0.25, 3.0);
                            this.mermaid_zoom.insert(block_line, next);
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::Plus).size(px(11.0))),
                )
                .child(div().h(px(11.0)).w(px(1.0)).mx_0p5().bg(c.border));
        }
        if allow_source_toggle {
            let toggle_tip = SharedString::from(if show_source { "Show diagram" } else { "Show source" });
            actions = actions.child(
                div()
                    .id(SharedString::from(format!("{key_id}-toggle")))
                    .rounded_sm()
                    .p_1()
                    .cursor_pointer()
                    .text_color(if show_source { c.accent } else { c.subtle })
                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(move |window, cx| Tooltip::new(toggle_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.mermaid_source.remove(&block_line) {
                            this.mermaid_source.insert(block_line);
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(if show_source { IconName::Eye } else { IconName::Code }).size(px(12.0))),
            );
        }
        actions = actions.child(
            div()
                .id(SharedString::from(format!("{key_id}-copy")))
                .rounded_sm()
                .p_1()
                .cursor_pointer()
                .text_color(c.subtle)
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(|window, cx| Tooltip::new("Copy mermaid source").build(window, cx))
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())))
                .child(Icon::new(IconName::Copy).size(px(12.0))),
        );
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .px_2p5()
            .py_1()
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(T_XS)
                    .text_color(c.muted)
                    .child(Icon::new(IconName::Workflow).size(px(12.0)).text_color(c.subtle))
                    .child("mermaid"),
            )
            .child(actions);

        let body: AnyElement = if show_source {
            div()
                .p_2()
                .child(TextView::markdown(SharedString::from(format!("{key_id}-src")), SharedString::from(raw_fence)).selectable(true))
                .into_any_element()
        } else {
            let scale_half = mermaid_scale_half(scale_factor, zoom);
            match self.ensure_mermaid(theme_id, code, scale_half, cx) {
                MermaidState::Pending => div()
                    .p_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(c.subtle)
                    .child("Rendering diagram…")
                    .into_any_element(),
                MermaidState::Ready { image, width, height } => {
                    let aspect = (*width / height.max(1.0)).max(0.05);
                    let (img_w, img_h) = (*width, *height);
                    let image = image.clone();
                    if let Some(z) = zoom {
                        div()
                            .id(SharedString::from(format!("{key_id}-scroll")))
                            .w_full()
                            .overflow_x_scroll()
                            .p_3()
                            .child(
                                div()
                                    .w(px(img_w * z))
                                    .h(px(img_h * z))
                                    .flex_shrink_0()
                                    .child(img(image).size_full().object_fit(ObjectFit::Contain)),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .p_3()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .w(px(img_w))
                                    .max_w_full()
                                    .aspect_ratio(aspect)
                                    .child(img(image).size_full().object_fit(ObjectFit::Contain)),
                            )
                            .into_any_element()
                    }
                }
                MermaidState::Failed(err) => {
                    let err = err.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .p_2p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .text_color(c.danger)
                                .child(Icon::new(IconName::TriangleAlert).size(px(13.0)).text_color(c.danger))
                                .child(format!("Couldn't render Mermaid diagram: {err}")),
                        )
                        .child(TextView::markdown(SharedString::from(format!("{key_id}-fallback")), SharedString::from(raw_fence)).selectable(true))
                        .into_any_element()
                }
            }
        };

        div()
            .w_full()
            .rounded_md()
            .overflow_hidden()
            .bg(c.raised)
            .border_1()
            .border_color(c.edge)
            .flex()
            .flex_col()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    fn render_mermaid_file(&mut self, path: &str, text: SharedString, theme_id: &str, scale_factor: f32, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let raw_fence = format!("```mermaid\n{text}\n```");
        let card = self.render_mermaid_card(format!("mmd-file-{path}"), 0, raw_fence, text.as_ref(), theme_id, scale_factor, false, false, c, cx);
        div().id("viewer-mermaid").size_full().overflow_y_scroll().p_4().child(card).into_any_element()
    }

    /// Rendered markdown, one block at a time so a reader can comment on the one they mean.
    fn render_markdown(&mut self, path: &str, text: SharedString, theme_id: &str, scale_factor: f32, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let panel = cx.entity().downgrade();
        let commenting = self.composing.is_some().then_some(self.comment_line);
        let mut column = div().flex().flex_col().gap_2();
        for block in md_blocks(&text) {
            if let Some(note) = block.comment {
                let start = note.start;
                column = column.child(
                    div().flex().items_start().gap_2().rounded_md().bg(c.raised).border_1().border_color(c.edge).px_2().py_1().text_xs()
                        .child(div().text_color(c.accent).child(format!("@{}", note.author)))
                        .child(div().flex_1().min_w_0().text_color(c.fg).child(note.body.clone()))
                        .child(div().id(("block-note-remove", start)).cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.remove_comment_at(start, cx))).child(Icon::new(IconName::X).size(px(11.0)).text_color(c.subtle))),
                );
                continue;
            }
            let (end, id) = (block.end_line, SharedString::from(format!("md-{path}-{}", block.start_line)));
            let active = commenting == Some(end);
            let doc = path.to_string();
            let link_panel = panel.clone();
            let block_body: AnyElement = if let Some(alert) = parse_alert(&block.source) {
                self.render_alert(id, alert, doc, link_panel, c)
            } else if let Some(code) = parse_mermaid_fence(&block.source) {
                self.render_mermaid_card(
                    format!("mmd-{path}-{}", block.start_line),
                    block.start_line,
                    block.source,
                    &code,
                    theme_id,
                    scale_factor,
                    true,
                    true,
                    c,
                    cx,
                )
            } else {
                TextView::markdown(id, SharedString::from(fix_link_destinations(&block.source)))
                    .selectable(true)
                    .on_link_click(move |href, _, _, cx| match link_target(href, &doc) {
                        Some((target, line)) => {
                            link_panel.update(cx, |this, cx| this.open(target, line, false, cx)).ok();
                        }
                        None if !href.starts_with('#') => cx.open_url(href),
                        None => {}
                    })
                    .into_any_element()
            };
            column = column.child(
                div().id(SharedString::from(format!("block-{path}-{}", block.start_line))).group("md-block").relative().rounded_md().px_2().py_0p5().border_1()
                    .when(active, |d| d.bg(Hsla { a: 0.06, ..c.accent }))
                    .child(block_body)
                    .child(
                        div().id(SharedString::from(format!("block-comment-{path}-{end}"))).absolute().top(px(2.0)).right(px(2.0)).p_1().rounded_md().bg(c.raised).border_1().border_color(c.edge).cursor_pointer()
                            .opacity(0.0).group_hover("md-block", |d| d.opacity(1.0)).tooltip({ let t = SharedString::from("Comment on this block"); move |window, cx| Tooltip::new(t.clone()).build(window, cx) })
                            .on_click(cx.listener(move |this, _, window, cx| this.begin_comment(end, window, cx)))
                            .child(Icon::new(IconName::MessageSquarePlus).size(px(12.0)).text_color(c.muted)),
                    ),
            );
        }
        div().id("viewer-markdown").size_full().overflow_y_scroll().p_4().child(column).into_any_element()
    }

    fn render_code(&mut self, path: &str, text: SharedString, modified: u64, line_count: usize, font: SharedString, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.sync_editor(path, &text, modified, window, cx);
        if let Some((_, line)) = self.jump.take_if(|(file, _)| file == path) {
            let pos = Position::new(line.saturating_sub(1).min(line_count.saturating_sub(1)) as u32, 0);
            editor.update(cx, |state, cx| {
                state.unfold_at(pos, cx);
                state.set_cursor_position(pos, window, cx);
            });
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                Editor::new(&editor)
                    .appearance(false)
                    .bordered(false)
                    .readonly(!self.editing)
                    .h(relative(1.0))
                    .size_full()
                    .font_family(font)
                    .text_size(T_SM),
            )
            .into_any_element()
    }

    /// The open file's actions, added to the header's right end.
    #[allow(clippy::too_many_arguments)]
    fn file_actions(&mut self, row: Div, path: &str, is_markdown: bool, has_source_toggle: bool, narrow: bool, c: Colors, cx: &mut Context<Self>) -> Div {
        let button = move |id: &'static str, icon: IconName, active: bool| {
            kit::icon_button(c, id, true).when(active, |d| d.bg(c.active).text_color(c.accent)).child(Icon::new(icon).size(ICON_SM))
        };
        let comments = if let Content::Text { comments, .. } = &self.content { comments.iter().filter(|c| c.author == "user").count() } else { 0 };
        let remote_label = connect_files::split_doc(path).0.map(|p| crate::connect::peer_name(p).unwrap_or_else(|| "Remote".to_string()));
        let row = row.when_some(remote_label, |d, machine| d.child(crate::ui::root::machines::named_pill("viewer-machine", &machine, c)));
        if self.editing {
            return row
                .when(self.conflict, |d| d.child(div().text_xs().text_color(c.warning).child("Changed on disk")))
                .child(
                    crate::ui::kit::btn(c, "viewer-save", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Sm, true)
                        .on_click(cx.listener(|this, _, _, cx| { let overwrite = this.conflict; this.save_draft(overwrite, cx); }))
                        .child(if self.conflict { "Overwrite" } else { "Save" }),
                )
                .child(
                    div().id("viewer-cancel").rounded_md().px_2().py_1().text_xs().text_color(c.muted).cursor_pointer().hover(move |d| d.bg(c.hover))
                        .on_click(cx.listener(|this, _, window, cx| this.cancel_edit(window, cx)))
                        .child("Cancel"),
                );
        }
        let diffing = self.diff_shown();
        let split = self.diff.split;
        let text = matches!(self.content, Content::Text { .. });
        let more = self.more.then(|| self.render_more(path, is_markdown, has_source_toggle, narrow, c, cx));
        row.when_some(self.diff.counts().filter(|_| diffing), |d, (added, removed)| {
                d.child(div().flex().gap_1().mr_1().text_size(T_XS).child(div().text_color(c.success).child(format!("+{added}"))).child(div().text_color(c.danger).child(format!("−{removed}"))))
            })
            .when(diffing, |d| {
                d.child(
                    div().flex().items_center().rounded_md().border_1().border_color(c.edge).mr_1()
                        .child(button("viewer-diff-inline", IconName::Rows2, !split).tooltip(kit::tip("Inline")).on_click(cx.listener(|this, _, _, cx| this.set_diff_split(false, cx))))
                        .child(button("viewer-diff-split", IconName::Columns2, split).tooltip(kit::tip("Side by side")).on_click(cx.listener(|this, _, _, cx| this.set_diff_split(true, cx)))),
                )
            })
            // While diffing the button stays, to get back.
            .when(text && (!narrow || diffing), |d| d.child(button("viewer-diff", IconName::GitCompare, self.diff.on).tooltip(kit::tip("Changes since the last commit")).on_click(cx.listener(|this, _, _, cx| this.toggle_diff(cx)))))
            .when(has_source_toggle && !diffing && !narrow, |d| d.child(button("viewer-source", IconName::Code, self.source).tooltip(kit::tip("Source")).on_click(cx.listener(|this, _, _, cx| { this.source = !this.source; cx.notify(); }))))
            .when(text && !narrow, |d| d.child(button("viewer-edit", IconName::Pencil, false).tooltip(kit::tip("Edit")).on_click(cx.listener(|this, _, window, cx| this.begin_edit(window, cx)))))
            .when(comments > 0, |d| d.child(button("viewer-send", IconName::Send, self.send_open).tooltip(kit::tip("Send comments to an agent")).on_click(cx.listener(|this, _, _, cx| { this.send_open = !this.send_open; cx.notify(); }))))
            .child(div().relative().flex_shrink_0()
                .child(button("viewer-more", IconName::Ellipsis, self.more).on_click(cx.listener(|this, _, _, cx| {
                    if this.more_closed.take().is_some_and(|at| at.elapsed().as_millis() < 300) {
                        return;
                    }
                    this.more = !this.more;
                    cx.notify();
                })))
                .children(more))
    }

    /// The "⋯" menu: the file's path, and what has no button of its own at this width.
    fn render_more(&self, path: &str, is_markdown: bool, has_source_toggle: bool, narrow: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let (remote_peer, actual_path) = connect_files::split_doc(path);
        let text = matches!(self.content, Content::Text { .. });
        let diffing = self.diff_shown();
        let item = |id: &'static str, icon: IconName, label: &'static str, run: fn(&mut Self, &mut Window, &mut Context<Self>), cx: &mut Context<Self>| {
            div().id(id).flex().items_center().gap(SP_4).h(px(28.0)).px(SP_4).rounded(R_SM).text_size(T_SM).text_color(c.fg).cursor_pointer().hover(move |d| d.bg(c.hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.more = false;
                    run(this, window, cx);
                    cx.notify();
                }))
                .child(Icon::new(icon).size(ICON_SM).flex_shrink_0().text_color(c.subtle))
                .child(label)
        };
        let reveal_label = if cfg!(target_os = "macos") { "Show in Finder" } else if cfg!(windows) { "Show in Explorer" } else { "Show in folder" };
        let mut list = div().flex().flex_col().p(SP_2)
            .child(div().px(SP_4).py(SP_2).text_size(T_XS).text_color(c.subtle).child(actual_path.to_string()))
            .child(div().h(px(1.0)).my(SP_1).bg(c.border));
        if narrow && text {
            list = list.child(item("more-edit", IconName::Pencil, "Edit", |this, window, cx| this.begin_edit(window, cx), cx));
            if has_source_toggle && !diffing {
                list = list.child(item("more-source", IconName::Code, if self.source { "Show preview" } else { "Show source" }, |this, _, _| this.source = !this.source, cx));
            }
            if !diffing {
                list = list.child(item("more-diff", IconName::GitCompare, "Changes since the last commit", |this, _, cx| this.toggle_diff(cx), cx));
            }
        }
        if is_markdown && !diffing {
            list = list.child(item("more-comment", IconName::MessageSquarePlus, "Add a comment", |this, window, cx| {
                let last = if let Content::Text { line_count, .. } = &this.content { *line_count } else { 0 };
                this.begin_comment(last, window, cx);
            }, cx));
        }
        list = list.child(item("more-copy", IconName::Copy, "Copy path", |this, _, cx| {
            if let Some(path) = this.shown.as_deref() {
                cx.write_to_clipboard(ClipboardItem::new_string(connect_files::split_doc(path).1.to_string()));
            }
        }, cx));
        if remote_peer.is_some() {
            list = list.child(item("more-download", IconName::Download, "Download to this machine", |this, _, cx| {
                if let Some((Some(peer), path)) = this.shown.clone().as_deref().map(connect_files::split_doc) {
                    this.download_remote_file(peer.to_string(), path.to_string(), cx);
                }
            }, cx));
        } else {
            list = list
                .child(item("more-reveal", IconName::FolderOpen, reveal_label, |this, _, cx| {
                    if let Some(path) = this.shown.as_deref() {
                        cx.reveal_path(std::path::Path::new(connect_files::split_doc(path).1));
                    }
                }, cx))
                .child(item("more-open", IconName::ExternalLink, "Open in editor", |this, _, cx| {
                    let Some(path) = this.shown.as_deref().map(|p| connect_files::split_doc(p).1.to_string()) else { return };
                    let editor = this.state.read(cx).editor.clone();
                    tauri::async_runtime::spawn(async move {
                        let list = serde_json::to_value(winfer_backend::editors::editors_list().await).unwrap_or_default();
                        if let Some(id) = editor.or_else(|| list.as_array()?.first()?["id"].as_str().map(str::to_string)) {
                            let _ = winfer_backend::editors::editor_open(id, path).await;
                        }
                    });
                }, cx));
        }
        list = list.child(item("more-reload", IconName::RotateCw, "Reload", |this, _, cx| {
            this.html.loaded = None;
            this.refresh_diff();
            this.load(cx);
        }, cx));
        let panel = div().w(px(260.0)).rounded(R_LG).border_1().border_color(c.border_strong).bg(c.float).shadow_lg().occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.more = false;
                this.more_closed = Some(std::time::Instant::now());
                cx.notify();
            }))
            .child(list);
        div().absolute().top_full().left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt(SP_2).child(panel))).with_priority(10)).into_any_element()
    }
}

impl Render for ViewerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Before the header, which shows the folder the tree is rooted in.
        self.sync_tree(cx);
        let main = self.render_main(window, cx);
        let c = theme::colors(&self.state.read(cx).theme);
        self.with_tree(main, c, cx)
    }
}

impl ViewerPanel {
    fn render_main(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (theme_id, c, docs, active, workspaces) = {
            let s = self.state.read(cx);
            (s.theme.clone(), theme::colors(&s.theme), s.viewer.docs.clone(), s.viewer.active.clone(), s.workspaces.clone())
        };
        let font = crate::fonts::mono(cx);
        let groups = viewer_projects(&docs, &workspaces);
        let current = groups.iter().find(|g| active.as_ref().is_some_and(|a| g.docs.contains(a))).cloned();
        let machines = remote_browser::online_machines();
        let browsing = self.remote_browser.is_some();
        // The browser's tab strip: the active file's tab merges into the bar below it.
        let mut tabs = div().id("viewer-tabs").flex().items_end().h_full().min_w_0().overflow_x_scroll().track_scroll(&self.tabs_scroll).px(SP_4);
        let in_tabs = current.as_ref().and_then(|g| g.docs.iter().position(|d| active.as_ref() == Some(d)));
        let at = active.clone().map(|a| (a, self.tabs_scroll.bounds().size.width));
        if self.tabs_at != at && let Some(i) = in_tabs {
            self.tabs_scroll.scroll_to_item(i);
            self.tabs_at = at;
        }
        for path in current.as_ref().map_or_else(Vec::new, |g| g.docs.clone()) {
            let is_active = !browsing && active.as_ref() == Some(&path);
            let label = tab_label(&path, &docs);
            let (select, close, middle) = (path.clone(), path.clone(), path.clone());
            tabs = tabs.child(
                div().id(SharedString::from(format!("doc-{path}"))).flex().items_center().gap(SP_4).min_w(px(110.0)).max_w(px(200.0)).h(px(32.0)).rounded_tl(R_MD).rounded_tr(R_MD).pl(SP_6).pr(SP_4).text_size(T_SM).cursor_pointer()
                    .text_color(if is_active { c.fg } else { c.muted }).when(is_active, |d| d.bg(c.app)).when(!is_active, |d| d.hover(move |d| d.bg(c.hover)))
                    .relative().when(is_active, |d| d.child(super::browser::tab_foot(c.app, true)).child(super::browser::tab_foot(c.app, false)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remote_browser = None;
                        let path = select.clone();
                        this.state.update(cx, |s, cx| { s.viewer.active = Some(path); cx.notify(); });
                    }))
                    // Middle click closes, like any browser or editor.
                    .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.close(&middle, cx);
                    }))
                    .tooltip({
                        let full = SharedString::from(doc_path(&path).to_string());
                        move |window, cx| Tooltip::new(full.clone()).build(window, cx)
                    })
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        div().id(SharedString::from(format!("doc-close-{path}"))).cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.close(&close, cx); }))
                            .child(Icon::new(IconName::X).size(px(11.0)).text_color(c.subtle)),
                    ),
            );
        }
        let ext = active.as_deref().map(extension).unwrap_or_default();
        let is_markdown = matches!(ext.as_str(), "md" | "markdown" | "mdx");
        let is_mermaid = matches!(ext.as_str(), "mmd" | "mermaid");
        let is_html = active.as_deref().is_some_and(html::is_html);
        let tree_shown = self.tree_shown();
        let beside = if tree_shown && self.tree_wide() { self.tree_col_width(cx) } else { px(0.0) };
        let narrow = self.tree.width - beside < px(560.0);
        let toggle = kit::icon_button(c, "viewer-tree", true)
            .tooltip(if tree_shown { kit::tip("Hide file tree") } else { kit::tip("Show file tree") })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_tree(cx)))
            .when(tree_shown, |d| d.bg(c.active).text_color(c.fg))
            .child(Icon::new(IconName::PanelLeft).size(ICON_SM));
        let mut right = div().flex().flex_shrink_0().items_center().gap(SP_1).px(SP_3);
        let file = active.as_deref().filter(|_| !browsing);
        if let Some(path) = file {
            right = self.file_actions(right, path, is_markdown, is_markdown || is_mermaid || is_html, narrow, c, cx);
            if tree_shown || self.popped {
                right = right.child(div().h(px(16.0)).w(px(1.0)).mx(SP_2).bg(c.edge));
            }
        }
        // The line under the header is drawn first, so the active tab covers it and runs into the file.
        let mut top = div().relative().flex().flex_shrink_0().items_center().h(tree_view::STRIP_H).bg(c.panel)
            .child(div().absolute().left_0().right_0().bottom_0().h(px(1.0)).bg(c.border));
        let toggle = if tree_shown {
            Some(toggle)
        } else {
            // With the tree hidden its toggle and folder menu lead the header.
            let folder = self.tree_root_button(!narrow, false, c, cx);
            top = top.child(div().flex().flex_shrink_0().items_center().gap(SP_2).pl(SP_3).child(toggle).children(folder));
            None
        };
        top = top.child(tabs);
        if !tree_shown {
            // The tree's header has this too.
            top = top.child(
                kit::icon_button(c, "viewer-pick", true).tooltip(kit::tip("Open local file"))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))
                    .child(Icon::new(IconName::Plus).size(ICON_SM)),
            );
        }
        right = right.children(toggle).when(self.popped, |d| d.child(
            kit::icon_button(c, "viewer-dock", true).tooltip(kit::tip("Dock back into the side panel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DockViewer)))
                .child(Icon::new(IconName::PanelRight).size(ICON_SM)),
        ));
        top = top.child(div().flex_1()).child(right);

        if browsing {
            self.sync_html(window, cx);
            let browser = self.render_remote_browser(c, window, cx);
            let downloads = self.render_downloads(c, cx);
            return div().size_full().flex().flex_col().child(top).child(browser).children(downloads).into_any_element();
        }

        let Some(path) = active else {
            self.sync_html(window, cx);
            let mut empty = div().flex_1().flex().flex_col().items_center().justify_center().gap_3().p_6().text_xs().text_color(c.subtle)
                .child("No file open");
            let mut actions = div().flex().flex_wrap().items_center().justify_center().gap_1p5();
            actions = actions.child(
                div().id("viewer-empty-browse").flex().items_center().gap_1p5().rounded_md().border_1().border_color(c.edge).px_2p5().py_1().cursor_pointer().text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_click(cx.listener(|this, _, window, cx| this.browse_files(window, cx)))
                    .child(Icon::new(IconName::Folder).size(px(12.0)))
                    .child("Browse files"),
            );
            actions = actions.child(
                div().id("viewer-empty-local").flex().items_center().gap_1p5().rounded_md().border_1().border_color(c.edge).px_2p5().py_1().cursor_pointer().text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))
                    .child(Icon::new(IconName::FolderOpen).size(px(12.0)))
                    .child("Open local file"),
            );
            for (i, (peer_id, name, is_server)) in machines.into_iter().take(4).enumerate() {
                actions = actions.child(
                    div().id(("viewer-empty-remote", i)).flex().items_center().gap_1p5().rounded_md().border_1().border_color(c.edge).px_2p5().py_1().cursor_pointer().text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .on_click(cx.listener(move |this, _, window, cx| this.browse_remote(Some(peer_id.clone()), None, window, cx)))
                        .child(Icon::new(if is_server { IconName::Server } else { IconName::Monitor }).size(px(12.0)).text_color(c.accent))
                        .child(format!("Browse {name}")),
                );
            }
            empty = empty.child(actions);
            let downloads = self.render_downloads(c, cx);
            return div().size_full().flex().flex_col().child(top).child(empty).children(downloads).into_any_element();
        };
        self.sync_html(window, cx);
        let scale_factor = window.scale_factor();
        let body: AnyElement = match &self.content {
            Content::Loading => div().p_4().text_xs().text_color(c.subtle).child("Loading…").into_any_element(),
            Content::Failed(err) => div().p_4().text_xs().text_color(c.danger).child(err.clone()).into_any_element(),
            Content::Pdf(pdf) => Self::render_pdf_view(pdf, c, cx),
            Content::Video { .. } => self.render_html(c, cx),
            Content::Image(image) => Self::render_image(image, c, cx),
            Content::Text { .. } if self.diff_shown() => self.render_diff(font.clone(), c, cx),
            Content::Text { text, .. } if !self.editing && is_markdown && !self.source => {
                let text = text.clone();
                self.render_markdown(&path, text, &theme_id, scale_factor, c, cx)
            }
            Content::Text { .. } if !self.editing && is_html && !self.source => self.render_html(c, cx),
            Content::Text { text, .. } if !self.editing && is_mermaid && !self.source => {
                let text = text.clone();
                self.render_mermaid_file(&path, text, &theme_id, scale_factor, c, cx)
            }
            Content::Text { text, modified, line_count, .. } => {
                let (text, modified, line_count) = (text.clone(), *modified, *line_count);
                self.render_code(&path, text, modified, line_count, font.clone(), window, cx)
            }
        };
        let comments = match &self.content {
            Content::Text { comments, .. } if !self.editing && is_markdown => comments.clone(),
            _ => Vec::new(),
        };
        let mut notes = div().flex().flex_col().gap_1();
        for note in &comments {
            let start = note.start;
            notes = notes.child(
                div().flex().items_start().gap_2().rounded_md().bg(c.raised).border_1().border_color(c.edge).px_2().py_1().text_xs()
                    .child(div().text_color(c.accent).child(format!("@{}", note.author)))
                    .child(div().flex_1().min_w_0().text_color(c.fg).child(note.body.clone()))
                    .child(
                        div().id(("note-remove", start)).cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.remove_comment_at(start, cx)))
                            .child(Icon::new(IconName::X).size(px(11.0)).text_color(c.subtle)),
                    ),
            );
        }
        let composer = self.composing.clone();
        let send_targets: Vec<(usize, String, String)> = if self.send_open {
            let s = self.state.read(cx);
            s.active().map(|w| {
                w.ordered_panes().into_iter().filter(|p| !p.archived).enumerate().map(|(i, p)| (i + 1, p.id.clone(), s.provider_name(&p.provider))).collect()
            }).unwrap_or_default()
        } else {
            Vec::new()
        };
        let count = comments.iter().filter(|n| n.author == "user").count();
        let downloads = self.render_downloads(c, cx);
        let mut send_list = div().flex().flex_col();
        for (n, id, name) in send_targets {
            send_list = send_list.child(
                div().id(SharedString::from(format!("send-{id}"))).flex().gap_2().rounded_sm().px_2().py_1().text_xs().cursor_pointer().hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.send_comments(id.clone(), count, cx)))
                    .child(div().text_color(c.subtle).child(n.to_string()))
                    .child(name),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(top)
            .when(self.send_open, |d| d.child(div().p_1().child(div().px_2().text_size(px(10.0)).text_color(c.subtle).child("Ask an agent to address your comments")).child(send_list)))
            .child(div().flex_1().min_h_0().child(body))
            .when(!comments.is_empty() && self.source, |d| d.child(div().id("viewer-notes").max_h(px(180.0)).overflow_y_scroll().p_2().child(notes)))
            .when_some(composer, |d, editor| {
                d.child(
                    div().p_2().flex().flex_col().gap_1()
                        .child(div().text_size(T_XS).text_color(c.subtle).child(format!("Comment after line {}", self.comment_line)))
                        .child(div().h(px(72.0)).child(Editor::new(&editor)))
                        .child(
                            div().flex().justify_end().gap_1()
                                .child(div().id("comment-cancel").px_2().py_1().text_xs().text_color(c.muted).cursor_pointer().on_click(cx.listener(|this, _, _, cx| { this.composing = None; cx.notify(); })).child("Cancel"))
                                .child(crate::ui::kit::btn(c, "comment-add", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Sm, true).on_click(cx.listener(|this, _, _, cx| this.submit_comment(cx))).child("Comment")),
                        ),
                )
            })
            .children(downloads)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    /// A page is drawn in exactly the pixels it takes up, once per settled size.
    #[gpui_kit::test]
    fn pdf_pages_stay_sharp_without_drawing_every_step_of_a_resize(cx: &mut gpui_kit::TestAppContext) {
        use super::{Content, PDF_SETTLE, ViewerPanel};
        use crate::ui::zoom_image::Source;
        use gpui_kit::{AppContext, px, size};

        cx.update(gpui_kit::init);
        let (panel, vcx) = cx.add_window_view(|_, cx| {
            let state = cx.new(|_| crate::model::AppState::new());
            ViewerPanel::new(state, cx)
        });
        let bytes = std::sync::Arc::new(crate::pdf::tests::sample());
        let pages = crate::pdf::page_sizes(&bytes).unwrap();
        panel.update(vcx, |p, cx| {
            p.state.update(cx, |s, _| s.viewer.active = Some("/a/x.pdf".into()));
            p.shown = Some("/a/x.pdf".into());
            p.show_pdf(bytes.clone(), pages.clone(), 1, cx);
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.update(|window, cx| drop(window.draw(cx)));
            vcx.run_until_parked();
        };
        let settle = |vcx: &mut gpui_kit::VisualTestContext| {
            draw(vcx);
            vcx.executor().advance_clock(PDF_SETTLE);
            vcx.run_until_parked();
            draw(vcx);
        };
        // The raster's id and size, and the size in device pixels the page is shown at.
        let raster = |vcx: &mut gpui_kit::VisualTestContext| {
            panel.read_with(vcx, |p, cx| {
                let Content::Pdf(pdf) = &p.content else { panic!("no PDF") };
                let view = pdf.view.read(cx);
                let Source::Page { raster: Some(raster), .. } = view.source() else { panic!("not drawn") };
                let drawn = raster.size(0);
                ((raster.id, (drawn.width.0 as u32, drawn.height.0 as u32)), view.device_size(pages[0]).unwrap())
            })
        };
        vcx.simulate_resize(size(px(800.0), px(600.0)));
        settle(vcx);
        let ((first, drawn), shown) = raster(vcx);
        assert_eq!(drawn, shown);

        for w in [780.0, 740.0, 690.0, 650.0] {
            vcx.simulate_resize(size(px(w), px(600.0)));
            draw(vcx);
            let ((id, _), now) = raster(vcx);
            assert_eq!(id, first, "scaled while it's resized");
            assert_ne!(now, shown);
        }
        settle(vcx);
        let ((second, drawn), shown) = raster(vcx);
        assert_ne!(second, first);
        assert_eq!(drawn, shown);
        settle(vcx);
        assert_eq!(raster(vcx).0.0, second, "drawn once");

        // A reload of the same file keeps the zoom.
        panel.update(vcx, |p, cx| {
            let Content::Pdf(pdf) = &p.content else { panic!("no PDF") };
            pdf.view.clone().update(cx, |v, cx| v.zoom_by(2.0, None, cx));
            p.show_pdf(bytes.clone(), pages.clone(), 2, cx);
        });
        settle(vcx);
        let ((_, drawn), zoomed) = raster(vcx);
        assert_eq!(drawn, zoomed);
        assert!(zoomed.0 >= shown.0 * 2 - 2, "{zoomed:?} {shown:?}");
    }

    use super::{AlertBlock, AlertKind, find_comments, format_comment, insert_comment, parse_alert, parse_mermaid_fence, remove_comment, tab_label};

    #[test]
    fn parses_github_alerts() {
        assert_eq!(
            parse_alert("> [!NOTE]\n> Useful info."),
            Some(AlertBlock { kind: AlertKind::Note, body: "Useful info.".into() })
        );
        assert_eq!(
            parse_alert("> [!IMPORTANT] Target version\n> compiles `src-tauri/src/`"),
            Some(AlertBlock { kind: AlertKind::Important, body: "Target version\ncompiles `src-tauri/src/`".into() })
        );
        assert_eq!(
            parse_alert("> [!note]\n>\n> - item one\n> - item two"),
            Some(AlertBlock { kind: AlertKind::Note, body: "- item one\n- item two".into() })
        );
        assert_eq!(parse_alert("> [!TIP]\n> Try this").unwrap().kind, AlertKind::Tip);
        assert_eq!(parse_alert("> [!WARNING]\n> Watch out").unwrap().kind, AlertKind::Warning);
        assert_eq!(parse_alert("> [!CAUTION]\n> Danger").unwrap().kind, AlertKind::Caution);
        assert_eq!(parse_alert("> Just a regular quote"), None);
        assert_eq!(parse_alert("> [!UNKNOWN]\n> Nope"), None);
        assert_eq!(parse_alert("> [!NOTE]no-space"), None);
    }

    #[test]
    fn parses_mermaid_fences() {
        assert_eq!(
            parse_mermaid_fence("```mermaid\nflowchart LR\n    A --> B\n```"),
            Some("flowchart LR\n    A --> B".into())
        );
        assert_eq!(
            parse_mermaid_fence("~~~Mermaid\nsequenceDiagram\n    A->>B: hi\n~~~"),
            Some("sequenceDiagram\n    A->>B: hi".into())
        );
        assert_eq!(parse_mermaid_fence("```rust\nfn main() {}\n```"), None);
        assert_eq!(parse_mermaid_fence("```mermaid\nflowchart LR\n    A --> B"), None);
    }

    #[test]
    fn splits_adjacent_alerts_and_fences() {
        let text = "## Review\n> [!IMPORTANT]\n> First\n> [!NOTE]\n> Second\n```mermaid\ngraph TD\nA-->B\n```\nAfter\n";
        let blocks = super::md_blocks(text);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].source, "## Review");
        assert_eq!(parse_alert(&blocks[1].source).unwrap().kind, AlertKind::Important);
        assert_eq!(parse_alert(&blocks[2].source).unwrap().kind, AlertKind::Note);
        assert_eq!(parse_mermaid_fence(&blocks[3].source).as_deref(), Some("graph TD\nA-->B"));
        assert_eq!(blocks[4].source, "After");
    }

    #[test]
    fn markdown_splits_into_blocks_and_keeps_fences_whole() {
        let text = "# Title\n\nFirst para\nstill first\n\n```rust\nlet a = 1;\n\nlet b = 2;\n```\n\n- one\n- two\n";
        let blocks = super::md_blocks(text);
        let spans: Vec<(usize, usize)> = blocks.iter().map(|b| (b.start_line, b.end_line)).collect();
        assert_eq!(spans, [(1, 1), (3, 4), (6, 10), (12, 13)]);
        assert!(blocks[2].source.contains("let b = 2;"));
    }

    #[test]
    fn standalone_comments_are_their_own_blocks() {
        let text = super::insert_comment("# T\n\nbody\n", 3, "fix this", "user");
        let blocks = super::md_blocks(&text);
        let note = blocks.iter().find_map(|b| b.comment.clone()).expect("a comment block");
        assert_eq!((note.author.as_str(), note.body.as_str()), ("user", "fix this"));
        assert_eq!(blocks.iter().filter(|b| b.comment.is_none()).count(), 2);
        assert_eq!(super::remove_comment(&text, note.start), "# T\n\nbody\n");
    }

    #[test]
    fn comments_round_trip() {
        let text = "# T\nbody\nmore";
        let with = insert_comment(text, 2, "fix this", "user");
        assert_eq!(with, "# T\nbody\n\n<!-- @user: fix this -->\n\nmore");
        let found = find_comments(&with);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, "fix this");
        assert_eq!(remove_comment(&with, found[0].start), "# T\nbody\n\nmore");
    }

    #[test]
    fn comment_bodies_cant_end_the_comment() {
        assert_eq!(format_comment("a --> b", "user"), "<!-- @user: a -- > b -->");
    }

    #[test]
    fn same_named_tabs_show_their_folder() {
        let docs = vec!["/a/x/README.md".to_string(), "/a/y/README.md".to_string(), "/a/z.txt".to_string()];
        assert_eq!(tab_label(&docs[0], &docs), "x/README.md");
        assert_eq!(tab_label(&docs[2], &docs), "z.txt");
    }

    #[test]
    fn language_for_resolves_extensions_and_filenames() {
        assert_eq!(super::language_for("/a/settings.rs"), "rs");
        assert_eq!(super::language_for("/a.b/Makefile"), "make");
        assert_eq!(super::language_for("/a/Dockerfile"), "dockerfile");
        assert_eq!(super::language_for("/a/.zshrc"), "bash");
        assert_eq!(super::language_for("/a.b/README"), "README");
    }
}

#[cfg(test)]
mod link_tests {
    use super::{fix_link_destinations, link_target};

    #[test]
    fn wraps_destinations_with_spaces_and_parens() {
        assert_eq!(fix_link_destinations("[a](file:///V/(D) E/a.rs): x [b](http://x.y)"), "[a](<file:///V/(D) E/a.rs>): x [b](http://x.y)");
        assert_eq!(fix_link_destinations("```\n[a](b c)\n```\n"), "```\n[a](b c)\n```\n");
    }

    #[test]
    fn resolves_links() {
        // As paths, so Windows' joined `\` compares equal to `/`.
        let link = |href: &str| link_target(href, "/d/a.md").map(|(p, line)| (std::path::PathBuf::from(p), line));
        let path = |p: &str, line: Option<usize>| Some((std::path::PathBuf::from(p), line));
        assert_eq!(link("https://a.dev/x"), None);
        assert_eq!(link("mailto:a@b.c"), None);
        assert_eq!(link("#top"), None);
        assert_eq!(link("b%20c.md#intro"), path("/d/b c.md", None));
        assert_eq!(link("src/x.rs:12"), path("/d/src/x.rs", Some(12)));
        assert_eq!(link("/e/x.rs#L3"), path("/e/x.rs", Some(3)));
        assert_eq!(link("file:///e/x.rs"), path("/e/x.rs", None));
        let win = winfer_core::connect_files::remote_doc("peer1", "C:/Users/u/a.md");
        for (href, want) in [("file:///C:/a/b.png", "C:/a/b.png"), ("/C:/a", "C:/a"), ("file:///c%3A/a", "c:/a"), ("C:\\a\\b", "C:/a/b")] {
            let (got, _) = link_target(href, &win).unwrap();
            assert_eq!(got.replace('\\', "/"), winfer_core::connect_files::remote_doc("peer1", want), "{href}");
        }

        // Remote markdown links stay on the same remote machine.
        let rdoc = winfer_core::connect_files::remote_doc("peer1", "/srv/app/docs/PLAN.md");
        assert_eq!(
            link_target("../src/main.rs:42", &rdoc),
            Some((winfer_core::connect_files::remote_doc("peer1", "/srv/app/src/main.rs"), Some(42)))
        );
        assert_eq!(
            link_target("/etc/hosts", &rdoc),
            Some((winfer_core::connect_files::remote_doc("peer1", "/etc/hosts"), None))
        );
        assert_eq!(link_target("https://example.com", &rdoc), None);
    }
}
