//! The title bar's usage rings (mockups/usage-rings): the 5-hour limit inside, the weekly one
//! around it, in the style, size and direction picked in Settings → Appearance.

use super::settings_kit::{Sect, rows, sect, srow};
use super::usage::at_text;
use super::*;
use crate::model::AppState;
use crate::theme::{ICON_SM, SP_5, alpha};
use serde_json::Value;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use winfer_core::usage::{Snapshot, UsageWindow, left_now};

/// The `AppState::rest` group the picks are saved under.
pub(super) const GROUP: &str = "usageRing";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RingStyle {
    Double,
    Gauge,
    Segments,
    Activity,
    Core,
    Single,
}

impl RingStyle {
    const ALL: [(RingStyle, &'static str, &'static str, &'static str); 6] = [
        (RingStyle::Double, "double", "Double ring", "Two thin rings, one inside the other."),
        (RingStyle::Gauge, "gauge", "Gauge", "Open arcs with round ends."),
        (RingStyle::Segments, "segments", "Segments", "Seven pieces for the week, five for the 5-hour limit."),
        (RingStyle::Activity, "activity", "Activity rings", "Thick rings in the agent's colour."),
        (RingStyle::Core, "core", "Core and ring", "The 5-hour limit as a disc, the week around it, the logo beside."),
        (RingStyle::Single, "single", "Single ring", "One ring for the tightest limit."),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RingPrefs {
    pub style: RingStyle,
    /// Width of the ring, in pixels.
    pub size: u8,
    /// The rings fill with what's used instead of draining with what's left.
    pub used: bool,
}

pub(super) const SIZES: [(u8, &str); 3] = [(24, "Small"), (26, "Medium"), (28, "Large")];
pub(super) const DEFAULT_SIZE: u8 = 26;

impl RingPrefs {
    pub fn read(state: &AppState) -> Self {
        let group = state.rest.get(GROUP);
        let style = group.and_then(|g| g["style"].as_str());
        let size = group.and_then(|g| g["size"].as_u64()).and_then(|n| SIZES.iter().find(|s| u64::from(s.0) == n)).map_or(DEFAULT_SIZE, |s| s.0);
        RingPrefs {
            style: RingStyle::ALL.iter().find(|s| Some(s.1) == style).map_or(RingStyle::Double, |s| s.0),
            size,
            used: group.and_then(|g| g["used"].as_bool()).unwrap_or(false),
        }
    }

    /// The share of a ring that is drawn for `left` percent of a limit.
    fn fraction(&self, left: f64) -> f32 {
        let left = (left / 100.0).clamp(0.0, 1.0) as f32;
        if self.used { 1.0 - left } else { left }
    }
}

/// One limit: percent left and when it resets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Limit {
    pub left: f64,
    pub resets_at: Option<f64>,
}

/// The 5-hour and weekly limits of a reading, each averaged over its model groups
/// (Antigravity's `week-0`, `week-1`); per-model extras like `week-opus` don't count.
pub(super) fn limits(snapshot: &Snapshot, now: f64) -> (Option<Limit>, Option<Limit>) {
    let of = |base: &str| {
        let is = |w: &&UsageWindow| {
            w.kind == base || w.kind.strip_prefix(base).and_then(|r| r.strip_prefix('-')).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        let found: Vec<&UsageWindow> = snapshot.windows.iter().filter(is).collect();
        (!found.is_empty()).then(|| Limit {
            left: found.iter().map(|w| left_now(w, now)).sum::<f64>() / found.len() as f64,
            resets_at: found.iter().filter_map(|w| w.resets_at).filter(|r| *r > now).reduce(f64::min),
        })
    };
    (of("session"), of("week"))
}

/// The tooltip's lines for both limits.
pub(super) fn limit_lines(five: Option<Limit>, week: Option<Limit>, used: bool, now: f64) -> String {
    [("5-hour", five), ("Week", week)].into_iter()
        .filter_map(|(name, limit)| {
            let l = limit?;
            let (pct, word) = if used { (100.0 - l.left, "used") } else { (l.left, "left") };
            let reset = l.resets_at.map(|r| format!(" · resets {}", at_text(r, now))).unwrap_or_default();
            Some(format!("\n{name}: {:.0}% {word}{reset}", pct.round()))
        })
        .collect()
}

/// What a ring shows.
#[derive(Clone, Copy, Debug)]
pub(super) enum Reading {
    /// Percent left of the 5-hour and weekly limits.
    Both { five: f64, week: f64 },
    /// An agent without that pair: one number, the tightest limit.
    One { left: f64 },
    /// Nothing readable.
    Unknown,
}

impl Reading {
    /// `overall` is what's left of the tightest limit; `both` come from [`limits`].
    pub fn new(overall: f64, both: (Option<Limit>, Option<Limit>), style: RingStyle) -> Self {
        match both {
            (Some(five), Some(week)) if style != RingStyle::Single => Reading::Both { five: five.left, week: week.left },
            _ => Reading::One { left: overall },
        }
    }
}

/// Amber under 30% left, red at 10%.
fn tone(left: f64, base: Hsla, c: Colors) -> Hsla {
    if left <= 10.0 { c.danger } else if left < 30.0 { c.warning } else { base }
}

/// The quiet track under an arc; red once the limit is reached.
fn track(left: f64, base: Hsla, c: Colors) -> Hsla {
    if left <= 0.5 { alpha(c.danger, 0.35) } else { base }
}

/// A band of `stroke` width around `radius`, from `from` turning `sweep` (both in turns, 0 at
/// 12 o'clock), as one filled shape so translucent colours don't double up at round ends.
fn paint_band(window: &mut Window, center: Point<Pixels>, radius: f32, stroke: f32, from: f32, sweep: f32, round: bool, color: Hsla) {
    if sweep <= 0.0 || radius <= 0.0 {
        return;
    }
    let at = |angle: f32, r: f32| point(center.x + px(r * angle.cos()), center.y + px(r * angle.sin()));
    let (start, end) = (from * TAU - FRAC_PI_2, (from + sweep) * TAU - FRAC_PI_2);
    let (outer, inner, half) = (radius + stroke / 2.0, (radius - stroke / 2.0).max(0.0), stroke / 2.0);
    let steps = ((sweep * 72.0).ceil() as usize).max(2);
    let angle = |i: usize| start + (end - start) * i as f32 / steps as f32;
    let round = round && sweep < 1.0;
    let mut path = PathBuilder::fill();
    path.move_to(at(angle(0), outer));
    for i in 1..=steps {
        path.line_to(at(angle(i), outer));
    }
    // Half a circle around the end of the middle line, from one edge to the other.
    let cap = |path: &mut PathBuilder, a: f32, from_angle: f32| {
        let mid = at(a, radius);
        for i in 1..8 {
            let t = from_angle + PI * i as f32 / 8.0;
            path.line_to(point(mid.x + px(half * t.cos()), mid.y + px(half * t.sin())));
        }
    };
    if round {
        cap(&mut path, end, end);
    }
    for i in (0..=steps).rev() {
        path.line_to(at(angle(i), inner));
    }
    if round {
        cap(&mut path, start, start + PI);
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// The mark and the rings around (or, for the core style, beside) it. `brand` is the agent's
/// colour, for the activity rings.
pub(super) fn usage_ring(mark: AnyElement, brand: Hsla, reading: Reading, prefs: RingPrefs, c: Colors) -> Div {
    let size = f32::from(prefs.size);
    // The alternative styles are drawn on a 28px grid.
    let k = size / 28.0;
    let neutral = alpha(c.fg, 0.75);
    let ring = canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let center = bounds.center();
        match reading {
            Reading::Unknown => paint_band(window, center, (size - 2.0) / 2.0, 2.0, 0.0, 1.0, false, alpha(c.warning, 0.35)),
            Reading::One { left } => {
                paint_band(window, center, (size - 2.0) / 2.0, 2.0, 0.0, 1.0, false, track(left, c.active, c));
                paint_band(window, center, (size - 2.0) / 2.0, 2.0, 0.0, prefs.fraction(left), false, tone(left, neutral, c));
            }
            Reading::Both { five, week } => {
                // A spent week blocks the 5-hour limit too: fade what is left of it.
                let dim = if week <= 0.5 { 0.3 } else { 1.0 };
                let paint = |window: &mut Window, left: f64, radius: f32, stroke: f32, base: Hsla, quiet: Hsla, dim: f32, from: f32, sweep: f32, round: bool| {
                    let cap_track = round && sweep < 1.0;
                    paint_band(window, center, radius, stroke, from, sweep, cap_track, track(left, quiet, c));
                    paint_band(window, center, radius, stroke, from, sweep * prefs.fraction(left), round, alpha(tone(left, base, c), dim * tone(left, base, c).a));
                };
                match prefs.style {
                    RingStyle::Double | RingStyle::Single => {
                        let (outer, inner, stroke) = match prefs.size {
                            24 => (11.0, 8.0, 1.75),
                            28 => (13.0, 9.0, 2.25),
                            _ => (12.0, 8.5, 2.0),
                        };
                        paint(window, week, outer, stroke, neutral, c.active, 1.0, 0.0, 1.0, false);
                        paint(window, five, inner, stroke, neutral, c.active, dim, 0.0, 1.0, false);
                    }
                    RingStyle::Gauge => {
                        // 270°, the gap at the bottom.
                        paint(window, week, 12.5 * k, 2.2 * k, neutral, c.active, 1.0, 0.625, 0.75, true);
                        paint(window, five, 8.5 * k, 2.2 * k, neutral, c.active, dim, 0.625, 0.75, true);
                    }
                    RingStyle::Segments => {
                        for (left, radius, n, dim) in [(week, 12.5 * k, 7, 1.0), (five, 8.8 * k, 5, dim)] {
                            let gap = 1.5 * k / (TAU * radius);
                            let piece = 1.0 / n as f32 - gap;
                            let lit = prefs.fraction(left) * n as f32;
                            for i in 0..n {
                                let from = i as f32 / n as f32 + gap / 2.0;
                                paint_band(window, center, radius, 2.2 * k, from, piece, false, track(left, c.active, c));
                                let color = tone(left, neutral, c);
                                paint_band(window, center, radius, 2.2 * k, from, piece * (lit - i as f32).clamp(0.0, 1.0), false, alpha(color, dim * color.a));
                            }
                        }
                    }
                    RingStyle::Activity => {
                        let quiet = alpha(brand, 0.16);
                        paint(window, week, 12.2 * k, 3.2 * k, alpha(brand, 0.55), quiet, 1.0, 0.0, 1.0, true);
                        paint(window, five, 8.2 * k, 3.2 * k, brand, quiet, dim, 0.0, 1.0, true);
                    }
                    RingStyle::Core => {
                        paint(window, week, 12.5 * k, 1.6 * k, neutral, c.active, 1.0, 0.0, 1.0, false);
                        // A disc is a band as wide as its radius.
                        paint(window, five, 4.25 * k, 8.5 * k, neutral, c.active, dim, 0.0, 1.0, false);
                    }
                }
            }
        }
    }).absolute().size_full();
    let rings = div().relative().size(px(size)).flex_shrink_0().flex().items_center().justify_center().child(ring);
    if prefs.style == RingStyle::Core && matches!(reading, Reading::Both { .. }) {
        div().flex().items_center().gap(px(4.0)).child(mark).child(rings)
    } else {
        rings.child(mark)
    }
}

/// The mark's size inside (or beside) a ring.
pub(super) fn mark_size(prefs: RingPrefs, reading: Reading) -> f32 {
    let k = f32::from(prefs.size) / 28.0;
    match (reading, prefs.style) {
        (Reading::Both { .. }, RingStyle::Double) => if prefs.size == 28 { 11.0 } else { 9.0 },
        (Reading::Both { .. }, RingStyle::Activity) => (8.0 * k).round(),
        (Reading::Both { .. }, RingStyle::Core) => 12.0,
        (Reading::Both { .. }, _) => (9.0 * k).round(),
        _ => 12.0,
    }
}

impl Root {
    /// Appearance → Usage ring: the style (each with a sample), the size and the direction.
    pub(super) fn usage_ring_section(&mut self, c: Colors, cx: &mut Context<Self>) -> Sect {
        let prefs = RingPrefs::read(self.state.read(cx));
        let mut list = rows(c);
        for (style, id, label, about) in RingStyle::ALL {
            let selected = style == prefs.style;
            let sample_prefs = RingPrefs { style, ..prefs };
            let mut samples = div().flex().items_center().gap(px(11.0));
            // Plenty left, a low 5-hour limit, a low week.
            for (five, week) in [(72.0, 55.0), (18.0, 70.0), (60.0, 8.0)] {
                let both = (Some(Limit { left: five, resets_at: None }), Some(Limit { left: week, resets_at: None }));
                let reading = Reading::new(f64::min(five, week), both, style);
                let mark = crate::ui::code_pickers::mark(c, "claude", mark_size(sample_prefs, reading), 1.0);
                samples = samples.child(usage_ring(mark, c.claude, reading, sample_prefs, c));
            }
            let check = div().w(ICON_SM).flex_shrink_0().when(selected, |d| d.child(Icon::new(IconName::Check).size(ICON_SM).text_color(c.accent)));
            let reset = if selected { self.reset_button("usageRing.style", c, cx) } else { None };
            list = list.child(
                div().id(SharedString::from(format!("usage-ring-{id}"))).cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_rest(GROUP, "style", Value::from(id), cx)))
                    .child(srow(c, label).desc(about).reset(reset).control(div().flex().items_center().gap(SP_5).child(samples).child(check))),
            );
        }
        let size = self.seg_control("usage-ring-size", SIZES.to_vec(), prefs.size, c, cx, |this, size, cx| this.set_rest(GROUP, "size", Value::from(size), cx));
        let fill = self.seg_control("usage-ring-fill", vec![(false, "Left"), (true, "Used")], prefs.used, c, cx, |this, used, cx| this.set_rest(GROUP, "used", Value::from(used), cx));
        list = list
            .child(srow(c, "Ring size").desc("How wide the rings are in the title bar.").reset(self.reset_button("usageRing.size", c, cx)).control(size))
            .child(srow(c, "Ring fill").desc("Left: a ring drains as you use the limit. Used: it fills up.").reset(self.reset_button("usageRing.used", c, cx)).control(fill));
        sect(c, "Usage ring").hint("The title bar's rings: the 5-hour limit inside, the weekly one outside. Agents without both show one ring.").child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{Limit, Reading, RingStyle, limit_lines, limits};
    use winfer_core::usage::{Snapshot, UsageWindow};

    fn snapshot(windows: &[(&str, f64)]) -> Snapshot {
        let windows = windows.iter().map(|(kind, used)| UsageWindow { kind: kind.to_string(), label: kind.to_string(), used_percent: *used, resets_at: None }).collect();
        Snapshot { provider: "claude".into(), windows, at: 0.0, reset_credits: None, resets: Vec::new() }
    }

    #[test]
    fn limits_average_model_groups_and_skip_per_model_extras() {
        let (five, week) = limits(&snapshot(&[("session-0", 20.0), ("session-1", 40.0), ("week", 10.0), ("week-opus", 100.0)]), 0.0);
        assert_eq!(five.map(|l| l.left), Some(70.0));
        assert_eq!(week.map(|l| l.left), Some(90.0));
        assert_eq!(limits(&snapshot(&[("week", 10.0), ("month-credit", 5.0)]), 0.0).0, None);
    }

    #[test]
    fn two_rings_need_both_limits_and_a_double_style() {
        let limit = |left| Some(Limit { left, resets_at: None });
        assert!(matches!(Reading::new(10.0, (limit(10.0), limit(50.0)), RingStyle::Gauge), Reading::Both { .. }));
        assert!(matches!(Reading::new(10.0, (limit(10.0), limit(50.0)), RingStyle::Single), Reading::One { .. }));
        assert!(matches!(Reading::new(50.0, (None, limit(50.0)), RingStyle::Double), Reading::One { .. }));
        assert_eq!(limit_lines(limit(10.0), None, true, 0.0), "\n5-hour: 90% used");
    }
}
