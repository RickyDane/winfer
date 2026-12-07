//! Saving a paired machine's file locally: `file.call "read_bytes"` in ranges (any file type,
//! any size), written to a `.download` file beside the target and renamed into place at the end.

use base64::Engine as _;
use serde_json::{Value, json};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// One range read: within a paired machine's per-call cap and well inside its timeout.
pub const CHUNK: u64 = 4 * 1024 * 1024;

/// One `read_bytes` reply.
#[derive(Debug, PartialEq)]
pub struct Chunk {
    pub data: Vec<u8>,
    /// Total size of the file.
    pub size: u64,
    pub modified: u64,
    /// False when the machine ignored the range (older winfer): `data` is then the whole file.
    pub ranged: bool,
}

pub fn parse_chunk(v: &Value) -> Result<Chunk, String> {
    let data = base64::engine::general_purpose::STANDARD
        .decode(v["data"].as_str().ok_or("No data in the reply")?)
        .map_err(|e| format!("Bad data in the reply: {e}"))?;
    Ok(Chunk { size: v["size"].as_u64().unwrap_or(data.len() as u64), modified: v["modified"].as_u64().unwrap_or(0), ranged: v.get("offset").is_some(), data })
}

/// Where a file is written while it downloads.
pub fn partial_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".download");
    dest.with_file_name(name)
}

/// Reads the whole file through `read(offset, len)` into `out`, reporting `(done, total)`.
/// Stops when `cancel` is set, and fails when the file changes partway through.
pub async fn fetch<F, Fut>(mut read: F, out: &mut impl Write, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<u64, String>
where
    F: FnMut(u64, u64) -> Fut,
    Fut: Future<Output = Result<Chunk, String>>,
{
    let mut offset = 0u64;
    let mut stamp: Option<(u64, u64)> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let chunk = read(offset, CHUNK).await?;
        if !chunk.ranged {
            out.write_all(&chunk.data).map_err(|e| e.to_string())?;
            let n = chunk.data.len() as u64;
            progress(n, n);
            return Ok(n);
        }
        match stamp {
            None => stamp = Some((chunk.size, chunk.modified)),
            Some(s) if s != (chunk.size, chunk.modified) => return Err("The file changed while downloading".into()),
            Some(_) => {}
        }
        if chunk.data.is_empty() && offset < chunk.size {
            return Err("The file got shorter while downloading".into());
        }
        out.write_all(&chunk.data).map_err(|e| e.to_string())?;
        offset += chunk.data.len() as u64;
        progress(offset, chunk.size);
        if offset >= chunk.size {
            return Ok(offset);
        }
    }
}

/// Downloads `path` from `peer` to `dest` (overwrites it on success).
pub async fn download_remote(peer: String, path: String, dest: PathBuf, cancel: Arc<AtomicBool>, progress: impl FnMut(u64, u64)) -> Result<u64, String> {
    let part = partial_path(&dest);
    let mut file = std::io::BufWriter::new(std::fs::File::create(&part).map_err(|e| format!("Can't write {}: {e}", part.display()))?);
    let read = |offset: u64, len: u64| {
        let (peer, path) = (peer.clone(), path.clone());
        async move {
            let v = winfer_core::connect_files::call(&peer, "read_bytes", json!({ "path": path, "offset": offset, "len": len })).await?;
            parse_chunk(&v)
        }
    };
    let res = fetch(read, &mut file, &cancel, progress).await;
    let res = res.and_then(|n| file.flush().map(|_| n).map_err(|e| e.to_string()));
    drop(file);
    match res {
        Ok(n) => {
            std::fs::rename(&part, &dest).map_err(|e| format!("Can't save {}: {e}", dest.display()))?;
            Ok(n)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(file: Vec<u8>, ranged: bool) -> impl FnMut(u64, u64) -> std::future::Ready<Result<Chunk, String>> {
        move |offset, len| {
            let size = file.len() as u64;
            let data = if ranged { file[offset.min(size) as usize..(offset + len).min(size) as usize].to_vec() } else { file.clone() };
            std::future::ready(Ok(Chunk { data, size, modified: 7, ranged }))
        }
    }

    fn run(read: impl FnMut(u64, u64) -> std::future::Ready<Result<Chunk, String>>) -> (Result<u64, String>, Vec<u8>, Vec<(u64, u64)>) {
        let mut out = Vec::new();
        let mut seen = Vec::new();
        let res = tauri::async_runtime::block_on(fetch(read, &mut out, &AtomicBool::new(false), |d, t| seen.push((d, t))));
        (res, out, seen)
    }

    #[test]
    fn downloads_in_chunks() {
        let file: Vec<u8> = (0..(CHUNK * 2 + 10)).map(|i| (i % 251) as u8).collect();
        let (res, out, seen) = run(fake(file.clone(), true));
        assert_eq!(res, Ok(file.len() as u64));
        assert_eq!(out, file);
        let total = file.len() as u64;
        assert_eq!(seen, [(CHUNK, total), (CHUNK * 2, total), (total, total)]);
    }

    #[test]
    fn handles_empty_files_and_old_machines() {
        let (res, out, _) = run(fake(Vec::new(), true));
        assert_eq!((res, out.len()), (Ok(0), 0));
        let (res, out, seen) = run(fake(b"binary\0data".to_vec(), false));
        assert_eq!((res, out.as_slice(), seen), (Ok(11), &b"binary\0data"[..], vec![(11, 11)]));
    }

    #[test]
    fn fails_when_the_file_changes_or_on_cancel() {
        let mut calls = 0;
        let read = move |offset: u64, len: u64| {
            calls += 1;
            let size = CHUNK * 2;
            let data = vec![0u8; len.min(size - offset) as usize];
            std::future::ready(Ok(Chunk { data, size, modified: calls, ranged: true }))
        };
        assert_eq!(run(read).0, Err("The file changed while downloading".into()));
        let mut out = Vec::new();
        let res = tauri::async_runtime::block_on(fetch(fake(vec![1; 10], true), &mut out, &AtomicBool::new(true), |_, _| {}));
        assert_eq!(res, Err("Cancelled".into()));
    }

    #[test]
    fn parses_replies() {
        let c = parse_chunk(&json!({ "data": "aGk=", "offset": 0, "size": 2, "modified": 5 })).unwrap();
        assert_eq!(c, Chunk { data: b"hi".to_vec(), size: 2, modified: 5, ranged: true });
        assert!(!parse_chunk(&json!({ "data": "aGk=", "size": 2 })).unwrap().ranged);
        assert!(parse_chunk(&json!({})).is_err());
        assert_eq!(partial_path(Path::new("/d/a.zip")), Path::new("/d/a.zip.download"));
    }
}
