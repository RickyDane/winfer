//! What winfer is saying out loud, for barge-in and live visual metering: every player (live voice,
//! spoken updates) holds a [`Playing`] guard while it makes sound and stops (or ducks) once
//! [`stopped_since`] says so. The wake-word listener reads [`is_playing`] to gate itself against
//! the speakers and calls [`stop_all`] when the user talks over winfer. The Jarvis bubble reads
//! [`level`] / [`levels`] at 60 fps to animate in real time with Jarvis's voice.

use std::f32::consts::TAU;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Number of real-time frequency bands published by the output level meter.
pub const BAND_COUNT: usize = 4;

/// Lock-free snapshot of Jarvis's current output voice amplitude (`0.0..=1.0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    /// Snappy syllable-tracking amplitude (`0.0..=1.0`).
    pub fast: f32,
    /// Smoothly breathing ambient energy envelope (`0.0..=1.0`).
    pub slow: f32,
    /// Perceptual energy across 4 voice frequency bands (low, low-mid, high-mid, presence).
    pub bands: [f32; BAND_COUNT],
}

impl Levels {
    pub const ZERO: Self = Self { fast: 0.0, slow: 0.0, bands: [0.0; BAND_COUNT] };
}

static PLAYING: AtomicUsize = AtomicUsize::new(0);
static STOPS: AtomicU64 = AtomicU64::new(0);
static LEVEL_FAST: AtomicU32 = AtomicU32::new(0);
static LEVEL_SLOW: AtomicU32 = AtomicU32::new(0);
static LEVEL_BANDS: [AtomicU32; BAND_COUNT] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

/// The microphone's levels, a channel of their own so playback and mic never overwrite each other.
/// Only these numbers are kept; no samples are stored.
static INPUT: [AtomicU32; 2 + BAND_COUNT] = [const { AtomicU32::new(0) }; 2 + BAND_COUNT];
static INPUT_METER: Mutex<Option<(u32, AudioMeter)>> = Mutex::new(None);

/// The raw RMS of the newest blocks, for the voice strip's wave: the loudest block since the strip
/// last looked, as f32 bits (non-negative floats order like their bits, so `fetch_max` holds the
/// peak lock-free); 0: no block since. The strip does its own scaling and smoothing.
static INPUT_RMS: AtomicU32 = AtomicU32::new(0);
static OUTPUT_RMS: AtomicU32 = AtomicU32::new(0);
/// Stands in for digital silence, so a silent block still reads as a block.
const SILENT_RMS: f32 = 1e-9;

#[inline]
fn hold_rms(slot: &AtomicU32, rms: f32) {
    let rms = if rms.is_finite() { rms.clamp(SILENT_RMS, 4.0) } else { SILENT_RMS };
    slot.fetch_max(rms.to_bits(), Ordering::Relaxed);
}

fn take_rms(slot: &AtomicU32) -> Option<f32> {
    let bits = slot.swap(0, Ordering::Relaxed);
    (bits != 0).then(|| f32::from_bits(bits))
}

/// The loudest microphone block's RMS since the last call; None: no block came in since.
pub fn take_input_rms() -> Option<f32> {
    take_rms(&INPUT_RMS)
}

/// The loudest played block's RMS since the last call; None: nothing was played since.
pub fn take_output_rms() -> Option<f32> {
    take_rms(&OUTPUT_RMS)
}

/// Notes a played block's RMS for [`take_output_rms`]. Safe on the audio thread (one atomic).
#[inline]
pub fn hold_output_rms(rms: f32) {
    hold_rms(&OUTPUT_RMS, rms);
}

/// Meters a block of mono microphone samples. Safe on the audio thread: it never waits (a block
/// that meets a reset is skipped) and doesn't allocate.
pub fn meter_input(samples: impl Iterator<Item = f32>, sample_rate: u32) {
    let Ok(mut slot) = INPUT_METER.try_lock() else { return };
    if crate::voice::mic::muted() {
        *slot = None;
        store_input(Levels::ZERO);
        hold_rms(&INPUT_RMS, 0.0);
        return;
    }
    if slot.as_ref().is_none_or(|(rate, _)| *rate != sample_rate) {
        *slot = Some((sample_rate, AudioMeter::new(sample_rate)));
    }
    let Some((_, meter)) = slot.as_mut() else { return };
    for sample in samples {
        meter.feed_sample(sample);
    }
    store_input(meter.commit_block());
    hold_rms(&INPUT_RMS, meter.rms());
}

/// The microphone's current levels (lock-free).
pub fn input_levels() -> Levels {
    let v: [f32; 2 + BAND_COUNT] = std::array::from_fn(|i| load_unit(&INPUT[i]));
    Levels { fast: v[0], slow: v[1], bands: std::array::from_fn(|i| v[2 + i]) }
}

/// Zeroes the microphone's meter and levels: a capture closed, or the mic was muted. Not for the
/// audio thread.
pub fn reset_input() {
    let mut slot = INPUT_METER.lock().unwrap_or_else(|e| e.into_inner());
    *slot = None;
    store_input(Levels::ZERO);
}

fn store_input(levels: Levels) {
    for (slot, v) in INPUT.iter().zip([levels.fast, levels.slow].into_iter().chain(levels.bands)) {
        store_unit(slot, v);
    }
}

/// Held while a player is making sound; dropping it says it went quiet.
#[must_use]
pub struct Playing(());

impl Drop for Playing {
    fn drop(&mut self) {
        if PLAYING.fetch_sub(1, Ordering::SeqCst) == 1 {
            reset_level();
        }
    }
}

/// Call when playback starts; keep the guard until it ends.
pub fn playing() -> Playing {
    PLAYING.fetch_add(1, Ordering::SeqCst);
    Playing(())
}

/// Whether anything winfer plays is audible right now.
pub fn is_playing() -> bool {
    PLAYING.load(Ordering::SeqCst) > 0
}

/// The stop counter: note it when playback starts, and stop once [`stopped_since`] is true.
pub fn stops() -> u64 {
    STOPS.load(Ordering::SeqCst)
}

/// Whether [`stop_all`] was called since `mark` (a value of [`stops`]). Cheap: fine per audio callback.
pub fn stopped_since(mark: u64) -> bool {
    STOPS.load(Ordering::SeqCst) != mark
}

/// Asks every player to stop now (the user started talking) and clears the live level meter.
pub fn stop_all() {
    STOPS.fetch_add(1, Ordering::SeqCst);
    reset_level();
}

/// Current real-time voice output amplitude normalized to `0.0..=1.0` (lock-free).
pub fn level() -> f32 {
    load_unit(&LEVEL_FAST)
}

/// Current fast, slow, and 4-band output voice levels normalized to `0.0..=1.0` (lock-free).
pub fn levels() -> Levels {
    Levels {
        fast: level(),
        slow: load_unit(&LEVEL_SLOW),
        bands: [
            load_unit(&LEVEL_BANDS[0]),
            load_unit(&LEVEL_BANDS[1]),
            load_unit(&LEVEL_BANDS[2]),
            load_unit(&LEVEL_BANDS[3]),
        ],
    }
}

/// Publishes the latest smoothed voice levels from the audio callback (lock-free).
pub fn publish_levels(levels: Levels) {
    store_unit(&LEVEL_FAST, levels.fast);
    store_unit(&LEVEL_SLOW, levels.slow);
    for (slot, val) in LEVEL_BANDS.iter().zip(levels.bands) {
        store_unit(slot, val);
    }
}

/// Immediately resets the published output level to `0.0`.
pub fn reset_level() {
    publish_levels(Levels::ZERO);
}

#[inline]
fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 }
}

#[inline]
fn store_unit(slot: &AtomicU32, value: f32) {
    slot.store(sanitize_unit(value).to_bits(), Ordering::Relaxed);
}

#[inline]
fn load_unit(slot: &AtomicU32) -> f32 {
    sanitize_unit(f32::from_bits(slot.load(Ordering::Relaxed)))
}

// ───────────────────────── real-time DSP meter ─────────────────────────

/// Noise-gate floor in dBFS below which speech audio is treated as silence.
const FLOOR_DB: f32 = -46.0;
/// Full-scale reference in dBFS for energetic TTS speech.
const CEIL_DB: f32 = -8.0;
/// Gentle perceptual shaping exponent so pauses settle cleanly while syllables stay expressive.
const CURVE_POWER: f32 = 1.25;
/// Per-band perceptual offsets (dB) compensating for natural speech spectral roll-off.
const BAND_DB_BOOST: [f32; BAND_COUNT] = [2.0, 3.0, 6.0, 10.0];

/// Time constants (seconds) for attack / release smoothing.
const FAST_ATTACK_S: f32 = 0.014;
const FAST_RELEASE_S: f32 = 0.085;
const SLOW_ATTACK_S: f32 = 0.045;
const SLOW_RELEASE_S: f32 = 0.220;
const BAND_ATTACK_S: f32 = 0.018;
const BAND_RELEASE_S: f32 = 0.095;

/// Maps an RMS amplitude to a perceptual `0.0..=1.0` level with optional `db_boost`.
pub fn normalize_rms(rms: f32, db_boost: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10() + db_boost;
    let linear = ((db - FLOOR_DB) / (CEIL_DB - FLOOR_DB)).clamp(0.0, 1.0);
    if linear <= 0.0 {
        0.0
    } else {
        linear.powf(CURVE_POWER).clamp(0.0, 1.0)
    }
}

/// Applies exponential attack/release smoothing over a block of duration `dt` seconds.
pub fn smooth_envelope(current: f32, target: f32, dt: f32, attack_s: f32, release_s: f32) -> f32 {
    let current = sanitize_unit(current);
    let target = sanitize_unit(target);
    if !dt.is_finite() || dt <= 0.0 {
        return current;
    }
    let tau = if target > current { attack_s } else { release_s };
    let coeff = if tau <= 0.0 { 1.0 } else { 1.0 - (-dt / tau).exp() };
    let next = current + (target - current) * coeff;
    if target == 0.0 && next < 0.002 {
        0.0
    } else {
        next.clamp(0.0, 1.0)
    }
}

fn one_pole_alpha(cutoff_hz: f32, sample_rate: f32) -> f32 {
    if sample_rate <= 0.0 {
        return 1.0;
    }
    (1.0 - (-TAU * cutoff_hz / sample_rate).exp()).clamp(0.0, 1.0)
}

/// Zero-allocation real-time audio level & 4-band spectral envelope meter for output callbacks.
pub struct AudioMeter {
    sample_rate: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    lp1: f32,
    lp2: f32,
    lp3: f32,
    sum_sq: f32,
    band_sq: [f32; BAND_COUNT],
    count: usize,
    levels: Levels,
    /// The last committed block's plain RMS.
    rms: f32,
}

impl AudioMeter {
    /// Creates a meter configured for mono samples at `sample_rate` Hz.
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1) as f32;
        Self {
            sample_rate: sr,
            a1: one_pole_alpha(300.0, sr),
            a2: one_pole_alpha(1200.0, sr),
            a3: one_pole_alpha(3400.0, sr),
            lp1: 0.0,
            lp2: 0.0,
            lp3: 0.0,
            sum_sq: 0.0,
            band_sq: [0.0; BAND_COUNT],
            count: 0,
            levels: Levels::ZERO,
            rms: 0.0,
        }
    }

    /// Feeds one mono output sample into the current block accumulator.
    #[inline]
    pub fn feed_sample(&mut self, sample: f32) {
        let x = if sample.is_finite() { sample.clamp(-4.0, 4.0) } else { 0.0 };
        self.lp1 += self.a1 * (x - self.lp1);
        self.lp2 += self.a2 * (x - self.lp2);
        self.lp3 += self.a3 * (x - self.lp3);
        let b0 = self.lp1;
        let b1 = self.lp2 - self.lp1;
        let b2 = self.lp3 - self.lp2;
        let b3 = x - self.lp3;
        self.sum_sq += x * x;
        self.band_sq[0] += b0 * b0;
        self.band_sq[1] += b1 * b1;
        self.band_sq[2] += b2 * b2;
        self.band_sq[3] += b3 * b3;
        self.count += 1;
    }

    /// Computes smoothed RMS levels for all samples fed since the previous commit.
    pub fn commit_block(&mut self) -> Levels {
        if self.count == 0 {
            return self.levels;
        }
        let n = self.count as f32;
        let dt = n / self.sample_rate;
        let rms = (self.sum_sq / n).sqrt();
        self.rms = rms;
        let target = normalize_rms(rms, 0.0);
        self.levels.fast = smooth_envelope(self.levels.fast, target, dt, FAST_ATTACK_S, FAST_RELEASE_S);
        self.levels.slow = smooth_envelope(self.levels.slow, target, dt, SLOW_ATTACK_S, SLOW_RELEASE_S);
        for i in 0..BAND_COUNT {
            let band_rms = (self.band_sq[i] / n).sqrt();
            let band_target = normalize_rms(band_rms, BAND_DB_BOOST[i]);
            self.levels.bands[i] = smooth_envelope(self.levels.bands[i], band_target, dt, BAND_ATTACK_S, BAND_RELEASE_S);
        }
        self.sum_sq = 0.0;
        self.band_sq = [0.0; BAND_COUNT];
        self.count = 0;
        self.levels
    }

    /// Convenience helper for feeding a whole slice of mono samples and committing the block.
    #[cfg(test)]
    pub fn push_samples(&mut self, samples: &[f32]) -> Levels {
        for &s in samples {
            self.feed_sample(s);
        }
        self.commit_block()
    }

    /// Returns the latest smoothed levels.
    #[cfg(test)]
    pub fn levels(&self) -> Levels {
        self.levels
    }

    /// Immediately zeroes all filter states, accumulators, and smoothed envelopes.
    pub fn reset(&mut self) {
        self.lp1 = 0.0;
        self.lp2 = 0.0;
        self.lp3 = 0.0;
        self.sum_sq = 0.0;
        self.band_sq = [0.0; BAND_COUNT];
        self.count = 0;
        self.levels = Levels::ZERO;
        self.rms = 0.0;
    }

    /// The plain RMS of the block last committed (0 after a reset).
    pub fn rms(&self) -> f32 {
        self.rms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes tests touching the process-wide atomics so parallel test runs don't race.
    static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn input_levels_are_their_own_channel_and_reset() {
        let _lock = GLOBAL_LOCK.lock().unwrap();
        let tone: Vec<f32> = (0..2400).map(|i| 0.2 * (TAU * 220.0 * i as f32 / 24_000.0).sin()).collect();
        reset_input();
        reset_level();
        // Other tests mute the process-wide gate for a moment.
        for _ in 0..100 {
            meter_input(tone.iter().copied(), 24_000);
            if input_levels().fast > 0.3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(input_levels().fast > 0.3, "{:?}", input_levels());
        assert_eq!(levels(), Levels::ZERO, "the mic never drives the output meter");
        stop_all();
        assert!(input_levels().fast > 0.0, "stopping playback leaves the mic alone");
        reset_input();
        assert_eq!(input_levels(), Levels::ZERO);
    }

    #[test]
    fn guards_and_stops() {
        let _lock = GLOBAL_LOCK.lock().unwrap();
        let mark = stops();
        let g = playing();
        assert!(is_playing());
        assert!(!stopped_since(mark));
        stop_all();
        assert!(stopped_since(mark));
        drop(g);
    }

    #[test]
    fn rms_normalization_bounds_and_monotonicity() {
        assert_eq!(normalize_rms(0.0, 0.0), 0.0);
        assert_eq!(normalize_rms(-0.5, 0.0), 0.0);
        assert_eq!(normalize_rms(f32::NAN, 0.0), 0.0);
        assert_eq!(normalize_rms(0.002, 0.0), 0.0, "below noise gate stays zero");

        let quiet = normalize_rms(0.02, 0.0);
        let speech = normalize_rms(0.12, 0.0);
        let loud = normalize_rms(0.35, 0.0);
        let full = normalize_rms(1.0, 0.0);

        assert!(quiet > 0.0 && quiet < speech);
        assert!(speech > 0.45 && speech < loud);
        assert!(loud > 0.85 && loud <= 1.0);
        assert_eq!(full, 1.0);
    }

    #[test]
    fn attack_is_faster_than_release_and_settles_to_zero() {
        let dt = 0.020; // 20 ms chunk
        let after_attack = smooth_envelope(0.0, 1.0, dt, FAST_ATTACK_S, FAST_RELEASE_S);
        let after_release = smooth_envelope(1.0, 0.0, dt, FAST_ATTACK_S, FAST_RELEASE_S);
        let rise = after_attack;
        let fall = 1.0 - after_release;
        assert!(rise > fall, "attack ({rise}) should respond faster than release ({fall})");

        // Repeated silence blocks settle cleanly to exact 0.0.
        let mut v = 0.9;
        for _ in 0..80 {
            v = smooth_envelope(v, 0.0, 0.010, FAST_ATTACK_S, FAST_RELEASE_S);
        }
        assert_eq!(v, 0.0);
    }

    #[test]
    fn audio_meter_tracks_speech_cadence_and_frequency_bands() {
        let sr = 48_000u32;
        let mut meter = AudioMeter::new(sr);

        // Silence stays zero.
        let silence = vec![0.0f32; 480];
        assert_eq!(meter.push_samples(&silence), Levels::ZERO);

        // Low-frequency tone (180 Hz) excites band 0 strongly.
        let low: Vec<f32> = (0..4800).map(|i| 0.25 * (TAU * 180.0 * i as f32 / sr as f32).sin()).collect();
        let low_levels = meter.push_samples(&low);
        assert!(low_levels.fast > 0.5, "fast level should track tone: {}", low_levels.fast);
        assert!(low_levels.slow > 0.3 && low_levels.slow <= low_levels.fast + 0.01);
        assert!(low_levels.bands[0] > low_levels.bands[3], "low tone should favor low band: {:?}", low_levels.bands);

        // High-frequency tone (6000 Hz) excites band 3 strongly.
        meter.reset();
        let high: Vec<f32> = (0..4800).map(|i| 0.20 * (TAU * 6000.0 * i as f32 / sr as f32).sin()).collect();
        let high_levels = meter.push_samples(&high);
        assert!(high_levels.bands[3] > high_levels.bands[0], "high tone should favor presence band: {:?}", high_levels.bands);

        // Pauses decay smoothly back down to zero: fast settles sooner than slow.
        let mut prev = high_levels.fast;
        for _ in 0..10 {
            let l = meter.push_samples(&silence);
            assert!(l.fast <= prev);
            prev = l.fast;
        }
        for _ in 0..70 {
            meter.push_samples(&silence);
        }
        assert_eq!(meter.levels().fast, 0.0, "fast envelope settles within ~800ms of silence");
        assert!(meter.levels().slow > 0.0, "slow envelope lingers slightly longer for smooth glow decay");
        for _ in 0..90 {
            meter.push_samples(&silence);
        }
        assert_eq!(meter.levels().slow, 0.0, "slow envelope settles cleanly to exact zero");
    }

    #[test]
    fn stop_all_and_guard_drop_reset_published_level_immediately() {
        let _lock = GLOBAL_LOCK.lock().unwrap();
        let g = playing();
        publish_levels(Levels { fast: 0.72, slow: 0.55, bands: [0.6, 0.8, 0.4, 0.3] });
        assert!((level() - 0.72).abs() < 1e-5);
        assert_eq!(levels().bands, [0.6, 0.8, 0.4, 0.3]);

        // stop_all resets immediately even while guard is still held.
        stop_all();
        assert_eq!(level(), 0.0);
        assert_eq!(levels(), Levels::ZERO);

        // Re-publishing and dropping the last Playing guard also resets to 0.0.
        publish_levels(Levels { fast: 0.5, slow: 0.4, bands: [0.5; BAND_COUNT] });
        assert!(level() > 0.4);
        drop(g);
        assert_eq!(level(), 0.0);
        assert_eq!(levels(), Levels::ZERO);
    }
}
