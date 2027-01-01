//! The empty workspace (Graphite "Welcome"): a task box with backend, model and effort pickers,
//! the installed agents to switch between, and a few next steps.

use crate::theme::{T_MD, T_SM, T_XL};
use super::commands::Command;
use super::dialogs::ModelInfo as ProviderModelInfo;
use super::*;
use crate::code::names::{backend_of, model_name};
use crate::code::protocol::Mode;
use crate::model::AppState;
use crate::ui::code_view::{pill, tip};
use super::home::FirstMessage;
use super::where_picker::{WhereList, WherePick};
use super::new_thread::{TargetChoice, RemoteTarget, default_target, effective_mode, find_or_create_workspace_for_folder, other_harnesses_label, resolve_target, split_harnesses, target_label, target_mark};
use crate::ui::code_pickers::{ModelPanel, ModelPanelActions, effort_glyph, effort_hint, effort_label, effort_levels, mark, model_panel};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use winfer_backend::{harness, providers};

#[derive(Clone, Copy, PartialEq, Eq)]
enum WelcomePicker {
    Model,
    Effort,
    Mode,
    Target,
}

#[derive(Clone, Debug)]
pub(super) struct WelcomeModel {
    /// Value passed to `pane.model` (`"agy/gemini-4-neon"` for winfer, `"gemini-4-neon"` for agy).
    pub(super) id: String,
    /// Display label.
    pub(super) label: String,
    /// Optional backend key for icon display (used for `winfer` code which spans multiple backends).
    pub(super) backend: Option<String>,
    /// Supported reasoning efforts for this model (`Some([])` = none, `None` = backend default).
    pub(super) efforts: Option<Vec<String>>,
}

#[derive(Default)]
pub(super) struct WelcomeUi {
    input: Option<Entity<InputState>>,
    search: Option<Entity<InputState>>,
    /// Selected backend provider id (`None` = workspace/app default provider).
    provider: Option<String>,
    /// Selected model for the active backend (`None` = backend default).
    model: Option<String>,
    /// Selected effort level (`None` = model default).
    effort: Option<String>,
    open: Option<WelcomePicker>,
    /// Cached `winfer code` / harness model catalog (with per-model `efforts`).
    pub(super) harness_models: Option<Vec<crate::code::protocol::ModelInfo>>,
    loading_harness: bool,
    /// Providers currently fetching `providers_models`.
    loading_providers: std::collections::HashSet<String>,
    /// Saved harness default model & effort, reread when the harness config changes (chats save their last model there).
    pub(super) harness_defaults: Option<(Option<String>, Option<String>)>,
    harness_defaults_at: Option<std::time::SystemTime>,
    /// Images pasted into the task box (with their decoded thumbnails); winfer code sends them with the first message.
    /// Files and images attached to the task box (images with their decoded thumbnails).
    attachments: Vec<(crate::code::state::Attachment, Option<std::sync::Arc<Image>>)>,
    /// Whether the user opened or closed "Other harnesses" (`None` = open only when one of
    /// them is selected).
    show_others: Option<bool>,
    /// Permission mode picked for the new winfer code session (`None` = the saved default), and
    /// whether it was picked for "No project": a mode picked for a project never carries there.
    mode: Option<(Mode, bool)>,
    /// The project picked in the composer, with the workspace the screen showed then (`None`:
    /// that workspace itself).
    target: Option<(String, TargetChoice)>,
    /// The open project menu's search and keyboard row.
    target_list: Option<super::where_picker::WhereList>,
    /// The mode a new winfer code session starts in when none is picked (harness config).
    pub(super) default_mode: Option<Mode>,
    /// The WinferCode model picker's rail tab, keyboard row and listed rows while it is open.
    picker: crate::ui::code_pickers::PickerState,
}

pub(super) const HARNESS_BACKENDS: [&str; 8] = ["claude", "codex", "agy", "grok", "cursor", "opencode", "pi", "muse"];

/// A model only WinferCode can start: Grok Build and Cursor have speed as a session option, so the
/// fast twins it lists for them aren't models their own `--model` takes in a terminal pane.
pub(super) fn chat_only(provider: &str, spec: &str) -> bool {
    matches!(provider, "grok" | "cursor") && crate::code::names::is_fast(spec)
}

/// The model a new pane of `provider` starts with when none is picked: the agent's saved model
/// (what `AppState::add_pane` passes as `--model`), else for winfer code its own config default.
pub(super) fn default_model(provider: &str, agent_models: &std::collections::HashMap<String, String>, harness_model: Option<&str>) -> Option<String> {
    agent_models.get(provider).cloned().or_else(|| (provider == "winfer").then(|| harness_model.map(str::to_string)).flatten())
}

/// What the welcome screen starts in: the project picked while it shows this workspace, else the
/// workspace itself.
fn welcome_target_of(state: &AppState, picked: Option<&(String, TargetChoice)>, remotes: &[RemoteTarget]) -> TargetChoice {
    let shown = state.active_workspace_id.as_str();
    if let Some((on, choice)) = picked
        && on == shown
        && !matches!(choice, TargetChoice::Workspace(id) if !state.workspaces.iter().any(|w| w.id == *id && (w.remote.is_some() || super::where_picker::folder_available(&w.root_dir))))
    {
        return choice.clone();
    }
    match state.active() {
        // Another machine's workspace that can't be reached stays what's shown.
        Some(w) if w.remote.is_some() => match default_target(state, Some(&w.id), remotes) {
            remote @ TargetChoice::Remote(_) => remote,
            _ => TargetChoice::Workspace(w.id.clone()),
        },
        _ => default_target(state, Some(shown), remotes),
    }
}

/// The effort a newly picked model keeps: the current one when the model offers it (`None`
/// offers everything), else none.
fn kept_effort(current: Option<String>, offered: Option<&[String]>) -> Option<String> {
    current.filter(|e| offered.is_none_or(|v| v.iter().any(|x| x == e)))
}

/// The permission mode a session started from here really gets.
fn welcome_mode_for(target: &TargetChoice, picked: Option<(Mode, bool)>, default_mode: Option<Mode>) -> Mode {
    let no_project = *target == TargetChoice::NoProject;
    effective_mode(target, picked.filter(|(_, for_no_project)| *for_no_project == no_project).map(|p| p.0), default_mode)
}

/// A chosen folder's workspace (reused or added), without leaving the screen shown.
pub(super) fn add_folder_keeping_view(state: &mut AppState, path: &str) -> String {
    let (shown, focused) = (state.active_workspace_id.clone(), state.focused_pane_id.clone());
    let (id, _) = find_or_create_workspace_for_folder(state, path);
    state.active_workspace_id = shown;
    state.focused_pane_id = focused;
    id
}

/// What the focused-thread watch decided this frame.
#[derive(Debug, PartialEq, Eq)]
enum ThreadWatch {
    /// Carry on watching this (None: nothing to watch).
    Keep(Option<(String, bool, Option<String>)>),
    /// The thread closed, in this workspace: show the welcome screen.
    Closed(Option<String>),
}

/// `before`: the thread seen last frame (id, open then, workspace); `current`: the one Home's
/// chat shows now; `left`: with none shown, whether the one seen before is still open.
fn thread_watch(before: Option<(String, bool, Option<String>)>, current: Option<(String, bool, Option<String>)>, left: Option<bool>) -> ThreadWatch {
    match (current, before) {
        (Some((id, open, ws)), prev) => {
            let ws = ws.or_else(|| prev.clone().filter(|p| p.0 == id).and_then(|p| p.2));
            match prev {
                Some((p_id, true, _)) if p_id == id && !open => ThreadWatch::Closed(ws),
                _ => ThreadWatch::Keep(Some((id, open, ws))),
            }
        }
        (None, Some((_, true, ws))) if left == Some(false) => ThreadWatch::Closed(ws),
        (None, _) => ThreadWatch::Keep(None),
    }
}

/// The workspace the welcome screen shows after a thread of `closed_ws` closed, and whether it
/// is "No project": that workspace if it is still open, else the last used one, else none.
fn welcome_workspace_after(s: &AppState, closed_ws: Option<String>) -> (Option<String>, bool) {
    let user = |id: &str| s.workspaces.iter().any(|w| w.id == id && w.is_user_workspace());
    match closed_ws {
        Some(id) if id == crate::model::NO_PROJECT_WORKSPACE_ID => (None, true),
        Some(id) if user(&id) => (Some(id), false),
        _ if user(&s.active_workspace_id) => (Some(s.active_workspace_id.clone()), false),
        _ => (None, true),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum MenuKey {
    Move(usize),
    Pick(usize),
    Close,
}

/// A key in the open project menu of `len` rows.
fn menu_key(key: &str, shift: bool, cursor: usize, len: usize) -> Option<MenuKey> {
    let len = len.max(1);
    match key {
        "down" => Some(MenuKey::Move((cursor + 1) % len)),
        "up" => Some(MenuKey::Move((cursor + len - 1) % len)),
        "tab" => Some(MenuKey::Move(if shift { (cursor + len - 1) % len } else { (cursor + 1) % len })),
        // Not space: the menu's search takes it.
        "enter" => Some(MenuKey::Pick(cursor.min(len - 1))),
        "escape" => Some(MenuKey::Close),
        _ => None,
    }
}

/// The project menu's width: room for a name and its folder.
const WHERE_MENU_W: Pixels = px(340.0);

fn welcome_heading(target: &TargetChoice, name: &str) -> String {
    match target {
        TargetChoice::NoProject => "What should agents do, without a project?".to_string(),
        _ => format!("What should agents do in {name}?"),
    }
}

fn welcome_blurb(target: &TargetChoice) -> String {
    match target {
        TargetChoice::Workspace(_) => "One line starts an agent in its own worktree. Or pick an agent below.".to_string(),
        TargetChoice::NoProject => "One line starts an agent in your home folder, without a worktree.".to_string(),
        TargetChoice::Remote(r) => format!("One line starts WinferCode on {}.", r.machine),
    }
}

/// Whether the other harnesses are listed. Without WinferCode they're all there is.
fn others_open(toggled: Option<bool>, selected: &str, has_winfer: bool) -> bool {
    !has_winfer || toggled.unwrap_or(selected != "winfer")
}

pub(super) fn backend_default_efforts(provider: &str) -> Option<Vec<String>> {
    match provider {
        "winfer" => Some(["low", "medium", "high", "xhigh", "max"].map(String::from).into()),
        "claude" => Some(["low", "medium", "high", "xhigh", "max"].map(String::from).into()),
        "codex" => Some(["low", "medium", "high", "xhigh"].map(String::from).into()),
        "muse" => Some(["low", "medium", "high"].map(String::from).into()),
        "pi" => Some(["minimal", "low", "medium", "high", "xhigh"].map(String::from).into()),
        _ => None,
    }
}

impl Root {
    pub(super) fn close_welcome_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if self.welcome.open.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    fn welcome_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.welcome.input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Describe a task — Enter starts an agent on it"));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.start_welcome_task(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        self.welcome.input = Some(input.clone());
        input
    }

    fn welcome_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(s) = &self.welcome.search {
            return s.clone();
        }
        let s = cx.new(|cx| InputState::new(window, cx).placeholder("Search models…"));
        cx.subscribe_in(&s, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::Change => {
                // WinferCode's picker highlights the first match while searching.
                let has_query = !input.read(cx).value().trim().is_empty();
                this.welcome.picker.selected = has_query.then_some(0);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let at = this.welcome.picker.selected.unwrap_or(0);
                if let Some(spec) = this.welcome.picker.rows.get(at).cloned() {
                    this.pick_welcome_model(&spec, cx);
                }
            }
            _ => {}
        })
        .detach();
        self.welcome.search = Some(s.clone());
        s
    }

    pub(super) fn ensure_welcome_models(&mut self, provider: &str, cx: &mut Context<Self>) {
        let at = std::fs::metadata(harness::config::dir().join("config.json")).and_then(|m| m.modified()).ok();
        if self.welcome.harness_defaults.is_none() || at != self.welcome.harness_defaults_at {
            let cfg = harness::config::Config::load();
            self.welcome.default_mode = serde_json::to_value(cfg.mode).ok().and_then(|v| v.as_str().and_then(Mode::parse));
            self.welcome.harness_defaults = Some(((!cfg.model.is_empty()).then_some(cfg.model), cfg.effort));
            self.welcome.harness_defaults_at = at;
        }
        if (provider == "winfer" || HARNESS_BACKENDS.contains(&provider)) && self.welcome.harness_models.is_none() && !self.welcome.loading_harness {
            self.welcome.loading_harness = true;
            cx.spawn(async move |this, cx| {
                let list = tauri::async_runtime::spawn_blocking(harness::backend::all_models).await.unwrap_or_default();
                let mapped: Vec<crate::code::protocol::ModelInfo> = list
                    .into_iter()
                    .map(|m| crate::code::protocol::ModelInfo { spec: m.spec, label: m.label, detail: m.detail, efforts: m.efforts })
                    .collect();
                let _ = this.update(cx, |this, cx| {
                    this.welcome.loading_harness = false;
                    this.welcome.harness_models = Some(mapped);
                    cx.notify();
                });
            })
            .detach();
        }
        let has_model_arg = self.state.read(cx).providers.iter().any(|p| p.id == provider && p.model_arg.is_some());
        if provider != "winfer" && has_model_arg && !self.models.contains_key(provider) && !self.welcome.loading_providers.contains(provider) {
            let id = provider.to_string();
            self.welcome.loading_providers.insert(id.clone());
            cx.spawn(async move |this, cx| {
                let p = id.clone();
                let found = tauri::async_runtime::spawn(async move { providers::providers_models(p).await.ok().and_then(|m| serde_json::to_value(m).ok()) }).await.ok().flatten();
                let list: Vec<ProviderModelInfo> = found.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    this.welcome.loading_providers.remove(&id);
                    this.models.insert(id, list);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Picks a WinferCode model from the picker; drops the effort when the model doesn't offer it.
    fn pick_welcome_model(&mut self, spec: &str, cx: &mut Context<Self>) {
        let offered = self.welcome.harness_models.as_deref().and_then(|l| l.iter().find(|m| m.spec == spec)).and_then(|m| m.efforts.clone());
        self.welcome.effort = kept_effort(self.welcome.effort.take(), offered.as_deref());
        self.welcome.model = Some(spec.to_string());
        self.welcome.picker.selected = None;
        self.welcome.open = None;
        cx.notify();
    }

    /// The favourite models, shared with WinferCode's own picker.
    pub(super) fn welcome_favorites(&self, cx: &App) -> Vec<String> {
        self.state.read(cx).rest.get("codeWeb").and_then(|v| v["favModels"].as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
    }

    pub(super) fn toggle_welcome_favorite(&mut self, spec: &str, cx: &mut Context<Self>) {
        let mut favs = self.welcome_favorites(cx);
        match favs.iter().position(|f| f == spec) {
            Some(at) => {
                favs.remove(at);
            }
            None => favs.push(spec.to_string()),
        }
        self.update_state(cx, |s| {
            let entry = s.rest.entry("codeWeb".to_string()).or_insert_with(|| serde_json::json!({}));
            if !entry.is_object() {
                *entry = serde_json::json!({});
            }
            entry["favModels"] = serde_json::json!(favs);
        });
        cx.notify();
    }

    /// Arrow keys in the WinferCode picker's list.
    fn step_welcome_picker(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = &self.welcome.picker.rows;
        let last = rows.len().saturating_sub(1);
        let current = self.welcome.model.as_deref().or(self.welcome.harness_defaults.as_ref().and_then(|(m, _)| m.as_deref()));
        let at = self.welcome.picker.selected.or_else(|| current.and_then(|c| rows.iter().position(|r| r == c))).unwrap_or(0);
        let next = if self.welcome.picker.selected.is_none() && !rows.is_empty() && current.is_none() {
            0
        } else if down {
            (at + 1).min(last)
        } else {
            at.saturating_sub(1)
        };
        self.welcome.picker.selected = Some(next);
        cx.notify();
    }

    pub(super) fn welcome_provider(&self, cx: &App) -> String {
        // Another machine's threads run WinferCode there.
        if matches!(self.welcome_target(cx), TargetChoice::Remote(_)) {
            return "winfer".to_string();
        }
        let s = self.state.read(cx);
        if let Some(p) = &self.welcome.provider {
            if s.providers.iter().any(|x| x.id == *p && x.installed) {
                return p.clone();
            }
        }
        if s.providers.iter().any(|x| x.id == "winfer" && x.installed) {
            return "winfer".to_string();
        }
        s.default_provider_id()
    }

    pub(super) fn welcome_models_for(&self, provider: &str) -> (Vec<WelcomeModel>, bool) {
        if provider == "winfer" {
            let loading = self.welcome.harness_models.is_none();
            let list = self
                .welcome
                .harness_models
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|m| WelcomeModel {
                    id: m.spec.clone(),
                    label: model_name(&m.spec, None),
                    backend: backend_of(&m.spec).map(|b| b.0.to_string()),
                    efforts: m.efforts.clone(),
                })
                .collect();
            return (list, loading);
        }
        if HARNESS_BACKENDS.contains(&provider) {
            let prefix = format!("{provider}/");
            if let Some(hm) = &self.welcome.harness_models {
                let matched: Vec<WelcomeModel> = hm
                    .iter()
                    .filter(|m| !chat_only(provider, &m.spec))
                    .filter_map(|m| {
                        let slug = m.spec.strip_prefix(&prefix)?;
                        Some(WelcomeModel { id: slug.to_string(), label: m.label.clone(), backend: None, efforts: m.efforts.clone() })
                    })
                    .collect();
                if !matched.is_empty() {
                    return (matched, false);
                }
            }
        }
        let loading = (HARNESS_BACKENDS.contains(&provider) && self.welcome.harness_models.is_none()) || self.welcome.loading_providers.contains(provider);
        let list = self
            .models
            .get(provider)
            .map(|l| l.iter().map(|m| WelcomeModel { id: m.id.clone(), label: m.label.clone(), backend: None, efforts: None }).collect())
            .unwrap_or_default();
        (list, loading)
    }

    pub(super) fn welcome_efforts_for(&self, provider: &str, models: &[WelcomeModel], selected_model: Option<&str>) -> Vec<String> {
        let lookup = selected_model.or_else(|| {
            if provider == "winfer" {
                self.welcome.harness_defaults.as_ref().and_then(|(m, _)| m.as_deref())
            } else {
                None
            }
        });
        if let Some(sel) = lookup {
            if let Some(found) = models.iter().find(|m| m.id == sel) {
                return match &found.efforts {
                    Some(v) if v.is_empty() => Vec::new(),
                    Some(v) => effort_levels(Some(v.clone())),
                    None => match backend_default_efforts(provider) {
                        Some(v) => effort_levels(Some(v)),
                        None => Vec::new(),
                    },
                };
            }
        }
        // No explicit model picked: offer efforts if the backend supports a standalone effort flag.
        match backend_default_efforts(provider) {
            Some(v) => effort_levels(Some(v)),
            None => Vec::new(),
        }
    }

    /// Notices the focused thread (Home's chat on a task) closing, being removed, cancelled or
    /// merged, and falls back to the welcome screen instead of Home's chat. Leaving it any other
    /// way (back, Home, another thread, another view) is the user's own and isn't touched.
    pub(super) fn leave_closed_thread(&mut self, cx: &mut Context<Self>) {
        let view = self.state.read(cx).view();
        if view != crate::model::View::Home {
            self.home.watch = None;
            return;
        }
        let now = |this: &Self, id: &str| {
            let t = this.task(id);
            (t.is_some_and(|t| t.stage.open()), t.and_then(|t| t.workspace_id.clone()))
        };
        let before = self.home.watch.take();
        let current = self.home.thread.clone().map(|id| {
            let (open, ws) = now(self, &id);
            (id, open, ws)
        });
        // Home's chat again: the thread is gone or still open, and `now` of the one left says which.
        let left = before.as_ref().filter(|_| current.is_none()).map(|b| now(self, &b.0).0);
        match thread_watch(before, current, left) {
            ThreadWatch::Keep(w) => self.home.watch = w,
            ThreadWatch::Closed(ws) => self.show_welcome_after(ws, cx),
        }
    }

    /// The welcome screen after a thread closed: for its workspace if that is still open, else the
    /// last used one, else no project.
    pub(super) fn show_welcome_after(&mut self, closed_ws: Option<String>, cx: &mut Context<Self>) {
        let (ws, no_project) = welcome_workspace_after(self.state.read(cx), closed_ws);
        self.update_state(cx, |s| {
            if let Some(id) = &ws {
                s.set_active_workspace(id);
            }
            s.set_view(crate::model::View::Start);
            s.focused_pane_id = None;
        });
        let shown = self.state.read(cx).active_workspace_id.clone();
        self.welcome.target = no_project.then(|| (shown, TargetChoice::NoProject));
        self.focused_view = None;
        cx.notify();
    }

    /// True while the welcome screen is what's showing (no dialog or panel on top).
    pub(super) fn welcome_showing(&self, cx: &App) -> bool {
        let s = self.state.read(cx);
        // The start page, or a project with nothing to tile (its pane view shows the same).
        (s.view() == crate::model::View::Start || (s.view() == crate::model::View::Workspace && s.active().is_none_or(|w| w.layout.is_none())))
            && !self.modal_layer_open(cx)
            && self.search.is_none()
            && self.history.is_none()
    }

    /// Cmd/Ctrl+V anywhere on the welcome screen: attaches clipboard images even when the task box isn't focused.
    /// Returns `true` if the keystroke was consumed.
    pub(super) fn paste_welcome_images_from_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let m = event.keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
        primary && !m.alt && !m.shift && event.keystroke.key.eq_ignore_ascii_case("v") && self.welcome_showing(cx) && self.paste_welcome_images(cx)
    }

    /// Attaches clipboard images to the task box. Returns `true` if any were attached (so the text isn't pasted too).
    pub(super) fn paste_welcome_images(&mut self, cx: &mut Context<Self>) -> bool {
        if self.welcome_provider(cx) != "winfer" {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else { return false };
        let mut added = false;
        for entry in &item.entries {
            let ClipboardEntry::Image(img) = entry else { continue };
            let count = self.welcome.attachments.len();
            let Some(att) = crate::ui::code_view::attachment_from_clipboard_image(img, count) else { continue };
            let thumb = crate::ui::code_view::data_image(&format!("data:{};base64,{}", att.mime, att.data));
            self.welcome.attachments.push((att, thumb));
            added = true;
        }
        if added {
            cx.notify();
        }
        added
    }

    /// Attaches files dropped onto the task box or picked with the paperclip (images get a thumbnail).
    fn attach_welcome_paths(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        for path in paths {
            let Some(att) = crate::ui::code_view::attachment_from_path(path) else { continue };
            let thumb = att.mime.starts_with("image/").then(|| crate::ui::code_view::data_image(&format!("data:{};base64,{}", att.mime, att.data))).flatten();
            self.welcome.attachments.push((att, thumb));
        }
        cx.notify();
    }

    /// The start page with `file` (called `name`) in the task box, for the user to add what they
    /// want to know. WinferCode takes it as an attachment; the others get its path.
    pub(super) fn start_page_about(&mut self, name: &str, file: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.show_start_page(cx);
        let input = self.welcome_input(window, cx);
        let draft = if self.welcome_provider(cx) == "winfer" {
            self.attach_welcome_paths(&[file.into()], cx);
            format!("About the attached transcript “{name}”: ")
        } else {
            format!("About the transcript “{name}” in {file}: ")
        };
        input.update(cx, |i, cx| {
            i.set_value(draft, window, cx);
            i.focus(window, cx);
        });
    }

    fn pick_welcome_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |this, cx| this.attach_welcome_paths(&paths, cx));
            }
        })
        .detach();
    }

    fn welcome_target(&self, cx: &App) -> TargetChoice {
        welcome_target_of(self.state.read(cx), self.welcome.target.as_ref(), &self.online_remote_targets())
    }

    fn welcome_mode(&self, cx: &App) -> Mode {
        welcome_mode_for(&self.welcome_target(cx), self.welcome.mode, self.welcome.default_mode)
    }

    pub(super) fn set_welcome_target(&mut self, target: TargetChoice, cx: &mut Context<Self>) {
        let shown = self.state.read(cx).active_workspace_id.clone();
        self.welcome.target = Some((shown, target));
        cx.notify();
    }

    /// The project menu's rows for its current search.
    fn welcome_where_items(&self, cx: &App) -> Vec<super::where_picker::WhereItem> {
        let list = self.welcome.target_list.as_ref();
        let query = list.map(|l| l.query(cx)).unwrap_or_default();
        super::where_picker::where_items(self.state.read(cx), &self.online_remote_targets(), &self.online_remote_machines(), &query, list.is_some_and(|l| l.show_unavailable))
    }

    pub(super) fn open_welcome_targets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = WherePick::Target(self.welcome_target(cx));
        let mut list = WhereList::new(window, cx, |this| this.welcome.target_list.as_mut());
        let items = super::where_picker::where_items(self.state.read(cx), &self.online_remote_targets(), &self.online_remote_machines(), "", false);
        list.set_cursor(items.iter().position(|i| i.pick == current).unwrap_or(0), items.len());
        list.focus(window, cx);
        self.welcome.target_list = Some(list);
        self.welcome.open = Some(WelcomePicker::Target);
        cx.notify();
    }

    pub(super) fn close_welcome_targets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome.open = None;
        self.welcome.target_list = None;
        if let Some(input) = self.welcome.input.clone() {
            input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    /// Row `index` of the project menu: a target, or "Open folder…".
    fn pick_welcome_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let pick = self.welcome_where_items(cx).into_iter().nth(index).map(|i| i.pick);
        if pick == Some(WherePick::ToggleUnavailable) {
            if let Some(list) = self.welcome.target_list.as_mut() {
                list.show_unavailable = !list.show_unavailable;
                list.cursor = index;
            }
            return cx.notify();
        }
        self.close_welcome_targets(window, cx);
        match pick {
            Some(WherePick::Target(target)) => self.set_welcome_target(target, cx),
            Some(WherePick::OpenFolder) => self.pick_folder(window, cx, |this, path, _, cx| {
                let mut id = None;
                this.update_state(cx, |s| id = Some(add_folder_keeping_view(s, &path)));
                if let Some(id) = id {
                    this.set_welcome_target(TargetChoice::Workspace(id), cx);
                }
            }),
            Some(WherePick::OpenRemote(peer)) => self.open_remote_folder(&peer, super::connect_folder::FolderFor::Welcome, window, cx),
            Some(WherePick::Unavailable(id)) => self.execute(Command::WorkspaceRemove(id), window, cx),
            Some(WherePick::ToggleUnavailable) | None => {}
        }
    }

    /// Mod+P on the welcome screen opens the project menu; typing searches it, arrows, Enter
    /// and Esc work in it.
    pub(super) fn welcome_target_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.welcome_showing(cx) {
            return false;
        }
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
        let open = self.welcome.open == Some(WelcomePicker::Target);
        if primary && !m.alt && !m.shift && key == "p" {
            if open {
                self.close_welcome_targets(window, cx);
            } else {
                self.open_welcome_targets(window, cx);
            }
            return true;
        }
        if !open || primary || m.alt {
            return false;
        }
        let rows = self.welcome_where_items(cx).len();
        let cursor = self.welcome.target_list.as_ref().map_or(0, |l| l.cursor);
        match menu_key(key, m.shift, cursor, rows) {
            Some(MenuKey::Move(to)) => {
                if let Some(list) = self.welcome.target_list.as_mut() {
                    list.set_cursor(to, rows);
                    list.scroll.scroll_to_item(list.cursor);
                }
                cx.notify();
            }
            Some(MenuKey::Pick(row)) => self.pick_welcome_row(row, window, cx),
            Some(MenuKey::Close) => self.close_welcome_targets(window, cx),
            None => return false,
        }
        true
    }

    fn clear_welcome_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.welcome.input.clone() {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.welcome.attachments.clear();
        self.welcome.target = None;
    }

    /// Starts the selected backend, in the selected project, on what's typed in the task box with
    /// the chosen model and effort.
    pub(super) fn start_welcome_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.welcome_target(cx);
        let provider = self.welcome_provider(cx);
        let task = self.welcome.input.as_ref().map(|i| i.read(cx).value().trim().to_string()).unwrap_or_default();
        self.welcome.open = None;
        // The workspace the screen shows (a mirrored one too), as opposed to another target.
        let shown = self.state.read(cx).active().filter(|w| target == TargetChoice::Workspace(w.id.clone())).map(|w| (w.id.clone(), w.name.clone()));
        if let TargetChoice::Remote(remote) = &target {
            // The chip shows this machine's default when nothing was picked; the other machine
            // would start on its own default instead, so send what the chip shows.
            self.ensure_welcome_models(&provider, cx);
            let (model, effort) = {
                let harness = self.welcome.harness_defaults.as_ref();
                let saved_model = default_model(&provider, &self.state.read(cx).agent_models, harness.and_then(|(m, _)| m.as_deref()));
                let saved_effort = (provider == "winfer").then(|| harness.and_then(|(_, e)| e.clone())).flatten();
                (self.welcome.model.clone().or(saved_model), self.welcome.effort.clone().or(saved_effort).filter(|e| !e.is_empty() && e != "default"))
            };
            let first = FirstMessage { attachments: self.welcome.attachments.iter().map(|(a, _)| a.clone()).collect(), mode: Some(self.welcome_mode(cx).id().to_string()), ..Default::default() };
            match self.start_direct_remote_task(&remote.peer, &remote.machine, &remote.workspace_id, &provider, &task, Some(true), model, effort, first, cx) {
                Ok(started) => {
                    self.clear_welcome_draft(window, cx);
                    self.show_new_remote_thread(&started.id, cx);
                }
                Err(err) => self.toast(err, cx),
            }
            return;
        }
        let model = self.welcome.model.clone();
        let effort = self.welcome.effort.clone().filter(|e| !e.is_empty() && e != "default");
        // Only winfer code sessions can take files with their first message and run in a mode.
        let attachments: Vec<_> = self.welcome.attachments.iter().map(|(a, _)| a.clone()).filter(|_| provider == "winfer").collect();
        let mode = (provider == "winfer").then(|| self.welcome_mode(cx).id().to_string());
        let name = self.state.read(cx).provider_name(&provider);
        // Thread-first: what's typed (or an empty box) starts a new thread of the user's own.
        let place = match &shown {
            Some((id, ws_name)) => Some((id.clone(), ws_name.clone(), Some(true))),
            None => {
                let mut resolved = None;
                self.update_state(cx, |s| resolved = Some(resolve_target(s, &target, Some(true))));
                resolved.map(|r| (r.ws_id, r.ws_name, r.worktree))
            }
        };
        let Some((ws_id, ws_name, worktree)) = place else { return };
        let first = FirstMessage { attachments, mode, ..Default::default() };
        match self.start_direct_light_task(&ws_id, &ws_name, &provider, &task, worktree, model, effort, first, cx) {
            Ok((started, pane)) => {
                self.clear_welcome_draft(window, cx);
                self.update_state(cx, |s| s.log_activity(&ws_id, format!("New thread with {name}"), Some(provider.clone())));
                self.focus_new_thread(&started.id, &pane, &provider, window, cx);
            }
            // The draft stays: nothing was started where the user wanted it.
            Err(err) => self.toast(err, cx),
        }
    }

    pub(super) fn render_welcome(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let input = self.welcome_input(window, cx);
        let selected_provider = self.welcome_provider(cx);
        self.ensure_welcome_models(&selected_provider, cx);
        let (models, models_loading) = self.welcome_models_for(&selected_provider);
        let s = self.state.read(cx);
        let target = welcome_target_of(s, self.welcome.target.as_ref(), &self.online_remote_targets());
        let remote = matches!(target, TargetChoice::Remote(_));
        let target_name = target_label(s, &target);
        let selected_name = s.provider_name(&selected_provider);
        let provider_supports_model = s.providers.iter().any(|p| p.id == selected_provider && p.model_arg.is_some());
        let harness_model = self.welcome.harness_defaults.as_ref().and_then(|(m, _)| m.as_deref());
        let saved_agent_model = default_model(&selected_provider, &s.agent_models, harness_model);
        let saved_effort = if selected_provider == "winfer" {
            self.welcome.harness_defaults.as_ref().and_then(|(_, e)| e.clone())
        } else {
            None
        };
        let (winfer, other_agents) = split_harnesses(s);
        let missing = s.providers.iter().filter(|p| p.id != "shell" && !p.installed).count();

        let effective_model = self.welcome.model.as_deref().or(saved_agent_model.as_deref());
        let model_label = match effective_model {
            Some(id) => models.iter().find(|m| m.id == id).map(|m| m.label.clone()).unwrap_or_else(|| {
                if selected_provider == "winfer" { model_name(id, None) } else { id.to_string() }
            }),
            None => "Default model".to_string(),
        };
        let model_icon_provider = if selected_provider == "winfer" {
            effective_model.and_then(backend_of).map(|b| b.0).unwrap_or("winfer")
        } else {
            selected_provider.as_str()
        };
        let efforts = self.welcome_efforts_for(&selected_provider, &models, effective_model);
        let active_effort = self
            .welcome
            .effort
            .as_deref()
            .or(saved_effort.as_deref())
            .filter(|e| !e.is_empty() && efforts.iter().any(|x| x == e))
            .unwrap_or("default")
            .to_string();

        // A thread on another machine takes the same options as one here.
        let show_model_picker = provider_supports_model || !models.is_empty();
        let show_effort_picker = !efforts.is_empty() && selected_provider != "winfer";
        // WinferCode picks effort inside the model picker, so its chip names it.
        let chip_effort = (selected_provider == "winfer" && active_effort != "default").then(|| effort_label(&active_effort));
        let effective_owned = effective_model.unwrap_or_default().to_string();
        let open = self.welcome.open;

        // Model popover dropdown
        let model_popover = (open == Some(WelcomePicker::Model)).then(|| {
            // WinferCode gets the picker its chat has: rail, search, favourites, reasoning.
            if selected_provider == "winfer" {
                let search = self.welcome_search(window, cx);
                let catalog = self.welcome.harness_models.clone().unwrap_or_default();
                let favorites = self.welcome_favorites(cx);
                let picker = &self.welcome.picker;
                let panel = ModelPanel {
                    models: &catalog,
                    loading: models_loading,
                    current: &effective_owned,
                    favorites: &favorites,
                    query: search.read(cx).value().trim().to_lowercase(),
                    tab: picker.tab.clone(),
                    show_all: picker.show_all,
                    selected: picker.selected,
                    effort: active_effort.clone(),
                    model_label: if effective_owned.is_empty() { String::new() } else { model_name(&effective_owned, None) },
                    search: Some(search),
                    shortcuts: false,
                    // Ultracode is a setting of a running session: the chat offers it once there is one.
                    ultra: None,
                };
                let actions = ModelPanelActions::<Root> {
                    pick: |this, spec, _, cx| this.pick_welcome_model(spec, cx),
                    favorite: |this, spec, cx| this.toggle_welcome_favorite(spec, cx),
                    tab: |this, tab, cx| {
                        this.welcome.picker.tab = Some(tab);
                        this.welcome.picker.selected = None;
                        this.welcome.picker.show_all = false;
                        cx.notify();
                    },
                    more: |this, cx| {
                        this.welcome.picker.show_all = !this.welcome.picker.show_all;
                        cx.notify();
                    },
                    effort: |this, level, cx| {
                        this.welcome.effort = (level != "default").then_some(level);
                        this.welcome.open = None;
                        cx.notify();
                    },
                    step: |this, down, cx| this.step_welcome_picker(down, cx),
                };
                let (panel, rows) = model_panel(c, panel, actions, cx);
                self.welcome.picker.rows = rows;
                let panel = panel.id("welcome-model-pop").occlude().rounded_xl().border_1().border_color(c.edge).bg(c.raised).shadow_lg().overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                return deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(10);
            }
            let show_search = models.len() > 8;
            let search = show_search.then(|| self.welcome_search(window, cx));
            let query = search.as_ref().map(|s| s.read(cx).value().trim().to_lowercase()).unwrap_or_default();
            let filtered: Vec<&WelcomeModel> = models
                .iter()
                .filter(|m| query.is_empty() || m.label.to_lowercase().contains(&query) || m.id.to_lowercase().contains(&query))
                .take(80)
                .collect();
            let is_default = self.welcome.model.is_none();
            let default_desc = saved_agent_model
                .as_deref()
                .map(|m| format!("Default ({})", if selected_provider == "winfer" { model_name(m, None) } else { m.to_string() }))
                .unwrap_or_else(|| "Default model".to_string());
            let mut list = div().id("welcome-model-list").flex().flex_col().gap_px().max_h(px(240.0)).overflow_y_scroll().p_1p5();
            list = list.child(
                div().id("wm-default").flex().items_center().gap_2().h(px(30.0)).px_2p5().rounded_md().cursor_pointer().text_size(px(12.5))
                    .when(is_default, |d| d.bg(Hsla { a: 0.14, ..c.accent }).text_color(c.fg))
                    .when(!is_default, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.welcome.model = None;
                        this.welcome.effort = None;
                        this.welcome.open = None;
                        cx.notify();
                    }))
                    .child(div().flex_1().truncate().child(default_desc))
                    .when(is_default, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent))),
            );
            if models_loading && filtered.is_empty() {
                list = list.child(crate::ui::model_skeleton::model_skeleton(c, "wm-skeleton", 4, 30.0));
            }
            for (i, m) in filtered.into_iter().enumerate() {
                let on = self.welcome.model.as_deref() == Some(m.id.as_str());
                let pick_id = m.id.clone();
                let pick_efforts = m.efforts.clone();
                let icon_id = m.backend.as_deref().unwrap_or(&selected_provider).to_string();
                let show_icon = m.backend.is_some();
                list = list.child(
                    div().id(("wm-opt", i)).flex().items_center().gap_2().h(px(30.0)).px_2p5().rounded_md().cursor_pointer().text_size(px(12.5))
                        .when(on, |d| d.bg(Hsla { a: 0.14, ..c.accent }).text_color(c.fg))
                        .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.welcome.model = Some(pick_id.clone());
                            // Drop effort if the newly picked model doesn't support it.
                            if let Some(cur) = &this.welcome.effort {
                                let keep = match &pick_efforts {
                                    Some(v) => v.iter().any(|x| x == cur),
                                    None => true,
                                };
                                if !keep {
                                    this.welcome.effort = None;
                                }
                            }
                            this.welcome.open = None;
                            cx.notify();
                        }))
                        .when(show_icon, |d| d.child(mark(c, &icon_id, 13.0, 1.0)))
                        .child(div().flex_1().min_w_0().truncate().child(m.label.clone()))
                        .when(on, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent))),
                );
            }
            let panel = div().id("welcome-model-pop").w(px(290.0)).rounded_xl().bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when_some(search, |d, s| {
                    d.child(div().flex().items_center().gap_2().px_2p5().py_1p5()
                        .child(Icon::new(IconName::Search).size(px(12.5)).text_color(c.subtle))
                        .child(div().flex_1().min_w_0().child(Input::new(&s).appearance(false))))
                })
                .child(list);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(10)
        });

        // Effort popover dropdown
        let effort_popover = (open == Some(WelcomePicker::Effort) && show_effort_picker).then(|| {
            let mut list = div().flex().flex_col().gap_px().p_1p5();
            for (i, lvl) in efforts.iter().enumerate() {
                let on = active_effort == *lvl;
                let pick = lvl.clone();
                let hint = effort_hint(lvl);
                list = list.child(
                    div().id(("we-opt", i)).flex().items_center().gap_2().h(px(32.0)).px_2p5().rounded_md().cursor_pointer().text_size(px(12.5))
                        .when(on, |d| d.bg(Hsla { a: 0.14, ..c.accent }).text_color(c.fg))
                        .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.welcome.effort = if pick == "default" { None } else { Some(pick.clone()) };
                            this.welcome.open = None;
                            cx.notify();
                        }))
                        .child(effort_glyph(if on { c.accent } else { c.muted }, lvl, 15.0))
                        .child(div().flex_1().min_w_0().flex().items_center().gap_1p5()
                            .child(effort_label(lvl))
                            .when(!hint.is_empty(), |d| d.child(div().truncate().text_size(px(10.5)).text_color(c.subtle).child(hint))))
                        .when(on, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent))),
                );
            }
            let panel = div().id("welcome-effort-pop").w(px(260.0)).rounded_xl().bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(list);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(10)
        });

        let is_winfer = selected_provider == "winfer";
        let mode = self.welcome_mode(cx);
        let mode_color = if matches!(mode, Mode::Autopilot | Mode::AutopilotPlan) { c.warning } else { c.muted };
        let mode_popover = (open == Some(WelcomePicker::Mode) && is_winfer).then(|| {
            let mut list = div().p_2().flex().flex_col().gap_0p5();
            for (i, m) in Mode::ALL.into_iter().enumerate() {
                let on = m == mode;
                list = list.child(div().id(("wmode-opt", i)).flex().items_center().gap_2p5().px_2p5().py_1p5().rounded_lg().cursor_pointer()
                    .when(on, |d| d.bg(Hsla { a: 0.12, ..c.accent }))
                    .when(!on, |d| d.hover(move |d| d.bg(c.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let no_project = this.welcome_target(cx) == TargetChoice::NoProject;
                        this.welcome.mode = Some((m, no_project));
                        this.welcome.open = None;
                        cx.notify();
                    }))
                    .child(crate::ui::code_pickers::mode_glyph(if on { c.accent } else { c.muted }, m, 18.0))
                    .child(div().flex_1().flex().flex_col().child(div().text_size(T_MD).text_color(c.fg).child(m.label())).child(div().text_size(px(11.5)).text_color(c.subtle).child(m.hint())))
                    .when(on, |d| d.child(Icon::new(IconName::Check).size(px(14.0)).text_color(c.accent))));
            }
            let panel = div().id("welcome-mode-pop").w(px(330.0)).rounded_xl().bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(list);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(10)
        });
        let attach_btn = is_winfer.then(|| {
            div().id("welcome-attach").size(px(28.0)).flex_shrink_0().flex().items_center().justify_center().rounded_lg().cursor_pointer().text_color(c.subtle)
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(tip("Attach files or images"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.pick_welcome_files(cx)))
                .child(Icon::new(IconName::Paperclip).size(px(15.0)))
        });
        let mode_btn = is_winfer.then(|| {
            div().relative().flex_shrink_0().children(mode_popover).child(
                pill(c, "welcome-mode-btn", Some(crate::ui::code_pickers::mode_glyph(mode_color, mode, 14.0)), None, 26.0)
                    .text_color(mode_color)
                    .tooltip(tip(format!("Mode: {}", mode.label())))
                    .when(open == Some(WelcomePicker::Mode), |d| d.bg(c.hover).text_color(c.fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.welcome.open = if this.welcome.open == Some(WelcomePicker::Mode) { None } else { Some(WelcomePicker::Mode) };
                        cx.notify();
                    })),
            )
        });
        // The project menu: the New thread dialog's searchable "Where" list.
        let where_items = self.welcome_where_items(cx);
        let target_menu = (open == Some(WelcomePicker::Target)).then(|| self.welcome.target_list.as_ref().map(|list| {
            let on_pick: super::where_picker::OnPick = std::rc::Rc::new(|this: &mut Self, i, _, window, cx| this.pick_welcome_row(i, window, cx));
            let rows = super::where_picker::where_rows(c, "wt-where", &where_items, false, list, Some(&target), on_pick, cx);
            let panel = div().w(WHERE_MENU_W).flex().flex_col().gap(crate::theme::SP_3).p(crate::theme::SP_3).rounded(crate::theme::R_LG).border_1().border_color(c.border).bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(super::where_picker::where_search(c, list, window, cx))
                .child(rows);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(10)
        })).flatten();
        let target_btn = div().relative().flex_shrink_0().children(target_menu).child(
            pill(c, "welcome-target-btn", Some(match &target {
                // A folder, not the workspace's letter: the chip reads as "where it runs".
                TargetChoice::Workspace(_) => Icon::new(IconName::Folder).size(crate::theme::ICON_SM).text_color(c.muted).into_any_element(),
                _ => target_mark(&target, &target_name, c.muted),
            }), Some(SharedString::from(target_name.clone())), 26.0)
                .max_w(px(200.0))
                .tooltip(tip(if cfg!(target_os = "macos") { "Project (⌘P)" } else { "Project (Ctrl+P)" }))
                .when(open == Some(WelcomePicker::Target), |d| d.bg(c.hover).text_color(c.fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.welcome.open == Some(WelcomePicker::Target) {
                        this.close_welcome_targets(window, cx);
                    } else {
                        this.open_welcome_targets(window, cx);
                    }
                }))
                .child(Icon::new(IconName::ChevronDown).size(px(11.0)).text_color(c.subtle)),
        );
        let picker_row = Some({
            div().flex().items_center().gap_1p5().px_2p5().pt_1p5().pb(px(1.0))
                .child(target_btn)
                .children(attach_btn)
                .children(mode_btn)
                .when(show_model_picker, |d| {
                    d.child(
                        div().relative()
                            .child(
                                div().id("welcome-model-btn").flex().items_center().gap_1p5().h(px(26.0)).px_2().rounded_md().cursor_pointer().text_size(T_SM)
                                    .text_color(if open == Some(WelcomePicker::Model) { c.fg } else { c.muted })
                                    .when(open == Some(WelcomePicker::Model), |d| d.bg(c.active))
                                    .hover(move |d| d.bg(c.active).text_color(c.fg))
                                    .tooltip(move |window, cx| Tooltip::new("Choose model for this agent").build(window, cx))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.welcome.open = if this.welcome.open == Some(WelcomePicker::Model) { None } else { Some(WelcomePicker::Model) };
                                        if this.welcome.open == Some(WelcomePicker::Model) {
                                            this.welcome.picker.tab = None;
                                            this.welcome.picker.selected = None;
                                            this.welcome.picker.show_all = false;
                                            let search = this.welcome_search(window, cx);
                                            search.update(cx, |st, cx| st.set_value("", window, cx));
                                            search.read(cx).focus_handle(cx).focus(window, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(mark(c, model_icon_provider, 13.0, 1.0))
                                    .child(div().max_w(px(200.0)).truncate().child(model_label.clone()))
                                    .when_some(chip_effort, |d, e| d.child(div().flex_shrink_0().text_color(c.subtle).child(format!("· {e}"))))
                                    .when(selected_provider != "winfer", |d| d.child(Icon::new(IconName::ChevronDown).size(px(11.0)).text_color(c.subtle))),
                            )
                            .children(model_popover),
                    )
                })
                .when(show_effort_picker, |d| {
                    let eff_tip = format!("Reasoning effort: {}", effort_label(&active_effort));
                    d.child(
                        div().relative()
                            .child(
                                div().id("welcome-effort-btn").flex().items_center().gap_1p5().h(px(26.0)).px_2().rounded_md().cursor_pointer().text_size(T_SM)
                                    .text_color(if open == Some(WelcomePicker::Effort) { c.fg } else { c.muted })
                                    .when(open == Some(WelcomePicker::Effort), |d| d.bg(c.hover))
                                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                    .tooltip(move |window, cx| Tooltip::new(eff_tip.clone()).build(window, cx))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.welcome.open = if this.welcome.open == Some(WelcomePicker::Effort) { None } else { Some(WelcomePicker::Effort) };
                                        cx.notify();
                                    }))
                                    .child(effort_glyph(c.muted, &active_effort, 14.0))
                                    .child(effort_label(&active_effort))
                                    .child(Icon::new(IconName::ChevronDown).size(px(11.0)).text_color(c.subtle)),
                            )
                            .children(effort_popover),
                    )
                })
        });

        let card_shadow = if c.light {
            vec![
                BoxShadow { color: hsla(0.0, 0.0, 0.0, 0.07), offset: point(px(0.0), px(2.0)), blur_radius: px(10.0), spread_radius: px(-2.0), inset: false },
                BoxShadow { color: hsla(0.0, 0.0, 0.0, 0.04), offset: point(px(0.0), px(1.0)), blur_radius: px(3.0), spread_radius: px(0.0), inset: false },
            ]
        } else {
            vec![
                BoxShadow { color: hsla(0.0, 0.0, 0.0, 0.36), offset: point(px(0.0), px(4.0)), blur_radius: px(14.0), spread_radius: px(-2.0), inset: false },
                BoxShadow { color: hsla(0.0, 0.0, 0.0, 0.22), offset: point(px(0.0), px(1.0)), blur_radius: px(3.0), spread_radius: px(0.0), inset: false },
            ]
        };

        let thumbs = (selected_provider == "winfer" && !self.welcome.attachments.is_empty()).then(|| {
            let mut row = div().flex().flex_wrap().gap_2().px_3p5().pt_2p5();
            for (i, (a, image)) in self.welcome.attachments.iter().enumerate() {
                let remove = cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if i < this.welcome.attachments.len() {
                        this.welcome.attachments.remove(i);
                    }
                    cx.notify();
                });
                row = row.child(match image {
                    Some(image) => div().id(("welcome-att", i)).relative().size(px(48.0)).flex_shrink_0().rounded_md().overflow_hidden().bg(c.hover).border_1().border_color(c.border)
                        .tooltip(tip(a.name.clone()))
                        .child(gpui_kit::img(image.clone()).size(px(48.0)).object_fit(ObjectFit::Cover))
                        .child(
                            div().id(("welcome-att-x", i)).absolute().top(px(2.0)).right(px(2.0)).size(px(16.0)).flex().items_center().justify_center().rounded_full()
                                .bg(Hsla { a: 0.85, ..c.panel }).text_color(c.fg).cursor_pointer().hover(move |d| d.bg(c.panel))
                                .on_click(remove)
                                .child(Icon::new(IconName::X).size(px(10.0))),
                        ),
                    None => div().id(("welcome-att", i)).flex().items_center().gap_1p5().h(px(24.0)).max_w(px(200.0)).min_w_0().overflow_hidden().pl_2().pr_1().rounded_lg().bg(c.hover).border_1().border_color(c.border)
                        .text_size(px(11.5)).text_color(c.muted)
                        .tooltip(tip(a.path.clone().unwrap_or_else(|| a.name.clone())))
                        .child(Icon::new(if a.mime.starts_with("image/") { IconName::Image } else { IconName::FileText }).size(px(12.0)).flex_shrink_0())
                        .child(div().min_w_0().flex_1().truncate().child(a.name.clone()))
                        .child(
                            div().id(("welcome-att-x", i)).size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded_md().cursor_pointer().hover(move |d| d.bg(c.active))
                                .on_click(remove)
                                .child(Icon::new(IconName::X).size(px(10.0))),
                        ),
                });
            }
            row
        });

        let animate_send = self.state.read(cx).rest.get("codeWeb").and_then(|v| v["sendAnimation"].as_bool()).unwrap_or(true);
        let has_task = !input.read(cx).value().trim().is_empty() || (selected_provider == "winfer" && !self.welcome.attachments.is_empty());
        let start_btn = crate::ui::code_view::nebula_send(c, false, has_task, animate_send, IconName::ArrowUp, 32.0)
            .tooltip(move |window, cx| Tooltip::new("Start (Enter)").build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.start_welcome_task(window, cx)));

        let task = div().id("welcome-task").w_full().flex().flex_col().rounded_xl().bg(c.raised).shadow(card_shadow.clone()).border_1().border_color(c.edge)
            .when(selected_provider == "winfer", |d| {
                d.drag_over::<ExternalPaths>(move |d, _, _, _| d.border_color(c.accent))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        this.attach_welcome_paths(paths.paths(), cx);
                        cx.stop_propagation();
                    }))
            })
            .children(thumbs)
            .child(
                div().w_full().flex().items_center().gap_2().h(px(46.0)).px_3p5()
                    .child(mark(c, &selected_provider, 16.0, 1.0))
                    .child(div().flex_1().min_w_0().child(Input::new(&input).appearance(false))),
            )
            .child(
                // Bottom bar: pickers on the left, send button in the bottom-right corner.
                div().w_full().flex().items_end().pb_1p5().pr_1p5()
                    .child(div().flex_1().min_w_0().children(picker_row))
                    .child(start_btn),
            );

        let harness_btn = |id: String, name: String, big: bool, cx: &mut Context<Self>| {
            let on = id == selected_provider;
            let pick = id.clone();
            div().id(SharedString::from(format!("welcome-{id}"))).flex().items_center().justify_center().gap(crate::theme::SP_3).h(crate::theme::H_BTN).px(crate::theme::SP_5).rounded(crate::theme::R_SM).text_size(T_MD)
                .when(!big, |d| d.min_w(px(80.0)))
                .border_1()
                .when(on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg))
                .when(!on, |d| d.border_color(c.border).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if this.welcome.provider.as_deref() != Some(pick.as_str()) {
                        this.welcome.provider = Some(pick.clone());
                        this.welcome.model = None;
                        this.welcome.effort = None;
                        this.welcome.open = None;
                        this.ensure_welcome_models(&pick, cx);
                        cx.notify();
                    }
                    if e.click_count() == 2 {
                        this.start_welcome_task(window, cx);
                    }
                }))
                .child(mark(c, &id, crate::theme::ICON_SM / px(1.0), 1.0))
                .child(if big { "WinferCode".to_string() } else { name })
                // Quiet inline hint instead of a floating badge.
                .when(big, |d| d.child(div().text_color(c.subtle).child("· recommended")))
        };

        let has_winfer = winfer.is_some();
        let expanded = others_open(self.welcome.show_others, &selected_provider, has_winfer);
        let (winfer, other_agents, missing) = if remote { (None, Vec::new(), 0) } else { (winfer, other_agents, missing) };
        let expanded = expanded && !remote;
        let picks = winfer.map(|(id, name)| {
            let wrapped = harness_btn(id, name, true, cx);
            let toggle = (!other_agents.is_empty() || missing > 0).then(|| {
                let picked = (selected_provider != "winfer").then_some(selected_name.as_str());
                let marked = picked.is_some() && !expanded;
                div().id("welcome-other-harnesses").flex().items_center().gap(crate::theme::SP_2).h(crate::theme::H_BTN).px(crate::theme::SP_5).rounded(crate::theme::R_SM).border_1().cursor_pointer().text_size(T_MD)
                    .when(marked, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg))
                    .when(!marked, |d| d.border_color(gpui_kit::transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.welcome.show_others = Some(!expanded);
                        cx.notify();
                    }))
                    .child(other_harnesses_label(expanded, picked))
                    .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(crate::theme::ICON_XS).text_color(c.subtle))
            });
            div().flex().items_center().justify_center().gap(crate::theme::SP_4).w_full().child(wrapped).children(toggle)
        });
        let others = expanded.then(|| {
            let mut row = div().flex().flex_wrap().items_stretch().justify_center().gap_2().w_full();
            for (id, name) in other_agents {
                row = row.child(harness_btn(id, name, false, cx));
            }
            let more = (missing > 0).then(|| div().id("welcome-more-agents").flex().items_center().text_size(T_SM).text_color(c.subtle).cursor_pointer().hover(move |d| d.text_color(c.fg))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.execute(Command::Settings(Some("agents".into())), window, cx);
                    this.scroll_settings_to_install(cx);
                }))
                .child(format!("+ {missing} more agents you can install")));
            div().flex().flex_col().items_center().gap_2().w_full().child(row).children(more)
        });

        div().size_full().flex().items_center().justify_center().rounded_lg().bg(c.panel)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.welcome.open.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                div().w(px(620.0)).max_w(relative(0.92)).flex().flex_col().items_center().gap_5()
                    .child(div().flex().flex_col().items_center().gap_1()
                        .child(div().text_size(T_XL).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(welcome_heading(&target, &target_name)))
                        .child(div().text_size(T_MD).text_color(c.muted).child(welcome_blurb(&target))))
                    .child(task)
                    .child(div().flex().flex_col().items_center().gap_3().w_full().children(picks).children(others)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{AppState, MenuKey, Mode, RemoteTarget, TargetChoice, add_folder_keeping_view, chat_only, kept_effort, menu_key, other_harnesses_label, others_open, welcome_heading, welcome_mode_for, welcome_target_of};
    use crate::model::{NO_PROJECT_LABEL, NO_PROJECT_WORKSPACE_ID};

    fn two_workspaces() -> (AppState, String, String) {
        let mut s = AppState::default();
        for dir in ["/tmp/winfer-welcome-api", "/tmp/winfer-welcome-web"] {
            std::fs::create_dir_all(winfer_core::folders::expand(dir)).unwrap();
        }
        let a = s.create_workspace("api", "/tmp/winfer-welcome-api");
        let b = s.create_workspace("web", "/tmp/winfer-welcome-web");
        s.active_workspace_id = a.clone();
        (s, a, b)
    }

    #[test]
    fn terminal_panes_leave_out_fast_twins_their_cli_rejects() {
        assert!(chat_only("grok", "grok/grok-4.7-fast") && chat_only("cursor", "cursor/composer-2.5-fast"));
        assert!(!chat_only("grok", "grok/grok-4.7") && !chat_only("codex", "codex/gpt-6.2-sol-fast"));
    }

    #[test]
    fn a_new_model_keeps_the_effort_it_offers_and_drops_the_rest() {
        let efforts = |l: &[&str]| l.iter().map(|e| e.to_string()).collect::<Vec<_>>();
        assert_eq!(kept_effort(Some("high".into()), Some(&efforts(&["low", "high"]))), Some("high".into()));
        assert_eq!(kept_effort(Some("max".into()), Some(&efforts(&["low", "high"]))), None);
        assert_eq!(kept_effort(Some("max".into()), Some(&[])), None, "a model without efforts keeps none");
        assert_eq!(kept_effort(Some("max".into()), None), Some("max".into()), "unlisted: the backend decides");
        assert_eq!(kept_effort(None, Some(&efforts(&["low"]))), None);
    }

    #[test]
    fn a_remote_welcome_thread_starts_in_the_picked_mode_else_ask() {
        let far = RemoteTarget { peer: "p".into(), machine: "mac".into(), workspace_id: "w".into(), workspace_name: "core".into() };
        let target = TargetChoice::Remote(far);
        assert_eq!(welcome_mode_for(&target, None, Some(Mode::Autopilot)), Mode::Ask, "this machine's default stays here");
        assert_eq!(welcome_mode_for(&target, Some((Mode::Plan, false)), Some(Mode::Autopilot)), Mode::Plan);
    }

    #[test]
    fn the_target_defaults_to_the_shown_workspace_and_follows_the_pick_only_there() {
        let (mut s, a, b) = two_workspaces();
        assert_eq!(welcome_target_of(&s, None, &[]), TargetChoice::Workspace(a.clone()));
        let picked = (a.clone(), TargetChoice::Workspace(b.clone()));
        assert_eq!(welcome_target_of(&s, Some(&picked), &[]), TargetChoice::Workspace(b.clone()));
        let none = (a.clone(), TargetChoice::NoProject);
        assert_eq!(welcome_target_of(&s, Some(&none), &[]), TargetChoice::NoProject);
        let remote = RemoteTarget { peer: "p".into(), machine: "mac".into(), workspace_id: "w".into(), workspace_name: "core".into() };
        let far = (a.clone(), TargetChoice::Remote(remote.clone()));
        assert_eq!(welcome_target_of(&s, Some(&far), &[]), TargetChoice::Remote(remote), "gone offline: starting says so");
        // Another workspace's screen starts from that workspace again.
        s.active_workspace_id = b.clone();
        assert_eq!(welcome_target_of(&s, Some(&none), &[]), TargetChoice::Workspace(b.clone()));
        // A picked workspace that was removed falls back to the shown one.
        let gone = (b.clone(), TargetChoice::Workspace("gone".into()));
        assert_eq!(welcome_target_of(&s, Some(&gone), &[]), TargetChoice::Workspace(b));
        let np = s.ensure_no_project_workspace();
        assert_eq!(np, NO_PROJECT_WORKSPACE_ID);
        s.active_workspace_id = np;
        assert_eq!(welcome_target_of(&s, None, &[]), TargetChoice::NoProject);
        assert!(!welcome_heading(&TargetChoice::NoProject, NO_PROJECT_LABEL).contains(NO_PROJECT_LABEL));
    }

    #[test]
    fn no_project_never_inherits_a_default_or_a_projects_autopilot() {
        let project = TargetChoice::Workspace("a".into());
        let autopilot = Some(Mode::Autopilot);
        assert_eq!(welcome_mode_for(&TargetChoice::NoProject, None, autopilot), Mode::Ask);
        assert_eq!(welcome_mode_for(&TargetChoice::NoProject, Some((Mode::Autopilot, false)), autopilot), Mode::Ask);
        assert_eq!(welcome_mode_for(&TargetChoice::NoProject, Some((Mode::Autopilot, true)), None), Mode::Autopilot, "picked for it");
        assert_eq!(welcome_mode_for(&project, None, autopilot), Mode::Autopilot);
        assert_eq!(welcome_mode_for(&project, Some((Mode::Ask, true)), autopilot), Mode::Autopilot);
        assert_eq!(welcome_mode_for(&project, Some((Mode::Ask, false)), autopilot), Mode::Ask);
    }

    #[test]
    fn a_focused_thread_closing_shows_the_welcome_screen_and_leaving_it_does_not() {
        use super::{ThreadWatch::*, thread_watch};
        let w = |id: &str, open: bool, ws: Option<&str>| (id.to_string(), open, ws.map(str::to_string));
        // Open, then closed (cancelled, merged) while focused: the welcome screen, for its workspace.
        assert_eq!(thread_watch(Some(w("t1", true, Some("a"))), Some(w("t1", false, Some("a"))), None), Closed(Some("a".into())));
        // Removed altogether: its workspace comes from the frame before.
        assert_eq!(thread_watch(Some(w("t1", true, Some("a"))), Some(w("t1", false, None)), None), Closed(Some("a".into())));
        // Thread cleared because it is gone (stop_fork, removed): the same.
        assert_eq!(thread_watch(Some(w("t1", true, Some("a"))), None, Some(false)), Closed(Some("a".into())));
        // Back to Home / another view with the task still open: the user's own.
        assert_eq!(thread_watch(Some(w("t1", true, Some("a"))), None, Some(true)), Keep(None));
        // A thread that was already closed when opened (from the settled list) stays.
        assert_eq!(thread_watch(None, Some(w("t1", false, Some("a"))), None), Keep(Some(w("t1", false, Some("a")))));
        assert_eq!(thread_watch(Some(w("t1", false, Some("a"))), Some(w("t1", false, Some("a"))), None), Keep(Some(w("t1", false, Some("a")))));
        // Another thread opened: watched anew; closing a thread that isn't focused changes nothing.
        assert_eq!(thread_watch(Some(w("t1", true, Some("a"))), Some(w("t2", true, Some("b"))), None), Keep(Some(w("t2", true, Some("b")))));
        assert_eq!(thread_watch(None, None, None), Keep(None));
    }

    #[test]
    fn the_welcome_after_a_close_preselects_its_workspace_else_the_last_used_else_no_project() {
        use super::welcome_workspace_after;
        let (mut s, a, b) = two_workspaces();
        s.set_active_workspace(&a);
        assert_eq!(welcome_workspace_after(&s, Some(b.clone())), (Some(b.clone()), false), "its own workspace, still open");
        assert_eq!(welcome_workspace_after(&s, Some("gone".into())), (Some(a.clone()), false), "else the last used");
        assert_eq!(welcome_workspace_after(&s, None), (Some(a), false));
        assert_eq!(welcome_workspace_after(&s, Some(crate::model::NO_PROJECT_WORKSPACE_ID.into())), (None, true), "a No project thread");
        let none = AppState::new();
        assert_eq!(welcome_workspace_after(&none, Some("gone".into())), (None, true), "no workspace at all");
    }

    #[test]
    fn opening_a_known_folder_reuses_it_and_the_screen_stays() {
        let (mut s, a, b) = two_workspaces();
        let before = s.workspaces.len();
        assert_eq!(add_folder_keeping_view(&mut s, "/tmp/winfer-welcome-web/"), b);
        assert_eq!(s.workspaces.len(), before);
        let new = add_folder_keeping_view(&mut s, "/tmp/winfer-welcome-docs");
        assert_eq!(s.workspaces.len(), before + 1);
        assert_ne!(new, a);
        assert_eq!(s.active_workspace_id, a);
    }

    #[test]
    fn the_project_menu_takes_the_keyboard() {
        assert_eq!(menu_key("down", false, 2, 3), Some(MenuKey::Move(0)));
        assert_eq!(menu_key("up", false, 0, 3), Some(MenuKey::Move(2)));
        assert_eq!(menu_key("tab", true, 1, 3), Some(MenuKey::Move(0)));
        assert_eq!(menu_key("enter", false, 5, 3), Some(MenuKey::Pick(2)));
        assert_eq!(menu_key("escape", false, 0, 3), Some(MenuKey::Close));
        assert_eq!(menu_key("a", false, 0, 3), None);
    }

    #[test]
    fn other_harnesses_stay_folded_unless_one_is_picked_or_winfer_is_missing() {
        assert!(!others_open(None, "winfer", true));
        assert!(others_open(None, "codex", true), "a picked one is shown");
        assert!(others_open(Some(true), "winfer", true));
        assert!(!others_open(Some(false), "codex", true));
        assert!(others_open(Some(false), "codex", false), "they're all there is");
        // Folded away, the toggle names the pick.
        assert_eq!(other_harnesses_label(false, Some("Codex")), "Other harnesses · Codex");
        assert_eq!(other_harnesses_label(true, Some("Codex")), "Other harnesses");
        assert_eq!(other_harnesses_label(false, None), "Other harnesses");
    }
}
