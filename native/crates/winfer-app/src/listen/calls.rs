//! Auto-mute during video calls and screen sharing (plan 2.6, 4): while another app uses the
//! microphone or the camera, or the screen is shared, winfer doesn't listen on its own (wake
//! phrase and continuous). Push to talk stays, as the user asks for it. What the system can tell
//! comes through [`Sensor`]; [`AutoMute`] decides.
//!
//! macOS (`sensors.swift`) sees: other apps recording (14.2+; older only that the microphone
//! runs while winfer's is closed), a camera running, and macOS's own screen sharing. It can't see
//! another app capturing the screen without using microphone or camera: macOS has no public call
//! for that.

use std::time::{Duration, Instant};

/// How long everything must be clear before winfer listens again (calls renegotiate devices).
pub const RELEASE: Duration = Duration::from_secs(5);

/// What the system says right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Another app recording from a microphone, by name.
    pub other_mic: Option<String>,
    /// Whether the system can say which apps record.
    pub lists_apps: bool,
    /// The input device runs for somebody (winfer included).
    pub input_running: bool,
    pub camera: bool,
    pub screen_shared: bool,
}

pub trait Sensor: Send + Sync {
    /// Blocks briefly: not on the UI thread.
    fn read(&self) -> Activity;
}

/// The system's.
pub struct System;

impl Sensor for System {
    fn read(&self) -> Activity {
        #[cfg(target_os = "macos")]
        {
            use std::ffi::{CStr, c_char};
            unsafe extern "C" {
                fn wf_calls_state(name: *mut c_char, len: i32) -> i32;
            }
            let mut name = [0 as c_char; 128];
            // SAFETY: Swift writes at most `len` bytes, ending with a NUL.
            let flags = unsafe { wf_calls_state(name.as_mut_ptr(), name.len() as i32) };
            let other = unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned();
            Activity {
                other_mic: (flags & 1 != 0).then_some(other),
                lists_apps: flags & 2 != 0,
                input_running: flags & 4 != 0,
                camera: flags & 8 != 0,
                screen_shared: flags & 16 != 0,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Activity::default()
        }
    }
}

#[derive(Debug, Default)]
pub struct AutoMute {
    why: Option<String>,
    clear_since: Option<Instant>,
}

impl AutoMute {
    /// Why winfer holds back from listening, if it does.
    pub fn why(&self) -> Option<&str> {
        self.why.as_deref()
    }

    /// One reading; `own_mic`: winfer's microphone was open when it was taken. Whether
    /// [`Self::why`] changed.
    pub fn update(&mut self, now: Instant, a: &Activity, own_mic: bool) -> bool {
        // Without the list of apps, a running input only means somebody else while ours is closed.
        let unknown_mic = !a.lists_apps && a.input_running && !own_mic;
        let why = if a.screen_shared {
            Some("the screen is being shared".to_string())
        } else if let Some(app) = &a.other_mic {
            Some(format!("{app} is using the microphone"))
        } else if a.camera {
            Some("the camera is on".to_string())
        } else if unknown_mic {
            Some("another app is using the microphone".to_string())
        } else {
            None
        };
        let before = self.why.clone();
        match why {
            Some(why) => {
                self.why = Some(why);
                self.clear_since = None;
            }
            None if self.why.is_some() => {
                let since = *self.clear_since.get_or_insert(now);
                if now.duration_since(since) >= RELEASE {
                    self.why = None;
                    self.clear_since = None;
                }
            }
            None => {}
        }
        before != self.why
    }

    /// Nothing listens on its own, so nothing needs watching.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Activity);
    impl Sensor for Fake {
        fn read(&self) -> Activity {
            self.0.clone()
        }
    }

    fn quiet() -> Activity {
        Activity { lists_apps: true, ..Default::default() }
    }

    #[test]
    fn calls_and_sharing_mute_at_once_and_release_after_a_while() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut m = AutoMute::default();
        assert!(!m.update(at(0), &quiet(), true));
        let zoom = Fake(Activity { other_mic: Some("zoom.us".into()), ..quiet() });
        assert!(m.update(at(1), &zoom.read(), true));
        assert_eq!(m.why(), Some("zoom.us is using the microphone"));
        assert!(!m.update(at(2), &quiet(), false));
        assert!(!m.update(at(4), &quiet(), false));
        // It comes back before the release: the wait starts over.
        m.update(at(5), &zoom.read(), false);
        assert!(!m.update(at(6), &quiet(), false));
        assert!(!m.update(at(10), &quiet(), false));
        assert!(m.update(at(11), &quiet(), false));
        assert_eq!(m.why(), None);
        for (a, word) in [(Activity { camera: true, ..quiet() }, "camera"), (Activity { screen_shared: true, ..quiet() }, "screen")] {
            let mut m = AutoMute::default();
            assert!(m.update(at(0), &a, true));
            assert!(m.why().unwrap().contains(word));
        }
    }

    #[test]
    fn without_a_list_of_apps_our_own_microphone_doesnt_count() {
        let t0 = Instant::now();
        let running = Activity { input_running: true, ..Default::default() };
        let mut m = AutoMute::default();
        assert!(!m.update(t0, &running, true));
        assert!(m.update(t0, &running, false));
        // With the list, only other apps count.
        let mut m = AutoMute::default();
        assert!(!m.update(t0, &Activity { input_running: true, ..quiet() }, false));
    }
}

#[cfg(test)]
mod smoke {
    #[test]
    #[ignore]
    fn read_the_system() {
        println!("{:?}", super::Sensor::read(&super::System));
    }
}
