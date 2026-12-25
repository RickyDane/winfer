//! Continuous listening: cuts the microphone into utterances for the one on-device recognizer the
//! wake listener runs (macOS allows one recognition per process). Same inputs and outputs as
//! [`super::detect::Detector`], but without a wake phrase: whatever is said becomes an
//! [`Action::Utterance`], and `crate::listen` decides locally whether it was meant for Jarvis.
//! Time is counted in the seconds of audio seen.

use super::detect::{Action, Barge, Feed, Gate};
use crate::voice::ears;
use std::time::Duration;

/// Less loud audio than this in an utterance (a cough, a click) isn't speech.
const MIN_SPEECH_SECS: f32 = 0.3;
/// How long the recognizer gets for its final transcript.
const FINISH_WAIT: f32 = 2.0;
/// The same when a second recognizer hears it again (the speech language "auto").
const FINISH_WAIT_TWICE: f32 = 6.0;
/// Speech this long while the one before still waits for its final transcript starts the next
/// utterance: the earlier one goes with what was heard so far.
const ONSET: f32 = 0.2;

/// One stretch of speech, as heard on this machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Utterance {
    pub text: String,
    /// From its first sound until it was handed over.
    pub elapsed: f32,
    /// The mean level of its loud audio.
    pub rms: f32,
    /// winfer was audible during it and the user didn't talk over it clearly: it may be winfer's
    /// own voice.
    pub playback: bool,
    /// The quiet since the utterance before it (`None`: the first).
    pub gap: Option<f32>,
}

#[derive(Debug, Default)]
struct Segment {
    /// Text from earlier recognition tasks of this utterance, and the current task's.
    prior: String,
    text: String,
    task: Option<u64>,
    elapsed: f32,
    quiet: f32,
    loud: f32,
    loud_sum: f32,
    /// Seconds of loud audio that overlapped with winfer playback.
    loud_playback: f32,
    barge: bool,
    gap: Option<f32>,
    /// Over: how long it has waited for the final transcript, and the speech heard meanwhile.
    finishing: Option<f32>,
    onset: f32,
    /// The recognizer's final transcript came and nothing was heard since.
    settled: bool,
}

impl Segment {
    fn said(&self) -> String {
        [self.prior.as_str(), self.text.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
    }

    fn hear(&mut self, rms: f32, secs: f32, playing: bool) {
        self.loud += secs;
        self.loud_sum += rms * secs;
        if playing {
            self.loud_playback += secs;
        }
    }
}

#[derive(Debug)]
pub struct Segmenter {
    gate: Gate,
    barge: Barge,
    segment: Option<Segment>,
    /// The quiet that ends an utterance.
    pause: Duration,
    finish_wait: f32,
    /// Since the last utterance ended.
    since: Option<f32>,
}

impl Segmenter {
    pub fn new(pause: Duration, twice: bool) -> Self {
        Self { gate: Gate::default(), barge: Barge::default(), segment: None, pause, finish_wait: if twice { FINISH_WAIT_TWICE } else { FINISH_WAIT }, since: None }
    }

    /// Whether an utterance is currently being captured.
    pub fn active(&self) -> bool {
        self.segment.is_some()
    }

    /// One buffer of `secs` at `rms`, `playing` while winfer is audible.
    pub fn level(&mut self, rms: f32, secs: f32, playing: bool) -> (Feed, Option<Action>) {
        self.gate.level(rms, secs);
        let loud = rms > self.gate.threshold();
        let barge = self.barge.level(rms, secs, playing);
        if let Some(since) = self.since.as_mut() {
            *since += secs;
        }
        let Some(s) = self.segment.as_mut() else {
            if !loud {
                return (Feed::Skip, None);
            }
            let mut s = self.start();
            s.hear(rms, secs, playing);
            s.elapsed = secs;
            s.barge = barge;
            self.segment = Some(s);
            return (Feed::Fresh, barge.then_some(Action::BargeIn));
        };
        s.elapsed += secs;
        if let Some(waited) = s.finishing.as_mut() {
            *waited += secs;
            let waited = *waited;
            s.onset = if loud { s.onset + secs } else { 0.0 };
            if s.onset >= ONSET && !s.said().is_empty() {
                let done = self.finish();
                let mut next = self.start();
                next.hear(rms, ONSET, playing);
                next.elapsed = ONSET;
                self.segment = Some(next);
                return (Feed::Fresh, done);
            }
            if waited >= self.finish_wait {
                return (Feed::Skip, self.finish());
            }
            return (Feed::Skip, None);
        }
        if loud {
            s.hear(rms, secs, playing);
            s.quiet = 0.0;
            s.settled = false;
        } else {
            s.quiet += secs;
        }
        // The first time only: the playback stops on it.
        let barged = barge && !s.barge;
        s.barge |= barge;
        let over = s.elapsed >= ears::MAX_REQUEST.as_secs_f32() || s.quiet >= ears::pause_after(&s.said(), self.pause).as_secs_f32();
        if over {
            if s.loud < MIN_SPEECH_SECS {
                let barged = s.barge;
                self.segment = None;
                return (Feed::Skip, barged.then_some(Action::Released));
            }
            if s.settled {
                return (Feed::Skip, self.finish());
            }
            s.finishing = Some(0.0);
            return (Feed::Skip, None);
        }
        (Feed::Hear, barged.then_some(Action::BargeIn))
    }

    fn start(&mut self) -> Segment {
        Segment { gap: self.since, ..Default::default() }
    }

    /// The utterance is over; `None` when the recognizer made no words of it (or `Released` if
    /// it had barged in over playback).
    pub(super) fn finish(&mut self) -> Option<Action> {
        let s = self.segment.take()?;
        self.since = Some(0.0);
        let text = s.said();
        if text.is_empty() {
            return s.barge.then_some(Action::Released);
        }
        // Only treat the utterance as potential playback echo when at least half of its loud
        // audio overlapped with playback (so a brief ack like "On it." finishing right as the
        // user starts steering doesn't poison the whole utterance).
        let playback = !s.barge && s.loud > 0.0 && s.loud_playback * 2.0 >= s.loud;
        Some(Action::Utterance(Utterance { text, elapsed: s.elapsed, rms: if s.loud > 0.0 { s.loud_sum / s.loud } else { 0.0 }, playback, gap: s.gap }))
    }

    /// The recognizer's transcript so far for recognition task `task` (`last`: its final one).
    pub fn text(&mut self, task: u64, text: &str, last: bool) -> Option<Action> {
        let s = self.segment.as_mut()?;
        if s.task != Some(task) {
            if s.task.is_some() && !s.text.is_empty() {
                s.prior = s.said();
                s.text.clear();
            }
            s.task = Some(task);
        }
        s.text = text.trim().to_string();
        s.settled = last;
        if last && s.finishing.is_some() { self.finish() } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Segmenter, n: usize, rms: f32, playing: bool) -> Vec<Action> {
        (0..n).filter_map(|_| s.level(rms, 0.1, playing).1).collect()
    }

    fn segmenter() -> Segmenter {
        let mut s = Segmenter::new(Duration::from_secs(2), false);
        assert!(run(&mut s, 20, 0.002, false).is_empty());
        s
    }

    fn utterance(a: Option<Action>) -> Utterance {
        match a {
            Some(Action::Utterance(u)) => u,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pause_cuts_an_utterance_and_the_final_transcript_ends_it() {
        let mut s = segmenter();
        assert_eq!(s.level(0.002, 0.1, false).0, Feed::Skip, "quiet never reaches the recognizer");
        assert_eq!(s.level(0.05, 0.1, false).0, Feed::Fresh);
        assert!(run(&mut s, 10, 0.05, false).is_empty());
        assert_eq!(s.text(1, "welche Agenten", false), None);
        assert!(run(&mut s, 19, 0.002, false).is_empty(), "a pause to think");
        assert_eq!(s.level(0.002, 0.1, false).0, Feed::Skip);
        assert_eq!(s.level(0.002, 0.1, false).0, Feed::Skip);
        let u = utterance(s.text(1, "welche Agenten laufen?", true));
        assert_eq!((u.text.as_str(), u.playback, u.gap), ("welche Agenten laufen?", false, None));
        assert!((u.rms - 0.05).abs() < 0.001);
        // The next one knows how long the quiet was.
        run(&mut s, 10, 0.002, false);
        run(&mut s, 5, 0.05, false);
        s.text(2, "und jetzt", true);
        let gap = utterance(run(&mut s, 25, 0.002, false).pop()).gap.unwrap();
        assert!((0.9..1.3).contains(&gap), "{gap}");
    }

    #[test]
    fn without_a_final_transcript_it_ends_after_a_wait_and_noise_is_nothing() {
        let mut s = segmenter();
        run(&mut s, 5, 0.05, false);
        s.text(1, "hallo", false);
        assert!(run(&mut s, 20, 0.002, false).is_empty());
        assert_eq!(utterance(run(&mut s, 25, 0.002, false).pop()).text, "hallo");
        // A click.
        s.level(0.2, 0.1, false);
        s.text(2, "tick", true);
        assert!(run(&mut s, 40, 0.002, false).is_empty());
        // Sound without words.
        run(&mut s, 8, 0.05, false);
        assert!(run(&mut s, 60, 0.002, false).is_empty());
    }

    #[test]
    fn the_next_speaker_doesnt_wait_for_the_final_transcript() {
        let mut s = segmenter();
        run(&mut s, 8, 0.05, false);
        s.text(1, "hast du das gesehen", false);
        assert!(run(&mut s, 22, 0.002, false).is_empty());
        assert!(run(&mut s, 1, 0.05, false).is_empty());
        let (feed, action) = s.level(0.05, 0.1, false);
        assert_eq!(feed, Feed::Fresh);
        assert_eq!(utterance(action).text, "hast du das gesehen");
        run(&mut s, 5, 0.05, false);
        s.text(2, "ja klar", false);
        assert_eq!(utterance(run(&mut s, 45, 0.002, false).pop()).text, "ja klar");
    }

    #[test]
    fn playback_marks_the_utterance_unless_the_user_talks_over_it() {
        let mut s = segmenter();
        run(&mut s, 10, 0.03, true);
        s.text(1, "winfer spricht", true);
        let u = utterance(run(&mut s, 25, 0.002, false).pop());
        assert!(u.playback);
        let mut s = segmenter();
        run(&mut s, 10, 0.03, true);
        assert_eq!(run(&mut s, 4, 0.3, true), [Action::BargeIn]);
        s.text(1, "Jarvis stopp", true);
        assert!(!utterance(run(&mut s, 25, 0.002, false).pop()).playback);
    }

    #[test]
    fn barged_in_empty_segment_emits_released() {
        let mut s = segmenter();
        run(&mut s, 10, 0.03, true);
        assert_eq!(run(&mut s, 4, 0.3, true), [Action::BargeIn]);
        // No words recognized after the loud noise: emits Released so held speech isn't stuck.
        assert_eq!(run(&mut s, 50, 0.002, false), [Action::Released]);
    }

    #[test]
    fn brief_ack_overlap_does_not_mark_longer_steer_as_playback() {
        let mut s = segmenter();
        // First 0.3s overlaps with an ack ("On it."), then 2.0s of user speech while quiet.
        run(&mut s, 3, 0.05, true);
        run(&mut s, 20, 0.05, false);
        s.text(1, "Oh, and could you tell me what's next on my calendar?", true);
        let u = utterance(run(&mut s, 25, 0.002, false).pop());
        assert!(!u.playback, "brief overlap with an ack must not poison a full user steer");
    }

    #[test]
    fn long_speech_is_cut_and_spans_recognition_tasks() {
        let mut s = segmenter();
        run(&mut s, 3, 0.05, false);
        s.text(1, "erstens", false);
        s.text(2, "zweitens", false);
        let mut done = Vec::new();
        for _ in 0..650 {
            done.extend(s.level(0.2, 0.1, false).1);
            if !done.is_empty() {
                break;
            }
        }
        assert_eq!(utterance(done.pop()).text, "erstens zweitens");
    }
}
