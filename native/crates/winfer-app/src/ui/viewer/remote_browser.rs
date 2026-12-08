//! The Files panel browser: one view over this machine's workspaces and paired machines'
//! (`file.call` `"list"` / `"stat"` / `"read_bytes"`). Switch source, jump to a workspace root or
//! `~`, click any breadcrumb, filter, sort, show dotfiles, open a file in the viewer, drill into
//! folders, and download remote files to this machine.

use crate::theme::T_XS;
use super::file_list::{self, FsEntry, Listing, SortKey, ViewOptions};
use super::{IMAGE, ViewerPanel, download, extension, video};
use crate::theme::Colors;
use futures_util::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use winfer_connect::pairing::Kind;
use winfer_core::connect_files;

/// Where the browser lists files from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Local,
    Remote(String),
}

pub(super) struct FileBrowser {
    pub source: Source,
    pub input: Entity<InputState>,
    /// The folder asked for, until a listing arrives.
    pub requested: String,
    pub listing: Option<Listing>,
    pub opts: ViewOptions,
    pub loading: bool,
    pub error: Option<String>,
    seq: u64,
}

impl FileBrowser {
    fn peer(&self) -> Option<&str> {
        match &self.source {
            Source::Remote(p) => Some(p),
            Source::Local => None,
        }
    }

    fn abs(&self) -> String {
        self.listing.as_ref().map_or_else(|| self.requested.clone(), |l| l.abs.clone())
    }
}

pub(super) enum DownloadState {
    Running,
    Done,
    Failed(String),
}

/// A remote file being (or just) saved to this machine.
pub(super) struct Download {
    id: u64,
    name: String,
    dest: PathBuf,
    done: u64,
    total: u64,
    state: DownloadState,
    cancel: Arc<AtomicBool>,
}

/// Online paired machines: `(peer_id, name, is_server)`.
pub(super) fn online_machines() -> Vec<(String, String, bool)> {
    crate::connect::get()
        .map(|c| {
            c.status()
                .peers
                .into_iter()
                .filter(|p| p.link.via.is_some())
                .map(|p| (p.peer_id, p.name, p.kind == Kind::Server))
                .collect()
        })
        .unwrap_or_default()
}

fn file_icon(name: &str) -> IconName {
    let ext = extension(name);
    if IMAGE.contains(&ext.as_str()) {
        IconName::Image
    } else if video::is_video(name) {
        IconName::Video
    } else if matches!(ext.as_str(), "md" | "markdown" | "mdx" | "txt" | "pdf") {
        IconName::FileText
    } else {
        IconName::FileCode
    }
}

fn looks_like_path(text: &str) -> bool {
    let t = text.trim();
    t.starts_with('/')
        || t.starts_with('~')
        || t.starts_with('\\')
        || (t.len() >= 3 && t.as_bytes()[1] == b':' && matches!(t.as_bytes()[2], b'/' | b'\\'))
}

/// Stats at most this many entries of a listing from a machine that doesn't send times.
const MAX_STATS: usize = 300;

impl ViewerPanel {
    /// `(name, root)` of this machine's workspaces, active one first.
    pub(super) fn local_roots(&self, cx: &App) -> Vec<(String, String)> {
        let s = self.state.read(cx);
        let active = s.active().map(|w| w.id.clone());
        let mut roots: Vec<(bool, String, String)> = s
            .workspaces
            .iter()
            .filter(|w| w.is_user_workspace() && !w.root_dir.is_empty())
            .map(|w| (Some(&w.id) != active.as_ref(), w.name.clone(), w.root_dir.clone()))
            .collect();
        roots.sort_by_key(|r| r.0);
        let mut out: Vec<(String, String)> = Vec::new();
        for (_, name, root) in roots {
            if !out.iter().any(|(_, r)| super::normalized(r) == super::normalized(&root)) {
                out.push((name, root));
            }
        }
        out
    }

    pub(super) fn remote_roots(peer: &str) -> Vec<(String, String)> {
        connect_files::workspaces_of(peer).into_iter().filter(|w| !w.root_dir.is_empty()).map(|w| (w.name, w.root_dir)).collect()
    }

    fn default_start(&self, source: &Source, cx: &App) -> String {
        match source {
            Source::Local => self.local_roots(cx).into_iter().next().map_or_else(|| "~".into(), |(_, r)| r),
            Source::Remote(peer) => Self::remote_roots(peer).into_iter().next().map_or_else(|| "~".into(), |(_, r)| r),
        }
    }

    /// Opens the browser on what's in front of the user: the open file's folder (local or remote),
    /// else this machine's active workspace.
    pub fn browse_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (source, start) = match self.shown.as_deref().map(connect_files::split_doc) {
            Some((Some(peer), path)) => (Source::Remote(peer.to_string()), connect_files::remote_parent(path)),
            Some((None, path)) => (Source::Local, std::path::Path::new(path).parent().map(|p| p.display().to_string())),
            None => (Source::Local, None),
        };
        self.start_browser(source, start, window, cx);
    }

    /// Opens the browser on paired machine `peer` (default: active remote doc's machine, else the
    /// first online one) at `start_path` (default: its first workspace root, else `~`).
    pub fn browse_remote(&mut self, peer: Option<String>, start_path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let target = peer
            .or_else(|| self.shown.as_deref().and_then(|d| connect_files::split_doc(d).0).map(str::to_string))
            .or_else(|| online_machines().into_iter().next().map(|(id, _, _)| id));
        let Some(peer) = target else {
            return self.start_browser(Source::Local, start_path, window, cx);
        };
        self.start_browser(Source::Remote(peer), start_path, window, cx);
    }

    pub(super) fn start_browser(&mut self, source: Source, start: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let start = start.filter(|p| !p.trim().is_empty()).unwrap_or_else(|| self.default_start(&source, cx));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter, or type a path…"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().trim().to_string();
                this.browser_enter(&text, window, cx);
            }
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        // Keep sort and dotfile choices across openings.
        let opts = self.browser_opts.clone();
        self.remote_browser = Some(FileBrowser { source, input, requested: start.clone(), listing: None, opts, loading: true, error: None, seq: 0 });
        self.browser_list(start, cx);
    }

    pub fn close_remote_browser(&mut self, cx: &mut Context<Self>) {
        if let Some(b) = self.remote_browser.take() {
            self.browser_opts = b.opts;
            cx.notify();
        }
    }

    fn browser_switch_source(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote_browser.as_ref().is_none_or(|b| b.source == source) {
            return;
        }
        let start = self.default_start(&source, cx);
        if let Some(b) = self.remote_browser.as_mut() {
            b.source = source;
            b.listing = None;
            b.requested = start.clone();
            let input = b.input.clone();
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.browser_list(start, cx);
    }

    fn browser_go(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(b) = self.remote_browser.as_ref() {
            b.input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.browser_list(path, cx);
    }

    fn browser_list(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(b) = self.remote_browser.as_mut() else { return };
        b.seq += 1;
        let (source, seq) = (b.source.clone(), b.seq);
        b.requested = path.clone();
        b.loading = true;
        b.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = match &source {
                Source::Local => {
                    let p = path.clone();
                    cx.background_executor().spawn(async move { file_list::list_local(&p) }).await
                }
                Source::Remote(peer) => connect_files::call(peer, "list", json!({ "path": path })).await.map(|v| file_list::parse_remote_listing(&v, &path)),
            };
            // Older machines don't send times: stat the files (bounded) so sort by date works.
            let missing: Vec<String> = match (&source, &res) {
                (Source::Remote(_), Ok(l)) => l.entries.iter().filter(|e| e.modified.is_none()).take(MAX_STATS).map(|e| e.name.clone()).collect(),
                _ => Vec::new(),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(b) = this.remote_browser.as_mut().filter(|b| b.source == source && b.seq == seq) else { return };
                b.loading = false;
                match res {
                    Ok(l) => b.listing = Some(l),
                    Err(e) => b.error = Some(e),
                }
                cx.notify();
            });
            let (Source::Remote(peer), false) = (&source, missing.is_empty()) else { return };
            let abs = this.read_with(cx, |this, _| this.remote_browser.as_ref().map(FileBrowser::abs)).ok().flatten().unwrap_or_default();
            let times: Vec<(String, Option<u64>)> = futures_util::stream::iter(missing)
                .map(|name| {
                    let (peer, full) = (peer.clone(), connect_files::join_remote_path(&abs, &name));
                    async move { (name, connect_files::call(&peer, "stat", json!({ "path": full })).await.ok().and_then(|v| v["modified"].as_u64())) }
                })
                .buffer_unordered(8)
                .collect()
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(l) = this.remote_browser.as_mut().filter(|b| b.source == source && b.seq == seq).and_then(|b| b.listing.as_mut()) else { return };
                for (name, m) in times {
                    if let Some(e) = l.entries.iter_mut().find(|e| e.name == name) {
                        e.modified = m;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn browser_open(&mut self, full: String, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.remote_browser.as_ref() else { return };
        if dir {
            return self.browser_go(full, window, cx);
        }
        match b.peer().map(str::to_string) {
            Some(peer) => self.open_remote(&peer, full, None, false, cx),
            None => self.open(full, None, false, cx),
        }
    }

    fn browser_enter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.remote_browser.as_mut() else { return };
        if text.is_empty() {
            return;
        }
        if looks_like_path(text) {
            let Some(peer) = b.peer().map(str::to_string) else {
                let p = winfer_core::folders::expand(text);
                match std::fs::metadata(&p) {
                    Ok(m) => {
                        let abs = p.canonicalize().unwrap_or(p).display().to_string();
                        self.browser_open(abs, m.is_dir(), window, cx);
                    }
                    Err(_) => {
                        b.error = Some(format!("No file or folder at {text}"));
                        cx.notify();
                    }
                }
                return;
            };
            b.seq += 1;
            let (seq, query) = (b.seq, text.to_string());
            b.loading = true;
            b.error = None;
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                let st = connect_files::call(&peer, "stat", json!({ "path": query })).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let Some(b) = this.remote_browser.as_mut().filter(|b| b.peer() == Some(peer.as_str()) && b.seq == seq) else { return };
                    b.loading = false;
                    match st {
                        Ok(v) if v["exists"] == true && (v["isFile"] == true || v["isDir"] == true) => {
                            let abs = v["absPath"].as_str().unwrap_or(&query).to_string();
                            this.browser_open(abs, v["isDir"] == true, window, cx);
                        }
                        Ok(_) => b.error = Some(format!("No file or folder at {query}")),
                        Err(e) => b.error = Some(e),
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let Some(l) = b.listing.as_ref() else { return };
        if let [only] = &file_list::visible(&l.entries, &b.opts, text)[..] {
            let (full, dir) = (connect_files::join_remote_path(&l.abs, &only.name), only.dir);
            self.browser_open(full, dir, window, cx);
        }
    }

    // ---- downloads ----

    /// Asks where to save `path` from `peer` (Save dialog in ~/Downloads), then downloads it.
    pub(super) fn download_remote_file(&mut self, peer: String, path: String, cx: &mut Context<Self>) {
        let name = file_list::safe_file_name(super::file_name(&path));
        let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let dest = match picked.await {
                Ok(Ok(Some(dest))) => dest,
                // Cancelled.
                Ok(Ok(None)) => return,
                // No dialog on this platform: save into Downloads under a free name.
                _ => file_list::unique_path(&dir, &name, |p| p.exists()),
            };
            let _ = this.update(cx, |this, cx| this.start_download(peer, path, dest, cx));
        })
        .detach();
    }

    fn start_download(&mut self, peer: String, path: String, dest: PathBuf, cx: &mut Context<Self>) {
        self.download_seq += 1;
        let id = self.download_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let name = dest.file_name().map_or_else(|| super::file_name(&path).to_string(), |n| n.to_string_lossy().into_owned());
        self.downloads.retain(|d| matches!(d.state, DownloadState::Running));
        self.downloads.push(Download { id, name, dest: dest.clone(), done: 0, total: 0, state: DownloadState::Running, cancel: cancel.clone() });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = download::download_remote(peer, path, dest, cancel, |done, total| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(d) = this.downloads.iter_mut().find(|d| d.id == id) {
                        (d.done, d.total) = (done, total);
                        cx.notify();
                    }
                });
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = this.downloads.iter_mut().find(|d| d.id == id) {
                    d.state = match res {
                        Ok(_) => DownloadState::Done,
                        Err(e) => DownloadState::Failed(e),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Progress and results of downloads, shown at the bottom of the panel.
    pub(super) fn render_downloads(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.downloads.is_empty() {
            return None;
        }
        let mut col = div().flex().flex_col().gap_1().px_2().py_1p5().border_t_1().border_color(c.border);
        for d in &self.downloads {
            let id = d.id;
            let pct = if d.total > 0 { d.done as f32 / d.total as f32 } else { 0.0 };
            let (status, color) = match &d.state {
                DownloadState::Running if d.total > 0 => (format!("{} of {}", file_list::format_size(d.done), file_list::format_size(d.total)), c.subtle),
                DownloadState::Running => ("Starting…".to_string(), c.subtle),
                DownloadState::Done => (format!("Saved · {}", file_list::format_size(d.done)), c.success),
                DownloadState::Failed(e) => (e.clone(), c.danger),
            };
            let running = matches!(d.state, DownloadState::Running);
            let done = matches!(d.state, DownloadState::Done);
            let (cancel, dest) = (d.cancel.clone(), d.dest.clone());
            let action = |eid: (&'static str, u64), icon: IconName, tip: &'static str| {
                div().id(eid).rounded_sm().p_1().cursor_pointer().text_color(c.subtle).hover(move |d| d.bg(c.hover).text_color(c.fg)).tooltip(move |window, cx| Tooltip::new(tip).build(window, cx)).child(Icon::new(icon).size(px(12.0)))
            };
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .child(Icon::new(if done { IconName::Check } else { IconName::Download }).size(px(12.0)).text_color(if done { c.success } else { c.accent }))
                            .child(div().flex_1().min_w_0().truncate().text_color(c.fg).child(d.name.clone()))
                            .child(div().flex_shrink_0().max_w(px(220.0)).truncate().text_size(px(10.5)).text_color(color).child(status))
                            .when(done, |row| row.child(action(("dl-reveal", id), IconName::FolderOpen, "Show in Finder").on_click(move |_, _, cx| cx.reveal_path(&dest))))
                            .when(running, |row| row.child(action(("dl-cancel", id), IconName::X, "Cancel").on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed))))
                            .when(!running, |row| {
                                row.child(action(("dl-dismiss", id), IconName::X, "Dismiss").on_click(cx.listener(move |this, _, _, cx| {
                                    this.downloads.retain(|d| d.id != id);
                                    cx.notify();
                                })))
                            }),
                    )
                    .when(running, |col| {
                        col.child(div().h(px(3.0)).w_full().rounded_full().bg(c.edge).child(div().h_full().rounded_full().bg(c.accent).w(relative(pct.clamp(0.0, 1.0)))))
                    }),
            );
        }
        Some(col.into_any_element())
    }

    // ---- rendering ----

    pub(super) fn render_remote_browser(&mut self, c: Colors, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let local_roots = self.local_roots(cx);
        let Some(b) = self.remote_browser.as_ref() else {
            return div().into_any_element();
        };
        let source = b.source.clone();
        let peer = b.peer().map(str::to_string);
        let source_name = match &peer {
            Some(p) => crate::connect::peer_name(p).unwrap_or_else(|| "Remote machine".into()),
            None => "This machine".into(),
        };
        let machines = online_machines();
        let roots = match &peer {
            Some(p) => Self::remote_roots(p),
            None => local_roots,
        };
        let query = b.input.read(cx).value().trim().to_string();
        let abs_path = b.abs();
        let listing = b.listing.clone();
        let display = listing.as_ref().map_or_else(|| b.requested.clone(), |l| l.display.clone());
        let opts = b.opts.clone();
        let loading = b.loading;
        let error = b.error.clone();
        let input = b.input.clone();
        let has_open_doc = self.shown.is_some();
        let small_button = move |id: &'static str, icon: IconName, active: bool| {
            div().id(id).rounded_sm().p_1().cursor_pointer().text_color(if active { c.accent } else { c.subtle }).when(active, |d| d.bg(Hsla { a: 0.15, ..c.accent })).hover(move |d| d.bg(c.hover).text_color(c.fg)).child(Icon::new(icon).size(px(12.0)))
        };
        let chip = move |on: bool| {
            div().flex().items_center().gap_1().rounded_md().border_1().px_1p5().py_0p5().cursor_pointer()
                .when(on, |d| d.border_color(c.accent).text_color(c.fg).bg(Hsla { a: 0.1, ..c.accent }))
                .when(!on, |d| d.border_color(c.edge).text_color(c.muted).bg(c.raised).hover(move |d| d.bg(c.hover).text_color(c.fg)))
        };

        // Header: title + close.
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .border_b_1()
            .border_color(c.border)
            .child(Icon::new(if peer.is_some() { IconName::Server } else { IconName::Folder }).size(px(13.0)).text_color(c.accent))
            .child(div().flex_1().min_w_0().truncate().text_xs().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(format!("Files on {source_name}")))
            .when(has_open_doc, |d| {
                d.child(small_button("rb-close", IconName::X, false).tooltip(|window, cx| Tooltip::new("Back to file").build(window, cx)).on_click(cx.listener(|this, _, _, cx| this.close_remote_browser(cx))))
            });

        // Source switcher: this machine + paired machines.
        let mut listed: Vec<(Source, String, IconName)> = vec![(Source::Local, "This machine".into(), IconName::Laptop)];
        for (id, name, is_server) in machines {
            listed.push((Source::Remote(id), name, if is_server { IconName::Server } else { IconName::Monitor }));
        }
        if let Some(p) = &peer
            && !listed.iter().any(|(s, _, _)| *s == source)
        {
            listed.push((Source::Remote(p.clone()), format!("{source_name} (offline)"), IconName::Server));
        }
        let switcher = (listed.len() > 1).then(|| {
            let mut row = div().flex().flex_wrap().items_center().gap_1().px_2p5().pt_1p5().text_xs();
            for (i, (s, name, icon)) in listed.into_iter().enumerate() {
                let on = s == source;
                row = row.child(
                    chip(on)
                        .id(("rb-source", i))
                        .on_click(cx.listener(move |this, _, window, cx| this.browser_switch_source(s.clone(), window, cx)))
                        .child(Icon::new(icon).size(px(11.0)))
                        .child(name),
                );
            }
            row
        });

        // Root chips: home + this source's workspaces.
        let norm_cur = super::normalized(&abs_path);
        let mut root_row = div().flex().flex_wrap().items_center().gap_1().px_2p5().pt_1p5().text_size(T_XS);
        let home_on = display == "~";
        root_row = root_row.child(chip(home_on).id("rb-jump-home").on_click(cx.listener(|this, _, window, cx| this.browser_go("~".into(), window, cx))).child(Icon::new(IconName::House).size(px(10.0))).child("Home"));
        for (i, (name, root)) in roots.into_iter().enumerate() {
            let norm_root = super::normalized(&super::expand(&root));
            let active = !norm_root.is_empty() && (norm_cur == norm_root || norm_cur.starts_with(&format!("{norm_root}/")));
            root_row = root_row.child(
                chip(active)
                    .id(("rb-jump-ws", i))
                    .on_click(cx.listener(move |this, _, window, cx| this.browser_go(root.clone(), window, cx)))
                    .child(Icon::new(IconName::Folder).size(px(10.0)).text_color(if active { c.accent } else { c.subtle }))
                    .child(name),
            );
        }

        // Filter / path input.
        let search = div()
            .mx_2p5()
            .mt_2()
            .mb_1()
            .h(px(32.0))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded_md()
            .bg(if c.light { hsla(0.0, 0.0, 0.0, 0.05) } else { hsla(0.0, 0.0, 0.0, 0.25) })
            .border_1()
            .border_color(c.edge)
            .child(Icon::new(IconName::Search).size(px(13.0)).text_color(c.subtle))
            .child(div().flex_1().min_w_0().child(Input::new(&input).appearance(false)));

        // Breadcrumb: every ancestor is clickable.
        let crumbs = file_list::breadcrumbs(&abs_path, &display);
        let last = crumbs.len().saturating_sub(1);
        let mut trail = div().flex_1().min_w_0().flex().flex_wrap().items_center().gap_0p5().text_size(T_XS);
        for (i, crumb) in crumbs.into_iter().enumerate() {
            if i > 0 {
                trail = trail.child(Icon::new(IconName::ChevronRight).size(px(10.0)).text_color(c.subtle));
            }
            let target = crumb.path.clone();
            trail = trail.child(
                div()
                    .id(("rb-crumb", i))
                    .rounded_sm()
                    .px_1()
                    .cursor_pointer()
                    .text_color(if i == last { c.fg } else { c.muted })
                    .when(i == last, |d| d.font_weight(FontWeight::MEDIUM))
                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_click(cx.listener(move |this, _, window, cx| this.browser_go(target.clone(), window, cx)))
                    .child(crumb.label),
            );
        }
        let reload_path = abs_path.clone();
        let path_bar = div()
            .flex()
            .items_start()
            .gap_1()
            .px_2p5()
            .py_1()
            .child(trail)
            .child(small_button("rb-refresh", IconName::RotateCw, false).tooltip(|window, cx| Tooltip::new("Refresh folder").build(window, cx)).on_click(cx.listener(move |this, _, _, cx| this.browser_list(reload_path.clone(), cx))));

        // Sort + dotfiles.
        let mut sort_row = div().flex().items_center().gap_1().px_2p5().pb_1().border_b_1().border_color(c.border).text_size(px(10.5)).child(div().text_color(c.subtle).child("Sort"));
        for (i, key) in [SortKey::Name, SortKey::Modified, SortKey::Size].into_iter().enumerate() {
            let on = opts.sort == key;
            let label = if on { format!("{} {}", key.label(), if opts.desc { "↓" } else { "↑" }) } else { key.label().to_string() };
            sort_row = sort_row.child(
                div()
                    .id(("rb-sort", i))
                    .rounded_sm()
                    .px_1p5()
                    .py_0p5()
                    .cursor_pointer()
                    .text_color(if on { c.fg } else { c.muted })
                    .when(on, |d| d.bg(c.active))
                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(b) = this.remote_browser.as_mut() {
                            b.opts.pick(key);
                            this.browser_opts = b.opts.clone();
                            cx.notify();
                        }
                    }))
                    .child(label),
            );
        }
        let hidden_count = listing.as_ref().map_or(0, |l| l.entries.iter().filter(|e| file_list::is_hidden(&e.name)).count());
        sort_row = sort_row.child(div().flex_1()).child(
            div()
                .id("rb-hidden")
                .flex()
                .items_center()
                .gap_1()
                .rounded_sm()
                .px_1p5()
                .py_0p5()
                .cursor_pointer()
                .text_color(if opts.show_hidden { c.accent } else { c.muted })
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(if opts.show_hidden { "Hide dotfiles" } else { "Show dotfiles" }).build(window, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(b) = this.remote_browser.as_mut() {
                        b.opts.show_hidden = !b.opts.show_hidden;
                        this.browser_opts = b.opts.clone();
                        cx.notify();
                    }
                }))
                .child(Icon::new(if opts.show_hidden { IconName::Eye } else { IconName::EyeOff }).size(px(11.0)))
                .child(if hidden_count > 0 && !opts.show_hidden { format!("{hidden_count} hidden") } else { "Dotfiles".into() }),
        );

        // Entries.
        let mut list = div().id("rb-list").flex_1().min_h_0().overflow_y_scroll().p_1p5().flex().flex_col().gap_0p5();
        if let Some(err) = error {
            let retry_path = abs_path.clone();
            list = list.child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(Hsla { a: 0.1, ..c.danger })
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(c.danger)
                    .child(div().flex_1().child(err))
                    .child(
                        div()
                            .id("rb-retry")
                            .rounded_md()
                            .border_1()
                            .border_color(c.edge)
                            .px_2()
                            .py_0p5()
                            .cursor_pointer()
                            .text_color(c.fg)
                            .hover(move |d| d.bg(c.hover))
                            .on_click(cx.listener(move |this, _, _, cx| this.browser_list(retry_path.clone(), cx)))
                            .child("Retry"),
                    ),
            );
        }
        if looks_like_path(&query) {
            list = list.child(div().px_2().py_1p5().text_xs().text_color(c.muted).child(format!("Press Enter to open {query} on {source_name}")));
        } else if let Some(l) = listing {
            if let Some(up) = l.parent.clone().filter(|_| query.is_empty()) {
                list = list.child(
                    div()
                        .id("rb-up")
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(c.muted)
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .on_click(cx.listener(move |this, _, window, cx| this.browser_go(up.clone(), window, cx)))
                        .child(Icon::new(IconName::ArrowUp).size(px(12.0)).text_color(c.subtle))
                        .child(".."),
                );
            }
            let shown: Vec<&FsEntry> = file_list::visible(&l.entries, &opts, &query);
            let now = file_list::now_ms();
            if shown.is_empty() {
                let text = if !query.is_empty() { "No matching files" } else if l.entries.is_empty() { "Empty folder" } else { "Only dotfiles here" };
                list = list.child(div().px_2().py_3().text_xs().text_color(c.subtle).child(text));
            }
            for (i, entry) in shown.into_iter().take(1000).enumerate() {
                let full = connect_files::join_remote_path(&l.abs, &entry.name);
                let is_dir = entry.dir;
                let icon = if is_dir { IconName::Folder } else { file_icon(&entry.name) };
                let icon_color = if is_dir {
                    if entry.git { c.accent } else { c.muted }
                } else {
                    c.subtle
                };
                let size = if is_dir { entry.git.then(|| "git".to_string()) } else { Some(file_list::format_size(entry.size)) };
                let modified = entry.modified.map(|m| file_list::format_modified(m, now));
                let dl = peer.clone().filter(|_| !is_dir).map(|p| (p, full.clone()));
                let hidden = file_list::is_hidden(&entry.name);
                list = list.child(
                    div()
                        .id(("rb-row", i))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(if hidden { c.muted } else { c.fg })
                        .hover(move |d| d.bg(c.hover))
                        .on_click(cx.listener(move |this, _, window, cx| this.browser_open(full.clone(), is_dir, window, cx)))
                        .child(Icon::new(icon).size(px(13.0)).text_color(icon_color))
                        .child(div().flex_1().min_w_0().truncate().child(entry.name.clone()))
                        .when_some(modified, |d, m| d.child(div().flex_shrink_0().w(px(76.0)).text_right().text_size(px(10.5)).text_color(c.subtle).child(m)))
                        .child(div().flex_shrink_0().w(px(58.0)).text_right().text_size(px(10.5)).text_color(c.subtle).children(size))
                        .when_some(dl, |d, (p, path)| {
                            d.child(
                                div()
                                    .id(("rb-download", i))
                                    .flex_shrink_0()
                                    .rounded_sm()
                                    .p_0p5()
                                    .text_color(c.subtle)
                                    .hover(move |d| d.bg(c.active).text_color(c.fg))
                                    .tooltip(|window, cx| Tooltip::new("Download to this machine").build(window, cx))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.download_remote_file(p.clone(), path.clone(), cx);
                                    }))
                                    .child(Icon::new(IconName::Download).size(px(12.0))),
                            )
                        }),
                );
            }
            if l.truncated {
                list = list.child(div().px_2().py_1().text_size(px(10.5)).text_color(c.subtle).child("Showing the first 1,000 entries — type a path to jump directly."));
            }
        } else if loading {
            list = list.child(div().px_2().py_2().text_xs().text_color(c.subtle).child(if peer.is_some() { format!("Asking {source_name}…") } else { "Loading…".into() }));
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(switcher)
            .child(root_row)
            .child(search)
            .child(path_bar)
            .child(sort_row)
            .child(list)
            .into_any_element()
    }
}
