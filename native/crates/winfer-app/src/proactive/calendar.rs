//! The calendar, read through the desktop helper (`winfer-desktop-helper`, plan 4.2): the
//! Calendars permission is the helper's own, so the shells and agents winfer starts don't get
//! it. Home's `calendar_events` and the reminders before events read it here; the helper reads
//! EventKit (its `calendar.swift`). The logic runs against [`CalendarPort`], so tests use a fake
//! helper.

use std::time::{Duration, Instant};

use winfer_core::proactive::calendar::CalEvent;
use winfer_desktop_helper::proto::{Access as HelperAccess, Permission, Response, UiRequest};

use super::Access;

/// What the app asks the helper about the calendar.
pub trait CalendarPort {
    /// The helper's calendar access as it reports it now (`None`: it didn't say). Blocks.
    fn access(&mut self) -> Result<Option<HelperAccess>, String>;
    /// Shows the system's prompt (the helper's: it is the one asking).
    fn ask(&mut self) -> Result<(), String>;
    fn events(&mut self, from: i64, to: i64) -> Result<Response, String>;
}

/// The helper's word for the app's.
pub fn access_of(helper_present: bool, said: Option<HelperAccess>) -> Access {
    match said {
        _ if !helper_present => Access::Unavailable,
        Some(HelperAccess::Granted) => Access::Granted,
        Some(HelperAccess::NotDetermined) => Access::NotAsked,
        Some(HelperAccess::Denied | HelperAccess::Restricted) => Access::Denied,
        Some(HelperAccess::Unavailable | HelperAccess::Unknown) => Access::Unavailable,
        // Not running yet: it starts on the first request, which may then ask.
        None => Access::NotAsked,
    }
}

/// Asks for access and waits for the user's answer (the helper reports it in its status),
/// at most `wait`. True if reading is allowed then.
pub fn request(port: &mut dyn CalendarPort, wait: Duration, step: Duration) -> bool {
    match port.access() {
        Ok(Some(HelperAccess::Granted)) => return true,
        Ok(Some(HelperAccess::NotDetermined) | None) => {}
        _ => return false,
    }
    if port.ask().is_err() {
        return false;
    }
    let until = Instant::now() + wait;
    loop {
        match port.access() {
            Ok(Some(HelperAccess::Granted)) => return true,
            Ok(Some(HelperAccess::NotDetermined) | None) if Instant::now() < until => std::thread::sleep(step),
            _ => return false,
        }
    }
}

/// The events overlapping `from`…`to` (Unix milliseconds).
pub fn events(port: &mut dyn CalendarPort, from: i64, to: i64) -> Result<Vec<CalEvent>, String> {
    match port.events(from, to)? {
        Response::CalendarEvents { events } => Ok(events),
        Response::Error { message } => Err(message),
        Response::Unavailable { reason } => Err(reason),
        other => Err(format!("unexpected answer from the desktop helper: {other:?}")),
    }
}

/// The real helper (`desktop::helper`).
pub struct Helper;

impl CalendarPort for Helper {
    fn access(&mut self) -> Result<Option<HelperAccess>, String> {
        let info = crate::desktop::helper::refresh();
        if info.status.is_none()
            && let Some(e) = info.error.clone()
        {
            return Err(e);
        }
        Ok(said(&info))
    }

    fn ask(&mut self) -> Result<(), String> {
        // The system's prompt, which the user answers (not an approval of anything).
        match crate::desktop::helper::with(|c| c.ui().send(UiRequest::RequestPermission { permission: Permission::Calendar }))? {
            Response::Error { message } => Err(message),
            _ => Ok(()),
        }
    }

    fn events(&mut self, from: i64, to: i64) -> Result<Response, String> {
        crate::desktop::helper::with(|c| c.tool().calendar_events(from, to))
    }
}

/// The calendar's access in what the helper last said.
pub fn said(info: &crate::desktop::helper::Info) -> Option<HelperAccess> {
    info.status.as_ref()?.permissions.iter().find(|(p, _)| *p == Permission::Calendar).map(|(_, a)| *a)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A helper whose calendar access changes to `after_ask` once asked.
    struct Fake {
        access: Option<HelperAccess>,
        after_ask: Option<HelperAccess>,
        asked: usize,
        events: Vec<CalEvent>,
        down: bool,
    }

    impl Fake {
        fn new(access: Option<HelperAccess>) -> Self {
            Self { access, after_ask: None, asked: 0, events: Vec::new(), down: false }
        }
    }

    impl CalendarPort for Fake {
        fn access(&mut self) -> Result<Option<HelperAccess>, String> {
            if self.down { Err("Couldn't start the desktop helper".into()) } else { Ok(self.access) }
        }
        fn ask(&mut self) -> Result<(), String> {
            self.asked += 1;
            if let Some(a) = self.after_ask {
                self.access = Some(a);
            }
            Ok(())
        }
        fn events(&mut self, from: i64, to: i64) -> Result<Response, String> {
            if self.down {
                return Err("Couldn't start the desktop helper".into());
            }
            Ok(match self.access {
                Some(HelperAccess::Granted) => Response::CalendarEvents { events: self.events.iter().filter(|e| e.end > from && e.start < to).cloned().collect() },
                _ => Response::Error { message: "The desktop helper may not read the calendar.".into() },
            })
        }
    }

    const NO_WAIT: Duration = Duration::from_millis(0);

    #[test]
    fn the_helpers_access_is_the_apps() {
        assert_eq!(access_of(true, Some(HelperAccess::Granted)), Access::Granted);
        assert_eq!(access_of(true, Some(HelperAccess::NotDetermined)), Access::NotAsked);
        assert_eq!(access_of(true, Some(HelperAccess::Restricted)), Access::Denied);
        assert_eq!(access_of(true, Some(HelperAccess::Unavailable)), Access::Unavailable);
        assert_eq!(access_of(true, None), Access::NotAsked);
        // No helper in this build: no calendar (winfer itself doesn't ask any more).
        assert_eq!(access_of(false, Some(HelperAccess::Granted)), Access::Unavailable);
    }

    #[test]
    fn asking_waits_for_the_users_answer() {
        let mut yes = Fake::new(Some(HelperAccess::NotDetermined));
        yes.after_ask = Some(HelperAccess::Granted);
        assert!(request(&mut yes, NO_WAIT, NO_WAIT));
        assert_eq!(yes.asked, 1);
        let mut no = Fake::new(Some(HelperAccess::NotDetermined));
        no.after_ask = Some(HelperAccess::Denied);
        assert!(!request(&mut no, Duration::from_millis(50), Duration::from_millis(1)));
        // Still not answered when the wait is over.
        let mut later = Fake::new(Some(HelperAccess::NotDetermined));
        assert!(!request(&mut later, Duration::from_millis(5), Duration::from_millis(1)));
        // Allowed already, or denied: nothing is asked.
        let mut granted = Fake::new(Some(HelperAccess::Granted));
        assert!(request(&mut granted, NO_WAIT, NO_WAIT));
        let mut denied = Fake::new(Some(HelperAccess::Denied));
        assert!(!request(&mut denied, NO_WAIT, NO_WAIT));
        assert_eq!(granted.asked + denied.asked, 0);
        let mut down = Fake::new(None);
        down.down = true;
        assert!(!request(&mut down, NO_WAIT, NO_WAIT));
    }

    #[test]
    fn events_come_from_the_helper() {
        let ev = |title: &str, start: i64, end: i64| CalEvent { title: title.into(), start, end, ..Default::default() };
        let mut h = Fake::new(Some(HelperAccess::Granted));
        h.events = vec![ev("Standup", 100, 200), ev("Lunch", 500, 600)];
        let got = events(&mut h, 150, 400).unwrap();
        assert_eq!(got.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Standup"]);
        let mut no = Fake::new(Some(HelperAccess::Denied));
        assert!(events(&mut no, 0, 1000).unwrap_err().contains("may not read"));
        let mut down = Fake::new(None);
        down.down = true;
        assert!(events(&mut down, 0, 1000).unwrap_err().contains("desktop helper"));
    }
}
