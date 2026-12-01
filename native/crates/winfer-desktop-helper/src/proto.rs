//! The wire between the winfer app and the helper: length-prefixed JSON frames over a Unix
//! domain socket, one request and one response at a time.
//!
//! Requests come in two families. [`Request::Check`] and [`Request::Perform`] are what the
//! conductor's tool path produces (an action, its intent, maybe a grant id). [`Request::Ui`]
//! carries what only the user's hand in winfer's own UI produces: a click or a yes on a
//! confirmation, and changes to the never-touch list. The app hands the tool path a port that
//! can't build `Ui` requests (`client::ToolPort`), so no tool call turns into one.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use winfer_core::jarvis_policy::{
    Channel, ConfirmRequest, Denial, Grant, GrantId, LogEntry, NeverTouchEntry, NeverTouchList, ProposedAction, RequestId, Turn, Verdict,
};

/// The protocol's version; the app and the helper come from the same build, so they must match.
pub const PROTOCOL: u32 = 3;
/// The largest frame either side accepts (screenshots come later and are scaled down).
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

/// Writes one frame: the JSON's length as 4 bytes big-endian, then the JSON.
pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    w.write_all(&out)?;
    w.flush()
}

/// Reads one frame. `Ok(None)` when the other side closed cleanly between frames.
pub fn read_frame<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The turn an action belongs to, for the injection rule (plan 4.4).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnInfo {
    /// What the user asked, as heard or typed.
    pub request: String,
    /// The turn read untrusted content (screen, pages, agent output).
    pub tainted: bool,
}

impl TurnInfo {
    pub fn turn(&self) -> Turn {
        let mut t = Turn::new(&self.request);
        if self.tainted {
            t.mark_untrusted();
        }
        t
    }
}

/// A permission the helper may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Accessibility,
    ScreenRecording,
    Calendar,
    /// Apple Events to other apps (per target app; its status shows only once asked).
    Automation,
}

impl Permission {
    pub const ALL: [Permission; 4] = [Permission::Accessibility, Permission::ScreenRecording, Permission::Calendar, Permission::Automation];

    pub fn label(self) -> &'static str {
        match self {
            Self::Accessibility => "Accessibility",
            Self::ScreenRecording => "Screen Recording",
            Self::Calendar => "Calendars",
            Self::Automation => "Automation",
        }
    }

    /// The System Settings pane that grants it.
    pub fn settings_url(self) -> &'static str {
        match self {
            Self::Accessibility => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            Self::ScreenRecording => "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
            Self::Calendar => "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars",
            Self::Automation => "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation",
        }
    }
}

/// Where a permission stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Granted,
    Denied,
    /// Not asked yet.
    NotDetermined,
    /// Blocked by a profile or parental controls.
    Restricted,
    /// Can't be read here (other platforms, or only known per target app).
    Unknown,
    /// Can't be asked for by this build (the helper isn't bundled, so it has no usage text).
    Unavailable,
}

/// What the helper reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    /// The app's code signature was checked on connect (bundled builds); dev builds rely on
    /// the per-launch secret only.
    pub peer_verified: bool,
    pub permissions: Vec<(Permission, Access)>,
    /// The saved never-touch list was refused (changed outside Settings → Jarvis); the defaults
    /// apply until the user changes the list.
    #[serde(default)]
    pub list_warning: Option<String>,
    /// Actions the user asked for run without a yes (Settings → Jarvis → Act without asking).
    #[serde(default)]
    pub auto_approve: bool,
}

/// The app's requests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// The first frame of a connection: the per-launch secret the app handed over at spawn.
    Hello { secret: String, protocol: u32 },
    Status,
    /// The never-touch list (read only).
    NeverTouch,
    /// The latest entries of the action log, newest first.
    Log { limit: usize },
    /// Before asking: may the action run, does it need a yes, or is it refused?
    Check { action: ProposedAction, turn: TurnInfo },
    /// Runs a permission-gated action. The helper authorizes it itself (never-touch list,
    /// tier, yes-rule with the grant) right before running it.
    Perform { action: ProposedAction, turn: TurnInfo, grant: Option<GrantId> },
    /// The calendar's events overlapping `from`…`to` (Unix milliseconds); read only.
    CalendarEvents { from: i64, to: i64 },
    /// Where an allowed computer action will land (its element's frame), so the overlay can show
    /// it first. Acts on nothing.
    Locate { action: ProposedAction },
    /// Observation (the level the user chose): one filtered look at the front window — its app
    /// and title, with `text` also the text on it. `sharing`: the app sees the screen being
    /// shared or presented.
    Observe { text: bool, sharing: bool },
    /// What only winfer's UI produces.
    Ui(UiRequest),
}

/// Requests that come from the user's own hand in winfer's UI, never from a tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UiRequest {
    /// The user clicked yes on the card for `request` (or answered it in a dialog).
    Confirm { request: RequestId, channel: Channel },
    /// A yes heard or typed without naming a question: the single open one, if any.
    ConfirmAnswer { channel: Channel },
    /// The question was asked aloud now: the answer window starts.
    Asked { request: RequestId },
    Decline { request: RequestId },
    /// Esc, or the conversation ended.
    DeclineAll,
    AddApp { label: String, bundle_id: String },
    AddDomain { label: String, domain: String },
    /// Removing a default entry needs `confirmed_default` (the settings asked first).
    Remove { id: String, confirmed_default: bool },
    RestoreDefault { id: String },
    /// Shows the system prompt for a permission (Accessibility, Screen Recording), if it can.
    RequestPermission { permission: Permission },
    /// Settings → Jarvis → Act without asking (saved sealed; see `sealed::HelperSettings`).
    SetAutoApprove { on: bool },
}

/// The helper's answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Welcome { protocol: u32, version: String },
    Status(Status),
    /// The list as shown, and as the app's own copy uses it.
    NeverTouch { entries: Vec<NeverTouchEntry>, removed_defaults: Vec<NeverTouchEntry>, list: NeverTouchList },
    Log { entries: Vec<LogEntry> },
    Verdict(Verdict),
    /// What a performed action returned.
    Done { result: Value },
    /// Refused by the policy.
    Denied(Denial),
    /// Authorized, but the capability isn't there (yet, or it failed).
    Unavailable { reason: String },
    /// The helper lacks a permission the action needs (nothing was asked or done).
    Missing { permission: Permission, reason: String },
    /// Where the action lands, as [`Request::Locate`] asked; `None`: not known.
    Located { frame: Option<crate::computer::Frame> },
    Grant(Grant),
    /// Open questions changed (after a decline).
    Pending { requests: Vec<ConfirmRequest> },
    Ok,
    Error { message: String },
    /// What [`Request::Observe`] saw (never a picture), or why it took nothing.
    Observed { outcome: winfer_core::observe::Outcome },
    /// The calendar's events, as [`Request::CalendarEvents`] asked.
    CalendarEvents { events: Vec<winfer_core::proactive::calendar::CalEvent> },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;
    use winfer_core::jarvis_policy::{ProposedAction, ToolCall};

    #[test]
    fn calendar_requests_and_answers_round_trip() {
        use winfer_core::proactive::calendar::CalEvent;
        let mut buf = Vec::new();
        write_frame(&mut buf, &Request::CalendarEvents { from: 1, to: 2 }).unwrap();
        let ev = CalEvent { title: "Standup".into(), start: 1, end: 2, all_day: false, ..Default::default() };
        write_frame(&mut buf, &Response::CalendarEvents { events: vec![ev.clone()] }).unwrap();
        write_frame(&mut buf, &Request::Ui(UiRequest::RequestPermission { permission: Permission::Calendar })).unwrap();
        let mut r = Cursor::new(buf);
        assert_eq!(read_frame::<Request>(&mut r).unwrap(), Some(Request::CalendarEvents { from: 1, to: 2 }));
        assert_eq!(read_frame::<Response>(&mut r).unwrap(), Some(Response::CalendarEvents { events: vec![ev] }));
        assert_eq!(read_frame::<Request>(&mut r).unwrap(), Some(Request::Ui(UiRequest::RequestPermission { permission: Permission::Calendar })));
    }

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        let req = Request::Check { action: ProposedAction::Tool(ToolCall { name: "close_pane".into(), args: json!({ "pane": 2 }), context: Default::default() }), turn: TurnInfo::default() };
        write_frame(&mut buf, &req).unwrap();
        write_frame(&mut buf, &Request::Status).unwrap();
        assert_eq!(u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize, serde_json::to_vec(&req).unwrap().len());
        let mut r = Cursor::new(buf);
        assert_eq!(read_frame::<Request>(&mut r).unwrap(), Some(req));
        assert_eq!(read_frame::<Request>(&mut r).unwrap(), Some(Request::Status));
        assert_eq!(read_frame::<Request>(&mut r).unwrap(), None);
    }

    #[test]
    fn oversized_and_truncated_frames_are_errors() {
        let mut big = (MAX_FRAME as u32 + 1).to_be_bytes().to_vec();
        big.extend_from_slice(b"{}");
        assert_eq!(read_frame::<Request>(&mut Cursor::new(big)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let mut cut = 10u32.to_be_bytes().to_vec();
        cut.extend_from_slice(b"{\"ty");
        assert_eq!(read_frame::<Request>(&mut Cursor::new(cut)).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        let mut junk = 3u32.to_be_bytes().to_vec();
        junk.extend_from_slice(b"abc");
        assert_eq!(read_frame::<Request>(&mut Cursor::new(junk)).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn ui_requests_are_their_own_type() {
        let ui = Request::Ui(UiRequest::Remove { id: "1password".into(), confirmed_default: true });
        let v = serde_json::to_value(&ui).unwrap();
        assert_eq!(v["type"], "ui");
        assert_eq!(v["op"], "remove");
        // A tool-shaped request can't smuggle a UI op.
        let forged: Request = serde_json::from_value(json!({ "type": "check", "op": "remove", "id": "x", "action": { "type": "tool", "name": "x", "args": {} }, "turn": {} })).unwrap();
        assert!(matches!(forged, Request::Check { .. }));
    }
}
