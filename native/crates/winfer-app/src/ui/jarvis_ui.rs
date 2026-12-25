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
use winfer_core::jarvis_policy::{
    ApprovalError, CapabilityProfile, Channel, ConfirmReason, ConfirmRequest, Denial, Fingerprint, GrantId, LogEntry, NeverTouchList, PaneKind, Policy,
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
    /// What the grant is looked up by when the call comes again: the action as the app sends
    /// it. The helper's request is about the action it resolved at the screen (the element's
    /// label, app, address filled in), whose fingerprint the app never sees.
    pub key: Fingerprint,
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
    /// (The app's tools ask the helper directly, to see a missing permission.)
    #[cfg_attr(not(test), allow(dead_code))]
    fn check(&mut self, action: &ProposedAction, turn: &TurnInfo) -> Result<Verdict, String>;
    fn perform(&mut self, action: &ProposedAction, turn: &TurnInfo, grant: Option<GrantId>) -> Result<Response, String>;
}

/// What the browser gate (`winfer mcp-filter` in front of the conductor's browser) is told
/// about a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BrowserVerdict {
    Allow,
    Deny(String),
    /// The user is asked: the call waits for the card.
    Hold,
}

/// A browser call waiting for its card.
struct Hold {
    call: String,
    request: RequestId,
    action: ProposedAction,
}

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

    pub fn url_blocked(&self, url: &str) -> bool {
        self.policy.never_touch.check_url(url).is_some()
    }

    pub fn set_auto_approve(&mut self, on: bool) {
        self.policy.auto_approve = on;
    }

    pub fn set_profile(&mut self, profile: CapabilityProfile) {
        self.policy.profile = profile;
    }

    pub fn has_holds(&self) -> bool {
        !self.holds.is_empty()
    }

    /// The user made a new request: a new turn for the injection rule.
    pub fn begin_turn(&mut self, request: &str) {
        self.turn = Turn::new(request);
        self.request = request.to_string();
    }

    /// The user steered a running turn: keep the earlier request's words and any taint.
    pub fn steer_turn(&mut self, request: &str) {
        self.turn.append(request);
        if !self.request.is_empty() {
            self.request.push('\n');
        }
        self.request.push_str(request);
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

    fn add_card(&mut self, request: ConfirmRequest, origin: Origin, key: Fingerprint) {
        self.cards.retain(|c| c.request.id != request.id && c.request.fingerprint != request.fingerprint && c.key != key);
        self.cards.push(Card { request, origin, key });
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
                let key = r.fingerprint.clone();
                self.add_card(r, Origin::App, key);
                Gate::Reply(text)
            }
            Verdict::Deny(d) => Gate::Reply(denied_text(&d)),
        }
    }

    /// A computer action's grant, if the user agreed to exactly it (used up here).
    pub fn helper_grant(&mut self, action: &ProposedAction, now: u64) -> Option<GrantId> {
        self.prune(now);
        self.take_grant(&action.fingerprint(), Origin::Helper)
    }

    /// The helper's verdict on the computer action `action` (as the app sends it): `None` go
    /// ahead; else what the model is told (a question becomes a card).
    pub fn helper_verdict(&mut self, verdict: Verdict, action: &ProposedAction) -> Option<String> {
        match verdict {
            Verdict::Allow(_) => None,
            Verdict::Ask(r) => {
                let text = ask_text(&r);
                self.add_card(r, Origin::Helper, action.fingerprint());
                Some(text)
            }
            Verdict::Deny(d) => Some(denied_text(&d)),
        }
    }

    /// A computer action: the helper checks it, asks through the app, and performs it (all at
    /// once; the app's tools do the same in steps, `ui/desktop/computer.rs`).
    #[cfg(test)]
    pub fn gate_helper(&mut self, action: &ProposedAction, now: u64, helper: &mut dyn HelperTool) -> Result<String, String> {
        let turn = self.turn_info();
        let grant = self.helper_grant(action, now);
        if grant.is_none()
            && let Some(text) = self.helper_verdict(helper.check(action, &turn)?, action)
        {
            return Ok(text);
        }
        performed(helper.perform(action, &turn, grant)?).map(|v| v.to_string())
    }

    /// A browser call at the point it runs (`call`: the gate's request). `also`: other pages it
    /// may act on (what the browser server reported, beside what the app sees): never-touch
    /// pages among them refuse it too.
    pub fn gate_browser(&mut self, call: &str, action: &ProposedAction, also: &[String], now: u64) -> BrowserVerdict {
        for url in also {
            if let Some(b) = self.policy.never_touch.check_url(url) {
                return BrowserVerdict::Deny(format!("Refused: {} (never touched).", b.reason));
            }
        }
        match self.gate(action, now) {
            Gate::Run => BrowserVerdict::Allow,
            Gate::Reply(text) => match self.cards.iter().rev().find(|c| c.request.fingerprint == action.fingerprint()) {
                Some(c) => {
                    self.holds.push(Hold { call: call.to_string(), request: c.request.id.clone(), action: action.clone() });
                    BrowserVerdict::Hold
                }
                None => BrowserVerdict::Deny(text),
            },
        }
    }

    /// Whether question `id` holds a waiting browser call (no retry needed).
    pub fn is_held(&self, id: &RequestId) -> bool {
        self.holds.iter().any(|h| &h.request == id)
    }

    /// Held browser calls whose card was answered or ran out: their answers (`Ok`: run it).
    pub fn settle_holds(&mut self, now: u64) -> Vec<(String, Result<(), String>)> {
        self.prune(now);
        let mut done = Vec::new();
        for h in std::mem::take(&mut self.holds) {
            let open = self.cards.iter().any(|c| c.request.id == h.request);
            if self.policy.auto_approve {
                self.cards.retain(|c| c.request.id != h.request);
                self.policy.broker.decline(&h.request);
                done.push((h.call, self.policy.authorize(&h.action, &self.turn, None, now).map(drop).map_err(|d| denied_text(&d))));
            } else if let Some(g) = self.take_grant(&h.action.fingerprint(), Origin::App) {
                done.push((h.call, self.policy.authorize(&h.action, &self.turn, Some(&g), now).map(drop).map_err(|d| denied_text(&d))));
            } else if !open {
                done.push((h.call, Err("Refused: the user didn't allow it.".to_string())));
            } else {
                self.holds.push(h);
            }
        }
        done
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
        self.keep_grant(card.key.clone(), id, card.origin);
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

/// What a performed computer action came back with: its result, or what the model is told.
pub(super) fn performed(r: Response) -> Result<Value, String> {
    match r {
        Response::Done { result } => Ok(result),
        Response::Denied(d) => Err(denied_text(&d)),
        Response::Unavailable { reason } => Err(format!("Not done: {reason}.")),
        Response::Error { message } => Err(message),
        other => Err(format!("unexpected answer from the desktop helper: {other:?}")),
    }
}

/// The helper, over its socket (blocking: call it off the UI thread for computer actions).
pub(super) struct HelperPort;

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
            Response::Missing { reason, .. } => Err(format!("Not done: {reason}.")),
            other => Err(format!("unexpected answer from the desktop helper: {other:?}")),
        }
    }
    fn perform(&mut self, action: &ProposedAction, turn: &TurnInfo, grant: Option<GrantId>) -> Result<Response, String> {
        helper::with(|c| c.tool().perform(action.clone(), turn.clone(), grant.clone()))
    }
}

/// Tool calls that aren't actions (the tool list itself).
const NOT_ACTIONS: &[&str] = &["__plugin_tools"];

/// A browser call as the policy sees it, and other pages to keep it off. The page: the tab the
/// app saw the conductor's browser drive (`seen`), else the one the browser server reported;
/// both count for the never-touch list. The element: its label in the server's last snapshot
/// (not the model's words), with the model's description beside it (the stricter class wins).
pub(super) fn browser_action(tool: &str, args: &Value, seen: Option<String>, reported: Option<&str>, snapshot_label: Option<&str>) -> (ProposedAction, Vec<String>) {
    let seen = seen.filter(|u| !u.is_empty());
    let reported = reported.filter(|u| !u.is_empty()).map(str::to_string);
    let also: Vec<String> = reported.iter().filter(|r| Some(*r) != seen.as_ref()).cloned().collect();
    let model = args["element"].as_str().filter(|e| !e.is_empty());
    let element_label = match (snapshot_label.filter(|l| !l.is_empty()), model) {
        (Some(l), Some(m)) if l != m => Some(format!("{l} ({m})")),
        (Some(l), _) => Some(l.to_string()),
        (None, m) => m.map(str::to_string),
    };
    let context = ToolContext { page_url: seen.or(reported), element_label, ..Default::default() };
    (ProposedAction::Tool(ToolCall { name: tool.to_string(), args: args.clone(), context }), also)
}

/// Whether Jarvis's app-side policy should auto-approve actions (still enforcing never-touch and
/// "Local only"): true when Settings → Jarvis → "Act without asking" is on, OR when auto-approve
/// / Autopilot (YOLO) is enabled for Home's conductor provider (`winfer`) in agent or WinferCode settings.
pub(super) fn should_auto_approve(helper_auto_approve: bool, state_auto_approve: &[String], conductor_provider: &str, harness_mode: Option<&str>) -> bool {
    helper_auto_approve
        || state_auto_approve.iter().any(|p| p == conductor_provider)
        || harness_mode.is_some_and(|m| m.eq_ignore_ascii_case("yolo") || m.eq_ignore_ascii_case("autopilot"))
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Root {
    fn jarvis_sync_policy_inner(&mut self, read_harness_disk: bool, cx: &App) {
        self.desktop.jarvis.set_never_touch(helper::never_touch());
        self.desktop.jarvis.set_profile(if crate::local_tier::on() {
            CapabilityProfile::local(false)
        } else {
            CapabilityProfile::cloud()
        });
        let harness_mode = self
            .harness_page
            .settings
            .as_ref()
            .and_then(|s| s["mode"].as_str())
            .map(str::to_string)
            .or_else(|| {
                read_harness_disk.then(|| {
                    if winfer_backend::harness::config::Config::load().mode == winfer_backend::harness::event::Mode::Yolo {
                        "yolo".to_string()
                    } else {
                        String::new()
                    }
                })
            });
        let auto = should_auto_approve(
            helper::auto_approve(),
            &self.state.read(cx).auto_approve,
            super::settings_harness::WINFER_PROVIDER,
            harness_mode.as_deref(),
        );
        self.desktop.jarvis.set_auto_approve(auto);
    }

    /// Syncs the app's Jarvis policy with the helper's never-touch list, "Act without asking",
    /// "Local only" capability tier, and the conductor provider's YOLO / auto-approve settings.
    pub(super) fn jarvis_sync_policy(&mut self, cx: &App) {
        self.jarvis_sync_policy_inner(true, cx);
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
            // winfer's own browser tools (`browser_click`, `browser_drag`): the page the app sees.
            return browser_action(tool, a, self.browser.read(cx).agent_url(""), None, None).0;
        }
        ProposedAction::Tool(ToolCall { name: tool.to_string(), args: a.clone(), context })
    }

    /// The browser gate's question (`__browser_gate`, from `winfer mcp-filter` in front of the
    /// conductor's browser, whatever backend runs it): may this browser call run? `None`: held
    /// until the user answered its card (answered then by [`Self::jarvis_settle`]).
    pub(super) fn jarvis_browser_gate(&mut self, call: &str, pane_id: &str, q: &Value, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        use winfer_backend::mcp::GATE_ALLOW;
        let tool = q["tool"].as_str().unwrap_or_default();
        let args = q["args"].clone();
        // An answer-only turn (Phase 3a) may only read.
        if let Some(why) = self.listen_refuses(pane_id, tool, &args) {
            return Some(why);
        }
        if pane_id != CONDUCTOR || !self.desktop_prefs(cx).on {
            return Some(GATE_ALLOW.into());
        }
        self.jarvis_sync_policy(cx);
        let seen = self.browser.read(cx).agent_url("");
        let (action, also) = browser_action(tool, &args, seen, q["pageUrl"].as_str(), q["elementLabel"].as_str());
        match self.desktop.jarvis.gate_browser(call, &action, &also, now_ms()) {
            BrowserVerdict::Allow => {
                self.desktop.jarvis.note_tool(tool);
                Some(GATE_ALLOW.into())
            }
            BrowserVerdict::Deny(why) => Some(why),
            BrowserVerdict::Hold => {
                self.jarvis_show_cards(window, cx);
                None
            }
        }
    }

    /// Held browser calls get their answer.
    pub(super) fn jarvis_settle(&mut self) {
        for (call, r) in self.desktop.jarvis.settle_holds(now_ms()) {
            super::agent_api::respond(&call, true, r.map_or_else(|why| why, |()| winfer_backend::mcp::GATE_ALLOW.to_string()));
        }
    }

    /// Every second in desktop mode: held calls whose card ran out are refused; cards show.
    pub(super) fn jarvis_tick(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let has_holds = self.desktop.jarvis.has_holds();
        self.jarvis_sync_policy_inner(has_holds, cx);
        self.jarvis_settle();
        if on {
            self.jarvis_show_cards(window, cx);
        }
    }

    /// The gate for Home's conductor (see the module docs). `Ok(None)`: run the call as it came;
    /// `Ok(Some(args))`: run it with these (the app's yes stands in for the old `confirmed`);
    /// `Err(reply)`: answer the model with that instead.
    pub(super) fn jarvis_gate(&mut self, pane_id: &str, tool: &str, a: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Option<Value>, Result<String, String>> {
        // Computer actions take their own way through the helper (`ui/desktop/computer.rs`).
        if pane_id != CONDUCTOR || NOT_ACTIONS.contains(&tool) || tool.starts_with("computer_") || !self.desktop_prefs(cx).on {
            return Ok(None);
        }
        self.jarvis_sync_policy(cx);
        let now = now_ms();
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
    pub(super) fn jarvis_show_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            // The call waits at the browser gate: it goes on (or is refused) now.
            self.jarvis_settle();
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
                if self.orchestrator_step(cx).is_some() {
                    self.desktop.jarvis.steer_turn(text);
                } else {
                    self.desktop.jarvis.begin_turn(text);
                }
                text.to_string()
            }
            Some(Answer::Confirmed(note) | Answer::NeedsClick(note) | Answer::Declined(note)) => {
                self.jarvis_settle();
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
    use super::{Answer, Approvals, BrowserVerdict, CONDUCTOR, Gate, HelperBroker, HelperTool, Origin, browser_action, should_auto_approve};
    use serde_json::{Value, json};
    use winfer_core::jarvis_policy::{
        ANSWER_WINDOW_MS, ActionClass, ApprovalError, CapabilityProfile, Channel, Denial, Fingerprint, GrantId, LogDecision, NeverTouchList, PaneKind, Policy, ProposedAction, RequestId,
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

    /// As the real helper does, it fills in what it finds on screen before deciding.
    fn resolved(action: &ProposedAction) -> ProposedAction {
        let mut a = action.clone();
        if let ProposedAction::Computer(c) = &mut a {
            c.target.label = Some("Send".into());
            c.target.bundle_id = Some("com.apple.mail".into());
        }
        a
    }

    impl HelperTool for FakeHelper {
        fn check(&mut self, action: &ProposedAction, _: &TurnInfo) -> Result<Verdict, String> {
            let action = &resolved(action);
            let mut p = Policy::default();
            let v = p.check(action, &Turn::default(), 0);
            if let Verdict::Ask(r) = &v {
                self.open.push((r.id.clone(), r.requirement, r.fingerprint.clone()));
            }
            Ok(v)
        }
        fn perform(&mut self, action: &ProposedAction, _: &TurnInfo, grant: Option<GrantId>) -> Result<Response, String> {
            let action = &resolved(action);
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
        let click = ProposedAction::Computer(winfer_core::jarvis_policy::ComputerAction {
            kind: winfer_core::jarvis_policy::ComputerKind::Click,
            target: winfer_core::jarvis_policy::Target { app_name: Some("Mail".into()), element: Some("e1".into()), ..Default::default() },
            intent: "send the mail".into(),
            text: None,
            args: Value::Null,
        });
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
    fn browser_calls_wait_for_the_card() {
        let mut a = Approvals::default();
        let mut h = FakeHelper::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        // Reading a page and clicking a link just run.
        assert_eq!(a.gate_browser("c1", &browser("browser_snapshot", json!({}), "https://github.com/"), &[], 0), BrowserVerdict::Allow);
        assert_eq!(a.gate_browser("c2", &browser("browser_click", json!({ "element": "Issues tab", "ref": "e3" }), "https://github.com/"), &[], 0), BrowserVerdict::Allow);
        // Sending waits; the click answers the waiting call.
        let send = browser("browser_click", json!({ "element": "Send button", "ref": "e9" }), "https://mail.example.com/compose");
        assert_eq!(a.gate_browser("c3", &send, &[], 10), BrowserVerdict::Hold);
        let id = a.cards(20)[0].request.id.clone();
        assert!(a.is_held(&id));
        assert!(a.settle_holds(20).is_empty());
        assert!(a.click(&id, true, 30, &mut h).unwrap().contains("goes ahead"));
        assert_eq!(a.settle_holds(40), vec![("c3".to_string(), Ok(()))]);
        // A declined or expired card refuses the waiting call.
        let pay = browser("browser_click", json!({ "element": "Buy now", "ref": "e1" }), "https://shop.example/cart");
        assert_eq!(a.gate_browser("c4", &pay, &[], 100), BrowserVerdict::Hold);
        let done = a.settle_holds(100 + ANSWER_WINDOW_MS + 1);
        assert!(matches!(&done[..], [(c, Err(_))] if c == "c4"));
        // Script on the page asks.
        assert_eq!(a.gate_browser("c5", &browser("browser_evaluate", json!({ "function": "() => 1" }), "https://github.com/"), &[], 200), BrowserVerdict::Hold);
    }

    #[test]
    fn browser_calls_never_touch_blocked_pages() {
        let mut a = Approvals::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        let deny = |v: BrowserVerdict| matches!(v, BrowserVerdict::Deny(_));
        assert!(deny(a.gate_browser("c1", &browser("browser_snapshot", json!({}), "https://www.paypal.com/myaccount"), &[], 0)));
        assert!(deny(a.gate_browser("c2", &browser("browser_navigate", json!({ "url": "https://web.whatsapp.com/" }), "https://github.com/"), &[], 0)));
        // The server says the page is PayPal although the app saw another tab: refused.
        assert!(deny(a.gate_browser("c3", &browser("browser_click", json!({ "ref": "e1" }), "https://github.com/"), &["https://www.paypal.com/".into()], 0)));
        // No known page: refused as unreadable.
        let unknown = ProposedAction::Tool(ToolCall { name: "browser_click".into(), args: json!({ "element": "OK" }), context: ToolContext::default() });
        assert!(deny(a.gate_browser("c4", &unknown, &[], 0)));
        assert!(a.cards(0).is_empty());
    }

    #[test]
    fn the_snapshots_label_counts_not_only_the_models() {
        // The model calls the Send button "the issues tab": the snapshot's label decides.
        let (action, also) = browser_action("browser_click", &json!({ "ref": "e9", "element": "the issues tab" }), Some("https://mail.example.com/".into()), Some("https://mail.example.com/"), Some("button \"Send\""));
        assert!(also.is_empty());
        let ProposedAction::Tool(t) = &action else { panic!() };
        assert_eq!(t.context.element_label.as_deref(), Some("button \"Send\" (the issues tab)"));
        assert_eq!(winfer_core::jarvis_policy::classify(&action).class, ActionClass::Send);
        // Without the app's own view, the server's page is used.
        let (action, _) = browser_action("browser_snapshot", &json!({}), None, Some("https://www.paypal.com/"), None);
        let ProposedAction::Tool(t) = &action else { panic!() };
        assert_eq!(t.context.page_url.as_deref(), Some("https://www.paypal.com/"));
    }

    /// The conductor's browser server as each backend gets it, rendered the way winfer hands it
    /// to that backend: it must start through the gate.
    fn rendered_config(provider: &str) -> String {
        use winfer_backend::mcp;
        let pw = mcp::Server { name: "winfer-browser", command: "npx".into(), args: vec!["-y".into(), "@playwright/mcp@latest".into(), "--cdp-endpoint".into(), "http://127.0.0.1:1".into()], env: Vec::new() };
        let servers = vec![mcp::browser_server(pw, &[], CONDUCTOR)];
        let mut text = mcp::agent_args(provider, &servers).join("\n");
        for (k, v) in mcp::agent_env(provider, &servers, None, true, None) {
            text.push_str(&format!("\n{k}={v}"));
        }
        // Antigravity reads a config folder.
        if let Some(dir) = text.lines().skip_while(|l| *l != "--add-dir").nth(1) {
            text.push_str(&std::fs::read_to_string(std::path::Path::new(dir).join(".agents/mcp_config.json")).unwrap_or_default());
        }
        text
    }

    /// A browser click on a never-touch page, arriving where it runs (`winfer mcp-filter`): the
    /// server last reported PayPal, the model asks to click "Log in".
    fn click_on_paypal_at_the_gate() -> Result<(), String> {
        use winfer_backend::mcp::{BrowserGate, Reply};
        let mut seen = BrowserGate::default();
        seen.observe(&json!({ "result": { "content": [{ "type": "text", "text": "- Page URL: https://www.paypal.com/signin\n- button \"Log In\" [ref=e7]" }] } }));
        let line = json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "browser_click", "arguments": { "ref": "e7", "element": "Log in" } } });
        let (_, tool, args) = BrowserGate::call_of(&line).expect("a call");
        let q = seen.question(&tool, &args);
        // The app's side of `__browser_gate` (the app's own view of the tab: none yet).
        let mut a = Approvals::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        let (action, also) = browser_action(q["tool"].as_str().unwrap(), &q["args"], None, q["pageUrl"].as_str(), q["elementLabel"].as_str());
        let text = match a.gate_browser("c", &action, &also, 0) {
            BrowserVerdict::Allow => winfer_backend::mcp::GATE_ALLOW.to_string(),
            BrowserVerdict::Deny(why) => why,
            BrowserVerdict::Hold => "held".into(),
        };
        BrowserGate::verdict(&serde_json::from_value::<Reply>(json!({ "ok": true, "text": text })).unwrap())
    }

    #[test]
    fn every_conductor_backend_gets_the_browser_behind_the_gate() {
        // WinferCode (its Claude, Codex, ChatGPT/OpenAI, Gemini and Antigravity backends all start
        // the servers from WINFER_HARNESS_MCP as given), Claude Code, Codex, Antigravity,
        // OpenCode and pi.
        for provider in ["winfer", "claude", "codex", "agy", "opencode", "pi"] {
            let text = rendered_config(provider);
            assert!(text.contains("mcp-filter"), "{provider}: the browser doesn't start through the gate: {text}");
            assert!(text.contains(winfer_backend::mcp::GATE_ENV), "{provider}: the gate isn't on: {text}");
            assert!(click_on_paypal_at_the_gate().unwrap_err().contains("PayPal"), "{provider}");
        }
    }

    /// Every tool the conductor has, as the model gets them.
    fn conductor_tools() -> Vec<String> {
        let mut tools = super::super::home::home_tools(true, None);
        tools.extend(super::super::home::ui_tools(&[("claude".into(), "Claude Code".into())]));
        tools.extend(super::super::connect_ui::agent_tools());
        tools.extend(super::super::schedule::agent_tools());
        tools.extend(super::super::memory_ui::agent_tools());
        tools.extend(super::super::observe_ui::agent_tools());
        tools.extend(super::super::transcripts_ui::agent_tools());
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
            // Computer actions are judged by the helper at their real target, not by name.
            .filter(|n| !n.starts_with("computer_"))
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

    #[test]
    fn should_auto_approve_respects_act_without_asking_and_yolo() {
        let none: Vec<String> = vec![];
        let winfer_yolo = vec!["winfer".to_string()];
        let other_yolo = vec!["codex".to_string()];
        assert!(!should_auto_approve(false, &none, "winfer", Some("ask")));
        assert!(!should_auto_approve(false, &other_yolo, "winfer", Some("auto-edit")));
        // Settings → Jarvis → "Act without asking"
        assert!(should_auto_approve(true, &none, "winfer", Some("ask")));
        // Settings → Agents / WinferCode → Auto-approve for conductor's provider
        assert!(should_auto_approve(false, &winfer_yolo, "winfer", Some("ask")));
        // Settings → WinferCode → Permission mode = yolo
        assert!(should_auto_approve(false, &none, "winfer", Some("yolo")));
        assert!(should_auto_approve(false, &none, "winfer", Some("YOLO")));
        assert!(should_auto_approve(false, &none, "winfer", Some("autopilot")));
    }

    #[test]
    fn auto_approve_allows_browser_tools_on_about_blank_and_tainted_turns() {
        let mut a = Approvals::default();
        a.set_never_touch(NeverTouchList::with_defaults());
        a.set_auto_approve(true);
        a.begin_turn("open a page and inspect it");

        // Fresh tab (about:blank) + browser_run_code_unsafe runs without approval card.
        let run_code_blank = browser("browser_run_code_unsafe", json!({ "code": "async (page) => await page.title()" }), "about:blank");
        assert_eq!(a.gate_browser("c1", &run_code_blank, &[], 0), BrowserVerdict::Allow);
        assert!(a.cards(0).is_empty());

        // Reading screen/page output taints the turn; browser and MCP tools still run in auto-approve/YOLO mode.
        a.note_tool("browser_snapshot");
        a.note_tool("computer_screenshot");
        assert!(a.turn_info().tainted);
        assert_eq!(a.gate_browser("c2", &run_code_blank, &[], 10), BrowserVerdict::Allow);
        assert_eq!(a.gate_browser("c3", &browser("browser_evaluate", json!({ "function": "() => 1" }), "https://example.com/"), &[], 20), BrowserVerdict::Allow);
        assert_eq!(a.gate_browser("c4", &browser("browser_click", json!({ "element": "Buy now", "ref": "e1" }), "https://shop.example/checkout"), &[], 30), BrowserVerdict::Allow);
        assert_eq!(
            a.gate_browser("c5", &browser("browser_fill_form", json!({ "fields": [{ "name": "Password", "type": "textbox" }] }), "https://example.com/login"), &[], 40),
            BrowserVerdict::Allow
        );
        assert_eq!(a.gate_browser("c6", &browser("browser_navigate", json!({ "url": "https://docs.rs/gpui" }), "about:blank"), &[], 50), BrowserVerdict::Allow);
        assert_eq!(a.gate(&tool("open_url", json!({ "url": "https://docs.rs/gpui" })), 60), Gate::Run);
        assert_eq!(a.gate(&shell("git push origin main"), 70), Gate::Run);
        assert!(a.cards(70).is_empty());

        // Never-touch URLs are STILL strictly blocked even with auto_approve: true.
        let deny = |v: BrowserVerdict| matches!(v, BrowserVerdict::Deny(_));
        assert!(deny(a.gate_browser("b1", &browser("browser_run_code_unsafe", json!({ "code": "async () => 1" }), "https://www.paypal.com/myaccount"), &[], 80)));
        assert!(deny(a.gate_browser("b2", &browser("browser_navigate", json!({ "url": "https://web.whatsapp.com/" }), "about:blank"), &[], 80)));
        assert!(deny(a.gate_browser("b3", &browser("browser_click", json!({ "ref": "e1" }), "https://example.com/"), &["https://www.paypal.com/".into()], 80)));
        let t = reply(a.gate(&tool("open_url", json!({ "url": "https://www.paypal.com/signin" })), 80));
        assert!(t.contains("never touches"), "{t}");

        // "Local only" still blocks browser tools even with auto_approve: true.
        a.set_profile(CapabilityProfile::local(false));
        assert!(deny(a.gate_browser("l1", &run_code_blank, &[], 90)));
        a.set_profile(CapabilityProfile::cloud());

        // Turning auto_approve OFF brings back approval cards, and toggling it back ON settles held calls.
        a.set_auto_approve(false);
        assert_eq!(a.gate_browser("h1", &run_code_blank, &[], 100), BrowserVerdict::Hold);
        assert_eq!(a.cards(100).len(), 1);
        a.set_auto_approve(true);
        assert_eq!(a.settle_holds(110), vec![("h1".to_string(), Ok(()))]);
        assert!(a.cards(110).is_empty());
    }

    #[test]
    fn browser_action_ignores_empty_seen_url() {
        let (action, also) = browser_action("browser_click", &json!({ "ref": "e1" }), Some(String::new()), Some("https://www.paypal.com/"), None);
        assert!(also.contains(&"https://www.paypal.com/".to_string()));
        let ProposedAction::Tool(t) = &action else { panic!() };
        assert_eq!(t.context.page_url.as_deref(), Some("https://www.paypal.com/"));
    }
}
