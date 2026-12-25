//! The listener for transcripts on Windows and Linux. One thread holds the microphone and cuts what
//! it hears into clips at the pauses ([`Cutter`]); a second one turns them into text with the
//! downloaded [`super::speech_model`], so a slow computer falls behind instead of losing words.
//! Nothing is written to disk or sent anywhere. There's no wake phrase here: `wake::supported()`
//! stays false.

use super::{Event, Utterance, speech_model};
use crate::voice::{io, mic};
use sherpa_onnx::{OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::mpsc::error::TryRecvError;

const RATE: usize = io::RATE as usize;
/// The level is looked at in steps of this many samples (0.1 s).
const FRAME: usize = RATE / 10;
/// Kept from before the first loud frame: words start softly.
const LEAD: usize = 4;
/// Kept of the quiet after the last loud one.
const TRAIL: usize = 4;
/// Less loud audio than this (a cough, a click) isn't speech.
const MIN_LOUD: usize = 3;
/// Someone who doesn't pause is cut at the first soft moment after this long, and in any case at `MAX`.
const LONG: usize = 200;
const MAX: usize = 280;
/// A microphone that sends nothing for this long is opened anew.
const STALLED: Duration = Duration::from_secs(5);
const STALLS: u32 = 3;
const POLL: Duration = Duration::from_millis(40);

/// The room's noise is the softest of this many frames: nobody speaks 10 s without a gap, while a
/// fan that starts is noise soon after.
const ROOM: usize = 100;
/// Speech is this much above it, and at least this loud. Low on purpose: at 2.5 a third of the
/// words were lost in a loud room (whoever sat further away), and noise that gets through is
/// nothing to the model.
const ABOVE: f32 = 1.5;
const MIN_LEVEL: f32 = 0.003;

// ───────────────────────── cutting ─────────────────────────

/// A stretch of speech.
#[derive(Debug, PartialEq)]
struct Clip {
    samples: Vec<f32>,
    /// The mean level of its loud frames.
    rms: f32,
    /// winfer was audible during most of it: it may be winfer's own voice.
    playback: bool,
    began: Instant,
}

#[derive(Default)]
struct Speech {
    samples: Vec<f32>,
    frames: usize,
    loud: usize,
    loud_sum: f32,
    loud_playback: usize,
    quiet: usize,
}

struct Cutter {
    /// The levels of the last [`ROOM`] frames.
    levels: VecDeque<f32>,
    /// Frames of quiet that end a clip.
    pause: usize,
    /// Samples short of a frame.
    rest: Vec<f32>,
    lead: VecDeque<Vec<f32>>,
    speech: Option<Speech>,
}

impl Cutter {
    fn new(pause: Duration) -> Self {
        Self { levels: VecDeque::new(), pause: (pause.as_millis() as usize / 100).max(1), rest: Vec::new(), lead: VecDeque::new(), speech: None }
    }

    /// The clips that `samples` complete.
    fn push(&mut self, samples: &[f32], playing: bool) -> Vec<Clip> {
        self.rest.extend_from_slice(samples);
        let whole = self.rest.len() / FRAME * FRAME;
        let frames: Vec<f32> = self.rest.drain(..whole).collect();
        frames.chunks_exact(FRAME).filter_map(|f| self.frame(f, playing)).collect()
    }

    fn frame(&mut self, frame: &[f32], playing: bool) -> Option<Clip> {
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        self.levels.push_back(rms);
        if self.levels.len() > ROOM {
            self.levels.pop_front();
        }
        // Until it has heard a second of the room, speech may be all there was.
        let room = if self.levels.len() < 10 { 0.0 } else { self.levels.iter().copied().fold(f32::MAX, f32::min) };
        let loud = rms > (room * ABOVE).max(MIN_LEVEL);
        if self.speech.is_none() && !loud {
            self.lead.push_back(frame.to_vec());
            if self.lead.len() > LEAD {
                self.lead.pop_front();
            }
            return None;
        }
        let lead = &mut self.lead;
        let s = self.speech.get_or_insert_with(|| Speech { frames: lead.len(), samples: lead.drain(..).flatten().collect(), ..Default::default() });
        s.samples.extend_from_slice(frame);
        s.frames += 1;
        if loud {
            s.loud += 1;
            s.loud_sum += rms;
            s.loud_playback += playing as usize;
            s.quiet = 0;
        } else {
            s.quiet += 1;
        }
        let over = s.quiet >= self.pause || (s.frames >= LONG && !loud) || s.frames >= MAX;
        if over { self.finish() } else { None }
    }

    /// The microphone closes, or the speaker paused.
    fn finish(&mut self) -> Option<Clip> {
        let mut s = self.speech.take()?;
        if s.loud < MIN_LOUD {
            return None;
        }
        let began = Instant::now().checked_sub(Duration::from_millis(s.frames as u64 * 100)).unwrap_or_else(Instant::now);
        s.samples.truncate(s.samples.len() - s.quiet.saturating_sub(TRAIL) * FRAME);
        Some(Clip { samples: s.samples, rms: s.loud_sum / s.loud as f32, playback: s.loud_playback * 2 >= s.loud, began })
    }
}

// ───────────────────────── recognizing ─────────────────────────

fn load(dir: &Path) -> Option<OfflineRecognizer> {
    let path = |file: &str| Some(dir.join(file).to_string_lossy().into_owned());
    // Half the cores at most: the user is working meanwhile.
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
    OfflineRecognizer::create(&OfflineRecognizerConfig {
        model_config: OfflineModelConfig {
            transducer: OfflineTransducerModelConfig { encoder: path(speech_model::ENCODER), decoder: path(speech_model::DECODER), joiner: path(speech_model::JOINER) },
            tokens: path(speech_model::TOKENS),
            model_type: Some("nemo_transducer".into()),
            num_threads: threads as i32,
            ..Default::default()
        },
        ..Default::default()
    })
}

fn recognize(recognizer: &OfflineRecognizer, samples: &[f32]) -> String {
    let stream = recognizer.create_stream();
    // Resampled to the model's 16 kHz in there.
    stream.accept_waveform(RATE as i32, samples);
    recognizer.decode(&stream);
    stream.get_result().map(|r| r.text.trim().to_string()).unwrap_or_default()
}

/// Runs until the capture is over and its last clip is text. `load` opens the model.
fn write_down<R: FnMut(&[f32]) -> String>(session: &Session, load: impl FnOnce() -> Option<R>, clips: mpsc::Receiver<Clip>, tx: &async_channel::Sender<Event>) {
    match load() {
        Some(mut recognize) => {
            for clip in clips {
                let text = recognize(&clip.samples);
                if text.chars().any(char::is_alphanumeric) {
                    let elapsed = clip.began.elapsed().as_secs_f32();
                    let _ = tx.try_send(Event::Utterance(Utterance { text, elapsed, rms: clip.rms, playback: clip.playback, gap: None }));
                }
            }
        }
        None => {
            session.stop.store(true, Ordering::SeqCst);
            let _ = tx.try_send(Event::Error("The speech model couldn't be loaded. Delete it on the Transcripts page and download it again.".into()));
        }
    }
}

// ───────────────────────── listening ─────────────────────────

#[derive(Default)]
struct Session {
    stop: AtomicBool,
    /// It has the microphone.
    open: AtomicBool,
}

static CURRENT: parking_lot::Mutex<Option<Arc<Session>>> = parking_lot::Mutex::new(None);

/// Where the sound comes from; tests bring their own.
struct Source<O, H> {
    /// Opens the microphone: it's closed when what this returns is dropped.
    open: O,
    /// The microphone has to be let go of for now.
    held: H,
    /// [`STALLED`].
    stalled: Duration,
}

fn listen<A>(session: &Session, source: &Source<impl Fn(UnboundedSender<Vec<f32>>) -> Result<A, String>, impl Fn() -> bool>, pause: Duration, clips: &mpsc::Sender<Clip>, tx: &async_channel::Sender<Event>) {
    let mut cutter = Cutter::new(pause);
    let mut stalls = 0;
    let mut told_paused = false;
    while !session.stop.load(Ordering::SeqCst) {
        if (source.held)() {
            if !std::mem::replace(&mut told_paused, true) {
                let _ = tx.try_send(Event::Paused(String::new()));
            }
            std::thread::sleep(POLL);
            continue;
        }
        let (send, mut heard) = tokio::sync::mpsc::unbounded_channel();
        session.open.store(true, Ordering::SeqCst);
        let audio = match (source.open)(send) {
            Ok(audio) => audio,
            Err(e) => {
                session.open.store(false, Ordering::SeqCst);
                // Muted in between isn't a failure.
                if (source.held)() {
                    continue;
                }
                let _ = tx.try_send(Event::Error(e));
                return;
            }
        };
        told_paused = false;
        let _ = tx.try_send(Event::Waiting);
        let mut last = Instant::now();
        while !session.stop.load(Ordering::SeqCst) && !(source.held)() && last.elapsed() < source.stalled {
            match heard.try_recv() {
                Ok(samples) => {
                    last = Instant::now();
                    stalls = 0;
                    for clip in cutter.push(&samples, crate::playback::is_playing()) {
                        let _ = clips.send(clip);
                    }
                }
                Err(TryRecvError::Empty) => std::thread::sleep(POLL),
                Err(TryRecvError::Disconnected) => break,
            }
        }
        let stalled = last.elapsed() >= source.stalled;
        drop(audio);
        session.open.store(false, Ordering::SeqCst);
        while let Ok(samples) = heard.try_recv() {
            for clip in cutter.push(&samples, crate::playback::is_playing()) {
                let _ = clips.send(clip);
            }
        }
        if let Some(clip) = cutter.finish() {
            let _ = clips.send(clip);
        }
        if stalled {
            stalls += 1;
            if stalls >= STALLS {
                let _ = tx.try_send(Event::Error("The microphone stopped sending sound.".into()));
                return;
            }
        }
    }
}

pub fn start(input_device: Option<&str>, pause: Duration, tx: async_channel::Sender<Event>) {
    stop();
    let session = Arc::new(Session::default());
    *CURRENT.lock() = Some(session.clone());
    let device = input_device.map(str::to_string);
    let source = Source { open: move |send| io::start(device.clone(), send), held: || super::paused() || mic::muted(), stalled: STALLED };
    let load = || load(&speech_model::dir()).map(|r| move |samples: &[f32]| recognize(&r, samples));
    run(session, source, load, pause, tx);
}

/// Both threads; the last thing from them is `Ended`.
fn run<A, R: FnMut(&[f32]) -> String>(
    session: Arc<Session>,
    source: Source<impl Fn(UnboundedSender<Vec<f32>>) -> Result<A, String> + Send + 'static, impl Fn() -> bool + Send + 'static>,
    load: impl FnOnce() -> Option<R> + Send + 'static,
    pause: Duration,
    tx: async_channel::Sender<Event>,
) {
    let (clips_tx, clips) = mpsc::channel();
    let (own, events) = (session.clone(), tx.clone());
    let spawned = std::thread::Builder::new().name("winfer-transcribe".into()).spawn(move || listen(&own, &source, pause, &clips_tx, &events)).and_then(|_| {
        let (session, tx) = (session.clone(), tx.clone());
        std::thread::Builder::new().name("winfer-speech-text".into()).spawn(move || {
            write_down(&session, load, clips, &tx);
            let _ = tx.try_send(Event::Ended);
        })
    });
    if let Err(e) = spawned {
        session.stop.store(true, Ordering::SeqCst);
        let _ = tx.try_send(Event::Error(e.to_string()));
        let _ = tx.try_send(Event::Ended);
    }
}

/// The microphone closes; what was said until then still becomes text before `Ended`.
pub fn stop() {
    if let Some(session) = CURRENT.lock().take() {
        session.stop.store(true, Ordering::SeqCst);
    }
}

/// Waits until a paused session has let go of the microphone.
pub fn settle() {
    let session = CURRENT.lock().clone();
    let since = Instant::now();
    while session.as_ref().is_some_and(|s| s.open.load(Ordering::SeqCst)) && since.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(level: f32, frames: usize) -> Vec<f32> {
        (0..frames * FRAME).map(|i| if i % 2 == 0 { level } else { -level }).collect()
    }

    fn cutter() -> Cutter {
        let mut c = Cutter::new(Duration::from_millis(1200));
        assert_eq!(c.push(&sound(0.001, 20), false), vec![]);
        c
    }

    #[test]
    fn a_pause_ends_a_clip_which_keeps_its_soft_edges() {
        let mut c = cutter();
        assert!(c.push(&sound(0.05, 10), false).is_empty());
        // A breath isn't a pause.
        assert!(c.push(&sound(0.001, 8), false).is_empty());
        assert!(c.push(&sound(0.05, 10), false).is_empty());
        let clips = c.push(&sound(0.001, 12), false);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].samples.len(), (LEAD + 28 + TRAIL) * FRAME);
        assert!((clips[0].rms - 0.05).abs() < 0.001);
        assert!(!clips[0].playback);
        assert_eq!(c.finish(), None);
    }

    #[test]
    fn a_click_is_nothing_and_closing_hands_over_the_sentence_so_far() {
        let mut c = cutter();
        assert!(c.push(&sound(0.05, 2), false).is_empty());
        assert!(c.push(&sound(0.001, 12), false).is_empty());
        assert!(c.push(&sound(0.05, 5), true).is_empty());
        assert!(c.finish().is_some_and(|clip| clip.playback));
    }

    #[test]
    fn someone_who_never_pauses_is_cut_at_a_soft_moment_or_in_the_end_anyway() {
        // Words with a gap of 0.1 s after every `n` frames.
        let talk = |n: usize, times: usize| [sound(0.05, n), sound(0.001, 1)].concat().repeat(times);
        let mut c = cutter();
        let clips = c.push(&talk(9, 55), false);
        assert_eq!(clips.len(), 2);
        assert!(clips.iter().all(|clip| clip.samples.len() >= (LONG - TRAIL) * FRAME && clip.samples.len() < (LONG + 20) * FRAME));
        let mut c = cutter();
        let clips = c.push(&talk(94, 6), false);
        assert!(clips.len() >= 2 && clips.iter().all(|clip| clip.samples.len() <= MAX * FRAME));
    }

    #[test]
    fn a_noise_that_stays_is_the_room_and_speech_above_it_is_still_heard() {
        let mut c = cutter();
        // The fan starts: a clip of nothing, then silence.
        assert!(c.push(&sound(0.01, ROOM * 3), false).len() <= 1);
        assert_eq!(c.finish(), None);
        assert!(c.push(&sound(0.05, 10), false).is_empty());
        assert_eq!(c.push(&sound(0.01, 12), false).len(), 1);
    }

    // ── the whole recorder, with a microphone of our own ──

    /// What the made-up microphone does each time it's opened.
    enum Mic {
        Plays(Vec<f32>),
        Fails(&'static str),
    }

    #[derive(Default)]
    struct Desk {
        opens: parking_lot::Mutex<VecDeque<Mic>>,
        opened: std::sync::atomic::AtomicUsize,
        closed: std::sync::atomic::AtomicUsize,
        held: AtomicBool,
    }

    /// An open one. The sender stays with it, as with a real one that just goes quiet.
    struct Open(Arc<Desk>, #[allow(dead_code)] UnboundedSender<Vec<f32>>);

    impl Drop for Open {
        fn drop(&mut self) {
            self.0.closed.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Starts the recorder at `desk`; clips "are heard" as their number of loud frames.
    fn record(desk: &Arc<Desk>, stalled: Duration, model: bool, slow: Duration) -> (Arc<Session>, async_channel::Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let session = Arc::new(Session::default());
        let (d, h) = (desk.clone(), desk.clone());
        let open = move |send: UnboundedSender<Vec<f32>>| {
            d.opened.fetch_add(1, Ordering::SeqCst);
            match d.opens.lock().pop_front() {
                Some(Mic::Fails(e)) => return Err(e.to_string()),
                Some(Mic::Plays(sound)) => sound.chunks(700).for_each(|s| send.send(s.to_vec()).unwrap()),
                None => {}
            }
            Ok(Open(d.clone(), send))
        };
        let source = Source { open, held: move || h.held.load(Ordering::SeqCst), stalled };
        let load = move || {
            model.then_some(move |s: &[f32]| {
                std::thread::sleep(slow);
                s.chunks(FRAME).filter(|f| f[0].abs() > 0.04).count().to_string()
            })
        };
        run(session.clone(), source, load, Duration::from_millis(1200), tx);
        (session, rx)
    }

    fn next(rx: &async_channel::Receiver<Event>) -> String {
        let since = Instant::now();
        loop {
            match rx.try_recv() {
                Ok(Event::Utterance(u)) => return u.text,
                Ok(Event::Error(e)) => return format!("error: {e}"),
                Ok(ev) => return format!("{ev:?}"),
                Err(async_channel::TryRecvError::Closed) => return "closed".into(),
                Err(_) => assert!(since.elapsed() < Duration::from_secs(10), "nothing came"),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn desk(opens: Vec<Mic>) -> Arc<Desk> {
        Arc::new(Desk { opens: parking_lot::Mutex::new(opens.into()), ..Default::default() })
    }

    /// `n` loud frames after a second of the room.
    fn says(n: usize) -> Vec<f32> {
        [sound(0.001, 12), sound(0.05, n)].concat()
    }

    const NEVER: Duration = Duration::from_secs(60);

    #[test]
    fn stopping_closes_the_microphone_and_still_writes_down_all_that_was_said() {
        // Two sentences, the second cut off by the stop, and a model that's slower than the speaker.
        let desk = desk(vec![Mic::Plays([says(10), sound(0.001, 14), says(7)].concat())]);
        let (session, rx) = record(&desk, NEVER, true, Duration::from_millis(150));
        assert_eq!(next(&rx), "Waiting");
        assert_eq!(next(&rx), "10");
        session.stop.store(true, Ordering::SeqCst);
        assert_eq!([next(&rx), next(&rx), next(&rx)], ["7", "Ended", "closed"]);
        assert_eq!(desk.closed.load(Ordering::SeqCst), 1);
        assert!(!session.open.load(Ordering::SeqCst));
    }

    #[test]
    fn a_pause_lets_go_of_the_microphone_and_goes_on_after_it() {
        let desk = desk(vec![Mic::Plays(says(6)), Mic::Plays(says(8))]);
        let (session, rx) = record(&desk, NEVER, true, Duration::ZERO);
        assert_eq!(next(&rx), "Waiting");
        desk.held.store(true, Ordering::SeqCst);
        // The half sentence, and that it's paused (once), in either order.
        let mut both = [next(&rx), next(&rx)];
        both.sort();
        assert_eq!(both, ["6", "Paused(\"\")"]);
        std::thread::sleep(POLL * 4);
        assert!(rx.is_empty() && !session.open.load(Ordering::SeqCst));
        assert_eq!((desk.opened.load(Ordering::SeqCst), desk.closed.load(Ordering::SeqCst)), (1, 1));
        desk.held.store(false, Ordering::SeqCst);
        assert_eq!(next(&rx), "Waiting");
        session.stop.store(true, Ordering::SeqCst);
        assert_eq!([next(&rx), next(&rx), next(&rx)], ["8", "Ended", "closed"]);
    }

    #[test]
    fn stopped_while_paused_it_ends() {
        let desk = desk(vec![]);
        desk.held.store(true, Ordering::SeqCst);
        let (session, rx) = record(&desk, NEVER, true, Duration::ZERO);
        assert_eq!(next(&rx), "Paused(\"\")");
        session.stop.store(true, Ordering::SeqCst);
        assert_eq!([next(&rx), next(&rx)], ["Ended", "closed"]);
        assert_eq!(desk.opened.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_microphone_that_goes_silent_is_opened_anew_and_given_up_on_in_the_end() {
        // The first drops out after a sentence, the second works again, then nothing any more.
        let desk = desk(vec![Mic::Plays(says(5)), Mic::Plays(says(9))]);
        let (_session, rx) = record(&desk, Duration::from_millis(300), true, Duration::ZERO);
        let heard: Vec<String> = std::iter::from_fn(|| Some(next(&rx)).filter(|e| e != "closed")).collect();
        let words: Vec<&str> = heard.iter().map(String::as_str).filter(|e| e.parse::<u32>().is_ok()).collect();
        assert_eq!(words, ["5", "9"]);
        assert_eq!(heard.iter().filter(|e| e.starts_with("error")).collect::<Vec<_>>(), ["error: The microphone stopped sending sound."]);
        assert_eq!(heard.last().unwrap(), "Ended");
        // Sound in between starts the count anew: 1 (silent), 2 (works, then silent), 3, 4.
        assert_eq!((desk.opened.load(Ordering::SeqCst), desk.closed.load(Ordering::SeqCst)), (4, 4));
    }

    #[test]
    fn without_a_microphone_or_a_model_it_says_why_and_ends() {
        let desk1 = desk(vec![Mic::Fails("No microphone found.")]);
        let (_s, rx) = record(&desk1, NEVER, true, Duration::ZERO);
        assert_eq!([next(&rx), next(&rx), next(&rx)], ["error: No microphone found.", "Ended", "closed"]);

        let desk2 = desk(vec![Mic::Plays(says(10))]);
        let (session, rx) = record(&desk2, NEVER, false, Duration::ZERO);
        let heard: Vec<String> = std::iter::from_fn(|| Some(next(&rx)).filter(|e| e != "closed")).filter(|e| e != "Waiting").collect();
        assert!(heard.len() == 2 && heard[0].starts_with("error: The speech model") && heard[1] == "Ended", "{heard:?}");
        assert!(session.stop.load(Ordering::SeqCst));
    }

    fn wav(path: &str) -> Vec<f32> {
        let wav = std::fs::read(path).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        wav[data..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect()
    }

    /// The whole recorder on a real recording with the real model, paused and dropping out on the
    /// way: prints the transcript. Variables as below.
    #[test]
    #[ignore = "needs the downloaded model and a recording"]
    fn records_a_recording() {
        let sound = wav(&std::env::var("WINFER_SPEECH_WAV").unwrap());
        let model = std::path::PathBuf::from(std::env::var("WINFER_SPEECH_MODEL").unwrap());
        // Given out in thirds: after the first the microphone drops out, after the second it's paused.
        let third = sound.len() / 3;
        let desk = desk(sound.chunks(third + 1).map(|s| Mic::Plays(s.to_vec())).collect());
        let (tx, rx) = async_channel::unbounded();
        let session = Arc::new(Session::default());
        let (d, h) = (desk.clone(), desk.clone());
        let open = move |send: UnboundedSender<Vec<f32>>| {
            d.opened.fetch_add(1, Ordering::SeqCst);
            if let Some(Mic::Plays(sound)) = d.opens.lock().pop_front() {
                sound.chunks(700).for_each(|s| send.send(s.to_vec()).unwrap());
            }
            Ok(Open(d.clone(), send))
        };
        let source = Source { open, held: move || h.held.load(Ordering::SeqCst), stalled: Duration::from_secs(1) };
        let began = Instant::now();
        run(session.clone(), source, move || load(&model).map(|r| move |s: &[f32]| recognize(&r, s)), Duration::from_millis(1200), tx);
        while desk.opened.load(Ordering::SeqCst) < 2 {
            std::thread::sleep(POLL);
        }
        std::thread::sleep(Duration::from_millis(500));
        desk.held.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(300));
        desk.held.store(false, Ordering::SeqCst);
        while desk.opened.load(Ordering::SeqCst) < 3 {
            std::thread::sleep(POLL);
        }
        std::thread::sleep(Duration::from_millis(500));
        session.stop.store(true, Ordering::SeqCst);
        let mut last = None;
        while let Ok(ev) = rx.recv_blocking() {
            match &ev {
                Event::Utterance(u) => println!("{}", u.text),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
            last = Some(ev);
        }
        assert_eq!(last, Some(Event::Ended));
        println!("{:.0}s of sound in {:?}", sound.len() as f32 / RATE as f32, began.elapsed());
    }

    #[test]
    fn someone_further_away_in_a_loud_room_is_heard() {
        let mut c = cutter();
        c.push(&sound(0.02, ROOM * 3), false);
        c.finish();
        assert!(c.push(&sound(0.035, 10), false).is_empty());
        assert_eq!(c.push(&sound(0.021, 12), false).len(), 1);
    }

    /// The real model on a real recording (mono 16-bit 24 kHz WAV):
    /// WINFER_SPEECH_MODEL=<dir> WINFER_SPEECH_WAV=<file> cargo test -p winfer-app local::tests::hears -- --ignored --nocapture
    #[test]
    #[ignore = "needs the downloaded model and a recording"]
    fn hears_a_recording() {
        let recognizer = load(Path::new(&std::env::var("WINFER_SPEECH_MODEL").unwrap())).expect("the model loads");
        let samples = wav(&std::env::var("WINFER_SPEECH_WAV").unwrap());
        let mut c = Cutter::new(Duration::from_millis(1200));
        let mut clips: Vec<Clip> = samples.chunks(700).flat_map(|s| c.push(s, false)).collect();
        clips.extend(c.finish());
        assert!(!clips.is_empty());
        for clip in clips {
            let at = Instant::now();
            let text = recognize(&recognizer, &clip.samples);
            println!("{:.1}s in {:?}: {text}", clip.samples.len() as f32 / RATE as f32, at.elapsed());
            assert!(!text.is_empty());
        }
    }
}
