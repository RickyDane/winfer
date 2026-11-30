//! sherpa-onnx with a downloaded voice. Phonemes go in as codepoints, so sherpa-onnx needs no
//! phonemizer of its own. One synthesis at a time; a voice stays loaded once used.

use super::phonemes::Phonemizer;
use super::voices::{self, Config, Voice};
use sherpa_onnx::{GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig, OfflineTtsVitsModelConfig};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

struct Loaded {
    tts: OfflineTts,
    config: Config,
    phonemizer: Phonemizer,
}

static VOICES: LazyLock<Mutex<HashMap<&'static str, Loaded>>> = LazyLock::new(Mutex::default);

fn load(root: &Path, voice: &Voice) -> Result<Loaded, String> {
    if !voices::installed(root, voice) {
        return Err(format!("{} isn't downloaded", voice.name));
    }
    let dir = voices::dir(root, voice);
    let path = |file: &str| Some(dir.join(file).to_string_lossy().into_owned());
    let config = Config::parse(&std::fs::read(dir.join(voices::CONFIG_FILE)).map_err(|e| e.to_string())?)?;
    let lexicon = std::fs::read_to_string(dir.join(voices::LEXICON_FILE)).map_err(|e| format!("couldn't read the dictionary: {e}"))?;
    let vits = OfflineTtsVitsModelConfig {
        model: path(voices::MODEL_FILE),
        tokens: path(voices::TOKENS_FILE),
        noise_scale: config.noise_scale,
        noise_scale_w: config.noise_w,
        length_scale: config.length_scale,
        ..Default::default()
    };
    let tts = OfflineTts::create(&OfflineTtsConfig { model: OfflineTtsModelConfig { vits, num_threads: 4, ..Default::default() }, max_num_sentences: 1, ..Default::default() })
        .ok_or_else(|| format!("couldn't load {}: delete it and download it again", voice.name))?;
    Ok(Loaded { tts, config, phonemizer: Phonemizer::new(voice.lang, lexicon) })
}

pub fn synthesize(root: &Path, voice: &'static Voice, text: &str) -> Result<(Vec<f32>, u32), String> {
    let mut all = VOICES.lock().map_err(|_| "the local voice failed before")?;
    if !all.contains_key(voice.lang) {
        all.insert(voice.lang, load(root, voice)?);
    }
    let loaded = &all[voice.lang];
    let sentences: Vec<Vec<i32>> = loaded.phonemizer.phonemize(text).iter().map(|s| loaded.config.codepoints(s)).filter(|s| !s.is_empty()).collect();
    if sentences.is_empty() {
        return Err("nothing to say".into());
    }
    let config = GenerationConfig { phoneme_codepoints: Some(sentences), ..Default::default() };
    // The text isn't used with codepoints given.
    let audio = loaded.tts.generate_with_config(".", &config, None::<fn(&[f32], f32) -> bool>).ok_or("the local voice made no audio")?;
    if audio.samples().is_empty() {
        return Err("the local voice made no audio".into());
    }
    Ok((audio.samples().to_vec(), audio.sample_rate().max(1) as u32))
}

pub fn forget(lang: &str) {
    if let Ok(mut all) = VOICES.lock() {
        all.remove(lang);
    }
}
