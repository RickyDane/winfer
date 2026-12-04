//! Files another device sends to this machine for a chat: a paired machine attaching files to a
//! session that runs here (Winfer Connect `file.call` op `upload`), or a phone attaching files
//! (`upload` on the mobile protocol). They arrive in chunks and land in their own folder,
//! `<user cache>/winfer/uploads/<key>/<name>`; the sender then refers to them by that path (a
//! machine) or by key and name (a phone).
//!
//! A supplied name is never trusted as a path: only its last component is kept, cleaned of
//! anything a file system could read as a separator, a drive or a device.

use base64::Engine as _;
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Biggest file a device may send (each file of a message on its own).
pub const MAX_FILE: u64 = 100 * 1024 * 1024;
/// Biggest chunk one request may carry (decoded).
pub const MAX_CHUNK: usize = 4 * 1024 * 1024;
/// Uploads older than this are removed when the next one starts.
const KEEP: Duration = Duration::from_secs(3 * 24 * 3600);
/// Longest file name kept (in characters).
const MAX_NAME: usize = 120;

/// Where uploads go on this machine: the user's own cache folder, not the temp folder (on Linux
/// that's the shared `/tmp`, where another user could plant the folder or a link to read the files
/// or have [`sweep`] clear someone else's).
pub fn root() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("winfer").join("uploads")
}

/// Creates the folder of one upload under [`root`], which only this user may open.
fn make_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let root = root();
    std::fs::create_dir_all(&root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::create_dir_all(dir)
}

/// A fresh upload key (one per file).
pub fn new_key() -> String {
    format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>())
}

/// "Spec.zip is too big to send (120 MB; the limit is 100 MB)."
pub fn too_big(name: &str, size: u64) -> String {
    format!("{name} is too big to send ({} MB; the limit is {} MB).", size.div_ceil(1024 * 1024), MAX_FILE / 1024 / 1024)
}

fn check_key(key: &str) -> Result<&str, String> {
    let ok = (8..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok { Ok(key) } else { Err("Bad upload key.".into()) }
}

/// A file name safe on any file system: the last component of whatever was sent (Windows or POSIX
/// separators), letters (any script), digits, spaces and `.-_()+,[]` kept, the rest `_`; no
/// leading or trailing dots and spaces, no Windows device names, at most 120 characters (the
/// extension kept).
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mapped: String = last.chars().map(|c| if c.is_alphanumeric() || " .-_()+,[]".contains(c) { c } else { '_' }).collect();
    let mut clean = mapped.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    if clean.chars().count() > MAX_NAME {
        let (stem, ext) = match clean.rfind('.') {
            Some(i) if clean.len() - i <= 16 => (clean[..i].to_string(), clean[i..].to_string()),
            _ => (clean.clone(), String::new()),
        };
        let keep = MAX_NAME - ext.chars().count();
        clean = stem.chars().take(keep).collect::<String>().trim_end().to_string() + &ext;
    }
    if clean.is_empty() || !clean.chars().any(|c| c.is_alphanumeric()) {
        return "attachment".into();
    }
    let stem = clean.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if device { format!("_{clean}") } else { clean }
}

/// Where the upload `key` of a file sent as `name` is (or goes).
pub fn path_of(key: &str, name: &str) -> Result<PathBuf, String> {
    Ok(root().join(check_key(key)?).join(safe_name(name)))
}

/// Writes one chunk of the upload `key`: `data` at `offset` of a file of `size` bytes. A chunk at
/// offset 0 starts it over; a repeated chunk (its answer got lost) is written again. Once `last`
/// came and all `size` bytes are in, the file is in place and its path is returned.
pub fn write_chunk(key: &str, name: &str, offset: u64, size: u64, data: &[u8], last: bool) -> Result<Option<PathBuf>, String> {
    let shown = safe_name(name);
    if size > MAX_FILE {
        return Err(too_big(&shown, size));
    }
    if data.len() > MAX_CHUNK {
        return Err("Upload chunk too big.".into());
    }
    let end = offset.checked_add(data.len() as u64).filter(|end| *end <= size).ok_or_else(|| format!("{shown} came in bigger than announced."))?;
    let dest = path_of(key, name)?;
    let dir = dest.parent().ok_or("Bad upload path.")?.to_path_buf();
    let part = dir.join(format!("{shown}.part"));
    let io = |e: std::io::Error| format!("Couldn't save {shown} here: {e}");
    let mut file = if offset == 0 {
        sweep();
        make_dir(&dir).map_err(io)?;
        OpenOptions::new().create(true).write(true).truncate(true).open(&part).map_err(io)?
    } else {
        let file = OpenOptions::new().write(true).open(&part).map_err(|_| format!("The upload of {shown} was interrupted; send it again."))?;
        let have = file.metadata().map_err(io)?.len();
        if offset > have {
            return Err(format!("The upload of {shown} lost a piece; send it again."));
        }
        file.set_len(offset).map_err(io)?;
        file
    };
    file.seek(SeekFrom::Start(offset)).map_err(io)?;
    file.write_all(data).map_err(io)?;
    if !last {
        return Ok(None);
    }
    file.flush().map_err(io)?;
    drop(file);
    if end != size {
        let _ = std::fs::remove_file(&part);
        return Err(format!("The upload of {shown} ended early; send it again."));
    }
    std::fs::rename(&part, &dest).map_err(io)?;
    Ok(Some(dest))
}

/// One upload request (`{key, name, offset, size, data: base64, last}`) → `{received, path?}`.
pub fn handle(msg: &Value) -> Result<Value, String> {
    let key = msg["key"].as_str().unwrap_or_default();
    let name = msg["name"].as_str().unwrap_or_default();
    let offset = msg["offset"].as_u64().unwrap_or(0);
    let size = msg["size"].as_u64().ok_or("Upload size missing.")?;
    let data = msg["data"].as_str().unwrap_or_default();
    // Refused before decoding: a sender may not make this machine hold more than a chunk.
    if data.len() > MAX_CHUNK.div_ceil(3) * 4 {
        return Err("Upload chunk too big.".into());
    }
    let data = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "Upload data isn't base64.".to_string())?;
    let done = write_chunk(key, name, offset, size, &data, msg["last"] == true)?;
    let mut answer = json!({ "received": offset + data.len() as u64 });
    if let Some(path) = done {
        answer["path"] = json!(path.to_string_lossy());
    }
    Ok(answer)
}

/// An uploaded file by its key and the name it was sent as; an error when it isn't all here.
pub fn resolve(key: &str, name: &str) -> Result<PathBuf, String> {
    let path = path_of(key, name)?;
    if path.is_file() { Ok(path) } else { Err(format!("{} didn't arrive here; send it again.", safe_name(name))) }
}

/// `text` with each file as an `@"path"` mention on its own line (the way `winfer code` attaches
/// files to a message; agents in a terminal read them as paths).
pub fn mention_text(text: &str, paths: &[PathBuf]) -> String {
    let mut out = text.trim_end().to_string();
    for path in paths {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("@\"{}\"", path.to_string_lossy().replace('"', "\\\"")));
    }
    out
}

/// `text` with the phone's uploads (`files: [{key, name}]`, may be absent) as mentions.
pub fn mention_files(text: &str, files: &Value) -> Result<String, String> {
    let paths = files.as_array().into_iter().flatten().map(|f| resolve(f["key"].as_str().unwrap_or_default(), f["name"].as_str().unwrap_or_default())).collect::<Result<Vec<_>, _>>()?;
    Ok(mention_text(text, &paths))
}

/// Removes uploads older than [`KEEP`].
fn sweep() {
    let Ok(dirs) = std::fs::read_dir(root()) else { return };
    let now = SystemTime::now();
    for dir in dirs.flatten() {
        let old = dir.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > KEEP);
        if old {
            let _ = std::fs::remove_dir_all(dir.path());
        }
    }
}

#[cfg(test)]
fn is_inside(path: &std::path::Path) -> bool {
    path.starts_with(root())
}

/// The Tauri app answering a phone's `upload` (`mobile.ts`).
#[tauri::command]
pub async fn upload_chunk(args: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || handle(&args)).await.map_err(|e| e.to_string())?
}

/// The Tauri app sending a phone's message with its uploads (`mobile.ts`).
#[tauri::command]
pub fn upload_mentions(text: String, files: Value) -> Result<String, String> {
    mention_files(&text, &files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(data: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(data)
    }

    #[test]
    fn names_are_never_paths() {
        assert_eq!(safe_name(r"C:\Users\x\OneDrive\Docs\Spec.zip"), "Spec.zip");
        assert_eq!(safe_name("/home/u/Spec v2.zip"), "Spec v2.zip");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(r"..\..\Windows\win.ini"), "win.ini");
        assert_eq!(safe_name(".."), "attachment");
        assert_eq!(safe_name("..."), "attachment");
        assert_eq!(safe_name(""), "attachment");
        assert_eq!(safe_name("C:"), "C_");
        assert_eq!(safe_name(".env"), "env");
        assert_eq!(safe_name("trailing. . "), "trailing");
        assert_eq!(safe_name("a\0b:c*?.txt"), "a_b_c__.txt");
        assert_eq!(safe_name("Résumé – final 日本.pdf"), "Résumé _ final 日本.pdf");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("console.log"), "console.log");
        let long = format!("{}.tar.gz", "x".repeat(300));
        let cut = safe_name(&long);
        assert_eq!(cut.chars().count(), MAX_NAME);
        assert!(cut.ends_with(".gz"));
    }

    #[test]
    fn keys_are_checked() {
        assert!(path_of("../../etc", "a").is_err());
        assert!(path_of("short", "a").is_err());
        assert!(path_of(r"abcdefgh\..", "a").is_err());
        let key = new_key();
        assert!(is_inside(&path_of(&key, "../x").unwrap()));
    }

    #[test]
    fn chunks_assemble_into_the_file() {
        let key = new_key();
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let size = data.len() as u64;
        let mut offset = 0;
        let mut path = None;
        for chunk in data.chunks(3000) {
            let last = offset + chunk.len() as u64 == size;
            let answer = handle(&json!({ "key": key, "name": r"C:\a\Spec 1.zip", "offset": offset, "size": size, "data": b64(chunk), "last": last })).unwrap();
            offset += chunk.len() as u64;
            assert_eq!(answer["received"], offset);
            if last {
                path = answer["path"].as_str().map(PathBuf::from);
            } else {
                assert!(answer["path"].is_null());
            }
        }
        let path = path.unwrap();
        assert!(is_inside(&path));
        assert_eq!(path.file_name().unwrap(), "Spec 1.zip");
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert_eq!(resolve(&key, r"C:\a\Spec 1.zip").unwrap(), path);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn repeated_chunks_are_fine_but_gaps_and_overruns_fail() {
        let key = new_key();
        write_chunk(&key, "a.bin", 0, 6, b"abc", false).unwrap();
        // The answer got lost and the same chunk comes again.
        write_chunk(&key, "a.bin", 0, 6, b"abc", false).unwrap();
        assert!(write_chunk(&key, "a.bin", 5, 6, b"f", true).unwrap_err().contains("lost a piece"));
        assert!(write_chunk(&key, "a.bin", 3, 6, b"defg", true).unwrap_err().contains("bigger"));
        // Ending short leaves nothing behind.
        assert!(write_chunk(&key, "a.bin", 3, 6, b"de", true).unwrap_err().contains("ended early"));
        assert!(resolve(&key, "a.bin").is_err());
        let path = write_chunk(&key, "a.bin", 0, 3, b"xyz", true).unwrap().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"xyz");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn hostile_offsets_and_chunks_are_refused() {
        let key = new_key();
        let err = write_chunk(&key, "a.bin", u64::MAX, 6, b"abc", true).unwrap_err();
        assert!(err.contains("bigger"), "{err}");
        let huge = b64(&vec![0u8; MAX_CHUNK + 3]);
        let err = handle(&json!({ "key": key, "name": "a.bin", "offset": 0, "size": MAX_FILE, "data": huge, "last": false })).unwrap_err();
        assert_eq!(err, "Upload chunk too big.");
        assert!(!root().join(&key).exists());
    }

    #[cfg(unix)]
    #[test]
    fn uploads_are_private_to_this_user() {
        use std::os::unix::fs::PermissionsExt;
        let path = write_chunk(&new_key(), "p.txt", 0, 1, b"x", true).unwrap().unwrap();
        assert_eq!(std::fs::metadata(root()).unwrap().permissions().mode() & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn size_limit_is_clear() {
        let err = write_chunk(&new_key(), "big.iso", 0, MAX_FILE + 1, b"", false).unwrap_err();
        assert_eq!(err, "big.iso is too big to send (101 MB; the limit is 100 MB).");
    }

    #[test]
    fn mentions_quote_paths() {
        let paths = [PathBuf::from("/tmp/up/a b.zip"), PathBuf::from(r#"C:\Temp\say "hi".txt"#)];
        assert_eq!(mention_text("look ", &paths), "look\n@\"/tmp/up/a b.zip\"\n@\"C:\\Temp\\say \\\"hi\\\".txt\"");
        assert_eq!(mention_text("", &paths[..1]), "@\"/tmp/up/a b.zip\"");
        let missing = mention_files("x", &json!([{ "key": new_key(), "name": "gone.txt" }])).unwrap_err();
        assert!(missing.contains("gone.txt didn't arrive"));
    }
}
