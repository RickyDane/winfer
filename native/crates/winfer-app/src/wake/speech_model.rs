//! The speech model transcripts are made with on Windows and Linux (macOS has its own recognizer):
//! NVIDIA's Parakeet v3, which hears 25 European languages and finds out which by itself. The user
//! downloads it from the Transcripts page; the files are pinned by hash like the local voices.

use crate::local_voice::voices::{Asset, Fetch, State, download, http_fetch};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const NAME: &str = "Parakeet v3";
pub const LANGUAGES: &str = "German, English and 23 other European languages";
pub const LICENCE: &str = "CC BY 4.0";
pub const ATTRIBUTION: &str = "Parakeet TDT 0.6B v3 by NVIDIA, https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3 — CC BY 4.0, \
    https://creativecommons.org/licenses/by/4.0/\n\
    Changed: converted to ONNX and quantized to 8 bits by the sherpa-onnx project, \
    https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8\n";

const DIR: &str = "parakeet-tdt-0.6b-v3-int8";
const DONE_FILE: &str = "done";
pub const ENCODER: &str = "encoder.int8.onnx";
pub const DECODER: &str = "decoder.int8.onnx";
pub const JOINER: &str = "joiner.int8.onnx";
pub const TOKENS: &str = "tokens.txt";

macro_rules! file {
    ($name:literal) => {
        concat!("https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/1b9656b62082e659d631466eedad15e7fa75b2e0/", $name)
    };
}

const ASSETS: &[Asset] = &[
    Asset { file: TOKENS, url: file!("tokens.txt"), sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d", size: 93_939 },
    Asset { file: JOINER, url: file!("joiner.int8.onnx"), sha256: "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98", size: 6_355_277 },
    Asset { file: DECODER, url: file!("decoder.int8.onnx"), sha256: "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5", size: 11_845_274 },
    Asset { file: ENCODER, url: file!("encoder.int8.onnx"), sha256: "75746d7d8c3c386eb12e4a853f97bc821c577f2635aba078777ed3466c5dfd2f", size: 653_312_901 },
];

pub fn dir() -> PathBuf {
    crate::backend::data_dir().join("speech").join(DIR)
}

pub fn size() -> u64 {
    ASSETS.iter().map(|a| a.size).sum()
}

fn complete(dir: &Path, assets: &[Asset]) -> bool {
    dir.join(DONE_FILE).is_file() && assets.iter().all(|a| fs::metadata(dir.join(a.file)).is_ok_and(|m| m.len() == a.size))
}

pub fn installed() -> bool {
    complete(&dir(), ASSETS)
}

/// A download that broke off left something to go on from.
pub fn started() -> bool {
    fs::read_dir(dir()).is_ok_and(|mut d| d.next().is_some())
}

/// Every file arrives checked and is only then given its name, so one with the right size is done.
fn install(dir: &Path, assets: &[Asset], fetch: &Fetch, progress: &mut dyn FnMut(u64)) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    let mut before = 0;
    for asset in assets {
        let dest = dir.join(asset.file);
        if !fs::metadata(&dest).is_ok_and(|m| m.len() == asset.size) {
            let part = download(asset, &dest, fetch, &mut |n| progress(before + n))?;
            fs::rename(&part, &dest).map_err(|e| e.to_string())?;
        }
        before += asset.size;
        progress(before);
    }
    fs::write(dir.join("LICENCE.txt"), ATTRIBUTION).map_err(|e| e.to_string())?;
    fs::write(dir.join(DONE_FILE), DIR).map_err(|e| e.to_string())
}

pub fn delete() -> Result<(), String> {
    match fs::remove_dir_all(dir()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("couldn't delete the speech model: {e}")),
        _ => Ok(()),
    }
}

static DOWNLOAD: Mutex<Option<State>> = Mutex::new(None);

pub fn state() -> Option<State> {
    DOWNLOAD.lock().ok()?.clone()
}

pub fn downloading() -> bool {
    matches!(state(), Some(State::Downloading { .. }))
}

fn set_state(state: Option<State>) {
    if let Ok(mut s) = DOWNLOAD.lock() {
        *s = state;
    }
}

/// Downloads it on a thread of its own (nothing while that already runs).
pub fn start_download() {
    {
        let Ok(mut s) = DOWNLOAD.lock() else { return };
        if matches!(*s, Some(State::Downloading { .. })) {
            return;
        }
        *s = Some(State::Downloading { done: 0, total: size() });
    }
    let spawned = std::thread::Builder::new().name("winfer-speech-download".into()).spawn(|| {
        let total = size();
        let result = install(&dir(), ASSETS, &http_fetch, &mut |done| set_state(Some(State::Downloading { done, total })));
        set_state(result.err().map(State::Failed));
    });
    if let Err(e) = spawned {
        set_state(Some(State::Failed(e.to_string())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_voice::voices::Body;

    #[test]
    fn a_broken_off_install_goes_on_and_only_a_whole_one_counts() {
        let dir = std::env::temp_dir().join(format!("winfer-speech-model-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let assets = [
            Asset { file: "a", url: "mem:a", sha256: "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb", size: 1 },
            Asset { file: "b", url: "mem:b", sha256: "3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d", size: 1 },
        ];
        let half = |url: &str, _: u64| if url == "mem:a" { Ok(Body { from: 0, read: Box::new(&b"a"[..]) }) } else { Err("offline".to_string()) };
        assert_eq!(install(&dir, &assets, &half, &mut |_| {}), Err("offline".into()));
        assert!(!complete(&dir, &assets));

        // The first file isn't fetched again.
        let rest = |url: &str, _: u64| if url == "mem:b" { Ok(Body { from: 0, read: Box::new(&b"b"[..]) }) } else { Err("again".to_string()) };
        let mut last = 0;
        assert_eq!(install(&dir, &assets, &rest, &mut |n| last = n), Ok(()));
        assert_eq!(last, 2);
        assert!(complete(&dir, &assets));
        fs::write(dir.join("a"), "").unwrap();
        assert!(!complete(&dir, &assets));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The real files from the real server into WINFER_SPEECH_MODEL, with the connection lost in
    /// the middle of the big one. A `.part` from a run that was killed is gone on with too.
    #[test]
    #[ignore = "downloads 672 MB"]
    fn the_real_model_downloads_after_an_interruption() {
        struct Cut(Box<dyn std::io::Read>, usize);
        impl std::io::Read for Cut {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1 = self.1.checked_sub(n).ok_or_else(|| std::io::Error::other("connection lost"))?;
                Ok(n)
            }
        }
        let dir = PathBuf::from(std::env::var("WINFER_SPEECH_MODEL").unwrap());
        let cut = |url: &str, from: u64| {
            let body = http_fetch(url, from)?;
            println!("{} from {from}, the server from {}", url.rsplit('/').next().unwrap(), body.from);
            Ok(if url.contains("encoder") { Body { from: body.from, read: Box::new(Cut(Box::new(body.read), 60_000_000)) } } else { body })
        };
        let err = install(&dir, ASSETS, &cut, &mut |_| {}).unwrap_err();
        assert!(err.contains("connection lost"), "{err}");
        assert!(!complete(&dir, ASSETS));

        let resumed = |url: &str, from: u64| {
            let body = http_fetch(url, from)?;
            println!("{} from {from}, the server from {}", url.rsplit('/').next().unwrap(), body.from);
            assert!(url.contains("encoder") && from > 0 && body.from == from);
            Ok(body)
        };
        let mut last = 0;
        assert_eq!(install(&dir, ASSETS, &resumed, &mut |n| last = n), Ok(()));
        assert_eq!(last, size());
        assert!(complete(&dir, ASSETS));
    }
}
