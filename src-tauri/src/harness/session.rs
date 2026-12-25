//! Saved `winfer code` sessions (any backend), for `/resume` and `--resume`. The backend's own
//! session id is kept so the conversation continues where it was; the transcript is kept so it
//! can be shown again.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::event::Mode;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Saved {
    /// Written while "Alles lokal" was on: only ever continued on a local model, and not listed
    /// for agents, so nothing of it reaches a cloud model.
    #[serde(default)]
    pub local_only: bool,
    pub id: String,
    /// `backend/model`
    pub model: String,
    /// This chat's reasoning effort: a level, or "default" for the model's own. `None`: never
    /// set (saved before chats kept their own), so the launch flag or global default applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// This chat's permission mode. `None`: saved before chats kept their own, so the launch
    /// flag or global default applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    pub backend_session: Option<String>,
    pub cwd: String,
    pub title: String,
    pub updated: u64,
    /// When the chat began (0: saved before that was kept).
    #[serde(default)]
    pub created: u64,
    pub transcript: Vec<Entry>,
    /// The subagents it ran; their logs are beside this file (see subagents.rs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<super::subagents::Record>,
    /// Last measured context and usage, restored before the next backend turn arrives.
    pub usage: Option<super::event::Usage>,
    /// The Claude Code / Codex account the session last ran on (see accounts.rs).
    pub account: Option<String>,
    /// Uncommitted cross-backend handoff still waiting to be injected into the next user turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_handoff: Option<PendingHandoff>,
}

/// Tracks a model/backend switch whose transcript digest hasn't been delivered to the new backend yet.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PendingHandoff {
    pub from_spec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_actual: Option<String>,
    pub to_spec: String,
    /// Index of the uncommitted `"handoff"` marker in `Saved::transcript`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_index: Option<usize>,
}

/// A chat's effort as [`Saved::effort`] keeps it: its own saved one, else this launch's
/// `--effort`, else the global default.
pub fn pick_effort(saved: Option<&str>, flag: Option<&str>, global: Option<&str>) -> String {
    saved.or(flag).or(global).filter(|e| !e.is_empty()).unwrap_or("default").to_string()
}

/// A restored chat's permission mode: `.0` its own, as [`Saved::mode`] keeps it, `.1` the one
/// it runs in now. Its own is the saved one; for a chat that never kept one, this launch's
/// `--mode`/`--yolo` if it's the chat the launch opens (`at_launch`), else the global default.
/// Unlike effort, the launch's flag also narrows what runs (and never widens it): a restore
/// stays within both the chat's own mode and the flag.
pub fn pick_mode(saved: Option<Mode>, flag: Option<Mode>, at_launch: bool, global: Mode) -> (Mode, Mode) {
    let own = saved.or(flag.filter(|_| at_launch)).unwrap_or(global);
    (own, flag.map_or(own, |f| own.meet(f)))
}

/// A kept effort as the backends take it ("default": none).
pub fn effort_level(effort: &str) -> Option<String> {
    Some(effort.to_string()).filter(|e| !e.is_empty() && e != "default")
}

impl Saved {
    /// The reasoning effort to start the backend with.
    pub fn effort_level(&self) -> Option<String> {
        self.effort.as_deref().and_then(effort_level)
    }

    pub fn restored_usage(&self) -> super::event::Usage {
        if let Some(u) = &self.usage {
            return u.clone();
        }
        let (kind, _) = super::backend::parse_spec(&self.model);
        let log = self.backend_session.as_deref()
            .and_then(|s| super::tui::app::session_log(kind, s, &self.cwd))
            .and_then(|p| std::fs::read_to_string(p).ok());
        log.as_deref().and_then(|log| context_from_log(kind, log))
            .unwrap_or(super::event::Usage { window: 200_000, ..Default::default() })
    }
}

/// Older saved sessions have no usage snapshot. Recover their last context from the
/// backend's own log, never from another session in the same working directory.
fn context_from_log(kind: super::backend::Kind, log: &str) -> Option<super::event::Usage> {
    use super::backend::Kind;
    let (context, window) = match kind {
        Kind::Codex => {
            let c = crate::usage::codex_context_in(log)?;
            (c.tokens, c.window)
        }
        Kind::Claude => {
            let u = log.lines().rev().find_map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).ok()?;
                (v["type"] == "assistant" && v["message"]["usage"].is_object())
                    .then(|| v["message"]["usage"].clone())
            })?;
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            (n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens") + n("output_tokens"), 200_000)
        }
        _ => return None,
    };
    Some(super::event::Usage { context, window, ..Default::default() })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Entry {
    /// "user" | "assistant" | "tool" | "notice" | "handoff"
    pub role: String,
    pub text: String,
    /// Tools: "running" | "done" | "failed" (a background task's own status once it has one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Tools: a background shell or subagent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// Tools that only draw in the chat (pictures, pages, charts): what a restored chat draws them from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Handoff: source `backend/model` spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_model: Option<String>,
    /// Handoff: resolved source model id when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_actual: Option<String>,
    /// Handoff: destination `backend/model` spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_model: Option<String>,
    /// User messages: how long the turn worked, not counting pauses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// Notices: the compaction this one tells of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<CompactionEntry>,
}

/// A finished compaction, as far as its agent told.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CompactionEntry {
    /// Context tokens before and after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// What the conversation was replaced with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

pub(super) fn dir() -> PathBuf {
    super::config::dir().join("sessions")
}

pub fn new_id() -> String {
    format!("{:012x}", rand::random::<u64>() & 0xffff_ffff_ffff)
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn save(s: &Saved) {
    let _ = std::fs::create_dir_all(dir());
    if let Ok(text) = serde_json::to_string(s) {
        // Written beside it, then renamed over it: a kill mid-write keeps the last whole copy
        // (a cut-off file would lose the session's history).
        let path = dir().join(format!("{}.json", s.id));
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn marker(id: &str) -> PathBuf {
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    dir().join(format!("{id}.local"))
}

/// Marks chat `id` as local-only from outside its process: a file beside it, which the
/// process's own saves don't overwrite.
// Only the native app has local-only panes.
#[allow(dead_code)]
pub fn mark_local(id: &str) {
    let path = marker(id);
    if !path.exists() {
        let _ = std::fs::create_dir_all(dir());
        let _ = std::fs::write(path, "");
    }
}

/// Whether a chat only ever reaches local models.
pub fn is_local(s: &Saved) -> bool {
    s.local_only || marker(&s.id).exists()
}

pub fn load(id: &str) -> Option<Saved> {
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    serde_json::from_str(&std::fs::read_to_string(dir().join(format!("{id}.json"))).ok()?).ok()
}

/// The session to resume for `id`: winfer's own id, or else the backend's session id (older
/// builds of Home saved that one), newest first.
pub fn find(id: &str) -> Option<Saved> {
    load(id).or_else(|| load(&list().into_iter().find(|s| s.backend_session.as_deref() == Some(id))?.id))
}

/// Whether the retention time is over for a chat of folder `cwd`: it began (or, where that
/// isn't known, was last used) before `cutoff` (seconds).
// Only the native app keeps chats for a limited time (Jarvis, Home's).
#[allow(dead_code)]
fn expired(s: &Saved, cwd: &std::path::Path, cutoff: u64) -> bool {
    let same = |a: &str| !a.is_empty() && (std::path::Path::new(a) == cwd || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(cwd).ok()).is_some_and(|(a, b)| a == b));
    let began = if s.created == 0 { s.updated } else { s.created };
    began != 0 && began < cutoff && same(&s.cwd)
}

/// Deletes, for good, the chats of folder `cwd` whose retention is over, with the backend's own
/// log of each. `keep`: ids (winfer's or the backend's) in use right now. How many went.
#[allow(dead_code)]
pub fn purge(cwd: &std::path::Path, cutoff: u64, keep: &[String]) -> usize {
    let kept = |s: &Saved| keep.iter().any(|k| *k == s.id || s.backend_session.as_ref() == Some(k));
    let gone: Vec<Saved> = list().into_iter().filter(|s| expired(s, cwd, cutoff) && !kept(s)).collect();
    for s in &gone {
        remove(s);
    }
    gone.len()
}

fn remove(s: &Saved) {
    let (kind, _) = super::backend::parse_spec(&s.model);
    if let Some(backend) = s.backend_session.as_deref()
        // The id names files: nothing that could point elsewhere.
        && !backend.is_empty() && backend.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && let Some(log) = super::tui::app::session_log(kind, backend, &s.cwd).map(PathBuf::from)
    {
        let _ = std::fs::remove_file(&log);
        // winfer's own backend keeps sizes beside its log; Claude Code a folder of subagents.
        let _ = std::fs::remove_file(log.with_extension("setup.json"));
        if log.extension().is_some_and(|x| x == "jsonl") {
            let _ = std::fs::remove_dir_all(log.with_extension(""));
        }
    }
    let _ = std::fs::remove_file(marker(&s.id));
    if let Some(logs) = super::subagents::log_dir(&s.id) {
        let _ = std::fs::remove_dir_all(logs);
    }
    let id: String = s.id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let _ = std::fs::remove_file(dir().join(format!("{id}.json")));
}

/// Sessions, newest first (without transcripts).
pub fn list() -> Vec<Saved> {
    let mut out: Vec<Saved> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        // Not a write cut short (`.tmp`).
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_str::<Saved>(&std::fs::read_to_string(e.path()).ok()?).ok())
        .map(|mut s| {
            s.transcript.clear();
            s
        })
        .collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    out
}

/// `list_chats` for agents: saved winfer code chats, newest first. Chats in `cwd` (or a folder
/// inside it) unless `all`.
pub fn chats_text(cwd: &str, all: bool, limit: usize) -> String {
    let cwd = cwd.trim_end_matches('/');
    let mine = |s: &Saved| s.cwd == cwd || s.cwd.starts_with(&format!("{cwd}/"));
    let list: Vec<Saved> = list().into_iter().filter(|s| !is_local(s)).filter(|s| all || cwd.is_empty() || mine(s)).take(limit.clamp(1, 100)).collect();
    if list.is_empty() {
        return if all { "No saved winfer code chats.".into() } else { "No saved winfer code chats in this folder. Pass all: true to list chats from every folder.".into() };
    }
    let rows: Vec<String> = list
        .iter()
        .map(|s| {
            let title = if s.title.trim().is_empty() { "(untitled)" } else { s.title.trim() };
            format!("{} · {} · {} · {} · {}", s.id, ago(s.updated), s.model, s.cwd, title)
        })
        .collect();
    format!("Saved winfer code chats, newest first (id · updated · model · folder · title). Read one with read_chat.\n{}", rows.join("\n"))
}

/// Most of a chat `read_chat` returns at once.
const READ_MAX_CHARS: usize = 60_000;

/// `read_chat` for agents: a chat's transcript (the latest `id` when it is "latest"), tool calls
/// shortened, the newest messages kept when it is long.
pub fn chat_text(id: &str, cwd: &str, tools: bool) -> Result<String, String> {
    let id = if id.is_empty() || id == "latest" {
        let cwd = cwd.trim_end_matches('/');
        list().into_iter().filter(|s| !is_local(s)).find(|s| s.cwd == cwd).or_else(|| list().into_iter().find(|s| !is_local(s))).map(|s| s.id).ok_or("No saved winfer code chats.")?
    } else {
        id.to_string()
    };
    let s = load(&id).filter(|s| !is_local(s)).ok_or_else(|| format!("No chat {id}. Use list_chats to see them."))?;
    let mut parts: Vec<String> = s
        .transcript
        .iter()
        .filter(|e| tools || e.role != "tool")
        .map(|e| {
            let text = if e.role == "tool" { short(&e.text, 300) } else { e.text.trim().to_string() };
            format!("[{}]\n{text}", e.role)
        })
        .collect();
    let mut cut = false;
    while parts.len() > 1 && parts.iter().map(|p| p.len() + 2).sum::<usize>() > READ_MAX_CHARS {
        parts.remove(0);
        cut = true;
    }
    let head = format!("Chat {} · {} · {} · {} · {}", s.id, s.title.trim(), s.model, s.cwd, ago(s.updated));
    let note = if cut { "\n(earlier messages left out: too long)" } else { "" };
    Ok(format!("{head}{note}\n\n{}", parts.join("\n\n")))
}

fn short(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_string(),
    }
}

/// "3m ago", "2h ago", "5d ago".
pub fn ago(ts: u64) -> String {
    let d = now().saturating_sub(ts);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", d / 60),
        3600..86_400 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumed_usage_survives_serialization() {
        let saved = Saved {
            usage: Some(super::super::event::Usage {
                context: 123_456, window: 1_000_000, input: 100, cached: 80,
                output: 20, cost: Some(1.25), ..Default::default()
            }),
            ..Default::default()
        };
        let restored: Saved = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let u = restored.restored_usage();
        assert_eq!((u.context, u.window, u.input, u.cached, u.output), (123_456, 1_000_000, 100, 80, 20));
        assert_eq!(u.cost, Some(1.25));

        // Sessions written before usage snapshots were added still load, and don't inherit
        // the previous session's context when no backend log is available.
        let old: Saved = serde_json::from_str(r#"{"id":"old","model":"claude/opus"}"#).unwrap();
        assert!(old.usage.is_none());
        assert_eq!(old.restored_usage().context, 0);
    }

    #[test]
    fn mode_is_the_chats_own_and_a_restore_never_widens_it() {
        use Mode::*;
        let old: Saved = serde_json::from_str(r#"{"id":"old","model":"claude/opus"}"#).unwrap();
        assert_eq!(old.mode, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("mode\""));
        let kept = serde_json::to_string(&Saved { mode: Some(YoloPlan), ..Default::default() }).unwrap();
        assert!(kept.contains(r#""mode":"yolo-plan""#), "{kept}");
        assert_eq!(serde_json::from_str::<Saved>(&kept).unwrap().mode, Some(YoloPlan));

        // Its own beats the global default and a wider flag; a stricter flag narrows this run only.
        assert_eq!(pick_mode(Some(Ask), Some(Yolo), true, Yolo), (Ask, Ask));
        assert_eq!(pick_mode(Some(Yolo), None, true, Ask), (Yolo, Yolo));
        assert_eq!(pick_mode(Some(Yolo), Some(Plan), true, Ask), (Yolo, Plan));
        // Never kept one: the launch's flag, else the global default.
        assert_eq!(pick_mode(None, Some(Yolo), true, Ask), (Yolo, Yolo));
        assert_eq!(pick_mode(None, None, true, AutoEdit), (AutoEdit, AutoEdit));
        // Resumed from inside a pane, the flag can only narrow.
        assert_eq!(pick_mode(None, Some(Yolo), false, Ask), (Ask, Ask));
        assert_eq!(pick_mode(None, Some(Plan), false, Yolo), (Yolo, Plan));
        assert_eq!(pick_mode(Some(Ask), Some(Yolo), false, Yolo), (Ask, Ask));

        let all = [Ask, AutoEdit, Plan, YoloPlan, Yolo];
        for a in all {
            assert_eq!((a.meet(a), a.meet(Yolo)), (a, a));
            for b in all {
                assert_eq!(a.meet(b), b.meet(a));
                assert_eq!(a.meet(b).meet(a), a.meet(b), "{a:?} {b:?}");
            }
        }
        assert_eq!((Ask.meet(YoloPlan), AutoEdit.meet(YoloPlan), AutoEdit.meet(Plan), AutoEdit.meet(Ask)), (Plan, Plan, Plan, Ask));
    }

    #[test]
    fn effort_is_the_chats_own_and_default_differs_from_never_set() {
        let old: Saved = serde_json::from_str(r#"{"id":"old","model":"codex/gpt-x-fast"}"#).unwrap();
        assert_eq!(old.effort, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("effort"));
        let kept = Saved { effort: Some("default".into()), ..Default::default() };
        let kept: Saved = serde_json::from_str(&serde_json::to_string(&kept).unwrap()).unwrap();
        assert_eq!(kept.effort.as_deref(), Some("default"));
        assert_eq!(kept.effort_level(), None);

        assert_eq!(pick_effort(Some("low"), Some("max"), Some("high")), "low");
        assert_eq!(pick_effort(Some("default"), Some("max"), Some("high")), "default");
        assert_eq!(pick_effort(None, Some("max"), Some("high")), "max");
        assert_eq!(pick_effort(None, Some("default"), Some("high")), "default");
        assert_eq!(pick_effort(None, None, Some("high")), "high");
        assert_eq!(pick_effort(None, None, None), "default");
    }

    #[test]
    fn legacy_context_comes_from_the_latest_backend_reading() {
        use super::super::backend::Kind;
        let claude = concat!(
            "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":99999}}}\n",
            "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":20000,\"cache_creation_input_tokens\":3000,\"output_tokens\":50}}}\n",
            "{\"type\":\"user\",\"message\":{\"content\":\"next\"}}\nmalformed\n"
        );
        let u = context_from_log(Kind::Claude, claude).unwrap();
        assert_eq!((u.context, u.window), (23060, 200_000));
        let codex = concat!(
            "{\"type\":\"event_msg\",\"payload\":{\"info\":{\"last_token_usage\":{\"total_tokens\":99999},\"model_context_window\":272000}}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"info\":{\"last_token_usage\":{\"total_tokens\":42000},\"model_context_window\":475000}}}\n",
            "{}\n"
        );
        let u = context_from_log(Kind::Codex, codex).unwrap();
        assert_eq!((u.context, u.window), (42000, 475000));
        assert!(context_from_log(Kind::Claude, "{}").is_none());
        assert!(context_from_log(Kind::Codex, "{}").is_none());
    }

    #[test]
    fn finds_a_session_by_its_own_or_the_backend_id() {
        let (id, backend) = (new_id(), format!("backend-{}", new_id()));
        save(&Saved { id: id.clone(), backend_session: Some(backend.clone()), created: 0,
            updated: now(), transcript: vec![Entry { role: "user".into(), text: "hi".into(), ..Default::default() }], ..Default::default() });
        for key in [&id, &backend] {
            let found = find(key).unwrap();
            assert_eq!((found.id.as_str(), found.transcript.len()), (id.as_str(), 1));
        }
        assert!(find("no-such-session").is_none());
    }

    #[test]
    fn chats_for_agents() {
        let entry = |role: &str, text: &str| Entry { role: role.into(), text: text.into(), ..Default::default() };
        let id = new_id();
        save(&Saved {
            id: id.clone(),
            model: "claude/opus".into(),
            cwd: "/tmp/chat-proj".into(),
            title: "Fix login".into(),
            updated: now(),
            transcript: vec![entry("user", "fix the login"), entry("tool", &"x".repeat(1000)), entry("assistant", "Done.")],
            ..Default::default()
        });
        assert!(chats_text("/tmp/chat-proj", false, 20).contains(&format!("{id} · just now · claude/opus · /tmp/chat-proj · Fix login")));
        assert!(!chats_text("/tmp/elsewhere", false, 20).contains(&id));
        assert!(chats_text("/tmp/elsewhere", true, 100).contains(&id));

        let text = chat_text("latest", "/tmp/chat-proj", true).unwrap();
        assert!(text.contains("[user]\nfix the login") && text.contains("[assistant]\nDone.") && text.contains('…'));
        assert!(!chat_text(&id, "", false).unwrap().contains("[tool]"));
        assert!(chat_text("nope", "", true).is_err());
    }

    #[test]
    fn only_old_chats_of_that_folder_expire() {
        let home = std::path::Path::new("/data/home");
        let chat = |cwd: &str, created: u64, updated: u64| Saved { cwd: cwd.into(), created, updated, ..Default::default() };
        assert!(expired(&chat("/data/home", 10, 500), home, 100), "began before, however recently used");
        assert!(expired(&chat("/data/home", 0, 50), home, 100));
        assert!(!expired(&chat("/data/home", 0, 500), home, 100));
        assert!(!expired(&chat("/data/home", 200, 500), home, 100));
        assert!(!expired(&chat("/data/home", 0, 0), home, 100), "no time known: kept");
        assert!(!expired(&chat("/data/home/sub", 10, 10), home, 100), "another folder");
        assert!(!expired(&chat("", 10, 10), home, 100));
    }

    #[test]
    fn local_only_chats_are_neither_listed_nor_read() {
        let chat = |id: &str, local_only: bool| Saved { id: id.into(), local_only, cwd: "/local-test".into(), title: format!("title-{id}"), updated: now(), transcript: vec![Entry { role: "user".into(), text: format!("secret-{id}"), ..Default::default() }], ..Default::default() };
        save(&chat("aaaa11", false));
        save(&chat("bbbb22", true));
        save(&chat("cccc33", false));
        mark_local("cccc33");
        let list = chats_text("/local-test", false, 100);
        assert!(list.contains("title-aaaa11") && !list.contains("title-bbbb22") && !list.contains("title-cccc33"), "{list}");
        for id in ["bbbb22", "cccc33"] {
            assert!(chat_text(id, "/local-test", true).is_err());
        }
        // The process saving again doesn't lift the mark.
        save(&chat("cccc33", false));
        assert!(chat_text("cccc33", "/local-test", true).is_err());
        assert!(chat_text("latest", "/local-test", true).unwrap().contains("secret-aaaa11"));
    }
}
