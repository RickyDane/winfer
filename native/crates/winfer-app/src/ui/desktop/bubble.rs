//! The Jarvis desktop bubble: a sci-fi cyan HUD orb in a floating window of its own. A click talks
//! (push-to-talk), a drag moves it, a right click opens its menu, and the small badges around its
//! rim toggle mute, show watching level, or stop drawing/control. While Jarvis speaks, the orb
//! animates at 60 fps directly from [`crate::playback::levels`], and
//! while he listens it moves with the user's voice ([`crate::playback::input_levels`]).

use super::model::{Look, Pick, Watching};
use super::{Act, Link};
use crate::playback::{BAND_COUNT, Levels};
use crate::theme;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

// ───────────────────────── HUD palette ─────────────────────────
// Matches the card projection & laser draw-in cyan HUD palette (`h: 0.53`, electric cyan glow
// `#5ee7ff` / `#38d9ff`, crisp `#e8fdff` hot core highlights, over deep dark-navy glass `#0a121c`).

const GLASS_CORE: Hsla = Hsla { h: 0.59, s: 0.48, l: 0.08, a: 0.94 };
const GLASS_INNER: Hsla = Hsla { h: 0.57, s: 0.55, l: 0.13, a: 0.34 };
const BADGE_BG: Hsla = Hsla { h: 0.59, s: 0.48, l: 0.10, a: 0.94 };

#[inline]
fn cyan_glow(a: f32) -> Hsla {
    Hsla { h: 0.53, s: 0.98, l: 0.65, a: a.clamp(0.0, 1.0) }
}

#[inline]
fn cyan_bright(a: f32) -> Hsla {
    Hsla { h: 0.53, s: 0.96, l: 0.74, a: a.clamp(0.0, 1.0) }
}

#[inline]
fn cyan_hot(a: f32) -> Hsla {
    Hsla { h: 0.53, s: 1.0, l: 0.95, a: a.clamp(0.0, 1.0) }
}

#[inline]
fn listen_cyan(a: f32) -> Hsla {
    Hsla { h: 0.45, s: 0.92, l: 0.56, a: a.clamp(0.0, 1.0) }
}

#[inline]
fn amber_hud(a: f32) -> Hsla {
    Hsla { h: 0.11, s: 0.96, l: 0.62, a: a.clamp(0.0, 1.0) }
}

#[inline]
fn amber_hot(a: f32) -> Hsla {
    Hsla { h: 0.12, s: 1.0, l: 0.92, a: a.clamp(0.0, 1.0) }
}

#[inline]
fn muted_slate(a: f32) -> Hsla {
    Hsla { h: 0.56, s: 0.24, l: 0.48, a: a.clamp(0.0, 1.0) }
}

// ───────────────────────── orb geometry & animation math ─────────────────────────

const ORB_RADIUS: f32 = 31.5;
const MIC_RING_RADIUS: f32 = 34.4;
const SPOKE_COUNT: usize = 24;
const PULSE_PERIOD_S: f32 = 1.25;

#[derive(Clone, Default, PartialEq)]
pub(super) struct BubbleModel {
    /// "Alles lokal" is on.
    pub local: bool,
    pub look: Look,
    pub mic_open: bool,
    pub muted: bool,
    /// Jarvis took up something he overheard: the ✕ takes it back.
    pub correctable: bool,
    pub theme: String,
    /// A proactive message just came in.
    pub pulse: bool,
    /// An overlay takes the mouse: the badge says so and ends it.
    pub drawing: bool,
    /// Jarvis controls the computer: the badge says so and stops it.
    pub controlling: bool,
    /// Observing outside winfer (or paused): the eye says so and shows what was seen.
    pub eye: Option<Watching>,
}

/// Whether the bubble needs continuous 60 fps animation frames.
/// Idle (`Ready`) and `Muted` without an active proactive pulse return `false` for zero idle CPU.
pub(super) fn needs_animation(model: &BubbleModel) -> bool {
    model.pulse || matches!(model.look, Look::Speaking | Look::Thinking | Look::Listening | Look::NeedsYou)
}

/// Deterministic visual frame parameters for painting the Jarvis orb at time `time_s`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OrbFrame {
    pub look: Look,
    pub mic_open: bool,
    pub core_radius: f32,
    pub core_intensity: f32,
    pub halo_radius: f32,
    pub halo_alpha: f32,
    pub harmonic_radii: [f32; 2],
    pub harmonic_alphas: [f32; 2],
    pub spoke_lengths: [f32; SPOKE_COUNT],
    pub outer_orbit_phase: f32,
    pub inner_orbit_phase: f32,
    pub pulse_ring: Option<(f32, f32)>,
    pub breath: f32,
    pub audio_fast: f32,
    pub audio_slow: f32,
}

/// Maps symmetric spoke index `i` (`0..SPOKE_COUNT`) to a normalized `0.0..=1.0` bar extension
/// driven by the live 4-band speech spectrum and fast voice amplitude.
pub(super) fn speaking_spokes(audio: Levels, time_s: f32) -> [f32; SPOKE_COUNT] {
    let mut spokes = [0.0f32; SPOKE_COUNT];
    let fast = audio.fast.clamp(0.0, 1.0);
    let band_peak = audio.bands.iter().copied().fold(0.0f32, f32::max).clamp(0.0, 1.0);
    let energy = fast.max(band_peak);
    if energy <= 0.001 {
        return spokes;
    }
    let half = (SPOKE_COUNT / 2) as f32;
    for (i, slot) in spokes.iter_mut().enumerate() {
        // Bilateral mirror symmetry around the vertical axis so opposing halves dance together.
        let mirror = if i <= SPOKE_COUNT / 2 { i } else { SPOKE_COUNT - i };
        let pos = mirror as f32 / half; // 0.0 (top) .. 1.0 (bottom)
        // Fold 0..1..0 across the 4 frequency bands (low at poles, mids on sides, presence on diagonals).
        let band_pos = (1.0 - (2.0 * pos - 1.0).abs()) * (BAND_COUNT - 1) as f32;
        let lo = (band_pos.floor() as usize).min(BAND_COUNT - 1);
        let hi = (lo + 1).min(BAND_COUNT - 1);
        let frac = band_pos - lo as f32;
        let band_val = audio.bands[lo] * (1.0 - frac) + audio.bands[hi] * frac;
        let base = (0.64 * band_val + 0.36 * fast).clamp(0.0, 1.0);
        // Subtle harmonic ripple scaled strictly by live voice amplitude (settles to 0 on silence).
        let ripple = 0.84 + 0.16 * (time_s * 7.2 + mirror as f32 * 0.95).sin();
        *slot = (base * ripple).clamp(0.0, 1.0);
    }
    spokes
}

/// Computes the expanding proactive pulse ring `(radius_px, alpha)` for `time_s`.
pub(super) fn pulse_ring_at(time_s: f32) -> (f32, f32) {
    let t = (time_s / PULSE_PERIOD_S).rem_euclid(1.0);
    // Cubic ease-out expansion staying cleanly inside the 78x78 canvas bounds (radius + stroke/2 <= 38.6).
    let ease = 1.0 - (1.0 - t).powi(3);
    let radius = (ORB_RADIUS + 1.4) + ease * 4.1;
    let alpha = (1.0 - t).powf(1.35) * 0.88;
    (radius, alpha)
}

/// Mic levels below this are room noise.
const MIC_NOISE_FLOOR: f32 = 0.10;
/// How far above the floor already counts as full: speech into a mic is quieter than TTS output.
const MIC_RANGE: f32 = 0.60;

/// Cuts the room noise off raw microphone levels and stretches speech over `0.0..=1.0`.
fn mic_gate(raw: Levels) -> Levels {
    let g = |v: f32| if v.is_finite() { ((v - MIC_NOISE_FLOOR) / MIC_RANGE).clamp(0.0, 1.0) } else { 0.0 };
    Levels { fast: g(raw.fast), slow: g(raw.slow), bands: raw.bands.map(g) }
}

/// The levels the orb moves to: Jarvis's voice while he speaks (so its echo in the mic never takes
/// over), the microphone while he listens, nothing otherwise or while muted.
fn live_levels(model: &BubbleModel, output: Levels, input: Levels) -> Levels {
    match model.look {
        Look::Speaking => output,
        Look::Listening if !model.muted => input,
        _ => Levels::ZERO,
    }
}

/// Computes all orb visual parameters for a single render frame.
pub(super) fn orb_frame(model: &BubbleModel, time_s: f32, audio: Levels) -> OrbFrame {
    let t = if time_s.is_finite() && time_s > 0.0 { time_s } else { 0.0 };
    let audio = match model.look {
        Look::Listening if model.muted => Levels::ZERO,
        Look::Listening => mic_gate(audio),
        _ => audio,
    };
    let fast = audio.fast.clamp(0.0, 1.0);
    let slow = audio.slow.clamp(0.0, 1.0);
    let breath = 0.5 + 0.5 * (t * 2.6).sin();

    let (core_radius, core_intensity, halo_radius, halo_alpha, harmonic_radii, harmonic_alphas, spoke_lengths, outer_orbit_phase, inner_orbit_phase) =
        match model.look {
            Look::Ready => (
                5.0,
                0.32,
                ORB_RADIUS + 1.5,
                0.08,
                [0.0, 0.0],
                [0.0, 0.0],
                [0.0; SPOKE_COUNT],
                0.0,
                0.0,
            ),
            Look::Muted => (
                4.2,
                0.12,
                ORB_RADIUS + 1.0,
                0.0,
                [0.0, 0.0],
                [0.0, 0.0],
                [0.0; SPOKE_COUNT],
                0.0,
                0.0,
            ),
            // Breathes at rest; the user's voice swells it from there.
            Look::Listening => (
                5.4 + breath * 1.4 + slow * 2.6 + fast * 3.0,
                (0.56 + breath * 0.24 + fast * 0.30).min(1.0),
                ORB_RADIUS + 2.2 + breath * 1.2 + slow * 1.2 + fast * 0.8,
                0.18 + breath * 0.16 + slow * 0.16 + fast * 0.20,
                [16.0 + breath * 2.2 + fast * 4.0, 22.0 + breath * 1.6 + slow * 1.6],
                [0.34 + breath * 0.22 + fast * 0.36, 0.20 + breath * 0.16 + slow * 0.34],
                speaking_spokes(audio, t),
                (t * 0.18).rem_euclid(1.0),
                (1.0 - (t * 0.26).rem_euclid(1.0)).rem_euclid(1.0),
            ),
            Look::Thinking => (
                5.2 + breath * 1.3,
                0.50 + breath * 0.25,
                ORB_RADIUS + 2.0 + breath * 1.0,
                0.16 + breath * 0.12,
                [14.2 + breath * 1.0, 0.0],
                [0.24 + breath * 0.14, 0.0],
                [0.0; SPOKE_COUNT],
                (t * 0.52).rem_euclid(1.0),
                (1.0 - (t * 0.78).rem_euclid(1.0)).rem_euclid(1.0),
            ),
            Look::Speaking => {
                let spokes = speaking_spokes(audio, t);
                let core_r = 5.4 + slow * 3.6 + fast * 3.2;
                let intensity = (0.38 + slow * 0.28 + fast * 0.42).clamp(0.0, 1.0);
                let halo_r = ORB_RADIUS + 1.2 + slow * 2.4 + fast * 1.0;
                let halo_a = (0.14 + slow * 0.24 + fast * 0.22).clamp(0.0, 0.65);
                let ring_outer = 15.0 + slow * 5.8 + fast * 4.5;
                let ring_inner = 11.4 + fast * 6.8;
                let alpha_outer = (0.16 + slow * 0.34 + fast * 0.28).clamp(0.0, 0.85);
                let alpha_inner = (0.12 + fast * 0.58).clamp(0.0, 0.85);
                (
                    core_r,
                    intensity,
                    halo_r,
                    halo_a,
                    [ring_outer, ring_inner],
                    [alpha_outer, alpha_inner],
                    spokes,
                    (t * 0.14).rem_euclid(1.0),
                    (1.0 - (t * 0.22).rem_euclid(1.0)).rem_euclid(1.0),
                )
            }
            Look::NeedsYou => (
                5.8 + breath * 1.4,
                0.58 + breath * 0.28,
                ORB_RADIUS + 2.0 + breath * 1.6,
                0.18 + breath * 0.20,
                [17.5 + breath * 3.0, 0.0],
                [0.34 + breath * 0.24, 0.0],
                [0.0; SPOKE_COUNT],
                (t * 0.28).rem_euclid(1.0),
                0.0,
            ),
        };

    OrbFrame {
        look: model.look,
        mic_open: model.mic_open,
        core_radius,
        core_intensity,
        halo_radius,
        halo_alpha,
        harmonic_radii,
        harmonic_alphas,
        spoke_lengths,
        outer_orbit_phase,
        inner_orbit_phase,
        pulse_ring: model.pulse.then(|| pulse_ring_at(t)),
        breath,
        audio_fast: fast,
        audio_slow: slow,
    }
}

// ───────────────────────── GPUI canvas painters ─────────────────────────

fn paint_disc(window: &mut Window, center: Point<Pixels>, radius: f32, color: Hsla) {
    if radius <= 0.1 || color.a <= 0.002 {
        return;
    }
    let r = px(radius);
    let d = px(radius * 2.0);
    window.paint_quad(fill(Bounds::new(point(center.x - r, center.y - r), size(d, d)), color).corner_radii(r));
}

fn paint_ring(window: &mut Window, center: Point<Pixels>, radius: f32, stroke: f32, color: Hsla) {
    if radius <= 0.5 || stroke <= 0.1 || color.a <= 0.002 {
        return;
    }
    let outer = radius + stroke * 0.5;
    let r = px(outer);
    let d = px(outer * 2.0);
    window.paint_quad(quad(
        Bounds::new(point(center.x - r, center.y - r), size(d, d)),
        r,
        transparent_black(),
        px(stroke),
        color,
        BorderStyle::default(),
    ));
}

fn paint_arc(window: &mut Window, center: Point<Pixels>, radius: f32, stroke: f32, from_turn: f32, to_turn: f32, color: Hsla) {
    if radius <= 0.5 || stroke <= 0.1 || color.a <= 0.002 {
        return;
    }
    let span = (to_turn - from_turn).abs();
    if span <= 1e-4 {
        return;
    }
    let steps = ((span * 72.0).ceil() as usize).max(3);
    let mut path = PathBuilder::stroke(px(stroke));
    for i in 0..=steps {
        let frac = from_turn + (to_turn - from_turn) * (i as f32 / steps as f32);
        let angle = frac * TAU - FRAC_PI_2;
        let p = point(center.x + px(radius * angle.cos()), center.y + px(radius * angle.sin()));
        if i == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_radial(window: &mut Window, center: Point<Pixels>, r_inner: f32, r_outer: f32, angle: f32, stroke: f32, color: Hsla) {
    if color.a <= 0.002 || stroke <= 0.1 {
        return;
    }
    let (sin, cos) = angle.sin_cos();
    let p0 = point(center.x + px(r_inner * cos), center.y + px(r_inner * sin));
    let p1 = point(center.x + px(r_outer * cos), center.y + px(r_outer * sin));
    let mut path = PathBuilder::stroke(px(stroke));
    path.move_to(p0);
    path.line_to(p1);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_orbit_comet(window: &mut Window, center: Point<Pixels>, radius: f32, stroke: f32, start: f32, len: f32, color: Hsla) {
    paint_arc(window, center, radius, stroke, start, start + len * 0.45, Hsla { a: color.a * 0.28, ..color });
    paint_arc(window, center, radius, stroke, start + len * 0.35, start + len * 0.78, Hsla { a: color.a * 0.65, ..color });
    paint_arc(window, center, radius, stroke, start + len * 0.68, start + len, color);
}

fn paint_orb(window: &mut Window, center: Point<Pixels>, f: &OrbFrame) {
    let accent = |a: f32| match f.look {
        Look::Listening => listen_cyan(a),
        Look::NeedsYou => amber_hud(a),
        Look::Muted => muted_slate(a),
        Look::Ready | Look::Thinking | Look::Speaking => cyan_glow(a),
    };
    let hot = |a: f32| match f.look {
        Look::NeedsYou => amber_hot(a),
        _ => cyan_hot(a),
    };

    // 1. Expanding proactive cyan pulse ring (stays cleanly inside the 78x78 canvas).
    if let Some((r, a)) = f.pulse_ring {
        paint_ring(window, center, r, 3.2, cyan_glow(a * 0.25));
        paint_ring(window, center, r, 1.4, cyan_bright(a * 0.92));
    }

    // 2. Soft outer ambient HUD glow around the orb perimeter.
    if f.halo_alpha > 0.005 {
        paint_ring(window, center, f.halo_radius, 3.0, accent(f.halo_alpha * 0.45));
        paint_ring(window, center, ORB_RADIUS + 1.4, 2.0, accent(f.halo_alpha * 0.75));
    }

    // 3. Deep translucent dark-navy glass core (`#0a121c`) with subtle spherical shading.
    paint_disc(window, center, ORB_RADIUS, GLASS_CORE);
    paint_disc(window, center, ORB_RADIUS - 3.5, GLASS_INNER);
    paint_disc(window, center, 21.0, accent(0.06 + f.core_intensity * 0.14));

    // 4. Crisp outer HUD bezel ring + fine inner specular hairline.
    let bezel_alpha = match f.look {
        Look::Ready => 0.56,
        Look::Muted => 0.38,
        Look::Speaking => 0.65 + f.audio_fast * 0.35,
        Look::Listening => 0.72 + f.breath * 0.24 + f.audio_fast * 0.04,
        Look::Thinking => 0.68 + f.breath * 0.20,
        Look::NeedsYou => 0.72 + f.breath * 0.24,
    };
    paint_ring(window, center, ORB_RADIUS - 0.5, 1.35, accent(bezel_alpha));
    paint_ring(window, center, ORB_RADIUS - 2.2, 0.7, hot(0.11 + f.core_intensity * 0.10));

    // 5. Outer calibration ticks tucked neatly inside the HUD glass bezel.
    let tick_count = 12usize;
    let tick_offset = match f.look {
        Look::Speaking => f.outer_orbit_phase * TAU,
        _ => 0.0,
    };
    for i in 0..tick_count {
        let cardinal = i % 3 == 0;
        let angle = (i as f32 / tick_count as f32) * TAU - FRAC_PI_2 + tick_offset;
        let inner = if cardinal { 26.2 } else { 27.3 };
        let outer = 29.0;
        let alpha = match f.look {
            Look::Ready => if cardinal { 0.44 } else { 0.22 },
            Look::Muted => if cardinal { 0.26 } else { 0.14 },
            Look::Speaking => (if cardinal { 0.45 } else { 0.26 }) + f.audio_fast * 0.45,
            Look::Thinking | Look::Listening | Look::NeedsYou => (if cardinal { 0.50 } else { 0.28 }) + f.breath * 0.20,
        };
        paint_radial(window, center, inner, outer, angle, if cardinal { 1.2 } else { 0.85 }, accent(alpha));
    }

    // 6. State-specific holographic interior.
    match f.look {
        Look::Ready => {
            paint_ring(window, center, 21.8, 0.8, cyan_glow(0.20));
            for i in 0..3 {
                let start = i as f32 / 3.0 + 0.06;
                paint_arc(window, center, 24.0, 1.2, start, start + 0.15, cyan_bright(0.36));
            }
            paint_ring(window, center, 13.0, 0.95, cyan_glow(0.34));
            paint_core_glow(window, center, f.core_radius, f.core_intensity, accent, hot);
        }
        Look::Muted => {
            paint_ring(window, center, 21.5, 0.85, muted_slate(0.22));
            paint_ring(window, center, 13.5, 0.8, muted_slate(0.18));
        }
        Look::Listening => {
            paint_ring(window, center, f.harmonic_radii[1], 0.9, listen_cyan(f.harmonic_alphas[1]));
            paint_ring(window, center, f.harmonic_radii[0], 1.15, listen_cyan(f.harmonic_alphas[0]));
            for i in 0..3 {
                let start = f.outer_orbit_phase + i as f32 / 3.0;
                paint_orbit_comet(window, center, 24.0, 1.35, start, 0.16, listen_cyan(0.68));
            }
            // The user's spectrum reaches inward from the rim (Jarvis's own reaches outward).
            for (i, &ext) in f.spoke_lengths.iter().enumerate() {
                if ext > 0.02 {
                    let angle = (i as f32 / SPOKE_COUNT as f32) * TAU - FRAC_PI_2;
                    let r_in = 22.5 - ext * 10.0;
                    paint_radial(window, center, r_in, 22.8, angle, 2.5, listen_cyan(0.14 + ext * 0.30));
                    paint_radial(window, center, r_in, 22.8, angle, 1.25, listen_cyan(0.45 + ext * 0.55));
                }
            }
            paint_core_glow(window, center, f.core_radius, f.core_intensity, listen_cyan, cyan_hot);
        }
        Look::Thinking => {
            paint_ring(window, center, 23.8, 0.7, cyan_glow(0.16));
            paint_ring(window, center, 17.2, 0.7, cyan_glow(0.16));
            // 3 outer clockwise telemetry arcs
            for i in 0..3 {
                let start = f.outer_orbit_phase + i as f32 / 3.0;
                paint_orbit_comet(window, center, 23.8, 1.85, start, 0.21, cyan_bright(0.92));
            }
            // 2 inner counter-rotating precision telemetry arcs
            for i in 0..2 {
                let start = f.inner_orbit_phase + i as f32 / 2.0;
                paint_orbit_comet(window, center, 17.2, 1.45, start, 0.25, cyan_hot(0.82));
            }
            // Inner scanning reticle brackets
            for i in 0..4 {
                let start = f.outer_orbit_phase * 0.5 + i as f32 / 4.0 + 0.04;
                paint_arc(window, center, 11.4, 1.0, start, start + 0.10, cyan_glow(0.46));
            }
            paint_core_glow(window, center, f.core_radius, f.core_intensity, cyan_glow, cyan_hot);
        }
        Look::Speaking => {
            // Subtle outer telemetry guide ring + gently drifting segmented arcs.
            paint_ring(window, center, 24.8, 0.75, cyan_glow(0.20 + f.audio_slow * 0.26));
            for i in 0..4 {
                let start = f.outer_orbit_phase + i as f32 / 4.0;
                paint_arc(window, center, 24.8, 1.25, start, start + 0.11, cyan_bright(0.32 + f.audio_fast * 0.45));
            }

            // Concentric harmonic energy rings tracking live speech cadence.
            paint_ring(window, center, f.harmonic_radii[0], 1.35, cyan_glow(f.harmonic_alphas[0]));
            paint_ring(window, center, f.harmonic_radii[1], 1.05, cyan_bright(f.harmonic_alphas[1]));

            // 24 symmetric audio-reactive radial equalizer spokes around the reactor core.
            let rot = f.inner_orbit_phase * TAU * 0.25;
            for (i, &ext) in f.spoke_lengths.iter().enumerate() {
                let angle = (i as f32 / SPOKE_COUNT as f32) * TAU - FRAC_PI_2 + rot;
                let r_in = (11.2 - ext * 2.0).max(8.6);
                let r_out = 12.6 + ext * 13.6;
                if ext > 0.02 {
                    // Luminous cyan bloom behind active spoke
                    paint_radial(window, center, r_in, r_out + 0.6, angle, 2.5, cyan_glow(0.16 + ext * 0.34));
                    // Crisp bright cyan core spoke
                    let spoke_color = if ext > 0.58 { cyan_hot(0.75 + ext * 0.25) } else { cyan_bright(0.46 + ext * 0.50) };
                    paint_radial(window, center, r_in, r_out, angle, 1.25, spoke_color);
                } else {
                    // Calm resting calibration tick during pauses between words
                    paint_radial(window, center, 11.4, 12.8, angle, 0.9, cyan_glow(0.30));
                }
            }

            // Pulsing luminous cyan reactor core.
            paint_core_glow(window, center, f.core_radius, f.core_intensity, cyan_glow, cyan_hot);
        }
        Look::NeedsYou => {
            paint_ring(window, center, f.harmonic_radii[0], 1.2, amber_hud(f.harmonic_alphas[0]));
            for i in 0..2 {
                let start = f.outer_orbit_phase + i as f32 / 2.0;
                paint_orbit_comet(window, center, 23.6, 1.65, start, 0.26, amber_hud(0.88));
            }
            paint_disc(window, center, f.core_radius * 1.9, amber_hud(0.16 + f.breath * 0.14));
            paint_disc(window, center, f.core_radius * 1.15, amber_hud(0.28 + f.breath * 0.16));
        }
    }

    // 7. Tight-fitting listening / mic-open ring hugging the orb perimeter.
    // Painted in this canvas layer BEFORE all badges so badges always sit cleanly ON TOP.
    if f.mic_open || f.look == Look::Listening {
        let listening = f.look == Look::Listening;
        let glow_alpha = if listening { 0.24 + f.breath * 0.22 + f.audio_fast * 0.45 } else { 0.18 };
        let ring_alpha = if listening { 0.84 + f.breath * 0.16 } else { 0.90 };
        paint_ring(window, center, MIC_RING_RADIUS, 4.4, listen_cyan(glow_alpha));
        paint_ring(window, center, MIC_RING_RADIUS, 2.3, listen_cyan(ring_alpha));
    }
}

fn paint_core_glow(
    window: &mut Window,
    center: Point<Pixels>,
    radius: f32,
    intensity: f32,
    glow: impl Fn(f32) -> Hsla,
    hot: impl Fn(f32) -> Hsla,
) {
    paint_disc(window, center, radius * 2.05, glow(0.14 + intensity * 0.22));
    paint_disc(window, center, radius * 1.32, glow(0.34 + intensity * 0.42));
    paint_disc(window, center, radius * 0.84, glow(0.68 + intensity * 0.30));
    paint_disc(window, center, (radius * 0.44).max(2.0), hot(0.82 + intensity * 0.18));
}

// ───────────────────────── BubbleView ─────────────────────────

pub(super) struct BubbleView {
    link: Link,
    model: BubbleModel,
    pressed: bool,
    anim_origin: Instant,
}

impl BubbleView {
    pub fn new(link: Link, model: BubbleModel) -> Self {
        Self { link, model, pressed: false, anim_origin: Instant::now() }
    }

    pub fn set(&mut self, model: BubbleModel, cx: &mut Context<Self>) {
        if self.model != model {
            // Reset animation phase cleanly when entering a newly animated state from rest.
            if !needs_animation(&self.model) && needs_animation(&model) {
                self.anim_origin = Instant::now();
            }
            self.model = model;
            cx.notify();
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.pressed) {
            self.link.send(Act::Release, cx);
        }
    }
}

impl Render for BubbleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.model.theme);
        let look = self.model.look;
        let animate = needs_animation(&self.model);
        if animate {
            window.request_animation_frame();
        }
        let elapsed = if animate { self.anim_origin.elapsed().as_secs_f32() } else { 0.0 };
        let audio = live_levels(&self.model, crate::playback::levels(), crate::playback::input_levels());
        let frame = orb_frame(&self.model, elapsed, audio);

        let orb_canvas = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                paint_orb(window, bounds.center(), &frame);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        // Minimal center glyph only for Muted and NeedsYou so those states remain unmistakable
        // while Idle / Listening / Thinking / Speaking showcase the pure holographic Jarvis orb.
        let center_glyph = match look {
            Look::Muted => Some(Icon::new(IconName::MicOff).size(px(17.0)).text_color(muted_slate(0.88)).into_any_element()),
            Look::NeedsYou => Some(Icon::new(IconName::MessageCircleQuestionMark).size(px(18.0)).text_color(amber_hot(0.96)).into_any_element()),
            _ => None,
        };

        // Clickable hit target sitting above the canvas and strictly below all rim badges.
        let hit_orb = div()
            .id("bubble")
            .size(px(ORB_RADIUS * 2.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|d| d.bg(cyan_glow(0.07)))
            .children(center_glyph)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.pressed = true;
                this.link.send(Act::Press, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.link.send(Act::Menu, cx)));

        let muted = self.model.muted;
        let mute = div()
            .id("bubble-mute")
            .absolute()
            .left(px(2.0))
            .bottom(px(2.0))
            .size(px(24.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if muted { c.danger } else { BADGE_BG })
            .border_1()
            .border_color(if muted { Hsla { a: 0.75, ..c.danger } } else { cyan_glow(0.42) })
            .cursor_pointer()
            .occlude()
            .child(Icon::new(if muted { IconName::MicOff } else { IconName::Mic }).size(px(13.0)).text_color(if muted { c.on_accent } else { cyan_bright(0.90) }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.link.send(Act::Pick(Pick::ToggleMute), cx);
            }));

        let not_you = self.model.correctable.then(|| {
            div()
                .id("bubble-not-you")
                .absolute()
                .right(px(2.0))
                .top(px(2.0))
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(BADGE_BG)
                .border_1()
                .border_color(cyan_glow(0.45))
                .cursor_pointer()
                .occlude()
                .child(Icon::new(IconName::X).size(px(13.0)).text_color(cyan_bright(0.90)))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::NotYou), cx);
                }))
        });

        let local = self.model.local.then(|| {
            div()
                .absolute()
                .bottom(px(0.0))
                .right(px(0.0))
                .px(px(5.0))
                .rounded_full()
                .bg(c.success)
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.on_accent)
                .child("lokal")
        });

        let drawing = self.model.drawing.then(|| {
            div()
                .id("bubble-drawing")
                .absolute()
                .left(px(2.0))
                .top(px(2.0))
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.warning)
                .cursor_pointer()
                .occlude()
                .child(Icon::new(IconName::Pencil).size(px(13.0)).text_color(c.on_accent))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::StopDrawing), cx);
                }))
        });

        let controlling = self.model.controlling.then(|| {
            div()
                .id("bubble-controlling")
                .absolute()
                .right(px(2.0))
                .top(px(2.0))
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.danger)
                .cursor_pointer()
                .occlude()
                .child(Icon::new(IconName::Square).size(px(11.0)).text_color(c.on_accent))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::StopControl), cx);
                }))
        });

        let eye = self.model.eye.map(|w| {
            div()
                .id("bubble-eye")
                .absolute()
                .left(px(24.0))
                .top(px(0.0))
                .h(px(20.0))
                .px(px(5.0))
                .gap(px(2.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(BADGE_BG)
                .border_1()
                .border_color(if w.paused { muted_slate(0.55) } else { cyan_bright(0.75) })
                .cursor_pointer()
                .occlude()
                .child(Icon::new(if w.paused { IconName::EyeOff } else { IconName::Eye }).size(px(12.0)).text_color(if w.paused { muted_slate(0.85) } else { cyan_bright(0.95) }))
                .child(div().text_size(px(10.0)).text_color(if w.paused { muted_slate(0.85) } else { cyan_hot(0.92) }).child(w.level.number().to_string()))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::ShowWatching), cx);
                }))
        });

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family(crate::fonts::sans(cx))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.release(cx);
                } else if this.pressed {
                    this.link.send(Act::Drag, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .child(
                div()
                    .relative()
                    .size(px(78.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(orb_canvas)
                    .child(hit_orb)
                    .child(mute)
                    .children(not_you)
                    .children(drawing)
                    .children(controlling)
                    .children(eye)
                    .children(local),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BAND_COUNT, BubbleModel, Levels, Look, MIC_RING_RADIUS, ORB_RADIUS, SPOKE_COUNT,
        MIC_NOISE_FLOOR, live_levels, needs_animation, orb_frame, pulse_ring_at,
    };

    #[test]
    fn idle_and_muted_do_not_request_animation_frames() {
        let idle = BubbleModel { look: Look::Ready, ..Default::default() };
        assert!(!needs_animation(&idle), "idle orb must stay at zero CPU");

        let muted = BubbleModel { look: Look::Muted, muted: true, ..Default::default() };
        assert!(!needs_animation(&muted), "muted orb must stay at zero CPU");

        let idle_with_pulse = BubbleModel { look: Look::Ready, pulse: true, ..Default::default() };
        assert!(needs_animation(&idle_with_pulse), "proactive pulse animates");

        for look in [Look::Speaking, Look::Thinking, Look::Listening, Look::NeedsYou] {
            let m = BubbleModel { look, ..Default::default() };
            assert!(needs_animation(&m), "{look:?} should animate at 60fps");
        }
    }

    #[test]
    fn speaking_orb_scales_with_live_audio_and_settles_on_pauses() {
        let model = BubbleModel { look: Look::Speaking, ..Default::default() };
        let quiet = orb_frame(&model, 0.5, Levels::ZERO);
        let mid = orb_frame(&model, 0.5, Levels { fast: 0.45, slow: 0.35, bands: [0.4, 0.5, 0.3, 0.2] });
        let loud = orb_frame(&model, 0.5, Levels { fast: 0.92, slow: 0.78, bands: [0.85, 0.95, 0.75, 0.65] });

        // Core radius, glow intensity, and harmonic rings grow monotonically with voice amplitude.
        assert!(quiet.core_radius < mid.core_radius && mid.core_radius < loud.core_radius);
        assert!(quiet.core_intensity < mid.core_intensity && mid.core_intensity < loud.core_intensity);
        assert!(quiet.harmonic_radii[0] < loud.harmonic_radii[0]);
        assert!(quiet.harmonic_alphas[1] < loud.harmonic_alphas[1]);

        // During pauses between words, all radial spokes settle cleanly to 0.0.
        assert!(quiet.spoke_lengths.iter().all(|&v| v == 0.0));
        // During speech, spokes extend cleanly in 0.0..=1.0 and preserve bilateral symmetry.
        assert!(loud.spoke_lengths.iter().all(|&v| (0.0..=1.0).contains(&v) && v > 0.4));
        for i in 1..(SPOKE_COUNT / 2) {
            let mirror = SPOKE_COUNT - i;
            assert!((loud.spoke_lengths[i] - loud.spoke_lengths[mirror]).abs() < 1e-6, "spoke {i} and {mirror} must match");
        }
    }

    #[test]
    fn thinking_orbits_counter_rotate_and_pulse_stays_within_bounds() {
        let model = BubbleModel { look: Look::Thinking, ..Default::default() };
        let a = orb_frame(&model, 0.10, Levels::ZERO);
        let b = orb_frame(&model, 0.40, Levels::ZERO);
        assert!(b.outer_orbit_phase > a.outer_orbit_phase, "outer telemetry arcs advance clockwise");
        assert!(b.inner_orbit_phase < a.inner_orbit_phase, "inner telemetry arcs counter-rotate");

        // Proactive pulse expands outward while fading opacity and never clips the 78x78 canvas.
        let (r0, a0) = pulse_ring_at(0.05);
        let (r1, a1) = pulse_ring_at(0.60);
        let (r2, a2) = pulse_ring_at(1.15);
        assert!(r0 < r1 && r1 < r2);
        assert!(a0 > a1 && a1 > a2);
        assert!(r2 < 39.0, "pulse ring radius {r2} must fit inside 78px canvas");
    }

    #[test]
    fn mic_ring_and_halo_fit_cleanly_inside_bubble_bounds() {
        let loud = Levels { fast: 1.0, slow: 1.0, bands: [1.0; BAND_COUNT] };
        for look in [Look::Ready, Look::Listening, Look::Thinking, Look::Speaking, Look::NeedsYou, Look::Muted] {
            let model = BubbleModel { look, mic_open: true, pulse: true, ..Default::default() };
            let f = orb_frame(&model, 0.75, loud);
            assert!(f.halo_radius + 1.5 <= 39.0, "halo outer edge {} overflows 78px canvas for {look:?}", f.halo_radius + 1.5);
            if let Some((r, _)) = f.pulse_ring {
                assert!(r + 1.6 <= 39.0, "pulse outer edge {} overflows 78px canvas", r + 1.6);
            }
            const {
                assert!(MIC_RING_RADIUS + 2.2 <= 39.0, "mic ring must stay inside 78px canvas");
                assert!(MIC_RING_RADIUS > ORB_RADIUS, "mic ring must hug outside the orb bezel");
            }
        }
    }

    #[test]
    fn listening_orb_grows_with_the_mic_and_settles_on_silence() {
        let model = BubbleModel { look: Look::Listening, mic_open: true, ..Default::default() };
        let level = |v: f32| Levels { fast: v, slow: v, bands: [v; BAND_COUNT] };
        let idle = orb_frame(&model, 1.0, Levels::ZERO);
        assert_eq!(orb_frame(&model, 1.0, level(MIC_NOISE_FLOOR)), idle, "room noise leaves it breathing");
        let mut last = idle;
        for v in [0.2, 0.35, 0.5, 0.65] {
            let f = orb_frame(&model, 1.0, level(v));
            assert!(f.core_radius > last.core_radius && f.halo_radius > last.halo_radius);
            assert!(f.harmonic_radii[0] > last.harmonic_radii[0] && f.spoke_lengths[0] > last.spoke_lengths[0]);
            last = f;
        }
        let loud = orb_frame(&model, 1.0, level(1.0));
        assert!(loud.halo_radius + 1.5 <= 39.0, "stays inside the canvas");
        assert!(needs_animation(&model));
    }

    #[test]
    fn muted_shows_no_mic_and_speaking_ignores_it() {
        let mic = Levels { fast: 0.9, slow: 0.8, bands: [0.7; BAND_COUNT] };
        let muted = BubbleModel { look: Look::Listening, muted: true, ..Default::default() };
        assert_eq!(live_levels(&muted, Levels::ZERO, mic), Levels::ZERO);
        assert_eq!(orb_frame(&muted, 1.0, mic), orb_frame(&muted, 1.0, Levels::ZERO));
        let speaking = BubbleModel { look: Look::Speaking, ..Default::default() };
        assert_eq!(live_levels(&speaking, Levels::ZERO, mic), Levels::ZERO);
        let ready = BubbleModel { look: Look::Ready, mic_open: true, ..Default::default() };
        assert_eq!(live_levels(&ready, mic, mic), Levels::ZERO);
        assert!(!needs_animation(&ready), "an open wake mic costs no frames");
    }
}
