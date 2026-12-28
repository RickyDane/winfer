//! Turns the session of an agent's own CLI (Claude Code, Codex, Antigravity) into a `winfer code`
//! chat. Nothing is copied to another conversation: winfer code runs the same three CLIs, so the
//! chat resumes the CLI's own session by its id and the model keeps all it knew. Only what the
//! chat shows is read from the CLI's log and saved with it.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::backend::agy::split_effort;
use super::session::{self, Entry, Saved};
use crate::mobile::threads::{self, Message};

/// A CLI's session, as the pane it runs in knows it.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub provider: String,
    /// The CLI's id of the session, when its hooks reported one (Antigravity has none).
    pub session: Option<String>,
    /// The folder it runs in.
    pub cwd: String,
    /// The CLI's process, while it runs: the session it has open is this pane's for certain.
    pub pid: Option<u32>,
    /// Another pane runs this CLI in the same folder, so the folder's latest may be that one's.
    pub shared: bool,
    pub title: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
}

/// The chat a session became.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    pub session: String,
    /// `backend/model`
    pub model: String,
    pub effort: Option<String>,
}

const NOTHING_YET: &str = "There's nothing to convert yet: send it a message first.";
const WHICH_ONE: &str = "winfer can't tell which session is this one's: another agent runs in the same folder.";

/// Whether sessions of `provider` can become a chat.
pub fn converts(provider: &str) -> bool {
    matches!(provider, "claude" | "codex" | "agy")
}

/// Saves the chat that continues `source`. The CLI may still run (its session is found by it),
/// but has to be gone before the chat starts. Reads whole logs: not for the UI thread.
pub fn convert(source: &Source) -> Result<Converted, String> {
    let (id, log) = locate(source)?;
    let text = std::fs::read_to_string(&log).map_err(|e| format!("Couldn't read its session: {e}"))?;
    let saved = chat(source, &id, &text).ok_or(NOTHING_YET)?;
    session::save(&saved);
    // `save` doesn't say when it can't write.
    if session::load(&saved.id).is_none() {
        return Err("Couldn't save the chat.".into());
    }
    Ok(Converted { session: saved.id, model: saved.model, effort: saved.effort })
}

/// The chat for session `id` with this `log`; None when the user hasn't written anything in it.
fn chat(source: &Source, id: &str, log: &str) -> Option<Saved> {
    let mut messages = match source.provider.as_str() {
        "claude" => threads::claude(log),
        "codex" => threads::codex(log),
        "agy" => threads::agy(log),
        _ => return None,
    };
    // Antigravity gets winfer's instructions with the first message: not the user's words.
    if let Some(at) = messages.iter().position(|m| m.role == "user") {
        let own = crate::pty::without_system_prompt(&source.provider, &messages[at].text).to_string();
        match own.is_empty() {
            true => drop(messages.remove(at)),
            false => messages[at].text = own,
        }
    }
    let first = messages.iter().find(|m| m.role == "user")?;
    let title = match source.title.trim() {
        "" => first.text.lines().next().unwrap_or_default().chars().take(80).collect(),
        t => t.to_string(),
    };
    let created = messages.iter().find_map(|m| m.ts).map_or(0, |ts| (ts / 1000).max(0) as u64);
    let (model, effort) = model_of(source, log);
    Some(Saved {
        id: session::new_id(),
        model,
        effort,
        backend_session: Some(id.to_string()),
        cwd: source.cwd.clone(),
        title,
        updated: session::now(),
        created,
        transcript: messages.iter().filter_map(entry).collect(),
        account: source.account.clone(),
        ..Default::default()
    })
}

fn entry(m: &Message) -> Option<Entry> {
    let text = match m.role {
        "user" | "assistant" => m.text.clone(),
        "tool" => {
            let name = m.tool.as_deref().unwrap_or("tool");
            let title = m.text.strip_prefix(name).map_or(m.text.as_str(), |rest| rest.trim_start_matches(": "));
            format!("{name}\t{title}")
        }
        // The "thinking" marker.
        _ => return None,
    };
    // What still ran ends with the CLI.
    let state = m.state.map(|s| if s == "running" { "failed" } else { s }.to_string());
    Some(Entry { role: m.role.into(), text, state, background: m.background, ..Default::default() })
}

/// The model (`backend/model`) and effort it goes on with: what the session last ran on, which
/// the user may have changed in the CLI since the pane started.
fn model_of(source: &Source, log: &str) -> (String, Option<String>) {
    let lines = || log.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let picked = source.model.clone().filter(|m| !m.is_empty());
    match source.provider.as_str() {
        "claude" => {
            let ran = lines()
                .filter(|v| v["type"] == "assistant" && v["isSidechain"] != true)
                .find_map(|v| text(&v["message"]["model"]).filter(|m| !m.starts_with('<')));
            (format!("claude/{}", claude_model(picked.as_deref(), ran.as_deref())), source.effort.clone())
        }
        "codex" => {
            let turn = lines().find(|v| v["type"] == "turn_context").map(|mut v| v["payload"].take()).unwrap_or_default();
            let model = text(&turn["model"]).or(picked).unwrap_or_default();
            (format!("codex/{model}"), text(&turn["effort"]).or(source.effort.clone()))
        }
        _ => {
            // Antigravity names the effort in the model.
            let model = lines().find_map(|v| text(&v["model"])).or(picked).unwrap_or_default();
            let (base, effort) = split_effort(&model);
            (format!("{}/{base}", source.provider), effort.map(String::from).or(source.effort.clone()))
        }
    }
}

/// The model as winfer code's list has it: the alias of the family it ran on, or the exact one
/// the pane was started with if that is what ran.
fn claude_model(picked: Option<&str>, ran: Option<&str>) -> String {
    let family = |m: &str| ["fable", "opus", "sonnet", "haiku"].into_iter().find(|f| m.to_ascii_lowercase().contains(f));
    match (picked, ran) {
        (Some(p), None) => p.to_string(),
        (Some(p), Some(r)) if family(p).is_some() && family(p) == family(r) => p.to_string(),
        (_, Some(r)) => family(r).map_or(r, |f| f).to_string(),
        (None, None) => String::new(),
    }
}

// Finding the session ---------------------------------------------------------------------------

/// The session's id and log.
fn locate(source: &Source) -> Result<(String, PathBuf), String> {
    let known = source.session.as_deref().filter(|s| !s.is_empty());
    match source.provider.as_str() {
        "claude" => {
            let id = known.ok_or(NOTHING_YET)?;
            // Claude Code writes the log with the first message.
            Ok((id.to_string(), crate::usage::claude_transcript(id, &source.cwd).ok_or(NOTHING_YET)?))
        }
        "codex" => {
            if let Some(log) = known.and_then(crate::usage::codex_log_of) {
                return Ok((known.unwrap_or_default().to_string(), log));
            }
            let open: Vec<PathBuf> = source.pid.map(open_files).unwrap_or_default().into_iter().filter(|p| codex_id(p).is_some()).collect();
            let log = match open.as_slice() {
                [one] => one.clone(),
                [] if source.shared => return Err(WHICH_ONE.into()),
                [] => crate::usage::codex_log(None, &source.cwd).ok_or(NOTHING_YET)?,
                _ => return Err("winfer can't tell which of its sessions this one is.".into()),
            };
            Ok((codex_id(&log).ok_or(NOTHING_YET)?, log))
        }
        "agy" => {
            let home = dirs::home_dir().ok_or("No home folder.")?.join(".gemini/antigravity-cli");
            let open: Vec<String> = source.pid.map(open_files).unwrap_or_default().iter().filter_map(|p| agy_id(p)).collect();
            let id = match known {
                Some(id) => id.to_string(),
                None => pick_agy(&open, &agy_subagents(&home), agy_latest(&source.cwd).as_deref(), source.shared)?,
            };
            let log = home.join("brain").join(&id).join(".system_generated/logs/transcript.jsonl");
            if !log.is_file() {
                return Err(NOTHING_YET.into());
            }
            Ok((id, log))
        }
        other => Err(format!("{other}'s sessions can't be converted.")),
    }
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// The thread a Codex session log (`rollout-<time>-<id>.jsonl`) is of.
fn codex_id(log: &Path) -> Option<String> {
    let stem = log.file_name()?.to_str()?.strip_suffix(".jsonl")?;
    let id = stem.starts_with("rollout-").then(|| stem.get(stem.len().checked_sub(36)?..))??;
    is_uuid(id).then(|| id.to_string())
}

/// The conversation an Antigravity database (`conversations/<id>.db`) is of.
fn agy_id(db: &Path) -> Option<String> {
    let id = db.file_name()?.to_str()?.strip_suffix(".db")?;
    (is_uuid(id) && db.parent()?.ends_with("conversations")).then(|| id.to_string())
}

/// Which conversation is the pane's: the one its process has `open` (not its subagents'), else
/// the `last` of its folder, unless other panes use that too.
fn pick_agy(open: &[String], subagents: &[String], last: Option<&str>, shared: bool) -> Result<String, String> {
    let mut own: Vec<&String> = open.iter().filter(|id| !subagents.contains(id)).collect();
    own.sort();
    own.dedup();
    match (own.as_slice(), last) {
        ([one], _) => Ok((*one).clone()),
        ([], _) if shared => Err(WHICH_ONE.into()),
        ([], Some(last)) => Ok(last.to_string()),
        ([], None) => Err(NOTHING_YET.into()),
        // It keeps those it left with `/clear` or `/resume` open for a while.
        (many, Some(last)) if many.iter().any(|id| *id == last) => Ok(last.to_string()),
        _ => Err("winfer can't tell which of its conversations this one is.".into()),
    }
}

/// The folder's latest conversation, which `agy --continue` would open.
fn agy_last(home: &Path, cwd: &str) -> Option<String> {
    let all: Value = serde_json::from_str(&std::fs::read_to_string(home.join("cache/last_conversations.json")).ok()?).ok()?;
    let real = std::fs::canonicalize(cwd).ok().map(|p| p.to_string_lossy().into_owned());
    all[cwd].as_str().or_else(|| all[real?.as_str()].as_str()).filter(|id| is_uuid(id)).map(String::from)
}

/// [`agy_last`] over all accounts: each has its own note of them (the conversations are shared),
/// so the one written to last is it.
pub(crate) fn agy_latest(cwd: &str) -> Option<String> {
    let homes: Vec<PathBuf> = crate::accounts::list().into_iter().filter(|e| e.account.provider == "agy").map(|e| Path::new(&e.dir).join("antigravity-cli")).collect();
    agy_latest_in(&homes, cwd)
}

fn agy_latest_in(homes: &[PathBuf], cwd: &str) -> Option<String> {
    let written = |home: &Path, id: &str| std::fs::metadata(home.join("conversations").join(format!("{id}.db"))).and_then(|m| m.modified()).ok();
    homes.iter().filter_map(|home| agy_last(home, cwd).map(|id| (written(home, &id), id))).max_by_key(|(at, _)| *at).map(|(_, id)| id)
}

/// The conversations Antigravity's agents started for their subagents.
fn agy_subagents(home: &Path) -> Vec<String> {
    let read = || -> rusqlite::Result<Vec<String>> {
        let db = rusqlite::Connection::open_with_flags(home.join("conversation_summaries.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_millis(500))?;
        let mut stmt = db.prepare("select conversation_id from conversation_summaries where parent_conversation_id != ''")?;
        stmt.query_map([], |r| r.get(0))?.collect()
    };
    read().unwrap_or_default()
}

/// The files the processes of a pane's program have open. `pid` leads their process group (every
/// pane's program does). Empty where there's no way to tell.
#[cfg(target_os = "macos")]
fn open_files(pid: u32) -> Vec<PathBuf> {
    let Ok(out) = std::process::Command::new("/usr/sbin/lsof").args(["-w", "-g", &pid.to_string(), "-Fn"]).output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.strip_prefix("n/")).map(|p| PathBuf::from(format!("/{p}"))).collect()
}

#[cfg(target_os = "linux")]
fn open_files(pid: u32) -> Vec<PathBuf> {
    let group = |dir: &Path| {
        let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
        // `pid (name) state ppid pgrp …`; the name may hold anything.
        stat.rsplit_once(')')?.1.split_whitespace().nth(2)?.parse::<u32>().ok()
    };
    let mut out = Vec::new();
    for dir in std::fs::read_dir("/proc").into_iter().flatten().flatten().map(|e| e.path()) {
        if group(&dir) == Some(pid) {
            out.extend(std::fs::read_dir(dir.join("fd")).into_iter().flatten().flatten().filter_map(|fd| std::fs::read_link(fd.path()).ok()));
        }
    }
    out
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn open_files(_pid: u32) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(provider: &str) -> Source {
        Source { provider: provider.into(), cwd: "/r/api".into(), ..Default::default() }
    }

    #[test]
    fn a_claude_code_session_goes_on_as_a_chat() {
        let log = [
            r#"{"type":"user","uuid":"u1","timestamp":"2026-12-26T09:30:25.000Z","message":{"content":"Fix the login\nplease"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"model":"claude-opus-5-6","content":[{"type":"text","text":"Looking."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}},{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/r/a.rs"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.rs"}]}}"#,
            r#"{"type":"assistant","uuid":"a2","message":{"model":"<synthetic>","content":[{"type":"text","text":"Interrupted."}]}}"#,
        ]
        .join("\n");
        let s = chat(&Source { effort: Some("high".into()), account: Some("claude:work".into()), ..source("claude") }, "sess-1", &log).unwrap();
        assert_eq!((s.model.as_str(), s.effort.as_deref(), s.backend_session.as_deref()), ("claude/opus", Some("high"), Some("sess-1")));
        assert_eq!((s.title.as_str(), s.cwd.as_str(), s.account.as_deref()), ("Fix the login", "/r/api", Some("claude:work")));
        assert_eq!(s.created, 1_798_277_425);
        let rows: Vec<(&str, &str, Option<&str>)> = s.transcript.iter().map(|e| (e.role.as_str(), e.text.as_str(), e.state.as_deref())).collect();
        assert_eq!(rows, [
            ("user", "Fix the login\nplease", None),
            ("assistant", "Looking.", None),
            ("tool", "Bash\tls", Some("done")),
            // Cut short with the CLI.
            ("tool", "Read\t/r/a.rs", Some("failed")),
            ("assistant", "Interrupted.", None),
        ]);
        // It has its conversation to resume: nothing is handed over in its place.
        assert!(s.pending_handoff.is_none() && !s.local_only && s.mode.is_none());
    }

    #[test]
    fn a_session_without_a_message_is_nothing_to_convert() {
        assert!(chat(&source("claude"), "s", r#"{"type":"system","uuid":"x"}"#).is_none());
        assert!(chat(&source("codex"), "s", "").is_none());
        assert_eq!(convert(&source("claude")), Err(NOTHING_YET.into()));
        assert!(convert(&source("opencode")).is_err());
        assert!(converts("agy") && !converts("winfer") && !converts("shell"));
    }

    #[test]
    fn goes_on_with_the_model_it_last_ran_on() {
        let codex = [
            r#"{"type":"turn_context","payload":{"model":"gpt-6-luna","effort":"low"}}"#,
            r#"{"type":"turn_context","payload":{"model":"gpt-6-terra","effort":"high"}}"#,
        ]
        .join("\n");
        assert_eq!(model_of(&Source { model: Some("gpt-6-luna".into()), ..source("codex") }, &codex), ("codex/gpt-6-terra".into(), Some("high".into())));
        let agy = r#"{"type":"PLANNER_RESPONSE","model":"gemini-4-neon-high"}"#;
        assert_eq!(model_of(&source("agy"), agy), ("agy/gemini-4-neon".into(), Some("high".into())));

        assert_eq!(claude_model(None, Some("claude-sonnet-5-6")), "sonnet");
        assert_eq!(claude_model(Some("claude-opus-4-6"), Some("claude-opus-4-6")), "claude-opus-4-6", "a version picked on purpose stays");
        assert_eq!(claude_model(Some("opus"), Some("claude-haiku-5-5")), "haiku", "switched in the CLI");
        assert_eq!(claude_model(Some("opus"), None), "opus");
        assert_eq!(claude_model(None, Some("my-proxy-model")), "my-proxy-model");
    }

    #[test]
    fn finds_the_conversation_that_is_the_panes_own() {
        let (a, b, sub) = ("aaaaaaaa-0000-4000-8000-000000000001".to_string(), "bbbbbbbb-0000-4000-8000-000000000002".to_string(), "cccccccc-0000-4000-8000-000000000003".to_string());
        let subs = [sub.clone()];
        // Its process tells, whatever the folder's latest is; its subagents' don't count.
        assert_eq!(pick_agy(&[sub.clone(), a.clone(), a.clone()], &subs, Some(&b), true), Ok(a.clone()));
        assert_eq!(pick_agy(&[a.clone(), b.clone()], &subs, Some(&b), true), Ok(b.clone()));
        assert!(pick_agy(&[a.clone(), b.clone()], &subs, None, false).is_err());
        assert_eq!(pick_agy(&[], &subs, Some(&b), false), Ok(b.clone()));
        assert_eq!(pick_agy(&[], &subs, Some(&b), true), Err(WHICH_ONE.into()), "never another agent's");
        assert_eq!(pick_agy(&[], &subs, None, false), Err(NOTHING_YET.into()));

        assert_eq!(agy_id(Path::new(&format!("/h/conversations/{a}.db"))), Some(a.clone()));
        assert_eq!(agy_id(Path::new("/h/conversation_summaries.db")), None);
        assert_eq!(codex_id(Path::new(&format!("/s/2026/12/26/rollout-2026-12-26T10-30-19-{a}.jsonl"))), Some(a));
        assert_eq!(codex_id(Path::new("/s/history.jsonl")), None);
    }

    #[test]
    fn the_latest_antigravity_conversation_is_found_on_any_account() {
        let root = std::env::temp_dir().join(format!("winfer-agy-latest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ids = ["11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222"];
        let homes: Vec<PathBuf> = ["one", "two"].iter().map(|n| root.join(n)).collect();
        for (i, (home, id)) in homes.iter().zip(ids).enumerate() {
            std::fs::create_dir_all(home.join("cache")).unwrap();
            std::fs::create_dir_all(home.join("conversations")).unwrap();
            std::fs::write(home.join("cache/last_conversations.json"), serde_json::json!({ "/r": id }).to_string()).unwrap();
            let db = std::fs::File::create(home.join(format!("conversations/{id}.db"))).unwrap();
            db.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000 - i as u64)).unwrap();
        }
        assert_eq!(agy_latest_in(&homes, "/r").as_deref(), Some(ids[0]));
        assert_eq!(agy_latest_in(&homes[1..], "/r").as_deref(), Some(ids[1]));
        assert_eq!(agy_latest_in(&homes, "/other"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Converts a real session: `CONVERT=agy:<id or empty>:<cwd>[:<pid>] cargo test converts_a_real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn converts_a_real_session() {
        let spec = std::env::var("CONVERT").unwrap();
        let mut parts = spec.split(':');
        let mut next = || parts.next().filter(|p| !p.is_empty()).map(String::from);
        let (provider, session, cwd, pid) = (next().unwrap(), next(), next().unwrap(), next().and_then(|p| p.parse().ok()));
        let source = Source { session, pid, cwd, ..source(&provider) };
        println!("located {:?}", locate(&source));
        let done = convert(&source).unwrap();
        println!("{done:?}\n{:#?}", session::load(&done.session).unwrap().transcript);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn sees_what_a_process_has_open() {
        use std::os::unix::process::CommandExt;
        let path = std::env::temp_dir().join(format!("winfer-open-{}.txt", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        let mut child = std::process::Command::new("sleep").arg("30").stdin(file).process_group(0).spawn().unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let open = open_files(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&path);
        assert!(open.contains(&real), "{open:?}");
    }
}
