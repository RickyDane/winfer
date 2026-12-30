//! The left sidebar's slide: toggled off it glides out past the window's left edge while the content
//! widens into its place, toggled on it comes back the same way. Nothing stays behind.

use std::time::{Duration, Instant};

const SLIDE: Duration = Duration::from_millis(180);

/// How much of the sidebar shows, from 0 (gone) to 1, on its way to where it was toggled.
#[derive(Default)]
pub(super) struct SidebarSlide {
    open: bool,
    /// The share shown when the current move began: a toggle midway turns around from there.
    from: f32,
    started: Option<Instant>,
    /// The saved state was loaded as of the last frame. Before, the sidebar just takes its place.
    ready: bool,
}

impl SidebarSlide {
    /// The share shown at `now` and whether it's still moving (another frame is needed).
    pub fn step(&mut self, open: bool, ready: bool, now: Instant) -> (f32, bool) {
        if open != self.open {
            self.from = self.shown(now);
            self.open = open;
            self.started = self.ready.then_some(now);
        }
        self.ready = ready;
        if self.started.is_some_and(|at| now.duration_since(at) >= SLIDE) {
            self.started = None;
        }
        (self.shown(now), self.started.is_some())
    }

    fn shown(&self, now: Instant) -> f32 {
        let to = if self.open { 1.0 } else { 0.0 };
        let Some(at) = self.started else { return to };
        let t = (now.duration_since(at).as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
        self.from + (to - self.from) * (1.0 - (1.0 - t).powi(4))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn slides_out_completely_and_back() {
        let t0 = Instant::now();
        let mut s = SidebarSlide::default();
        assert_eq!(s.step(true, true, t0), (1.0, false), "the first frame doesn't animate");
        assert_eq!(s.step(false, true, t0), (1.0, true));
        let (mid, moving) = s.step(false, true, t0 + ms(40));
        assert!(moving && mid > 0.0 && mid < 1.0);
        assert_eq!(s.step(false, true, t0 + ms(180)), (0.0, false));
        assert_eq!(s.step(true, true, t0 + ms(500)), (0.0, true));
        assert_eq!(s.step(true, true, t0 + ms(700)), (1.0, false));
    }

    #[test]
    fn a_toggle_midway_turns_around_without_a_jump() {
        let t0 = Instant::now();
        let mut s = SidebarSlide::default();
        s.step(true, true, t0);
        s.step(false, true, t0);
        let (before, _) = s.step(false, true, t0 + ms(50));
        let (after, moving) = s.step(true, true, t0 + ms(50));
        assert!(moving && (before - after).abs() < 0.001);
    }

    #[test]
    fn a_sidebar_saved_as_hidden_doesnt_slide_away_at_startup() {
        let t0 = Instant::now();
        let mut s = SidebarSlide::default();
        s.step(true, false, t0);
        assert_eq!(s.step(false, true, t0 + ms(30)), (0.0, false));
    }
}
