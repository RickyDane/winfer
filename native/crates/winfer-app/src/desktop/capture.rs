//! A picture of part of a screen, for "Ask Jarvis about this" on the drawing overlay. Taking it
//! needs the screen recording permission, which will live in the desktop helper (plan 4.5), not in
//! winfer: until the helper installs a [`RegionCapture`] with [`install`], the default is
//! [`Unavailable`] and only the coordinates of what was marked go to Jarvis.

use super::place::{Rect, Screen};
use std::sync::{Arc, RwLock};

pub trait RegionCapture: Send + Sync {
    /// Whether [`Self::capture`] can work at all (else it isn't tried).
    fn available(&self) -> bool {
        true
    }

    /// A PNG of `region` (global points) of `screen`, at the screen's scale, without winfer's own
    /// overlay on it. Called off the UI thread.
    fn capture(&self, screen: &Screen, region: Rect) -> Result<Vec<u8>, String>;
}

/// No screen capture (yet): the overlay sends coordinates only.
pub struct Unavailable;

impl RegionCapture for Unavailable {
    fn available(&self) -> bool {
        false
    }

    fn capture(&self, _: &Screen, _: Rect) -> Result<Vec<u8>, String> {
        Err("Screen capture isn't available here yet.".into())
    }
}

static CAPTURE: RwLock<Option<Arc<dyn RegionCapture>>> = RwLock::new(None);

/// Who takes pictures of the screen from now on.
#[allow(dead_code)] // the desktop helper's screenshot capability (later)
pub fn install(capture: Arc<dyn RegionCapture>) {
    *CAPTURE.write().unwrap_or_else(|e| e.into_inner()) = Some(capture);
}

pub fn current() -> Arc<dyn RegionCapture> {
    CAPTURE.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| Arc::new(Unavailable))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl RegionCapture for Fake {
        fn capture(&self, _: &Screen, region: Rect) -> Result<Vec<u8>, String> {
            Ok(vec![region.w as u8])
        }
    }

    #[test]
    fn nothing_is_captured_until_a_capture_is_installed() {
        let screen = Screen { id: "a".into(), frame: Rect::default(), visible: Rect::default(), primary: true, scale: 1.0 };
        let none = Unavailable;
        assert!(!none.available());
        assert!(none.capture(&screen, Rect::default()).is_err());
        let fake: Arc<dyn RegionCapture> = Arc::new(Fake);
        assert!(fake.available());
        assert_eq!(fake.capture(&screen, Rect { w: 7.0, ..Rect::default() }), Ok(vec![7]));
    }
}
