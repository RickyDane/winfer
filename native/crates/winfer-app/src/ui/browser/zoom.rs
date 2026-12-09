//! Per-site page zoom, 80–120% in 10% steps like a browser, remembered per origin in the
//! settings (`ui.browser.zoom`). The panel emulates a CSS viewport that is `1/zoom` of its size at
//! `zoom` times the pixel density: the page lays out as Chrome's zoom would, the picture keeps its
//! pixels, and input maps through the viewport's size as before. Plain `resize`, so older
//! Winfer Connect servers zoom too.

use gpui_kit::Modifiers;
use serde_json::{json, Map, Value};

use super::shortcuts::primary_mod;
use crate::model::BROWSER_SETTINGS_GROUP;

const STEPS: [f32; 5] = [0.8, 0.9, 1.0, 1.1, 1.2];
const ZOOM_KEY: &str = "zoom";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomAction {
    In,
    Out,
    Reset,
}

/// ⌘ (macOS) or Ctrl with `=`/`+`, `-`, `0`. Never with Alt (AltGr typing).
pub fn zoom_shortcut(key: &str, m: &Modifiers, mac: bool) -> Option<ZoomAction> {
    if !primary_mod(m, mac) {
        return None;
    }
    match key {
        "=" | "+" => Some(ZoomAction::In),
        "-" => Some(ZoomAction::Out),
        "0" if !m.shift => Some(ZoomAction::Reset),
        _ => None,
    }
}

pub fn step(zoom: f32, action: ZoomAction) -> f32 {
    match action {
        ZoomAction::In => STEPS.iter().copied().find(|&s| s > zoom + 0.001).unwrap_or(STEPS[STEPS.len() - 1]),
        ZoomAction::Out => STEPS.iter().rev().copied().find(|&s| s < zoom - 0.001).unwrap_or(STEPS[0]),
        ZoomAction::Reset => 1.0,
    }
}

pub fn can_step(zoom: f32, action: ZoomAction) -> bool {
    (step(zoom, action) - zoom).abs() > 0.001
}

pub fn percent(zoom: f32) -> u32 {
    (zoom * 100.0).round() as u32
}

/// The site a page's zoom belongs to (`scheme://host:port`); none for `about:`, errors and the like.
pub fn origin_key(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.origin().ascii_serialization())
}

/// The nearest allowed zoom to a stored or typed value.
fn snap(zoom: f64) -> f32 {
    STEPS.iter().copied().min_by(|a, b| (*a as f64 - zoom).abs().total_cmp(&(*b as f64 - zoom).abs())).unwrap_or(1.0)
}

/// The saved zoom of a site (100% when none, or not a number).
pub fn stored(rest: &Map<String, Value>, origin: &str) -> f32 {
    rest.get(BROWSER_SETTINGS_GROUP)
        .and_then(|b| b.get(ZOOM_KEY))
        .and_then(|z| z.get(origin))
        .and_then(Value::as_f64)
        .filter(|p| p.is_finite())
        .map_or(1.0, |p| snap(p / 100.0))
}

/// Saves a site's zoom as a percentage; 100% removes the entry.
pub fn store(rest: &mut Map<String, Value>, origin: &str, zoom: f32) {
    let group = rest.entry(BROWSER_SETTINGS_GROUP.to_string()).or_insert_with(|| json!({}));
    if !group.is_object() {
        *group = json!({});
    }
    let sites = group.as_object_mut().expect("object").entry(ZOOM_KEY).or_insert_with(|| json!({}));
    if !sites.is_object() {
        *sites = json!({});
    }
    let sites = sites.as_object_mut().expect("object");
    let zoom = snap(zoom as f64);
    if zoom == 1.0 {
        sites.remove(origin);
    } else {
        sites.insert(origin.to_string(), json!(percent(zoom)));
    }
}

/// The CSS viewport and pixel density that show a `width`×`height` panel at `zoom`.
pub fn zoomed(width: u32, height: u32, scale: f64, zoom: f32) -> (u32, u32, f64) {
    let z = zoom as f64;
    ((width as f64 / z).round() as u32, (height as f64 / z).round() as u32, scale * z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_bounds() {
        assert_eq!(step(1.0, ZoomAction::In), 1.1);
        assert_eq!(step(1.0, ZoomAction::Out), 0.9);
        assert_eq!(step(1.2, ZoomAction::In), 1.2);
        assert_eq!(step(0.8, ZoomAction::Out), 0.8);
        assert_eq!(step(0.8, ZoomAction::Reset), 1.0);
        assert_eq!(step(1.2, ZoomAction::Reset), 1.0);
        assert!(can_step(1.1, ZoomAction::In));
        assert!(!can_step(1.2, ZoomAction::In));
        assert!(!can_step(0.8, ZoomAction::Out));
        assert_eq!(percent(1.1), 110);
        let mut z = 0.8;
        for _ in 0..6 {
            z = step(z, ZoomAction::In);
        }
        assert_eq!(z, 1.2);
    }

    #[test]
    fn origins_only_for_web_pages() {
        assert_eq!(origin_key("https://example.com/a/b?q=1#x").as_deref(), Some("https://example.com"));
        assert_eq!(origin_key("http://localhost:3000/x").as_deref(), Some("http://localhost:3000"));
        assert_eq!(origin_key("http://localhost:8000/").as_deref(), Some("http://localhost:8000"));
        assert_eq!(origin_key("about:blank"), None);
        assert_eq!(origin_key(""), None);
    }

    #[test]
    fn zoom_is_remembered_per_site() {
        let mut rest = Map::new();
        assert_eq!(stored(&rest, "https://a.dev"), 1.0);
        store(&mut rest, "https://a.dev", 1.2);
        store(&mut rest, "https://b.dev", 0.8);
        assert_eq!(stored(&rest, "https://a.dev"), 1.2);
        assert_eq!(stored(&rest, "https://b.dev"), 0.8);
        assert_eq!(rest["browser"]["zoom"]["https://a.dev"], 120);
        // Other browser settings stay put, 100% forgets the site.
        rest["browser"]["quality"] = json!(70);
        store(&mut rest, "https://a.dev", 1.0);
        assert_eq!(stored(&rest, "https://a.dev"), 1.0);
        assert!(rest["browser"]["zoom"].get("https://a.dev").is_none());
        assert_eq!(rest["browser"]["quality"], 70);
    }

    #[test]
    fn stored_values_are_snapped_into_range() {
        let rest = json!({ "browser": { "zoom": { "https://a.dev": 300, "https://b.dev": 20, "https://c.dev": 108, "https://d.dev": "x" } } });
        let rest = rest.as_object().unwrap();
        assert_eq!(stored(rest, "https://a.dev"), 1.2);
        assert_eq!(stored(rest, "https://b.dev"), 0.8);
        assert_eq!(stored(rest, "https://c.dev"), 1.1);
        assert_eq!(stored(rest, "https://d.dev"), 1.0);
    }

    #[test]
    fn viewport_keeps_device_pixels() {
        assert_eq!(zoomed(800, 600, 2.0, 1.25), (640, 480, 2.5));
        let (w, h, scale) = zoomed(800, 600, 2.0, 0.8);
        assert_eq!((w, h), (1000, 750));
        assert!((scale - 1.6).abs() < 1e-6);
    }

    #[test]
    fn shortcuts_need_the_primary_modifier_without_alt() {
        let cmd = Modifiers { platform: true, ..Default::default() };
        let ctrl = Modifiers { control: true, ..Default::default() };
        let altgr = Modifiers { control: true, alt: true, ..Default::default() };
        assert_eq!(zoom_shortcut("=", &cmd, true), Some(ZoomAction::In));
        assert_eq!(zoom_shortcut("-", &ctrl, false), Some(ZoomAction::Out));
        assert_eq!(zoom_shortcut("0", &ctrl, false), Some(ZoomAction::Reset));
        assert_eq!(zoom_shortcut("0", &altgr, false), None);
        assert_eq!(zoom_shortcut("-", &Modifiers::default(), true), None);
    }
}
