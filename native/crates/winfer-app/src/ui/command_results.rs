//! Commands run for live voice and Home's orchestrators, with what really happened: what changed
//! ("Pane 2 switched to Haiku 5.5 (claude/haiku)."), that it already was so, or why nothing did
//! ("There's no pane 4: the workspace has 3 panes."). Also the pane actions that speak to both
//! kinds of pane, terminals and WinferCode chats (send, interrupt, approve, switch model), which
//! the keyboard and buttons share through `execute`.

use super::*;
use crate::code::names::{self, ModelPick};
use crate::code::protocol::{Cmd, Decision};
use crate::model::Overlay;
use crate::model::layout::Preset;

/// A command's outcome: now, or once its work in flight (opening a page, an editor) ends.
pub(in crate::ui) enum Checked {
    Done(Result<String, String>),
    Later(Task<Result<String, String>>),
}

impl From<Result<String, String>> for Checked {
    fn from(r: Result<String, String>) -> Self {
        Checked::Done(r)
    }
}

/// The model a pane will run: its spec or id (`None`: the CLI's default) and how to say it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) struct ModelChoice {
    pub spec: Option<String>,
    pub name: String,
    /// Found in a known model list (else passed on as said).
    pub checked: bool,
}

fn preset_label(p: Preset) -> &'static str {
    match p {
        Preset::Auto => "auto",
        Preset::MainStack => "main and stack",
        Preset::Grid => "a grid",
        Preset::Columns => "columns",
        Preset::Rows => "rows",
    }
}

fn overlay_label(o: Overlay) -> &'static str {
    match o {
        Overlay::Progress => "The sessions overview",
        Overlay::History => "The history of finished work",
        Overlay::Review => "The review inbox",
        Overlay::Broadcast => "The broadcast box",
        Overlay::Recipes => "The recipes",
        Overlay::Race => "Race mode",
        Overlay::AbTest => "The A/B test",
        Overlay::Model => "The model picker",
        Overlay::Branch => "The branch picker",
        Overlay::NewPane => "The new pane menu",
        Overlay::None => "Nothing",
    }
}

fn side_panel_label(p: SidePanel) -> &'static str {
    match p {
        SidePanel::Browser => "browser",
        SidePanel::Device => "Android device",
        SidePanel::Terminal => "terminal",
        SidePanel::Viewer => "file viewer",
    }
}

fn direction_label(d: Direction) -> &'static str {
    match d {
        Direction::Left => "left of",
        Direction::Right => "right of",
        Direction::Up => "above",
        Direction::Down => "below",
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// "pane 3 (Codex)" → "Pane 3 (Codex)".
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// Several panes' outcomes as one: the ones that worked, then the ones that didn't.
pub(in crate::ui) fn summarize(results: Vec<Result<String, String>>) -> Result<String, String> {
    let (ok, err): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    let ok: Vec<String> = ok.into_iter().map(|r| r.unwrap_or_default()).collect();
    let err: Vec<String> = err.into_iter().map(|r| r.err().unwrap_or_default()).collect();
    match (ok.is_empty(), err.is_empty()) {
        (true, true) => Err("Nothing to do.".into()),
        (true, false) => Err(err.join("\n")),
        (false, true) => Ok(ok.join("\n")),
        (false, false) => Ok(format!("{}\nNot done:\n{}", ok.join("\n"), err.join("\n"))),
    }
}

/// The WinferCode model meant by `wanted`, among the ones it offers.
pub(in crate::ui) fn pick_code_model(models: &[crate::code::protocol::ModelInfo], wanted: &str) -> Result<ModelChoice, String> {
    let options: Vec<(&str, &str)> = models.iter().map(|m| (m.spec.as_str(), m.label.as_str())).collect();
    match names::find_model(&options, wanted) {
        ModelPick::Found(i) => {
            let m = &models[i];
            let name = if m.label.is_empty() { names::model_name(&m.spec, None) } else { m.label.clone() };
            Ok(ModelChoice { spec: Some(m.spec.clone()), name, checked: true })
        }
        ModelPick::Ambiguous(list) => Err(format!("“{wanted}” could be several models: {}. Which one?", names::model_choices(&options, Some(&list), 8))),
        ModelPick::Unknown => Err(format!("Unknown model “{wanted}”. WinferCode offers: {}.", names::model_choices(&options, None, 14))),
    }
}

/// The model of CLI agent `id` (`name`) meant by `wanted`, among `options` (id, label) it's
/// known to take. Without a list, or (not `strict`) when the list lacks it, `wanted` as said.
pub(in crate::ui) fn pick_cli_model(id: &str, name: &str, options: &[(&str, &str)], wanted: &str, strict: bool) -> Result<ModelChoice, String> {
    let wanted = wanted.trim();
    if matches!(wanted.to_lowercase().as_str(), "default" | "cli default" | "the default") {
        return Ok(ModelChoice { spec: None, name: format!("{name}'s default model"), checked: true });
    }
    let as_said = || Ok(ModelChoice { spec: Some(wanted.to_string()), name: wanted.to_string(), checked: false });
    if options.is_empty() {
        return as_said();
    }
    // "claude haiku" for Claude Code's "haiku": the agent's own name isn't part of its models'.
    let own: Vec<String> = [id, name].iter().flat_map(|n| n.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>()).collect();
    let pick = match names::find_model(options, wanted) {
        ModelPick::Unknown => {
            let rest: Vec<&str> = wanted.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !own.contains(&w.to_lowercase())).collect();
            if rest.is_empty() { ModelPick::Unknown } else { names::find_model(options, &rest.join(" ")) }
        }
        other => other,
    };
    match pick {
        ModelPick::Found(i) => {
            let (mid, label) = options[i];
            Ok(ModelChoice { spec: Some(mid.to_string()), name: if label.is_empty() || label == mid { names::display_model_name(mid) } else { label.to_string() }, checked: true })
        }
        ModelPick::Ambiguous(list) if strict => Err(format!("“{wanted}” could be several of {name}'s models: {}. Which one?", names::model_choices(options, Some(&list), 8))),
        ModelPick::Unknown if strict => Err(format!("Unknown model “{wanted}” for {name}. It knows: {}.", names::model_choices(options, None, 14))),
        _ => as_said(),
    }
}

/// How a CLI pane gets onto another model.
#[derive(Debug, PartialEq)]
pub(in crate::ui) enum CliSwitch {
    /// Typed into the running session (`/model haiku`).
    Type(String),
    /// Its process restarts on the model, resuming the session.
    Restart,
    /// Not running: it starts on the model when it opens.
    Later,
}

pub(in crate::ui) fn cli_switch(model_command: Option<&str>, spec: Option<&str>, running: bool) -> CliSwitch {
    match (model_command, spec, running) {
        (Some(c), Some(m), true) => CliSwitch::Type(c.replace("{model}", m)),
        (_, _, true) => CliSwitch::Restart,
        _ => CliSwitch::Later,
    }
}

impl Root {
    /// A pane as the user refers to it: "pane 2 (Claude Code)", with its workspace when that isn't
    /// the one on screen and "archived" when it is. Numbers follow `list_panes`: the layout's
    /// panes, then the archived ones.
    pub(in crate::ui) fn pane_label(&self, id: &str, cx: &App) -> String {
        let s = self.state.read(cx);
        let Some(ws) = s.workspaces.iter().find(|w| w.panes.iter().any(|p| p.id == id)) else { return format!("pane {id}") };
        let pane = ws.panes.iter().find(|p| p.id == id).unwrap();
        let mut order: Vec<String> = ws.layout.as_ref().map(leaves).unwrap_or_default();
        let archived: Vec<String> = ws.panes.iter().filter(|p| p.archived && !order.contains(&p.id)).map(|p| p.id.clone()).collect();
        order.extend(archived);
        let n = order.iter().position(|x| x == id).map_or_else(|| "?".to_string(), |i| (i + 1).to_string());
        let mut label = format!("pane {n} ({})", s.provider_name(&pane.provider));
        if pane.archived {
            label.push_str(", archived");
        }
        if ws.id != s.active_workspace_id {
            label.push_str(&format!(", in workspace “{}”", ws.name));
        }
        label
    }

    /// Why a target named no pane.
    fn pane_missing(&self, target: &PaneRef, cx: &App) -> String {
        let s = self.state.read(cx);
        let shown = s.active().and_then(|w| w.layout.as_ref()).map(leaves).unwrap_or_default().len();
        match target {
            PaneRef::Focused => "No pane is focused: say which pane (its number).".to_string(),
            PaneRef::Index(n) if shown == 0 => format!("There's no pane {n}: the workspace has no panes."),
            PaneRef::Index(n) => format!("There's no pane {n}: the workspace has {} (1–{shown}).", plural(shown, "pane")),
            PaneRef::Id(id) => format!("No pane with id “{id}”."),
        }
    }

    fn target_pane(&self, target: &PaneRef, cx: &App) -> Result<Pane, String> {
        self.resolve_pane(target, cx).and_then(|id| self.state.read(cx).pane(&id).cloned()).ok_or_else(|| self.pane_missing(target, cx))
    }

    /// Whether WinferCode panes show the chat (Settings → WinferCode), for panes not started yet.
    fn code_on(&self, cx: &App) -> bool {
        self.state.read(cx).rest.get("codeWeb").and_then(|g| g["web"].as_bool()).unwrap_or(true) || (cfg!(debug_assertions) && std::env::var_os("WINFER_NATIVE_CODE_WEB").is_some())
    }

    /// A WinferCode chat pane (as opposed to a terminal running a CLI).
    pub(in crate::ui) fn is_code_pane(&self, pane: &Pane, cx: &App) -> bool {
        self.code_models.contains_key(&pane.id) || (pane.provider == "winfer" && self.code_choice.get(&pane.id).copied().unwrap_or_else(|| self.code_on(cx)))
    }

    /// The terminal session of a pane whose process runs.
    fn running_session(id: &str) -> Option<std::sync::Arc<terminal::Session>> {
        SESSIONS.get(id).filter(|s| s.spawned.load(std::sync::atomic::Ordering::Relaxed) && !s.exited.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Resolves the model someone named for a pane of `provider` (`pane`: an existing one).
    /// `strict`: refuse names a known model list doesn't have (voice, orchestrators); else pass
    /// them on as typed (the model dialog's "Use …").
    pub(in crate::ui) fn resolve_model_for(&self, provider: &str, pane: Option<&str>, wanted: &str, strict: bool, cx: &App) -> Result<ModelChoice, String> {
        let wanted = wanted.trim();
        if wanted.is_empty() {
            return Err("Which model?".into());
        }
        let s = self.state.read(cx);
        let code = match pane.and_then(|id| s.pane(id)) {
            Some(p) => self.is_code_pane(p, cx),
            None => provider == "winfer" && self.code_on(cx),
        };
        if code {
            let live = pane.and_then(|id| self.code_models.get(id)).map(|m| m.read(cx).state.models.clone()).filter(|m| !m.is_empty());
            let models = live.unwrap_or_else(|| self.known_models(pane.unwrap_or_default(), cx));
            if models.is_empty() {
                if names::is_spec(wanted) {
                    return Ok(ModelChoice { spec: Some(wanted.to_string()), name: names::model_name(wanted, None), checked: false });
                }
                return Err(format!("WinferCode hasn't listed its models yet, so winfer can't tell which model “{wanted}” is. Try again in a moment, or give a full spec like claude/haiku."));
            }
            return pick_code_model(&models, wanted);
        }
        let p = s.providers.iter().find(|p| p.id == provider).ok_or_else(|| format!("Unknown agent “{provider}”."))?;
        if p.model_arg.is_none() {
            return Err(format!("{} can't run on a chosen model.", p.name));
        }
        let mut list: Vec<(String, String)> = p.models.iter().map(|m| (m.id.clone(), m.label.clone())).collect();
        for m in self.models.get(provider).into_iter().flatten() {
            if !list.iter().any(|(id, _)| *id == m.id) {
                list.push((m.id.clone(), m.label.clone()));
            }
        }
        let options: Vec<(&str, &str)> = list.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        pick_cli_model(&p.id, &p.name, &options, wanted, strict)
    }

    /// Switches a pane to another model: a WinferCode chat in place (keeping its conversation), a
    /// CLI by typing its model command or restarting it on the new one. `None`: the CLI's default.
    pub(in crate::ui) fn set_pane_model(&mut self, id: &str, wanted: Option<&str>, strict: bool, cx: &mut Context<Self>) -> Result<String, String> {
        let pane = self.state.read(cx).pane(id).cloned().ok_or_else(|| format!("No pane with id “{id}”."))?;
        let label = self.pane_label(id, cx);
        if pane.remote.is_some() {
            return Err(format!("{} runs on another machine: switch its model there.", capital(&label)));
        }
        if self.is_code_pane(&pane, cx) {
            let wanted = wanted.ok_or("Which model? WinferCode has no default to go back to.")?;
            let choice = self.resolve_model_for(&pane.provider, Some(id), wanted, true, cx)?;
            let spec = choice.spec.clone().unwrap_or_default();
            let model = self.code_model(id, cx).ok_or_else(|| format!("{} couldn't start its chat.", capital(&label)))?;
            let current = Some(model.read(cx).state.model.clone()).filter(|m| !m.is_empty()).or(pane.model.clone()).unwrap_or_default();
            if !current.is_empty() && names::base_spec(&current) == names::base_spec(&spec) {
                return Ok(format!("{} is already on {} ({spec}).", capital(&label), choice.name));
            }
            model.update(cx, |m, cx| m.send(Cmd::SetModel(spec.clone()), cx));
            self.update_state(cx, |s| {
                if let Some(p) = s.pane_mut(id) {
                    p.model = Some(spec.clone());
                }
            });
            let now = model.read(cx).state.model.clone();
            let saved = self.state.read(cx).pane(id).and_then(|p| p.model.clone());
            if now != spec || saved.as_deref() != Some(spec.as_str()) {
                return Err(format!("winfer asked {label} to switch to {spec}, but it still reports {now}."));
            }
            let from = if current.is_empty() { String::new() } else { format!(" from {}", names::model_name(&current, None)) };
            return Ok(format!("{} switched{from} to {} ({spec}) in place; it keeps its conversation.", capital(&label), choice.name));
        }
        let provider = self.state.read(cx).providers.iter().find(|p| p.id == pane.provider).cloned().ok_or_else(|| format!("{} runs an unknown agent “{}”.", capital(&label), pane.provider))?;
        if provider.model_arg.is_none() {
            return Err(format!("{} can't switch models: {} has no model option.", capital(&label), provider.name));
        }
        let choice = match wanted {
            Some(w) => self.resolve_model_for(&pane.provider, Some(id), w, strict, cx)?,
            None => ModelChoice { spec: None, name: format!("{}'s default model", provider.name), checked: true },
        };
        if pane.model == choice.spec {
            return Ok(format!("{} is already on {}.", capital(&label), choice.name));
        }
        let unchecked = if choice.checked { String::new() } else { format!(" (winfer doesn't know {}'s models, so it passed “{}” on as said)", provider.name, choice.name) };
        let session = Self::running_session(id);
        let how = cli_switch(provider.model_command.as_deref(), choice.spec.as_deref(), session.is_some());
        if let (CliSwitch::Type(line), Some(session)) = (&how, &session) {
            session.send(&format!("{line}\r"));
        }
        self.update_state(cx, |s| {
            if let Some(p) = s.pane_mut(id) {
                p.model = choice.spec.clone();
                p.current_model = None;
                if !matches!(how, CliSwitch::Type(_)) {
                    p.resume = true;
                    p.prompt = None;
                }
            }
        });
        if self.state.read(cx).pane(id).map(|p| p.model.clone()) != Some(choice.spec.clone()) {
            return Err(format!("winfer couldn't change {label}'s model."));
        }
        if !matches!(how, CliSwitch::Type(_)) {
            self.restart_pane(id, cx);
        }
        Ok(match how {
            CliSwitch::Type(line) => format!("Typed `{line}` into {label}: {} switches to {} in place{unchecked}.", provider.name, choice.name),
            CliSwitch::Restart => format!("Restarted {label} on {}; it resumes its session{unchecked}.", choice.name),
            CliSwitch::Later => format!("{} wasn't running; it starts on {} when it opens{unchecked}.", capital(&label), choice.name),
        })
    }

    /// Types `text` into a pane and (with `submit`) sends it: a WinferCode chat gets it as a
    /// message (started first if it wasn't), a terminal as keys, another machine's pane over Connect.
    pub(in crate::ui) fn send_text(&mut self, id: &str, text: &str, submit: bool, cx: &mut Context<Self>) -> Result<String, String> {
        let pane = self.state.read(cx).pane(id).cloned().ok_or_else(|| format!("No pane with id “{id}”."))?;
        let label = self.pane_label(id, cx);
        if text.trim().is_empty() {
            return Err("The message is empty.".into());
        }
        if pane.remote.is_none() && self.is_code_pane(&pane, cx) {
            let model = self.code_model(id, cx).ok_or_else(|| format!("{} couldn't start its chat.", capital(&label)))?;
            let busy = model.read(cx).state.busy;
            if !model.update(cx, |m, cx| m.send_text(text, submit, cx)) {
                return Err(format!("{} didn't take the message.", capital(&label)));
            }
            return Ok(match (submit, busy) {
                (false, _) => format!("Typed into {label}'s message box without sending it."),
                (true, true) => format!("Sent to {label}; it was working, so the message joins its current turn."),
                (true, false) => format!("Sent to {label}."),
            });
        }
        let keys = if text.contains('\n') { format!("\x1b[200~{}\x1b[201~", text.replace("\r\n", "\r").replace('\n', "\r")) } else { text.to_string() };
        if pane.remote.is_some() {
            let sent = crate::connect_term::send_input(id, &keys) && (!submit || crate::connect_term::send_input(id, "\r"));
            if !sent {
                return Err(format!("{} is on another machine that isn't connected right now.", capital(&label)));
            }
            if submit {
                status::set_task(&self.state, id, text, cx);
            }
            return Ok(format!("{} {label} on its machine.", if submit { "Sent to" } else { "Typed into" }));
        }
        if Self::running_session(id).is_none() {
            let why = if SESSIONS.get(id).is_some_and(|s| s.exited.load(std::sync::atomic::Ordering::Relaxed)) { "its process has exited" } else { "it hasn't started yet" };
            return Err(format!("Couldn't type into {label}: {why}."));
        }
        self.type_into(id, text, submit, cx);
        Ok(if submit { format!("Sent to {label}.") } else { format!("Typed into {label} without pressing Enter.") })
    }

    /// Interrupts a pane's agent (Esc; Ctrl-C in a shell).
    pub(in crate::ui) fn interrupt_pane(&mut self, id: &str, cx: &mut Context<Self>) -> Result<String, String> {
        let pane = self.state.read(cx).pane(id).cloned().ok_or_else(|| format!("No pane with id “{id}”."))?;
        let label = self.pane_label(id, cx);
        let key = if pane.provider == "shell" { "\x03" } else { "\x1b" };
        if pane.remote.is_some() {
            return if crate::connect_term::send_input(id, key) { Ok(format!("Interrupted {label} on its machine.")) } else { Err(format!("{} is on another machine that isn't connected right now.", capital(&label))) };
        }
        if self.is_code_pane(&pane, cx) {
            let Some(model) = self.code_models.get(id).cloned() else { return Ok(format!("{} hasn't started; nothing to interrupt.", capital(&label))) };
            if !model.read(cx).state.busy {
                return Ok(format!("{} wasn't working; nothing to interrupt.", capital(&label)));
            }
            model.update(cx, |m, cx| m.send(Cmd::Interrupt, cx));
            return Ok(format!("Interrupted {label}."));
        }
        let Some(session) = Self::running_session(id) else { return Ok(format!("{} isn't running; nothing to interrupt.", capital(&label))) };
        session.send(key);
        let what = if pane.provider == "shell" { "Ctrl-C" } else { "Esc" };
        Ok(if pane.status == AgentStatus::Working { format!("Interrupted {label} ({what}).") } else { format!("Sent {what} to {label}; it wasn't marked as working.") })
    }

    /// Approves what a pane's agent asks permission for. `strict`: only when it is asking (voice,
    /// orchestrators); the approve button sends the key regardless.
    pub(in crate::ui) fn approve_pane(&mut self, id: &str, strict: bool, cx: &mut Context<Self>) -> Result<String, String> {
        let pane = self.state.read(cx).pane(id).cloned().ok_or_else(|| format!("No pane with id “{id}”."))?;
        let label = self.pane_label(id, cx);
        if pane.remote.is_none() && self.is_code_pane(&pane, cx) {
            let Some(model) = self.code_models.get(id).cloned() else { return Err(format!("{} hasn't started, so it isn't asking for anything.", capital(&label))) };
            let Some(asked) = model.read(cx).state.approvals.first().cloned() else { return Err(format!("{} isn't asking for permission right now.", capital(&label))) };
            if !asked.questions.is_empty() {
                return Err(format!("{} is asking a question, not for permission (“{}”): read_pane shows it; answer_agent or the user answers it.", capital(&label), asked.title));
            }
            model.update(cx, |m, cx| m.send(Cmd::Approve { id: asked.id.clone(), decision: Decision::Allow }, cx));
            if model.read(cx).state.approvals.iter().any(|a| a.id == asked.id) {
                return Err(format!("{label} still shows its request after approving."));
            }
            let what = if asked.title.is_empty() { asked.tool.clone() } else { asked.title.clone() };
            return Ok(format!("Approved {label}'s request{}.", if what.is_empty() { String::new() } else { format!(": {what}") }));
        }
        if strict && pane.status != AgentStatus::NeedsInput {
            return Err(format!("{} isn't asking for anything right now (it's {}).", capital(&label), super::agent_api::status_name(pane.status)));
        }
        // Enter would pick whatever the question's picker highlights.
        if strict && self.pane_asks(id, cx).is_some() {
            return Err(format!("{} is asking a question, not for permission: read_pane shows it; answer_agent or the user answers it.", capital(&label)));
        }
        let input = self.state.read(cx).providers.iter().find(|p| p.id == pane.provider).and_then(|p| p.approve_input.clone()).unwrap_or_else(|| "\r".to_string());
        if pane.remote.is_some() {
            return if crate::connect_term::send_input(id, &input) { Ok(format!("Approved what {label} asked, on its machine.")) } else { Err(format!("{} is on another machine that isn't connected right now.", capital(&label))) };
        }
        let Some(session) = Self::running_session(id) else { return Err(format!("{} isn't running, so there's nothing to approve.", capital(&label))) };
        session.send(&input);
        Ok(format!("Approved what {label} was asking."))
    }

    /// The panes shown in the active view's layout.
    fn shown_panes(&self, cx: &App) -> Vec<String> {
        let s = self.state.read(cx);
        if s.view() == View::Overview { s.overview.layout.as_ref() } else { s.active().and_then(|w| w.layout.as_ref()) }.map(leaves).unwrap_or_default()
    }

    fn zoomed(&self, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        if s.view() == View::Overview { s.overview.zoomed_pane_id.clone() } else { s.active().and_then(|w| w.zoomed_pane_id.clone()) }
    }

    /// `target` for archiving or restoring: numbers count the layout's panes, then the archived
    /// ones (as `list_panes` does), unless the archive is on screen.
    fn archive_target(&self, target: &PaneRef, cx: &App) -> Result<Pane, String> {
        let s = self.state.read(cx);
        if let (PaneRef::Index(n), false) = (target, s.view() == View::Archive) {
            let ws = s.active().ok_or("There's no workspace open.")?;
            let mut order: Vec<String> = ws.layout.as_ref().map(leaves).unwrap_or_default();
            order.extend(ws.panes.iter().filter(|p| p.archived).map(|p| p.id.clone()));
            return order.get(n.wrapping_sub(1)).and_then(|id| s.pane(id)).cloned().ok_or_else(|| format!("There's no pane {n}: the workspace has {} (archived ones count after the others).", plural(order.len(), "pane")));
        }
        self.target_pane(target, cx)
    }

    /// Runs `cmd` and says what it did; see the module docs.
    pub(in crate::ui) fn execute_checked(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) -> Checked {
        use Command as C;
        let r: Result<String, String> = match cmd {
            C::Spawn { provider, count, prompt, worktree, model } => self.spawn_checked(provider, count, prompt, worktree, model, window, cx),
            C::SetModel { target, model } => self.target_pane(&target, cx).and_then(|p| self.set_pane_model(&p.id, model.as_deref(), true, cx)),
            C::Close(target) => self.target_pane(&target, cx).and_then(|p| {
                let label = self.pane_label(&p.id, cx);
                self.close_pane(&p.id, cx);
                if self.state.read(cx).pane(&p.id).is_some() { Err(format!("{} is still open.", capital(&label))) } else { Ok(format!("Closed {label}.")) }
            }),
            C::CloseAll => {
                let ids: Vec<String> = self.state.read(cx).active().map(|w| w.panes.iter().filter(|p| !p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default();
                if ids.is_empty() {
                    Err("There are no panes to close in this workspace.".into())
                } else {
                    for id in &ids {
                        self.close_pane(id, cx);
                    }
                    let left = ids.iter().filter(|id| self.state.read(cx).pane(id).is_some()).count();
                    if left > 0 { Err(format!("Closed {} of {}; {left} still open.", ids.len() - left, ids.len())) } else { Ok(format!("Closed {}.", plural(ids.len(), "pane"))) }
                }
            }
            C::Focus(target) => self.target_pane(&target, cx).map(|p| {
                self.execute(C::Focus(PaneRef::Id(p.id.clone())), window, cx);
                let label = self.pane_label(&p.id, cx);
                if self.state.read(cx).focused_pane_id.as_deref() == Some(p.id.as_str()) { format!("Focused {label}.") } else { format!("Showed {label}.") }
            }),
            C::FocusDir(dir) => match self.resolve_pane(&PaneRef::Focused, cx) {
                None => Err("No pane is focused, so there's no direction to move in: say which pane.".into()),
                Some(from) => match self.pane_in_direction(&from, dir, cx) {
                    None => Err(format!("There's no pane {} {}.", direction_label(dir), self.pane_label(&from, cx))),
                    Some(to) => {
                        self.execute(C::FocusDir(dir), window, cx);
                        if self.state.read(cx).focused_pane_id.as_deref() == Some(to.as_str()) { Ok(format!("Focused {}.", self.pane_label(&to, cx))) } else { Err("Focus didn't move.".into()) }
                    }
                },
            },
            C::NextAttention => {
                let label_of = |this: &Self, p: &Pane, cx: &App| (this.pane_label(&p.id, cx), if p.status == AgentStatus::NeedsInput { "it's asking for input" } else { "it has news the user hasn't seen" });
                match self.next_attention(cx) {
                    None => Err("No pane needs attention right now: none is asking for input or has unseen results.".into()),
                    Some(p) => {
                        let (label, why) = label_of(self, &p, cx);
                        Ok(format!("Focused {label}: {why}."))
                    }
                }
            }
            C::Zoom(target) => self.target_pane(&target, cx).and_then(|p| {
                let label = self.pane_label(&p.id, cx);
                if p.archived {
                    return Err(format!("{} is archived: restore it first.", capital(&label)));
                }
                self.execute(C::Zoom(PaneRef::Id(p.id.clone())), window, cx);
                Ok(if self.zoomed(cx).as_deref() == Some(p.id.as_str()) { format!("Zoomed {label} to fill the workspace.") } else { format!("Unzoomed {label}: every pane shows again.") })
            }),
            C::Archive { target, restore } => self.archive_target(&target, cx).and_then(|p| {
                let label = self.pane_label(&p.id, cx);
                if p.archived != restore {
                    let others: Vec<String> = if restore {
                        self.state.read(cx).active().map(|w| w.panes.iter().filter(|x| x.archived).map(|x| x.id.clone()).collect()).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    return Ok(match (restore, others.is_empty()) {
                        (true, true) => format!("{} isn't archived, and no pane here is.", capital(&label)),
                        (true, false) => format!("{} isn't archived. Archived here: {}.", capital(&label), others.iter().map(|id| self.pane_label(id, cx)).collect::<Vec<_>>().join(", ")),
                        (false, _) => format!("{} is already archived.", capital(&label.replacen(", archived", "", 1))),
                    });
                }
                self.execute(C::Archive { target: PaneRef::Id(p.id.clone()), restore }, window, cx);
                let now = self.state.read(cx).pane(&p.id).map(|x| x.archived);
                match (restore, now) {
                    (true, Some(false)) => Ok(format!("Restored {} from the archive.", self.pane_label(&p.id, cx))),
                    (false, Some(true)) => Ok(format!("Archived {label}: it keeps running, out of the way.")),
                    _ => Err(format!("{} didn't change.", capital(&label))),
                }
            }),
            C::View(target) => {
                self.execute(C::View(target), window, cx);
                let s = self.state.read(cx);
                Ok(match s.view() {
                    View::Archive => {
                        let n = s.all_panes().filter(|p| p.archived).count();
                        if n == 0 { "Showing the archive; it's empty.".into() } else { format!("Showing the archive ({}).", plural(n, "archived pane")) }
                    }
                    View::Overview => "Showing the overview of every workspace's panes.".into(),
                    View::Home => "Showing Home.".into(),
                    _ => "Back to the workspace.".into(),
                })
            }
            C::LayoutPreset(Some(preset)) => match self.shown_panes(cx).len() {
                0 => Err("There are no panes to arrange.".into()),
                n => {
                    self.execute(C::LayoutPreset(Some(preset)), window, cx);
                    Ok(format!("Arranged {} as {}.", plural(n, "pane"), preset_label(preset)))
                }
            },
            C::LayoutEqualize => match self.shown_panes(cx).len() {
                0 => Err("There are no panes to resize.".into()),
                1 => Ok("There's only one pane; it already fills the workspace.".into()),
                n => {
                    self.execute(C::LayoutEqualize, window, cx);
                    Ok(format!("Made the {n} panes the same size."))
                }
            },
            C::WorkspaceSwitchIndex(n) => {
                let local: Vec<(String, String)> = self.state.read(cx).workspaces.iter().filter(|w| w.remote.is_none()).map(|w| (w.id.clone(), w.name.clone())).collect();
                match local.get(n.wrapping_sub(1)) {
                    Some((id, _)) => return self.execute_checked(C::WorkspaceSwitch(id.clone()), window, cx),
                    None => Err(format!("There's no workspace {n}: {}.", local.iter().enumerate().map(|(i, (_, name))| format!("{} {name}", i + 1)).collect::<Vec<_>>().join(", "))),
                }
            }
            C::WorkspaceSwitch(id) => {
                let s = self.state.read(cx);
                match s.workspaces.iter().find(|w| w.id == id).map(|w| w.name.clone()) {
                    None => Err(format!("No workspace with id “{id}”.")),
                    Some(name) if s.active_workspace_id == id && s.view() == View::Workspace => Ok(format!("Already in workspace “{name}”.")),
                    Some(name) => {
                        self.execute(C::WorkspaceSwitch(id.clone()), window, cx);
                        if self.state.read(cx).active_workspace_id == id { Ok(format!("Switched to workspace “{name}”.")) } else { Err(format!("Couldn't switch to workspace “{name}”.")) }
                    }
                }
            }
            C::WorkspaceCreate => {
                self.execute(C::WorkspaceCreate, window, cx);
                Ok("Not created yet: winfer opened a folder picker, and the workspace is created once the user picks a folder.".into())
            }
            C::Interrupt(target) => self.target_pane(&target, cx).and_then(|p| self.interrupt_pane(&p.id, cx)),
            C::InterruptAll => {
                let ids: Vec<String> = self.state.read(cx).active().map(|w| w.panes.iter().filter(|p| !p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default();
                if ids.is_empty() {
                    Err("There are no panes to interrupt in this workspace.".into())
                } else {
                    let results: Vec<Result<String, String>> = ids.iter().map(|id| self.interrupt_pane(id, cx)).collect();
                    self.update_state(cx, |s| {
                        let ws = s.active_workspace_id.clone();
                        s.log_activity(&ws, format!("Stopped all {} sessions", ids.len()), None);
                    });
                    summarize(results)
                }
            }
            C::Approve(target) => self.target_pane(&target, cx).and_then(|p| self.approve_pane(&p.id, true, cx)),
            C::Broadcast { text, submit, pane_ids } => {
                let targets = pane_ids.unwrap_or_else(|| self.broadcast_targets(cx));
                if targets.is_empty() {
                    Err("There are no agent panes to send to in this workspace.".into())
                } else {
                    summarize(targets.iter().map(|id| self.send_text(id, &text, submit, cx)).collect())
                }
            }
            C::SendText { target, text, submit } => self.target_pane(&target, cx).and_then(|p| self.send_text(&p.id, &text, submit, cx)),
            C::ShowChanges(target) => self.worktree_pane(&target, "no diff to show", cx).map(|(p, label, info)| {
                self.execute(C::ShowChanges(PaneRef::Id(p.id)), window, cx);
                format!("Showing {label}'s changes on branch {}.", info.branch)
            }),
            C::MergeNow { target, commit } => match self.worktree_pane(&target, "nothing to merge", cx) {
                Ok((p, ..)) => return Checked::Later(self.merge_confirmed(p, commit, cx)),
                Err(e) => Err(e),
            },
            C::DiscardNow(target) => match self.worktree_pane(&target, "nothing to discard", cx) {
                Ok((p, ..)) => return Checked::Later(self.run_discard(p, cx)),
                Err(e) => Err(e),
            },
            C::ToggleWorktrees => {
                self.execute(C::ToggleWorktrees, window, cx);
                self.worktrees_state(cx)
            }
            C::SetWorktrees(on) => {
                if self.state.read(cx).active().is_some_and(|w| w.use_worktrees == on) {
                    self.worktrees_state(cx).map(|s| format!("Already so: {}", s.to_lowercase()))
                } else {
                    self.execute(C::SetWorktrees(on), window, cx);
                    self.worktrees_state(cx)
                }
            }
            C::EditorOpen { target, editor } => return self.editor_checked(target, editor, cx),
            C::BrowserOpen { url, mode } => return self.browser_checked(url, mode, cx),
            C::BrowserCloseTab => match self.browser.read(cx).current_tab_label() {
                None => Err("The browser has no open tab to close.".into()),
                Some(tab) => {
                    self.execute(C::BrowserCloseTab, window, cx);
                    Ok(format!("Closed the browser tab “{tab}”."))
                }
            },
            C::BrowserPick => match (self.browser.read(cx).current_tab_label(), self.browser.read(cx).is_picking()) {
                (None, _) => Err("The browser has no page open to pick from: open a URL first.".into()),
                (Some(_), true) => Ok("Already waiting for the user to pick an element on the page.".into()),
                (Some(tab), false) => {
                    self.execute(C::BrowserPick, window, cx);
                    Ok(format!("Pick mode is on in “{tab}”: the user clicks an element and it goes to the agent. Nothing is picked yet."))
                }
            },
            C::ToggleSidebar => {
                self.execute(C::ToggleSidebar, window, cx);
                Ok(if self.state.read(cx).sidebar_open { "Sidebar shown.".into() } else { "Sidebar hidden.".into() })
            }
            C::SetSidebar(show) => {
                let already = self.state.read(cx).sidebar_open == show;
                self.execute(C::SetSidebar(show), window, cx);
                Ok(format!("{}{}", if already { "Already so: sidebar " } else { "Sidebar " }, if show { "shown." } else { "hidden." }))
            }
            C::ToggleBrowser => {
                self.execute(C::ToggleBrowser, window, cx);
                let s = self.state.read(cx);
                Ok(if s.browser_open { format!("Side panel shown ({}).", side_panel_label(s.side_panel())) } else { "Side panel hidden.".into() })
            }
            C::SetBrowser(show) => {
                let already = self.state.read(cx).browser_open == show;
                self.execute(C::SetBrowser(show), window, cx);
                let s = self.state.read(cx);
                let state = if show { format!("shown ({}).", side_panel_label(s.side_panel())) } else { "hidden.".into() };
                Ok(format!("{}{state}", if already { "Already so: side panel " } else { "Side panel " }))
            }
            C::SidePanel { panel, show } => {
                self.execute(C::SidePanel { panel, show }, window, cx);
                let s = self.state.read(cx);
                Ok(if s.browser_open && s.side_panel() == panel { format!("Showing the {} in the side panel.", side_panel_label(panel)) } else { "Side panel hidden.".into() })
            }
            C::Theme(id) => {
                self.execute(C::Theme(id.clone()), window, cx);
                Ok(format!("Switched to the {id} theme."))
            }
            C::Settings(page) => {
                let s = self.state.read(cx);
                match page {
                    None if s.settings_open => Ok("Settings are already open.".into()),
                    page => {
                        let label = page.as_deref().map(|p| super::settings::settings_pages().into_iter().find(|(id, _)| *id == p).map_or(p.to_string(), |(_, l)| l.to_string()));
                        self.execute(C::Settings(page), window, cx);
                        Ok(match label {
                            Some(l) => format!("Opened Settings → {l}."),
                            None => "Opened Settings.".into(),
                        })
                    }
                }
            }
            C::CheatSheet => {
                if self.state.read(cx).cheat_sheet_open {
                    Ok("The keyboard shortcuts are already showing.".into())
                } else {
                    self.execute(C::CheatSheet, window, cx);
                    Ok("Showing the keyboard shortcuts.".into())
                }
            }
            C::Overlay { overlay, provider } => {
                if self.state.read(cx).overlay == overlay {
                    Ok(format!("{} is already open.", overlay_label(overlay)))
                } else {
                    self.execute(C::Overlay { overlay, provider }, window, cx);
                    if self.state.read(cx).overlay == overlay { Ok(format!("Opened {}.", overlay_label(overlay).to_lowercase())) } else { Err(format!("{} didn't open.", overlay_label(overlay))) }
                }
            }
            C::RecipeLoad(id) => self.load_recipe(&id, window, cx),
            other => {
                let name = format!("{other:?}");
                self.execute(other, window, cx);
                Ok(format!("Ran {}.", name.split(['(', ' ', '{']).next().unwrap_or("it")))
            }
        };
        Checked::Done(r)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_checked(&mut self, provider: Option<String>, count: usize, prompt: Option<String>, worktree: Option<bool>, model: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        let s = self.state.read(cx);
        let ws = s.active().cloned().ok_or("There's no workspace open to start panes in.")?;
        let id = provider.unwrap_or_else(|| s.default_provider_id());
        let Some(p) = s.providers.iter().find(|p| p.id == id && p.installed).cloned() else {
            let installed: Vec<&str> = s.providers.iter().filter(|p| p.installed).map(|p| p.id.as_str()).collect();
            return Err(format!("Unknown or uninstalled agent “{id}”. Installed: {}.", installed.join(", ")));
        };
        let choice = match model.as_deref() {
            Some(m) => Some(self.resolve_model_for(&id, None, m, true, cx)?),
            None => None,
        };
        let before: Vec<String> = ws.panes.iter().map(|p| p.id.clone()).collect();
        let count = count.max(1);
        self.execute(Command::Spawn { provider: Some(id.clone()), count, prompt: prompt.clone(), worktree, model: choice.as_ref().and_then(|c| c.spec.clone()) }, window, cx);
        let s = self.state.read(cx);
        let order: Vec<String> = s.workspaces.iter().find(|w| w.id == ws.id).map(|w| {
            let mut o = w.layout.as_ref().map(leaves).unwrap_or_default();
            let rest: Vec<String> = w.panes.iter().map(|p| p.id.clone()).filter(|x| !o.contains(x)).collect();
            o.extend(rest);
            o
        }).unwrap_or_default();
        let new: Vec<String> = order.into_iter().filter(|x| !before.contains(x)).collect();
        if new.is_empty() {
            return Err(format!("winfer didn't start {}.", p.name));
        }
        let labels: Vec<String> = new.iter().map(|x| self.pane_label(x, cx)).collect();
        let mut out = format!("Started {}", labels.join(", "));
        if new.len() < count {
            out.push_str(&format!(" ({} of the {count} asked for)", new.len()));
        }
        if let Some(c) = &choice {
            out.push_str(&format!(" on {}{}", c.name, c.spec.as_ref().filter(|sp| **sp != c.name).map(|sp| format!(" ({sp})")).unwrap_or_default()));
            if !c.checked {
                out.push_str(", passed on as said (winfer can't check this agent's models)");
            }
        }
        let wants_worktree = s.pane(&new[0]).is_some_and(|p| p.wants_worktree || p.worktree.is_some());
        if wants_worktree {
            out.push_str(if new.len() > 1 { ", each in its own worktree" } else { ", in its own worktree" });
        }
        if prompt.is_some() {
            out.push_str(", with the prompt");
        }
        out.push('.');
        Ok(out)
    }

    fn worktree_pane(&self, target: &PaneRef, nothing: &str, cx: &App) -> Result<(Pane, String, crate::model::WorktreeInfo), String> {
        let pane = self.target_pane(target, cx)?;
        let label = self.pane_label(&pane.id, cx);
        if pane.remote.is_some() {
            return Err(format!("{} runs on another machine: its worktree is there.", capital(&label)));
        }
        let info = pane.worktree.clone().ok_or_else(|| format!("{} isn't in a worktree of its own, so there's {nothing}.", capital(&label)))?;
        Ok((pane, label, info))
    }

    fn worktrees_state(&self, cx: &App) -> Result<String, String> {
        let ws = self.state.read(cx).active().ok_or("There's no workspace open.")?;
        Ok(if ws.use_worktrees {
            format!("New agents in workspace “{}” now get their own worktree and branch.", ws.name)
        } else {
            format!("New agents in workspace “{}” now start in the workspace folder, without a worktree.", ws.name)
        })
    }

    /// Who a broadcast goes to: the workspace's agents (not shells or archived panes).
    pub(in crate::ui) fn broadcast_targets(&self, cx: &App) -> Vec<String> {
        let s = self.state.read(cx);
        let Some(w) = s.active() else { return Vec::new() };
        let order = w.layout.as_ref().map(leaves).unwrap_or_default();
        order.into_iter().filter(|id| w.panes.iter().any(|p| p.id == *id && !p.archived && p.provider != "shell")).collect()
    }

    fn editor_checked(&mut self, target: Option<PaneRef>, editor: Option<String>, cx: &mut Context<Self>) -> Checked {
        let (path, whose) = match target.as_ref().map(|t| (t, self.target_pane(t, cx))) {
            Some((_, Ok(p))) if p.remote.is_some() => return Checked::Done(Err(format!("{} runs on another machine: its folder is there.", capital(&self.pane_label(&p.id, cx))))),
            Some((_, Ok(p))) => {
                let label = self.pane_label(&p.id, cx);
                (p.worktree.map_or(p.cwd, |t| t.path), format!("{label}'s folder"))
            }
            // Nothing focused: the workspace's folder, as the shortcut does.
            Some((PaneRef::Focused, Err(_))) | None => match self.state.read(cx).active() {
                Some(w) => (w.root_dir.clone(), format!("workspace “{}”'s folder (no pane is focused)", w.name)),
                None => return Checked::Done(Err("There's no workspace or pane to open in an editor.".into())),
            },
            Some((_, Err(e))) => return Checked::Done(Err(e)),
        };
        let expanded = if let Some(rest) = path.strip_prefix('~') { dirs_home().map_or(path.clone(), |h| format!("{h}{rest}")) } else { path.clone() };
        if !std::path::Path::new(&expanded).exists() {
            return Checked::Done(Err(format!("{path} doesn't exist anymore, so there's nothing to open.")));
        }
        let editor = editor.or_else(|| self.state.read(cx).editor.clone());
        Checked::Later(cx.spawn(async move |_, _| open_editor(path, editor).await.map(|done| format!("{done} ({whose})"))))
    }

    fn browser_checked(&mut self, url: String, mode: crate::ui::browser::OpenMode, cx: &mut Context<Self>) -> Checked {
        let url = url.trim().to_string();
        if url.is_empty() {
            return Checked::Done(Err("Which URL?".into()));
        }
        if self.bubble_routes_to_desktop() {
            return Checked::Done(self.desktop_open_url(&url, &Value::Null, cx));
        }
        self.update_state(cx, |s| {
            s.browser_open = true;
            s.side_panel = Some(SidePanel::Browser);
        });
        let opened = self.browser.update(cx, |b, cx| b.open_url(url.clone(), mode, None, cx));
        Checked::Later(cx.spawn(async move |_, _| match opened.await {
            Ok(Some((title, _))) => Ok(format!("Opened {url} in the browser tab that showed “{title}”.")),
            Ok(None) => Ok(format!("Opened {url} in a new browser tab.")),
            Err(e) => Err(format!("Couldn't open {url} in the browser: {e}")),
        }))
    }
}

impl Root {
    /// Runs a tool's commands: one says what it did (maybe later); several (a tool for every
    /// pane) say it per pane.
    pub(in crate::ui) fn run_all(&mut self, commands: Vec<Command>, window: &mut Window, cx: &mut Context<Self>) -> Checked {
        if commands.len() == 1 {
            return self.execute_checked(commands.into_iter().next().unwrap(), window, cx);
        }
        if commands.is_empty() {
            return Checked::Done(Err("Nothing to do with those arguments.".into()));
        }
        let results = commands
            .into_iter()
            .map(|c| match self.execute_checked(c, window, cx) {
                Checked::Done(r) => r,
                Checked::Later(task) => {
                    task.detach();
                    Ok("Started.".into())
                }
            })
            .collect();
        Checked::Done(summarize(results))
    }

    /// Shows a file in the viewer once it's found (relative paths from the workspace folder), or
    /// on the desktop for visual files when Jarvis bubble mode is active.
    pub(in crate::ui) fn open_file_checked(&mut self, path: &str, line: Option<usize>, cx: &mut Context<Self>) -> Checked {
        let path = path.trim().to_string();
        if path.is_empty() {
            return Checked::Done(Err("Which file? The path is empty.".into()));
        }
        let root = self.state.read(cx).active().map(|w| w.root_dir.clone()).unwrap_or_default();
        let route_desktop = self.bubble_routes_to_desktop();
        Checked::Later(cx.spawn(async move |this, cx| {
            let (query, base) = (path.clone(), root.clone());
            let found = tauri::async_runtime::spawn(async move { winfer_backend::files::files_resolve(base, vec![query], None).await }).await.ok().and_then(|r| r.into_iter().next().flatten());
            let Some(found) = found else { return Err(format!("No file at {path} (relative paths start from {root})."))};
            if route_desktop {
                let path_copy = found.clone();
                if let Some(wanted) = tauri::async_runtime::spawn(async move { crate::desktop::cards::wanted_from_file(&path_copy) }).await.ok().flatten() {
                    let wanted = wanted?;
                    let (tx, rx) = async_channel::bounded(1);
                    this.update(cx, |this, cx| {
                        this.desktop_show_wanted(wanted, cx, move |_, result, _| {
                            let _ = tx.try_send(result);
                        });
                    })
                    .map_err(|e| e.to_string())?;
                    return rx.recv().await.map_err(|e| e.to_string())?;
                }
            }
            this.update(cx, |this, cx| this.viewer.update(cx, |v, cx| v.open(found.clone(), line, false, cx))).map_err(|e| e.to_string())?;
            Ok(format!("Showing {found} in the file viewer{}.", line.map(|l| format!(" at line {l}")).unwrap_or_default()))
        }))
    }
}

fn dirs_home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

/// Opens `path` in `editor` (else the first one installed); which one it used.
pub(in crate::ui) async fn open_editor(path: String, editor: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn(async move {
        let list = serde_json::to_value(winfer_backend::editors::editors_list().await).unwrap_or(Value::Null);
        let all = list.as_array().cloned().unwrap_or_default();
        let chosen = match editor {
            Some(e) => e,
            None => all.first().and_then(|e| e["id"].as_str()).map(str::to_string).ok_or_else(|| "No code editor found.".to_string())?,
        };
        let name = all.iter().find(|e| e["id"] == chosen.as_str()).and_then(|e| e["name"].as_str()).unwrap_or(&chosen).to_string();
        winfer_backend::editors::editor_open(chosen, path.clone()).await.map_err(|e| e.to_string())?;
        Ok(format!("Opened {path} in {name}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::{CliSwitch, ModelChoice, cli_switch, pick_cli_model, pick_code_model, summarize};
    use crate::code::protocol::ModelInfo;

    fn code_models() -> Vec<ModelInfo> {
        [
            ("claude/opus", "Opus"),
            ("claude/haiku", "Haiku"),
            ("claude/sonnet", "Sonnet"),
            ("codex/gpt-6-luna", "GPT 6 Luna"),
            ("codex/gpt-6-luna-fast", "GPT 6 Luna (fast)"),
            ("agy/gemini-4-neon", "Gemini 4 Neon"),
            ("agy/claude-haiku-4-5", "Claude Haiku 4.5"),
        ]
        .into_iter()
        .map(|(spec, label)| ModelInfo { spec: spec.into(), label: label.into(), detail: String::new(), efforts: None })
        .collect()
    }

    #[test]
    fn winfercode_panes_resolve_what_the_user_said() {
        let m = code_models();
        let spec = |said: &str| pick_code_model(&m, said).map(|c| c.spec.unwrap());
        assert_eq!(spec("haiku").as_deref(), Ok("claude/haiku"));
        assert_eq!(spec("Claude Haiku").as_deref(), Ok("claude/haiku"));
        assert_eq!(spec("opus").as_deref(), Ok("claude/opus"));
        assert_eq!(spec("gemini neon").as_deref(), Ok("agy/gemini-4-neon"));
        assert_eq!(spec("gpt luna").as_deref(), Ok("codex/gpt-6-luna"));
        assert_eq!(pick_code_model(&m, "haiku").unwrap().name, "Haiku");
        let unknown = pick_code_model(&m, "haiku-99").unwrap_err();
        assert!(unknown.contains("Unknown model “haiku-99”") && unknown.contains("Haiku (claude/haiku)"), "{unknown}");
        let ambiguous = pick_code_model(&m, "claude").unwrap_err();
        assert!(ambiguous.contains("could be several") && ambiguous.contains("claude/opus"), "{ambiguous}");
    }

    #[test]
    fn cli_panes_resolve_against_their_known_models() {
        let claude = [("fable", "Fable"), ("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")];
        let pick = |said: &str, strict: bool| pick_cli_model("claude", "Claude Code", &claude, said, strict);
        assert_eq!(pick("haiku", true).unwrap().spec.as_deref(), Some("haiku"));
        assert_eq!(pick("claude haiku", true).unwrap().spec.as_deref(), Some("haiku"), "the agent's own name is dropped");
        assert_eq!(pick("Claude Code Opus", true).unwrap().spec.as_deref(), Some("opus"));
        assert_eq!(pick("default", true).unwrap(), ModelChoice { spec: None, name: "Claude Code's default model".into(), checked: true });
        let e = pick("haiku-99", true).unwrap_err();
        assert!(e.contains("Unknown model “haiku-99” for Claude Code") && e.contains("haiku"), "{e}");
        // The model dialog's "Use …" passes anything on.
        assert_eq!(pick("claude-opus-4-7", false).unwrap(), ModelChoice { spec: Some("claude-opus-4-7".into()), name: "claude-opus-4-7".into(), checked: false });
        // No list known: as said, and marked unchecked.
        assert!(!pick_cli_model("codex", "Codex", &[], "gpt-6", true).unwrap().checked);
    }

    #[test]
    fn cli_panes_switch_in_place_restart_or_later() {
        assert_eq!(cli_switch(Some("/model {model}"), Some("haiku"), true), CliSwitch::Type("/model haiku".into()));
        assert_eq!(cli_switch(Some("/model {model}"), None, true), CliSwitch::Restart, "the CLI default needs a restart");
        assert_eq!(cli_switch(None, Some("gpt-6"), true), CliSwitch::Restart);
        assert_eq!(cli_switch(Some("/model {model}"), Some("haiku"), false), CliSwitch::Later);
    }

    #[test]
    fn several_outcomes_read_as_one() {
        assert_eq!(summarize(vec![Ok("Interrupted pane 1.".into()), Ok("Pane 2 wasn't working.".into())]), Ok("Interrupted pane 1.\nPane 2 wasn't working.".into()));
        assert_eq!(summarize(vec![Err("No pane 3.".into())]), Err("No pane 3.".into()));
        assert_eq!(summarize(vec![Ok("Sent to pane 1.".into()), Err("Pane 2 hasn't started.".into())]), Ok("Sent to pane 1.\nNot done:\nPane 2 hasn't started.".into()));
        assert!(summarize(Vec::new()).is_err());
    }
}
