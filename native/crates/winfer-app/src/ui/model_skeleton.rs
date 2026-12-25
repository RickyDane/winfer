//! Placeholder rows the model pickers show while a model list is on its way.

use crate::theme::Colors;
use gpui_kit::*;
use std::f32::consts::TAU;
use std::time::Duration;

/// One pulse, start to start.
const PULSE_MS: u64 = 1400;
/// Name widths, uneven so the rows read as a list of models.
const WIDTHS: [f32; 6] = [112.0, 148.0, 96.0, 134.0, 120.0, 86.0];

/// A bar's opacity at `t` (0..1) of the pulse; later rows lag, so the light travels down the list.
fn pulse(t: f32, row: usize) -> f32 {
    0.7 + 0.3 * ((t - row as f32 * 0.09) * TAU).cos()
}

fn bar(c: Colors, id: (&'static str, usize), row: usize, width: f32, height: f32) -> impl IntoElement {
    div().w(px(width)).h(px(height)).flex_shrink_0().rounded(px(height.min(10.0) / 2.0)).bg(Hsla { a: 0.24, ..c.muted }).with_animation(
        id,
        Animation::new(Duration::from_millis(PULSE_MS)).repeat_synced().with_max_fps(30.0),
        move |d, t| d.opacity(pulse(t, row)),
    )
}

/// `rows` placeholder rows of `height` each: a mark and a name.
pub(super) fn model_skeleton(c: Colors, id: &'static str, rows: usize, height: f32) -> AnyElement {
    div().id(id).flex().flex_col().children((0..rows).map(|row| {
        div().h(px(height)).flex_shrink_0().flex().items_center().gap_2p5().px_2p5()
            .child(bar(c, ("skeleton-mark", row), row, 14.0, 14.0))
            .child(bar(c, ("skeleton-name", row), row, WIDTHS[row % WIDTHS.len()], 9.0))
    }))
    .into_any_element()
}

/// Placeholders for the picker's provider rail.
pub(super) fn rail_skeleton(c: Colors, count: usize) -> impl Iterator<Item = AnyElement> {
    (0..count).map(move |i| div().size(px(32.0)).flex_shrink_0().flex().items_center().justify_center().child(bar(c, ("skeleton-rail", i), i, 18.0, 18.0)).into_any_element())
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `#[test]` would shadow the built-in one.
    use super::pulse;

    #[test]
    fn the_pulse_stays_visible_and_loops_without_a_jump() {
        for row in 0..6 {
            for step in 0..=100 {
                let o = pulse(step as f32 / 100.0, row);
                assert!((0.4 - 1e-4..=1.0 + 1e-4).contains(&o), "{o}");
            }
            assert!((pulse(0.0, row) - pulse(1.0, row)).abs() < 1e-4);
        }
    }
}
