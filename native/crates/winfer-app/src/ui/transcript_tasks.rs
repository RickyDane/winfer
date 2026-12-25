//! A transcript's to-dos, each handed to an agent with "Start thread": your default agent, or
//! WinferCode with the model picked in the dropdown beside the button.

use crate::ui::code_pickers::{ModelPanel, ModelPanelActions, PickerState, effort_label, model_panel};
use super::*;
use crate::theme::H_BTN_SM;
use winfer_core::code::names::model_name;

/// A to-do: its transcript and its text.
type Task = (String, String);

/// What a thread for a to-do runs on. Without a model it's WinferCode's own default.
#[derive(Clone, Default, PartialEq)]
struct Pick {
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Default)]
pub(in crate::ui) struct TaskModels {
    /// The to-do whose dropdown is open.
    open: Option<Task>,
    /// Picked for a to-do, until winfer quits.
    picks: HashMap<Task, Pick>,
    search: Option<Entity<InputState>>,
    picker: PickerState,
}

impl TaskModels {
    /// Changes the pick of the to-do whose dropdown is open, and closes it.
    fn choose(&mut self, change: impl FnOnce(&mut Pick)) {
        let Some(task) = self.open.take() else { return };
        change(self.picks.entry(task).or_default());
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(super) fn close(&mut self) {
        self.open = None;
    }
}

/// The effort that stays when another model is picked: only one it offers too.
fn kept(effort: Option<String>, offered: Option<&[String]>) -> Option<String> {
    effort.filter(|e| offered.is_none_or(|o| o.contains(e)))
}

impl Root {
    pub(super) fn close_task_models(&mut self, cx: &mut Context<Self>) {
        self.transcripts.tasks.close();
        cx.notify();
    }

    fn toggle_task_models(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.transcripts.tasks;
        if ui.open.as_ref() == Some(&task) {
            return self.close_task_models(cx);
        }
        ui.open = Some(task);
        ui.picker = PickerState::default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search models…"));
        cx.subscribe(&input, |this: &mut Self, input, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                let typed = !input.read(cx).value().trim().is_empty();
                this.transcripts.tasks.picker.selected = typed.then_some(0);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let picker = &this.transcripts.tasks.picker;
                if let Some(spec) = picker.rows.get(picker.selected.unwrap_or(0)).cloned() {
                    this.pick_task_model(&spec, cx);
                }
            }
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.transcripts.tasks.search = Some(input);
        self.ensure_welcome_models("winfer", cx);
        cx.notify();
    }

    fn pick_task_model(&mut self, spec: &str, cx: &mut Context<Self>) {
        let offered = self.welcome.harness_models.as_deref().and_then(|l| l.iter().find(|m| m.spec == spec)).and_then(|m| m.efforts.clone());
        self.transcripts.tasks.choose(|p| *p = Pick { model: Some(spec.to_string()), effort: kept(p.effort.take(), offered.as_deref()) });
        cx.notify();
    }

    fn step_task_models(&mut self, down: bool, cx: &mut Context<Self>) {
        let picker = &mut self.transcripts.tasks.picker;
        let last = picker.rows.len().saturating_sub(1);
        picker.selected = Some(match picker.selected {
            None => 0,
            Some(at) if down => (at + 1).min(last),
            Some(at) => at.saturating_sub(1),
        });
        cx.notify();
    }

    pub(super) fn transcript_tasks(&mut self, id: &str, actions: Vec<String>, c: Colors, cx: &mut Context<Self>) -> Div {
        let rows: Vec<Div> = actions.into_iter().enumerate().map(|(i, action)| self.transcript_task(i, (id.to_string(), action), c, cx)).collect();
        div().flex().flex_col().children(rows)
    }

    fn transcript_task(&mut self, i: usize, task: Task, c: Colors, cx: &mut Context<Self>) -> Div {
        let pick = self.transcripts.tasks.picks.get(&task).cloned();
        let open = self.transcripts.tasks.open.as_ref() == Some(&task);
        let (label, hint) = match &pick {
            None => ("Start thread".to_string(), "Starts your default agent on it in the current project, with the transcript as context".to_string()),
            Some(p) => {
                let name = p.model.as_deref().map_or("WinferCode".into(), |m| model_name(m, None));
                let effort = p.effort.as_deref().map(|e| format!(", effort {}", effort_label(e))).unwrap_or_default();
                (format!("Start with {name}"), format!("Starts WinferCode ({name}{effort}) on it in the current project, with the transcript as context"))
            }
        };
        let (start, toggle, text) = (task.clone(), task.clone(), task.1.clone());
        let square = px(0.0);
        let split = div().relative().flex_shrink_0().flex().items_center()
            .child(
                kit::labeled(c, SharedString::from(format!("transcript-do-{i}")), Some(IconName::Play), label, Look::Line, Size::Sm, true).rounded_tr(square).rounded_br(square)
                    .tooltip(tip(hint))
                    .on_click(cx.listener(move |this, _, window, cx| this.start_follow_up(&start, window, cx))),
            )
            .child(
                kit::btn(c, SharedString::from(format!("transcript-do-model-{i}")), Look::Line, Size::Sm, true).rounded_tl(square).rounded_bl(square).border_l_0().px(SP_2)
                    .child(Icon::new(IconName::ChevronDown).size(ICON_XS))
                    .when(!open, |d| d.tooltip(tip("Choose the model")))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_task_models(toggle.clone(), window, cx))),
            )
            .when(open, |d| {
                let panel = self.task_models_panel(pick.unwrap_or_default(), c, cx);
                d.child(div().absolute().top_full().right_0().child(panel))
            });
        div().flex().items_center().gap(SP_5).py(SP_3).border_t_1().border_color(c.border)
            .child(div().flex_1().min_w_0().text_size(T_MD).child(text))
            .child(split)
    }

    fn task_models_panel(&mut self, pick: Pick, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picked = pick != Pick::default();
        let standard = self.welcome.harness_defaults.clone().unwrap_or_default();
        let current = pick.model.or(standard.0).unwrap_or_default();
        let effort = pick.effort.or(standard.1).filter(|e| !e.is_empty()).unwrap_or_else(|| "default".into());
        let catalog = self.welcome.harness_models.clone();
        let loading = catalog.is_none();
        let catalog = catalog.unwrap_or_default();
        let favorites = self.welcome_favorites(cx);
        let ui = &self.transcripts.tasks;
        let panel = ModelPanel {
            models: &catalog,
            current: &current,
            favorites: &favorites,
            query: ui.search.as_ref().map(|s| s.read(cx).value().trim().to_lowercase()).unwrap_or_default(),
            tab: ui.picker.tab.clone(),
            show_all: ui.picker.show_all,
            selected: ui.picker.selected,
            effort,
            model_label: String::new(),
            search: ui.search.clone(),
            shortcuts: false,
            ultra: None,
        };
        let actions = ModelPanelActions::<Root> {
            pick: |this, spec, _, cx| this.pick_task_model(spec, cx),
            favorite: |this, spec, cx| this.toggle_welcome_favorite(spec, cx),
            tab: |this, tab, cx| {
                this.transcripts.tasks.picker = PickerState { tab: Some(tab), ..Default::default() };
                cx.notify();
            },
            more: |this, cx| {
                let picker = &mut this.transcripts.tasks.picker;
                picker.show_all = !picker.show_all;
                cx.notify();
            },
            effort: |this, level, cx| {
                this.transcripts.tasks.choose(|p| p.effort = (level != "default").then_some(level));
                cx.notify();
            },
            step: |this, down, cx| this.step_task_models(down, cx),
        };
        let (panel, rows) = model_panel(c, panel, actions, cx);
        self.transcripts.tasks.picker.rows = rows;
        let reset = picked.then(|| {
            div().id("transcript-do-default").flex().items_center().px(SP_5).py(SP_4).border_t_1().border_color(c.border).text_size(T_SM).text_color(c.muted).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(task) = this.transcripts.tasks.open.take() {
                        this.transcripts.tasks.picks.remove(&task);
                    }
                    cx.notify();
                }))
                .child("Use the default agent")
        });
        let panel = div().id("transcript-do-models").occlude().rounded(R_LG).border_1().border_color(c.edge).bg(c.raised).shadow_lg().overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_task_models(cx)))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                cx.stop_propagation();
                this.focus.focus(window, cx);
                this.close_task_models(cx);
            }))
            .child(panel)
            .when(loading, |d| d.child(div().px(SP_5).py(SP_4).border_t_1().border_color(c.border).text_size(T_SM).text_color(c.subtle).child("Loading models…")))
            .children(reset);
        // Below the button, or above it where the window ends, never over it.
        let button = Bounds { origin: point(px(0.0), -H_BTN_SM), size: gpui::size(px(0.0), H_BTN_SM) };
        deferred(
            anchored().position_mode(gpui::AnchoredPositionMode::Local).attach(button, gpui::Anchor::BottomRight).anchor(gpui::Anchor::TopRight)
                .offset(point(px(0.0), SP_2)).snap_to_window_with_margin(px(8.0)).child(panel),
        ).with_priority(10)
    }

    /// A thread for a to-do.
    fn start_follow_up(&mut self, task: &Task, window: &mut Window, cx: &mut Context<Self>) {
        let (id, action) = task;
        let Some(name) = self.transcripts.store().get(id).map(Transcript::name) else { return };
        let Some(file) = self.export_transcript(id, cx) else { return };
        let prompt = Some(follow_up_prompt(action, &name, &file));
        match self.transcripts.tasks.picks.get(task).cloned() {
            None => self.execute(Command::Spawn { provider: None, count: 1, prompt, worktree: None, model: None }, window, cx),
            Some(Pick { model, effort }) => {
                self.open_session("winfer", crate::model::AddPane { prompt, model, effort, ..Default::default() }, None, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TaskModels, kept};

    #[test]
    fn a_pick_is_for_the_to_do_whose_dropdown_was_open() {
        let task = |a: &str| ("t1".to_string(), a.to_string());
        let mut ui = TaskModels { open: Some(task("a")), ..Default::default() };
        ui.choose(|p| p.model = Some("claude/opus".into()));
        assert!(ui.open.is_none());
        // Nothing open: a late click changes nothing.
        ui.choose(|p| p.model = Some("codex/x".into()));
        assert_eq!(ui.picks.len(), 1);
        assert_eq!(ui.picks[&task("a")].model.as_deref(), Some("claude/opus"));
    }

    #[test]
    fn an_effort_stays_only_with_a_model_that_offers_it() {
        let offered = ["low".to_string(), "high".to_string()];
        assert_eq!(kept(Some("high".into()), Some(&offered)).as_deref(), Some("high"));
        assert_eq!(kept(Some("max".into()), Some(&offered)), None);
        assert_eq!(kept(Some("max".into()), None).as_deref(), Some("max"));
    }
}
