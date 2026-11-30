//! A picture of part of a screen, for "Ask Jarvis about this" on the drawing overlay. Taking it
//! needs the screen recording permission, which is the desktop helper's (plan 4.5), not winfer's:
//! [`HelperCapture`] asks the helper (which leaves never-touch apps and winfer's own overlay out,
//! and refuses with one of them in front). Without a helper the default is [`Unavailable`] and
//! only the coordinates of what was marked go to Jarvis.

use super::place::{Rect, Screen};
use serde_json::json;
use std::sync::Arc;
use winfer_core::jarvis_policy::{ComputerAction, ComputerKind, ProposedAction, Target};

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

/// The desktop helper's screenshot of the region, as the user's own request (it's logged in the
/// action log like Jarvis's).
pub struct HelperCapture;

/// The helper's action for a picture of `region` at the screen's full resolution.
pub fn region_action(screen: &Screen, region: Rect) -> ComputerAction {
    let edge = ((region.w.max(region.h) * screen.scale).ceil() as u32).clamp(256, 4096);
    ComputerAction {
        kind: ComputerKind::Screenshot,
        target: Target::default(),
        intent: "the user asked Jarvis about an area they marked on the screen".into(),
        text: None,
        args: json!({ "rect": { "x": region.x, "y": region.y, "w": region.w, "h": region.h }, "max_edge": edge, "png": true }),
    }
}

impl RegionCapture for HelperCapture {
    fn available(&self) -> bool {
        super::helper::launch().is_some()
    }

    fn capture(&self, screen: &Screen, region: Rect) -> Result<Vec<u8>, String> {
        use base64::Engine;
        use winfer_desktop_helper::proto::{Response, TurnInfo};
        let action = ProposedAction::Computer(region_action(screen, region));
        match super::helper::with(|c| c.tool().perform(action.clone(), TurnInfo::default(), None))? {
            Response::Done { result } => base64::engine::general_purpose::STANDARD.decode(result["image"].as_str().unwrap_or_default()).map_err(|e| e.to_string()),
            Response::Missing { reason, .. } => Err(reason),
            Response::Denied(d) => Err(d.to_string()),
            Response::Unavailable { reason } | Response::Error { message: reason } => Err(reason),
            other => Err(format!("unexpected answer from the desktop helper: {other:?}")),
        }
    }
}

/// The helper's capture where there is a helper.
pub fn current() -> Arc<dyn RegionCapture> {
    if HelperCapture.available() { Arc::new(HelperCapture) } else { Arc::new(Unavailable) }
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

    #[test]
    fn marked_areas_are_taken_at_full_resolution_as_png() {
        let screen = Screen { id: "a".into(), frame: Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 }, visible: Rect::default(), primary: true, scale: 2.0 };
        let a = region_action(&screen, Rect { x: 100.0, y: 50.0, w: 300.0, h: 200.0 });
        assert_eq!(a.kind, ComputerKind::Screenshot);
        assert_eq!(a.args["rect"], json!({ "x": 100.0, "y": 50.0, "w": 300.0, "h": 200.0 }));
        assert_eq!(a.args["max_edge"], 600);
        assert_eq!(a.args["png"], true);
        // The helper reads it the same way.
        let shot: winfer_desktop_helper::computer::ShotArgs = serde_json::from_value(a.args).unwrap();
        assert!(shot.png && shot.edge() == 600);
    }
}
