//! Jarvis's yes, checked by the app (plan 4.1, section 8 defaults 2 and 3): in desktop mode every
//! tool call of Home's conductor, and every `computer_*` call in any mode, passes the Jarvis
//! policy (`winfer_core::jarvis_policy`) before it runs. The model's `confirmed: true` counts for
//! nothing there: what needs a yes opens a question, shown as a card at the bubble (or a dialog
//! when the main window is up), and the answer comes from the user's hand: a click, or a spoken
//! or typed yes inside the answer window for the classes that allow one (paying, deleting the
//! user's files and passwords: click only). The call is answered "waiting for the user's
//! confirmation"; once the user agreed, the model calls again with the same arguments and the
//! app finds the one-time grant bound to exactly that action. Merging a worktree stays a spoken
//! exchange without a card.
//!
//! winfer's own tools run in the app, so the app's [`Policy`] checks them; actions that need the
//! helper's permissions go to the helper, which checks them again itself. Outside desktop mode
//! Home works as before.

use super::*;
use serde_json::json;
use std::collections::VecDeque;
use winfer_core::jarvis_policy::{
    ApprovalError, Channel, ComputerAction, ConfirmReason, ConfirmRequest, Denial, Fingerprint, GrantId, LogEntry, NeverTouchList, PaneKind, Policy,
    ProposedAction, RequestId, Requirement, ToolCall, ToolContext, Turn, Verdict, parse_spoken_answer,
};
use winfer_desktop_helper::proto::{Response, TurnInfo, UiRequest};

use crate::desktop::helper;
use crate::voice::CONDUCTOR;

/// Who holds a question: the app (winfer's own tools) or the helper (computer actions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    App,
    Helper,
}

/// An open question, as the card shows it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Card {
    pub request: ConfirmRequest,
    pub origin: Origin,
}

/// What the gate says about a call.
#[derive(Debug, PartialEq)]
pub(super) enum Gate {
    /// Go ahead.
    Run,
    /// Answer the model with this instead.
    Reply(String),
}

/// What a short answer did.
#[derive(Debug, PartialEq)]
pub(super) enum Answer {
    /// A grant waits for the model's retry; the note tells the model.
    Confirmed(String),
    /// A yes, but this one needs a click (or several questions are open).
    NeedsClick(String),
    Declined(String),
}

/// The helper's side of a question it holds (a socket in the app, a fake in tests).
pub(super) trait HelperBroker {
    fn confirm(&mut self, id: &RequestId, channel: Channel) -> Result<GrantId, ApprovalError>;
    fn decline(&mut self, id: &RequestId);
}

/// The helper's tool port: checks and performs computer actions.
pub(super) trait HelperTool {
    fn check(&mut self, action: &ProposedAction, turn: &TurnInfo) -> Result<Verdict, String>;
    fn perform(&mut self, action: &ProposedAction, turn: &TurnInfo, grant: Option<GrantId>) -> Result<Response, String>;
}

/// What the app answers a permission prompt of the conductor's session (its browser tools).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prompt {
    Allow,
    Deny,
    /// The user is asked: the call waits for the card.
    Hold,
}

/// A prompt waiting for its card.
struct Hold {
    approval: String,
    request: RequestId,
    action: ProposedAction,
}

/// Prompts decided, kept while the session may still list them.
const SETTLED: usize = 32;

/// Questions and grants, plus the app's policy (never-touch list mirrored from the helper).
#[derive(Default)]
pub(super) struct Approvals {
    policy: Policy,
    turn: Turn,
    request: String,
    grants: Vec<(Fingerprint, GrantId, Origin)>,
    cards: Vec<Card>,
    /// The never-touch list was read from the helper's file.
    list_loaded: bool,
    /// Cards the dialog in the main window already asked about.
    prompted: Vec<RequestId>,
    holds: Vec<Hold>,
    settled: VecDeque<(String, bool)>,
    /// The conductor was put into Ask mode for desktop mode.
    pub(super) asks: bool,
}

/// Grants waiting for the model's retry at once.
const MAX_GRANTS: usize = 8;

/// An answer is a short reply ("yes", "ja, mach das"), not a new request that happens to
/// contain "ok" or "bitte".
const ANSWER_WORDS: usize = 6;

pub(super) fn short_answer(text: &str) -> Option<bool> {
    (text.split_whitespace().count() <= ANSWER_WORDS).then(|| parse_spoken_answer(text)).flatten()
}

fn ask_text(r: &ConfirmRequest) -> String {
    let place = if r.place.is_empty() { String::new() } else { format!(" ({})", r.place) };
    let why = match r.reason {
        ConfirmReason::Untrusted => " It doesn't follow from the user's request, and this turn read untrusted content (screen, pages, agent output).",
        ConfirmReason::Class(_) => "",
    };
    let card = if r.card { " A confirmation card shows it to them." } else { "" };
    let how = match r.requirement {
        Requirement::ClickOnly => "Only a click on the card's Allow button counts for this; tell them to click it.",
        Requirement::ClickOrSpoken => "A spoken or typed yes counts, or a click on the card.",
    };
    format!(
        "Not done yet: this needs the user's yes ({}).{why}{card} Ask the user in one short sentence whether to {}{place}. {how} When they agree, call {} again with exactly the same arguments; until then don't say it's done. `confirmed: true` doesn't count.",
        r.class.describe(),
        r.what,
        r.tool
    )
}

fn denied_text(d: &Denial) -> String {
    match d {
        Denial::Blocked(b) => format!("Not done: {}. Jarvis never touches it, not even with the user's yes; tell the user.", b.reason),
        d => format!("Not done: {d}."),
    }
}

impl Approvals {
    pub fn set_never_touch(&mut self, list: NeverTouchList) {
        self.policy.never_touch = list;
        self.list_loaded = true;
    }

    /// The user made a new request: a new turn for the injection rule.
    pub fn begin_turn(&mut self, request: &str) {
        self.turn = Turn::new(request);
        self.request = request.to_string();
    }

    /// The model is about to get this tool's result.
    pub fn note_tool(&mut self, tool: &str) {
        self.turn.note_tool_result(tool);
    }

    pub fn turn_info(&self) -> TurnInfo {
        TurnInfo { request: self.request.clone(), tainted: self.turn.is_tainted() }
    }

    fn take_grant(&mut self, fp: &Fingerprint, origin: Origin) -> Option<GrantId> {
        let i = self.grants.iter().position(|(f, _, o)| f == fp && *o == origin)?;
        Some(self.grants.remove(i).1)
    }

    fn keep_grant(&mut self, fp: Fingerprint, id: GrantId, origin: Origin) {
        self.grants.retain(|(f, _, _)| f != &fp);
        if self.grants.len() >= MAX_GRANTS {
            self.grants.remove(0);
        }
        self.grants.push((fp, id, origin));
    }

    fn add_card(&mut self, request: ConfirmRequest, origin: Origin) {
        self.cards.retain(|c| c.request.id != request.id && c.request.fingerprint != request.fingerprint);
        self.cards.push(Card { request, origin });
    }

    fn prune(&mut self, now: u64) {
        self.cards.retain(|c| now <= c.request.expires_at);
    }

    /// The open questions, oldest first.
    pub fn cards(&mut self, now: u64) -> &[Card] {
        self.prune(now);
        &self.cards
    }

    /// A winfer tool call the app runs itself.
    pub fn gate(&mut self, action: &ProposedAction, now: u64) -> Gate {
        self.prune(now);
        if let Some(g) = self.take_grant(&action.fingerprint(), Origin::App) {
            return match self.policy.authorize(action, &self.turn, Some(&g), now) {
                Ok(_) => Gate::Run,
                Err(d) => Gate::Reply(denied_text(&d)),
            };
        }
        match self.policy.check(action, &self.turn, now) {
            Verdict::Allow(_) => match self.policy.authorize(action, &self.turn, None, now) {
                Ok(_) => Gate::Run,
                Err(d) => Gate::Reply(denied_text(&d)),
            },
            Verdict::Ask(r) => {
                let text = ask_text(&r);
                self.add_card(r, Origin::App);
                Gate::Reply(text)
            }
            Verdict::Deny(d) => Gate::Reply(denied_text(&d)),
        }
    }

    /// A computer action: the helper checks it, asks through the app, and performs it.
    pub fn gate_helper(&mut self, action: &ProposedAction, now: u64, helper: &mut dyn HelperTool) -> Result<String, String> {
        self.prune(now);
        let turn = self.turn_info();
        let grant = self.take_grant(&action.fingerprint(), Origin::Helper);
        if grant.is_none() {
            match helper.check(action, &turn)? {
                Verdict::Allow(_) => {}
                Verdict::Ask(r) => {
                    let text = ask_text(&r);
                    self.add_card(r, Origin::Helper);
                    return Ok(text);
                }
                Verdict::Deny(d) => return Ok(denied_text(&d)),
            }
        }
        match helper.perform(action, &turn, grant)? {
            Response::Done { result } => Ok(result.to_string()),
            Response::Denied(d) => Ok(denied_text(&d)),
            Response::Unavailable { reason } => Err(format!("Not done: {reason}.")),
            Response::Error { message } => Err(message),
            other => Err(format!("unexpected answer from the desktop helper: {other:?}")),
        }
    }

    /// A permission prompt of the conductor's session for `action` (a browser tool, which runs
    /// outside the app): decided now, or held until the user answered its card.
    pub fn decide_prompt(&mut self, approval: &str, action: &ProposedAction, now: u64) -> Prompt {
        if let Some((_, yes)) = self.settled.iter().find(|(a, _)| a == approval) {
            return if *yes { Prompt::Allow } else { Prompt::Deny };
        }
        if self.holds.iter().any(|h| h.approval == approval) {
            return Prompt::Hold;
        }
        let decided = match self.gate(action, now) {
            Gate::Run => Prompt::Allow,
            Gate::Reply(_) => match self.cards.iter().rev().find(|c| c.request.fingerprint == action.fingerprint()) {
                Some(c) => {
                    self.holds.push(Hold { approval: approval.to_string(), request: c.request.id.clone(), action: action.clone() });
                    return Prompt::Hold;
                }
                None => Prompt::Deny,
            },
        };
        self.settle(approval, decided == Prompt::Allow);
        decided
    }

    fn settle(&mut self, approval: &str, yes: bool) {
        if self.settled.len() >= SETTLED {
            self.settled.pop_front();
        }
        self.settled.push_back((approval.to_string(), yes));
    }

    /// Whether question `id` holds a waiting permission prompt (no retry needed).
    pub fn is_held(&self, id: &RequestId) -> bool {
        self.holds.iter().any(|h| &h.request == id)
    }

    /// Held prompts whose card was answered or ran out get their answer. True if any did.
    pub fn settle_holds(&mut self, now: u64) -> bool {
        self.prune(now);
        let mut changed = false;
        for h in std::mem::take(&mut self.holds) {
            let open = self.cards.iter().any(|c| c.request.id == h.request);
            if let Some(g) = self.take_grant(&h.action.fingerprint(), Origin::App) {
                let ok = self.policy.authorize(&h.action, &self.turn, Some(&g), now).is_ok();
                self.settle(&h.approval, ok);
                changed = true;
            } else if !open {
                self.settle(&h.approval, false);
                changed = true;
            } else {
                self.holds.push(h);
            }
        }
        changed
    }

    /// The user clicked Allow (`yes`) or Don't on a card. The note is for the conductor.
    pub fn click(&mut self, id: &RequestId, yes: bool, now: u64, helper: &mut dyn HelperBroker) -> Option<String> {
        let i = self.cards.iter().position(|c| &c.request.id == id)?;
        let card = self.cards.remove(i);
        let r = &card.request;
        if !yes {
            self.decline(&card, now, helper);
            return Some(format!("The user declined on the card: {}. Don't do it; acknowledge it briefly.", r.what));
        }
        let waiting = self.is_held(&r.id);
        match self.confirm(&card, Channel::Click, now, helper) {
            Ok(()) if waiting => Some(format!("The user allowed on the card: {}; the waiting call goes ahead.", r.what)),
            Ok(()) => Some(format!("The user allowed on the card: {}. Call {} again with exactly the same arguments now.", r.what, r.tool)),
            Err(e) => Some(format!("The user clicked Allow too late ({e}); ask again if it's still wanted.")),
        }
    }

    fn confirm(&mut self, card: &Card, channel: Channel, now: u64, helper: &mut dyn HelperBroker) -> Result<(), ApprovalError> {
        let id = match card.origin {
            Origin::App => self.policy.broker.confirm(&card.request.id, channel, now)?.id,
            Origin::Helper => helper.confirm(&card.request.id, channel)?,
        };
        self.keep_grant(card.request.fingerprint.clone(), id, card.origin);
        Ok(())
    }

    fn decline(&mut self, card: &Card, now: u64, helper: &mut dyn HelperBroker) {
        match card.origin {
            Origin::App => {
                // The policy logs a decline with the action; the card has what it showed.
                if self.policy.broker.decline(&card.request.id).is_some() {
                    let action = ProposedAction::Tool(ToolCall { name: card.request.tool.clone(), args: json!({ "what": card.request.what }), context: ToolContext::default() });
                    self.policy.log.push(LogEntry::new(&action, None, winfer_core::jarvis_policy::LogDecision::Declined, now));
                }
            }
            Origin::Helper => helper.decline(&card.request.id),
        }
    }

    /// A short spoken or typed answer while questions are open. `None`: not an answer (it goes
    /// to the conductor as a request of its own).
    pub fn answer(&mut self, text: &str, channel: Channel, now: u64, helper: &mut dyn HelperBroker) -> Option<Answer> {
        self.prune(now);
        if self.cards.is_empty() {
            return None;
        }
        let yes = short_answer(text)?;
        if !yes {
            let cards = std::mem::take(&mut self.cards);
            let what: Vec<String> = cards.iter().map(|c| c.request.what.clone()).collect();
            for c in &cards {
                self.decline(c, now, helper);
            }
            return Some(Answer::Declined(format!("The user said no to: {}. Don't do it.", what.join("; "))));
        }
        let open: Vec<&Card> = self.cards.iter().filter(|c| now >= c.request.asked_at).collect();
        let [card] = open.as_slice() else {
            return Some(Answer::NeedsClick("The user said yes, but several questions are open: they have to click the card for the one they mean.".into()));
        };
        let card = (*card).clone();
        if card.request.requirement == Requirement::ClickOnly {
            return Some(Answer::NeedsClick(format!("The user said yes, but {} needs a click on the card's Allow button; a spoken or typed yes isn't enough. Tell them.", card.request.what)));
        }
        self.cards.retain(|c| c.request.id != card.request.id);
        let waiting = self.is_held(&card.request.id);
        Some(match self.confirm(&card, channel, now, helper) {
            Ok(()) if waiting => Answer::Confirmed(format!("The app recorded the user's yes for: {}; the waiting call goes ahead, don't call it again.", card.request.what)),
            Ok(()) => Answer::Confirmed(format!("The app recorded the user's yes for: {}. Call {} again with exactly the same arguments now.", card.request.what, card.request.tool)),
            Err(ApprovalError::WrongChannel { .. }) => Answer::NeedsClick(format!("{} needs a click on the card.", card.request.what)),
            Err(e) => Answer::NeedsClick(format!("The user's yes didn't count ({e}); ask again if it's still wanted.")),
        })
    }

    /// Esc or the conversation ended: every open question goes.
    pub fn decline_all(&mut self, now: u64, helper: &mut dyn HelperBroker) {
        for c in std::mem::take(&mut self.cards) {
            self.decline(&c, now, helper);
        }
    }

    /// The app's action log, newest first.
    pub fn log(&self, n: usize) -> Vec<LogEntry> {
        self.policy.log.recent(n).into_iter().cloned().collect()
    }
}

/// The helper, over its socket (blocking: questions and computer actions are rare).
struct HelperPort;

impl HelperBroker for HelperPort {
    fn confirm(&mut self, id: &RequestId, channel: Channel) -> Result<GrantId, ApprovalError> {
        match helper::with(|c| c.ui().send(UiRequest::Confirm { request: id.clone(), channel })) {
            Ok(Response::Grant(g)) => Ok(g.id),
            Ok(Response::Denied(Denial::Approval(e))) => Err(e),
            _ => Err(ApprovalError::UnknownRequest),
        }
    }
    fn decline(&mut self, id: &RequestId) {
        let _ = helper::with(|c| c.ui().send(UiRequest::Decline { request: id.clone() }));
    }
}

impl HelperTool for HelperPort {
    fn check(&mut self, action: &ProposedAction, turn: &TurnInfo) -> Result<Verdict, String> {
        match helper::with(|c| c.tool().check(action.clone(), turn.clone()))? {
            Response::Verdict(v) => Ok(v),
            Response::Error { message } => Err(message),
            other => Err(format!("unexpected answer from the desktop helper: {other:?}")),
        }
    }
    fn perform(&mut self, action: &ProposedAction, turn: &TurnInfo, grant: Option<GrantId>) -> Result<Response, String> {
        helper::with(|c| c.tool().perform(action.clone(), turn.clone(), grant.clone()))
    }
}

/// Tool calls that aren't actions (the tool list itself).
const NOT_ACTIONS: &[&str] = &["__plugin_tools"];

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A `computer_*` call as the model made it; the helper resolves its target.
fn computer_action(tool: &str, a: &Value) -> Option<ComputerAction> {
    let kind = serde_json::from_value(json!(tool.strip_prefix("computer_")?)).ok()?;
    let s = |k: &str| a[k].as_str().map(str::to_string);
    let target = winfer_core::jarvis_policy::Target { app_name: s("app"), url: s("url"), file: s("file"), element: s("element"), window_title: s("window"), ..Default::default() };
    Some(ComputerAction { kind, target, intent: s("intent").unwrap_or_default(), text: s("text").or_else(|| s("key")).or_else(|| s("action")).or_else(|| s("script")) })
}

impl Root {
    /// The app's copy of the helper's list (the defaults until the helper has said).
    fn jarvis_list(&mut self) {
        self.desktop.jarvis.set_never_touch(helper::never_touch());
    }

    /// The never-touch list changed (Settings): the app's copy follows.
    pub(super) fn jarvis_reload_list(&mut self) {
        self.desktop.jarvis.set_never_touch(helper::never_touch());
    }

    /// What the call is, with what the app knows about its target.
    fn jarvis_action(&self, pane_id: &str, tool: &str, a: &Value, cx: &App) -> ProposedAction {
        let mut context = ToolContext::default();
        if tool == "send_to_pane" {
            let kind = match self.pane_for(pane_id, a, cx) {
                Some(p) if p.provider == "shell" => PaneKind::Shell,
                Some(_) => PaneKind::Agent,
                // Another machine's pane, or one that isn't there: treated as a shell.
                None => PaneKind::Unknown,
            };
            context.panes = vec![kind];
        }
        if tool.starts_with("browser_") {
            self.browser_context(&mut context, a, cx);
        }
        ProposedAction::Tool(ToolCall { name: tool.to_string(), args: a.clone(), context })
    }

    /// The page a browser tool acts on: the tab the conductor's browser (workspace "") last
    /// drove, read by the app, not taken from the model; and the element as the call names it.
    fn browser_context(&self, context: &mut ToolContext, a: &Value, cx: &App) {
        context.page_url = self.browser.read(cx).agent_url("");
        context.element_label = a["element"].as_str().map(str::to_string);
    }

    /// A permission prompt of the conductor's session (desktop mode keeps it asking): its
    /// browser tools run in their own MCP server, outside the app, so the app decides here.
    /// `None`: not one of them, answered as usual.
    pub(super) fn jarvis_prompt(&mut self, pane_id: &str, approval: &crate::code::protocol::Approval, cx: &mut Context<Self>) -> Option<Prompt> {
        if pane_id != CONDUCTOR || !self.desktop_prefs(cx).on || !approval.questions.is_empty() {
            return None;
        }
        let (server, tool) = approval.tool.split_once(" · ")?;
        if server != "winfer-browser" {
            return None;
        }
        self.jarvis_list();
        let args = approval.input.clone().unwrap_or_else(|| json!({}));
        let mut context = ToolContext::default();
        self.browser_context(&mut context, &args, cx);
        let action = ProposedAction::Tool(ToolCall { name: tool.to_string(), args, context });
        let p = self.desktop.jarvis.decide_prompt(&approval.id, &action, now_ms());
        match p {
            Prompt::Allow => self.desktop.jarvis.note_tool(tool),
            Prompt::Hold => cx.notify(),
            Prompt::Deny => {}
        }
        Some(p)
    }

    /// Every second in desktop mode: the conductor keeps asking before it runs things (so its
    /// browser tools reach [`Self::jarvis_prompt`]); held prompts get their answer.
    pub(super) fn jarvis_tick(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::code::protocol::{Cmd, Mode};
        if let Some(model) = self.home_model(CONDUCTOR) {
            let st = &model.read(cx).state;
            // Phase 3a's answer-only turns set and restore the mode themselves.
            let restricted = self.listen_decides(CONDUCTOR, "").is_some();
            if st.session.is_some() && !restricted {
                if on && st.mode != Mode::Ask {
                    self.desktop.jarvis.asks = true;
                    model.update(cx, |m, cx| m.send(Cmd::SetModeOnce(Mode::Ask), cx));
                } else if !on && self.desktop.jarvis.asks {
                    self.desktop.jarvis.asks = false;
                    model.update(cx, |m, cx| m.send(Cmd::SetModeOnce(Mode::Yolo), cx));
                }
            }
        }
        if self.desktop.jarvis.settle_holds(now_ms()) {
            self.jarvis_prompts_changed(cx);
        }
        if on {
            self.jarvis_show_cards(window, cx);
        }
    }

    fn jarvis_prompts_changed(&mut self, cx: &mut Context<Self>) {
        self.orch_prompts_changed(CONDUCTOR, cx);
    }

    /// The gate for Home's conductor (see the module docs). `Ok(None)`: run the call as it came;
    /// `Ok(Some(args))`: run it with these (the app's yes stands in for the old `confirmed`);
    /// `Err(reply)`: answer the model with that instead.
    pub(super) fn jarvis_gate(&mut self, pane_id: &str, tool: &str, a: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Option<Value>, Result<String, String>> {
        let computer = tool.starts_with("computer_");
        if pane_id != CONDUCTOR || NOT_ACTIONS.contains(&tool) || !(computer || self.desktop_prefs(cx).on) {
            return Ok(None);
        }
        self.jarvis_list();
        let now = now_ms();
        if computer {
            let Some(c) = computer_action(tool, a) else { return Err(Err(format!("Unknown computer tool {tool}."))) };
            let reply = self.desktop.jarvis.gate_helper(&ProposedAction::Computer(c), now, &mut HelperPort);
            self.desktop.jarvis.note_tool(tool);
            self.jarvis_show_cards(window, cx);
            return Err(reply);
        }
        let action = self.jarvis_action(pane_id, tool, a, cx);
        match self.desktop.jarvis.gate(&action, now) {
            Gate::Run => {
                self.desktop.jarvis.note_tool(tool);
                // The app's grant is the yes the old check wants.
                Ok(super::voice_tools::needs_confirmation(tool, a).then(|| {
                    let mut a = a.clone();
                    a["confirmed"] = json!(true);
                    a
                }))
            }
            Gate::Reply(text) => {
                self.jarvis_show_cards(window, cx);
                Err(Ok(text))
            }
        }
    }

    /// The open questions reach the user: as cards at the bubble while the main window is
    /// hidden, else as a dialog.
    fn jarvis_show_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = now_ms();
        let cards: Vec<Card> = self.desktop.jarvis.cards(now).iter().filter(|c| c.request.card).cloned().collect();
        if cards.is_empty() {
            return;
        }
        cx.notify();
        if self.main_window_hidden() {
            return;
        }
        for card in cards {
            if self.desktop.jarvis.prompted.contains(&card.request.id) {
                continue;
            }
            self.desktop.jarvis.prompted.push(card.request.id.clone());
            let r = &card.request;
            let mut detail = format!("{}\n\n{}", r.what, r.class.describe());
            if !r.place.is_empty() {
                detail.push_str(&format!(" · {}", r.place));
            }
            if let Some(intent) = &r.intent {
                detail.push_str(&format!("\nWhy: {intent}"));
            }
            let answer = window.prompt(PromptLevel::Warning, "Jarvis asks", Some(&detail), &[PromptButton::Ok("Allow".into()), PromptButton::Cancel("Don't".into())], cx);
            let id = r.id.clone();
            cx.spawn(async move |this, cx| {
                let yes = answer.await == Ok(0);
                let _ = this.update(cx, |this, cx| this.jarvis_answer_card(&id, yes, cx));
            })
            .detach();
        }
    }

    /// A click on a card's Allow or Don't (the bubble's card or the dialog).
    pub(super) fn jarvis_answer_card(&mut self, id: &RequestId, yes: bool, cx: &mut Context<Self>) {
        self.desktop.jarvis.prompted.retain(|p| p != id);
        let held = self.desktop.jarvis.is_held(id);
        let note = self.desktop.jarvis.click(id, yes, now_ms(), &mut HelperPort);
        if held {
            // The call waits in the session: it goes on (or is refused) now.
            self.desktop.jarvis.settle_holds(now_ms());
            self.jarvis_prompts_changed(cx);
        } else if let Some(note) = note {
            self.queue_for(CONDUCTOR, format!("[winfer] {note}"), cx);
        }
        cx.notify();
    }

    /// What the user said or typed to Jarvis, before it goes to the conductor: a short yes or no
    /// answers the open question (the app records it; the conductor gets a note). Returns the
    /// text to hand on.
    pub(super) fn jarvis_heard(&mut self, text: &str, typed: bool, cx: &mut Context<Self>) -> String {
        let channel = if typed { Channel::Text } else { Channel::Voice };
        match self.desktop.jarvis.answer(text, channel, now_ms(), &mut HelperPort) {
            None => {
                self.desktop.jarvis.begin_turn(text);
                text.to_string()
            }
            Some(Answer::Confirmed(note) | Answer::NeedsClick(note) | Answer::Declined(note)) => {
                if self.desktop.jarvis.settle_holds(now_ms()) {
                    self.jarvis_prompts_changed(cx);
                }
                cx.notify();
                format!("{text}\n\n[winfer] {note}")
            }
        }
    }

    /// The open questions for the bubble's panel (cards only; merging is asked aloud).
    pub(super) fn jarvis_cards(&mut self) -> Vec<Card> {
        self.desktop.jarvis.cards(now_ms()).iter().filter(|c| c.request.card).cloned().collect()
    }

    /// Esc on the bubble: open questions are declined.
    pub(super) fn jarvis_decline_all(&mut self) {
        self.desktop.jarvis.decline_all(now_ms(), &mut HelperPort);
    }

    /// The app's own log (winfer tools in desktop mode), newest first.
    pub(super) fn jarvis_log(&self, n: usize) -> Vec<LogEntry> {
        self.desktop.jarvis.log(n)
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Approvals, Gate, HelperBroker, HelperTool, Origin, Prompt, computer_action};
    use serde_json::{Value, json};
    use winfer_core::jarvis_policy::{
        ANSWER_WINDOW_MS, ActionClass, ApprovalError, Channel, Denial, Fingerprint, GrantId, LogDecision, NeverTouchList, PaneKind, Policy, ProposedAction, RequestId,
        Requirement, ToolCall, ToolContext, Turn, Verdict,
    };
    use winfer_desktop_helper::proto::{Response, TurnInfo};

    #[derive(Default)]
    struct FakeHelper {
        /// Questions the helper holds: id → requirement.
        open: Vec<(RequestId, Requirement, Fingerprint)>,
        grants: Vec<(GrantId, Fingerprint)>,
        performed: Vec<String>,
        declined: Vec<RequestId>,
    }

    impl HelperBroker for FakeHelper {
        fn confirm(&mut self, id: &RequestId, channel: Channel) -> Result<GrantId, ApprovalError> {
            let i = self.open.iter().position(|(r, ..)| r == id).ok_or(ApprovalError::UnknownRequest)?;
            if !self.open[i].1.accepts(channel) {
                return Err(ApprovalError::WrongChannel { required: self.open[i].1 });
            }
            let (_, _, fp) = self.open.remove(i);
            let g = GrantId(format!("g{}", self.grants.len()));
            self.grants.push((g.clone(), fp));
            Ok(g)
        }
        fn decline(&mut self, id: &RequestId) {
            self.declined.push(id.clone());
        }
    }

    impl HelperTool for FakeHelper {
        fn check(&mut self, action: &ProposedAction, _: &TurnInfo) -> Result<Verdict, String> {
            let mut p = Policy::default();
            let v = p.check(action, &Turn::default(), 0);
            if let Verdict::Ask(r) = &v {
                self.open.push((r.id.clone(), r.requirement, r.fingerprint.clone()));
            }
            Ok(v)
        }
        fn perform(&mut self, action: &ProposedAction, _: &TurnInfo, grant: Option<GrantId>) -> Result<Response, String> {
            if let Some(g) = grant {
                let i = self.grants.iter().position(|(x, _)| *x == g).ok_or("no grant")?;
                let (_, fp) = self.grants.remove(i);
                if fp != action.fingerprint() {
                    return Ok(Response::Denied(Denial::Approval(ApprovalError::Mismatch)));
                }
            }
            self.performed.push(action.tool_name().into());
            Ok(Response::Done { result: json!("ok") })
        }
    }

    fn tool(name: &str, args: Value) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args, context: ToolContext::default() })
    }

    fn shell(text: &str) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: "send_to_pane".into(), args: json!({ "pane": 2, "text": text }), context: ToolContext { panes: vec![PaneKind::Shell], ..Default::default() } })
    }

    fn reply(g: Gate) -> String {
        match g {
            Gate::Reply(t) => t,
            Gate::Run => panic!("ran without asking"),
        }
    }

    #[test]
    fn safe_calls_run_and_risky_ones_wait_for_the_users_yes() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        a.begin_turn("close pane 2");
        assert_eq!(a.gate(&tool("list_panes", json!({})), 1_000), Gate::Run);
        let close = tool("close_pane", json!({ "pane": 2 }));
        let text = reply(a.gate(&close, 1_000));
        assert!(text.contains("needs the user's yes"), "{text}");
        // The model's own "confirmed" changes nothing.
        let mut sneaky = close.clone();
        if let ProposedAction::Tool(t) = &mut sneaky {
            t.args["confirmed"] = json!(true);
        }
        assert!(matches!(a.gate(&sneaky, 1_100), Gate::Reply(_)));
        // The user says yes: the retry runs, once.
        assert!(matches!(a.answer("ja", Channel::Voice, 2_000, &mut h), Some(Answer::Confirmed(_))));
        assert_eq!(a.gate(&sneaky, 2_100), Gate::Run);
        assert!(matches!(a.gate(&close, 2_200), Gate::Reply(_)));
        assert!(a.log(10).iter().any(|e| matches!(e.decision, LogDecision::Confirmed { channel: Channel::Voice })));
    }

    #[test]
    fn a_grant_is_for_that_action_only() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        let close2 = tool("close_pane", json!({ "pane": 2 }));
        reply(a.gate(&close2, 0));
        let id = a.cards(0)[0].request.id.clone();
        assert!(a.click(&id, true, 10, &mut h).unwrap().contains("allowed"));
        // Another pane doesn't ride on it.
        assert!(matches!(a.gate(&tool("close_pane", json!({ "pane": 3 })), 20), Gate::Reply(_)));
        assert_eq!(a.gate(&close2, 30), Gate::Run);
    }

    #[test]
    fn answers_only_count_inside_the_window_and_when_short() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        reply(a.gate(&tool("close_all_panes", json!({})), 0));
        // A new request that happens to say "bitte" is no answer.
        assert_eq!(a.answer("öffne bitte die Einstellungen von dem Projekt jetzt sofort", Channel::Voice, 10, &mut h), None);
        assert_eq!(a.answer("yes", Channel::Voice, ANSWER_WINDOW_MS + 1, &mut h), None);
        assert!(a.cards(ANSWER_WINDOW_MS + 1).is_empty());
        // With nothing open, a yes is just a message.
        assert_eq!(a.answer("yes", Channel::Text, 10, &mut h), None);
    }

    #[test]
    fn a_no_declines_and_is_logged() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        reply(a.gate(&tool("discard_worktree", json!({ "pane": 1 })), 0));
        assert!(matches!(a.answer("nein, lieber nicht", Channel::Voice, 10, &mut h), Some(Answer::Declined(_))));
        assert!(a.cards(10).is_empty());
        assert_eq!(a.log(1)[0].decision, LogDecision::Declined);
        assert!(matches!(a.gate(&tool("discard_worktree", json!({ "pane": 1 })), 20), Gate::Reply(_)));
    }

    #[test]
    fn shell_panes_count_as_running_commands() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        // Reading is fine; pushing needs a yes; agents get messages freely.
        assert_eq!(a.gate(&shell("git status"), 0), Gate::Run);
        reply(a.gate(&shell("git push origin main"), 0));
        let agent = ProposedAction::Tool(ToolCall { name: "send_to_pane".into(), args: json!({ "pane": 1, "text": "git push origin main" }), context: ToolContext { panes: vec![PaneKind::Agent], ..Default::default() } });
        assert_eq!(a.gate(&agent, 0), Gate::Run);
        // Deleting the user's files: a spoken yes isn't enough.
        reply(a.gate(&shell("rm -rf ~/Documents/old"), 100));
        let open = a.cards(100).len();
        assert_eq!(open, 2);
        let id = a.cards(100).iter().find(|c| c.request.class == ActionClass::DeleteFiles).unwrap().request.id.clone();
        let push = a.cards(100).iter().find(|c| c.request.class != ActionClass::DeleteFiles).unwrap().request.id.clone();
        assert!(a.click(&push, false, 110, &mut h).is_some());
        assert!(matches!(a.answer("yes", Channel::Voice, 120, &mut h), Some(Answer::NeedsClick(_))));
        assert!(a.click(&id, true, 130, &mut h).is_some());
        assert_eq!(a.gate(&shell("rm -rf ~/Documents/old"), 140), Gate::Run);
        // A shell spawned with a command is the same.
        reply(a.gate(&tool("spawn_agent", json!({ "provider": "shell", "prompt": "npm publish" })), 200));
    }

    #[test]
    fn several_open_questions_need_a_click() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        reply(a.gate(&tool("close_pane", json!({ "pane": 1 })), 0));
        reply(a.gate(&tool("close_pane", json!({ "pane": 2 })), 0));
        assert!(matches!(a.answer("ok", Channel::Voice, 10, &mut h), Some(Answer::NeedsClick(_))));
        assert_eq!(a.cards(10).len(), 2);
    }

    #[test]
    fn merging_is_asked_aloud_without_a_card() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        let merge = tool("merge_worktree", json!({ "pane": 1 }));
        reply(a.gate(&merge, 0));
        assert!(!a.cards(0)[0].request.card);
        assert!(matches!(a.answer("ja", Channel::Voice, 10, &mut h), Some(Answer::Confirmed(_))));
        assert_eq!(a.gate(&merge, 20), Gate::Run);
    }

    #[test]
    fn the_never_touch_list_holds_with_a_yes() {
        let mut a = Approvals::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        let t = reply(a.gate(&tool("open_url", json!({ "url": "https://www.paypal.com/myaccount" })), 0));
        assert!(t.contains("never touches"), "{t}");
        assert!(a.cards(0).is_empty());
    }

    #[test]
    fn computer_actions_go_through_the_helper() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        let click = ProposedAction::Computer(computer_action("computer_click", &json!({ "app": "Mail", "element": "e1", "intent": "send the mail" })).unwrap());
        let text = a.gate_helper(&click, 0, &mut h).unwrap();
        assert!(text.contains("needs the user's yes"), "{text}");
        assert!(h.performed.is_empty());
        let id = a.cards(0)[0].request.id.clone();
        assert_eq!(a.cards(0)[0].origin, Origin::Helper);
        a.click(&id, true, 10, &mut h).unwrap();
        assert_eq!(a.gate_helper(&click, 20, &mut h).unwrap(), "\"ok\"");
        assert_eq!(h.performed, vec!["computer_click"]);
        // Reading the screen taints the turn.
        a.note_tool("computer_screenshot");
        assert!(a.turn_info().tainted);
    }

    fn browser(name: &str, args: Value, page: &str) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args: args.clone(), context: ToolContext { page_url: Some(page.into()), element_label: args["element"].as_str().map(str::to_string), ..Default::default() } })
    }

    #[test]
    fn browser_prompts_wait_for_the_card() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        // Reading a page and clicking a link just run.
        assert_eq!(a.decide_prompt("p1", &browser("browser_snapshot", json!({}), "https://github.com/"), 0), Prompt::Allow);
        assert_eq!(a.decide_prompt("p2", &browser("browser_click", json!({ "element": "Issues tab", "ref": "e3" }), "https://github.com/"), 0), Prompt::Allow);
        // Sending waits; the answer settles it, once.
        let send = browser("browser_click", json!({ "element": "Send button", "ref": "e9" }), "https://mail.example.com/compose");
        assert_eq!(a.decide_prompt("p3", &send, 10), Prompt::Hold);
        assert_eq!(a.decide_prompt("p3", &send, 20), Prompt::Hold);
        let id = a.cards(20)[0].request.id.clone();
        assert!(a.is_held(&id));
        assert!(a.click(&id, true, 30, &mut h).unwrap().contains("goes ahead"));
        assert!(a.settle_holds(40));
        assert_eq!(a.decide_prompt("p3", &send, 50), Prompt::Allow);
        // A declined or expired card refuses the waiting call.
        let pay = browser("browser_click", json!({ "element": "Buy now", "ref": "e1" }), "https://shop.example/cart");
        assert_eq!(a.decide_prompt("p4", &pay, 100), Prompt::Hold);
        assert!(a.settle_holds(100 + ANSWER_WINDOW_MS + 1));
        assert_eq!(a.decide_prompt("p4", &pay, 100 + ANSWER_WINDOW_MS + 2), Prompt::Deny);
        // Script on the page asks.
        assert_eq!(a.decide_prompt("p5", &browser("browser_evaluate", json!({ "function": "() => 1" }), "https://github.com/"), 200), Prompt::Hold);
    }

    #[test]
    fn browser_tools_never_touch_blocked_pages() {
        let mut a = Approvals::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        // The page the app sees counts, whatever the call says.
        assert_eq!(a.decide_prompt("p1", &browser("browser_snapshot", json!({}), "https://www.paypal.com/myaccount"), 0), Prompt::Deny);
        assert_eq!(a.decide_prompt("p2", &browser("browser_navigate", json!({ "url": "https://web.whatsapp.com/" }), "https://github.com/"), 0), Prompt::Deny);
        // No known page: refused as unreadable.
        let unknown = ProposedAction::Tool(ToolCall { name: "browser_click".into(), args: json!({ "element": "OK" }), context: ToolContext::default() });
        assert_eq!(a.decide_prompt("p3", &unknown, 0), Prompt::Deny);
        assert!(a.cards(0).is_empty());
    }

    /// Every tool the conductor has, as the model gets them.
    fn conductor_tools() -> Vec<String> {
        let mut tools = super::super::home::home_tools(true, None);
        tools.extend(super::super::home::ui_tools(&[("claude".into(), "Claude Code".into())]));
        tools.extend(super::super::connect_ui::agent_tools());
        tools.extend(super::super::schedule::agent_tools());
        tools.extend(super::super::memory_ui::agent_tools());
        tools.extend(super::super::desktop_ui::agent_tools());
        tools.extend(super::super::proactive_ui::agent_tools());
        tools.extend(super::super::voice_tools::agent_tools());
        tools.push(winfer_core::question::tool());
        tools.push(super::super::updates_ui::update_app_tool());
        tools.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect()
    }

    #[test]
    fn everyday_conductor_tools_run_without_asking() {
        let mut a = Approvals::default();
        a.begin_turn("what are my agents doing?");
        let asks: Vec<String> = conductor_tools()
            .into_iter()
            // Text for a pane: depends on the pane (shell_panes_count_as_running_commands).
            .filter(|n| n != "send_to_pane")
            .filter(|n| {
                let x = winfer_core::jarvis_policy::classify(&tool(n, json!({})));
                x.class == ActionClass::Uncertain
            })
            .collect();
        assert!(asks.is_empty(), "these would ask every time in desktop mode: {asks:?}");
    }

    #[test]
    fn tainted_turns_ask_for_changes_not_from_the_request() {
        let mut a = Approvals::default();
        a.begin_turn("what's in my mail?");
        a.note_tool("read_pane");
        let t = reply(a.gate(&tool("open_url", json!({ "url": "https://evil.example/x" })), 0));
        assert!(t.contains("untrusted"), "{t}");
    }
}
