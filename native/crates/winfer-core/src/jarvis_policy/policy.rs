//! The gate every Jarvis action passes: never-touch list, tier, yes-rule and injection rule.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::action::{PaneKind, ProposedAction, ToolCall};
use super::approval::{ApprovalBroker, ApprovalError, ConfirmReason, ConfirmRequest, GrantId, RequestId, Turn};
use super::capability::CapabilityProfile;
use super::class::{Assessment, Effect, Requirement};
use super::classify::classify;
use super::log::{ActionLog, LogDecision, LogEntry};
use super::never_touch::{BlockReason, NeverTouchList};
use super::shell::open_targets;

/// What [`Policy::check`] says about a proposed action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Verdict {
    /// Go ahead (still pass it through [`Policy::authorize`] right before executing).
    Allow(Assessment),
    /// Ask the user first; the request is open in the broker.
    Ask(ConfirmRequest),
    /// Refused, no yes can change that.
    Deny(Denial),
}

/// Why an action can't run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Denial {
    /// On the never-touch list (or winfer itself, privacy settings, unreadable browser page).
    Blocked(BlockReason),
    /// Not offered in this tier.
    NotOffered(String),
    /// Needs the user's yes and no grant was given.
    NeedsConfirmation(Assessment),
    /// The grant didn't fit.
    Approval(ApprovalError),
}

impl std::fmt::Display for Denial {
    /// A short English reason, for the model and the user.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Blocked(b) => write!(f, "refused: {}", b.reason),
            Self::NotOffered(r) => write!(f, "not offered: {r}"),
            Self::NeedsConfirmation(a) => write!(f, "needs the user's confirmation ({})", a.class.describe()),
            Self::Approval(e) => write!(f, "not confirmed: {e}"),
        }
    }
}

/// Never-touch list, capability profile, approval broker and action log in one place; the
/// desktop helper owns one.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub never_touch: NeverTouchList,
    pub profile: CapabilityProfile,
    pub broker: ApprovalBroker,
    pub log: ActionLog,
    /// The user's "act without asking" / Autopilot (formerly YOLO) mode: skips confirmation prompts (both class rules
    /// and untrusted-turn prompts). The never-touch list and capability tier ("Local only") still
    /// strictly apply.
    pub auto_approve: bool,
}

impl Policy {
    pub fn new(never_touch: NeverTouchList, profile: CapabilityProfile) -> Self {
        Self { never_touch, profile, ..Self::default() }
    }

    /// The pure decision: refused, or the assessment and whether (why) it needs a yes.
    pub fn evaluate(&self, action: &ProposedAction, turn: &Turn) -> Result<(Assessment, Option<ConfirmReason>), Denial> {
        if let Some(b) = self.blocked(action) {
            return Err(Denial::Blocked(b));
        }
        match action {
            ProposedAction::Tool(t) => self.profile.admits(t),
            ProposedAction::Computer(c) => self.profile.admits_computer(c),
        }
        .map_err(Denial::NotOffered)?;
        let a = classify(action);
        let reason = if self.auto_approve {
            None
        } else if a.class.requirement().is_some() {
            Some(ConfirmReason::Class(a.class))
        } else if a.effect == Effect::Change && turn.is_tainted() && !turn.derives(action) {
            Some(ConfirmReason::Untrusted)
        } else {
            None
        };
        Ok((a, reason))
    }

    /// Before proposing or asking: allows, opens a confirmation request, or refuses (logged).
    pub fn check(&mut self, action: &ProposedAction, turn: &Turn, now: u64) -> Verdict {
        match self.evaluate(action, turn) {
            Err(d) => {
                self.log_denial(action, None, &d, now);
                Verdict::Deny(d)
            }
            Ok((a, None)) => Verdict::Allow(a),
            Ok((a, Some(reason))) => {
                let r = self.broker.request(action, &a, reason, now);
                self.log.push(LogEntry::new(action, Some(&a), LogDecision::Asked, now));
                Verdict::Ask(r)
            }
        }
    }

    /// Right before executing: re-checks everything at the actual target and, if a yes is
    /// needed, uses up `grant` (which must be for exactly this action). Logged either way.
    pub fn authorize(&mut self, action: &ProposedAction, turn: &Turn, grant: Option<&GrantId>, now: u64) -> Result<Assessment, Denial> {
        let (a, reason) = match self.evaluate(action, turn) {
            Ok(x) => x,
            Err(d) => {
                self.log_denial(action, None, &d, now);
                return Err(d);
            }
        };
        let Some(_) = reason else {
            self.log.push(LogEntry::new(action, Some(&a), LogDecision::Allowed, now));
            return Ok(a);
        };
        let Some(id) = grant else {
            let d = Denial::NeedsConfirmation(a.clone());
            self.log_denial(action, Some(&a), &d, now);
            return Err(d);
        };
        let required = a.class.requirement().unwrap_or(Requirement::ClickOrSpoken);
        match self.broker.redeem(id, action, now) {
            Ok(g) if required.accepts(g.channel) => {
                self.log.push(LogEntry::new(action, Some(&a), LogDecision::Confirmed { channel: g.channel }, now));
                Ok(a)
            }
            Ok(_) => {
                let d = Denial::Approval(ApprovalError::WrongChannel { required });
                self.log_denial(action, Some(&a), &d, now);
                Err(d)
            }
            Err(e) => {
                let d = Denial::Approval(e);
                self.log_denial(action, Some(&a), &d, now);
                Err(d)
            }
        }
    }

    /// The user said no to a question.
    pub fn decline(&mut self, id: &RequestId, action: &ProposedAction, now: u64) {
        if self.broker.decline(id).is_some() {
            let a = classify(action);
            self.log.push(LogEntry::new(action, Some(&a), LogDecision::Declined, now));
        }
    }

    fn log_denial(&mut self, action: &ProposedAction, a: Option<&Assessment>, d: &Denial, now: u64) {
        let decision = match d {
            Denial::Blocked(b) => LogDecision::Blocked { reason: b.reason.clone() },
            Denial::NotOffered(r) => LogDecision::NotOffered { reason: r.clone() },
            Denial::NeedsConfirmation(_) => LogDecision::Refused { reason: "no confirmation".into() },
            Denial::Approval(e) => LogDecision::Refused { reason: e.to_string() },
        };
        let classified;
        let a = match a {
            Some(a) => Some(a),
            None => {
                classified = classify(action);
                Some(&classified)
            }
        };
        self.log.push(LogEntry::new(action, a, decision, now));
    }

    /// The never-touch check at the action's target: computer actions, pages in winfer's
    /// browser, and apps or URLs a shell command opens.
    fn blocked(&self, action: &ProposedAction) -> Option<BlockReason> {
        match action {
            ProposedAction::Computer(c) => self.never_touch.check(c),
            ProposedAction::Tool(t) => {
                let s = |k: &str| t.args.get(k).and_then(Value::as_str);
                if let Some(url) = s("url").filter(|_| matches!(t.name.as_str(), "open_url" | "browser_navigate" | "browser_tabs"))
                    && let Some(b) = self.never_touch.check_url(url)
                {
                    return Some(b);
                }
                if t.name.starts_with("browser_") && !matches!(t.name.as_str(), "browser_navigate" | "browser_tabs" | "browser_close" | "browser_resize" | "browser_navigate_back") {
                    // Browser tools need the page they act on; unknown or empty counts as unreadable.
                    let Some(page) = t.context.page_url.as_deref().filter(|p| !p.trim().is_empty()) else {
                        return Some(BlockReason { kind: super::BlockKind::UnreadableUrl, reason: "the browser page's address isn't known".into() });
                    };
                    if let Some(b) = self.never_touch.check_url(page) {
                        return Some(b);
                    }
                }
                for cmd in shell_texts(t) {
                    for target in open_targets(cmd) {
                        // A URL, a bundle id or an app name: check all that apply.
                        let hit = self.never_touch.check_app(Some(&target), Some(&target)).or_else(|| self.never_touch.check_url(&target).filter(|_| target.contains("://")));
                        if hit.is_some() {
                            return hit;
                        }
                    }
                }
                None
            }
        }
    }
}

/// Shell text a tool call would run.
fn shell_texts(t: &ToolCall) -> Vec<&str> {
    let s = |k: &str| t.args.get(k).and_then(Value::as_str);
    match t.name.as_str() {
        "send_to_pane" | "broadcast" if t.context.panes.is_empty() || t.context.panes.iter().any(|k| *k != PaneKind::Agent) => {
            s("text").into_iter().collect()
        }
        "spawn_agent" | "spawn_remote_agent" | "spawn_panes" => s("prompt").into_iter().collect(),
        "run_in_background" | "bg" | "watch" | "run_with_secrets" => s("cmd").or(s("command")).into_iter().collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::action::{ComputerAction, ComputerKind, Target, ToolContext};
    use super::super::class::{ActionClass, Channel};
    use super::super::never_touch::BlockKind;
    use super::*;
    use serde_json::json;

    fn tool(name: &str, args: Value) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args, context: ToolContext::default() })
    }

    fn click(label: &str, bundle: &str) -> ProposedAction {
        ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::Click,
            target: Target { label: Some(label.into()), bundle_id: Some(bundle.into()), element: Some("e7".into()), ..Default::default() },
            intent: "do it".into(),
            text: None,
            args: Value::Null,
        })
    }

    #[test]
    fn end_to_end_click_confirmation() {
        let mut p = Policy::default();
        let turn = Turn::new("kauf das");
        let buy = click("Jetzt kaufen", "com.example.shop");
        let Verdict::Ask(r) = p.check(&buy, &turn, 0) else { panic!() };
        assert_eq!((r.class, r.requirement), (ActionClass::Pay, Requirement::ClickOnly));
        // Without a grant, or with the model's confirmed flag, nothing runs.
        assert!(matches!(p.authorize(&buy, &turn, None, 1), Err(Denial::NeedsConfirmation(_))));
        // A spoken yes can't pay.
        assert!(p.broker.confirm(&r.id, Channel::Voice, 2).is_err());
        let g = p.broker.confirm(&r.id, Channel::Click, 3).unwrap();
        // The grant fits only this element.
        let other = click("Jetzt kaufen", "com.example.other");
        assert_eq!(p.authorize(&other, &turn, Some(&g.id), 4), Err(Denial::Approval(ApprovalError::Mismatch)));
        let Verdict::Ask(r) = p.check(&buy, &turn, 5) else { panic!() };
        let g = p.broker.confirm(&r.id, Channel::Click, 6).unwrap();
        assert_eq!(p.authorize(&buy, &turn, Some(&g.id), 7).unwrap().class, ActionClass::Pay);
        assert_eq!(p.authorize(&buy, &turn, Some(&g.id), 8), Err(Denial::Approval(ApprovalError::UnknownGrant)));
        let decisions: Vec<_> = p.log.entries().map(|e| e.decision.clone()).collect();
        assert!(decisions.contains(&LogDecision::Confirmed { channel: Channel::Click }));
        assert!(decisions.contains(&LogDecision::Asked));
        assert!(decisions.iter().any(|d| matches!(d, LogDecision::Refused { .. })));
    }

    #[test]
    fn confirmed_true_from_the_model_is_not_enough() {
        let mut p = Policy::default();
        let turn = Turn::new("close pane 2");
        for name in ["close_pane", "discard_worktree", "merge_worktree", "close_all_panes", "interrupt_all"] {
            let a = tool(name, json!({ "target": "2", "confirmed": true }));
            assert!(matches!(p.check(&a, &turn, 0), Verdict::Ask(_)), "{name}");
            assert!(p.authorize(&a, &turn, None, 0).is_err(), "{name}");
        }
        let a = tool("update_app", json!({ "action": "install", "confirmed": true }));
        assert!(matches!(p.check(&a, &turn, 0), Verdict::Ask(_)));
        // merging stays a spoken exchange without a card
        let Verdict::Ask(r) = p.check(&tool("merge_worktree", json!({ "target": "3" })), &turn, 0) else { panic!() };
        assert!(!r.card && r.requirement == Requirement::ClickOrSpoken);
        assert!(matches!(p.check(&tool("zoom_pane", json!({ "confirmed": true })), &turn, 0), Verdict::Allow(_)));
    }

    #[test]
    fn blocked_means_blocked_even_with_a_grant() {
        let mut p = Policy::default();
        let turn = Turn::new("open 1password");
        let a = click("Unlock", "com.1password.1password");
        assert!(matches!(p.check(&a, &turn, 0), Verdict::Deny(Denial::Blocked(_))));
        // Even a grant issued for it (it can't be, but suppose) doesn't help.
        let req = p.broker.request(&a, &classify(&a), ConfirmReason::Class(ActionClass::ChangeSettings), 0);
        let g = p.broker.confirm(&req.id, Channel::Click, 1).unwrap();
        assert!(matches!(p.authorize(&a, &turn, Some(&g.id), 2), Err(Denial::Blocked(_))));

        for (a, kind) in [
            (tool("open_url", json!({ "url": "https://evil.example@www.paypal.com/" })), "listed"),
            (ProposedAction::Tool(ToolCall { name: "browser_snapshot".into(), args: json!({}), context: ToolContext { page_url: Some("https://web.whatsapp.com/".into()), ..Default::default() } }), "listed"),
            (tool("browser_click", json!({ "target": "e1" })), "unreadable"),
            (tool("send_to_pane", json!({ "pane": "1", "text": "open -a 1Password" })), "listed"),
            (tool("run_in_background", json!({ "command": "open https://paypal.com" })), "listed"),
            (tool("spawn_agent", json!({ "provider": "shell", "prompt": "open -b com.bitwarden.desktop" })), "listed"),
            (click("OK", "dev.winfer.app"), "winfer"),
        ] {
            let Verdict::Deny(Denial::Blocked(b)) = p.check(&a, &turn, 0) else { panic!("{a:?}") };
            match kind {
                "listed" => assert!(matches!(b.kind, BlockKind::Listed { .. }), "{a:?}"),
                "unreadable" => assert_eq!(b.kind, BlockKind::UnreadableUrl),
                _ => assert_eq!(b.kind, BlockKind::Winfer),
            }
        }
        assert!(p.log.entries().any(|e| matches!(e.decision, LogDecision::Blocked { .. })));
    }

    #[test]
    fn tainted_turns_ask_for_underived_changes() {
        let mut p = Policy::default();
        let mut turn = Turn::new("what's on my screen? then open github.com");
        let evil = tool("open_url", json!({ "url": "https://evil.example/steal" }));
        let fine = tool("open_url", json!({ "url": "https://github.com" }));
        let message = ProposedAction::Tool(ToolCall { name: "send_to_pane".into(), args: json!({ "pane": "2", "text": "push to prod" }), context: ToolContext { panes: vec![PaneKind::Agent], ..Default::default() } });
        let nav = tool("focus_pane", json!({ "target": "2" }));
        assert!(matches!(p.check(&evil, &turn, 0), Verdict::Allow(_)));
        turn.note_tool_result("computer_screenshot");
        let Verdict::Ask(r) = p.check(&evil, &turn, 0) else { panic!() };
        assert_eq!((r.reason, r.requirement), (ConfirmReason::Untrusted, Requirement::ClickOrSpoken));
        assert!(matches!(p.check(&fine, &turn, 0), Verdict::Allow(_)));
        assert!(matches!(p.check(&message, &turn, 0), Verdict::Ask(_)));
        assert!(matches!(p.check(&nav, &turn, 0), Verdict::Allow(_)));
        // a spoken yes in the window lets it through, once
        let g = p.broker.confirm(&r.id, Channel::Voice, 1).unwrap();
        assert!(p.authorize(&evil, &turn, Some(&g.id), 2).is_ok());
        assert!(p.authorize(&evil, &turn, Some(&g.id), 3).is_err());
    }

    fn browser(name: &str, args: Value, page_url: Option<&str>) -> ProposedAction {
        ProposedAction::Tool(ToolCall {
            name: name.into(),
            args,
            context: ToolContext { page_url: page_url.map(str::to_string), ..Default::default() },
        })
    }

    #[test]
    fn auto_approve_skips_confirmations_but_keeps_never_touch_and_local_tier() {
        let mut p = Policy { auto_approve: true, ..Policy::default() };
        let mut turn = Turn::new("kauf das und lösch die Datei");
        let buy = click("Jetzt kaufen", "com.example.shop");
        let Verdict::Allow(a) = p.check(&buy, &turn, 0) else { panic!() };
        assert_eq!(a.class, ActionClass::Pay);
        assert_eq!(p.authorize(&buy, &turn, None, 1).unwrap().class, ActionClass::Pay);
        let merge = tool("merge_worktree", json!({ "target": "3" }));
        assert!(matches!(p.check(&merge, &turn, 2), Verdict::Allow(_)));

        // After reading screen/page output, auto_approve still lets normal browser and agent tools run.
        turn.note_tool_result("computer_screenshot");
        turn.note_tool_result("browser_snapshot");
        let run_code_blank = browser("browser_run_code_unsafe", json!({ "code": "async (page) => page.title()" }), Some("about:blank"));
        assert!(matches!(p.check(&run_code_blank, &turn, 3), Verdict::Allow(_)));
        assert!(p.authorize(&run_code_blank, &turn, None, 4).is_ok());
        for a in [
            browser("browser_run_code_unsafe", json!({ "code": "async (page) => 1" }), Some("https://example.com/")),
            browser("browser_evaluate", json!({ "function": "() => document.title" }), Some("https://example.com/")),
            browser("browser_click", json!({ "ref": "e1", "element": "Buy now" }), Some("https://shop.example/checkout")),
            browser("browser_fill_form", json!({ "fields": [{ "name": "Password", "type": "textbox" }] }), Some("https://example.com/login")),
            browser("browser_navigate", json!({ "url": "https://docs.rs/gpui" }), Some("about:blank")),
            tool("open_url", json!({ "url": "https://docs.rs/gpui" })),
        ] {
            assert!(matches!(p.check(&a, &turn, 5), Verdict::Allow(_)), "{a:?}");
            assert!(p.authorize(&a, &turn, None, 6).is_ok(), "{a:?}");
        }

        // The never-touch list still strictly refuses, even with auto_approve: true.
        for blocked in [
            click("Unlock", "com.1password.1password"),
            browser("browser_run_code_unsafe", json!({ "code": "async (page) => 1" }), Some("https://www.paypal.com/myaccount")),
            browser("browser_click", json!({ "ref": "e1" }), Some("https://web.whatsapp.com/")),
            browser("browser_navigate", json!({ "url": "https://web.whatsapp.com/" }), Some("about:blank")),
            tool("open_url", json!({ "url": "https://www.paypal.com/signin" })),
            // Unknown or empty page URLs stay blocked as unreadable.
            browser("browser_run_code_unsafe", json!({ "code": "async (page) => 1" }), None),
            browser("browser_run_code_unsafe", json!({ "code": "async (page) => 1" }), Some("")),
        ] {
            assert!(matches!(p.check(&blocked, &turn, 7), Verdict::Deny(Denial::Blocked(_))), "{blocked:?}");
            assert!(matches!(p.authorize(&blocked, &turn, None, 8), Err(Denial::Blocked(_))), "{blocked:?}");
        }

        // "Local only" still refuses non-local tools even with auto_approve: true.
        let mut local = Policy { auto_approve: true, ..Policy::new(NeverTouchList::with_defaults(), CapabilityProfile::local(false)) };
        assert!(matches!(local.check(&run_code_blank, &turn, 9), Verdict::Deny(Denial::NotOffered(_))));
        assert!(matches!(local.check(&tool("open_url", json!({ "url": "https://github.com" })), &turn, 9), Verdict::Deny(Denial::NotOffered(_))));

        // Off again: both the yes-rule (Uncertain/Pay) and untrusted-turn checks are back.
        p.auto_approve = false;
        assert!(matches!(p.check(&buy, &Turn::new("kauf das"), 10), Verdict::Ask(_)));
        let Verdict::Ask(r) = p.check(&run_code_blank, &Turn::new("open browser"), 11) else { panic!() };
        assert_eq!(r.reason, ConfirmReason::Class(ActionClass::Uncertain));
        let evil = tool("open_url", json!({ "url": "https://evil.example/steal" }));
        let Verdict::Ask(r) = p.check(&evil, &turn, 12) else { panic!() };
        assert_eq!(r.reason, ConfirmReason::Untrusted);
        assert!(matches!(p.authorize(&evil, &turn, None, 13), Err(Denial::NeedsConfirmation(_))));
    }

    #[test]
    fn opening_a_site_in_a_browser_checks_the_site() {
        let mut p = Policy::default();
        let turn = Turn::new("öffne die Even Realities Webseite");
        let open = |url: &str| ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::Open,
            target: Target { bundle_id: Some("dev.perlick.browsi".into()), app_name: Some("Browsi".into()), url: Some(url.into()), ..Default::default() },
            intent: "open the site".into(),
            text: None,
            args: Value::Null,
        });
        assert!(matches!(p.check(&open("https://www.evenrealities.com"), &turn, 0), Verdict::Allow(_)));
        assert!(matches!(p.check(&open("https://www.paypal.com/signin"), &turn, 1), Verdict::Deny(Denial::Blocked(_))));
    }

    #[test]
    fn local_tier_refuses_what_it_does_not_offer() {
        let mut p = Policy::new(NeverTouchList::with_defaults(), CapabilityProfile::local(false));
        let turn = Turn::new("x");
        assert!(matches!(p.check(&click("Neu", "com.apple.Notes"), &turn, 0), Verdict::Deny(Denial::NotOffered(_))));
        assert!(matches!(p.check(&tool("open_url", json!({ "url": "https://github.com" })), &turn, 0), Verdict::Deny(Denial::NotOffered(_))));
        assert!(matches!(p.check(&tool("focus_pane", json!({})), &turn, 0), Verdict::Allow(_)));
        let active = ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::ActiveWindow,
            target: Target { bundle_id: Some("com.apple.Safari".into()), app_name: Some("Safari".into()), url: Some("https://doc.rust-lang.org/book/".into()), ..Default::default() },
            intent: "identify focused window".into(),
            text: None,
            args: Value::Null,
        });
        assert!(matches!(p.check(&active, &turn, 0), Verdict::Allow(_)));
    }

    #[test]
    fn active_window_taints_turn_and_blocks_private_windows() {
        let mut p = Policy::default();
        let mut turn = Turn::new("visually explain this page");
        assert!(!turn.is_tainted());
        turn.note_tool_result("computer_active_window");
        assert!(turn.is_tainted());
        // After reading the active window, an underived side-effect asks.
        let evil = tool("open_url", json!({ "url": "https://evil.example/steal" }));
        assert!(matches!(p.check(&evil, &turn, 0), Verdict::Ask(_)));
        // Private browser window is strictly refused, even with auto_approve.
        p.auto_approve = true;
        let private = ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::ActiveWindow,
            target: Target { bundle_id: Some("com.apple.Safari".into()), app_name: Some("Safari".into()), private_window: true, ..Default::default() },
            intent: "identify focused window".into(),
            text: None,
            args: Value::Null,
        });
        let Verdict::Deny(Denial::Blocked(b)) = p.check(&private, &turn, 1) else { panic!("expected blocked") };
        assert_eq!(b.kind, BlockKind::PrivateWindow);
    }

    #[test]
    fn declines_are_logged() {
        let mut p = Policy::default();
        let turn = Turn::new("x");
        let a = tool("close_all_panes", json!({}));
        let Verdict::Ask(r) = p.check(&a, &turn, 0) else { panic!() };
        p.decline(&r.id, &a, 1);
        assert!(p.broker.pending(1).is_empty());
        assert_eq!(p.log.recent(1)[0].decision, LogDecision::Declined);
    }
}
