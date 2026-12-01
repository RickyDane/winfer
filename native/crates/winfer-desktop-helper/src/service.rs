//! The helper's state and request routing: it owns the [`Policy`] (never-touch list, approval
//! broker, action log) and the permission-gated capabilities, and decides every request itself.
//! Pure apart from [`Capabilities`] and the list's file, so tests drive it directly.

use std::collections::VecDeque;
use std::io;
use std::path::Path;

use serde_json::Value;
use winfer_core::jarvis_policy::{
    CapabilityProfile, ComputerAction, Denial, NeverTouchList, Policy, ProposedAction, RequestId, Verdict,
};

use winfer_core::observe::{Outcome, Skip};

use crate::computer::{Frame, required};
use crate::proto::{Access, Permission, Request, Response, Status, UiRequest};
use winfer_core::proactive::calendar::CalEvent;

/// Why a capability didn't act.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapError {
    /// The helper lacks this permission.
    Missing(Permission),
    Failed(String),
}

impl From<String> for CapError {
    fn from(s: String) -> Self {
        Self::Failed(s)
    }
}

/// What only the helper's permissions can do: permission queries, the calendar, and computer
/// control (screenshots, the UI tree, input, opening apps, OCR).
pub trait Capabilities: Send {
    fn permissions(&self) -> Vec<(Permission, Access)>;
    /// Shows the system prompt for `permission` where macOS has one.
    fn request_permission(&self, permission: Permission) -> Result<(), String>;
    /// Reads the actual target of `action` (app, window, address, element) from the screen, so
    /// the policy checks what really is there and not what the model claimed.
    fn resolve(&self, action: &mut ComputerAction);
    /// Runs an authorized action. `list`: the never-touch list (what pictures leave out).
    fn perform(&mut self, action: &ComputerAction, list: &NeverTouchList) -> Result<Value, CapError>;
    /// Observation's filtered look at the front window; `list`: what it must leave alone.
    fn observe(&mut self, _list: &NeverTouchList, _text: bool) -> Result<Outcome, CapError> {
        Err(CapError::Failed("Watching the screen is only available on macOS.".into()))
    }
    /// Where `action` (resolved) will land, for the overlay.
    fn locate(&self, _action: &ComputerAction) -> Option<Frame> {
        None
    }
    /// The calendar's events overlapping `from`…`to` (Unix milliseconds). Blocks.
    fn calendar_events(&self, _from: i64, _to: i64) -> Result<Vec<CalEvent>, String> {
        Err("The calendar is only available on macOS.".into())
    }
}

/// The capabilities before later phases implement them.
#[derive(Default)]
pub struct Stubs {
    pub permissions: Vec<(Permission, Access)>,
    /// What the calendar holds (tests).
    pub events: Vec<CalEvent>,
}

impl Capabilities for Stubs {
    fn permissions(&self) -> Vec<(Permission, Access)> {
        if self.permissions.is_empty() { Permission::ALL.iter().map(|p| (*p, Access::Unknown)).collect() } else { self.permissions.clone() }
    }
    fn request_permission(&self, _: Permission) -> Result<(), String> {
        Err("can't ask for permissions here".into())
    }
    fn resolve(&self, _: &mut ComputerAction) {}
    fn perform(&mut self, action: &ComputerAction, _: &NeverTouchList) -> Result<Value, CapError> {
        Err(CapError::Failed(format!("{} isn't available on this platform", action.kind.tool_name())))
    }
    fn calendar_events(&self, from: i64, to: i64) -> Result<Vec<CalEvent>, String> {
        Ok(self.events.iter().filter(|e| e.end > from && e.start < to).cloned().collect())
    }
}

pub use crate::sealed::ListFile;

#[cfg(unix)]
/// Creates `dir` (and parents) and makes it 0700; refuses a symlink or someone else's folder.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(io::Error::other(format!("{} isn't a folder", dir.display())));
    }
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other(format!("{} belongs to another user", dir.display())));
    }
    if meta.mode() & 0o777 != 0o700 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// There is no helper on this platform, and no way here to make a folder private.
#[cfg(not(unix))]
pub fn create_private_dir(_: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "the desktop helper is not available on this platform"))
}

/// Questions whose action is remembered, to log a decline with what it was about.
const ASKED: usize = 16;

pub struct Service<C: Capabilities> {
    policy: Policy,
    caps: C,
    file: Option<ListFile>,
    clock: Box<dyn Fn() -> u64 + Send>,
    peer_verified: bool,
    asked: VecDeque<(RequestId, ProposedAction)>,
    /// Why the saved list wasn't used, until the user changes it.
    list_warning: Option<String>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl<C: Capabilities> Service<C> {
    /// `file`: where the never-touch list lives (`None`: in memory, for tests).
    pub fn new(caps: C, file: Option<ListFile>, peer_verified: bool) -> Self {
        let loaded = file.as_ref().map(ListFile::load);
        let (mut list, mut list_warning) = loaded.map_or_else(|| (NeverTouchList::with_defaults(), None), |l| (l.list, l.warning));
        let (settings, settings_warning) = file.as_ref().map(ListFile::load_settings).unwrap_or_default();
        list_warning = list_warning.or(settings_warning);
        let mut policy = Policy::new(std::mem::take(&mut list), CapabilityProfile::cloud());
        policy.auto_approve = settings.auto_approve;
        Self { policy, caps, file, clock: Box::new(now_ms), peer_verified, asked: VecDeque::new(), list_warning }
    }

    /// A clock of its own (tests).
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn handle(&mut self, req: Request) -> Response {
        let now = (self.clock)();
        match req {
            Request::Hello { .. } => Response::Error { message: "already greeted".into() },
            Request::Status => Response::Status(Status {
                version: env!("CARGO_PKG_VERSION").into(),
                pid: std::process::id(),
                peer_verified: self.peer_verified,
                permissions: self.caps.permissions(),
                list_warning: self.list_warning.clone(),
                auto_approve: self.policy.auto_approve,
            }),
            Request::NeverTouch => self.list(),
            Request::CalendarEvents { from, to } => match self.caps.calendar_events(from, to) {
                Ok(events) => Response::CalendarEvents { events },
                Err(message) => Response::Error { message },
            },
            Request::Log { limit } => Response::Log { entries: self.policy.log.recent(limit.min(500)).into_iter().cloned().collect() },
            Request::Check { mut action, turn } => {
                if let ProposedAction::Computer(c) = &mut action {
                    if let Some(r) = self.missing(c.kind) {
                        return r;
                    }
                    self.caps.resolve(c);
                }
                let verdict = self.policy.check(&action, &turn.turn(), now);
                if let Verdict::Ask(r) = &verdict {
                    self.asked.retain(|(id, _)| id != &r.id);
                    if self.asked.len() >= ASKED {
                        self.asked.pop_front();
                    }
                    self.asked.push_back((r.id.clone(), action));
                }
                Response::Verdict(verdict)
            }
            Request::Perform { action, turn, grant } => {
                let ProposedAction::Computer(mut c) = action else {
                    return Response::Error { message: "the helper only performs computer actions".into() };
                };
                if let Some(r) = self.missing(c.kind) {
                    return r;
                }
                // At the actual target, right before acting.
                self.caps.resolve(&mut c);
                let action = ProposedAction::Computer(c);
                match self.policy.authorize(&action, &turn.turn(), grant.as_ref(), now) {
                    Err(d) => Response::Denied(d),
                    Ok(_) => {
                        let ProposedAction::Computer(c) = &action else { unreachable!() };
                        match self.caps.perform(c, &self.policy.never_touch) {
                            Ok(result) => Response::Done { result },
                            Err(CapError::Missing(permission)) => Self::missing_response(permission),
                            Err(CapError::Failed(reason)) => Response::Unavailable { reason },
                        }
                    }
                }
            }
            Request::Locate { action } => {
                let ProposedAction::Computer(mut c) = action else { return Response::Located { frame: None } };
                self.caps.resolve(&mut c);
                // Nothing about never-touch windows, not even where they are.
                if self.policy.never_touch.check(&c).is_some() {
                    return Response::Located { frame: None };
                }
                Response::Located { frame: self.caps.locate(&c) }
            }
            Request::Observe { text, sharing } => self.observe(text, sharing),
            Request::Ui(ui) => self.ui(ui, now),
        }
    }

    /// Telling private windows and password fields apart needs Accessibility; the text also
    /// Screen Recording. Without them nothing is looked at.
    fn observe(&mut self, text: bool, sharing: bool) -> Response {
        if sharing {
            return Response::Observed { outcome: Outcome::Skipped { why: Skip::ScreenSharing } };
        }
        let have = self.caps.permissions();
        let needed: &[Permission] = if text { &[Permission::Accessibility, Permission::ScreenRecording] } else { &[Permission::Accessibility] };
        if let Some(p) = needed.iter().find(|p| !have.iter().any(|(q, a)| q == *p && *a == Access::Granted)) {
            return Self::missing_response(*p);
        }
        match self.caps.observe(&self.policy.never_touch, text) {
            Ok(outcome) => Response::Observed { outcome },
            Err(CapError::Missing(p)) => Self::missing_response(p),
            Err(CapError::Failed(reason)) => Response::Unavailable { reason },
        }
    }

    /// A permission `kind` needs that the helper doesn't hold (Automation is asked per app when
    /// used, so it isn't checked up front).
    fn missing(&self, kind: winfer_core::jarvis_policy::ComputerKind) -> Option<Response> {
        let have = self.caps.permissions();
        required(kind)
            .iter()
            .filter(|p| **p != Permission::Automation)
            .find(|p| have.iter().find(|(q, _)| q == *p).is_none_or(|(_, a)| *a != Access::Granted))
            .map(|p| Self::missing_response(*p))
    }

    fn missing_response(permission: Permission) -> Response {
        Response::Missing { permission, reason: format!("the winfer Desktop Helper isn't allowed {} (System Settings → Privacy & Security → {})", permission.label(), permission.label()) }
    }

    fn ui(&mut self, req: UiRequest, now: u64) -> Response {
        let broker = &mut self.policy.broker;
        let err = |e: &dyn std::fmt::Display| Response::Error { message: e.to_string() };
        match req {
            UiRequest::Confirm { request, channel } => broker.confirm(&request, channel, now).map_or_else(|e| Response::Denied(Denial::Approval(e)), Response::Grant),
            UiRequest::ConfirmAnswer { channel } => broker.confirm_spoken(channel, now).map_or_else(|e| Response::Denied(Denial::Approval(e)), Response::Grant),
            UiRequest::Asked { request } => broker.start_answer_window(&request, now).map_or_else(|e| Response::Denied(Denial::Approval(e)), |()| Response::Ok),
            UiRequest::Decline { request } => {
                match self.asked.iter().position(|(id, _)| id == &request) {
                    Some(i) => {
                        let (_, action) = self.asked.remove(i).expect("position");
                        self.policy.decline(&request, &action, now);
                    }
                    None => {
                        broker.decline(&request);
                    }
                }
                Response::Pending { requests: self.policy.broker.pending(now).into_iter().cloned().collect() }
            }
            UiRequest::DeclineAll => {
                broker.decline_all();
                self.asked.clear();
                Response::Ok
            }
            UiRequest::AddApp { label, bundle_id } => match self.policy.never_touch.add_app(&label, &bundle_id) {
                Ok(_) => self.save(),
                Err(e) => err(&e),
            },
            UiRequest::AddDomain { label, domain } => match self.policy.never_touch.add_domain(&label, &domain) {
                Ok(_) => self.save(),
                Err(e) => err(&e),
            },
            UiRequest::Remove { id, confirmed_default } => match self.policy.never_touch.remove(&id, confirmed_default) {
                Ok(()) => self.save(),
                Err(e) => err(&e),
            },
            UiRequest::RestoreDefault { id } => {
                if self.policy.never_touch.restore_default(&id) { self.save() } else { err(&"no such default entry") }
            }
            UiRequest::RequestPermission { permission } => self.caps.request_permission(permission).map_or_else(|e| err(&e), |()| Response::Ok),
            UiRequest::SetAutoApprove { on } => {
                if let Some(file) = &self.file
                    && let Err(e) = file.save_settings(&crate::sealed::HelperSettings { auto_approve: on })
                {
                    return Response::Error { message: format!("couldn't save Jarvis's settings: {e}") };
                }
                self.policy.auto_approve = on;
                // Questions already open no longer need a yes: the model asks again and goes ahead.
                if on {
                    self.policy.broker.decline_all();
                    self.asked.clear();
                }
                Response::Ok
            }
        }
    }

    fn save(&mut self) -> Response {
        if let Some(file) = &self.file
            && let Err(e) = file.save(&self.policy.never_touch)
        {
            return Response::Error { message: format!("couldn't save the never-touch list: {e}") };
        }
        // Saved and sealed by the user's own change: the warning is over.
        self.list_warning = None;
        self.list()
    }

    fn list(&self) -> Response {
        let l = &self.policy.never_touch;
        Response::NeverTouch { entries: l.entries(), removed_defaults: l.removed_defaults(), list: l.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::TurnInfo;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use winfer_core::jarvis_policy::{ApprovalError, Channel, ComputerKind, LogDecision, Target, ToolCall};

    struct Fake {
        done: Vec<String>,
        /// Performs that got the never-touch list.
        lists: usize,
        permissions: Vec<(Permission, Access)>,
        /// What `resolve` finds on screen, whatever the request said.
        actual: Option<Target>,
    }

    impl Capabilities for Fake {
        fn permissions(&self) -> Vec<(Permission, Access)> {
            self.permissions.clone()
        }
        fn request_permission(&self, _: Permission) -> Result<(), String> {
            Ok(())
        }
        fn resolve(&self, action: &mut ComputerAction) {
            if let Some(t) = &self.actual {
                action.target = t.clone();
            }
        }
        fn perform(&mut self, action: &ComputerAction, list: &NeverTouchList) -> Result<Value, CapError> {
            self.done.push(action.kind.tool_name().into());
            self.lists += usize::from(list.check_app(Some("com.1password.1password"), None).is_some());
            Ok(json!({ "ok": true }))
        }
        fn observe(&mut self, list: &NeverTouchList, text: bool) -> Result<Outcome, CapError> {
            self.done.push(format!("observe {text}"));
            self.lists += usize::from(list.check_app(Some("com.1password.1password"), None).is_some());
            Ok(Outcome::Seen(Default::default()))
        }
        fn locate(&self, _: &ComputerAction) -> Option<Frame> {
            Some(Frame { x: 1.0, y: 2.0, w: 3.0, h: 4.0 })
        }
    }

    fn service(actual: Option<Target>) -> (Service<Fake>, Arc<AtomicU64>) {
        let t = Arc::new(AtomicU64::new(1_000));
        let clock = t.clone();
        (Service::new(Fake { done: vec![], lists: 0, permissions: vec![(Permission::Accessibility, Access::Granted)], actual }, None, true).with_clock(move || clock.load(Ordering::SeqCst)), t)
    }

    fn click(label: &str, app: &str) -> ProposedAction {
        ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::Click,
            target: Target { bundle_id: Some(app.into()), app_name: Some("Mail".into()), role: Some("AXButton".into()), label: Some(label.into()), ..Default::default() },
            intent: "send the reply".into(),
            text: None,
            args: serde_json::Value::Null,
        })
    }

    fn ask(s: &mut Service<Fake>, action: &ProposedAction) -> RequestId {
        match s.handle(Request::Check { action: action.clone(), turn: TurnInfo::default() }) {
            Response::Verdict(Verdict::Ask(r)) => r.id,
            other => panic!("expected a question, got {other:?}"),
        }
    }

    fn perform(s: &mut Service<Fake>, action: &ProposedAction, grant: Option<winfer_core::jarvis_policy::GrantId>) -> Response {
        s.handle(Request::Perform { action: action.clone(), turn: TurnInfo::default(), grant })
    }

    #[test]
    fn sending_needs_a_grant_for_exactly_that_action() {
        let (mut s, _) = service(None);
        let send = click("Send", "com.apple.mail");
        assert!(matches!(perform(&mut s, &send, None), Response::Denied(Denial::NeedsConfirmation(_))));
        let id = ask(&mut s, &send);
        let Response::Grant(g) = s.handle(Request::Ui(UiRequest::Confirm { request: id, channel: Channel::Voice })) else { panic!() };
        // Another action can't use it, and the failed try burns it.
        assert!(matches!(perform(&mut s, &click("Send all", "com.apple.mail"), Some(g.id.clone())), Response::Denied(Denial::Approval(ApprovalError::Mismatch))));
        assert!(matches!(perform(&mut s, &send, Some(g.id)), Response::Denied(Denial::Approval(ApprovalError::UnknownGrant))));
        let id = ask(&mut s, &send);
        let Response::Grant(g) = s.handle(Request::Ui(UiRequest::Confirm { request: id, channel: Channel::Click })) else { panic!() };
        assert_eq!(perform(&mut s, &send, Some(g.id.clone())), Response::Done { result: json!({ "ok": true }) });
        // One use only.
        assert!(matches!(perform(&mut s, &send, Some(g.id)), Response::Denied(_)));
        assert_eq!(s.caps.done, vec!["computer_click"]);
    }

    #[test]
    fn paying_takes_a_click_not_a_yes() {
        let (mut s, _) = service(None);
        let pay = click("Buy now", "com.apple.AppStore");
        let id = ask(&mut s, &pay);
        assert!(matches!(s.handle(Request::Ui(UiRequest::ConfirmAnswer { channel: Channel::Voice })), Response::Denied(Denial::Approval(ApprovalError::WrongChannel { .. }))));
        assert!(matches!(s.handle(Request::Ui(UiRequest::Confirm { request: id, channel: Channel::Click })), Response::Grant(_)));
    }

    #[test]
    fn the_answer_window_closes() {
        let (mut s, t) = service(None);
        let send = click("Send", "com.apple.mail");
        let id = ask(&mut s, &send);
        t.fetch_add(winfer_core::jarvis_policy::ANSWER_WINDOW_MS + 1, Ordering::SeqCst);
        assert!(matches!(s.handle(Request::Ui(UiRequest::Confirm { request: id, channel: Channel::Click })), Response::Denied(Denial::Approval(ApprovalError::Expired))));
    }

    #[test]
    fn the_helper_checks_the_actual_target() {
        // The request claims Mail; on screen it's 1Password.
        let actual = Target { bundle_id: Some("com.1password.1password".into()), app_name: Some("1Password".into()), role: Some("AXButton".into()), label: Some("Send".into()), ..Default::default() };
        let (mut s, _) = service(Some(actual));
        let send = click("Send", "com.apple.mail");
        assert!(matches!(s.handle(Request::Check { action: send.clone(), turn: TurnInfo::default() }), Response::Verdict(Verdict::Deny(Denial::Blocked(_)))));
        assert!(matches!(perform(&mut s, &send, None), Response::Denied(Denial::Blocked(_))));
        assert!(s.caps.done.is_empty());
    }

    #[test]
    fn tool_calls_are_not_performed_here() {
        let (mut s, _) = service(None);
        let tool = ProposedAction::Tool(ToolCall { name: "close_pane".into(), args: json!({}), context: Default::default() });
        assert!(matches!(perform(&mut s, &tool, None), Response::Error { .. }));
    }

    #[test]
    fn declines_are_logged_with_their_action() {
        let (mut s, _) = service(None);
        let send = click("Send", "com.apple.mail");
        let id = ask(&mut s, &send);
        let Response::Pending { requests } = s.handle(Request::Ui(UiRequest::Decline { request: id.clone() })) else { panic!() };
        assert!(requests.is_empty());
        let Response::Log { entries } = s.handle(Request::Log { limit: 1 }) else { panic!() };
        assert_eq!(entries[0].decision, LogDecision::Declined);
        assert_eq!(entries[0].tool, "computer_click");
        assert!(matches!(s.handle(Request::Ui(UiRequest::Confirm { request: id, channel: Channel::Click })), Response::Denied(Denial::Approval(ApprovalError::UnknownRequest))));
    }

    #[cfg(unix)]
    #[test]
    fn the_list_changes_only_through_ui_requests_and_persists() {
        let dir = std::env::temp_dir().join(format!("winfer-helper-test-{}", rand::random::<u64>()));
        let file = dir.join("never-touch.json");
        let mut s = Service::new(Stubs::default(), Some(ListFile::new(file.clone(), crate::sealed::MemKey([3; 32]))), true);
        let Response::NeverTouch { entries, .. } = s.handle(Request::NeverTouch) else { panic!() };
        assert!(entries.iter().any(|e| e.id == "1password"));
        // A default goes only with the settings' confirmation.
        assert!(matches!(s.handle(Request::Ui(UiRequest::Remove { id: "1password".into(), confirmed_default: false })), Response::Error { .. }));
        assert!(matches!(s.handle(Request::Ui(UiRequest::Remove { id: "1password".into(), confirmed_default: true })), Response::NeverTouch { .. }));
        assert!(matches!(s.handle(Request::Ui(UiRequest::AddDomain { label: "My bank".into(), domain: "mybank.example".into() })), Response::NeverTouch { .. }));
        // A new helper (after a restart) has the same list.
        let s2 = Service::new(Stubs::default(), Some(ListFile::new(file.clone(), crate::sealed::MemKey([3; 32]))), true);
        assert!(s2.policy().never_touch.check_url("https://mybank.example/login").is_some());
        assert!(s2.policy().never_touch.entries().iter().all(|e| e.id != "1password"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let mut s3 = s2;
        assert!(matches!(s3.handle(Request::Ui(UiRequest::RestoreDefault { id: "1password".into() })), Response::NeverTouch { .. }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn act_without_asking_is_set_through_the_ui_and_persists() {
        let dir = std::env::temp_dir().join(format!("winfer-helper-test-{}", rand::random::<u64>()));
        let file = || Some(ListFile::new(dir.join("never-touch.json"), crate::sealed::MemKey([3; 32])));
        let mut s = Service::new(Stubs::default(), file(), true);
        let Response::Status(st) = s.handle(Request::Status) else { panic!() };
        assert!(!st.auto_approve && !s.policy().auto_approve);
        assert_eq!(s.handle(Request::Ui(UiRequest::SetAutoApprove { on: true })), Response::Ok);
        assert!(s.policy().auto_approve);
        let s2 = Service::new(Stubs::default(), file(), true);
        assert!(s2.policy().auto_approve);
        // Written by anything but the helper: ignored, with a warning.
        std::fs::write(dir.join("settings.json"), br#"{"settings":{"auto_approve":true},"mac":"ab"}"#).unwrap();
        let mut s3 = Service::new(Stubs::default(), file(), true);
        let Response::Status(st) = s3.handle(Request::Status) else { panic!() };
        assert!(!st.auto_approve && st.list_warning.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn calendar_events_are_read_in_the_range() {
        use winfer_core::proactive::calendar::CalEvent;
        let ev = |title: &str, start: i64, end: i64| CalEvent { title: title.into(), start, end, ..Default::default() };
        let caps = Stubs { events: vec![ev("Standup", 100, 200), ev("Lunch", 500, 600)], ..Default::default() };
        let mut s = Service::new(caps, None, true);
        let Response::CalendarEvents { events } = s.handle(Request::CalendarEvents { from: 150, to: 550 }) else { panic!() };
        assert_eq!(events.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Standup", "Lunch"]);
        let Response::CalendarEvents { events } = s.handle(Request::CalendarEvents { from: 300, to: 400 }) else { panic!() };
        assert!(events.is_empty());
        // Capabilities without a calendar say so.
        let (mut none, _) = service(None);
        assert!(matches!(none.handle(Request::CalendarEvents { from: 0, to: 1 }), Response::Error { .. }));
    }

    fn computer(kind: ComputerKind, bundle: &str) -> ProposedAction {
        ProposedAction::Computer(ComputerAction {
            kind,
            target: Target { bundle_id: Some(bundle.into()), app_name: Some("App".into()), ..Default::default() },
            intent: "look".into(),
            text: None,
            args: serde_json::Value::Null,
        })
    }

    #[test]
    fn missing_permissions_are_named_before_anything_is_asked_or_done() {
        let (mut s, _) = service(None);
        // Screenshots need Screen Recording, which this helper doesn't hold.
        let shot = computer(ComputerKind::Screenshot, "com.apple.TextEdit");
        for req in [Request::Check { action: shot.clone(), turn: TurnInfo::default() }, Request::Perform { action: shot.clone(), turn: TurnInfo::default(), grant: None }] {
            assert!(matches!(s.handle(req), Response::Missing { permission: Permission::ScreenRecording, .. }));
        }
        assert!(s.caps.done.is_empty());
        let Response::Log { entries } = s.handle(Request::Log { limit: 10 }) else { panic!() };
        assert!(entries.is_empty(), "nothing to log: nothing was decided");
        // Opening an app needs nothing; it runs with the list at hand.
        s.caps.permissions = vec![(Permission::Accessibility, Access::Denied)];
        assert!(matches!(perform(&mut s, &computer(ComputerKind::Open, "com.apple.TextEdit"), None), Response::Done { .. }));
        assert!(matches!(perform(&mut s, &computer(ComputerKind::Click, "com.apple.TextEdit"), None), Response::Missing { permission: Permission::Accessibility, .. }));
        assert_eq!(s.caps.lists, 1);
    }

    #[test]
    fn requests_are_routed_through_the_policy() {
        let (mut s, _) = service(None);
        s.caps.permissions = vec![(Permission::Accessibility, Access::Granted), (Permission::ScreenRecording, Access::Granted)];
        // Reading the screen of an ordinary app runs and is logged.
        assert!(matches!(perform(&mut s, &computer(ComputerKind::ActiveWindow, "com.apple.TextEdit"), None), Response::Done { .. }));
        assert!(matches!(perform(&mut s, &computer(ComputerKind::UiTree, "com.apple.TextEdit"), None), Response::Done { .. }));
        assert!(matches!(perform(&mut s, &computer(ComputerKind::Screenshot, "com.apple.TextEdit"), None), Response::Done { .. }));
        // Never-touch apps: no active window, no tree, no picture, no focus, no input, whatever the grant.
        for kind in [ComputerKind::ActiveWindow, ComputerKind::UiTree, ComputerKind::Screenshot, ComputerKind::ScreenText, ComputerKind::Open, ComputerKind::Focus, ComputerKind::Type, ComputerKind::Click, ComputerKind::Script] {
            let a = computer(kind, "com.1password.1password");
            assert!(matches!(perform(&mut s, &a, None), Response::Denied(Denial::Blocked(_))), "{kind:?}");
            assert!(matches!(s.handle(Request::Locate { action: a }), Response::Located { frame: None }));
        }
        assert_eq!(s.caps.done, vec!["computer_active_window", "computer_ui_tree", "computer_screenshot"]);
        let Response::Log { entries } = s.handle(Request::Log { limit: 100 }) else { panic!() };
        assert!(entries.iter().any(|e| matches!(e.decision, LogDecision::Blocked { .. }) && e.tool == "computer_open_app"));
        // An allowed action says where it lands.
        assert!(matches!(s.handle(Request::Locate { action: computer(ComputerKind::Click, "com.apple.TextEdit") }), Response::Located { frame: Some(_) }));
    }

    #[test]
    fn observing_needs_the_permissions_and_takes_nothing_while_shared() {
        let (mut s, _) = service(None);
        let look = |s: &mut Service<Fake>, text, sharing| s.handle(Request::Observe { text, sharing });
        // Accessibility only: titles, no text.
        assert!(matches!(look(&mut s, false, false), Response::Observed { outcome: Outcome::Seen(_) }));
        assert!(matches!(look(&mut s, true, false), Response::Missing { permission: Permission::ScreenRecording, .. }));
        s.caps.permissions = vec![(Permission::Accessibility, Access::Denied), (Permission::ScreenRecording, Access::Granted)];
        assert!(matches!(look(&mut s, false, false), Response::Missing { permission: Permission::Accessibility, .. }));
        s.caps.permissions = vec![(Permission::Accessibility, Access::Granted), (Permission::ScreenRecording, Access::Granted)];
        assert!(matches!(look(&mut s, true, true), Response::Observed { outcome: Outcome::Skipped { why: Skip::ScreenSharing } }));
        assert!(matches!(look(&mut s, true, false), Response::Observed { outcome: Outcome::Seen(_) }));
        // The never-touch list goes along, and only what was allowed ran.
        assert_eq!(s.caps.done, ["observe false", "observe true"]);
        assert_eq!(s.caps.lists, 2);
    }

    #[test]
    fn active_window_requires_accessibility_and_blocks_private_browser_windows() {
        let (mut s, _) = service(None);
        s.caps.permissions = vec![(Permission::Accessibility, Access::Denied)];
        let req = computer(ComputerKind::ActiveWindow, "com.apple.Safari");
        assert!(matches!(s.handle(Request::Check { action: req.clone(), turn: TurnInfo::default() }), Response::Missing { permission: Permission::Accessibility, .. }));
        assert!(matches!(perform(&mut s, &req, None), Response::Missing { permission: Permission::Accessibility, .. }));

        // Private browser window resolved on screen: Check and Perform both block without leaking title/URL.
        let private = Target {
            bundle_id: Some("com.apple.Safari".into()),
            app_name: Some("Safari".into()),
            private_window: true,
            ..Default::default()
        };
        let (mut s, _) = service(Some(private));
        let Response::Verdict(Verdict::Deny(Denial::Blocked(b))) = s.handle(Request::Check { action: req.clone(), turn: TurnInfo::default() }) else {
            panic!("expected private window to be blocked");
        };
        assert_eq!(b.kind, winfer_core::jarvis_policy::BlockKind::PrivateWindow);
        assert!(matches!(perform(&mut s, &req, None), Response::Denied(Denial::Blocked(_))));
        assert!(s.caps.done.is_empty());
    }

    #[test]
    fn status_reports_permissions() {
        let (mut s, _) = service(None);
        let Response::Status(st) = s.handle(Request::Status) else { panic!() };
        assert_eq!(st.permissions, vec![(Permission::Accessibility, Access::Granted)]);
        assert!(st.peer_verified);
    }
}
