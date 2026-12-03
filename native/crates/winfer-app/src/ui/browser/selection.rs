//! Click-count normalization and drag-release safety for browser text selection (drag, double-click
//! word select, triple-click paragraph/line select, and Shift+click range extension).

use gpui_kit::Modifiers;
use std::time::{Duration, Instant};

const MULTI_CLICK_WINDOW: Duration = Duration::from_millis(500);
const MULTI_CLICK_MAX_DIST_SQ: f32 = 36.0; // 6 CSS px radius

#[derive(Default, Debug, Clone)]
pub struct ClickTracker {
    last_at: Option<Instant>,
    last_pos: (f32, f32),
    count: u32,
}

impl ClickTracker {
    /// Computes the CDP `clickCount` (1, 2, or 3) for a left mouse press at page CSS coordinates
    /// `pos`. Handles:
    /// - Shift+click: always 1 (extends selection from anchor instead of word-selecting).
    /// - Multi-click distance & timeout checks (also ensures triple-click works even on platforms
    ///   where GPUI caps `os_click_count` at 2).
    /// - Wraps 4+ clicks cleanly (`1 -> 2 -> 3 -> 1`), matching Chromium's selection cycling.
    pub fn record_left_press(&mut self, now: Instant, pos: (f32, f32), os_click_count: usize, modifiers: &Modifiers) -> u32 {
        if modifiers.shift {
            self.last_at = Some(now);
            self.last_pos = pos;
            self.count = 1;
            return 1;
        }
        let close_in_time = self
            .last_at
            .is_some_and(|at| now.saturating_duration_since(at) <= MULTI_CLICK_WINDOW);
        let dx = pos.0 - self.last_pos.0;
        let dy = pos.1 - self.last_pos.1;
        let close_in_space = dx * dx + dy * dy <= MULTI_CLICK_MAX_DIST_SQ;

        let next = if close_in_time && close_in_space {
            let from_self = (self.count % 3) + 1;
            let from_os = if os_click_count >= 1 {
                ((os_click_count as u32 - 1) % 3) + 1
            } else {
                from_self
            };
            // Prefer our own 1->2->3 progression when OS caps click_count at 2 on triple-click,
            // otherwise follow OS when it agrees.
            if self.count == 2 && os_click_count == 2 {
                3
            } else if os_click_count >= 1 && os_click_count <= 3 {
                from_os.max(from_self).min(3)
            } else {
                from_self
            }
        } else {
            1
        };

        self.last_at = Some(now);
        self.last_pos = pos;
        self.count = next;
        next
    }

    pub fn reset(&mut self) {
        self.last_at = None;
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_double_triple_and_wrap_clicks() {
        let mut t = ClickTracker::default();
        let m = Modifiers::default();
        let t0 = Instant::now();
        assert_eq!(t.record_left_press(t0, (100.0, 50.0), 1, &m), 1);
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(120), (101.0, 50.0), 2, &m), 2);
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(240), (102.0, 50.0), 3, &m), 3);
        // 4th click wraps back to 1
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(360), (102.0, 50.0), 4, &m), 1);
    }

    #[test]
    fn triple_click_works_even_if_os_caps_at_two() {
        let mut t = ClickTracker::default();
        let m = Modifiers::default();
        let t0 = Instant::now();
        assert_eq!(t.record_left_press(t0, (50.0, 50.0), 1, &m), 1);
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(100), (50.0, 50.0), 2, &m), 2);
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(200), (50.0, 50.0), 2, &m), 3);
    }

    #[test]
    fn shift_click_and_far_click_always_reset_to_one() {
        let mut t = ClickTracker::default();
        let plain = Modifiers::default();
        let shift = Modifiers { shift: true, ..Default::default() };
        let t0 = Instant::now();
        assert_eq!(t.record_left_press(t0, (50.0, 50.0), 1, &plain), 1);
        // Shift+click shortly after at another point must be clickCount=1 to extend selection.
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(150), (200.0, 50.0), 2, &shift), 1);
        // Fast click far away resets to 1.
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(200), (300.0, 50.0), 2, &plain), 1);
    }

    #[test]
    fn slow_click_resets_to_one() {
        let mut t = ClickTracker::default();
        let m = Modifiers::default();
        let t0 = Instant::now();
        assert_eq!(t.record_left_press(t0, (50.0, 50.0), 1, &m), 1);
        assert_eq!(t.record_left_press(t0 + Duration::from_millis(700), (50.0, 50.0), 1, &m), 1);
    }
}
