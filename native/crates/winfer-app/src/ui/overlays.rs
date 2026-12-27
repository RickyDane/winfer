//! Modal layers: command palette, shortcut sheet, agents' questions, toasts
//! (port of `features/palette`, `QuestionDialog.tsx` and `Toaster.tsx`).

use crate::theme::{ICON, R_LG, R_MD, R_SM, SP_3, SP_5, SP_6, SP_7, T_LG, T_MD, T_SM, T_XS};
use super::commands::{BINDINGS, Command, PaneRef, ViewTarget, chord_for, format_chord, keys_for};
use super::*;
use crate::model::Overlay;
use gpui_kit::component::text::TextView;
use crate::model::layout::{PRESETS, Preset};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};

pub struct Entry {
    pub title: String,
    pub keys: Option<String>,
    pub commands: Vec<Command>,
}

/// Subsequence match; lower is better. Rewards contiguous and word-start hits.
pub fn score(query: &str, text: &str) -> Option<f64> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0.0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut pos: i64 = -1;
    let mut total = 0.0;
    for ch in q.chars() {
        let next = (pos + 1) as usize + t.get((pos + 1) as usize..)?.iter().position(|c| *c == ch)?;
        let gap = next as i64 - pos - 1;
        let word_start = next == 0 || matches!(t[next - 1], ' ' | ':');
        if !word_start && gap > 0 {
            total += 2.0 + gap as f64 * 0.1;
        }
        pos = next as i64;
    }
    Some(total + t.len() as f64 * 0.01)
}

fn preset_name(p: Preset) -> &'static str {
    match p {
        Preset::Auto => "auto",
        Preset::MainStack => "main-stack",
        Preset::Grid => "grid",
        Preset::Columns => "columns",
        Preset::Rows => "rows",
    }
}

/// An icon for a palette entry, from its title.
fn palette_icon(title: &str) -> IconName {
    let starts = |p: &str| title.starts_with(p);
    if starts("Approve") {
        IconName::Check
    } else if starts("Go to") || starts("Focus") {
        IconName::ArrowRight
    } else if starts("New") {
        IconName::Plus
    } else if starts("Split") {
        IconName::PanelRight
    } else if starts("Close") {
        IconName::X
    } else if starts("Theme") {
        IconName::Palette
    } else if starts("Layout") {
        IconName::LayoutGrid
    } else if starts("Settings") || starts("Open settings") {
        IconName::Settings
    } else if starts("Browser") || starts("Open URL") {
        IconName::Globe
    } else if starts("Workspace") || starts("Switch") {
        IconName::FolderOpen
    } else if title.contains("model") || title.contains("Model") {
        IconName::Cpu
    } else {
        IconName::Zap
    }
}

fn palette_entries(s: &AppState, recipes: Vec<(String, String)>) -> Vec<Entry> {
    use Command as C;
    let mut plain: Vec<(String, Vec<Command>)> = Vec::new();
    let mut add = |title: &str, cmd: Command| plain.push((title.to_string(), vec![cmd]));
    let overlay = |o| C::Overlay { overlay: o, provider: None };
    let focused = || PaneRef::Focused;

    // Agents waiting for you come first.
    for pane in s.all_panes().filter(|p| !p.archived && p.provider != "shell" && p.status == crate::model::AgentStatus::NeedsInput) {
        let label = s.pane_label(pane);
        add(&format!("Approve: {label}"), C::Approve(PaneRef::Id(pane.id.clone())));
        add(&format!("Go to: {label}"), C::Focus(PaneRef::Id(pane.id.clone())));
    }
    for p in s.providers.iter().filter(|p| p.installed) {
        add(&format!("New session: {}", p.name), C::Overlay { overlay: Overlay::NewPane, provider: Some(p.id.clone()) });
    }
    let active = s.active();
    if active.is_some_and(|w| w.use_worktrees) {
        add("New session without worktree", C::Spawn { provider: None, count: 1, prompt: None, worktree: Some(false), model: None });
    }
    add("Split right: new session beside", C::Split { dir: SplitDir::Row });
    add("Split down: new session below", C::Split { dir: SplitDir::Col });
    add("Close thread or pane", C::Close(focused()));
    add("Change model…", overlay(Overlay::Model));
    add("Close all panes", C::CloseAll);
    if let Some(w) = active {
        for (i, pane) in w.ordered_panes().into_iter().filter(|p| !p.archived).enumerate() {
            add(&format!("Focus Pane {}: {}", i + 1, s.provider_name(&pane.provider)), C::Focus(PaneRef::Id(pane.id.clone())));
        }
    }
    add("Next agent needing attention", C::NextAttention);
    add("Toggle zoom", C::Zoom(focused()));
    for (change, axis, delta) in [("wider", SplitDir::Row, 0.05), ("narrower", SplitDir::Row, -0.05), ("taller", SplitDir::Col, 0.05), ("shorter", SplitDir::Col, -0.05)] {
        add(&format!("Make pane {change}"), C::Resize { target: focused(), axis, delta });
    }
    use commands::Direction as D;
    for (name, dir) in [("left", D::Left), ("right", D::Right), ("up", D::Up), ("down", D::Down)] {
        add(&format!("Swap pane {name}"), C::SwapDir(dir));
    }
    add("Bigger terminal text", C::TerminalZoom(1));
    add("Smaller terminal text", C::TerminalZoom(-1));
    add("Default terminal text size", C::TerminalZoom(0));
    add("Archive pane", C::Archive { target: focused(), restore: false });
    for p in s.all_panes().filter(|p| p.archived) {
        add(&format!("Restore from archive: {}", s.pane_label(p)), C::Archive { target: PaneRef::Id(p.id.clone()), restore: true });
    }
    add("Archived sessions", C::View(ViewTarget::Set(View::Archive)));
    add("New thread…", C::NewThread { workspace_id: None });
    add("Filter threads by project…", C::FilterThreads);
    add("Home: orchestrator for every workspace", C::View(ViewTarget::Set(View::Home)));
    add("Overview of all threads", C::View(ViewTarget::Set(View::Overview)));
    add("Start page: start a thread", C::View(ViewTarget::Set(View::Start)));
    add("Panes of this project", C::WorkspaceTab);
    add("Switch workspace…", C::WorkspaceTabMenu);
    add("Session progress", overlay(Overlay::Progress));
    add("New worktree from a branch…", overlay(Overlay::Branch));
    add("History of merged features", overlay(Overlay::History));
    add("Review finished work", overlay(Overlay::Review));
    add("Show changes", C::ShowChanges(focused()));
    add(if s.focused_pane_id.is_some() { "Open in code editor" } else { "Open in code editor (project folder)" }, C::EditorOpen { target: Some(focused()), editor: None });
    add("Merge worktree into base branch", C::MergeWorktree(focused()));
    add("Discard worktree", C::DiscardWorktree(focused()));
    let toggle = if active.is_some_and(|w| w.use_worktrees) { "Disable worktrees for new agents" } else { "Enable worktrees for new agents" };
    add(toggle, C::ToggleWorktrees);
    add("Equalize panes", C::LayoutEqualize);
    for preset in PRESETS {
        add(&format!("Layout: {}", preset_name(preset)), C::LayoutPreset(Some(preset)));
    }
    for w in s.workspaces.iter().filter(|w| w.is_user_workspace()) {
        add(&format!("Workspace: {}", w.name), C::WorkspaceSwitch(w.id.clone()));
    }
    add("New workspace…", C::WorkspaceCreate);
    add("Browser: new tab", C::BrowserNewTab);
    add("Browser: close tab", C::BrowserCloseTab);
    add("Browser: back", C::BrowserHistory(-1));
    add("Browser: forward", C::BrowserHistory(1));
    add("Browser: reload", C::BrowserHistory(0));
    add("Browser: open address…", C::BrowserFocusUrl);
    add("Toggle sidebar", C::ToggleSidebar);
    let density = crate::model::ThreadDensity::read(s);
    add(sidebar_density_title(density), C::SetThreadDensity(density.other()));
    add("Toggle browser", C::ToggleBrowser);
    add("Side panel: terminal", C::SidePanel { panel: SidePanel::Terminal, show: true });
    add("Side panel: Android device", C::SidePanel { panel: SidePanel::Device, show: true });
    add("Side panel: browser", C::SidePanel { panel: SidePanel::Browser, show: true });
    add("Side panel: file viewer", C::SidePanel { panel: SidePanel::Viewer, show: true });
    for t in crate::theme::THEMES.iter() {
        add(&format!("Theme: {}", t.name), C::Theme(t.id.clone()));
    }
    add("Settings", C::Settings(None));
    add("Check for updates", C::CheckUpdates);
    if cfg!(target_os = "macos") {
        add("Install WinferOS: a VM for agents on this Mac", C::InstallWinferOs);
    }
    for p in winfer_core::cloud::api::Provider::ALL.into_iter().filter(|p| winfer_core::cloud::get().connected(*p)) {
        add(&format!("New server at {}…", p.name()), C::NewServer(p));
    }
    add("Live voice conversation", C::LiveVoice);
    add("Transcribe in the background: start or stop", C::Transcribe);
    add("Transcripts", C::View(ViewTarget::Set(View::Transcripts)));
    add("Keyboard shortcuts", C::CheatSheet);
    add("Interrupt agent", C::Interrupt(focused()));
    add("Stop all agents", C::InterruptAll);
    add("Approve agent's request", C::Approve(focused()));
    add("Broadcast to all agents…", overlay(Overlay::Broadcast));
    add("Agent bar: message, approve or interrupt a group", C::ToggleAgentBar);
    add("Race mode…", overlay(Overlay::Race));
    add("A/B test an agent with and without tools…", overlay(Overlay::AbTest));
    add("Recipes…", overlay(Overlay::Recipes));
    for (id, name) in recipes {
        add(&format!("Recipe: {name}"), C::RecipeLoad(id));
    }
    plain
        .into_iter()
        .map(|(title, commands)| {
            let keys = if commands.len() == 1 { keys_for(&commands[0], s) } else { None };
            Entry { title, keys, commands }
        })
        .collect()
}

/// The palette entry that switches the sidebar's thread rows to the other density.
pub(super) fn sidebar_density_title(current: crate::model::ThreadDensity) -> &'static str {
    match current {
        crate::model::ThreadDensity::Comfortable => "Sidebar: Compact threads",
        crate::model::ThreadDensity::Compact => "Sidebar: Comfortable threads",
    }
}

/// A key cap in the palette's rows and footer.
fn key(c: Colors, text: impl Into<SharedString>) -> Div {
    div().px(SP_3).py(px(1.0)).rounded(px(4.0)).border_1().border_color(c.border_strong).text_size(T_XS).text_color(c.muted).child(text.into())
}

impl Root {
    pub(super) fn open_palette(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("Type a command…");
            state.set_value(query.clone(), window, cx);
            state
        });
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                this.palette_selected = 0;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.run_palette(this.palette_selected, window, cx),
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.palette_entries = palette_entries(self.state.read(cx), self.recipe_entries(cx));
        let plugin_entries = self.plugin_palette_entries();
        self.palette_entries.extend(plugin_entries.into_iter().map(|(title, command)| Entry { title, keys: None, commands: vec![command] }));
        self.palette_input = Some(input);
        self.palette_selected = 0;
        self.update_state(cx, |s| {
            s.palette_query = Some(query);
            s.cheat_sheet_open = false;
        });
    }

    pub(super) fn close_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_input = None;
        self.focused_view = None;
        self.update_state(cx, |s| s.palette_query = None);
    }

    fn palette_results(&self, cx: &App) -> Vec<usize> {
        let query = self.palette_input.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
        let mut scored: Vec<(f64, usize)> = self.palette_entries.iter().enumerate().filter_map(|(i, e)| score(&query, &e.title).map(|s| (s, i))).collect();
        scored.sort_by(|a, b| a.0.total_cmp(&b.0));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    fn run_palette(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.palette_results(cx).get(index).copied() else { return };
        let commands = self.palette_entries[entry].commands.clone();
        self.close_palette(cx);
        for command in commands {
            self.execute(command, window, cx);
        }
    }

    pub(super) fn render_palette(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.palette_input.clone()?;
        let c = *c;
        let results = self.palette_results(cx);
        let selected = self.palette_selected.min(results.len().saturating_sub(1));
        let mut list = div().id("palette-list").overflow_y_scroll().p(SP_3).flex().flex_col();
        if results.is_empty() {
            list = list.child(div().px_3().py_6().text_center().text_xs().text_color(c.subtle).child("No matching commands"));
        }
        for (i, entry) in results.iter().take(200).enumerate() {
            let e = &self.palette_entries[*entry];
            let waiting = e.title.starts_with("Approve: ") || e.title.starts_with("Go to: ");
            let is_winfer_new = matches!(
                e.commands.as_slice(),
                [Command::Overlay { overlay: Overlay::NewPane, provider: Some(p) }] if p == "winfer"
            );
            list = list.child(
                div().id(("palette-row", i)).flex().items_center().gap(SP_6).rounded(R_MD).px(SP_5).h(px(38.0)).flex_shrink_0().text_size(T_MD).cursor_pointer()
                    .text_color(c.fg)
                    .when(i == selected, |d| d.bg(c.active))
                    .child(div().size(ICON).flex_shrink_0().flex().items_center().justify_center()
                        .text_color(if waiting { c.warning } else { c.muted })
                        .child(if is_winfer_new {
                            crate::ui::code_pickers::mark(c, "winfer", 14.0, 1.0)
                        } else {
                            Icon::new(palette_icon(&e.title)).size(ICON).into_any_element()
                        }))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.palette_selected != i {
                            this.palette_selected = i;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.run_palette(i, window, cx)))
                    .child(div().flex_1().truncate().child(e.title.clone()))
                    .when(is_winfer_new, |d| d.child(crate::ui::code_pickers::recommended_badge(c, true)))
                    .when_some(e.keys.clone(), |d, k| d.child(key(c, k))),
            );
        }
        let total = results.len();
        Some(
            div()
                .id("palette-backdrop")
                .absolute().size_full().flex().justify_center().pt(px(110.0)).bg(hsla(0.0, 0.0, 0.0, 0.4)).occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_palette(cx)))
                .child(
                    div()
                        .id("palette")
                        .w(px(620.0)).max_h(px(540.0)).flex().flex_col().overflow_hidden().rounded(px(14.0)).border_1().border_color(c.border_strong).bg(c.float).shadow_2xl()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_action(cx.listener(move |this, _: &MoveDown, _, cx| {
                            this.palette_selected = (this.palette_selected + 1).min(total.saturating_sub(1));
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            this.palette_selected = this.palette_selected.saturating_sub(1);
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(div().flex().items_center().gap(SP_6).px(px(18.0)).h(px(54.0)).flex_shrink_0().border_b_1().border_color(c.edge)
                            .child(Icon::new(IconName::Search).size(ICON).text_color(c.subtle))
                            .child(div().flex_1().child(Input::new(&input).appearance(false).text_size(T_LG))))
                        .child(list.flex_1().min_h_0())
                        .child({
                            let hint = |k: &'static str, what: &'static str| div().flex().items_center().gap(SP_3).child(key(c, k)).child(what);
                            div().flex().items_center().gap(SP_7).px(px(16.0)).h(px(38.0)).flex_shrink_0().border_t_1().border_color(c.edge).text_size(T_XS).text_color(c.subtle)
                                .child(hint("↑↓", "choose")).child(hint("↵", "run")).child(hint("esc", "close")).child(div().flex_1()).child(format!("{total} commands"))
                        }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_cheat_sheet(&self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.state.read(cx);
        if !s.cheat_sheet_open {
            return None;
        }
        let c = *c;
        let mut columns = div().flex().gap_6();
        let recording_hint = self.recording.is_some();
        for group in ["Threads and panes", "Layout", "Workspaces", "App"] {
            let mut column = div().flex_1().flex().flex_col().gap_1().child(div().text_xs().text_color(c.subtle).mb_1().child(group));
            let mut seen: Vec<&str> = Vec::new();
            for b in BINDINGS.iter().filter(|b| b.group == group) {
                if seen.contains(&b.id.as_str()) {
                    continue;
                }
                seen.push(&b.id);
                let chord = chord_for(b, &s.shortcuts).unwrap_or_default();
                let (title, chord) = match b.digit {
                    Some(_) => (b.title.rsplit_once(' ').map_or(b.title.clone(), |(h, _)| format!("{h} 1–9")), chord.trim_end_matches(|ch: char| ch.is_ascii_digit()).to_string() + "#"),
                    None => (b.title.clone(), chord),
                };
                let (record_id, reset_id) = (b.id.clone(), b.id.clone());
                let recording = self.recording.as_ref() == Some(&b.id);
                let customized = s.shortcuts.contains_key(&b.id);
                column = column.child(
                    div().flex().items_center().gap_2().text_xs()
                        .child(div().flex_1().text_color(c.muted).truncate().child(title))
                        .when(customized, |d| {
                            d.child(
                                div().id(SharedString::from(format!("reset-{}", b.id))).text_color(c.subtle).cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = reset_id.clone();
                                        this.update_state(cx, |s| {
                                            s.shortcuts.remove(&id);
                                        });
                                    }))
                                    .child(Icon::new(IconName::RotateCcw).size(px(10.0))),
                            )
                        })
                        .child(
                            div().id(SharedString::from(format!("record-{}", b.id))).rounded_sm().px_1().cursor_pointer().hover(move |d| d.bg(c.hover))
                                .text_color(if recording { c.accent } else { c.subtle })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.recording = if this.recording.as_ref() == Some(&record_id) { None } else { Some(record_id.clone()) };
                                    cx.notify();
                                }))
                                .child(if recording { "Press keys…".to_string() } else { format_chord(&chord) }),
                        ),
                );
            }
            columns = columns.child(column);
        }
        Some(
            crate::ui::kit::modal_backdrop(c, "cheat-backdrop").p_4()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.cheat_sheet_open = false)))
                .child(
                    crate::ui::kit::modal_frame(c, "cheat").w(px(1058.0)).max_w_full().max_h(px(660.0))
                        .child(
                            crate::ui::kit::modal_head(c, Some(IconName::Keyboard), "Keyboard shortcuts")
                                .child(div().flex_shrink_0().text_size(T_SM).text_color(if recording_hint { c.accent } else { c.subtle }).child(if recording_hint { "Press the new shortcut (esc cancels)" } else { "Click one to change it" }))
                                .child(crate::ui::kit::kbd_key(c, "esc"))
                                .child(crate::ui::kit::modal_close(c, "cheat-x").on_click(cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.cheat_sheet_open = false)))),
                        )
                        .child(crate::ui::kit::modal_inset(c).child(div().id("cheat-body").flex_1().min_h_0().overflow_y_scroll().p_5().child(columns))),
                )
                .into_any_element(),
        )
    }

    pub(super) fn reset_question_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.question_picked.clear();
        if self.questions.is_empty() {
            self.question_input = None;
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type your own answer…"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().to_string();
                this.submit_question(text, window, cx);
            }
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.question_input = Some(input);
    }

    fn submit_question(&mut self, typed: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.questions.front() else { return };
        let q = &pending.questions[pending.answers.len()];
        let answer = if q.multi {
            let mut picked = self.question_picked.clone();
            picked.sort_unstable();
            let mut parts: Vec<String> = picked.iter().map(|i| q.options[*i].label.clone()).collect();
            if !typed.trim().is_empty() {
                parts.push(typed.trim().to_string());
            }
            parts.join(", ")
        } else {
            typed
        };
        self.answer_question(answer, window, cx);
    }

    pub(super) fn render_question(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = *c;
        let pending = self.questions.front()?;
        let waiting = self.questions.len() - 1;
        let total = pending.questions.len();
        let index = pending.answers.len();
        let q = pending.questions.get(index)?.clone();
        let s = self.state.read(cx);
        let asker = s.pane(&pending.pane_id).map_or_else(
            || match crate::voice::home_pane(&pending.pane_id) {
                Some(crate::voice::HomePane::Task(t)) => self.task(t).map_or_else(String::new, |t| format!("{} · {}", t.title(), t.workspace)),
                Some(crate::voice::HomePane::Conductor) => "Home".to_string(),
                None => String::new(),
            },
            |p| {
                let ws = s.workspaces.iter().find(|w| w.id == p.workspace_id).map_or(String::new(), |w| format!(" · {}", w.name));
                format!("{}{ws}", s.provider_name(&p.provider))
            },
        );
        let input = self.question_input.clone()?;
        let typed = input.read(cx).value().trim().to_string();
        let multi = q.multi;
        let mut body = div().id("question-body").flex().flex_col().gap_2().overflow_y_scroll().px_5().py_4().child(div().text_size(T_MD).text_color(c.fg).child(q.question.clone()));
        for (i, option) in q.options.iter().enumerate() {
            let picked = self.question_picked.contains(&i);
            let label = option.label.clone();
            body = body.child(
                div().id(("question-option", i)).flex().items_start().gap_2().rounded_md().border_1().px_3().py_2().text_size(T_MD).cursor_pointer()
                    .hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if multi {
                            match this.question_picked.iter().position(|x| *x == i) {
                                Some(at) => {
                                    this.question_picked.remove(at);
                                }
                                None => this.question_picked.push(i),
                            }
                            cx.notify();
                        } else {
                            this.answer_question(label.clone(), window, cx);
                        }
                    }))
                    .child(div().w_4().flex_shrink_0().text_color(c.subtle).child(if multi { if picked { "☑".to_string() } else { "☐".to_string() } } else { format!("{}.", i + 1) }))
                    .child(
                        div().flex_1().min_w_0().flex().flex_col().child(div().min_w_0().text_color(c.fg).child(option.label.clone()))
                            .when_some(option.description.clone(), |d, t| d.child(div().min_w_0().text_xs().text_color(c.subtle).child(t))),
                    ),
            );
        }
        body = body.child(Input::new(&input));
        let can_submit = if multi { !self.question_picked.is_empty() || !typed.is_empty() } else { !typed.is_empty() };
        let submit_label = if index + 1 < total { "Next" } else { "Answer" };
        Some(
            crate::ui::kit::modal_backdrop(c, "question-backdrop").p_4()
                .child(
                    crate::ui::kit::modal_frame(c, "question").w(px(518.0)).max_w_full().max_h(px(640.0))
                        .child(
                            crate::ui::kit::modal_head(c, Some(IconName::CircleQuestionMark), format!("{}{}", q.header.clone().unwrap_or_else(|| "Question".to_string()), if total > 1 { format!("  {}/{total}", index + 1) } else { String::new() }))
                                .child(div().flex_shrink_0().max_w(px(220.0)).truncate().pr_1().text_size(T_SM).text_color(c.subtle).child(format!("{asker} asks"))),
                        )
                        .child(crate::ui::kit::modal_inset(c).child(body))
                        .child(
                            crate::ui::kit::modal_foot()
                                .when(waiting > 0, |d| d.child(div().text_xs().text_color(c.subtle).child(format!("{waiting} more waiting"))))
                                .child(div().flex_1())
                                .child(
                                    crate::ui::kit::btn(c, "question-dismiss", crate::ui::kit::Look::Ghost, crate::ui::kit::Size::Sm, true)
                                        .on_click(cx.listener(|this, _, window, cx| this.dismiss_question(window, cx)))
                                        .child("Dismiss"),
                                )
                                .when(can_submit, |d| {
                                    d.child(
                                        crate::ui::kit::btn(c, "question-submit", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Sm, true)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let text = this.question_input.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
                                                this.submit_question(text, window, cx);
                                            }))
                                            .child(submit_label),
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// On Windows the browser panel draws them once more, over its page (`browser::overlay`). Windows
    /// shows these under it at times, at times not: without their `shadow` then, it doesn't change.
    pub(in crate::ui) fn render_toasts(&self, c: &Colors, shadow: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = &self.toasts.items;
        if items.is_empty() {
            return None;
        }
        let c = *c;
        let spread = self.toasts.spread();
        let mono = crate::fonts::mono(cx);
        let n = items.len();
        let shown = if spread { n.min(TOAST_SPREAD_MAX) } else { n.min(3) };
        let cards: Vec<AnyElement> = items[n - shown..].iter().map(|t| self.render_toast(t, spread, shadow, &mono, c, cx)).collect();
        let deck = toast_deck(cards, spread, c.app)
            .id("toast-deck")
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.toasts.hovered = *hovered;
                cx.notify();
            }));
        let hidden = n.saturating_sub(3);
        let pill = (hidden > 0 && (!spread || self.toasts.pinned)).then(|| {
            let label = if self.toasts.pinned { "Show less".to_string() } else { format!("+{hidden} more") };
            div()
                .id("toast-more")
                .flex_shrink_0()
                .px_2p5()
                .h(px(22.0))
                .flex()
                .items_center()
                .rounded_full()
                .bg(c.raised)
                .border_1()
                .border_color(c.border_strong)
                .text_size(px(11.5))
                .text_color(c.muted)
                .cursor_pointer()
                .occlude()
                .hover(|d| d.text_color(c.fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toasts.pinned = !this.toasts.pinned;
                    cx.notify();
                }))
                .child(label)
                .into_any_element()
        });
        #[cfg(windows)]
        let place = Some(super::super::browser::overlay::toasts_place(self.browser.clone()).into_any_element());
        #[cfg(not(windows))]
        let place = None;
        Some(toast_stack([deck.into_any_element()].into_iter().chain(place), pill).into_any_element())
    }

    fn render_toast(&self, t: &commands::Toast, spread: bool, shadow: bool, mono: &SharedString, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        use commands::{ToastChip, ToastKind};
        let color = toast_color(t.kind, c);
        let id = t.id;
        let icon = match t.kind {
            ToastKind::Progress => super::updates_ui::spinning_icon(IconName::LoaderCircle, 15.0, Some(color), ("toast-spin", id as usize)).into_any_element(),
            k => Icon::new(match k {
                ToastKind::Success => IconName::CircleCheck,
                ToastKind::Error => IconName::CircleX,
                ToastKind::Warning => IconName::TriangleAlert,
                ToastKind::Agent => IconName::Bot,
                _ => IconName::Info,
            })
            .size(px(15.0))
            .text_color(color)
            .into_any_element(),
        };
        let md = |key: &str, text: &SharedString| {
            TextView::markdown(SharedString::from(format!("toast-{id}-{key}")), text.clone())
                .style(super::super::code_view::md_style(c))
                .on_link_click(|href, _, _, cx| cx.open_url(href))
        };
        let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(md("t", &t.title)));
        if let Some(detail) = &t.detail {
            body = body.child(if t.kind == ToastKind::Error {
                let shown: String = if detail.chars().count() > 400 { detail.chars().take(400).chain("…".chars()).collect() } else { detail.to_string() };
                div()
                    .mt_0p5()
                    .px(px(7.0))
                    .py(px(5.0))
                    .rounded(R_SM)
                    .bg(Hsla { a: 0.07, ..c.danger })
                    .border_1()
                    .border_color(Hsla { a: 0.15, ..c.danger })
                    .font_family(mono.clone())
                    .text_size(px(11.5))
                    .text_color(c.muted)
                    .whitespace_normal()
                    .child(shown)
                    .into_any_element()
            } else {
                div().text_size(T_SM).text_color(c.muted).child(md("d", detail)).into_any_element()
            });
        }
        if !t.chips.is_empty() {
            body = body.child(div().mt_1().flex().flex_wrap().gap_1().children(t.chips.iter().map(|chip| match chip {
                ToastChip::Machine(name) => super::machines::named_pill(SharedString::from(format!("toast-machine-{name}")), name, c).into_any_element(),
                ToastChip::Workspace(name) => div()
                    .h(px(18.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(5.0))
                    .bg(c.hover)
                    .text_size(px(10.5))
                    .text_color(c.muted)
                    .child(Icon::new(IconName::FolderOpen).size(px(10.5)).text_color(c.subtle))
                    .child(name.clone())
                    .into_any_element(),
            })));
        }
        let mut buttons: Vec<AnyElement> = t
            .actions
            .iter()
            .enumerate()
            .map(|(i, (label, action))| {
                let action = action.clone();
                toast_button(("toast-action", (id as usize) * 16 + i).into(), label.clone(), i == 0, &c)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute(action.clone(), window, cx);
                        this.dismiss_toast(id, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        if t.kind == ToastKind::Error && let Some(detail) = t.detail.clone() {
            let copy = format!("{}: {detail}", t.title);
            buttons.push(
                toast_button(("toast-copy", id as usize).into(), "Copy error".into(), buttons.is_empty(), &c)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        this.toast_ok("Error copied", cx);
                    }))
                    .into_any_element(),
            );
        }
        if !buttons.is_empty() {
            body = body.child(div().mt_1p5().flex().flex_wrap().gap_1p5().children(buttons));
        }
        let close = spread.then(|| {
            div()
                .id(("toast-close", id as usize))
                .flex_shrink_0()
                .size(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .text_color(c.subtle)
                .cursor_pointer()
                .hover(|d| d.bg(c.active).text_color(c.fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.dismiss_toast(id, cx)))
                .child(Icon::new(IconName::X).size(px(12.0)))
                .into_any_element()
        });
        let left = match (t.left, t.life) {
            (Some(left), Some(life)) if !life.is_zero() => Some(left.as_secs_f32() / life.as_secs_f32()),
            _ => None,
        };
        let card = toast_card(icon, body, close, left.map(|f| (f, color)), &c);
        let card = if shadow { card } else { card.shadow(Vec::new()) };
        match t.open.clone() {
            Some(open) => toast_opens(card, id, &c)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.execute(open.clone(), window, cx);
                    this.dismiss_toast(id, cx);
                }))
                .into_any_element(),
            None => card.into_any_element(),
        }
    }
}

const TOAST_MAX_W: f32 = 370.0;
/// At most this many cards when the deck fans out; older ones wait below the fold.
const TOAST_SPREAD_MAX: usize = 8;

fn toast_color(kind: commands::ToastKind, c: Colors) -> Hsla {
    use commands::ToastKind::*;
    match kind {
        Success => c.success,
        Error => c.danger,
        Warning => c.warning,
        Agent => c.claude,
        Info | Progress => c.accent,
    }
}

/// Bottom-right column: the deck, then the "+N more" pill. Only the cards take clicks.
fn toast_stack(deck: impl IntoIterator<Item = AnyElement>, pill: Option<AnyElement>) -> Div {
    div()
        .absolute()
        .bottom(px(16.0))
        .right(px(16.0))
        .left(px(16.0))
        .flex()
        .flex_col()
        .items_end()
        .child(div().w_full().max_w(px(TOAST_MAX_W)).flex().flex_col().gap_1p5().items_end().children(deck).children(pill))
}

/// Newest card last. Collapsed: the newest on top and the next two peeking out above it,
/// narrower and fainter; spread: all of them in a column. What is behind doesn't get the mouse: the
/// browser's page would take it from the buttons.
fn toast_deck(cards: Vec<AnyElement>, spread: bool, dim: Hsla) -> Div {
    if spread {
        return div().w_full().flex().flex_col().gap_1p5().occlude().children(cards);
    }
    let n = cards.len();
    let mut deck = div().relative().w_full().occlude();
    for (i, card) in cards.into_iter().enumerate() {
        let depth = n - 1 - i;
        deck = if depth == 0 {
            deck.child(card)
        } else {
            let inset = px(8.0 * depth as f32);
            deck.child(
                div()
                    .absolute()
                    .top(px(-10.0 * depth as f32))
                    .left(inset)
                    .right(inset)
                    .h_full()
                    .overflow_hidden()
                    .rounded(R_LG)
                    .child(card)
                    .child(div().absolute().inset_0().rounded(R_LG).bg(Hsla { a: if depth == 1 { 0.45 } else { 0.7 }, ..dim })),
            )
        };
    }
    deck
}

fn toast_button(id: ElementId, label: SharedString, primary: bool, c: &Colors) -> Stateful<Div> {
    use crate::ui::kit::{Look, Size, btn};
    btn(*c, id, if primary { Look::Primary } else { Look::Line }, Size::Sm, true)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(label)
}

/// A card a click on which opens what it is about (its buttons and × keep their own clicks).
fn toast_opens(card: Div, id: u64, c: &Colors) -> Stateful<Div> {
    let hover = c.accent;
    card.id(("toast-open", id as usize)).cursor_pointer().hover(move |d| d.border_color(hover))
}

/// A card: kind icon, body (title, detail, chips, buttons), × when spread, and a countdown line
/// (`left`: the fraction of its time left, in the kind's colour).
fn toast_card(icon: AnyElement, body: Div, close: Option<AnyElement>, left: Option<(f32, Hsla)>, c: &Colors) -> Div {
    let shadow = BoxShadow {
        color: hsla(0.0, 0.0, 0.0, if c.light { 0.10 } else { 0.40 }),
        offset: point(px(0.0), px(8.0)),
        blur_radius: px(24.0),
        spread_radius: px(0.0),
        inset: false,
    };
    div()
        .relative()
        .w_full()
        .flex()
        .items_start()
        .gap(px(10.0))
        .rounded(R_LG)
        .bg(c.raised)
        .border_1()
        .border_color(c.border_strong)
        .shadow(vec![shadow])
        .px(px(12.0))
        .py(px(11.0))
        .child(div().pt(px(1.0)).flex_shrink_0().child(icon))
        .child(body)
        .children(close)
        .when_some(left, |d, (frac, color)| {
            d.child(
                div()
                    .absolute()
                    .left(px(12.0))
                    .right(px(12.0))
                    .bottom_0()
                    .h(px(2.0))
                    .child(div().h_full().w(relative(frac.clamp(0.0, 1.0))).rounded(px(1.0)).bg(Hsla { a: 0.5, ..color })),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{TOAST_MAX_W, score, toast_button, toast_card, toast_deck, toast_opens, toast_stack};

    #[test]
    fn scoring_prefers_word_starts() {
        assert!(score("xyz", "Split right").is_none());
        assert_eq!(score("", "anything"), Some(0.0));
        let start = score("sr", "Split right").unwrap();
        let middle = score("pi", "Split right").unwrap();
        assert!(start < middle);
    }

    #[gpui_kit::test]
    fn what_is_behind_a_toast_does_not_get_its_clicks(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{Context, InteractiveElement, IntoElement, Modifiers, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, point, px};
        use std::cell::RefCell;
        use std::rc::Rc;

        struct Deck {
            spread: bool,
            clicked: Rc<RefCell<Vec<&'static str>>>,
        }

        impl Render for Deck {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let c = crate::theme::colors("dark");
                let (page, action) = (self.clicked.clone(), self.clicked.clone());
                // The button fills its card's width, so the clicks below needn't know where it is.
                let button = toast_button("action".into(), "Undo".into(), true, &c).w_full().h(px(100.0)).on_click(move |_, _, _| action.borrow_mut().push("action"));
                let older = toast_card(div().size(px(15.0)).into_any_element(), div().flex_1().h(px(100.0)), None, None, &c).into_any_element();
                let last = toast_card(div().size(px(15.0)).into_any_element(), div().flex_1().child(div().h(px(60.0))).child(button), None, None, &c).into_any_element();
                div()
                    .relative()
                    .size_full()
                    .child(div().id("page").absolute().inset_0().on_click(move |_, _, _| page.borrow_mut().push("page")))
                    .child(toast_stack([toast_deck(vec![older, last], self.spread, c.app).into_any_element()], None))
            }
        }

        cx.update(gpui_kit::init);
        for spread in [false, true] {
            let clicked = Rc::new(RefCell::new(Vec::new()));
            let (_, vcx) = cx.add_window_view({
                let clicked = clicked.clone();
                move |_, _| Deck { spread, clicked }
            });
            vcx.run_until_parked();
            let size = vcx.update(|window, cx| {
                let _ = window.draw(cx);
                window.viewport_size()
            });
            let x = size.width - px(16.0 + TOAST_MAX_W / 2.0);
            // Up from the bottom: the button, the card's empty space, and well above the deck.
            for (up, what) in [(60.0, Some("action")), (150.0, None), (size.height.as_f32() - 10.0, Some("page"))] {
                clicked.borrow_mut().clear();
                vcx.simulate_click(point(x, size.height - px(up)), Modifiers::default());
                vcx.run_until_parked();
                assert_eq!(*clicked.borrow(), Vec::from_iter(what), "spread {spread}, {up} px from the bottom");
            }
        }
    }

    #[gpui_kit::test]
    fn a_click_on_a_toast_opens_it_but_not_from_its_button(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::text::TextView;
        use gpui_kit::{Context, IntoElement, Modifiers, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, point, px};
        use std::cell::RefCell;
        use std::rc::Rc;

        struct Harness {
            clicked: Rc<RefCell<Vec<&'static str>>>,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let c = crate::theme::colors("dark");
                let (open, action) = (self.clicked.clone(), self.clicked.clone());
                let button = toast_button("action".into(), "Undo".into(), true, &c).w_full().h(px(50.0)).on_click(move |_, _, _| action.borrow_mut().push("action"));
                // The title is markdown, as in a real toast: its text must not eat the click.
                let body = div().flex_1().child(div().h(px(50.0)).child(TextView::markdown("title", "A thread finished on the other machine"))).child(button);
                let card = toast_card(div().size(px(15.0)).into_any_element(), body, None, None, &c);
                let card = toast_opens(card, 1, &c).on_click(move |_, _, _| open.borrow_mut().push("open")).into_any_element();
                div().relative().size_full().child(toast_stack([toast_deck(vec![card], false, c.app).into_any_element()], None))
            }
        }

        cx.update(gpui_kit::init);
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let (_, vcx) = cx.add_window_view({
            let clicked = clicked.clone();
            move |_, _| Harness { clicked }
        });
        vcx.run_until_parked();
        let size = vcx.update(|window, cx| {
            let _ = window.draw(cx);
            window.viewport_size()
        });
        let x = size.width - px(16.0 + TOAST_MAX_W / 2.0);
        // Up from the bottom (16 px margin, 12 px padding): the button, then the title above it.
        for (up, what) in [(50.0, "action"), (115.0, "open")] {
            clicked.borrow_mut().clear();
            vcx.simulate_click(point(x, size.height - px(up)), Modifiers::default());
            vcx.run_until_parked();
            assert_eq!(*clicked.borrow(), vec![what], "{up} px from the bottom");
        }
    }

    #[gpui_kit::test]
    fn toasts_wrap_text_and_keep_action_inside_bounds(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{Bounds, Context, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, point, px};
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Default)]
        struct Measured {
            card: Option<Bounds<Pixels>>,
            button: Option<Bounds<Pixels>>,
            bg_clicked: bool,
        }

        struct ToastHarness {
            width: f32,
            text: SharedString,
            action: Option<SharedString>,
            measured: Rc<RefCell<Measured>>,
        }

        impl Render for ToastHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let c = crate::theme::colors("dark");
                let m_card = self.measured.clone();
                let m_btn = self.measured.clone();
                let m_bg = self.measured.clone();
                let button = self.action.clone().map(|label| {
                    toast_button(("toast-action", 0usize).into(), label, true, &c)
                        .relative()
                        .child(canvas(move |b, _, _| { m_btn.borrow_mut().button = Some(b); }, |_, _, _, _| {}).absolute().inset_0())
                        .into_any_element()
                });
                let body = div().flex_1().min_w_0().flex().flex_col().child(div().whitespace_normal().child(self.text.clone())).children(button.map(|b| div().mt_1p5().flex().child(b)));
                let icon = div().size(px(15.0)).into_any_element();
                let card = toast_card(icon, body, None, Some((0.5, c.accent)), &c)
                    .relative()
                    .child(canvas(move |b, _, _| { m_card.borrow_mut().card = Some(b); }, |_, _, _, _| {}).absolute().inset_0())
                    .into_any_element();
                div()
                    .relative()
                    .w(px(self.width))
                    .h(px(300.0))
                    .child(
                        div()
                            .id("bg-target")
                            .absolute()
                            .bottom(px(16.0))
                            .left(px(16.0))
                            .size(px(40.0))
                            .on_click(move |_, _, _| {
                                m_bg.borrow_mut().bg_clicked = true;
                            }),
                    )
                    .child(toast_stack([card], None))
            }
        }

        cx.update(gpui_kit::init);

        let measure = |cx: &mut gpui_kit::TestAppContext, width: f32, text: &'static str, action: Option<&'static str>| {
            let measured = Rc::new(RefCell::new(Measured::default()));
            let m = measured.clone();
            let (_, vcx) = cx.add_window_view(move |_, _| ToastHarness {
                width,
                text: text.into(),
                action: action.map(Into::into),
                measured: m,
            });
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            // Click bottom-left background target to verify the toast stack doesn't eat clicks outside cards.
            vcx.simulate_mouse_down(point(px(30.0), px(270.0)), MouseButton::Left, Modifiers::default());
            vcx.simulate_mouse_up(point(px(30.0), px(270.0)), MouseButton::Left, Modifiers::default());
            vcx.run_until_parked();
            let m = measured.borrow();
            (m.card.expect("card measured"), m.button, m.bg_clicked)
        };

        // 1. Long toast + action button (reproduces the Settings -> Voice toast overflow).
        let (card, btn, bg_clicked) = measure(
            cx,
            900.0,
            "Add an OpenAI API key in Settings → Voice to use live voice.",
            Some("Open settings"),
        );
        let btn = btn.expect("button measured");
        assert!(card.size.width <= px(TOAST_MAX_W + 0.5), "card width {} exceeded max {}", f32::from(card.size.width), TOAST_MAX_W);
        assert!(card.right() <= px(900.0 - 15.5), "card right {} overflowed viewport", f32::from(card.right()));
        assert!(btn.right() <= card.right() - px(10.0), "button right {} overflowed card right {}", f32::from(btn.right()), f32::from(card.right()));
        assert!(btn.left() >= card.left() + px(10.0), "button left {} outside card left {}", f32::from(btn.left()), f32::from(card.left()));
        assert!(btn.size.width > px(50.0) && btn.size.height < px(28.0), "action button should stay single-line and unshrunk: {}x{}", f32::from(btn.size.width), f32::from(btn.size.height));
        assert!(card.size.height > btn.size.height + px(8.0), "expected wrapped multiline card, got card_h={} btn_h={}", f32::from(card.size.height), f32::from(btn.size.height));
        assert!(bg_clicked, "toast stack must not block clicks outside toast cards");

        // 2. Deck cards share one width so the ones behind line up, however short the text.
        let (short_card, _, _) = measure(cx, 900.0, "Copied to the clipboard", None);
        assert!((short_card.size.width - px(TOAST_MAX_W)).abs() < px(2.5), "short toast width unexpected: {}", f32::from(short_card.size.width));
        assert!(short_card.right() <= px(900.0 - 15.5));

        // 3. Short toast with action keeps the action inside.
        let (short_action_card, short_action_btn, _) = measure(cx, 900.0, "Race finished", Some("Results"));
        let short_action_btn = short_action_btn.expect("button measured");
        assert!(short_action_btn.right() <= short_action_card.right() - px(10.0));

        // 4. Long toast without action wraps within max width.
        let (long_plain_card, _, _) = measure(
            cx,
            900.0,
            "Live voice on a ChatGPT plan needs WebRTC, which the native build doesn't have yet. Add an OpenAI API key in Settings → Voice to use live voice.",
            None,
        );
        assert!(long_plain_card.size.width <= px(TOAST_MAX_W + 0.5));
        assert!(long_plain_card.right() <= px(900.0 - 15.5));
        assert!(long_plain_card.size.height > short_card.size.height + px(8.0));

        // 5. Very long unbreakable string + action still keeps button inside card.
        let (unbreakable_card, unbreakable_btn, _) = measure(
            cx,
            900.0,
            "https://example.com/very/long/unbreakable/path/without/any/spaces/at/all/for/testing/overflow/behavior",
            Some("Open settings"),
        );
        let unbreakable_btn = unbreakable_btn.expect("button measured");
        assert!(unbreakable_card.size.width <= px(TOAST_MAX_W + 0.5));
        assert!(unbreakable_btn.right() <= unbreakable_card.right() - px(10.0), "button right {} overflowed card right {}", f32::from(unbreakable_btn.right()), f32::from(unbreakable_card.right()));

        // 6. Narrow window smaller than TOAST_MAX_W keeps toast within viewport margins.
        let (narrow_card, narrow_btn, _) = measure(
            cx,
            320.0,
            "Add an OpenAI API key in Settings → Voice to use live voice.",
            Some("Open settings"),
        );
        let narrow_btn = narrow_btn.expect("button measured");
        assert!(narrow_card.left() >= px(15.5), "narrow card left {} overflowed left margin", f32::from(narrow_card.left()));
        assert!(narrow_card.right() <= px(320.0 - 15.5), "narrow card right {} overflowed right margin", f32::from(narrow_card.right()));
        assert!(narrow_btn.right() <= narrow_card.right() - px(10.0), "narrow button right {} overflowed card right {}", f32::from(narrow_btn.right()), f32::from(narrow_card.right()));
    }
}
