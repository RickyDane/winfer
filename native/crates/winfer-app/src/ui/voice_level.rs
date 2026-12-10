//! The voice strip's wave from the real voice level: the microphone's while listening, the
//! spoken voice's while speaking. The audio threads only note each block's RMS (one atomic,
//! `playback::take_input_rms` / `take_output_rms`); scaling, smoothing and the bars happen
//! here, on the UI thread, once per frame while a moving wave is on screen.

use std::cell::RefCell;
use std::time::{Duration, Instant};

/// Whose level the wave follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The microphone: listening, follow-up.
    Mic,
    /// The spoken voice.
    Voice,
}

/// Below this (dBFS) the wave lies flat: room noise and the microphone's own hiss.
pub const FLOOR_DB: f32 = -55.0;
/// At this (dBFS) the wave is at full height: close speech, a loud voice.
pub const CEIL_DB: f32 = -12.0;
/// Rising follows a syllable at once; falling takes a little longer, so the wave doesn't flicker.
pub const ATTACK_S: f32 = 0.030;
pub const RELEASE_S: f32 = 0.200;
/// No block for this long: the capture or the voice stopped.
const STALE: Duration = Duration::from_millis(120);
/// Not looked at for this long: what was held meanwhile is old news.
const ASLEEP: Duration = Duration::from_millis(250);

pub const BARS: usize = 7;
/// The wave's outline: the middle bars reach highest.
const SHAPE: [f32; BARS] = [0.42, 0.68, 0.88, 1.0, 0.88, 0.68, 0.42];

/// A block's RMS as a perceptual `0..=1`: linear in dB between [`FLOOR_DB`] and [`CEIL_DB`].
pub fn unit(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db - FLOOR_DB) / (CEIL_DB - FLOOR_DB)).clamp(0.0, 1.0)
}

/// Fast attack, slower release.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Envelope {
    pub level: f32,
}

impl Envelope {
    /// Moves towards `target` over `dt` seconds.
    pub fn step(&mut self, target: f32, dt: f32) -> f32 {
        let target = if target.is_finite() { target.clamp(0.0, 1.0) } else { 0.0 };
        if dt.is_finite() && dt > 0.0 {
            let tau = if target > self.level { ATTACK_S } else { RELEASE_S };
            self.level += (target - self.level) * (1.0 - (-dt / tau).exp());
            if target == 0.0 && self.level < 0.002 {
                self.level = 0.0;
            }
        }
        self.level
    }
}

/// Each bar's height (`0..=1`) for a `level`; `phase` moves the bars against each other and only
/// advances with sound (see [`Track`]), so the wave stands still in silence. Silence is flat (all
/// zero), and a louder level never makes a bar lower.
pub fn bars(level: f32, phase: f32) -> [f32; BARS] {
    let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
    std::array::from_fn(|i| {
        let i = i as f32;
        let wobble = 0.8 + 0.2 * (phase * (1.0 + 0.37 * i) + 1.9 * i).sin();
        level * SHAPE[i as usize] * wobble
    })
}

/// One source's smoothed level.
#[derive(Clone, Copy, Debug, Default)]
pub struct Track {
    envelope: Envelope,
    target: f32,
    last_block: Option<Instant>,
    last_look: Option<Instant>,
    phase: f32,
}

impl Track {
    /// One frame: `rms` is the loudest block since the last frame, None if none came. Returns the
    /// level and the bars' phase.
    pub fn look(&mut self, rms: Option<f32>, now: Instant) -> (f32, f32) {
        let gap = self.last_look.map(|t| now.saturating_duration_since(t));
        // Back after a while: start from what's heard now, not from what was held meanwhile.
        let rms = if gap.is_none_or(|g| g > ASLEEP) {
            self.envelope = Envelope::default();
            None
        } else {
            rms
        };
        match rms {
            Some(rms) => {
                self.target = unit(rms);
                self.last_block = Some(now);
            }
            None if self.last_block.is_none_or(|t| now.saturating_duration_since(t) > STALE) => self.target = 0.0,
            None => {}
        }
        let dt = gap.filter(|g| *g <= ASLEEP).map_or(0.0, |g| g.as_secs_f32());
        self.last_look = Some(now);
        let level = self.envelope.step(self.target, dt);
        self.phase = (self.phase + dt * (2.0 + 10.0 * level)) % (std::f32::consts::TAU * 64.0);
        (level, self.phase)
    }
}

thread_local! {
    static TRACKS: RefCell<[Track; 2]> = RefCell::new([Track::default(); 2]);
}

/// The bars for `source` now. Call once per frame, on the UI thread.
pub fn now(source: Source) -> [f32; BARS] {
    let now = Instant::now();
    let rms = demo(now).unwrap_or_else(|| match source {
        Source::Mic => crate::playback::take_input_rms(),
        Source::Voice => crate::playback::take_output_rms(),
    });
    let (level, phase) = TRACKS.with(|t| t.borrow_mut()[source as usize].look(rms, now));
    bars(level, phase)
}

/// Development aid: `WINFER_NATIVE_VOICE_LEVEL=sine` (a level that swells and falls) or a fixed
/// level in dBFS (e.g. `-20`) stands in for the microphone and the voice.
#[cfg(debug_assertions)]
fn demo(now: Instant) -> Option<Option<f32>> {
    use std::sync::OnceLock;
    static SETTING: OnceLock<Option<String>> = OnceLock::new();
    static START: OnceLock<Instant> = OnceLock::new();
    let setting = SETTING.get_or_init(|| std::env::var("WINFER_NATIVE_VOICE_LEVEL").ok()).as_deref()?;
    let db = match setting {
        "sine" => {
            let t = now.saturating_duration_since(*START.get_or_init(|| now)).as_secs_f32();
            // Syllables (~4 Hz) under a slow swell, dipping below the floor between phrases.
            let swell = 0.5 + 0.5 * (t * 0.9).sin();
            let syllable = (t * std::f32::consts::TAU * 3.7).sin().abs();
            -62.0 + 50.0 * swell * (0.45 + 0.55 * syllable)
        }
        fixed => fixed.parse().ok()?,
    };
    Some(Some(10f32.powf(db / 20.0)))
}

#[cfg(not(debug_assertions))]
fn demo(_: Instant) -> Option<Option<f32>> {
    None
}

#[cfg(test)]
mod tests {
    use super::{ATTACK_S, BARS, CEIL_DB, Envelope, FLOOR_DB, Track, bars, unit};
    use std::time::{Duration, Instant};

    fn rms(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    #[test]
    fn silence_is_flat() {
        for phase in [0.0, 1.3, 40.0] {
            assert_eq!(bars(0.0, phase), [0.0; BARS]);
        }
        assert_eq!(unit(0.0), 0.0);
        assert_eq!(unit(f32::NAN), 0.0);
        assert_eq!(unit(-0.3), 0.0);
    }

    #[test]
    fn the_noise_floor_clamps() {
        assert_eq!(unit(rms(FLOOR_DB)), 0.0);
        assert_eq!(unit(rms(-70.0)), 0.0, "room noise below the floor stays flat");
        assert!(unit(rms(FLOOR_DB + 3.0)) > 0.0);
    }

    #[test]
    fn loud_is_near_full() {
        assert!(unit(rms(CEIL_DB - 1.0)) > 0.95);
        assert_eq!(unit(rms(CEIL_DB)), 1.0);
        assert_eq!(unit(1.0), 1.0, "full scale clamps");
        let top = bars(1.0, 0.0).into_iter().fold(0.0, f32::max);
        assert!(top > 0.75, "{top}");
    }

    #[test]
    fn louder_never_lowers_a_bar() {
        let mut last_unit = 0.0;
        let mut last_bars = [0.0; BARS];
        for db in (-80..=0).map(|d| d as f32) {
            let u = unit(rms(db));
            assert!(u >= last_unit, "unit at {db} dB");
            for phase in [0.0, 2.5, 9.1] {
                let (lower, higher) = (bars(last_unit, phase), bars(u, phase));
                assert!(lower.iter().zip(higher).all(|(a, b)| b >= *a), "bars at {db} dB");
            }
            last_unit = u;
            last_bars = bars(u, 0.0);
        }
        assert!(last_bars.iter().all(|b| *b > 0.2), "{last_bars:?}");
    }

    #[test]
    fn attack_is_faster_than_release() {
        let dt = 0.016;
        let rise = Envelope::default().step(1.0, dt);
        let fall = 1.0 - Envelope { level: 1.0 }.step(0.0, dt);
        assert!(rise > fall * 3.0, "rise {rise}, fall {fall}");
        // Within the attack time most of the way up; after it the release has barely begun.
        let mut up = Envelope::default();
        let mut down = Envelope { level: 1.0 };
        for _ in 0..(ATTACK_S / 0.005) as usize {
            up.step(1.0, 0.005);
            down.step(0.0, 0.005);
        }
        assert!(up.level > 0.6 && down.level > 0.8, "{up:?} {down:?}");
        // Silence settles to exactly flat.
        for _ in 0..200 {
            down.step(0.0, 0.016);
        }
        assert_eq!(down.level, 0.0);
    }

    #[test]
    fn a_track_rises_with_sound_and_falls_when_blocks_stop() {
        let mut t = Track::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        assert_eq!(t.look(Some(rms(-15.0)), at(0)).0, 0.0, "the first look only starts the clock");
        let mut level = 0.0;
        for ms in (16..=160).step_by(16) {
            level = t.look(Some(rms(-15.0)), at(ms)).0;
        }
        assert!(level > 0.85, "{level}");
        let held = t.look(None, at(176)).0;
        assert!(held > 0.8, "a frame without a new block holds the level: {held}");
        for ms in (192..=2000).step_by(16) {
            level = t.look(None, at(ms)).0;
        }
        assert_eq!(level, 0.0, "no blocks: the capture stopped");
        // Not looked at for a while: a block held from then doesn't jump the wave.
        assert_eq!(t.look(Some(rms(-15.0)), at(5000)).0, 0.0);
    }
}
