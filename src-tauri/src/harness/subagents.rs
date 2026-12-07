//! What a session keeps of its subagents: one record each, saved with the session, and beside the
//! session file what each said and did, so a client can open one, also after a restart.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::event::{Ev, TaskEv};
use super::session::{self, Entry};

/// A subagent of a session, as saved with it and handed to a client that restores it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub id: String,
    /// The subagent that started it; None for one of the main agent's.
    pub parent: Option<String>,
    pub tool_id: Option<String>,
    pub title: String,
    /// Its type, e.g. "general-purpose".
    pub agent: String,
    pub model: Option<String>,
    /// "running", or how it ended.
    pub status: String,
    pub tools: u64,
    /// Unix seconds.
    pub started: u64,
    pub ended: Option<u64>,
    /// Which of the user's messages (1-based) it was started in.
    pub turn: u32,
}

/// Whether a task update is a subagent's: not a background shell, workflow, monitor or the board
/// of a swarm.
pub fn is_subagent(t: &TaskEv) -> bool {
    t.agent.as_deref().is_some_and(|a| !matches!(a, "workflow" | "monitor" | "swarm-board"))
}

fn running(status: &str) -> bool {
    matches!(status, "running" | "pending")
}

/// Applies a task update to the records. True when there's something new to save (progress counts
/// alone aren't worth a write).
pub fn on_task(records: &mut Vec<Record>, t: &TaskEv, turn: u32, now: u64) -> bool {
    let known = records.iter().position(|r| r.id == t.id);
    if known.is_none() && !is_subagent(t) {
        return false;
    }
    let at = known.unwrap_or_else(|| {
        records.push(Record { id: t.id.clone(), status: "running".into(), started: now, turn, ..Default::default() });
        records.len() - 1
    });
    let r = &mut records[at];
    let before = (r.title.clone(), r.status.clone(), r.model.clone(), r.parent.clone());
    if let Some(title) = &t.title {
        r.title = title.clone();
    }
    if let Some(agent) = &t.agent {
        r.agent = agent.clone();
    }
    r.parent = t.parent.clone().or(r.parent.take());
    r.tool_id = t.tool_id.clone().or(r.tool_id.take());
    r.model = t.model.clone().or(r.model.take());
    r.tools = t.tools.unwrap_or(r.tools);
    if let Some(status) = &t.status {
        r.status = status.clone();
        r.ended = (!running(status)).then(|| r.ended.unwrap_or(now));
    }
    known.is_none() || before != (r.title.clone(), r.status.clone(), r.model.clone(), r.parent.clone())
}

/// A saved session's subagents ran in a process that is gone: none of them still runs. When it
/// stopped isn't known, so it gets no end time.
pub fn settle(records: &mut [Record]) {
    for r in records.iter_mut().filter(|r| running(&r.status)) {
        r.status = "stopped".into();
    }
}

/// Drops the subagents of turns that were undone, with their logs.
pub fn keep_turns(session: &str, records: &mut Vec<Record>, turns: u32) {
    records.retain(|r| {
        let keep = r.turn <= turns;
        if !keep && let Some(file) = log_file(session, &r.id) {
            let _ = std::fs::remove_file(file);
        }
        keep
    });
}

/// Where a session's subagent logs are.
pub fn log_dir(session: &str) -> Option<PathBuf> {
    safe(session).map(|s| session::dir().join(format!("{s}.sub")))
}

/// Ids name files: nothing that could point elsewhere.
fn safe(id: &str) -> Option<&str> {
    (!id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then_some(id)
}

fn log_file(session: &str, task: &str) -> Option<PathBuf> {
    Some(log_dir(session)?.join(format!("{}.json", safe(task)?)))
}

/// The longest log kept: a runaway subagent mustn't grow its file for ever.
const MAX_ENTRIES: usize = 600;

#[derive(Default)]
struct Log {
    entries: Vec<Entry>,
    /// Assistant messages and tool calls by id: their entry.
    assistant: HashMap<String, usize>,
    tools: HashMap<String, usize>,
}

impl Log {
    fn push(&mut self, role: &str, text: String, state: Option<&str>) -> usize {
        if self.entries.len() >= MAX_ENTRIES {
            return MAX_ENTRIES - 1;
        }
        self.entries.push(Entry { role: role.into(), text, state: state.map(str::to_string), ..Default::default() });
        self.entries.len() - 1
    }
}

/// The logs of the running session's subagents.
#[derive(Default)]
pub struct Logs {
    open: HashMap<String, Log>,
    unsaved: HashSet<String>,
}

impl Logs {
    fn log(&mut self, session: &str, task: &str) -> &mut Log {
        self.open.entry(task.to_string()).or_insert_with(|| Log { entries: read(session, task), ..Default::default() })
    }

    /// What the subagent was asked to do, as the first message of its log.
    pub fn prompt(&mut self, session: &str, task: &str, text: &str) {
        let log = self.log(session, task);
        if log.entries.is_empty() {
            log.push("user", text.to_string(), None);
            self.unsaved.insert(task.to_string());
        }
    }

    /// One event of a subagent. True when a whole piece arrived, worth writing out.
    pub fn apply(&mut self, session: &str, task: &str, ev: &Ev) -> bool {
        let log = self.log(session, task);
        let whole = match ev {
            Ev::TextDelta { id, text } => {
                match log.assistant.get(id).copied() {
                    Some(i) => log.entries[i].text.push_str(text),
                    None => {
                        let i = log.push("assistant", text.clone(), None);
                        log.assistant.insert(id.clone(), i);
                    }
                }
                false
            }
            Ev::Text { id, text } => {
                match log.assistant.get(id).copied() {
                    Some(i) => log.entries[i].text = text.clone(),
                    None => {
                        let i = log.push("assistant", text.clone(), None);
                        log.assistant.insert(id.clone(), i);
                    }
                }
                true
            }
            Ev::ToolStart { id, name, title, .. } => {
                let text = format!("{name}\t{title}");
                match log.tools.get(id).copied() {
                    Some(i) => log.entries[i].text = text,
                    None => {
                        let i = log.push("tool", text, Some("running"));
                        log.tools.insert(id.clone(), i);
                    }
                }
                true
            }
            Ev::ToolEnd { id, ok, .. } => {
                if let Some(&i) = log.tools.get(id) {
                    log.entries[i].state = Some(if *ok { "done" } else { "failed" }.into());
                }
                true
            }
            Ev::Notice(text) => {
                log.push("notice", text.clone(), None);
                true
            }
            _ => return false,
        };
        self.unsaved.insert(task.to_string());
        whole
    }

    pub fn flush(&mut self, session: &str) {
        for task in self.unsaved.drain() {
            if let (Some(log), Some(file), Some(dir)) = (self.open.get(&task), log_file(session, &task), log_dir(session))
                && let Ok(text) = serde_json::to_string(&log.entries)
            {
                let _ = std::fs::create_dir_all(dir);
                let tmp = file.with_extension("tmp");
                if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &file).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    pub fn entries(&mut self, session: &str, task: &str) -> &[Entry] {
        &self.log(session, task).entries
    }

    /// Another session is open now.
    pub fn clear(&mut self) {
        self.open.clear();
        self.unsaved.clear();
    }
}

fn read(session: &str, task: &str) -> Vec<Entry> {
    log_file(session, task)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(id: &str, agent: Option<&str>, status: Option<&str>) -> TaskEv {
        TaskEv { id: id.into(), agent: agent.map(str::to_string), status: status.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn records_keep_subagents_and_their_nesting_but_not_shells_or_workflows() {
        let mut records = Vec::new();
        assert!(!on_task(&mut records, &update("sh", None, Some("running")), 1, 10));
        assert!(!on_task(&mut records, &update("wf", Some("workflow"), Some("running")), 1, 10));
        assert!(on_task(&mut records, &TaskEv { title: Some("Find auth".into()), ..update("a", Some("Explore"), Some("running")) }, 2, 10));
        assert!(on_task(&mut records, &TaskEv { parent: Some("a".into()), ..update("b", Some("Explore"), Some("running")) }, 2, 11));
        assert!(!on_task(&mut records, &TaskEv { tools: Some(3), ..update("a", None, None) }, 2, 12), "progress alone isn't saved at once");
        assert!(on_task(&mut records, &update("a", None, Some("completed")), 3, 20));
        assert_eq!((records[0].title.as_str(), records[0].tools, records[0].turn, records[0].ended), ("Find auth", 3, 2, Some(20)));
        assert_eq!(records[1].parent.as_deref(), Some("a"));
        settle(&mut records);
        assert_eq!((records[1].status.as_str(), records[1].ended), ("stopped", None));
        assert_eq!(records[0].status, "completed");
    }

    #[test]
    fn a_log_survives_a_restart_and_goes_with_its_undone_turn() {
        let session = format!("sub-test-{}", std::process::id());
        let mut logs = Logs::default();
        logs.prompt(&session, "a1", "Look for the bug");
        assert!(!logs.apply(&session, "a1", &Ev::TextDelta { id: "m".into(), text: "Loo".into() }));
        assert!(logs.apply(&session, "a1", &Ev::Text { id: "m".into(), text: "Looking.".into() }));
        logs.apply(&session, "a1", &Ev::ToolStart { id: "t".into(), name: "Bash".into(), title: "ls".into(), input: Default::default() });
        logs.apply(&session, "a1", &Ev::ToolEnd { id: "t".into(), ok: false, output: String::new(), diff: None });
        logs.flush(&session);
        let mut again = Logs::default();
        let shown: Vec<(String, String, Option<String>)> = again.entries(&session, "a1").iter().map(|e| (e.role.clone(), e.text.clone(), e.state.clone())).collect();
        assert_eq!(shown, [
            ("user".into(), "Look for the bug".into(), None),
            ("assistant".into(), "Looking.".into(), None),
            ("tool".into(), "Bash\tls".into(), Some("failed".into())),
        ]);
        assert!(log_file(&session, "../escape").is_none());
        let mut records = vec![Record { id: "a1".into(), turn: 2, ..Default::default() }];
        keep_turns(&session, &mut records, 1);
        assert!(records.is_empty() && Logs::default().entries(&session, "a1").is_empty());
        let _ = std::fs::remove_dir_all(log_dir(&session).unwrap());
    }
}
