//! Jarvis's local neural voice: Piper (VITS) models run by sherpa-onnx on this machine, with our
//! own phonemizer (no espeak-ng, nothing GPL in the app). `voices` gets them, `phonemes` turns
//! text into what they were trained on, `engine` speaks. `spoken.rs` plays what comes out: this
//! only decides who speaks and makes the samples.
//!
//! Built with the `local-tts` feature on macOS; elsewhere [`SUPPORTED`] is false and Fish Audio
//! is all there is.

#[cfg(all(feature = "local-tts", target_os = "macos"))]
mod engine;
#[cfg(any(test, all(feature = "local-tts", target_os = "macos")))]
mod numbers;
#[cfg(any(test, all(feature = "local-tts", target_os = "macos")))]
mod phonemes;
pub mod voices;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const SUPPORTED: bool = cfg!(all(feature = "local-tts", target_os = "macos"));

// ───────────────────────── who speaks ─────────────────────────

/// Settings → Voice: "local" is the chosen engine.
static CHOSEN: AtomicBool = AtomicBool::new(false);
/// Settings → Voice: everything stays on this machine (Phase 8b builds on it).
static ALL_LOCAL: AtomicBool = AtomicBool::new(false);

/// From the settings' `voice` group (`tts`, `allesLokal`).
pub fn apply_settings(voice: Option<&serde_json::Value>) {
    CHOSEN.store(voice.is_some_and(|v| v["tts"] == "local"), Ordering::Relaxed);
    ALL_LOCAL.store(voice.is_some_and(|v| v["allesLokal"] == true), Ordering::Relaxed);
}

pub fn all_local() -> bool {
    ALL_LOCAL.load(Ordering::Relaxed)
}

/// How long Fish Audio is left alone after it failed.
const FISH_PAUSE: Duration = Duration::from_secs(60);
static FISH_FAILED: Mutex<Option<Instant>> = Mutex::new(None);

pub fn fish_failed() {
    if let Ok(mut at) = FISH_FAILED.lock() {
        *at = Some(Instant::now());
    }
}

fn fish_down() -> bool {
    FISH_FAILED.lock().is_ok_and(|at| at.is_some_and(|at| at.elapsed() < FISH_PAUSE))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Situation {
    pub chosen: bool,
    pub all_local: bool,
    pub fish_key: bool,
    pub fish_down: bool,
    /// The language's local voice is there to use.
    pub installed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Fish Audio; `or_local`: the local voice if that fails.
    Fish { or_local: bool },
    Local,
    Silent,
}

/// Who says it. With the local voice chosen, or everything local, nothing ever goes to Fish: a
/// missing voice means silence, not the cloud.
pub fn plan(s: Situation) -> Plan {
    if s.chosen || s.all_local {
        return if s.installed { Plan::Local } else { Plan::Silent };
    }
    match (s.fish_key, s.installed) {
        (true, true) if s.fish_down => Plan::Local,
        (true, installed) => Plan::Fish { or_local: installed },
        (false, true) => Plan::Local,
        (false, false) => Plan::Silent,
    }
}

pub fn installed(lang: &str) -> bool {
    SUPPORTED && voices::installed(&voices::root(), voices::for_language(lang))
}

/// [`plan`] for `lang` as things are now.
pub fn plan_for(lang: &str, fish_key: bool) -> Plan {
    plan(Situation { chosen: CHOSEN.load(Ordering::Relaxed), all_local: all_local(), fish_key, fish_down: fish_down(), installed: installed(lang) })
}

// ───────────────────────── speaking ─────────────────────────

/// A text in the pieces it's synthesized by, a sentence at a time, so the first is heard while the
/// rest is made.
pub fn chunks(text: &str) -> Vec<String> {
    let mut sentences = crate::spoken::Sentences::default();
    let mut out = sentences.push(text);
    out.extend(sentences.finish());
    out
}

/// `piece` in `lang`'s local voice: mono samples and their rate. Blocks (the first time it loads
/// the voice): never call it on the UI thread.
pub fn synthesize(lang: &str, piece: &str) -> Result<(Vec<f32>, u32), String> {
    #[cfg(all(feature = "local-tts", target_os = "macos"))]
    return engine::synthesize(&voices::root(), voices::for_language(lang), piece);
    #[cfg(not(all(feature = "local-tts", target_os = "macos")))]
    {
        let _ = (lang, piece);
        Err("this build has no local voice".into())
    }
}

/// Lets go of `lang`'s loaded voice (deleted, or downloaded anew).
pub fn forget(lang: &str) {
    #[cfg(all(feature = "local-tts", target_os = "macos"))]
    engine::forget(lang);
    #[cfg(not(all(feature = "local-tts", target_os = "macos")))]
    let _ = lang;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(chosen: bool, all_local: bool, fish_key: bool, fish_down: bool, installed: bool) -> Plan {
        plan(Situation { chosen, all_local, fish_key, fish_down, installed })
    }

    #[test]
    fn local_choices_never_reach_the_cloud() {
        for fish_down in [false, true] {
            assert_eq!(s(true, false, true, fish_down, true), Plan::Local);
            assert_eq!(s(false, true, true, fish_down, true), Plan::Local);
            assert_eq!(s(true, false, true, fish_down, false), Plan::Silent);
            assert_eq!(s(false, true, true, fish_down, false), Plan::Silent);
        }
    }

    #[test]
    fn fish_first_with_the_local_voice_behind_it() {
        assert_eq!(s(false, false, true, false, true), Plan::Fish { or_local: true });
        assert_eq!(s(false, false, true, false, false), Plan::Fish { or_local: false });
        // Offline just now.
        assert_eq!(s(false, false, true, true, true), Plan::Local);
        assert_eq!(s(false, false, true, true, false), Plan::Fish { or_local: false });
        // No key.
        assert_eq!(s(false, false, false, false, true), Plan::Local);
        assert_eq!(s(false, false, false, false, false), Plan::Silent);
    }

    #[test]
    fn text_is_synthesized_a_sentence_at_a_time() {
        assert_eq!(chunks("The build is done. Two tests failed, e.g. Login. Shall I look?"), ["The build is done.", "Two tests failed, e.g. Login.", "Shall I look?"]);
        assert!(chunks("   ").is_empty());
        assert!(chunks(&"word ".repeat(200)).iter().all(|c| c.chars().count() <= 240));
    }

    /// Downloads both voices (about 160 MB) and speaks with them; writes WAVs next to them.
    /// `cargo test -p winfer-app --release local_voice_downloads_and_speaks -- --ignored --nocapture`
    #[cfg(all(feature = "local-tts", target_os = "macos"))]
    #[test]
    #[ignore]
    fn local_voice_downloads_and_speaks() {
        let root = std::env::var_os("WINFER_TTS_TEST_DIR").map_or_else(|| std::env::temp_dir().join("winfer-tts-test"), Into::into);
        let fetch = |url: &str, from: u64| voices::http_fetch(url, from);
        for (lang, text) in [
            ("de", "Guten Tag, Sir. Die Aufgabe in Fenster 3 ist fertig, zwei Tests sind um 9:30 Uhr fehlgeschlagen. Soll ich den Agenten bitten, die Änderungen zu überprüfen?"),
            ("en", "Good morning, sir. The task in pane 3 is done, but two tests failed at 9:30. Shall I ask the agent to review the changes?"),
        ] {
            let voice = voices::for_language(lang);
            voices::install(&root, voice, &fetch, &mut |_| {}).unwrap();
            assert!(voices::installed(&root, voice));
            let load = Instant::now();
            engine::synthesize(&root, voice, "Ok.").unwrap();
            println!("{lang}: first piece after {} ms", load.elapsed().as_millis());
            let mut all = Vec::new();
            let mut rate = 0;
            for piece in chunks(text) {
                let started = Instant::now();
                let (samples, r) = engine::synthesize(&root, voice, &piece).unwrap();
                let secs = samples.len() as f64 / r as f64;
                println!("{lang}: {} ms for {secs:.2} s: {piece}", started.elapsed().as_millis());
                assert!(secs > 0.5);
                all.extend(samples);
                rate = r;
            }
            let path = root.join(format!("{lang}.wav"));
            std::fs::write(&path, wav(&all, rate)).unwrap();
            println!("{}", path.display());
        }
    }

    #[cfg(all(feature = "local-tts", target_os = "macos"))]
    fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
        let data = samples.len() as u32 * 2;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        for v in [16u32, 0x0001_0001, rate, rate * 2, 0x0010_0002] {
            out.extend(v.to_le_bytes());
        }
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.extend(samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
        out
    }
}
