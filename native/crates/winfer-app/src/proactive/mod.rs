//! Proactive messages in the app: the one gate everything winfer says on its own goes through
//! (levels, quiet times, the hourly limit; the logic is `winfer_core::proactive`) and what it
//! asks the system. macOS only so far (`macos.rs`); elsewhere nothing is detected and there's no
//! calendar. The calendar is read by the desktop helper (`calendar.rs`), which holds its
//! permission. The UI side is `ui/proactive_ui.rs`.

pub mod calendar;
#[cfg(target_os = "macos")]
mod macos;

use std::sync::{LazyLock, Mutex};

use winfer_core::proactive::calendar::CalEvent;
use winfer_core::proactive::{Gate, Level, Plan, Settings, Source, minute_of_day};
use winfer_core::reminders::{local_offset, now_ms};

#[cfg(target_os = "macos")]
use macos::System;

/// Whether winfer may read the calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The system's prompt hasn't been shown.
    NotAsked,
    Granted,
    Denied,
    /// Not on this system, or not in this build (no app bundle).
    Unavailable,
}

#[cfg(not(target_os = "macos"))]
mod other {
    use super::*;
    use winfer_core::proactive::{Environment, Signals};

    pub struct System;

    impl Environment for System {
        fn signals(&self) -> Signals {
            Signals::default()
        }
    }

    pub fn cue() {}
}
#[cfg(not(target_os = "macos"))]
use other::System;
#[cfg(not(target_os = "macos"))]
use other as macos;

#[derive(Default)]
struct Shared {
    settings: Settings,
    gate: Gate,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Mutex::default);

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The user's settings, kept up to date by the UI.
pub fn set_settings(settings: Settings) {
    shared().settings = settings;
}

/// The level a source's messages have.
pub fn level(source: Source) -> Level {
    shared().settings.level(source)
}

/// What the system says about the microphone, camera and screen right now (also what mutes
/// continuous listening, `listen/calls.rs`). Blocks briefly: not on the UI thread.
pub fn signals() -> winfer_core::proactive::Signals {
    use winfer_core::proactive::Environment;
    System.signals()
}

/// Minutes since local midnight at `ms`.
pub fn minute_of_day_local(ms: i64) -> u32 {
    minute_of_day(ms, &local_offset)
}

/// Which of these messages, said together now, are heard; plays the cue when that's due. What's
/// quiet is asked of the system now.
pub fn admit(levels: &[Level]) -> Plan {
    let plan = {
        let mut s = shared();
        let Shared { settings, gate } = &mut *s;
        let now = now_ms();
        gate.admit(settings, &System, levels, now, minute_of_day(now, &local_offset))
    };
    if plan.cue {
        macos::cue();
    }
    plan
}

/// The desktop helper's calendar access, as it last said (never blocks; a helper that hasn't
/// said yet is asked in the background).
pub fn calendar_access() -> Access {
    let info = crate::desktop::helper::info();
    let said = calendar::said(&info);
    if info.present && said.is_none() {
        static ASKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ASKING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::thread::spawn(|| {
                crate::desktop::helper::refresh();
                ASKING.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        }
    }
    calendar::access_of(info.present, said)
}

/// How long asking waits for the user to answer the system's prompt.
const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Asks for calendar access (the helper's prompt); the answer comes once.
pub fn request_calendar() -> async_channel::Receiver<bool> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.try_send(calendar::request(&mut calendar::Helper, ASK_WAIT, std::time::Duration::from_millis(500)));
    });
    rx
}

/// The events overlapping `from`…`to` (Unix milliseconds), read by the desktop helper. Blocks.
pub fn calendar_events(from: i64, to: i64) -> Result<Vec<CalEvent>, String> {
    calendar::events(&mut calendar::Helper, from, to)
}

/// System services that keep audio input open without anyone being in a call (Siri, dictation,
/// sound recognition).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn system_listener(bundle: &str) -> bool {
    const OWN: [&str; 7] = ["com.apple.corespeech", "com.apple.CoreSpeech", "com.apple.SpeechRecognitionCore", "com.apple.speech", "com.apple.assistant", "com.apple.Siri", "com.apple.accessibility.heard"];
    OWN.iter().any(|p| bundle.starts_with(p))
}

/// Whether another app has the microphone. `users`: the processes with open input, where the
/// system lists them; else only `running` (some input device runs), which says nothing while
/// winfer listens itself.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn other_app_listens(users: Option<&[(i32, String)]>, running: bool, own_pid: i32, own_open: bool) -> bool {
    match users {
        Some(users) => users.iter().any(|(pid, bundle)| *pid != own_pid && !system_listener(bundle)),
        None => running && !own_open,
    }
}

/// Whether macOS's `Assertions.json` holds an active Do Not Disturb or Focus.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn focus_active(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v["data"].as_array().into_iter().flatten().any(|d| d["storeAssertionRecords"].as_array().is_some_and(|r| !r.is_empty())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_apps_on_the_microphone_count() {
        let users = |list: &[(i32, &str)]| list.iter().map(|(p, b)| (*p, b.to_string())).collect::<Vec<_>>();
        let listens = |l: &[(i32, &str)]| other_app_listens(Some(&users(l)), true, 7, false);
        assert!(!listens(&[(7, "dev.winfer.native"), (9, "com.apple.corespeechd")]));
        assert!(listens(&[(7, "dev.winfer.native"), (11, "us.zoom.xos")]));
        assert!(listens(&[(12, "")]));
        assert!(!listens(&[]));
        assert!(other_app_listens(None, true, 7, false));
        assert!(!other_app_listens(None, true, 7, true), "that's winfer");
        assert!(!other_app_listens(None, false, 7, false));
    }

    /// Asks the real system (no permission needed): `cargo test -p winfer-app asks_this_system -- --ignored --nocapture`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "reads this machine's state"]
    fn asks_this_system() {
        use winfer_core::proactive::Environment;
        println!("{:?}, calendar: {:?}", System.signals(), calendar_access());
    }

    #[test]
    fn a_focus_shows_in_the_assertions_file() {
        assert!(focus_active(r#"{"data":[{"storeAssertionRecords":[{"assertionDetails":{}}]}]}"#));
        assert!(!focus_active(r#"{"data":[{"storeAssertionRecords":[]}]}"#));
        assert!(!focus_active(r#"{"data":[{"storeInvalidationRecords":[{}]}]}"#));
        assert!(!focus_active("garbage"));
    }
}
