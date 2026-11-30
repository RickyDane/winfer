//! Jarvis screenshots are kept at most 60 s (docs/plans/jarvis-desktop.md 4.3). Claude Code writes
//! every tool result, pictures included, into its session file, so after each turn winfer swaps
//! the pictures of the Jarvis screenshot tools for a short note. Only sessions winfer started are
//! touched, and only those pictures: other tool results and user-attached images stay.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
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

/// The content blocks of a message line.
fn blocks(v: &Value) -> &[Value] {
    match v["message"]["content"].as_array() {
        Some(a) => a,
        None => &[],
    }
}

/// The lines with the Jarvis screenshot pictures replaced by a note, and how many were replaced.
/// Every other line, and every line that isn't JSON, stays byte for byte.
pub fn strip_lines(text: &str) -> (String, usize) {
    let raw: Vec<&str> = text.split_inclusive('\n').collect();
    let parsed: Vec<Option<Value>> = raw.iter().map(|l| serde_json::from_str(l.trim_end_matches(&['\r', '\n'][..])).ok()).collect();
    let shots: HashSet<String> = parsed
        .iter()
        .flatten()
        .flat_map(blocks)
        .filter(|b| b["type"] == "tool_use" && b["name"].as_str().is_some_and(is_screenshot_tool))
        .filter_map(|b| b["id"].as_str().map(str::to_string))
        .collect();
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
        let n = strip_results(&mut value, &shots);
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

/// Replaces the pictures in the results of the `shots` calls with the note. Returns how many.
fn strip_results(v: &mut Value, shots: &HashSet<String>) -> usize {
    let mut n = 0;
    let Some(content) = v["message"]["content"].as_array_mut() else { return 0 };
    for result in content.iter_mut().filter(|b| b["type"] == "tool_result" && b["tool_use_id"].as_str().is_some_and(|id| shots.contains(id))) {
        let Some(parts) = result["content"].as_array_mut() else { continue };
        for part in parts.iter_mut().filter(|p| p["type"] == "image") {
            *part = json!({ "type": "text", "text": NOTE });
            n += 1;
        }
    }
    n
}

/// Removes the Jarvis screenshot pictures from the session file at `path`, rewriting it atomically
/// when there are any. Returns how many were removed. A file that changed meanwhile is left for
/// the next sweep, so lines Claude Code appends are never lost.
pub fn strip_file(path: &Path) -> io::Result<usize> {
    let len = std::fs::metadata(path)?.len();
    let text = std::fs::read_to_string(path)?;
    let (out, removed) = strip_lines(&text);
    if removed == 0 {
        return Ok(0);
    }
    let tmp = path.with_extension(format!("jsonl.{}.tmp", std::process::id()));
    std::fs::write(&tmp, out)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    if std::fs::metadata(path).ok().map(|m| m.len()) != Some(len) {
        let _ = std::fs::remove_file(&tmp);
        return Ok(0);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(removed)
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

/// After a turn ends: a sweep now, and another once [`RETENTION`] has passed, for pictures that
/// came in while the turn was still running.
pub fn after_turn(account: Option<String>, session: String) {
    std::thread::spawn(move || {
        sweep(account.as_deref(), &session);
        std::thread::sleep(RETENTION);
        sweep(account.as_deref(), &session);
    });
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

    #[test]
    fn retention_is_sixty_seconds() {
        assert_eq!(RETENTION, Duration::from_secs(60));
    }
}
