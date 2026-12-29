//! Placeholders for what's on its way: the model pickers' rows and a transcript's summary.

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

fn bar(c: Colors, id: (&'static str, usize), row: usize, width: impl Into<Length>, height: f32) -> impl IntoElement {
    fill(c, id, row, div().w(width.into()).h(px(height)).rounded(px(height.min(10.0) / 2.0)), 0.24)
}

/// Colours a placeholder shape and sets it pulsing.
fn fill(c: Colors, id: (&'static str, usize), row: usize, shape: Div, alpha: f32) -> impl IntoElement {
    shape.flex_shrink_0().bg(Hsla { a: alpha, ..c.muted }).with_animation(
        id,
        Animation::new(Duration::from_millis(PULSE_MS)).repeat_synced().with_max_fps(30.0),
        move |d, t| d.opacity(pulse(t, row)),
    )
}

/// `rows` placeholder rows of `height` each: a mark and a name.
pub(super) fn model_skeleton(c: Colors, id: &'static str, rows: usize, height: f32) -> AnyElement {
    div().id(id).flex().flex_col().children((0..rows).map(|row| {
        div().h(px(height)).flex_shrink_0().flex().items_center().gap_2p5().px_2p5()
            .child(bar(c, ("skeleton-mark", row), row, px(14.0), 14.0))
            .child(bar(c, ("skeleton-name", row), row, px(WIDTHS[row % WIDTHS.len()]), 9.0))
    }))
    .into_any_element()
}

/// Placeholders for the picker's provider rail.
pub(super) fn rail_skeleton(c: Colors, count: usize) -> impl Iterator<Item = AnyElement> {
    (0..count).map(move |i| div().size(px(32.0)).flex_shrink_0().flex().items_center().justify_center().child(bar(c, ("skeleton-rail", i), i, px(18.0), 18.0)).into_any_element())
}

/// A summary's shape: an opening paragraph, then headed lists. Each row is as tall as the line of
/// text that replaces it.
pub(super) fn summary_skeleton(c: Colors) -> AnyElement {
    enum Line {
        Text(f32),
        Heading(f32),
        Item(f32),
    }
    use Line::*;
    let lines = [Text(0.96), Text(0.89), Text(0.54), Heading(0.24), Item(0.72), Item(0.84), Item(0.61), Heading(0.31), Item(0.68), Item(0.77)];
    div().id("summary-skeleton").flex_shrink_0().flex().flex_col().children(lines.into_iter().enumerate().map(|(row, line)| {
        let slot = div().h(px(21.6)).flex_shrink_0().flex().items_center().gap_2p5();
        match line {
            Text(w) => slot.child(bar(c, ("summary-line", row), row, relative(w), 9.0)),
            Heading(w) => slot.h(px(42.0)).items_end().pb(px(7.0))
                .child(fill(c, ("summary-line", row), row, div().w(relative(w)).h(px(12.0)).rounded(px(6.0)), 0.34)),
            Item(w) => slot.pl_2()
                .child(fill(c, ("summary-dot", row), row, div().size(px(5.0)).rounded_full(), 0.34))
                .child(bar(c, ("summary-line", row), row, relative(w), 9.0)),
        }
    }))
    .into_any_element()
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
