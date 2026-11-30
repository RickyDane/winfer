//! Jarvis screenshots are kept at most 60 s (docs/plans/jarvis-desktop.md 4.3). Claude Code writes
//! every tool result, pictures included, into its session file, so after each turn winfer swaps
//! the pictures of the Jarvis screenshot tools, and the results of the tools that return screen
//! content as text, for a short note. Only sessions winfer started are touched, and only those
//! results: other tool results and user-attached images stay.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

use super::{Kind, parse_spec};
use crate::harness::session;

/// How long a Jarvis screenshot may stay in a session file.
pub const RETENTION: Duration = Duration::from_secs(60);
/// The Jarvis tools whose pictures are removed; Claude Code names them `mcp__winfer__<tool>`.
const TOOLS: [&str; 2] = ["computer_screenshot", "desktop_marked_picture"];
const NOTE: &str = "[screenshot removed after 60 s]";

fn is_screenshot_tool(name: &str) -> bool {
    name.strip_prefix("mcp__winfer__").is_some_and(|tool| TOOLS.contains(&tool))
}

/// The Jarvis tools whose result is screen content as text: it isn't kept at all (plan 4.3).
const TEXT_TOOLS: [&str; 3] = ["computer_ui_tree", "computer_screen_text", "observation_recent"];
const TEXT_NOTE: &str = "[screen content: not kept in the saved chat]";

fn is_screen_text_tool(name: &str) -> bool {
    name.strip_prefix("mcp__winfer__").is_some_and(|tool| TEXT_TOOLS.contains(&tool))
}

/// The ids of the calls of tools `is` accepts.
fn calls(parsed: &[Option<Value>], is: fn(&str) -> bool) -> HashSet<String> {
    parsed
        .iter()
        .flatten()
        .flat_map(blocks)
        .filter(|b| b["type"] == "tool_use" && b["name"].as_str().is_some_and(is))
        .filter_map(|b| b["id"].as_str().map(str::to_string))
        .collect()
}

/// The content blocks of a message line.
fn blocks(v: &Value) -> &[Value] {
    match v["message"]["content"].as_array() {
        Some(a) => a,
        None => &[],
    }
}

/// The lines with the Jarvis screenshot pictures and screen text replaced by a note, and how
/// many were replaced.
/// Every other line, and every line that isn't JSON, stays byte for byte.
pub fn strip_lines(text: &str) -> (String, usize) {
    let raw: Vec<&str> = text.split_inclusive('\n').collect();
    let parsed: Vec<Option<Value>> = raw.iter().map(|l| serde_json::from_str(l.trim_end_matches(&['\r', '\n'][..])).ok()).collect();
    let shots = calls(&parsed, is_screenshot_tool);
    let texts = calls(&parsed, is_screen_text_tool);
    let mut removed = 0;
    let mut out = String::with_capacity(text.len());
    for (line, value) in raw.iter().copied().zip(parsed) {
        let mut value = match value {
            Some(v) if v["type"] == "user" => v,
            _ => {
                out.push_str(line);
                continue;
            }
        };
        let n = strip_results(&mut value, &shots, &texts);
        if n == 0 {
            out.push_str(line);
            continue;
        }
        removed += n;
        out.push_str(&value.to_string());
        out.push_str(&line[line.trim_end_matches(&['\r', '\n'][..]).len()..]);
    }
    (out, removed)
}

/// Replaces the pictures in the results of the `shots` calls, and the whole results of the
/// `texts` calls, with a note — in the message and in the copy Claude Code keeps beside it
/// (`toolUseResult`). Returns how many.
fn strip_results(v: &mut Value, shots: &HashSet<String>, texts: &HashSet<String>) -> usize {
    let mut n = 0;
    let Some(content) = v["message"]["content"].as_array_mut() else { return 0 };
    let of = |b: &Value, ids: &HashSet<String>| b["type"] == "tool_result" && b["tool_use_id"].as_str().is_some_and(|id| ids.contains(id));
    let gone = json!([{ "type": "text", "text": TEXT_NOTE }]);
    let (mut text_line, mut shot_line) = (false, false);
    for result in content.iter_mut().filter(|b| of(b, texts)) {
        text_line = true;
        if result["content"] != gone {
            result["content"] = gone.clone();
            n += 1;
        }
    }
    for result in content.iter_mut().filter(|b| of(b, shots)) {
        shot_line = true;
        if let Some(parts) = result["content"].as_array_mut() {
            n += strip_pictures(parts);
        }
    }
    match v.get_mut("toolUseResult") {
        Some(copy) if text_line && *copy != gone => {
            *copy = gone;
            n += 1;
        }
        Some(Value::Array(parts)) if shot_line => n += strip_pictures(parts),
        _ => {}
    }
    n
}

/// Replaces the pictures among content blocks with the note. Returns how many.
fn strip_pictures(parts: &mut [Value]) -> usize {
    let mut n = 0;
    for part in parts.iter_mut().filter(|p| p["type"] == "image") {
        *part = json!({ "type": "text", "text": NOTE });
        n += 1;
    }
    n
}

/// Serializes the rewrites: sweeps of one file can overlap (a turn's delayed sweep and a new turn).
static REWRITE: Mutex<()> = Mutex::new(());

/// Where the new content is kept while the file is rewritten in place.
fn backup_of(path: &Path) -> PathBuf {
    path.with_extension("jsonl.shots-bak")
}

/// Writes `bytes` to `path` and syncs them to disk.
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Replaces the content of `path` in place (same inode, so an open fd or an O_APPEND writer
/// keeps appending to the same file), keeping the new content in a backup until it's written.
/// Returns false, touching nothing, when the file's length is no longer `len`: Claude Code
/// appended meanwhile, and the next sweep does it again.
fn rewrite_in_place(path: &Path, len: u64, bytes: &[u8]) -> io::Result<bool> {
    let backup = backup_of(path);
    write_synced(&backup, bytes)?;
    if std::fs::metadata(path)?.len() != len {
        let _ = std::fs::remove_file(&backup);
        return Ok(false);
    }
    let mut f = OpenOptions::new().write(true).truncate(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::remove_file(&backup)?;
    Ok(true)
}

/// Finishes a rewrite that was cut short (app quit or crash in between): when the file is still
/// a prefix of the backup, the backup's content is written back over it. A file that has grown
/// past the backup is newer than it, so the backup is just dropped.
fn recover(path: &Path) -> io::Result<()> {
    let backup = backup_of(path);
    let Ok(bytes) = std::fs::read(&backup) else { return Ok(()) };
    let Ok(current) = std::fs::read(path) else {
        return std::fs::remove_file(&backup);
    };
    if bytes.starts_with(&current) {
        let mut f = OpenOptions::new().write(true).truncate(true).open(path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    std::fs::remove_file(&backup)
}

/// Removes the Jarvis screenshot pictures from the session file at `path`, rewriting it in place
/// when there are any. Returns how many were removed. A file that changed meanwhile is left for
/// the next sweep, so lines Claude Code appends are never lost.
pub fn strip_file(path: &Path) -> io::Result<usize> {
    let _guard = REWRITE.lock().unwrap_or_else(|e| e.into_inner());
    recover(path)?;
    let len = std::fs::metadata(path)?.len();
    let text = std::fs::read_to_string(path)?;
    let (out, removed) = strip_lines(&text);
    if removed == 0 {
        return Ok(0);
    }
    Ok(if rewrite_in_place(path, len, out.as_bytes())? { removed } else { 0 })
}

/// Claude Code's session file for `session` under `config`: `projects/<folder>/<session>.jsonl`.
fn transcript_in(config: &Path, session: &str) -> Option<PathBuf> {
    if session.is_empty() || session.contains(['/', '\\']) {
        return None;
    }
    let file = format!("{session}.jsonl");
    std::fs::read_dir(config.join("projects")).ok()?.flatten().map(|d| d.path().join(&file)).find(|p| p.is_file())
}

/// Removes the screenshots from `session`'s file in the config dir of `account`. Returns how many.
pub fn sweep(account: Option<&str>, session: &str) -> usize {
    let Some(config) = crate::accounts::config_dir("claude", account) else { return 0 };
    transcript_in(&config, session).and_then(|p| strip_file(&p).ok()).unwrap_or(0)
}

/// Claude Code versions whose session-file writes were checked to land at the end of the file
/// after an in-place shrink (O_APPEND or a reopen per write): live rewrites are only done for these.
const VERIFIED_CLAUDE: [&str; 1] = ["2.1.332"];

/// Whether `claude --version` output is a verified version.
pub fn live_verified(version_output: &str) -> bool {
    version_output.split_whitespace().next().is_some_and(|v| VERIFIED_CLAUDE.contains(&v))
}

/// Whether the installed `claude` may be rewritten while a session of it is running. Checked at
/// each sweep, since the CLI can update underneath.
fn live_sweep_allowed() -> bool {
    // The same binary the harness spawns (the app's PATH, not the process's).
    let verified = crate::env::find_command("claude").is_some_and(|bin| {
        std::process::Command::new(bin)
            .arg("--version")
            .output()
            .is_ok_and(|o| live_verified(&String::from_utf8_lossy(&o.stdout)))
    });
    if !verified {
        crate::diagnostics::breadcrumb("Jarvis screenshots kept: this Claude Code version isn't verified for live rewrites; they're cleaned when the session ends.");
    }
    verified
}

/// After a turn ends: a sweep now, and another once [`RETENTION`] has passed, for pictures that
/// came in while the turn was still running. Only with a verified Claude Code version; otherwise
/// the sweep waits for [`ExitSweep`] or the next app start.
pub fn after_turn(account: Option<String>, session: String) {
    std::thread::spawn(move || {
        if live_sweep_allowed() {
            sweep(account.as_deref(), &session);
        }
        std::thread::sleep(RETENTION);
        if live_sweep_allowed() {
            sweep(account.as_deref(), &session);
        }
    });
}

/// Sweeps a session's file when dropped: the bridge's Claude Code process has exited by then, so
/// nothing else writes the file. Holds the session id that the bridge learns from Claude Code.
pub struct ExitSweep {
    account: Option<String>,
    session: std::sync::Arc<Mutex<Option<String>>>,
}

impl ExitSweep {
    pub fn new(account: Option<String>, session: std::sync::Arc<Mutex<Option<String>>>) -> Self {
        Self { account, session }
    }
}

impl Drop for ExitSweep {
    fn drop(&mut self) {
        let session = self.session.lock().ok().and_then(|s| s.clone());
        if let Some(session) = session {
            sweep(self.account.as_deref(), &session);
        }
    }
}

/// At app start: a sweep of the session files of the saved Claude Code chats.
pub fn sweep_saved() {
    std::thread::spawn(|| {
        for s in session::list() {
            if let (Kind::Claude, Some(id)) = (parse_spec(&s.model).0, s.backend_session.as_deref()) {
                sweep(s.account.as_deref(), id);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: &str = r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}"#;

    /// Lines 2 and 4 hold Jarvis screenshots; 6 a Read tool's picture; 7 a user's own picture;
    /// 8 is cut off mid-JSON.
    fn fixture() -> String {
        [
            r#"{"type":"user","message":{"role":"user","content":"look at my screen"}}"#.to_string(),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"mcp__winfer__computer_screenshot","input":{}}]}}"#.to_string(),
            format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":[{{"type":"text","text":"Screen 1"}},{PICTURE}]}}]}}}}"#),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"mcp__winfer__desktop_marked_picture","input":{}}]}}"#.to_string(),
            format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t2","content":[{PICTURE}]}}]}}}}"#),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t3","name":"Read","input":{}}]}}"#.to_string(),
            format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t3","content":[{PICTURE}]}}]}}}}"#),
            format!(r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"text","text":"what is this?"}},{PICTURE}]}}}}"#),
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"image""#.to_string(),
            String::new(),
        ]
        .join("\n")
    }

    #[test]
    fn removes_only_the_jarvis_pictures() {
        let text = fixture();
        let (out, removed) = strip_lines(&text);
        assert_eq!(removed, 2);
        let out_lines: Vec<&str> = out.split_inclusive('\n').collect();
        let raw: Vec<&str> = text.split_inclusive('\n').collect();
        assert_eq!(out_lines.len(), raw.len());
        // Untouched lines stay byte for byte, the malformed one included.
        for (n, (a, b)) in raw.iter().zip(&out_lines).enumerate() {
            if n != 2 && n != 4 {
                assert_eq!(a, b, "line {n}");
            }
        }
        let v: Vec<Value> = out_lines.iter().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let parts = |i: usize| v[i]["message"]["content"][0]["content"].as_array().cloned().unwrap_or_default();
        assert_eq!(parts(2)[0]["text"], "Screen 1");
        assert_eq!(parts(2)[1], json!({ "type": "text", "text": NOTE }));
        assert_eq!(parts(4)[0], json!({ "type": "text", "text": NOTE }));
        // The Read tool's picture and the user's own picture stay.
        assert_eq!(parts(6)[0]["type"], "image");
        assert_eq!(v[7]["message"]["content"][1]["type"], "image");
        assert_eq!(v[7]["message"]["content"][0]["text"], "what is this?");
    }

    #[test]
    fn the_copy_beside_the_message_goes_too() {
        let text = [
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"mcp__winfer__computer_screenshot","input":{}}]}}"#.to_string(),
            format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"a","content":[{PICTURE}]}}]}},"toolUseResult":[{PICTURE}]}}"#),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"mcp__winfer__computer_ui_tree","input":{}}]}}"#.to_string(),
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":"tree secret"}]},"toolUseResult":"tree secret"}"#.to_string(),
        ]
        .join("\n");
        let (out, removed) = strip_lines(&text);
        assert_eq!(removed, 4);
        assert!(!out.contains("AAAA") && !out.contains("tree secret"), "{out}");
        assert_eq!(strip_lines(&out), (out.clone(), 0));
    }

    #[test]
    fn screen_text_is_not_kept() {
        let text = [
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"mcp__winfer__computer_screen_text","input":{}},{"type":"tool_use","id":"b","name":"mcp__winfer__observation_recent","input":{}},{"type":"tool_use","id":"c","name":"mcp__winfer__list_panes","input":{}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"on screen: secret"},{"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":"Mail: private subject"}]},{"type":"tool_result","tool_use_id":"c","content":"2 panes"}]}}"#,
        ]
        .join("\n");
        let (out, removed) = strip_lines(&text);
        assert_eq!(removed, 2);
        assert!(!out.contains("secret") && !out.contains("private subject") && out.contains("2 panes"), "{out}");
        assert_eq!(strip_lines(&out), (out.clone(), 0));
    }

    #[test]
    fn stripping_again_changes_nothing() {
        let (out, _) = strip_lines(&fixture());
        assert_eq!(strip_lines(&out), (out.clone(), 0));
    }

    #[test]
    fn only_winfers_screenshot_tools_count() {
        assert!(is_screenshot_tool("mcp__winfer__computer_screenshot"));
        assert!(is_screenshot_tool("mcp__winfer__desktop_marked_picture"));
        assert!(!is_screenshot_tool("mcp__winfer__computer_ui_tree"));
        assert!(!is_screenshot_tool("mcp__winfer-browser__computer_screenshot"));
        assert!(!is_screenshot_tool("Read"));
    }

    #[test]
    fn strip_file_rewrites_in_place_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("winfer-shots-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        std::fs::write(&path, fixture()).unwrap();
        assert_eq!(strip_file(&path).unwrap(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), strip_lines(&fixture()).0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(strip_file(&path).unwrap(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn finds_the_session_file_in_the_projects_folder() {
        let config = std::env::temp_dir().join(format!("winfer-shots-cfg-{}", rand::random::<u64>()));
        let folder = config.join("projects").join("-Users-me-app");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("abc.jsonl"), "").unwrap();
        assert_eq!(transcript_in(&config, "abc"), Some(folder.join("abc.jsonl")));
        assert_eq!(transcript_in(&config, "missing"), None);
        assert_eq!(transcript_in(&config, "../abc"), None);
        let _ = std::fs::remove_dir_all(config);
    }

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("winfer-shots-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const LATER: &str = r#"{"type":"user","message":{"role":"user","content":"later"}}"#;

    #[test]
    fn strip_file_keeps_the_inode() {
        use std::os::unix::fs::MetadataExt;
        let dir = scratch();
        let path = dir.join("s.jsonl");
        std::fs::write(&path, fixture()).unwrap();
        let before = std::fs::metadata(&path).unwrap().ino();
        assert_eq!(strip_file(&path).unwrap(), 2);
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Claude Code's writes (O_APPEND, or a reopen per write) land at the end after a shorter rewrite.
    #[test]
    fn an_append_writer_stays_valid_after_a_shorter_rewrite() {
        let dir = scratch();
        let path = dir.join("s.jsonl");
        std::fs::write(&path, fixture()).unwrap();
        let mut writer = OpenOptions::new().append(true).open(&path).unwrap();
        assert_eq!(strip_file(&path).unwrap(), 2);
        writer.write_all(format!("{LATER}\n").as_bytes()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains('\0'));
        assert_eq!(text, format!("{}{LATER}\n", strip_lines(&fixture()).0));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A writer with its own file offset writes at the old end after a shorter rewrite: NUL gap.
    /// This is why the in-place rewrite is only done for verified Claude Code versions.
    #[test]
    fn a_plain_offset_writer_corrupts_after_a_shorter_rewrite() {
        let dir = scratch();
        let path = dir.join("s.jsonl");
        let mut writer = File::create(&path).unwrap();
        writer.write_all(fixture().as_bytes()).unwrap();
        assert_eq!(strip_file(&path).unwrap(), 2);
        writer.write_all(format!("{LATER}\n").as_bytes()).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert!(data.contains(&0), "the write lands at the old offset");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_verified_claude_versions_get_live_rewrites() {
        assert!(live_verified("2.1.332 (Claude Code)\n"));
        assert!(!live_verified("2.1.333 (Claude Code)\n"));
        assert!(!live_verified(""));
    }

    #[test]
    fn an_interrupted_rewrite_is_finished_from_its_backup() {
        let dir = scratch();
        let path = dir.join("s.jsonl");
        std::fs::write(&path, "line1\n").unwrap();
        std::fs::write(backup_of(&path), "line1\nline2\n").unwrap();
        recover(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "line1\nline2\n");
        assert!(!backup_of(&path).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_grown_past_its_backup_keeps_its_content() {
        let dir = scratch();
        let path = dir.join("s.jsonl");
        std::fs::write(&path, "line1\nline2\nline3\n").unwrap();
        std::fs::write(backup_of(&path), "line1\n").unwrap();
        recover(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "line1\nline2\nline3\n");
        assert!(!backup_of(&path).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn retention_is_sixty_seconds() {
        assert_eq!(RETENTION, Duration::from_secs(60));
    }
}
