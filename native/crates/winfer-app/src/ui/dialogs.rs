//! Dialogs for starting and inspecting agents: new pane, model picker, worktree changes
//! (port of `NewPaneDialog.tsx`, `ModelPicker.tsx` and `DiffView.tsx`).

use crate::theme::{T_MD, T_SM, T_XS};
use super::commands::{Command, PaneRef};
use crate::ui::diff_view::{DiffView, DiffViewEvent};
use super::*;
use crate::model::{Overlay, WorktreeInfo};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use serde::Deserialize;
use std::sync::Arc;
use winfer_backend::{providers, worktree};
use winfer_core::diff::Diff;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    name: String,
    remote: bool,
    last_commit_at: Option<f64>,
    checked_out_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingWorktree {
    info: WorktreeInfo,
    is_main: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Auto,
    New(String),
    Branch(usize),
}

pub struct NewPaneDialog {
    workspace: String,
    dir: String,
    input: Entity<InputState>,
    branches: Option<Vec<Branch>>,
    worktrees: Vec<ExistingWorktree>,
    index: usize,
    busy: bool,
    error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
}

pub struct ModelDialog {
    input: Entity<InputState>,
    pane: Option<String>,
}

/// A `worktree_diff` reply, parsed.
struct Loaded {
    diff: Arc<Diff>,
    ahead: u64,
    dirty: bool,
}

impl Loaded {
    fn from_value(v: &Value) -> Self {
        Self { diff: Arc::new(Diff::from_value(v)), ahead: v["ahead"].as_u64().unwrap_or(0), dirty: v["dirty"] == true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RemoteDiff {
    Review { peer: String, review_id: String },
    Pane { peer: String, pane_id: String },
}

impl RemoteDiff {
    fn peer(&self) -> &str {
        match self {
            Self::Review { peer, .. } | Self::Pane { peer, .. } => peer,
        }
    }
}

pub struct DiffDialog {
    pane: String,
    /// A paired server's review or worktree pane: its changes come over Connect (`review.diff`).
    remote: Option<RemoteDiff>,
    info: WorktreeInfo,
    /// The loaded changes' files; `None` until they are. The changes themselves are `view`'s.
    files: Option<usize>,
    view: Entity<DiffView>,
    ahead: u64,
    dirty: bool,
    error: Option<String>,
    loading: bool,
}

/// How long ago a millisecond timestamp was.
pub fn relative_time(at_ms: f64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64);
    let s = ((now - at_ms) / 1000.0).max(0.0).round() as u64;
    match s {
        0..45 => "now".to_string(),
        45..3600 => format!("{}m", ((s as f64) / 60.0).round() as u64),
        3600..86400 => format!("{}h", ((s as f64) / 3600.0).round() as u64),
        _ => format!("{}d", ((s as f64) / 86400.0).round() as u64),
    }
}

fn folder_name(path: &str) -> String {
    path.split(['/', '\\']).filter(|p| !p.is_empty()).next_back().unwrap_or(path).to_string()
}

fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches(['/', '\\']) == b.trim_end_matches(['/', '\\'])
}

impl Root {
    /// Opens and closes dialogs to match the state.
    pub(super) fn sync_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (overlay, diff) = {
            let s = self.state.read(cx);
            (s.overlay, s.diff_pane_id.clone())
        };
        if overlay == Overlay::NewPane && self.new_pane.is_none() {
            self.open_new_pane(window, cx);
        } else if overlay != Overlay::NewPane && self.new_pane.is_some() {
            self.new_pane = None;
            self.focused_view = None;
        }
        if overlay == Overlay::Model && self.model_dialog.is_none() {
            self.open_model_dialog(window, cx);
        } else if overlay != Overlay::Model && self.model_dialog.is_some() {
            self.model_dialog = None;
            self.focused_view = None;
        }
        match diff {
            Some(id) if self.diff_dialog.as_ref().is_none_or(|d| d.pane != id) => {
                self.open_diff(id, cx);
                if let Some(d) = self.diff_dialog.as_ref() {
                    d.view.focus_handle(cx).focus(window, cx);
                }
            }
            // A confirmation over the dialog closed: its keys work again.
            Some(_) if self.focus.is_focused(window) && self.questions.is_empty() => {
                if let Some(d) = self.diff_dialog.as_ref() {
                    d.view.focus_handle(cx).focus(window, cx);
                }
            }
            None if self.diff_dialog.is_some() => {
                self.diff_dialog = None;
                self.focused_view = None;
            }
            _ => {}
        }
    }

    fn open_new_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((workspace, dir)) = self.state.read(cx).active().map(|w| (w.id.clone(), w.root_dir.clone())) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("New branch name, or find a branch…"));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(d) = this.new_pane.as_mut() {
                    d.index = 0;
                    d.error = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { secondary, .. } => this.confirm_new_pane(*secondary, window, cx),
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.new_pane = Some(NewPaneDialog { workspace, dir: dir.clone(), input, branches: None, worktrees: Vec::new(), index: 0, busy: false, error: None });
        cx.spawn(async move |this, cx| {
            let d = dir.clone();
            let branches = tauri::async_runtime::spawn(async move { worktree::worktree_branches(d).await.ok().and_then(|b| serde_json::to_value(b).ok()) }).await.ok().flatten();
            let d = dir.clone();
            let trees = tauri::async_runtime::spawn(async move { worktree::worktree_list(d).await.ok().and_then(|b| serde_json::to_value(b).ok()) }).await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                if let Some(dialog) = this.new_pane.as_mut() {
                    dialog.branches = Some(branches.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default());
                    dialog.worktrees = trees.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn new_pane_rows(dialog: &NewPaneDialog, cx: &App) -> Vec<Row> {
        let query = dialog.input.read(cx).value().to_string();
        let name = query.trim();
        let lower = query.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let branches = dialog.branches.as_deref().unwrap_or(&[]);
        let exact = branches.iter().any(|b| b.name == name || (b.remote && b.name.split('/').skip(1).collect::<Vec<_>>().join("/") == name));
        let mut rows = Vec::new();
        if name.is_empty() {
            rows.push(Row::Auto);
        } else if !exact {
            rows.push(Row::New(name.to_string()));
        }
        rows.extend(branches.iter().enumerate().filter(|(_, b)| words.iter().all(|w| b.name.to_lowercase().contains(w))).map(|(i, _)| Row::Branch(i)));
        rows
    }

    fn close_overlay(&mut self, cx: &mut Context<Self>) {
        self.update_state(cx, |s| {
            s.overlay = Overlay::None;
            s.new_pane_provider = None;
        });
    }

    pub(super) fn confirm_new_pane(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.new_pane.as_ref() else { return };
        if dialog.busy {
            return;
        }
        if secondary {
            let (workspace, provider) = (dialog.workspace.clone(), self.new_pane_provider(cx));
            self.close_overlay(cx);
            self.open_session(&provider, AddPane { workspace_id: Some(workspace), worktree: Some(false), ..Default::default() }, None, window, cx);
            return;
        }
        let rows = Self::new_pane_rows(dialog, cx);
        if let Some(row) = rows.get(dialog.index.min(rows.len().saturating_sub(1))).cloned() {
            self.open_row(row, window, cx);
        }
    }

    fn new_pane_provider(&self, cx: &App) -> String {
        let s = self.state.read(cx);
        s.new_pane_provider.clone().unwrap_or_else(|| s.default_provider_id())
    }

    fn open_row(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.new_pane.as_ref() else { return };
        let is_repo = dialog.branches.as_ref().is_none_or(|b| !b.is_empty());
        let (workspace, dir) = (dialog.workspace.clone(), dialog.dir.clone());
        let provider = self.new_pane_provider(cx);
        let agent = self.state.read(cx).provider_name(&provider);
        let base = AddPane { workspace_id: Some(workspace.clone()), ..Default::default() };
        if row == Row::Auto || !is_repo {
            self.close_overlay(cx);
            self.open_session(&provider, base, None, window, cx);
            return;
        }
        let branch = if let Row::Branch(i) = row { dialog.branches.as_ref().and_then(|b| b.get(i)).cloned() } else { None };
        if let Some(at) = branch.as_ref().and_then(|b| b.checked_out_at.clone()) {
            let found = dialog.worktrees.iter().find(|w| same_path(&w.info.path, &at)).filter(|w| !w.is_main).cloned();
            let opts = match found {
                Some(w) => AddPane { existing_worktree: Some(w.info), ..base },
                None => AddPane { worktree: Some(false), cwd: Some(at), ..base },
            };
            let label = branch.as_ref().map_or(String::new(), |b| b.name.clone());
            self.close_overlay(cx);
            self.open_session(&provider, opts, None, window, cx);
            self.update_state(cx, |s| s.log_activity(&workspace, format!("Opened {agent} on {label}"), Some(provider.clone())));
            return;
        }
        let (source, new_branch) = match row {
            Row::New(name) => ("HEAD".to_string(), Some(name)),
            _ => (branch.map_or_else(|| "HEAD".to_string(), |b| b.name), None),
        };
        if let Some(d) = self.new_pane.as_mut() {
            d.busy = true;
            d.error = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let created = tauri::async_runtime::spawn(async move {
                let info = worktree::worktree_from_branch(backend::app().clone(), dir, source, new_branch, Some(false)).await?;
                serde_json::to_value(info).and_then(serde_json::from_value::<WorktreeInfo>).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match created {
                Ok(info) => {
                    let branch = info.branch.clone();
                    this.close_overlay(cx);
                    this.thread_ui.pending_sessions.push((provider.clone(), AddPane { workspace_id: Some(workspace.clone()), existing_worktree: Some(info), ..Default::default() }));
                    this.update_state(cx, |s| s.log_activity(&workspace, format!("Worktree for {branch}"), Some(provider.clone())));
                }
                Err(err) => {
                    if let Some(d) = this.new_pane.as_mut() {
                        d.busy = false;
                        d.error = Some(err);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_new_pane(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.new_pane.as_ref()?;
        let c = *c;
        let s = self.state.read(cx);
        let provider = self.new_pane_provider(cx);
        let agent = s.provider_name(&provider);
        let mut installed: Vec<(String, String)> = s.providers.iter().filter(|p| p.installed).map(|p| (p.id.clone(), p.name.clone())).collect();
        if let Some(pos) = installed.iter().position(|(id, _)| id == "winfer")
            && pos > 0
        {
            let winfer = installed.remove(pos);
            installed.insert(0, winfer);
        }
        let ws_name = s.workspaces.iter().find(|w| w.id == dialog.workspace).map_or(String::new(), |w| w.name.clone());
        let is_repo = dialog.branches.as_ref().is_none_or(|b| !b.is_empty());
        let rows = Self::new_pane_rows(dialog, cx);
        let current = dialog.index.min(rows.len().saturating_sub(1));
        let mono = crate::fonts::mono(cx);
        let mut list = div().id("new-pane-list").max_h(px(460.0)).min_h(px(96.0)).overflow_y_scroll().p_2().flex().flex_col();
        for (i, row) in rows.iter().enumerate() {
            let target = row.clone();
            let mut item = div().id(("new-pane-row", i)).flex().items_center().gap_2p5().rounded_lg().px_2p5().h(px(34.0)).flex_shrink_0().text_size(T_MD).cursor_pointer()
                .text_color(if i == current { c.fg } else { c.muted })
                .when(i == current, |d| d.bg(c.active))
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if let Some(d) = this.new_pane.as_mut().filter(|d| d.index != i) {
                        d.index = i;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !this.new_pane.as_ref().is_some_and(|d| d.busy) {
                        this.open_row(target.clone(), window, cx);
                    }
                }));
            item = match row {
                Row::Auto => item
                    .child(Icon::new(IconName::Sparkles).size(px(12.0)).text_color(c.accent))
                    .child(div().flex_1().child(if is_repo { "New worktree, auto-named branch" } else { "New session in this folder" })),
                Row::New(name) => item
                    .child(Icon::new(IconName::Plus).size(px(12.0)).text_color(c.accent))
                    .child(div().flex_1().truncate().child("New branch ").child(div().font_family(mono.clone()).text_size(T_SM).text_color(c.fg).child(name.clone()))),
                Row::Branch(index) => {
                    let b = &dialog.branches.as_ref().unwrap()[*index];
                    item.child(Icon::new(IconName::GitBranch).size(px(12.0)).text_color(c.subtle))
                        .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(T_SM).child(b.name.clone()))
                        .when(b.remote, |d| d.child(div().rounded_sm().bg(c.hover).px_1().text_size(px(10.0)).text_color(c.subtle).child("remote")))
                        .when_some(b.checked_out_at.clone(), |d, at| d.child(div().max_w(px(160.0)).truncate().text_size(px(10.0)).text_color(c.subtle).child(folder_name(&at))))
                        .when_some(b.last_commit_at, |d, at| d.child(div().text_size(T_XS).text_color(c.subtle).child(relative_time(at))))
                }
            };
            list = list.child(item);
        }
        if dialog.branches.is_none() {
            list = list.child(div().py_4().text_center().text_xs().text_color(c.subtle).child("Reading branches…"));
        }
        let count = rows.len();
        let mut picker = div().flex().flex_wrap().gap_1p5();
        for (id, name) in installed {
            let on = id == provider;
            let is_winfer = id == "winfer";
            let pick = id.clone();
            picker = picker.child(
                div().id(SharedString::from(format!("new-pane-agent-{id}"))).flex().items_center().gap_1p5().h(px(30.0)).px_2p5().rounded_lg().border_1().text_size(px(12.5)).cursor_pointer()
                    .bg(if on { Hsla { a: 0.12, ..c.accent } } else { c.panel })
                    .border_color(if on { Hsla { a: 0.42, ..c.accent } } else { Hsla { a: 0.65, ..c.border } })
                    .text_color(if on { c.fg } else { c.muted })
                    .when(!on, |d| d.hover(move |d| d.text_color(c.fg).bg(c.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| s.new_pane_provider = Some(pick.clone()))))
                    .child(crate::ui::code_pickers::mark(c, &id, 14.0, 1.0))
                    .child(name)
                    .when(is_winfer, |d| d.child(crate::ui::code_pickers::recommended_badge(c, true)))
                    .when(on, |d| d.child(Icon::new(IconName::Check).size(px(12.0)).text_color(c.accent))),
            );
        }
        let hint = |k: &'static str, label: &'static str| div().flex().items_center().gap_1().child(crate::ui::kit::kbd_key(c, k)).child(label);
        let head = crate::ui::kit::modal_head(c, Some(IconName::Plus), format!("New {agent}"))
            .child(div().flex_shrink_0().max_w(px(200.0)).truncate().text_size(T_SM).text_color(c.subtle).child(ws_name))
            .child(crate::ui::kit::kbd_key(c, "esc"))
            .child(crate::ui::kit::modal_close(c, "new-pane-x").on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx))));
        Some(
            crate::ui::kit::modal_backdrop(c, "new-pane-backdrop").items_start().pt(px(90.0))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                .child(
                    crate::ui::kit::modal_frame(c, "new-pane").w(px(618.0)).max_h(px(680.0))
                        .capture_action(cx.listener(move |this, _: &MoveDown, _, cx| {
                            if let Some(d) = this.new_pane.as_mut() {
                                d.index = (d.index + 1).min(count.saturating_sub(1));
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            if let Some(d) = this.new_pane.as_mut() {
                                d.index = d.index.saturating_sub(1);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(head)
                        .child(
                            crate::ui::kit::modal_inset(c)
                                .child(div().px_4().pt_3p5().pb_3().child(picker))
                                .child(div().flex().items_center().gap_2p5().px_4().h(px(44.0)).border_t_1().border_b_1().border_color(c.border)
                                    .child(Icon::new(IconName::GitBranch).size(px(15.0)).text_color(c.subtle))
                                    .child(div().flex_1().child(Input::new(&dialog.input).appearance(false))))
                                .child(list),
                        )
                        .child(
                            crate::ui::kit::modal_foot().justify_start().gap_3().text_size(T_XS).text_color(c.subtle)
                                .when_some(dialog.error.clone(), |d, e| d.child(div().flex_1().min_w_0().truncate().text_color(c.danger).child(e)))
                                .child(hint("↑↓", "choose")).child(hint("↩", "open")).child(hint(if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+↩" }, "without worktree")),
                        ),
                )
                .into_any_element(),
        )
    }

    fn open_model_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.state.read(cx).focused_pane_id.clone();
        let pane = match focused.as_deref().and_then(super::thread_overview::parse_thread_tile_id) {
            Some(task_id) => self.overview_active_pane_id(task_id, cx),
            None => focused,
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search models, or type a model name"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                let query = input.read(cx).value().trim().to_string();
                if !query.is_empty() {
                    let first = this.filtered_models(&query, cx).into_iter().next().map(|m| m.id);
                    this.choose_model(Some(first.unwrap_or(query)), window, cx);
                }
            }
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.model_dialog = Some(ModelDialog { input, pane: pane.clone() });
        let Some(provider) = pane.and_then(|id| self.state.read(cx).pane(&id).map(|p| p.provider.clone())) else { return };
        if self.models.contains_key(&provider) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let id = provider.clone();
            let found = tauri::async_runtime::spawn(async move { providers::providers_models(id).await.ok().and_then(|m| serde_json::to_value(m).ok()) }).await.ok().flatten();
            let list: Vec<ModelInfo> = found.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.models.insert(provider, list);
                cx.notify();
            });
        })
        .detach();
    }

    fn filtered_models(&self, query: &str, cx: &App) -> Vec<ModelInfo> {
        let provider = self.model_dialog.as_ref().and_then(|d| d.pane.as_ref()).and_then(|id| self.state.read(cx).pane(id)).map(|p| p.provider.clone());
        let q = query.to_lowercase();
        provider.and_then(|p| self.models.get(&p)).map(|l| l.iter().filter(|m| m.id.to_lowercase().contains(&q) || m.label.to_lowercase().contains(&q)).take(200).cloned().collect()).unwrap_or_default()
    }

    fn choose_model(&mut self, model: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.model_dialog.as_ref().and_then(|d| d.pane.clone());
        self.close_overlay(cx);
        if let Some(id) = pane {
            self.execute(Command::SetModel { target: PaneRef::Id(id), model }, window, cx);
        }
    }

    pub(super) fn render_model_dialog(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.model_dialog.as_ref()?;
        let c = *c;
        let s = self.state.read(cx);
        let pane = dialog.pane.as_ref().and_then(|id| s.pane(id)).cloned();
        let provider = pane.as_ref().and_then(|p| s.providers.iter().find(|x| x.id == p.provider)).cloned();
        let query = dialog.input.read(cx).value().trim().to_string();
        let input = dialog.input.clone();
        let mut content = div().flex().flex_col();
        match (pane, provider.filter(|p| p.model_arg.is_some())) {
            (Some(pane), Some(provider)) => {
                let loading = !self.models.contains_key(&provider.id);
                let filtered = self.filtered_models(&query, cx);
                let mut rows: Vec<(String, Option<String>, bool)> = vec![("CLI default".to_string(), None, pane.model.is_none())];
                rows.extend(filtered.iter().map(|m| (m.label.clone(), Some(m.id.clone()), pane.model.as_ref() == Some(&m.id))));
                if !query.is_empty() && !filtered.iter().any(|m| m.id == query) {
                    rows.push((format!("Use “{query}”"), Some(query.clone()), false));
                }
                let mut list = div().id("model-list").overflow_y_scroll().max_h(px(360.0)).p_1p5().flex().flex_col();
                for (i, (label, id, active)) in rows.into_iter().enumerate() {
                    let pick = id.clone();
                    list = list.child(
                        div().id(("model-row", i)).flex().items_center().gap_2().rounded_md().px_3().py_1p5().text_size(T_MD).cursor_pointer()
                            .text_color(if active { c.fg } else { c.muted })
                            .hover(move |d| d.bg(c.hover))
                            .on_click(cx.listener(move |this, _, window, cx| this.choose_model(pick.clone(), window, cx)))
                            .child(div().flex_1().truncate().child(label.clone()))
                            .when_some(id.filter(|x| *x != label), |d, x| d.child(div().truncate().text_size(T_XS).text_color(c.subtle).child(x)))
                            .when(active, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent))),
                    );
                }
                // Under "CLI default", which can be picked before the list arrives.
                if loading {
                    list = list.child(crate::ui::model_skeleton::model_skeleton(c, "model-skeleton", 5, 32.0));
                }
                let how = if provider.model_command.is_some() { "switches in place" } else { "restarts and resumes the session" };
                content = content
                    .child(div().px_4().py_2p5().text_xs().text_color(c.subtle).child(format!("Model for {} · {how}", provider.name)))
                    .child(div().p_2().child(Input::new(&input).appearance(false)))
                    .child(list);
            }
            (Some(pane), None) => content = content.child(div().p_5().text_xs().text_color(c.muted).child(format!("{} can't switch models.", s.provider_name(&pane.provider)))),
            _ => content = content.child(div().p_5().text_xs().text_color(c.muted).child("Focus an agent pane first.")),
        }
        Some(
            crate::ui::kit::modal_backdrop(c, "model-backdrop").items_start().pt(px(120.0))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                .child(
                    crate::ui::kit::modal_frame(c, "model").w(px(498.0))
                        .child(crate::ui::kit::modal_head(c, Some(IconName::Cpu), "Model")
                            .child(crate::ui::kit::kbd_key(c, "esc"))
                            .child(crate::ui::kit::modal_close(c, "model-x").on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))))
                        .child(crate::ui::kit::modal_inset(c).child(content)),
                )
                .into_any_element(),
        )
    }

    /// Returns the worktree branch of a remote pane on `peer` from its mirror, if any.
    pub(super) fn remote_pane_branch(&self, peer: &str, remote_pane: &str) -> Option<String> {
        self.connect
            .mirrors
            .get(peer)?
            .panes
            .iter()
            .find(|p| p.id == remote_pane)
            .and_then(|p| p.branch.clone())
    }

    /// True if `pane_id` has a local worktree or is a remote pane whose mirror reports a branch.
    pub(super) fn pane_has_diff(&self, pane_id: &str, cx: &App) -> bool {
        let Some(p) = self.state.read(cx).pane(pane_id) else { return false };
        if p.worktree.is_some() {
            return true;
        }
        p.remote
            .as_ref()
            .is_some_and(|r| self.remote_pane_branch(&r.peer, &r.pane).is_some())
    }

    fn open_diff(&mut self, pane: String, cx: &mut Context<Self>) {
        // `review:‹peer›|‹review›`: a server's review.
        if let Some(id) = pane.strip_prefix("review:") {
            let Some(r) = self.review.reviews.iter().find(|r| r.id == id && r.remote.is_some()) else {
                return self.update_state(cx, |s| s.diff_pane_id = None);
            };
            let info = WorktreeInfo { path: r.dir.clone(), branch: r.branch.clone().unwrap_or_default(), base: r.base.clone().unwrap_or_default(), ..Default::default() };
            let remote = r.remote.clone().map(|(peer, review_id)| RemoteDiff::Review { peer, review_id });
            let view = self.new_diff_view(cx);
            self.diff_dialog = Some(DiffDialog { pane, remote, info, files: None, view, ahead: 0, dirty: false, error: None, loading: false });
            return self.reload_diff(cx);
        }
        let local_pane = self.state.read(cx).pane(&pane).cloned();
        if let Some(p) = &local_pane
            && let Some(rem) = &p.remote
            && let Some(branch) = self.remote_pane_branch(&rem.peer, &rem.pane)
        {
            // Prefer an existing remote review (works even on older winferd), else request pane diff.
            let remote = self
                .review
                .reviews
                .iter()
                .find(|r| r.pane_id == rem.pane && r.remote.as_ref().is_some_and(|(pr, _)| pr == &rem.peer))
                .and_then(|r| r.remote.clone())
                .map(|(peer, review_id)| RemoteDiff::Review { peer, review_id })
                .unwrap_or_else(|| RemoteDiff::Pane { peer: rem.peer.clone(), pane_id: rem.pane.clone() });
            let cwd = self
                .connect
                .mirrors
                .get(&rem.peer)
                .and_then(|m| m.panes.iter().find(|rp| rp.id == rem.pane))
                .map(|rp| rp.cwd.clone())
                .unwrap_or_default();
            let info = WorktreeInfo { path: cwd, branch, base: String::new(), ..Default::default() };
            let view = self.new_diff_view(cx);
            self.diff_dialog = Some(DiffDialog { pane, remote: Some(remote), info, files: None, view, ahead: 0, dirty: false, error: None, loading: false });
            return self.reload_diff(cx);
        }
        let Some(info) = local_pane.and_then(|p| p.worktree) else {
            return self.update_state(cx, |s| s.diff_pane_id = None);
        };
        let view = self.new_diff_view(cx);
        self.diff_dialog = Some(DiffDialog { pane, remote: None, info, files: None, view, ahead: 0, dirty: false, error: None, loading: false });
        self.reload_diff(cx);
    }

    fn new_diff_view(&mut self, cx: &mut Context<Self>) -> Entity<DiffView> {
        let tree = self.state.read(cx).diff_tree;
        let view = cx.new(|cx| DiffView::new(tree, cx));
        cx.subscribe(&view, |this, _, event: &DiffViewEvent, cx| {
            let DiffViewEvent::Tree(tree) = *event;
            this.update_state(cx, |s| s.diff_tree = tree);
        })
        .detach();
        view
    }

    /// A server's `review.diff` (or its failure), for the dialog showing that review or remote pane.
    pub(super) fn on_remote_diff(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let Some(d) = self.diff_dialog.as_mut().filter(|d| {
            d.remote.as_ref().is_some_and(|r| {
                r.peer() == peer
                    && match r {
                        RemoteDiff::Review { review_id, .. } => msg["reviewId"].as_str().is_none_or(|id| id == review_id),
                        RemoteDiff::Pane { pane_id, .. } => msg["paneId"].as_str().is_none_or(|id| id == pane_id),
                    }
            })
        }) else {
            return;
        };
        if msg["t"] != "review.diff" {
            d.loading = false;
            d.error = Some(msg["error"].as_str().unwrap_or("Couldn't load the changes.").to_string());
            return cx.notify();
        }
        let (pane, msg) = (d.pane.clone(), msg.clone());
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_spawn(async move { Loaded::from_value(&msg) }).await;
            let _ = this.update(cx, |this, cx| this.show_diff(&pane, Ok(loaded), cx));
        })
        .detach();
    }

    /// Another machine's `review.diff` for one of this machine's worktree panes (a server answers it
    /// in winferd; a desktop here). Unanswered, the asker's Changes dialog spun forever.
    pub(super) fn answer_pane_diff(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let (peer, id) = (peer.to_string(), msg["id"].clone());
        let pane_id = msg["paneId"].as_str().unwrap_or_default().to_string();
        let wt = (!pane_id.is_empty())
            .then(|| self.state.read(cx).pane(&pane_id).filter(|p| p.remote.is_none()).and_then(|p| p.worktree.clone()))
            .flatten();
        let Some(wt) = wt else {
            let error = if pane_id.is_empty() { "That review is gone." } else { "Only work in a worktree has changes to show." };
            return crate::connect::send(&peer, serde_json::json!({"t": "ack", "ok": false, "error": error, "id": id}));
        };
        cx.background_executor()
            .spawn(async move {
                let diff = tauri::async_runtime::spawn(async move { worktree::worktree_diff(commands::worktree_info(&wt)?).await }).await;
                let mut answer = match diff.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(d) => {
                        let mut v = serde_json::to_value(d).unwrap_or_default();
                        v["t"] = serde_json::json!("review.diff");
                        v["paneId"] = serde_json::json!(pane_id);
                        v
                    }
                    Err(e) => serde_json::json!({"t": "ack", "ok": false, "error": e}),
                };
                answer["id"] = id;
                crate::connect::send(&peer, answer);
            })
            .detach();
    }

    /// Line counts for a remote worktree pane, from a `review.diff` (the header's Changes button).
    pub(super) fn on_remote_diff_stats(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let Some(pane_id) = msg["paneId"].as_str() else { return };
        let key = super::thread_overview::remote_diff_key(peer, pane_id);
        self.connect.diff_stat_requests.retain(|_, (k, _)| k != &key);
        self.thread_ui_diff_in_flight_remove(&key);
        let st = review::diff_stats(msg);
        self.store_diff_stats(key, st, cx);
    }

    /// Hands loaded changes to the dialog, if it still shows `pane`.
    fn show_diff(&mut self, pane: &str, loaded: Result<Loaded, String>, cx: &mut Context<Self>) {
        let Some(d) = self.diff_dialog.as_mut().filter(|d| d.pane == pane) else { return };
        d.loading = false;
        match loaded {
            Ok(loaded) => {
                d.files = Some(loaded.diff.files.len());
                (d.ahead, d.dirty) = (loaded.ahead, loaded.dirty);
                d.view.update(cx, |v, cx| v.set_diff(loaded.diff, cx));
            }
            Err(err) => d.error = Some(err),
        }
        cx.notify();
    }

    fn reload_diff(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.diff_dialog.as_mut() else { return };
        dialog.loading = true;
        dialog.error = None;
        if let Some(remote) = dialog.remote.clone() {
            let (peer, req) = match remote {
                RemoteDiff::Review { peer, review_id } => (peer, serde_json::json!({"t": "review.diff", "reviewId": review_id})),
                RemoteDiff::Pane { peer, pane_id } => (peer, serde_json::json!({"t": "review.diff", "paneId": pane_id})),
            };
            let id = self.connect_request(&peer, req, None);
            self.connect.diff_request = Some(id);
            return cx.notify();
        }
        let (pane, info) = (dialog.pane.clone(), dialog.info.clone());
        cx.spawn(async move |this, cx| {
            // Git and parsing both off the UI thread.
            let loaded = tauri::async_runtime::spawn(async move {
                let diff = worktree::worktree_diff(commands::worktree_info(&info)?).await?;
                serde_json::to_value(diff).map(|v| Loaded::from_value(&v)).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |this, cx| this.show_diff(&pane, loaded, cx));
        })
        .detach();
    }

    pub(super) fn render_diff(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.diff_dialog.as_ref()?;
        let c = *c;
        let mono = crate::fonts::mono(cx);
        let pane = dialog.pane.clone();
        let info = dialog.info.clone();
        let remote = dialog.remote.is_some();
        let button = move |id: &'static str, icon: IconName| crate::ui::kit::icon_button(c, id, true).child(Icon::new(icon).size(px(14.0)));
        let view = dialog.view.clone();
        view.update(cx, |v, _| (v.colors, v.mono) = (c, mono.clone()));
        let summary = dialog.files.map(|_| {
            let commits = if dialog.ahead == 1 { "commit" } else { "commits" };
            format!("{} {commits} ahead{}", dialog.ahead, if dialog.dirty { " · uncommitted changes" } else { "" })
        });
        let body: AnyElement = match (dialog.files, &dialog.error) {
            (_, Some(err)) => div().p_4().text_color(c.danger).child(err.clone()).into_any_element(),
            (None, _) => div().p_4().text_color(c.subtle).child("Loading changes…").into_any_element(),
            (Some(0), _) => div().p_4().text_color(c.subtle).child("No changes yet.").into_any_element(),
            _ => view.clone().into_any_element(),
        };
        let (merge_target, discard_target) = (pane.clone(), pane);
        Some(
            crate::ui::kit::modal_backdrop(c, "diff-backdrop").p_6()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.diff_pane_id = None)))
                .child(
                    crate::ui::kit::modal_frame(c, "diff").w_full().max_w(px(1618.0)).h_full()
                        .child(
                            div().h(px(34.0)).mb(px(6.0)).flex_shrink_0().flex().items_center().gap_2p5().pl(px(10.0)).pr_0p5()
                                .child(Icon::new(IconName::GitBranch).size(px(14.0)).text_color(c.accent))
                                .child(div().flex_shrink_0().max_w(relative(0.5)).truncate().font_family(mono.clone()).text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(format!("{} → {}", info.branch, info.base)))
                                .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(info.path.clone()))
                                .when_some(summary, |d, t| d.child(div().flex_shrink_0().text_xs().text_color(c.muted).child(t)))
                                .child(button("diff-files-toggle", IconName::PanelLeft).tooltip(crate::ui::kit::tip("Files")).on_click(cx.listener(move |_, _, window, cx| view.update(cx, |v, cx| v.toggle_list(window, cx)))))
                                .child(button("diff-refresh", IconName::RefreshCw).tooltip(crate::ui::kit::tip("Refresh")).on_click(cx.listener(|this, _, _, cx| this.reload_diff(cx))))
                                .when(!remote, |d| d.child(button("diff-discard", IconName::Trash).tooltip(crate::ui::kit::tip("Discard the worktree")).on_click(cx.listener(move |this, _, window, cx| {
                                    this.update_state(cx, |s| s.diff_pane_id = None);
                                    this.execute(Command::DiscardWorktree(PaneRef::Id(discard_target.clone())), window, cx);
                                }))))
                                .when(!remote, |d| d.child(
                                    crate::ui::kit::btn(c, "diff-merge", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Sm, true)
                                        .ml_1()
                                        .on_click(cx.listener(move |this, _, window, cx| this.execute(Command::MergeWorktree(PaneRef::Id(merge_target.clone())), window, cx)))
                                        .child(Icon::new(IconName::GitMerge).size(crate::theme::ICON_XS))
                                        .child(format!("Merge into {}", info.base)),
                                ))
                                .child(div().w_1())
                                .child(crate::ui::kit::kbd_key(c, "esc"))
                                .child(crate::ui::kit::modal_close(c, "diff-close").on_click(cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.diff_pane_id = None)))),
                        )
                        .child(crate::ui::kit::modal_inset(c).font_family(mono.clone()).text_size(T_SM).child(body)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{folder_name, same_path};

    #[test]
    fn paths() {
        assert_eq!(folder_name("/a/b/"), "b");
        assert!(same_path("/a/b/", "/a/b"));
    }
}
