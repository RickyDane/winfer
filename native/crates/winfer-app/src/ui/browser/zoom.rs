//! Per-tab page zoom. The panel emulates a CSS viewport that is `1/zoom` of its size at `zoom`
//! times the pixel density: the page lays out as Chrome's zoom would, the picture keeps its
//! pixels, and input maps through the viewport's size as before. Plain `resize`, so older
//! Winfer Connect servers zoom too.

use gpui_kit::Modifiers;

use super::shortcuts::primary_mod;

const STEPS: [f32; 13] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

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
        assert_eq!(step(3.0, ZoomAction::In), 3.0);
        assert_eq!(step(0.5, ZoomAction::Out), 0.5);
        assert_eq!(step(2.5, ZoomAction::Reset), 1.0);
    }

    #[test]
    fn viewport_keeps_device_pixels() {
        assert_eq!(zoomed(800, 600, 2.0, 2.0), (400, 300, 4.0));
        assert_eq!(zoomed(800, 600, 2.0, 0.5), (1600, 1200, 1.0));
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
