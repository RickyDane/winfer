//! The local voices: what they are, their licences, and how they get onto this machine
//! (`<data>/voices/<voice>/`, downloaded when asked, every file checked against a pinned SHA-256).
//!
//! The models are the current files of `rhasspy/piper-voices` at a pinned revision, not the
//! sherpa-onnx `tts-models` archives: those ship espeak-ng's GPL data, and their German voice is
//! the older one finetuned from `lessac` (research-only data). Pronunciation comes from a
//! permissively licensed dictionary per language and our own rules (`phonemes.rs`).

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// One file of a voice.
#[derive(Clone, Copy, Debug)]
pub struct Asset {
    /// Its name in the voice's folder.
    pub file: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

#[derive(Debug)]
pub struct Voice {
    /// Also its folder's name.
    pub id: &'static str,
    /// "de" or "en".
    pub lang: &'static str,
    pub name: &'static str,
    /// In a line, for Settings.
    pub licence: &'static str,
    /// Stored next to the model.
    pub attribution: &'static str,
    pub assets: &'static [Asset],
}

impl Voice {
    pub fn download_size(&self) -> u64 {
        self.assets.iter().map(|a| a.size).sum()
    }
}

pub const MODEL_FILE: &str = "model.onnx";
pub const CONFIG_FILE: &str = "config.json";
pub const LEXICON_FILE: &str = "lexicon.txt";
pub const TOKENS_FILE: &str = "tokens.txt";
pub const LICENCE_FILE: &str = "LICENSE.txt";
/// Written last: the voice is complete.
const DONE_FILE: &str = "installed";

macro_rules! piper {
    ($path:literal) => {
        concat!("https://huggingface.co/rhasspy/piper-voices/resolve/7d1912925c997866f80a3948d2122926c87a6058/", $path)
    };
}

pub const VOICES: &[Voice] = &[
    Voice {
        id: "de_DE-thorsten-medium",
        lang: "de",
        name: "Thorsten (Deutsch)",
        licence: "Voice: CC0 (Thorsten-Voice, from the CC0 rdh base). Dictionary: ipa-dict, MIT.",
        attribution: "Voice de_DE-thorsten-medium (rhasspy/piper-voices)\n\
            Dataset: Thorsten-Voice, https://github.com/thorstenMueller/Thorsten-Voice — CC0 1.0\n\
            Finetuned from the nl_BE rdh base model (CC0 1.0).\n\n\
            Pronunciation dictionary: open-dict-data/ipa-dict, data/de.txt — MIT licence\n\
            https://github.com/open-dict-data/ipa-dict\n\
            Copyright (c) 2016 open-dict-data\n\n\
            Permission is hereby granted, free of charge, to any person obtaining a copy of this software and \
            associated documentation files (the \"Software\"), to deal in the Software without restriction, including \
            without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell \
            copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the \
            following conditions: The above copyright notice and this permission notice shall be included in all \
            copies or substantial portions of the Software. THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND.\n",
        assets: &[
            Asset { file: MODEL_FILE, url: piper!("de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx"), sha256: "fd270eb3d1ebf91d763f8a0f949b1b1bebdfefaea18c3aaf8577dd34536e064f", size: 63_221_984 },
            Asset { file: CONFIG_FILE, url: piper!("de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json"), sha256: "e5bb7410dcbbcc0be6f4544f6bc66612b315ab5cb3099ec44bb46d860bc7cca9", size: 6_455 },
            Asset { file: LEXICON_FILE, url: "https://raw.githubusercontent.com/open-dict-data/ipa-dict/972cd67dd5f96bc5660e28070cde26e3928abcd7/data/de.txt", sha256: "d36d11dbcc226468a22f0fb3a0794ee0ce142bf277e26e517a8bfd0de1ec2653", size: 30_726_400 },
        ],
    },
    Voice {
        id: "en_US-ljspeech-medium",
        lang: "en",
        name: "LJ Speech (English)",
        licence: "Voice: public domain (LJ Speech, trained from scratch). Dictionary: CMUdict, BSD.",
        attribution: "Voice en_US-ljspeech-medium (rhasspy/piper-voices)\n\
            Dataset: LJ Speech, https://keithito.com/LJ-Speech-Dataset/ — public domain\n\
            Trained from scratch (https://brycebeattie.com/files/tts/).\n\n\
            Pronunciation dictionary: CMUdict, https://github.com/cmusphinx/cmudict — BSD licence\n\
            Copyright (C) 1993-2015 Carnegie Mellon University. All rights reserved.\n\n\
            Redistribution and use in source and binary forms, with or without modification, are permitted provided \
            that the following conditions are met: 1. Redistributions of source code must retain the above copyright \
            notice, this list of conditions and the following disclaimer. 2. Redistributions in binary form must \
            reproduce the above copyright notice, this list of conditions and the following disclaimer in the \
            documentation and/or other materials provided with the distribution.\n\
            THIS SOFTWARE IS PROVIDED BY CARNEGIE MELLON UNIVERSITY ``AS IS'' AND ANY EXPRESSED OR IMPLIED WARRANTIES, \
            INCLUDING THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE, ARE DISCLAIMED.\n",
        assets: &[
            Asset { file: MODEL_FILE, url: piper!("en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx"), sha256: "6f52a751e2349abe7a76735eb09dc1875298c77ea2342ffd2fef79ff81b87f22", size: 63_531_379 },
            Asset { file: CONFIG_FILE, url: piper!("en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx.json"), sha256: "141d612cc0a95ed7efc1ca936b845c2364967f2e9217c5dbfcf69fc4d6c65860", size: 4_972 },
            Asset { file: LEXICON_FILE, url: "https://raw.githubusercontent.com/cmusphinx/cmudict/74790861f652b15e4ac49015a90074ad62a27690/cmudict.dict", sha256: "81917843c7f44ce2b094ac63873c2c7a4cf802040792c455ba3ca406891c3d22", size: 3_618_488 },
        ],
    },
];

/// `lang`'s ("de" or "en") voice.
pub fn for_language(lang: &str) -> &'static Voice {
    VOICES.iter().find(|v| v.lang == lang).unwrap_or(&VOICES[VOICES.len() - 1])
}

pub fn root() -> PathBuf {
    crate::backend::data_dir().join("voices")
}

/// The voice's folder. Only catalog voices have one, so nothing from outside names a path.
pub fn dir(root: &Path, voice: &Voice) -> PathBuf {
    root.join(voice.id)
}

pub fn installed(root: &Path, voice: &Voice) -> bool {
    let dir = dir(root, voice);
    [DONE_FILE, MODEL_FILE, CONFIG_FILE, LEXICON_FILE, TOKENS_FILE].iter().all(|f| dir.join(f).is_file())
}

/// What the voice takes on disk, partial downloads included.
pub fn disk_size(root: &Path, voice: &Voice) -> u64 {
    fs::read_dir(dir(root, voice)).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

pub fn delete(root: &Path, voice: &Voice) -> Result<(), String> {
    match fs::remove_dir_all(dir(root, voice)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("couldn't delete the voice: {e}")),
        _ => Ok(()),
    }
}

// ───────────────────────── downloading ─────────────────────────

/// A response to `fetch(url, from)`: `from` is where its bytes start (0 when the server ignored
/// the range).
pub struct Body {
    pub from: u64,
    pub read: Box<dyn Read>,
}

pub type Fetch<'a> = dyn Fn(&str, u64) -> Result<Body, String> + 'a;

fn sha256_of(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn part_of(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Downloads `asset` into `<dest>.part`, resuming what's there, and returns that path once its
/// hash is right (a wrong one deletes it). `progress` gets the bytes there so far.
pub fn download(asset: &Asset, dest: &Path, fetch: &Fetch, progress: &mut dyn FnMut(u64)) -> Result<PathBuf, String> {
    let part = part_of(dest);
    let mut have = fs::metadata(&part).map_or(0, |m| m.len());
    // Longer than the file can be: not ours to resume.
    if have > asset.size {
        let _ = fs::remove_file(&part);
        have = 0;
    }
    if have < asset.size {
        let body = fetch(asset.url, have)?;
        if body.from != 0 && body.from != have {
            return Err("the server resumed at the wrong place".into());
        }
        let resumed = body.from == have && have > 0;
        let mut file = OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(&part).map_err(|e| format!("couldn't write the voice: {e}"))?;
        let mut done = if resumed { have } else { 0 };
        let mut read = body.read;
        let mut buf = vec![0; 128 * 1024];
        loop {
            let n = read.read(&mut buf).map_err(|e| format!("the download broke off: {e}"))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > asset.size {
                drop(file);
                let _ = fs::remove_file(&part);
                return Err(format!("{}: more data than expected", asset.file));
            }
            file.write_all(&buf[..n]).map_err(|e| format!("couldn't write the voice: {e}"))?;
            progress(done);
        }
        if done < asset.size {
            // The part stays: the next try resumes it.
            return Err("the download broke off".into());
        }
    }
    progress(asset.size);
    if sha256_of(&part)? != asset.sha256 {
        let _ = fs::remove_file(&part);
        return Err(format!("{}: checksum mismatch, the file was thrown away", asset.file));
    }
    Ok(part)
}

/// Downloads whatever of `voice` is missing and finishes it: the model gets the metadata
/// sherpa-onnx reads, and `tokens.txt` is written from the voice's config.
pub fn install(root: &Path, voice: &Voice, fetch: &Fetch, progress: &mut dyn FnMut(u64)) -> Result<(), String> {
    let dir = dir(root, voice);
    fs::create_dir_all(&dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    let _ = fs::remove_file(dir.join(DONE_FILE));
    let mut before = 0;
    for asset in voice.assets {
        let dest = dir.join(asset.file);
        // A finished model has the metadata appended, so it no longer has the download's hash.
        let finished = if asset.file == MODEL_FILE { model_finished(&dest, asset) } else { sha256_of(&dest).is_ok_and(|h| h == asset.sha256) };
        if !finished {
            let part = download(asset, &dest, fetch, &mut |n| progress(before + n))?;
            if asset.file == MODEL_FILE {
                append_metadata(&part, &metadata(voice))?;
            }
            fs::rename(&part, &dest).map_err(|e| e.to_string())?;
        }
        before += asset.size;
        progress(before);
    }
    let config = fs::read(dir.join(CONFIG_FILE)).map_err(|e| e.to_string())?;
    let config = Config::parse(&config)?;
    fs::write(dir.join(TOKENS_FILE), config.tokens_txt()).map_err(|e| e.to_string())?;
    fs::write(dir.join(LICENCE_FILE), voice.attribution).map_err(|e| e.to_string())?;
    fs::write(dir.join(DONE_FILE), voice.id).map_err(|e| e.to_string())
}

/// The model on disk is the verified download plus our metadata.
fn model_finished(path: &Path, asset: &Asset) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if meta.len() <= asset.size {
        return false;
    }
    let Ok(file) = File::open(path) else { return false };
    let mut hash = Sha256::new();
    std::io::copy(&mut file.take(asset.size), &mut hash).is_ok() && hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() == asset.sha256
}

fn metadata(voice: &Voice) -> Vec<(&'static str, String)> {
    let (language, espeak) = if voice.lang == "de" { ("German", "de") } else { ("English", "en-us") };
    // Every catalog voice is a single-speaker 22.05 kHz Piper voice.
    vec![
        ("model_type", "vits".into()),
        ("comment", "piper".into()),
        ("language", language.into()),
        ("voice", espeak.into()),
        ("has_espeak", "0".into()),
        ("add_blank", "1".into()),
        ("n_speakers", "1".into()),
        ("sample_rate", "22050".into()),
    ]
}

/// Appends `metadata_props` (field 14 of ONNX's ModelProto) to the model: protobuf lets a message's
/// repeated fields be appended to its bytes.
fn append_metadata(model: &Path, entries: &[(&str, String)]) -> Result<(), String> {
    fn varint(mut n: usize, out: &mut Vec<u8>) {
        while n >= 0x80 {
            out.push((n & 0x7f) as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    fn field(tag: u8, bytes: &[u8], out: &mut Vec<u8>) {
        out.push(tag);
        varint(bytes.len(), out);
        out.extend_from_slice(bytes);
    }
    let mut out = Vec::new();
    for (key, value) in entries {
        let mut entry = Vec::new();
        field(0x0a, key.as_bytes(), &mut entry);
        field(0x12, value.as_bytes(), &mut entry);
        field(0x72, &entry, &mut out);
    }
    OpenOptions::new().append(true).open(model).and_then(|mut f| f.write_all(&out)).map_err(|e| format!("couldn't finish the model: {e}"))
}

// ───────────────────────── the voice's config ─────────────────────────

/// What's needed of a Piper `.onnx.json`.
#[derive(Debug)]
#[cfg_attr(not(all(feature = "local-tts", target_os = "macos")), allow(dead_code))]
pub struct Config {
    pub noise_scale: f32,
    pub noise_w: f32,
    pub length_scale: f32,
    /// The model's symbols and their ids.
    symbols: Vec<(String, i64)>,
}

/// Symbols of several characters ("aɪ") get one private-use character each: sherpa-onnx knows one
/// character per token.
const PRIVATE: u32 = 0xE000;

impl Config {
    pub fn parse(json: &[u8]) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_slice(json).map_err(|e| format!("bad voice config: {e}"))?;
        let float = |key: &str, default: f32| v["inference"][key].as_f64().map_or(default, |f| f as f32);
        let mut symbols: Vec<(String, i64)> = v["phoneme_id_map"]
            .as_object()
            .ok_or("the voice config has no phoneme_id_map")?
            .iter()
            .filter_map(|(k, ids)| Some((k.clone(), ids.get(0)?.as_i64()?)))
            .filter(|(k, _)| k == " " || (!k.is_empty() && !k.contains(char::is_whitespace)))
            .collect();
        symbols.sort_by_key(|(_, id)| *id);
        Ok(Self { noise_scale: float("noise_scale", 0.667), noise_w: float("noise_w", 0.8), length_scale: float("length_scale", 1.0), symbols })
    }

    /// Every symbol with the one character it goes by.
    fn chars(&self) -> impl Iterator<Item = (&str, char, i64)> {
        let mut private = 0;
        self.symbols.iter().filter_map(move |(symbol, id)| {
            let mut chars = symbol.chars();
            let c = match (chars.next()?, chars.next()) {
                (c, None) => c,
                _ => {
                    private += 1;
                    char::from_u32(PRIVATE + private - 1)?
                }
            };
            Some((symbol.as_str(), c, *id))
        })
    }

    pub fn tokens_txt(&self) -> String {
        self.chars().map(|(_, c, id)| format!("{c} {id}\n")).collect()
    }

    #[cfg_attr(not(all(feature = "local-tts", target_os = "macos")), allow(dead_code))]
    /// A sentence of phonemes as the codepoints the model's tokens go by (the longest symbol
    /// first; what the voice doesn't know is left out).
    pub fn codepoints(&self, phonemes: &str) -> Vec<i32> {
        let by_symbol: HashMap<&str, char> = self.chars().map(|(s, c, _)| (s, c)).collect();
        let longest = by_symbol.keys().map(|s| s.chars().count()).max().unwrap_or(1);
        let chars: Vec<char> = phonemes.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let found = (1..=longest.min(chars.len() - i)).rev().find_map(|n| by_symbol.get(chars[i..i + n].iter().collect::<String>().as_str()).map(|c| (n, *c)));
            if let Some((n, c)) = found {
                out.push(c as i32);
                i += n;
            } else {
                i += 1;
            }
        }
        out
    }
}

// ───────────────────────── downloads in the background ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Downloading { done: u64, total: u64 },
    Failed(String),
}

static DOWNLOADS: LazyLock<Mutex<HashMap<&'static str, State>>> = LazyLock::new(Mutex::default);

pub fn state(voice: &Voice) -> Option<State> {
    DOWNLOADS.lock().ok()?.get(voice.id).cloned()
}

fn set_state(voice: &'static Voice, state: Option<State>) {
    if let Ok(mut map) = DOWNLOADS.lock() {
        match state {
            Some(state) => map.insert(voice.id, state),
            None => map.remove(voice.id),
        };
    }
}

pub(super) fn http_fetch(url: &str, from: u64) -> Result<Body, String> {
    winfer_backend::net_lock::check(url, "the voice download (turn “Alles lokal” off to download)")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // A stalled body mustn't leave "downloading" forever.
        .timeout_recv_body(Some(Duration::from_secs(1800)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut request = agent.get(url);
    if from > 0 {
        request = request.header("Range", &format!("bytes={from}-"));
    }
    let res = request.call().map_err(|e| format!("couldn't download: {e}"))?;
    let from = match res.status().as_u16() {
        206 => from,
        200 => 0,
        status => return Err(format!("the download server answered {status}")),
    };
    Ok(Body { from, read: Box::new(res.into_body().into_reader()) })
}

/// Downloads `voice` on its own thread (nothing while one for it already runs).
pub fn start_download(voice: &'static Voice) {
    {
        let Ok(mut map) = DOWNLOADS.lock() else { return };
        if matches!(map.get(voice.id), Some(State::Downloading { .. })) {
            return;
        }
        map.insert(voice.id, State::Downloading { done: 0, total: voice.download_size() });
    }
    let spawned = std::thread::Builder::new().name("winfer-voice-download".into()).spawn(move || {
        let total = voice.download_size();
        let result = install(&root(), voice, &http_fetch, &mut |done| set_state(voice, Some(State::Downloading { done, total })));
        super::forget(voice.lang);
        set_state(voice, result.err().map(State::Failed));
    });
    if let Err(e) = spawned {
        set_state(voice, Some(State::Failed(e.to_string())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("winfer-voice-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const DATA: &[u8] = b"hello voice model";

    fn asset() -> Asset {
        let hash: String = Sha256::digest(DATA).iter().map(|b| format!("{b:02x}")).collect();
        Asset { file: "x.bin", url: "mem:x", sha256: Box::leak(hash.into_boxed_str()), size: DATA.len() as u64 }
    }

    fn body(from: u64, data: &'static [u8]) -> Result<Body, String> {
        Ok(Body { from, read: Box::new(data) })
    }

    #[test]
    fn a_download_with_the_wrong_hash_is_rejected_and_removed() {
        let dir = temp("hash");
        let dest = dir.join("x.bin");
        let err = download(&asset(), &dest, &|_, _| body(0, b"hello voice m0del"), &mut |_| {}).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert!(!dest.exists() && !part_of(&dest).exists());
    }

    #[test]
    fn a_partial_download_is_resumed() {
        let dir = temp("resume");
        let dest = dir.join("x.bin");
        fs::write(part_of(&dest), &DATA[..6]).unwrap();
        let asked = RefCell::new(Vec::new());
        let part = download(&asset(), &dest, &|_, from| {
            asked.borrow_mut().push(from);
            body(from, &DATA[6..])
        }, &mut |_| {})
        .unwrap();
        assert_eq!((asked.into_inner(), fs::read(part).unwrap()), (vec![6], DATA.to_vec()));
    }

    #[test]
    fn a_server_without_ranges_restarts() {
        let dir = temp("restart");
        let dest = dir.join("x.bin");
        fs::write(part_of(&dest), b"junk").unwrap();
        let part = download(&asset(), &dest, &|_, _| body(0, DATA), &mut |_| {}).unwrap();
        assert_eq!(fs::read(part).unwrap(), DATA);
        // Too long to be a part of it: from the start.
        fs::write(part_of(&dest), [0; 99]).unwrap();
        download(&asset(), &dest, &|_, from| body(from, DATA), &mut |_| {}).unwrap();
    }

    #[test]
    fn a_broken_off_download_keeps_its_part() {
        let dir = temp("broken");
        let dest = dir.join("x.bin");
        assert!(download(&asset(), &dest, &|_, _| body(0, &DATA[..5]), &mut |_| {}).is_err());
        assert_eq!(fs::read(part_of(&dest)).unwrap(), &DATA[..5]);
    }

    #[test]
    fn voices_stay_in_their_own_folders() {
        let root = Path::new("/data/voices");
        for v in VOICES {
            assert_eq!(dir(root, v).parent(), Some(root));
            assert!(v.assets.iter().all(|a| !a.file.contains(['/', '\\']) && a.sha256.len() == 64 && a.url.starts_with("https://")));
        }
        assert_eq!(for_language("de").lang, "de");
        assert_eq!(for_language("en").lang, "en");
        assert_eq!(part_of(Path::new("/a/model.onnx")), Path::new("/a/model.onnx.part"));
        let dir = temp("paths");
        assert!(!installed(&dir, &VOICES[0]));
        assert_eq!(disk_size(&dir, &VOICES[0]), 0);
        delete(&dir, &VOICES[0]).unwrap();
    }

    #[test]
    fn tokens_give_clusters_one_character() {
        let config = Config::parse(br#"{"inference":{"noise_scale":0.5},"phoneme_id_map":{" ":[3],"_":[0],"a":[1],"b":[2],"ab":[4]}}"#).unwrap();
        assert_eq!(config.noise_scale, 0.5);
        assert_eq!(config.tokens_txt(), "_ 0\na 1\nb 2\n  3\n\u{e000} 4\n");
        assert_eq!(config.codepoints("ab a?b"), [0xE000, 32, 'a' as i32, 'b' as i32]);
    }

    #[test]
    fn metadata_is_appended_as_protobuf() {
        let path = temp("meta").join("m.onnx");
        fs::write(&path, b"M").unwrap();
        append_metadata(&path, &[("a", "bc".into())]).unwrap();
        assert_eq!(fs::read(&path).unwrap(), [b'M', 0x72, 7, 0x0a, 1, b'a', 0x12, 2, b'b', b'c']);
    }
}
