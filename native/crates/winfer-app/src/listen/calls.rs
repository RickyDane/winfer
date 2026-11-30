//! Auto-mute during video calls and screen sharing (plan 2.6, 4): while another app uses the
//! microphone or the camera, or the screen is shared, winfer doesn't listen on its own (wake
//! phrase and continuous). Push to talk stays, as the user asks for it. What the system says comes
//! from the detectors of proactive messages (`crate::proactive::signals`); [`AutoMute`] decides.

use std::time::{Duration, Instant};
use winfer_core::proactive::Signals;

/// How long everything must be clear before winfer listens again (calls renegotiate devices).
pub const RELEASE: Duration = Duration::from_secs(5);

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

    /// One reading. Whether [`Self::why`] changed.
    pub fn update(&mut self, now: Instant, s: &Signals) -> bool {
        let why = if s.screen_shared {
            Some("the screen is being shared")
        } else if s.microphone {
            Some("another app is using the microphone")
        } else if s.camera {
            Some("the camera is on")
        } else {
            None
        }
        .map(str::to_string);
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

    #[test]
    fn calls_and_sharing_mute_at_once_and_release_after_a_while() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let quiet = Signals::default();
        // A slide show or Do Not Disturb alone isn't a call.
        let mut m = AutoMute::default();
        assert!(!m.update(at(0), &Signals { presenting: true, do_not_disturb: true, ..quiet }));
        let call = Signals { microphone: true, ..quiet };
        assert!(m.update(at(1), &call));
        assert_eq!(m.why(), Some("another app is using the microphone"));
        assert!(!m.update(at(2), &quiet));
        assert!(!m.update(at(4), &quiet));
        // It comes back before the release: the wait starts over.
        m.update(at(5), &call);
        assert!(!m.update(at(6), &quiet));
        assert!(!m.update(at(10), &quiet));
        assert!(m.update(at(11), &quiet));
        assert_eq!(m.why(), None);
        for (s, word) in [(Signals { camera: true, ..quiet }, "camera"), (Signals { screen_shared: true, ..quiet }, "screen")] {
            let mut m = AutoMute::default();
            assert!(m.update(at(0), &s));
            assert!(m.why().unwrap().contains(word));
        }
    }
}
