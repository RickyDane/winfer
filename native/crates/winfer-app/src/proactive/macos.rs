//! The macOS side of proactive messages: `quiet.swift` and `calendar.swift`, and the Focus
//! state the system keeps in a file.

use std::ffi::{CStr, c_char, c_void};

use winfer_core::proactive::calendar::CalEvent;
use winfer_core::proactive::{Environment, Signals};

use super::{Access, focus_active, other_app_listens};

type MicUserCallback = extern "C" fn(*mut c_void, i32, *const c_char);
type AccessCallback = extern "C" fn(*mut c_void, bool);
type EventsCallback = extern "C" fn(*mut c_void, *const c_char);

unsafe extern "C" {
    fn wf_pro_mic_users(ctx: *mut c_void, cb: MicUserCallback) -> bool;
    fn wf_pro_mic_running() -> bool;
    /// Bits: 1 camera, 2 screen shared, 4 presenting.
    fn wf_pro_signals() -> u32;
    fn wf_pro_cue();
    fn wf_cal_status() -> i32;
    fn wf_cal_request(ctx: *mut c_void, cb: AccessCallback);
    fn wf_cal_events(from: i64, to: i64, ctx: *mut c_void, cb: EventsCallback);
}

extern "C" fn on_mic_user(ctx: *mut c_void, pid: i32, bundle: *const c_char) {
    // Called back before `wf_pro_mic_users` returns, with the vector it was given.
    let users = unsafe { &mut *(ctx as *mut Vec<(i32, String)>) };
    users.push((pid, unsafe { CStr::from_ptr(bundle) }.to_string_lossy().into_owned()));
}

/// Do Not Disturb or a Focus, as far as the file tells (it needs Full Disk Access on recent
/// systems: unreadable counts as off).
fn do_not_disturb() -> bool {
    let Some(home) = std::env::var_os("HOME") else { return false };
    let path = std::path::Path::new(&home).join("Library/DoNotDisturb/DB/Assertions.json");
    std::fs::read_to_string(path).is_ok_and(|text| focus_active(&text))
}

pub struct System;

impl Environment for System {
    fn signals(&self) -> Signals {
        let mut users: Vec<(i32, String)> = Vec::new();
        let listed = unsafe { wf_pro_mic_users((&raw mut users).cast(), on_mic_user) };
        // Only asked where the processes can't be listed.
        let running = !listed && unsafe { wf_pro_mic_running() };
        let bits = unsafe { wf_pro_signals() };
        Signals {
            do_not_disturb: do_not_disturb(),
            microphone: other_app_listens(listed.then_some(users.as_slice()), running, std::process::id() as i32, crate::voice::mic::is_open()),
            camera: bits & 1 != 0,
            screen_shared: bits & 2 != 0,
            presenting: bits & 4 != 0,
        }
    }
}

pub fn cue() {
    unsafe { wf_pro_cue() };
}

pub fn calendar_access() -> Access {
    match unsafe { wf_cal_status() } {
        0 => Access::NotAsked,
        1 => Access::Granted,
        2 => Access::Denied,
        _ => Access::Unavailable,
    }
}

extern "C" fn on_access(ctx: *mut c_void, granted: bool) {
    // The sender boxed by `request_calendar`; Swift calls back exactly once.
    let tx = unsafe { Box::from_raw(ctx as *mut async_channel::Sender<bool>) };
    let _ = tx.try_send(granted);
}

pub fn request_calendar(tx: async_channel::Sender<bool>) {
    unsafe { wf_cal_request(Box::into_raw(Box::new(tx)).cast(), on_access) };
}

extern "C" fn on_events(ctx: *mut c_void, json: *const c_char) {
    // Called back before `wf_cal_events` returns, with the string it was given.
    let out = unsafe { &mut *(ctx as *mut String) };
    *out = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
}

pub fn calendar_events(from: i64, to: i64) -> Result<Vec<CalEvent>, String> {
    let mut json = String::new();
    unsafe { wf_cal_events(from, to, (&raw mut json).cast(), on_events) };
    serde_json::from_str(&json).map_err(|e| format!("Couldn't read the calendar: {e}"))
}
