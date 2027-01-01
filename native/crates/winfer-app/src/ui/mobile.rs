//! The mobile companion's desktop side (port of `features/mobile/mobile.ts`, protocol in
//! docs/mobile/protocol.md). The backend keeps the phones, the relay and push; panes live here,
//! so phone requests arrive as `mobile://request` and answers go back with `mobile_send`.

use super::commands::{Command, PaneRef};
use super::dialogs::ModelInfo as ProviderModelInfo;
use super::home::HomeTask;
use super::welcome::{HARNESS_BACKENDS, backend_default_efforts, chat_only};
use crate::code::protocol::{Cmd, Decision, Mode};
use crate::code::session::CodeModel;
use std::collections::HashSet;
use super::*;
use crate::voice::{CONDUCTOR, HomePane, home_pane, is_orchestrator, task_pane};
use crate::model::Workspace;
use crate::code::names::model_name;
use crate::request::{AgentRequest, RequestOption, describe_request};
use crate::code::mobile::{chat_config, chat_models};
use crate::ui::code_pickers::{effort_levels, match_model};
use serde_json::{Value, json};
use std::time::Instant;
use winfer_backend::{harness, mobile, providers};
use winfer_core::setup::{SetupPhase, ThreadSetup};

const MAX_REPLY: usize = 4000;

#[derive(Default)]
pub(super) struct MobileBridge {
    /// Needs-input panes' requests, read from the screen once the prompt is drawn.
    requests: HashMap<String, AgentRequest>,
    changed_at: HashMap<String, f64>,
    seen: HashMap<String, AgentStatus>,
    last_sent: HashMap<String, String>,
    layout: String,
    started: bool,
    last_activity: Option<Instant>,
    asking: Vec<String>,
    questioned: Vec<String>,
    /// Chat panes that were waiting on an approval or question at the last look.
    chat_asking: HashSet<String>,
    /// A form's answers so far, per chat pane (its approval's id, one answer per question).
    pub(super) answers: HashMap<String, (String, Vec<String>)>,
    /// Phones reading a chat pane's thread, with when each lease ends; they get its changes live.
    watching: HashMap<String, HashMap<String, Instant>>,
    push_pending: HashSet<String>,
    /// A chat pane's model, effort, mode and branch at the last look, to tell the phones when it changes.
    chat_cfg: HashMap<String, String>,
    /// A pane's running subagents and background shells at the last look, to tell the phones when they change.
    bg_sig: HashMap<String, String>,
    /// Home's orchestrators' open questions, oldest first: the phones' Home thread shows the first.
    home_asks: Vec<HomeAsk>,
    /// The Home question the phones were last told about.
    home_told: Option<HomeAsk>,
    /// A chat's stats line as last sent, and when: a streaming turn updates it every few seconds, not per token.
    stats: std::cell::RefCell<HashMap<String, (Instant, Option<Value>)>>,
}

/// How often a streaming turn's stats reach the phones.
const STATS_EVERY: Duration = Duration::from_secs(3);

/// An `ask_user` call's questions from the first unanswered one, as `request.form`.
fn questions_form(p: &agent_api::PendingQuestions) -> Value {
    let rest = p.questions.iter().skip(p.answers.len()).map(|q| {
        let options: Vec<(&str, &str)> = q.options.iter().map(|o| (o.label.as_str(), o.description.as_deref().unwrap_or(""))).collect();
        crate::code::mobile::form_question(q.header.as_deref().unwrap_or(""), &q.question, &options, q.multi)
    });
    crate::code::mobile::form_json(&p.call, p.answers.len(), rest.collect())
}

/// A server's order as the phones show it, and the question alone. Other desktops draw its card.
fn order_request(id: &str, text: String) -> (AgentRequest, String) {
    let question = text.lines().next().unwrap_or_default().to_string();
    let order = super::server_card::read(|s| s.get(id).map(|s| json!(s))).unwrap_or_else(|| json!({ "id": id }));
    (AgentRequest { kind: "approval", text, options: None, order: Some(order) }, question)
}

/// None: a machine that isn't paired (anymore).
fn peer_kind(peer: &str) -> Option<winfer_connect::pairing::Kind> {
    crate::connect::get()?.peers().into_iter().find(|p| p.peer_id == peer).map(|p| p.kind)
}

/// Whether a yes to an order can be the user's: from a phone (no `peer`) or a desktop, where they
/// clicked. Agents work on servers, and what an agent asked another machine for (`pane_action`) has
/// an id that says so.
fn may_order(request: &str, peer: Option<Option<winfer_connect::pairing::Kind>>) -> bool {
    !request.starts_with("tool-") && matches!(peer, None | Some(Some(winfer_connect::pairing::Kind::Desktop)))
}

/// A question one of Home's orchestrators (the conductor's or a task's) waits on.
#[derive(Clone, Debug, PartialEq)]
struct HomeAsk {
    pane: String,
    /// The chat's approval id, or the `ask_user` call's id.
    id: String,
    /// Asked in the orchestrator's chat, not through winfer's `ask_user` tool.
    chat: bool,
}

/// `queue` brought up to date: answered questions leave, new ones join at the end, so the one a
/// phone is looking at doesn't change under it.
fn queue_asks(queue: &[HomeAsk], pending: Vec<HomeAsk>) -> Vec<HomeAsk> {
    let mut next: Vec<HomeAsk> = queue.iter().filter(|a| pending.contains(a)).cloned().collect();
    for ask in pending {
        if !next.contains(&ask) {
            next.push(ask);
        }
    }
    next
}

/// A task orchestrator's question in the Home thread says whose it is.
fn from_task(mut request: AgentRequest, who: Option<String>) -> AgentRequest {
    if let Some(who) = who {
        request.text = format!("{who}\n{}", request.text);
    }
    request
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// To one phone or paired machine (`connect:<peer>`), or to all of them.
/// Answers a close once the worktrees that go with it are removed.
fn reply_when_done(done: Task<Result<(), String>>, reply: impl FnOnce(Value) + 'static, cx: &mut Context<Root>) {
    cx.spawn(async move |_, _| {
        reply(match done.await {
            Ok(()) => json!({ "t": "ack", "ok": true }),
            Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
        });
    })
    .detach();
}

fn send(device: Option<String>, msg: Value) {
    if let Some(peer) = device.as_deref().and_then(crate::connect::peer_of) {
        return crate::connect::send(peer, msg);
    }
    if device.is_none() {
        crate::connect::broadcast(&msg);
    }
    backend::background(move || {
        let _ = mobile::mobile_send(device, msg);
    });
}

/// To every phone, not to paired machines.
pub(super) fn tell_phones(msg: Value) {
    backend::background(move || {
        let _ = mobile::mobile_send(None, msg);
    });
}

/// A workspace's panes in stable order: tiles in layout order, then headless sub-threads, then archived.
/// Other machines' panes shown here (Winfer Connect tiles) aren't this desktop's to offer.
pub(super) fn ordered(ws: &Workspace) -> Vec<&Pane> {
    ws.ordered_panes().into_iter().filter(|p| p.remote.is_none()).collect()
}

/// A Home task as the phones get it. `panes`: its agents still here; `machine`: the paired machine's
/// name; `orchestrator_state`: live state of a forked task's orchestrator (if forked).
fn task_json(t: &HomeTask, panes: Vec<&str>, machine: Option<String>, orchestrator_state: Option<Value>) -> Value {
    let orchestrator = (t.mode == super::home::TaskMode::Fork).then(|| task_pane(&t.id));
    let name = (!t.name.trim().is_empty()).then(|| t.name.trim());
    let mut v = json!({
        "id": t.id, "number": t.number, "goal": t.goal.chars().take(400).collect::<String>(), "stage": t.stage,
        "workspace": t.workspace, "summary": t.summary, "mode": t.mode, "panes": panes,
        "machine": machine, "remotePane": t.remote_pane, "updatedAt": t.updated * 1000,
    });
    if let Some(name) = name {
        v["name"] = json!(name);
    }
    if let Some(ws_id) = &t.workspace_id {
        v["workspaceId"] = json!(ws_id);
    }
    if let Some(orch) = orchestrator {
        v["orchestrator"] = json!(orch);
    }
    if let Some(state) = orchestrator_state {
        v["orchestratorState"] = state;
    }
    v
}

/// Stand-in pane metadata for a Home orchestrator (the conductor or a forked task's), which does
/// not belong to any workspace's pane list.
fn orchestrator_pane_stub(pane_id: &str, task: Option<&HomeTask>) -> Pane {
    match task {
        Some(t) => Pane {
            id: pane_id.to_string(),
            provider: "winfer".into(),
            title: t.title(),
            workspace_id: t.workspace_id.clone().unwrap_or_default(),
            session_id: t.session.clone(),
            ..Default::default()
        },
        None => Pane {
            id: CONDUCTOR.into(),
            provider: "winfer".into(),
            title: "Home".into(),
            ..Default::default()
        },
    }
}

/// A pane's worktree/agent setup steps for the other machines. A finished one goes without its
/// steps' output: it would travel with every later status.
fn setup_json(setup: Option<&ThreadSetup>) -> Value {
    let Some(setup) = setup else { return Value::Null };
    if setup.phase != SetupPhase::Done {
        return json!(setup);
    }
    let mut done = setup.clone();
    for step in &mut done.steps {
        step.output.clear();
        step.output_truncated = false;
    }
    json!(done)
}

fn status_text(status: AgentStatus) -> &'static str {
    agent_api::status_name(status)
}

/// Whether the end of a chat's turn makes its pane done: not if it's settled already (the hook came
/// first), it still asks something, or the next turn is running.
fn turn_end_finishes(current: AgentStatus, asking: bool, busy: bool) -> bool {
    !asking && !busy && matches!(current, AgentStatus::Working | AgentStatus::NeedsInput)
}

fn cut_reply(text: Option<&String>) -> Option<String> {
    let text = text?;
    Some(if text.chars().count() > MAX_REPLY { format!("{}…", text.chars().take(MAX_REPLY).collect::<String>()) } else { text.clone() })
}

/// The first unanswered question as the phone shows it, plus a free-text row.
pub fn question_request(p: &agent_api::PendingQuestions) -> AgentRequest {
    let q = &p.questions[p.answers.len().min(p.questions.len() - 1)];
    let progress = if p.questions.len() > 1 { format!("({}/{})", p.answers.len() + 1, p.questions.len()) } else { String::new() };
    let head = match (&q.header, progress.is_empty()) {
        (Some(h), true) => format!("{h}\n"),
        (Some(h), false) => format!("{h} {progress}\n"),
        (None, false) => format!("{progress}\n"),
        (None, true) => String::new(),
    };
    let multi = if q.multi { "\n(Several apply? Type them, comma-separated.)" } else { "" };
    let mut options: Vec<RequestOption> = q.options.iter().enumerate().map(|(i, o)| RequestOption { n: i + 1, label: o.label.clone(), detail: o.description.clone() }).collect();
    options.push(RequestOption { n: options.len() + 1, label: "Type something".into(), detail: None });
    AgentRequest { kind: "question", text: format!("{head}{}{multi}", q.question), options: Some(options), order: None }
}

/// The desktop's theme, so the phone wears the same colors.
fn theme_json(id: &str) -> Value {
    let def = crate::theme::theme_by_id(id);
    json!({ "id": def.id, "mode": def.mode, "ui": def.ui })
}

/// Effort list for a model on a provider: empty when the model explicitly supports none.
fn model_efforts(provider: &str, offered: Option<Vec<String>>) -> Vec<String> {
    match offered {
        Some(v) if v.is_empty() => Vec::new(),
        Some(v) => effort_levels(Some(v)),
        None => backend_default_efforts(provider).map(|v| effort_levels(Some(v))).unwrap_or_default(),
    }
}

/// Maps harness + provider model catalogs into the mobile `models` payload list.
fn provider_models_json(
    provider: &str,
    harness_models: Option<&[crate::code::protocol::ModelInfo]>,
    provider_models: Option<&[ProviderModelInfo]>,
) -> Vec<Value> {
    if provider == "winfer" {
        return harness_models
            .unwrap_or(&[])
            .iter()
            .map(|m| json!({
                "id": m.spec,
                "name": if m.label.is_empty() { model_name(&m.spec, None) } else { m.label.clone() },
                "detail": m.detail,
                "efforts": model_efforts(provider, m.efforts.clone()),
            }))
            .collect();
    }
    if HARNESS_BACKENDS.contains(&provider) {
        let prefix = format!("{provider}/");
        if let Some(hm) = harness_models {
            let matched: Vec<Value> = hm
                .iter()
                .filter(|m| !chat_only(provider, &m.spec))
                .filter_map(|m| {
                    let slug = m.spec.strip_prefix(&prefix)?;
                    Some(json!({
                        "id": slug,
                        "name": if m.label.is_empty() { model_name(&m.spec, None) } else { m.label.clone() },
                        "detail": m.detail,
                        "efforts": model_efforts(provider, m.efforts.clone()),
                    }))
                })
                .collect();
            if !matched.is_empty() {
                return matched;
            }
        }
    }
    let fallback_efforts = model_efforts(provider, None);
    provider_models
        .unwrap_or(&[])
        .iter()
        .map(|m| json!({
            "id": m.id,
            "name": m.label,
            "efforts": fallback_efforts,
        }))
        .collect()
}

impl Root {
    /// A chat pane's process side, when this pane is one that's running.
    pub(super) fn chat(&self, id: &str) -> Option<Entity<CodeModel>> {
        self.code_models.get(id).cloned().or_else(|| self.home_model(id))
    }

    /// How many of the chat's pending form the phone has answered.
    pub(super) fn chat_answered(&self, id: &str, cx: &App) -> usize {
        let Some(model) = self.chat(id) else { return 0 };
        let first = model.read(cx).state.approvals.first().map(|a| a.id.clone());
        self.mobile.answers.get(id).filter(|(a, _)| Some(a) == first.as_ref()).map_or(0, |(_, v)| v.len())
    }

    /// The questions Home's orchestrators wait on now.
    fn pending_home_asks(&self, cx: &App) -> Vec<HomeAsk> {
        let panes = std::iter::once(CONDUCTOR.to_string()).chain(self.home.tasks.iter().map(|t| task_pane(&t.id)));
        let chats = panes.filter_map(|pane| {
            let model = self.home_model(&pane)?;
            let id = model.read(cx).state.approvals.first().filter(|a| !a.questions.is_empty())?.id.clone();
            Some(HomeAsk { pane, id, chat: true })
        });
        let tools = self.questions.iter().filter(|q| is_orchestrator(&q.pane_id)).map(|q| HomeAsk { pane: q.pane_id.clone(), id: q.call.clone(), chat: false });
        let orders = self.order_panes().into_iter().filter(|p| is_orchestrator(p)).filter_map(|pane| self.order_ask(&pane).map(|(id, _)| HomeAsk { pane, id, chat: false }));
        chats.chain(tools).chain(orders).collect()
    }

    /// The question the phones' Home thread shows, and answers.
    fn home_ask(&self, cx: &App) -> Option<HomeAsk> {
        queue_asks(&self.mobile.home_asks, self.pending_home_asks(cx)).into_iter().next()
    }

    /// A Home question as the phones show it, and the question alone for the row's message.
    fn home_request(&self, ask: &HomeAsk, cx: &App) -> Option<(AgentRequest, String)> {
        let (request, question) = if ask.chat {
            let model = self.home_model(&ask.pane)?;
            let answered = self.chat_answered(&ask.pane, cx);
            let state = &model.read(cx).state;
            let questions = &state.approvals.first()?.questions;
            let question = questions.get(answered.min(questions.len().saturating_sub(1)))?.question.clone();
            (crate::code::mobile::request(state, answered)?, question)
        } else if let Some((_, text)) = self.order_ask(&ask.pane).filter(|(id, _)| *id == ask.id) {
            order_request(&ask.id, text)
        } else {
            let asked = self.questions.iter().find(|q| q.call == ask.id)?;
            (question_request(asked), asked.questions.get(asked.answers.len())?.question.clone())
        };
        let task = match home_pane(&ask.pane) {
            Some(HomePane::Task(t)) => self.task(t),
            _ => None,
        };
        let message = task.map_or_else(|| question.clone(), |t| format!("{}: {question}", t.title()));
        Some((from_task(request, task.map(|t| format!("{} · {}", t.title(), t.workspace))), message))
    }

    /// A phone's answer to the chat's question; the last one of a form sends them all.
    fn chat_answer(&mut self, id: &str, answer: String, cx: &mut Context<Self>) {
        let Some(model) = self.chat(id) else { return };
        let Some((aid, total)) = model.read(cx).state.approvals.first().filter(|a| !a.questions.is_empty()).map(|a| (a.id.clone(), a.questions.len())) else { return };
        let entry = self.mobile.answers.entry(id.to_string()).or_insert_with(|| (aid.clone(), Vec::new()));
        if entry.0 != aid {
            *entry = (aid.clone(), Vec::new());
        }
        entry.1.push(answer);
        if entry.1.len() >= total {
            let answers = self.mobile.answers.remove(id).map(|(_, v)| v).unwrap_or_default();
            model.update(cx, |m, cx| m.send(Cmd::Answer { id: aid, answers }, cx));
        } else {
            self.mobile_broadcast(id, true, cx);
        }
    }

    /// The chat's turn ended: its pane is done. The harness's `turn_done` hook says so too, but it
    /// comes on its own way: it can get lost (a busy machine), or overtake the chat's last lines,
    /// which then put the pane back to working and on to idle. Its thread would stay in "Working".
    pub(super) fn on_code_turn_done(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(model) = self.chat(id) else { return };
        // Another machine's chat: that machine says how it's doing (and a replay ends old turns).
        let Some(current) = self.state.read(cx).pane(id).filter(|p| p.remote.is_none()).map(|p| p.status) else { return };
        let asking = self.questions.iter().any(|q| q.pane_id == id) || self.order_ask(id).is_some();
        let st = &model.read(cx).state;
        if !turn_end_finishes(current, asking || !st.approvals.is_empty(), st.busy) {
            return;
        }
        let reply = st.items.iter().rev().find_map(|i| match i {
            crate::code::state::Item::Text { text, .. } => Some(winfer_backend::hooks::cap_reply(text.clone())),
            _ => None,
        });
        let payload = json!({ "paneId": id, "status": "done", "reply": reply });
        if crate::status::hook(&self.state, &payload, cx) {
            self.agent_finished(id, cx);
        }
        cx.notify();
    }

    /// The chat changed: tell the phones if what it waits on did, and stream the thread to the
    /// phones reading it.
    pub(super) fn on_code_changed(&mut self, id: &str, cx: &mut Context<Self>) {
        self.note_chat_activity(id, cx);
        self.show_handed_plan(id, cx);
        let Some(pane) = self.state.read(cx).pane(id).cloned() else { return };
        // The sidebar's model badge follows the chat's model.
        let model = self.chat(id).and_then(|m| m.read(cx).state.running_model());
        if model.is_some() && model != pane.current_model {
            self.update_state(cx, |s| {
                if let Some(p) = s.pane_mut(id) {
                    p.current_model = model;
                }
            });
        }
        let (asking, busy) = self.chat(id).map_or((false, false), |m| {
            let st = &m.read(cx).state;
            (!st.approvals.is_empty(), st.busy)
        });
        // A turn waiting on `ask_user` or on an order is busy, but it asks: keep its Needs input.
        let asking = asking || self.questions.iter().any(|q| q.pane_id == id) || (busy && self.order_ask(id).is_some());
        // The pane's status dot follows the session: asking, working a turn, or idle again (a finished
        // pane keeps its Done until something new happens).
        let want = if asking { AgentStatus::NeedsInput } else if busy { AgentStatus::Working } else { AgentStatus::Idle };
        let current = pane.status;
        if want != current && !(want == AgentStatus::Idle && !matches!(current, AgentStatus::Working | AgentStatus::NeedsInput)) {
            let finished = crate::status::report(&self.state, id, want, None, cx);
            if finished {
                self.agent_finished(id, cx);
            }
            cx.notify();
        }
        if !asking {
            self.mobile.answers.remove(id);
        }
        let cfg = self.chat(id).map(|m| chat_config(&m.read(cx).state).to_string());
        if let Some(cfg) = cfg
            && self.mobile.chat_cfg.get(id) != Some(&cfg)
            && self.mobile.chat_cfg.insert(id.to_string(), cfg).is_some()
        {
            self.mobile_broadcast(id, true, cx);
        }
        self.mobile_bg_changed(id, cx);
        let was = self.mobile.chat_asking.contains(id);
        if asking != was {
            if asking {
                self.mobile.chat_asking.insert(id.to_string());
            } else {
                self.mobile.chat_asking.remove(id);
            }
            self.mobile_broadcast(id, false, cx);
        } else if asking {
            let snap = self.snapshot_pane(&pane, cx);
            if self.mobile.last_sent.get(id) != Some(&Self::signature(&snap)) {
                self.mobile_broadcast(id, true, cx);
            }
        }
        self.push_thread(id, cx);
    }

    /// Sends a chat's transcript to the phones that have it open.
    fn push_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(phones) = self.mobile.watching.get_mut(id) {
            phones.retain(|_, until| *until > now);
            if phones.is_empty() {
                self.mobile.watching.remove(id);
            } else if self.mobile.push_pending.insert(id.to_string()) {
                let id = id.to_string();
                cx.spawn(async move |this, cx| {
                    // Token bursts coalesce into one push.
                    cx.background_executor().timer(Duration::from_millis(50)).await;
                    let _ = this.update(cx, |this, cx| {
                        this.mobile.push_pending.remove(&id);
                        let Some(model) = this.chat(&id) else { return };
                        let messages = crate::code::mobile::live_thread(&model.read(cx).state, 200);
                        let now = Instant::now();
                        for (device, until) in this.mobile.watching.get(&id).into_iter().flatten() {
                            if *until > now {
                                send(Some(device.clone()), json!({ "t": "thread", "paneId": id, "messages": messages, "source": "winfer" }));
                            }
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn pane_questions(&self, id: &str) -> Option<&agent_api::PendingQuestions> {
        self.questions.iter().find(|q| q.pane_id == id)
    }

    /// The question about a server that `pane`'s chat waits on, unless it asks something else first.
    pub(super) fn order_waits(&self, pane: &str, cx: &App) -> Option<(String, String)> {
        let chat = self.chat(pane).is_some_and(|m| !m.read(cx).state.approvals.is_empty());
        self.order_ask(pane).filter(|_| !chat && self.pane_questions(pane).is_none() && self.approval_for(pane).is_none())
    }

    fn snapshot_pane(&self, pane: &Pane, cx: &App) -> Value {
        let s = self.state.read(cx);
        let mut status = status_text(pane.status).to_string();
        let mut message = s.status_messages.get(&pane.id).cloned();
        let mut updated = self.mobile.changed_at.get(&pane.id).copied().unwrap_or_else(now_ms);
        let mut request = (pane.status == AgentStatus::NeedsInput).then(|| self.mobile.requests.get(&pane.id).cloned()).flatten();
        let mut reply = if pane.status == AgentStatus::Done { cut_reply(s.replies.get(&pane.id)) } else { None };
        // A chat pane knows exactly what it waits on; then the agent's `ask_user` questions, then plugin approvals on its behalf.
        let chat_request = self.chat(&pane.id).and_then(|m| crate::code::mobile::request(&m.read(cx).state, self.chat_answered(&pane.id, cx)));
        if let Some(r) = chat_request {
            status = "needs-input".into();
            message = r.text.lines().find(|l| !l.is_empty()).map(str::to_string);
            request = Some(r);
            reply = None;
        } else if let Some(asked) = self.pane_questions(&pane.id) {
            status = "needs-input".into();
            message = asked.questions.get(asked.answers.len()).map(|q| q.question.clone());
            updated = now_ms() - asked.asked_at.elapsed().as_millis() as f64;
            request = Some(question_request(asked));
            reply = None;
        } else if let Some((_, title, text)) = self.approval_for(&pane.id) {
            status = "needs-input".into();
            message = Some(title.clone());
            request = Some(AgentRequest { kind: "approval", text: format!("{title}\n\n{text}"), options: None, order: None });
            reply = None;
        }
        if let Some((id, text)) = self.order_waits(&pane.id, cx) {
            let (r, question) = order_request(&id, text);
            status = "needs-input".into();
            (message, request, reply) = (Some(question), Some(r), None);
        }
        let chat = self.chat(&pane.id);
        let config = chat.as_ref().map(|m| chat_config(&m.read(cx).state));
        let background = self.mobile_bg_items(&pane.id, cx);
        // The whole form, when the request is one of its questions (feature `form`).
        let form = if request.as_ref().is_some_and(|r| r.kind == "question") {
            match chat.as_ref().and_then(|m| crate::code::mobile::chat_form(&m.read(cx).state, self.chat_answered(&pane.id, cx))) {
                Some(f) => Some(f),
                None => self.pane_questions(&pane.id).map(questions_form),
            }
        } else {
            None
        };
        let plan = chat.as_ref().and_then(|m| crate::code::mobile::plan_json(&m.read(cx).state.todos));
        let stats = chat.as_ref().and_then(|m| self.chat_stats_throttled(&pane.id, &m.read(cx).state));
        let pr = self.pane_pr_json(pane);
        // Settled (by itself or the user) and not live again: working or asking brings a thread back.
        let settled = pane.provider != "shell" && !matches!(status.as_str(), "working" | "needs-input") && s.thread_marks.settled(&winfer_core::settle::pane_key(&pane.id)).is_some();
        let mut request = serde_json::to_value(&request).unwrap_or(Value::Null);
        if let (Some(form), Some(r)) = (form, request.as_object_mut()) {
            r.insert("form".into(), form);
        }
        // What it runs on now, for its logo.
        let running = chat.as_ref().and_then(|m| m.read(cx).state.running_model()).or_else(|| pane.current_model.clone()).or_else(|| pane.model.clone());
        json!({
            "model": running,
            "id": pane.id, "title": s.pane_label(pane), "localOnly": pane.local_only,
            "workspace": s.workspaces.iter().find(|w| w.id == pane.workspace_id).map_or("", |w| w.name.as_str()),
            "workspaceId": pane.workspace_id, "archived": pane.archived, "cwd": pane.cwd,
            "provider": if pane.provider == "shell" { None } else { Some(pane.provider.clone()) },
            "status": status, "message": message, "updatedAt": updated, "request": request, "reply": reply, "config": config,
            "background": background,
            // Its worktree's branch, else the one checked out in the folder it works in.
            "branch": pane.worktree.as_ref().map(|w| w.branch.clone()),
            "worktreePath": pane.worktree.as_ref().map(|w| w.path.clone()),
            "head": pane.worktree.is_none().then(|| self.sidebar.heads.get(&pane.cwd).cloned().flatten()).flatten(),
            "pr": pr, "plan": plan, "stats": stats,
            "settled": settled,
            "setup": setup_json(s.pane_setups.get(&pane.id)),
        })
    }

    /// A chat's stats line, renewed at most every `STATS_EVERY` while its turn streams.
    fn chat_stats_throttled(&self, id: &str, state: &crate::code::state::CodeState) -> Option<Value> {
        let mut cache = self.mobile.stats.borrow_mut();
        if let Some((at, v)) = cache.get(id)
            && at.elapsed() < STATS_EVERY
            && (state.busy || v.as_ref().is_some_and(|v| v["live"] == false))
        {
            return v.clone();
        }
        let v = crate::code::mobile::chat_stats(state, now_ms() as u64);
        cache.insert(id.to_string(), (Instant::now(), v.clone()));
        v
    }

    pub(super) fn mobile_mirror(&self, cx: &App) -> Value {
        let s = self.state.read(cx);
        let mut panes: Vec<Value> = self.home_snapshot(cx).into_iter().collect();
        panes.extend(s.workspaces.iter().flat_map(ordered).map(|p| self.snapshot_pane(p, cx)));
        // Not the workspaces holding other machines' tiles: those are theirs to show.
        let workspaces: Vec<Value> = s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| json!({ "id": w.id, "name": w.name, "rootDir": winfer_core::folders::expand(&w.root_dir).to_string_lossy(), "active": w.id == s.active_workspace_id })).collect();
        let providers: Vec<Value> = s.providers.iter().filter(|p| p.installed && p.id != "shell").map(|p| json!({ "id": p.id, "name": p.name })).collect();
        let compact_tools = s.rest.get("codeWeb").and_then(|v| v["compactTools"].as_bool()).unwrap_or(true);
        let show_bg_notes = s.rest.get("codeWeb").and_then(|v| v["showBgNotes"].as_bool()).unwrap_or(true);
        json!({ "panes": panes, "workspaces": workspaces, "providers": providers, "defaultProvider": s.default_provider_id(), "theme": theme_json(&s.theme), "compactTools": compact_tools, "showBgNotes": show_bg_notes, "closesWorktrees": true, "convertsPanes": true, "threads": self.shared_threads_json(cx) })
    }

    /// Live snapshot of a forked task's orchestrator, embedded on its `HomeTask` entry so phones
    /// can show its status, pending request, model config and background tasks without polluting
    /// the regular pane list.
    fn task_orchestrator_snapshot(&self, t: &HomeTask, cx: &App) -> Option<Value> {
        if t.mode != super::home::TaskMode::Fork {
            return None;
        }
        let pane_id = task_pane(&t.id);
        let mut status = "idle";
        let mut message = self.fork_step(&t.id, cx);
        let mut request: Option<AgentRequest> = None;
        let mut reply: Option<String> = None;
        let mut config: Option<Value> = None;
        if let Some(model) = self.home_model(&pane_id) {
            let st = &model.read(cx).state;
            config = Some(chat_config(st));
            if st.busy {
                status = "working";
            } else {
                reply = super::home::answer_of(&st.items);
            }
            if let Some(r) = crate::code::mobile::request(st, self.chat_answered(&pane_id, cx)) {
                status = "needs-input";
                message = r.text.lines().find(|l| !l.is_empty()).map(str::to_string);
                request = Some(r);
                reply = None;
            }
        }
        if request.is_none()
            && let Some(asked) = self.pane_questions(&pane_id)
        {
            status = "needs-input";
            message = asked.questions.get(asked.answers.len()).map(|q| q.question.clone());
            request = Some(question_request(asked));
            reply = None;
        }
        if request.is_none()
            && let Some((id, text)) = self.order_ask(&pane_id)
        {
            let (r, question) = order_request(&id, text);
            status = "needs-input";
            (message, request, reply) = (Some(question), Some(r), None);
        }
        let background = self.mobile_bg_items(&pane_id, cx);
        Some(json!({
            "status": status,
            "message": message,
            "request": request,
            "reply": reply,
            "config": config,
            "background": background,
            "updatedAt": t.updated * 1000,
        }))
    }

    /// Home's orchestrator as the phones see it: a chat in their Home tab.
    fn home_snapshot(&self, cx: &App) -> Option<Value> {
        let s = self.state.read(cx);
        if !s.providers.iter().any(|p| p.id == "winfer" && p.installed) {
            return None;
        }
        let ask = self.home_ask(cx);
        let asked = ask.as_ref().and_then(|a| self.home_request(a, cx));
        // Its own question's whole form (feature `form`); a task's says whose it is, one question at a time.
        let form = ask.filter(|a| a.pane == CONDUCTOR && asked.as_ref().is_some_and(|(r, _)| r.kind == "question")).and_then(|a| {
            if a.chat {
                crate::code::mobile::chat_form(&self.home_model(CONDUCTOR)?.read(cx).state, self.chat_answered(CONDUCTOR, cx))
            } else {
                self.questions.iter().find(|q| q.call == a.id).map(questions_form)
            }
        });
        let (status, reply) = match self.home_model(CONDUCTOR) {
            Some(m) => {
                let st = &m.read(cx).state;
                let status = if st.busy { "working" } else { "idle" };
                (status, super::home::answer_of(&st.items).filter(|_| !st.busy))
            }
            None => ("idle", None),
        };
        let open = self.home.tasks.iter().filter(|t| t.stage.open()).count();
        let message = self.orchestrator_step(cx).or_else(|| (open > 0).then(|| format!("{open} open task{}", if open == 1 { "" } else { "s" })));
        let (status, message, request, reply) = match asked {
            Some((request, question)) => ("needs-input", Some(question), Some(request), None),
            None => (status, message, None, reply),
        };
        let mut request = serde_json::to_value(&request).unwrap_or(Value::Null);
        if let (Some(form), Some(r)) = (form, request.as_object_mut()) {
            r.insert("form".into(), form);
        }
        // Its model, mode, plan and numbers, as any chat's (none until it runs: reading its thread starts it).
        let chat = self.home_model(CONDUCTOR);
        let config = chat.as_ref().map(|m| chat_config(&m.read(cx).state));
        let plan = chat.as_ref().and_then(|m| crate::code::mobile::plan_json(&m.read(cx).state.todos));
        let stats = chat.as_ref().and_then(|m| self.chat_stats_throttled(CONDUCTOR, &m.read(cx).state));
        let mut snap = json!({
            "id": CONDUCTOR, "title": "Home", "workspace": "All workspaces", "workspaceId": "", "archived": false, "cwd": "",
            "provider": "winfer", "model": self.home_model(CONDUCTOR).and_then(|m| m.read(cx).state.running_model()), "status": status, "message": message, "updatedAt": self.home.touched_ms, "request": request, "reply": reply,
            "config": config, "background": self.mobile_bg_items(CONDUCTOR, cx), "plan": plan, "stats": stats, "home": true,
        });
        // Not before the saved ones are read: an empty list would say there are none.
        if self.home.loaded {
            // Not copies of other machines' threads: their own machine reports them, and a phone
            // paired with both would list each twice.
            let tasks: Vec<Value> = super::home::listed_tasks(&self.home.tasks)
                .into_iter()
                .filter(|t| !t.is_copy())
                .map(|t| {
                    let panes = t.panes.iter().map(String::as_str).filter(|p| s.pane(p).is_some_and(|p| p.remote.is_none())).collect();
                    let machine = t.machine.as_deref().map(|peer| crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into()));
                    let orch_state = self.task_orchestrator_snapshot(t, cx);
                    let settled = t.stage.open() && t.copied.as_ref().map_or_else(|| s.thread_marks.settled(&winfer_core::settle::task_key(&t.id)).is_some(), |c| c.settled.is_some());
                    let mut v = task_json(t, panes, machine, orch_state);
                    v["settled"] = json!(settled);
                    v
                })
                .collect();
            snap["tasks"] = json!(tasks);
        }
        Some(snap)
    }

    /// Home's conductor changed: tell the phones (its status, and its thread to those reading it).
    pub(super) fn mobile_home_changed(&mut self, cx: &mut Context<Self>) {
        self.mobile_orch_changed(CONDUCTOR, cx);
    }

    /// Any Home orchestrator (conductor or a forked task's) changed: update Home's snapshot and
    /// stream its live transcript to phones watching `pane_id`.
    pub(super) fn mobile_orch_changed(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let asking = self.home_model(pane_id).is_some_and(|m| !m.read(cx).state.approvals.is_empty());
        if !asking {
            self.mobile.answers.remove(pane_id);
        }
        self.mobile_home_status(cx);
        self.push_thread(pane_id, cx);
    }

    /// Home's row for the phones (its status, question and tasks), when it changed. A new question
    /// is news (it notifies); anything else is silent.
    pub(super) fn mobile_home_status(&mut self, cx: &App) {
        self.mobile.home_asks = queue_asks(&self.mobile.home_asks, self.pending_home_asks(cx));
        if let Some(snap) = self.home_snapshot(cx) {
            let first = self.mobile.home_asks.first().cloned();
            let news = first.is_some() && first != self.mobile.home_told;
            self.mobile.home_told = first;
            let sig = Self::signature(&snap);
            if news || self.mobile.last_sent.get(CONDUCTOR) != Some(&sig) {
                self.mobile.last_sent.insert(CONDUCTOR.to_string(), sig);
                send(None, json!({ "t": "status", "pane": snap, "silent": !news }));
            }
        }
    }

    fn signature(snapshot: &Value) -> String {
        let mut v = snapshot.clone();
        v["updatedAt"] = json!(0);
        if let Some(tasks) = v["tasks"].as_array_mut() {
            for t in tasks {
                if let Some(orch) = t.get_mut("orchestratorState").and_then(Value::as_object_mut) {
                    orch.insert("updatedAt".into(), json!(0));
                }
            }
        }
        v.to_string()
    }

    /// A pane's running subagents or background shells changed: tell the phones, quietly.
    pub(super) fn mobile_bg_changed(&mut self, id: &str, cx: &App) {
        let items = self.mobile_bg_items(id, cx);
        let empty = items.is_empty();
        let sig = Value::Array(items).to_string();
        // Nothing ran yet: the phones' snapshot already says so.
        let before = self.mobile.bg_sig.insert(id.to_string(), sig.clone());
        if before.as_ref() != Some(&sig) && !(before.is_none() && empty) {
            self.mobile_broadcast(id, true, cx);
        }
    }

    pub(super) fn mobile_broadcast(&mut self, id: &str, silent: bool, cx: &App) {
        // Home's orchestrators aren't panes: they share Home's row.
        if is_orchestrator(id) {
            return self.mobile_home_status(cx);
        }
        let Some(pane) = self.state.read(cx).pane(id).cloned().filter(|p| p.remote.is_none()) else { return };
        let snap = self.snapshot_pane(&pane, cx);
        self.mobile.last_sent.insert(id.to_string(), Self::signature(&snap));
        send(None, if silent { json!({ "t": "status", "pane": snap, "silent": true }) } else { json!({ "t": "status", "pane": snap }) });
    }

    fn reread_request(&mut self, id: String, delay: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(delay)).await;
            let _ = this.update(cx, |this, cx| {
                let s = this.state.read(cx);
                if s.pane(&id).is_none_or(|p| p.status != AgentStatus::NeedsInput) {
                    return;
                }
                let message = s.status_messages.get(&id).cloned();
                let screen = SESSIONS.get(&id).map(|session| session.read_text(40)).unwrap_or_default();
                let next = describe_request(&screen, message.as_deref());
                if this.mobile.requests.get(&id) != Some(&next) {
                    this.mobile.requests.insert(id.clone(), next);
                    this.mobile_broadcast(&id, false, cx);
                }
            });
        })
        .detach();
    }

    /// Lets the backend tell "at the desktop" from "away": pushes wait while the user works here.
    pub(super) fn note_user_activity(&mut self) {
        self.connect_note_activity();
        if self.mobile.last_activity.is_none_or(|t| t.elapsed() >= Duration::from_secs(20)) {
            self.mobile.last_activity = Some(Instant::now());
            backend::background(mobile::mobile_activity);
        }
    }

    /// After any state change: tells the phones what moved.
    pub(super) fn sync_mobile(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        if !s.hydrated {
            return;
        }
        let panes: Vec<(String, AgentStatus)> = s.all_panes().filter(|p| p.remote.is_none()).map(|p| (p.id.clone(), p.status)).collect();
        let compact_tools = s.rest.get("codeWeb").and_then(|v| v["compactTools"].as_bool()).unwrap_or(true);
        let show_bg_notes = s.rest.get("codeWeb").and_then(|v| v["showBgNotes"].as_bool()).unwrap_or(true);
        let layout = json!([
            s.active_workspace_id,
            s.workspaces
                .iter()
                .filter(|w| w.is_user_workspace() || (w.is_no_project() && !w.panes.is_empty()))
                .map(|w| json!([w.id, w.name, ordered(w).iter().map(|p| p.id.clone()).collect::<Vec<_>>()]))
                .collect::<Vec<_>>(),
            s.providers.iter().filter(|p| p.installed).map(|p| p.id.clone()).collect::<Vec<_>>(),
            s.default_provider,
            s.theme,
            compact_tools,
            show_bg_notes,
        ]).to_string();
        if !self.mobile.started {
            self.mobile.started = true;
            self.mobile.seen = panes.iter().cloned().collect();
            self.mobile.layout = layout;
            return;
        }
        for (id, status) in &panes {
            if self.mobile.seen.get(id) == Some(status) {
                continue;
            }
            let known = self.mobile.seen.insert(id.clone(), *status).is_some();
            self.mobile.changed_at.insert(id.clone(), now_ms());
            self.mobile.requests.remove(id);
            if *status == AgentStatus::NeedsInput {
                // The hook fires as the prompt appears; give the terminal a moment to draw it.
                self.reread_request(id.clone(), 450, cx);
            } else if known {
                self.mobile_broadcast(id, false, cx);
            }
        }
        let gone: Vec<String> = self.mobile.seen.keys().filter(|id| !panes.iter().any(|p| p.0 == **id)).cloned().collect();
        for id in gone {
            self.mobile.seen.remove(&id);
            self.mobile.changed_at.remove(&id);
            self.mobile.requests.remove(&id);
            self.mobile.last_sent.remove(&id);
        }
        // Plugin approvals and agents' questions change what a pane shows on the phone.
        let asking: Vec<String> = self.plugin_approval_panes().into_iter().chain(self.order_panes()).collect();
        let questioned: Vec<String> = self.questions.iter().map(|q| q.pane_id.clone()).collect();
        if asking != self.mobile.asking {
            let all: Vec<String> = asking.iter().chain(&self.mobile.asking).cloned().collect();
            self.mobile.asking = asking;
            all.iter().for_each(|id| self.mobile_broadcast(id, false, cx));
        }
        if questioned != self.mobile.questioned {
            let before = std::mem::replace(&mut self.mobile.questioned, questioned.clone());
            for id in questioned.iter().chain(&before).cloned().collect::<Vec<_>>() {
                self.mobile_broadcast(&id, before.contains(&id) && questioned.contains(&id), cx);
            }
        }
        // New, closed or moved panes, renamed workspaces: the phones get the whole mirror again.
        if layout != self.mobile.layout {
            self.mobile.layout = layout;
            let mut all = self.mobile_mirror(cx);
            for p in all["panes"].as_array().into_iter().flatten() {
                self.mobile.last_sent.insert(p["id"].as_str().unwrap_or_default().to_string(), Self::signature(p));
            }
            all["t"] = json!("panes");
            send(None, all);
        }
        // Home's tasks follow their agents and forks.
        self.mobile_home_status(cx);
        // Silent updates (a new title, a moved pane).
        for (id, status) in panes {
            if status == AgentStatus::NeedsInput && !self.mobile.requests.contains_key(&id) && self.approval_for(&id).is_none() && self.pane_questions(&id).is_none() && self.order_ask(&id).is_none() {
                continue;
            }
            let Some(pane) = self.state.read(cx).pane(&id).cloned() else { continue };
            let snap = self.snapshot_pane(&pane, cx);
            if self.mobile.last_sent.get(&id) != Some(&Self::signature(&snap)) {
                self.mobile_broadcast(&id, true, cx);
            }
        }
    }

    /// `mobile://request`.
    pub(super) fn on_mobile_request(&mut self, payload: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let device = payload["device"].as_str().unwrap_or_default().to_string();
        let req = payload["msg"].clone();
        let kind = req["t"].as_str().unwrap_or_default().to_string();
        let (rid, reply_to) = (req["id"].clone(), device.clone());
        let reply = move |mut msg: Value| {
            msg["id"] = rid.clone();
            send(Some(reply_to.clone()), msg);
        };
        // The side panel on a phone (mobile_panel.rs); not for paired machines.
        if crate::connect::peer_of(&device).is_none() {
            super::mobile_panel::seen(&device);
            if kind.starts_with("term.") {
                return self.on_phone_term(&device, &req, cx);
            }
            if matches!(kind.as_str(), "panel.get" | "panel.frameDone" | "browser.call" | "android.call" | "files.call") {
                return self.on_phone_panel(&device, &kind, &req, reply, cx);
            }
            if kind == "machines.get" {
                // (Their numbers are asked for more often while the phone looks.)
                self.watch_machines(cx);
                return reply(self.phone_machines());
            }
            if kind == "cloud.call" {
                return self.on_phone_cloud(&req, reply, window, cx);
            }
            if kind == "transcripts.call" {
                return reply(self.on_phone_transcripts(&req, window, cx));
            }
        }
        // A phone's attached file, a chunk at a time (machines send theirs with `file.call`).
        if kind == "upload" {
            std::thread::spawn(move || {
                reply(match winfer_backend::uploads::handle(&req) {
                    Ok(v) => json!({ "t": "ack", "ok": true, "received": v["received"] }),
                    Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
                })
            });
            return;
        }
        if matches!(kind.as_str(), "thread.settle" | "thread.archive" | "thread.close") {
            match self.on_thread_action(&kind, &req, cx) {
                Ok(done) => reply_when_done(done, reply, cx),
                Err(e) => reply(json!({ "t": "ack", "ok": false, "error": e })),
            }
            return;
        }
        if kind == "panes.get" {
            let mut all = self.mobile_mirror(cx);
            all["t"] = json!("panes");
            return reply(all);
        }
        if kind == "usage.get" {
            let machine = crate::connect::peer_of(&device).is_some();
            if machine && req["limits"] == true {
                return reply(self.own_limits());
            }
            return self.mobile_usage_get(&req, !machine, reply, cx);
        }
        if kind == "usage.set" {
            let Some(on) = req["autoSwitch"].as_bool() else {
                return reply(json!({ "t": "ack", "ok": false, "error": "Nothing to change." }));
            };
            // The accounts file: off the UI thread.
            std::thread::spawn(move || {
                reply(match winfer_backend::accounts::set_auto_switch(on) {
                    Ok(()) => json!({ "t": "ack", "ok": true, "value": on }),
                    Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
                })
            });
            return;
        }
        if kind == "models.get" {
            return self.mobile_models_get(&req, reply, cx);
        }
        if kind == "pane.new" {
            return reply(self.mobile_new_pane(&req, cx));
        }
        // Home's orchestrators (conductor and forked tasks) aren't workspace panes: they get stand-in stubs.
        let req_pane_id = request_pane_id(&req).unwrap_or_default();
        let home_stub = match home_pane(req_pane_id) {
            Some(HomePane::Conductor) => {
                if kind == "pane.close" {
                    self.stop_conductor(cx);
                    return reply(json!({ "t": "ack", "ok": true }));
                }
                if kind == "pane.archive" {
                    return reply(json!({ "t": "ack", "ok": false, "error": "Home can't be archived." }));
                }
                let started = self.home_model(CONDUCTOR).is_none();
                if let Err(e) = self.conductor(cx) {
                    return reply(json!({ "t": if kind == "thread.get" { "error" } else { "ack" }, "ok": false, "error": e }));
                }
                if started {
                    self.mobile_home_status(cx);
                }
                Some(orchestrator_pane_stub(CONDUCTOR, None))
            }
            Some(HomePane::Task(task_id)) => {
                let Some(task) = self.task(task_id).cloned() else {
                    return reply(json!({ "t": if kind == "thread.get" { "error" } else { "ack" }, "ok": false, "error": "That task is gone." }));
                };
                if kind == "pane.close" {
                    self.stop_fork(task_id, cx);
                    return reply(json!({ "t": "ack", "ok": true }));
                }
                if kind == "pane.archive" {
                    return reply(json!({ "t": "ack", "ok": false, "error": "Task orchestrators can't be archived." }));
                }
                if self.home_model(req_pane_id).is_none() {
                    match kind.as_str() {
                        // Reading an open fork's thread resumes its orchestrator so live updates stream;
                        // a closed task reads its saved session without spawning a new process.
                        "thread.get" if task.stage.open() => {
                            if self.open_fork(task_id, cx).is_ok() {
                                self.mobile_home_status(cx);
                            }
                        }
                        "send" | "pane.set" => {
                            if let Err(e) = self.open_fork(task_id, cx) {
                                return reply(json!({ "t": "ack", "ok": false, "error": e }));
                            }
                            self.mobile_home_status(cx);
                        }
                        _ => {}
                    }
                }
                Some(orchestrator_pane_stub(req_pane_id, Some(&task)))
            }
            None => None,
        };
        let pane = home_stub.or_else(|| self.state.read(cx).pane(req_pane_id).cloned().filter(|p| p.remote.is_none()));
        let Some(pane) = pane else {
            return reply(json!({ "t": if kind == "thread.get" { "error" } else { "ack" }, "ok": false, "error": "That agent is gone." }));
        };
        let target = PaneRef::Id(pane.id.clone());
        let ok = json!({ "t": "ack", "ok": true });
        let text = req["text"].as_str().map(str::trim).unwrap_or_default().to_string();
        // Whose question an answer is for: on Home it can be a task orchestrator's.
        let asker = (pane.id == CONDUCTOR).then(|| self.home_ask(cx)).flatten().map_or_else(|| pane.id.clone(), |a| a.pane);
        let short = |t: &str, n: usize| t.chars().take(n).collect::<String>();
        let via = crate::connect::peer_of(&device).map_or("from your phone".to_string(), |peer| format!("from {}", crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into())));
        let log = |this: &mut Self, text: String, cx: &mut Context<Self>| {
            let text = text.replace("from your phone", &via);
            this.update_state(cx, |s| s.log_activity(&pane.workspace_id, text, Some(pane.provider.clone())))
        };
        match kind.as_str() {
            "config.get" => {
                let Some(model) = self.chat(&pane.id) else {
                    return reply(json!({ "t": "config", "paneId": pane.id, "models": [] }));
                };
                let mut models = chat_models(&model.read(cx).state);
                if self.orch_is_local(&pane.id) {
                    let apis = winfer_backend::harness::config::Config::load().enabled_local_apis();
                    models.retain(|m| crate::local_tier::conductor_may_use(m["id"].as_str().unwrap_or_default(), &apis));
                }
                reply(json!({ "t": "config", "paneId": pane.id, "models": models }));
            }
            "pane.set" => {
                let Some(model) = self.chat(&pane.id) else {
                    return reply(json!({ "t": "ack", "ok": false, "error": "Only WinferCode agents have a model to change." }));
                };
                let (wanted_model, wanted_effort) = (req["model"].as_str().filter(|m| !m.is_empty()), req["effort"].as_str().filter(|e| !e.is_empty()));
                let wanted_mode = req["mode"].as_str().map(str::trim).and_then(Mode::parse);
                let wanted_ultra = req["ultracode"].as_bool();
                let st = { let s = &model.read(cx).state; (s.model.clone(), s.models.clone()) };
                let spec = wanted_model.map_or(st.0.clone(), str::to_string);
                if wanted_model.is_some() && !st.1.iter().any(|m| m.spec == spec) {
                    return reply(json!({ "t": "ack", "ok": false, "error": "That model isn't available." }));
                }
                if wanted_model.is_some() && self.orch_is_local(&pane.id) && !crate::local_tier::conductor_may_use(&spec, &winfer_backend::harness::config::Config::load().enabled_local_apis()) {
                    return reply(json!({ "t": "ack", "ok": false, "error": "“Local only” is on: Home stays on a model on your own machines." }));
                }
                if wanted_ultra == Some(true) && !crate::code::names::supports_ultracode(&spec) {
                    return reply(json!({ "t": "ack", "ok": false, "error": "Ultracode works with Claude Code, Codex and Antigravity models." }));
                }
                if let Some(level) = wanted_effort {
                    let offered = effort_levels(match_model(&st.1, &spec).and_then(|i| i.efforts.clone()));
                    if !offered.iter().any(|l| l == level) {
                        return reply(json!({ "t": "ack", "ok": false, "error": "That model doesn't take that effort." }));
                    }
                }
                model.update(cx, |m, cx| {
                    if wanted_model.is_some() {
                        m.send(Cmd::SetModel(spec.clone()), cx);
                    }
                    if let Some(level) = wanted_effort {
                        m.send(Cmd::SetEffort((level != "default").then(|| level.to_string())), cx);
                    }
                    if let Some(mode) = wanted_mode {
                        m.send(Cmd::SetMode(mode), cx);
                    }
                    if let Some(on) = wanted_ultra {
                        m.send(Cmd::SetUltracode(on), cx);
                    }
                });
                let ultra = wanted_ultra.map(|on| format!("Ultracode {}", if on { "on" } else { "off" }));
                log(self, format!("Set {} from your phone", [wanted_model.map(|m| model_name(m, None)), wanted_effort.map(|e| format!("{e} effort")), wanted_mode.map(|m| format!("{} mode", m.label())), ultra].into_iter().flatten().collect::<Vec<_>>().join(" · ")), cx);
                self.mobile_broadcast(&pane.id, true, cx);
                reply(ok);
            }
            "thread.get" => {
                let limit = req["limit"].as_u64().unwrap_or(200).clamp(1, 500) as usize;
                // A running chat has its transcript in memory: send that, and keep sending it as it grows.
                if let Some(model) = self.chat(&pane.id).filter(|_| pane.provider == "winfer") {
                    self.mobile.watching.entry(pane.id.clone()).or_default().insert(device.clone(), Instant::now() + Duration::from_secs(60));
                    let messages = crate::code::mobile::live_thread(&model.read(cx).state, limit);
                    return reply(json!({ "t": "thread", "paneId": pane.id, "messages": messages, "source": "winfer" }));
                }
                if is_orchestrator(&pane.id) && pane.session_id.is_none() {
                    return reply(json!({ "t": "thread", "paneId": pane.id, "messages": [], "source": "winfer" }));
                }
                self.mobile_thread(pane, limit, reply, cx)
            }
            "send" => {
                // Files the phone uploaded first go with the text as `@"path"` mentions.
                let text = match winfer_backend::uploads::mention_files(&text, &req["files"]) {
                    Ok(text) => text,
                    Err(e) => return reply(json!({ "t": "ack", "ok": false, "error": e })),
                };
                let attachments = if pane.provider == "winfer" { crate::code::state::attachments_from_json(&req["attachments"]) } else { Vec::new() };
                if text.is_empty() && attachments.is_empty() {
                    return reply(json!({ "t": "ack", "ok": false, "error": "Nothing to send." }));
                }
                if let (Some(mode), Some(model)) = (req["mode"].as_str().map(str::trim).and_then(Mode::parse), self.chat(&pane.id)) {
                    model.update(cx, |m, cx| m.send(Cmd::SetMode(mode), cx));
                }
                let asked_here = self.chat(&asker).is_some_and(|m| m.read(cx).state.approvals.first().is_some_and(|a| !a.questions.is_empty()));
                if asked_here && attachments.is_empty() {
                    self.chat_answer(&asker, text.clone(), cx);
                } else if attachments.is_empty() && self.front_question(&asker) {
                    self.answer_question(text.clone(), window, cx);
                } else if let Some(model) = self.chat(&pane.id) {
                    if attachments.is_empty() {
                        model.update(cx, |m, cx| m.submit(&text, None, cx));
                    } else {
                        model.update(cx, |m, cx| m.submit_with_attachments(&text, attachments, cx));
                    }
                } else {
                    self.execute(Command::SendText { target, text: text.clone(), submit: true }, window, cx);
                }
                log(self, format!("Answered from your phone: {}", short(&text, 80)), cx);
                reply(ok);
            }
            "answer" => {
                let form = req["formId"].as_str().unwrap_or_default();
                let Some(answers) = crate::code::mobile::form_answers(&req["answers"]) else {
                    return reply(json!({ "t": "ack", "ok": false, "error": "No answers." }));
                };
                // A chat's form: what the phone answered one by one before, then these.
                if let Some(model) = self.chat(&asker) {
                    let pending = model.read(cx).state.approvals.first().filter(|a| !a.questions.is_empty()).map(|a| (a.id.clone(), a.questions.len()));
                    if let Some((aid, total)) = pending.filter(|(aid, _)| aid == form) {
                        let mut all = self.mobile.answers.remove(&asker).filter(|(a, _)| *a == aid).map(|(_, v)| v).unwrap_or_default();
                        all.extend(answers);
                        if all.len() != total {
                            return reply(json!({ "t": "ack", "ok": false, "error": "That form changed. Look again." }));
                        }
                        log(self, format!("Answered {total} question{} from your phone", if total == 1 { "" } else { "s" }), cx);
                        model.update(cx, |m, cx| m.send(Cmd::Answer { id: aid, answers: all }, cx));
                        return reply(ok);
                    }
                }
                // An `ask_user` call's questions.
                if let Some(i) = self.questions.iter().position(|q| q.pane_id == asker && q.call == form) {
                    let q = &mut self.questions[i];
                    if q.answers.len() + answers.len() != q.questions.len() {
                        return reply(json!({ "t": "ack", "ok": false, "error": "That form changed. Look again." }));
                    }
                    q.answers.extend(answers);
                    let done = self.questions.remove(i).unwrap();
                    agent_api::respond(&done.call, true, agent_api::answers_text(&done.questions, &done.answers));
                    log(self, format!("Answered {} question{} from your phone", done.questions.len(), if done.questions.len() == 1 { "" } else { "s" }), cx);
                    self.finish_question(&done.pane_id, i == 0, window, cx);
                    return reply(ok);
                }
                reply(json!({ "t": "ack", "ok": false, "error": "That form is no longer open." }))
            }
            "changes.get" | "changes.diff" => self.mobile_changes(&pane, &kind, &req, reply),
            // A picture in the chat's text: one the user attached, or a file a message names.
            "media" if crate::code::mobile::asks_picture(&req) => self.mobile_picture(pane, &req, reply, cx),
            // The picture or page of a `show_image` / `show_html` row (`toolId` is the row's id).
            "media" => {
                let Some(model) = self.chat(&pane.id) else { return reply(json!({ "t": "ack", "ok": false, "error": "That chat isn't open." })) };
                let (vars, dark) = crate::code::mobile::theme_of(&req["vars"], req["dark"].as_bool().unwrap_or(true));
                let Some(item) = crate::code::mobile::tool_item(&model.read(cx).state, req["toolId"].as_str().unwrap_or_default()) else { return reply(json!({ "t": "ack", "ok": false, "error": "That message is gone." })) };
                cx.spawn(async move |_, _| {
                    let shown = tauri::async_runtime::spawn_blocking(move || crate::code::mobile::media(&item, &vars, dark)).await;
                    reply(match shown.map_err(|e| e.to_string()).and_then(|r| r) {
                        Ok(v) => v,
                        Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
                    });
                })
                .detach();
            }
            "choose" => {
                let n = req["option"].as_u64().unwrap_or(0) as usize;
                if let Some(model) = self.chat(&asker).filter(|m| m.read(cx).state.approvals.first().is_some_and(|a| !a.questions.is_empty())) {
                    let answer = crate::code::mobile::pick(&model.read(cx).state, self.chat_answered(&asker, cx), n, &text);
                    let Some(answer) = answer else {
                        return reply(json!({ "t": "ack", "ok": false, "error": "That choice is no longer on screen." }));
                    };
                    log(self, format!("Chose \"{}\" from your phone", short(&answer, 60)), cx);
                    self.chat_answer(&asker, answer, cx);
                    return reply(ok);
                }
                if self.front_question(&asker) {
                    let asked = self.questions.front().unwrap();
                    let q = &asked.questions[asked.answers.len()];
                    let answer = if (1..=q.options.len()).contains(&n) { q.options[n - 1].label.clone() } else if n == q.options.len() + 1 { text.clone() } else { String::new() };
                    if answer.is_empty() {
                        return reply(json!({ "t": "ack", "ok": false, "error": "That choice is no longer on screen." }));
                    }
                    self.answer_question(answer.clone(), window, cx);
                    log(self, format!("Chose \"{}\" from your phone", short(&answer, 60)), cx);
                    return reply(ok);
                }
                // Typing an option's number picks it in Claude Code's and winfer code's pickers.
                let label = self.mobile.requests.get(&pane.id).and_then(|r| r.options.as_ref()?.iter().find(|o| o.n == n).map(|o| o.label.clone()));
                let Some(label) = label.filter(|_| pane.status == AgentStatus::NeedsInput && n <= 9) else {
                    return reply(json!({ "t": "ack", "ok": false, "error": "That choice is no longer on screen." }));
                };
                if let Some(session) = SESSIONS.get(&pane.id) {
                    session.send(&n.to_string());
                }
                // "Type something" rows open a text field: type the answer into it.
                if !text.is_empty() {
                    let (id, typed) = (pane.id.clone(), text.clone());
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(250)).await;
                        let _ = this.update(cx, |this, cx| this.type_into(&id, &typed, true, cx));
                    })
                    .detach();
                }
                log(self, format!("Chose \"{}\" from your phone", short(&label, 60)), cx);
                // A form with several questions shows the next one without a status change.
                self.reread_request(pane.id.clone(), 600, cx);
                reply(ok);
            }
            "approve" | "decline" | "interrupt" => {
                // Interrupt stops Home itself; a yes or no goes to whoever asked.
                let at = if kind == "interrupt" { pane.id.clone() } else { asker };
                let chat_waits = self.chat(&at).is_some_and(|m| !m.read(cx).state.approvals.is_empty());
                // A server the chat wants to order: before the chat's own, which a yes would interrupt.
                let order = match req["order"].as_str() {
                    _ if kind == "interrupt" => None,
                    // The one that device showed, which may be answered already.
                    Some(id) => Some(id.to_string()),
                    // A yes from a notification, or tapped twice, may be meant for something else.
                    None if kind == "approve" && self.order_waits(&at, cx).is_some() => {
                        return reply(json!({ "t": "ack", "ok": false, "error": "It wants to order or set up a server. Open the chat to agree to that (with an up-to-date winfer)." }));
                    }
                    None => self.order_waits(&at, cx).map(|(id, _)| id),
                };
                if let Some(id) = order {
                    let peer = crate::connect::peer_of(&device).map(|peer| peer_kind(peer));
                    if kind == "approve" && !may_order(req["id"].as_str().unwrap_or_default(), peer) {
                        return reply(json!({ "t": "ack", "ok": false, "error": "Only the user can agree to that." }));
                    }
                    if self.order_ask(&at).is_none_or(|(open, _)| open != id) || !self.answer_order(&id, kind == "approve") {
                        return reply(json!({ "t": "ack", "ok": false, "error": "That question is no longer open." }));
                    }
                    log(self, format!("{} a server {via}", if kind == "approve" { "Agreed to" } else { "Declined" }), cx);
                    return reply(ok);
                }
                if kind == "decline" && !chat_waits && self.front_question(&at) {
                    self.dismiss_question(window, cx);
                    log(self, "Dismissed the agent's questions from your phone".into(), cx);
                    return reply(ok);
                }
                if let Some(model) = self.chat(&at) {
                    let (pending, is_form) = { let m = model.read(cx); (m.state.approvals.first().map(|a| a.id.clone()), m.state.approvals.first().is_some_and(|a| !a.questions.is_empty())) };
                    match (pending, kind.as_str()) {
                        // A form is answered with its options, not approved.
                        (Some(_), "approve") if is_form => return reply(json!({ "t": "ack", "ok": false, "error": "Pick an answer instead." })),
                        (Some(id), "approve" | "decline") => {
                            let decision = if kind == "approve" { Decision::Allow } else { Decision::Deny };
                            model.update(cx, |m, cx| m.send(Cmd::Approve { id, decision }, cx));
                            log(self, format!("{} from your phone", if kind == "approve" { "Approved" } else { "Declined" }), cx);
                        }
                        _ => {
                            model.update(cx, |m, cx| m.send(Cmd::Interrupt, cx));
                            log(self, "Interrupted from your phone".into(), cx);
                        }
                    }
                    return reply(ok);
                }
                if kind != "approve" && self.front_question(&pane.id) {
                    self.dismiss_question(window, cx);
                    log(self, "Dismissed the agent's questions from your phone".into(), cx);
                    return reply(ok);
                }
                if let Some((id, title, _)) = self.approval_for(&pane.id) {
                    self.answer_approval_id(id, kind == "approve", cx);
                    log(self, format!("{} “{title}” from your phone", if kind == "approve" { "Approved" } else { "Declined" }), cx);
                    return reply(ok);
                }
                if is_orchestrator(&pane.id) {
                    return reply(if kind == "interrupt" { ok } else { json!({ "t": "ack", "ok": false, "error": "That orchestrator isn't waiting on anything." }) });
                }
                if kind == "approve" {
                    self.execute(Command::Approve(target), window, cx);
                    log(self, "Approved from your phone".into(), cx);
                } else {
                    // Esc cancels the pending request in Claude Code and Codex, and stops a running turn.
                    self.execute(Command::Interrupt(target), window, cx);
                    log(self, if kind == "decline" { "Declined from your phone".into() } else { "Interrupted from your phone".into() }, cx);
                }
                reply(ok);
            }
            "pane.close" if req["removeWorktree"] == true && pane.worktree.is_some() => {
                log(self, format!("Closed from {}", crate::connect::peer_of(&device).and_then(crate::connect::peer_name).unwrap_or_else(|| "your phone".into())), cx);
                let removed = self.run_discard(pane, cx);
                reply_when_done(cx.spawn(async move |_, _| removed.await.map(|_| ())), reply, cx);
            }
            "pane.close" => {
                self.execute(Command::Close(target), window, cx);
                reply(ok);
            }
            "pane.archive" => {
                let restore = req["restore"] == true;
                self.execute(Command::Archive { target, restore }, window, cx);
                self.mobile_broadcast(&pane.id, true, cx);
                reply(ok);
            }
            "pane.convert" => self.convert_pane(
                &pane.id,
                move |done| {
                    reply(match done {
                        Ok(()) => ok,
                        Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
                    })
                },
                cx,
            ),
            "pane.setup.cancel" => {
                let Some(setup) = self.state.read(cx).pane_setups.get(&pane.id).cloned() else {
                    return reply(json!({ "t": "ack", "ok": false, "error": "No setup in progress for that agent." }));
                };
                terminal::cancel_and_cleanup_setup(pane.id.clone(), setup, self.events.clone());
                reply(ok);
            }
            "pane.setup.retry" => {
                let start_anyway = req["startAnyway"] == true;
                let error = match self.state.read(cx).pane_setups.get(&pane.id) {
                    None => Some("No setup record for that agent."),
                    Some(s) if start_anyway && s.can_start_anyway().is_none() => Some("Can't start anyway from this failed step."),
                    Some(_) => None,
                };
                if let Some(error) = error {
                    return reply(json!({ "t": "ack", "ok": false, "error": error }));
                }
                self.trigger_setup_retry(&pane.id, start_anyway, cx);
                reply(ok);
            }
            "bg.stop" => {
                let id = req["taskId"].as_str().unwrap_or_default();
                if self.stop_bg_item_by_id(&pane.id, id, cx) {
                    log(self, "Stopped a background task from your phone".into(), cx);
                    reply(ok);
                } else {
                    reply(json!({ "t": "ack", "ok": false, "error": "That task isn't running anymore." }));
                }
            }
            // A paired machine's popover shows the output of what runs here for this pane.
            "bg.tail" => {
                let id = req["taskId"].as_str().unwrap_or_default();
                reply(match self.bg_output_of(&pane.id, id, cx) {
                    Some((tail, log)) => json!({ "t": "ack", "ok": true, "tail": tail, "log": log }),
                    None => json!({ "t": "ack", "ok": false, "error": "That task isn't running anymore." }),
                });
            }
            other => reply(json!({ "t": "error", "error": format!("unknown request {other}") })),
        }
    }

    /// Brings the pane's questions to the front of the queue; false if it has none.
    fn front_question(&mut self, pane: &str) -> bool {
        let Some(i) = self.questions.iter().position(|q| q.pane_id == pane) else { return false };
        if let Some(q) = self.questions.remove(i) {
            self.questions.push_front(q);
        }
        true
    }

    fn mobile_models_get(&mut self, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        let provider = req["provider"]
            .as_str()
            .filter(|p| !p.is_empty() && *p != "default")
            .map_or_else(|| s.default_provider_id(), str::to_string);
        let has_model_arg = s.providers.iter().any(|p| p.id == provider && p.model_arg.is_some());
        let agent_models = s.agent_models.clone();
        let cached_harness = self.welcome.harness_models.clone();
        let cached_provider = self.models.get(&provider).cloned();
        let needs_harness = (provider == "winfer" || HARNESS_BACKENDS.contains(&provider.as_str())) && cached_harness.is_none();

        cx.spawn(async move |this, cx| {
            // Read fresh: winfer code chats save their last model to this config.
            let defaults = if provider == "winfer" {
                let cfg = tauri::async_runtime::spawn_blocking(harness::config::Config::load).await.ok();
                cfg.map(|c| ((!c.model.is_empty()).then_some(c.model), c.effort))
            } else {
                None
            };

            let harness_models = if needs_harness {
                let list = tauri::async_runtime::spawn_blocking(harness::backend::all_models).await.unwrap_or_default();
                let mapped: Vec<crate::code::protocol::ModelInfo> = list
                    .into_iter()
                    .map(|m| crate::code::protocol::ModelInfo { spec: m.spec, label: m.label, detail: m.detail, efforts: m.efforts })
                    .collect();
                Some(mapped)
            } else {
                cached_harness
            };

            let mut list = provider_models_json(&provider, harness_models.as_deref(), cached_provider.as_deref());
            let mut fetched_provider: Option<Vec<ProviderModelInfo>> = None;
            if list.is_empty() && provider != "winfer" && has_model_arg && cached_provider.is_none() {
                let p = provider.clone();
                let found = tauri::async_runtime::spawn(async move {
                    providers::providers_models(p).await.ok().and_then(|m| serde_json::to_value(m).ok())
                })
                .await
                .ok()
                .flatten();
                let parsed: Vec<ProviderModelInfo> = found.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                list = provider_models_json(&provider, None, Some(&parsed));
                fetched_provider = Some(parsed);
            }

            // What `pane.new` without a model really starts with.
            let default_model = super::welcome::default_model(&provider, &agent_models, defaults.as_ref().and_then(|(m, _)| m.as_deref()));
            let default_effort = if provider == "winfer" {
                defaults.as_ref().and_then(|(_, e)| e.clone())
            } else {
                None
            };
            let default_efforts = model_efforts(&provider, None);

            let _ = this.update(cx, |this, _| {
                if needs_harness {
                    this.welcome.harness_models = harness_models;
                }
                if let Some(parsed) = fetched_provider {
                    this.models.insert(provider.clone(), parsed);
                }
            });

            reply(json!({
                "t": "models",
                "provider": provider,
                "models": list,
                "defaultModel": default_model,
                "defaultEffort": default_effort,
                "defaultEfforts": default_efforts,
            }));
        })
        .detach();
    }

    pub(super) fn mobile_new_pane(&mut self, req: &Value, cx: &mut Context<Self>) -> Value {
        let s = self.state.read(cx);
        let Some(ws) = s.workspaces.iter().find(|w| Some(w.id.as_str()) == req["workspaceId"].as_str()).map(|w| w.id.clone()) else {
            return json!({ "t": "ack", "ok": false, "error": "That workspace is gone." });
        };
        let wanted = req["provider"].as_str().filter(|p| *p != "default").map_or_else(|| s.default_provider_id(), str::to_string);
        let Some(name) = s.providers.iter().find(|p| p.id == wanted && p.installed).map(|p| p.name.clone()) else {
            return json!({ "t": "ack", "ok": false, "error": "That agent isn't installed on the desktop." });
        };
        // Only WinferCode chats take a permission mode and files with their first message.
        let chat = wanted == "winfer";
        let req = match crate::code::mobile::with_uploads(req, chat) {
            Ok(req) => req,
            Err(e) => return json!({ "t": "ack", "ok": false, "error": e }),
        };
        let prompt = req["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let model = req["model"].as_str().map(str::trim).filter(|m| !m.is_empty()).map(str::to_string);
        let effort = req["effort"].as_str().map(str::trim).filter(|e| !e.is_empty() && *e != "default").map(str::to_string);
        let mode = chat.then(|| req["mode"].as_str().map(str::trim).and_then(crate::code::protocol::Mode::parse).map(|m| m.id().to_string())).flatten();
        let attachments = if chat { crate::code::state::attachments_from_json(&req["attachments"]) } else { Vec::new() };
        let what = prompt.as_ref().map_or(String::new(), |p| format!(": {}", p.chars().take(80).collect::<String>()));
        // `worktree` (feature `start.worktree`): a new worktree or the current branch; else the project's setting.
        let worktree = req["worktree"].as_bool().or_else(|| s.workspaces.iter().find(|w| w.id == ws).map(|w| w.use_worktrees));
        let worktree_branch = req["worktreeBranch"].as_str().map(str::trim).filter(|b| !b.is_empty()).map(str::to_string);
        let opts = AddPane { workspace_id: Some(ws.clone()), prompt, attachments, model, effort, mode, worktree, worktree_branch, ..Default::default() };
        // An agent starts as a thread of the user's own (a shell as a plain pane).
        let id = match self.start_session(&wanted, opts, cx) {
            Ok((_, pane)) => pane,
            Err(e) => return json!({ "t": "ack", "ok": false, "error": e }),
        };
        self.update_state(cx, |s| s.log_activity(&ws, format!("Started {name} from your phone{what}"), Some(wanted.clone())));
        // Started right away: the desktop may show another workspace, and a tile only starts when drawn.
        self.start_detached(&id, cx);
        json!({ "t": "ack", "ok": true, "paneId": id })
    }

    /// `changes.get` / `changes.diff` (feature `changes`): the thread's changed files against its
    /// base branch, or one file's diff. git runs on a thread of its own.
    fn mobile_changes(&self, pane: &Pane, kind: &str, req: &Value, reply: impl Fn(Value) + Send + 'static) {
        let (root, branch, base) = match &pane.worktree {
            Some(w) => (w.path.clone(), Some(w.branch.clone()), Some(w.base.clone()).filter(|b| !b.is_empty())),
            None => (pane.cwd.clone(), self.sidebar.heads.get(&pane.cwd).cloned().flatten(), None),
        };
        if root.is_empty() {
            return reply(json!({ "t": "ack", "ok": false, "error": "This thread has no folder." }));
        }
        let (pane_id, path, diff) = (pane.id.clone(), req["path"].as_str().unwrap_or_default().to_string(), kind == "changes.diff");
        std::thread::spawn(move || {
            use winfer_core::change_summary::{file_patch, phone_changes, worktree_changes};
            let root_path = winfer_core::folders::expand(&root);
            let found = match worktree_changes(&root_path, base.as_deref()) {
                Ok(found) => found,
                Err(e) => return reply(json!({ "t": "ack", "ok": false, "error": format!("Couldn't read the changes: {e}") })),
            };
            if diff {
                const MAX: usize = 256 << 10;
                let Some(mut text) = file_patch(&found.1, &path) else {
                    return reply(json!({ "t": "ack", "ok": false, "error": "That file has no changes." }));
                };
                let cut = text.len() > MAX;
                if cut {
                    let mut end = MAX;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    text.truncate(end);
                }
                return reply(json!({ "t": "diff", "paneId": pane_id, "path": path, "diff": text, "cut": cut }));
            }
            let mut out = phone_changes(&found.0);
            out["t"] = json!("changes");
            out["paneId"] = json!(pane_id);
            out["branch"] = json!(branch);
            out["base"] = json!(base);
            reply(out);
        });
    }

    /// The agent's session on disk: its provider and what `mobile::mobile_thread` reads.
    fn thread_source(&self, pane: &Pane) -> Option<(String, String)> {
        if pane.provider == "winfer" {
            return pane.session_id.clone().map(|s| ("winfer".to_string(), s));
        }
        self.meters.context.get(&pane.id).and_then(|c| Some((c["provider"].as_str().unwrap_or(&pane.provider).to_string(), c["source"].as_str()?.to_string())))
    }

    /// `media {path}` / `media {toolId, image}` (feature `pictures`): a picture the thread shows.
    fn mobile_picture(&self, pane: Pane, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        use crate::code::mobile::{NOT_NAMED, asked_picture, names_picture, picture};
        // The thread as the phone has it: the running chat's, else the session on disk.
        let live = self.chat(&pane.id).filter(|_| pane.provider == "winfer").map(|m| asked_picture(&m.read(cx).state, req));
        let (path, session) = (req["path"].as_str().map(str::to_string), self.thread_source(&pane));
        let cwd = pane.worktree.as_ref().map_or(pane.cwd, |w| w.path.clone());
        cx.spawn(async move |_, _| {
            let source = match (live, path, session) {
                (Some(found), ..) => found,
                (None, Some(path), Some((provider, from))) => {
                    let list = tauri::async_runtime::spawn(mobile::mobile_thread(provider, from, Some(500))).await.ok().flatten().unwrap_or_default();
                    if list.iter().any(|m| names_picture(&m.text, &path)) { Ok(path) } else { Err(NOT_NAMED.to_string()) }
                }
                _ => Err("That chat isn't open.".to_string()),
            };
            let shown = match source {
                Ok(source) => tauri::async_runtime::spawn_blocking(move || picture(&source, &cwd)).await.map_err(|e| e.to_string()).and_then(|r| r),
                Err(e) => Err(e),
            };
            reply(shown.unwrap_or_else(|e| json!({ "t": "ack", "ok": false, "error": e })));
        })
        .detach();
    }

    /// The phone's thread: the agent's session when winfer can read it, else the screen.
    fn mobile_thread(&mut self, pane: Pane, limit: usize, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        let source = self.thread_source(&pane);
        cx.spawn(async move |_, _| {
            if let Some((provider, from)) = source {
                let found = tauri::async_runtime::spawn(mobile::mobile_thread(provider.clone(), from, Some(limit))).await.ok().flatten();
                if let Some(list) = found.filter(|l| !l.is_empty()) {
                    return reply(json!({ "t": "thread", "paneId": pane.id, "messages": list, "source": provider }));
                }
            }
            let screen = SESSIONS.get(&pane.id).map(|s| s.read_text(120)).unwrap_or_default();
            let screen = screen.trim_end();
            let messages = if screen.is_empty() { json!([]) } else { json!([{ "id": "screen", "role": "assistant", "text": format!("```\n{screen}\n```"), "ts": now_ms() }]) };
            reply(json!({ "t": "thread", "paneId": pane.id, "messages": messages, "source": "screen" }));
        })
        .detach();
    }
}

fn request_pane_id(req: &Value) -> Option<&str> {
    req["paneId"].as_str().or_else(|| req["pane"].as_str())
}

#[cfg(test)]
mod tests {
    use super::agent_api::{Ask, AskOption, PendingQuestions};
    use super::{HomeAsk, Root, SetupPhase, from_task, model_efforts, orchestrator_pane_stub, provider_models_json, question_request, questions_form, queue_asks, setup_json, task_json, turn_end_finishes};
    use serde_json::json;
    use crate::code::protocol::ModelInfo;
    use std::time::Instant;

    #[test]
    fn a_turns_end_makes_a_working_pane_done_without_the_hook() {
        use crate::model::AgentStatus::*;
        assert!(turn_end_finishes(Working, false, false));
        assert!(turn_end_finishes(NeedsInput, false, false), "its question went with the turn");
        assert!(!turn_end_finishes(Done, false, false), "the hook came first");
        assert!(!turn_end_finishes(Error, false, false));
        assert!(!turn_end_finishes(Idle, false, false), "a restored chat's old turns");
        assert!(!turn_end_finishes(Working, true, false));
        assert!(!turn_end_finishes(Working, false, true), "the next turn runs already");
    }

    #[test]
    fn home_questions_keep_their_turn() {
        let ask = |pane: &str, id: &str| HomeAsk { pane: pane.into(), id: id.into(), chat: true };
        let task = ask("home-task-1", "a");
        let queue = queue_asks(&[], vec![task.clone()]);
        // The conductor asks too (listed first among the pending): the phone's question stays put.
        let queue = queue_asks(&queue, vec![ask("home-orch", "b"), task.clone()]);
        assert_eq!(queue, vec![task, ask("home-orch", "b")]);
        let queue = queue_asks(&queue, vec![ask("home-orch", "b")]);
        assert_eq!(queue, vec![ask("home-orch", "b")]);
        assert!(queue_asks(&queue, Vec::new()).is_empty());
    }

    #[test]
    fn a_task_question_says_whose_it_is() {
        let ask = Ask { header: None, question: "Which?".into(), options: vec![AskOption { label: "A".into(), description: None }], multi: false };
        let p = PendingQuestions { pane_id: "home-task-1".into(), questions: vec![ask], answers: vec![], asked_at: Instant::now(), call: "c".into() };
        let r = from_task(question_request(&p), Some("Task 2 · api".into()));
        assert_eq!((r.kind, r.text.as_str()), ("question", "Task 2 · api\nWhich?"));
        assert_eq!(r.options.map(|o| o.len()), Some(2));
        assert_eq!(from_task(question_request(&p), None).text, "Which?");
    }

    #[test]
    fn home_tasks_reach_the_phone() {
        use super::super::home::{HomeTask, Stage, TaskMode};
        let t = HomeTask { id: "t1".into(), number: 1, goal: "g".repeat(500), stage: Stage::NeedsYou, mode: TaskMode::Remote, updated: 2, ..Default::default() };
        let v = task_json(&t, vec!["pane-1"], Some("mini".into()), None);
        assert_eq!((v["stage"].as_str(), v["mode"].as_str(), v["updatedAt"].as_u64()), (Some("needs-you"), Some("remote"), Some(2000)));
        assert_eq!(v["goal"].as_str().map(str::len), Some(400));
        assert_eq!(v["panes"][0], "pane-1");
        assert_eq!(v["machine"], "mini");
        assert!(v.get("orchestrator").is_none());
        assert!(v.get("orchestratorState").is_none());
    }

    #[test]
    fn fork_task_json_exposes_orchestrator_pane_and_state() {
        use super::super::home::{HomeTask, Stage, TaskMode};
        let t = HomeTask {
            id: "t7".into(),
            number: 7,
            goal: "Refactor auth".into(),
            name: "Auth refactor".into(),
            workspace: "winfer".into(),
            workspace_id: Some("w-1".into()),
            stage: Stage::Checking,
            mode: TaskMode::Fork,
            updated: 10,
            ..Default::default()
        };
        let state = serde_json::json!({ "status": "working", "message": "Running tests", "request": null, "reply": null, "config": null, "background": [], "updatedAt": 10000 });
        let v = task_json(&t, vec!["p-1", "p-2"], None, Some(state));
        assert_eq!(v["name"], "Auth refactor");
        assert_eq!(v["workspaceId"], "w-1");
        assert_eq!(v["orchestrator"], crate::voice::task_pane("t7"));
        assert_eq!(v["orchestratorState"]["status"], "working");
        assert_eq!(v["orchestratorState"]["message"], "Running tests");

        // Light tasks do not expose an orchestrator pane id.
        let light = HomeTask { id: "t8".into(), number: 8, goal: "Fix bug".into(), mode: TaskMode::Light, ..Default::default() };
        let lv = task_json(&light, vec!["p-3"], None, None);
        assert!(lv.get("orchestrator").is_none());
        assert!(lv.get("name").is_none());
    }

    #[test]
    fn task_orchestrator_stub_carries_workspace_and_saved_session() {
        use super::super::home::{HomeTask, TaskMode};
        let t = HomeTask {
            id: "t5".into(),
            number: 5,
            goal: "Plan cache".into(),
            workspace_id: Some("w-mob".into()),
            session: Some("sess-123".into()),
            mode: TaskMode::Fork,
            ..Default::default()
        };
        let stub = orchestrator_pane_stub(&crate::voice::task_pane("t5"), Some(&t));
        assert_eq!(stub.id, "home-task-t5");
        assert_eq!(stub.provider, "winfer");
        assert_eq!(stub.title, "Task 5");
        assert_eq!(stub.workspace_id, "w-mob");
        assert_eq!(stub.session_id.as_deref(), Some("sess-123"));

        let cond = orchestrator_pane_stub(crate::voice::CONDUCTOR, None);
        assert_eq!(cond.id, crate::voice::CONDUCTOR);
        assert_eq!(cond.title, "Home");
    }

    #[test]
    fn a_setup_reaches_other_machines_without_its_output_once_done() {
        use winfer_core::setup::{SetupStepId, ThreadSetup};
        assert!(setup_json(None).is_null());

        let mut setup = ThreadSetup::new_worktree("/code/web", 100);
        setup.start_step(SetupStepId::FetchBase, 100);
        setup.complete_step(SetupStepId::FetchBase, 200, Some("From github.com"));
        let running: ThreadSetup = serde_json::from_value(setup_json(Some(&setup))).unwrap();
        assert_eq!(running, setup);

        setup.start_step(SetupStepId::StartAgent, 200);
        setup.complete_step(SetupStepId::StartAgent, 300, None);
        let done: ThreadSetup = serde_json::from_value(setup_json(Some(&setup))).unwrap();
        assert!(done.phase == SetupPhase::Done && done.steps.iter().all(|s| s.output.is_empty()));
        assert_eq!(done.total_duration_ms(), setup.total_duration_ms());
    }

    #[test]
    fn signature_ignores_nested_orchestrator_timestamps() {
        let a = serde_json::json!({
            "id": "home-orch",
            "updatedAt": 100,
            "tasks": [{ "id": "t1", "orchestratorState": { "status": "working", "updatedAt": 100 } }]
        });
        let b = serde_json::json!({
            "id": "home-orch",
            "updatedAt": 999,
            "tasks": [{ "id": "t1", "orchestratorState": { "status": "working", "updatedAt": 999 } }]
        });
        let c = serde_json::json!({
            "id": "home-orch",
            "updatedAt": 999,
            "tasks": [{ "id": "t1", "orchestratorState": { "status": "idle", "updatedAt": 999 } }]
        });
        assert_eq!(Root::signature(&a), Root::signature(&b));
        assert_ne!(Root::signature(&b), Root::signature(&c));
    }

    #[test]
    fn default_model_is_what_a_pane_without_one_starts_with() {
        use super::super::welcome::default_model;
        let saved: std::collections::HashMap<String, String> = [("winfer".to_string(), "claude/sonnet".to_string())].into();
        // The agent's saved model goes to `--model`, so it beats winfer code's own last-used model.
        assert_eq!(default_model("winfer", &saved, Some("agy/gemini-4-neon")).as_deref(), Some("claude/sonnet"));
        assert_eq!(default_model("winfer", &Default::default(), Some("agy/gemini-4-neon")).as_deref(), Some("agy/gemini-4-neon"));
        assert_eq!(default_model("codex", &Default::default(), Some("agy/gemini-4-neon")), None);
    }

    #[test]
    fn only_the_user_agrees_to_an_order() {
        use winfer_connect::pairing::Kind;
        assert!(super::may_order("7", None), "a phone");
        assert!(super::may_order("c7", Some(Some(Kind::Desktop))), "a click on another machine");
        assert!(!super::may_order("tool-c7", Some(Some(Kind::Desktop))), "an agent there");
        assert!(!super::may_order("c7", Some(Some(Kind::Server))) && !super::may_order("c7", Some(None)));
        let (request, question) = super::order_request("s1", "Order the server box?\n\n$40 a month".into());
        assert_eq!((request.kind, question.as_str()), ("approval", "Order the server box?"));
        assert_eq!(json!(request)["order"]["id"], "s1", "what a yes has to name");
    }

    #[test]
    fn questions_show_progress_and_a_free_text_row() {
        let ask = |q: &str| Ask { header: Some("DB".into()), question: q.into(), options: vec![AskOption { label: "pg".into(), description: None }], multi: true };
        let p = PendingQuestions { pane_id: "p".into(), questions: vec![ask("Which?"), ask("Next?")], answers: vec![], asked_at: Instant::now(), call: "c".into() };
        let r = question_request(&p);
        assert_eq!(r.text, "DB (1/2)\nWhich?\n(Several apply? Type them, comma-separated.)");
        assert_eq!(r.options.unwrap()[1].label, "Type something");
    }

    #[test]
    fn an_ask_user_form_lists_what_is_left_to_answer() {
        let ask = |q: &str, d: Option<&str>| Ask { header: Some("DB".into()), question: q.into(), options: vec![AskOption { label: "pg".into(), description: d.map(str::to_string) }], multi: false };
        let p = PendingQuestions { pane_id: "p".into(), questions: vec![ask("Which?", None), ask("Next?", Some("fast"))], answers: vec!["pg".into()], asked_at: Instant::now(), call: "c1".into() };
        let f = questions_form(&p);
        assert_eq!(f, json!({ "id": "c1", "offset": 1, "questions": [{ "header": "DB", "question": "Next?", "options": [{ "label": "pg", "detail": "fast" }], "multi": false }] }));
    }

    #[test]
    fn provider_models_respect_explicit_empty_efforts_and_strip_prefix() {
        let harness = vec![
            ModelInfo { spec: "claude/opus".into(), label: "Opus".into(), detail: "Deep".into(), efforts: Some(vec!["low".into(), "high".into()]) },
            ModelInfo { spec: "claude/haiku".into(), label: "Haiku".into(), detail: String::new(), efforts: Some(vec![]) },
            ModelInfo { spec: "codex/gpt-5".into(), label: "GPT-5".into(), detail: String::new(), efforts: None },
        ];
        let claude = provider_models_json("claude", Some(&harness), None);
        assert_eq!(claude.len(), 2);
        assert_eq!(claude[0]["id"], "opus");
        assert_eq!(claude[0]["efforts"], serde_json::json!(["default", "low", "high"]));
        assert_eq!(claude[1]["id"], "haiku");
        assert_eq!(claude[1]["efforts"], serde_json::json!([]));

        let winfer = provider_models_json("winfer", Some(&harness), None);
        assert_eq!(winfer.len(), 3);
        assert_eq!(winfer[0]["id"], "claude/opus");
        assert_eq!(model_efforts("codex", None), vec!["default", "low", "medium", "high", "xhigh"]);
    }

    #[test]
    fn pane_archive_request_extracts_pane_id_and_signature_tracks_archived() {
        use super::{Root, request_pane_id};

        assert_eq!(request_pane_id(&serde_json::json!({"t": "pane.archive", "paneId": "p1", "restore": false})), Some("p1"));
        assert_eq!(request_pane_id(&serde_json::json!({"t": "pane.archive", "pane": "p2", "restore": true})), Some("p2"));
        assert_eq!(request_pane_id(&serde_json::json!({"t": "pane.archive"})), None);

        let live = serde_json::json!({"id": "p1", "archived": false, "status": "idle", "updatedAt": 1});
        let archived = serde_json::json!({"id": "p1", "archived": true, "status": "idle", "updatedAt": 2});
        assert_ne!(Root::signature(&live), Root::signature(&archived));
    }
}
