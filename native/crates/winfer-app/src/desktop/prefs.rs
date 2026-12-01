//! The desktop companion's persisted settings, in the app state's `ui.desktop`: the mode, the
//! mute switch and where the bubble is on each screen.

use super::place::{self, Inset, Rect, Screen};
use serde_json::{Map, Value, json};

/// The settings group's name.
pub const GROUP: &str = "desktop";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    /// Desktop mode: the bubble and the menu bar item, and winfer starts without its window.
    pub on: bool,
    /// The microphone is muted (in either mode).
    pub muted: bool,
    /// The screen the bubble was last put on.
    pub screen: Option<String>,
    /// Its place on each screen it was ever dragged on.
    pub places: Vec<(String, Inset)>,
    /// The conversation above the bubble stays hidden (questions, typing and "Recent Turns"
    /// still show); the bubble's menu or the panel's button switches it.
    pub hide_transcript: bool,
}

impl Prefs {
    /// From the group's value; anything missing or malformed is the default (off, not muted).
    pub fn read(group: Option<&Value>) -> Self {
        let Some(v) = group else { return Self::default() };
        let places = v["places"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(id, p)| Some((id.clone(), Inset { right: p["right"].as_f64()?, bottom: p["bottom"].as_f64()? })))
                    .collect()
            })
            .unwrap_or_default();
        Self { on: v["on"].as_bool().unwrap_or(false), muted: v["muted"].as_bool().unwrap_or(false), screen: v["screen"].as_str().map(str::to_string), places, hide_transcript: v["hideTranscript"].as_bool().unwrap_or(false) }
    }

    /// From a saved state snapshot, before the app state is loaded (to start without a window).
    pub fn of_snapshot(snapshot: &Value) -> Self {
        Self::read(snapshot["ui"].get(GROUP))
    }

    pub fn write(&self) -> Value {
        let places: Map<String, Value> = self.places.iter().map(|(id, p)| (id.clone(), json!({ "right": p.right, "bottom": p.bottom }))).collect();
        json!({ "on": self.on, "muted": self.muted, "screen": self.screen, "places": places, "hideTranscript": self.hide_transcript })
    }

    pub fn inset(&self, screen: &str) -> Inset {
        self.places.iter().find(|(id, _)| id == screen).map_or(place::DEFAULT_INSET, |(_, p)| *p)
    }

    /// Where the bubble (a square of `size`) goes with the screens as they are now.
    pub fn bubble(&self, screens: &[Screen], size: f64) -> Option<Rect> {
        let screen = place::home_screen(screens, self.screen.as_deref())?;
        Some(place::at(screen, self.inset(&screen.id), size))
    }

    /// The user dropped the bubble at `window`: remembered for that screen. Where it ends up
    /// (kept on the screen).
    pub fn dropped(&mut self, screens: &[Screen], window: Rect) -> Option<Rect> {
        let screen = place::screen_of(screens, window)?;
        let window = window.within(screen.visible);
        let inset = place::inset_of(screen, window);
        self.places.retain(|(id, _)| *id != screen.id);
        self.places.push((screen.id.clone(), inset));
        self.screen = Some(screen.id.clone());
        Some(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: &str, x: f64, primary: bool) -> Screen {
        let r = Rect { x, y: 0.0, w: 1000.0, h: 800.0 };
        Screen { id: id.into(), frame: r, visible: r, primary, scale: 1.0 }
    }

    #[test]
    fn winfer_starts_with_its_window_unless_desktop_mode_was_chosen() {
        assert!(!Prefs::read(None).on);
        assert!(!Prefs::of_snapshot(&Value::Null).on);
        assert!(!Prefs::of_snapshot(&json!({ "ui": { "desktop": "nonsense" } })).on);
        assert!(Prefs::of_snapshot(&json!({ "ui": { "desktop": { "on": true } } })).on);
    }

    #[test]
    fn mode_mute_and_places_survive_a_restart() {
        let screens = [screen("a", 0.0, true), screen("b", 1000.0, false)];
        let mut p = Prefs { on: true, muted: true, ..Default::default() };
        p.dropped(&screens, Rect { x: 100.0, y: 200.0, w: 80.0, h: 80.0 }).unwrap();
        p.dropped(&screens, Rect { x: 1300.0, y: 300.0, w: 80.0, h: 80.0 }).unwrap();
        let back = Prefs::of_snapshot(&json!({ "ui": { "desktop": p.write() } }));
        assert_eq!((back.on, back.muted, back.screen.as_deref()), (true, true, Some("b")));
        assert_eq!(back.bubble(&screens, 80.0), Some(Rect { x: 1300.0, y: 300.0, w: 80.0, h: 80.0 }));
        // Without that screen: the other one's own saved place.
        assert_eq!(back.bubble(&screens[..1], 80.0), Some(Rect { x: 100.0, y: 200.0, w: 80.0, h: 80.0 }));
    }

    #[test]
    fn a_drop_beyond_the_edge_stays_on_the_screen() {
        let screens = [screen("a", 0.0, true)];
        let mut p = Prefs::default();
        let r = p.dropped(&screens, Rect { x: 960.0, y: -30.0, w: 80.0, h: 80.0 }).unwrap();
        assert_eq!((r.x, r.y), (920.0, 0.0));
        p.dropped(&screens, Rect { x: 0.0, y: 0.0, w: 80.0, h: 80.0 }).unwrap();
        assert_eq!(p.places.len(), 1, "one place per screen");
    }
}
