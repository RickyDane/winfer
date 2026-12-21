//! The JSON lines `winfer code --serve` speaks (`harness::event::{Ev, Cmd}`), as the web UI saw them.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::compaction;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    #[serde(rename = "ask")]
    Ask,
    #[serde(rename = "auto-edit")]
    AutoEdit,
    // The serialized ids stay "yolo" / "yolo-plan" (stored settings, wire to older peers);
    // "autopilot" / "autopilot-plan" are accepted too. Only the user-facing label changed.
    #[serde(rename = "yolo", alias = "autopilot")]
    Autopilot,
    #[serde(rename = "plan")]
    Plan,
    #[serde(rename = "yolo-plan", alias = "autopilot-plan")]
    AutopilotPlan,
}

impl Mode {
    pub const ALL: [Mode; 5] = [Mode::Ask, Mode::AutoEdit, Mode::Plan, Mode::AutopilotPlan, Mode::Autopilot];

    pub fn id(self) -> &'static str {
        match self {
            Mode::Ask => "ask",
            Mode::AutoEdit => "auto-edit",
            Mode::Autopilot => "yolo",
            Mode::Plan => "plan",
            Mode::AutopilotPlan => "yolo-plan",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Ask => "Ask",
            Mode::AutoEdit => "Auto-edit",
            Mode::Autopilot => "Autopilot",
            Mode::Plan => "Plan",
            Mode::AutopilotPlan => "Autopilot plan",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Mode::Ask => "Ask before edits, commands and network",
            Mode::AutoEdit => "File edits go through; commands still ask",
            Mode::Plan => "Read-only: plan without changing anything",
            Mode::AutopilotPlan => "Plan; tools run without approval",
            Mode::Autopilot => "Nothing asks",
        }
    }

    /// A mode from its id. Also takes the user-facing names, any case, spaces for dashes:
    /// "autopilot", "autopilot plan", "yolo plan" (the old name stays as an alias).
    pub fn parse(id: &str) -> Option<Mode> {
        let norm = id.trim().to_lowercase().replace([' ', '_'], "-");
        let norm = match norm.as_str() {
            "autopilot" => "yolo",
            "autopilot-plan" => "yolo-plan",
            "autoedit" => "auto-edit",
            other => other,
        };
        Mode::ALL.into_iter().find(|m| m.id() == norm)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct QuestionOption {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Question {
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Approval {
    pub id: String,
    /// The call's arguments (an MCP tool's own), when the agent sends them.
    #[serde(default)]
    pub input: Option<serde_json::Value>,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub diff: Option<String>,
    #[serde(default)]
    pub questions: Vec<Question>,
    /// The plan file a plan-mode hand-over asks to approve: shown in the file viewer.
    #[serde(default)]
    pub plan_file: Option<String>,
    /// The subagent that asks; None: the conversation itself.
    #[serde(default)]
    pub task: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Todo {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub status: String,
}

impl Todo {
    /// Nothing is left to do on it.
    pub fn settled(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "skipped" | "failed")
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct TaskEv {
    pub id: String,
    #[serde(default)]
    pub tool_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub tools: Option<u64>,
    #[serde(default)]
    pub last: Option<String>,
    /// running | done | failed | stopped
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub output_file: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub model: Option<String>,
    /// The subagent that started this one.
    #[serde(default)]
    pub parent: Option<String>,
    /// What a subagent was asked to do.
    #[serde(default)]
    pub prompt: Option<String>,
}

/// A subagent of a saved conversation, as `restore` lists it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubRecord {
    pub id: String,
    pub parent: Option<String>,
    pub tool_id: Option<String>,
    pub title: String,
    pub agent: String,
    pub model: Option<String>,
    pub status: String,
    pub tools: u64,
    /// Unix seconds.
    pub started: u64,
    pub ended: Option<u64>,
    /// Which of the user's messages (1-based) it was started in.
    pub turn: u32,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub window: u64,
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub cached: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cost: Option<f64>,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub turn_input: Option<u64>,
    #[serde(default)]
    pub turn_cached: Option<u64>,
    #[serde(default)]
    pub turn_streamed: Option<u64>,
    #[serde(default)]
    pub turn_active_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub updated: f64,
    #[serde(default)]
    pub messages: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ModelInfo {
    pub spec: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub tokens: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ContextPart {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Restored {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub from_model: Option<String>,
    #[serde(default)]
    pub from_actual: Option<String>,
    #[serde(default)]
    pub to_model: Option<String>,
    /// A user message: how long its turn worked, if that was recorded.
    #[serde(default)]
    pub ms: Option<u64>,
    /// A notice: the compaction it tells of.
    #[serde(default)]
    pub compaction: Option<compaction::Report>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Ev {
    Session { id: String },
    Model { model: String },
    Mode { mode: Mode },
    TextDelta { id: String, text: String },
    Text { id: String, text: String },
    ReasoningDelta { id: String, text: String },
    ReasoningEnd { #[serde(default)] id: String },
    ToolStart { id: String, name: String, #[serde(default)] title: String, #[serde(default)] input: Value },
    ToolOutput { id: String, chunk: String },
    ToolEnd { id: String, #[serde(default)] ok: bool, #[serde(default)] output: String, #[serde(default)] diff: Option<String> },
    Approval(Approval),
    Task(TaskEv),
    Todos { todos: Vec<Todo> },
    Skills { skills: Vec<String> },
    Usage(Usage),
    Notice { text: String, #[serde(default)] compaction: Option<compaction::Report> },
    /// More about the running or latest compaction: what its summary goes on with, the whole
    /// summary, or the context's size after it.
    CompactionUpdate { #[serde(default)] text: Option<String>, #[serde(default)] summary: Option<String>, #[serde(default)] after: Option<u64> },
    Error { text: String },
    TurnStart,
    /// `ms`: how long winfer code counted the turn working, when it says.
    TurnDone { #[serde(default)] ms: Option<u64> },
    Exited { text: String },
    Undone { #[serde(default)] files: Option<Vec<String>>, #[serde(default)] error: Option<String> },
    BgNote { text: String },
    Ready {
        session: String,
        #[serde(default)]
        backend_session: Option<String>,
        #[serde(default)]
        title: Option<String>,
        model: String,
        mode: Mode,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        ultracode: bool,
        #[serde(default)]
        subagent_model: Option<String>,
        #[serde(default)]
        subagent_effort: Option<String>,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        trim_at: Option<u64>,
        #[serde(default)]
        compact_at: Option<u64>,
        #[serde(default)]
        mcp: Option<Vec<String>>,
    },
    Sessions { sessions: Vec<SessionInfo> },
    ContextBreakdown { tokens: u64, #[serde(default)] parts: Option<Vec<ContextPart>> },
    Btw { id: String, #[serde(default)] answer: Option<String>, #[serde(default)] error: Option<String> },
    /// `posts`: a swarm board's posts, read (its board task only).
    TaskLog { id: String, #[serde(default)] text: Option<String>, #[serde(default)] file: Option<String>, #[serde(default)] posts: Option<Vec<super::swarm::BoardPost>> },
    Models { models: Vec<ModelInfo> },
    Files { files: Vec<String> },
    /// `quiet`: only shown, not resumed (a settled thread's agent stands by).
    Restore { transcript: Vec<Restored>, #[serde(default)] subagents: Vec<SubRecord>, #[serde(default)] quiet: bool },
    /// Something one subagent did: not part of the conversation itself.
    Sub { task: String, event: Box<Ev> },
    /// A subagent's saved transcript, asked for with [`Cmd::SubLog`].
    SubLog { id: String, #[serde(default)] entries: Vec<Restored> },
    /// A message the user sent; `images` are data URLs.
    User { text: String, #[serde(default)] images: Vec<String> },
    Cleared,
    Answered { id: String },
    Handoff {
        from_model: String,
        #[serde(default)]
        from_actual: Option<String>,
        to_model: String,
        #[serde(default)]
        replace: bool,
    },
    HandoffCancel,
    /// The Claude Code / Codex account the session runs on ("": none); `from`: the label of the
    /// one it left because that one is out of usage.
    Account { #[serde(default)] id: String, #[serde(default)] label: String, #[serde(default)] from: Option<String> },
    /// Out of usage: when the session continues (unix ms; None once it did) and how many
    /// messages wait to be sent.
    LimitWait { #[serde(default)] until: Option<u64>, #[serde(default)] queued: usize },
    #[serde(other)]
    Unknown,
}

/// A pasted or dropped image: base64 without the `data:` prefix.
#[derive(Clone, Debug)]
pub struct ImageData {
    pub mime: String,
    pub data: String,
}

#[derive(Clone, Debug)]
pub struct FileData {
    pub name: String,
    pub data: Option<String>,
    pub path: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Decision {
    Allow,
    Always,
    Deny,
}

/// Commands to the session, as the JSON line the process reads.
#[derive(Clone, Debug)]
pub enum Cmd {
    Send { text: String, images: Vec<ImageData>, files: Vec<FileData>, skill: Option<String>, steer: bool },
    Interrupt,
    Approve { id: String, decision: Decision },
    Answer { id: String, answers: Vec<String> },
    SetModel(String),
    SetEffort(Option<String>),
    SetUltracode(bool),
    SetSubagent { model: Option<String>, effort: Option<String> },
    SetMode(Mode),
    /// A temporary [`Cmd::SetMode`] (narrowing a turn): not saved with the chat.
    SetModeOnce(Mode),
    /// Ends [`Cmd::SetModeOnce`]: back to what ran before, which winfer code reports.
    EndModeOnce,
    Compact,
    Undo { files: bool },
    StopTask(String),
    /// Move to this account (by id) now and carry on there (stops a usage-limit wait).
    Failover(String),
    New,
    SetCompaction { trim: Option<u64>, compact: Option<u64> },
    Diff,
    Btw { id: String, question: String },
    Export(String),
    Sessions,
    ContextBreakdown { tokens: u64 },
    TaskLog(String),
    SubLog(String),
    Resume(String),
    Files,
}

impl Cmd {
    pub fn json(&self) -> Value {
        match self {
            Cmd::Send { text, images, files, skill, steer } => {
                let mut v = json!({ "type": if *steer { "steer" } else { "send" }, "text": text });
                if let Some(s) = skill {
                    v["skill"] = json!(s);
                }
                if !images.is_empty() {
                    v["images"] = images.iter().map(|i| json!({ "mime": i.mime, "data": i.data })).collect();
                }
                if !files.is_empty() {
                    v["files"] = files.iter().map(|f| match (&f.path, &f.data) {
                        (Some(p), _) => json!({ "name": f.name, "path": p }),
                        (None, d) => json!({ "name": f.name, "data": d }),
                    }).collect();
                }
                v
            }
            Cmd::Interrupt => json!({ "type": "interrupt" }),
            Cmd::Failover(account) => json!({ "type": "failover", "account": account }),
            Cmd::Approve { id, decision } => json!({ "type": "approve", "id": id, "decision": match decision { Decision::Allow => "allow", Decision::Always => "always", Decision::Deny => "deny" } }),
            Cmd::Answer { id, answers } => json!({ "type": "answer", "id": id, "answers": answers }),
            Cmd::SetModel(m) => json!({ "type": "set_model", "model": m }),
            Cmd::SetEffort(e) => json!({ "type": "set_effort", "effort": e }),
            Cmd::SetUltracode(on) => json!({ "type": "set_ultracode", "ultracode": on }),
            Cmd::SetSubagent { model, effort } => json!({ "type": "set_subagent", "model": model, "effort": effort }),
            Cmd::SetMode(m) => json!({ "type": "set_mode", "mode": m.id() }),
            Cmd::SetModeOnce(m) => json!({ "type": "set_mode", "mode": m.id(), "persist": false }),
            Cmd::EndModeOnce => json!({ "type": "set_mode", "persist": false }),
            Cmd::Compact => json!({ "type": "compact" }),
            Cmd::Undo { files } => json!({ "type": "undo", "files": files }),
            Cmd::StopTask(id) => json!({ "type": "stop_task", "id": id }),
            Cmd::New => json!({ "type": "new" }),
            Cmd::SetCompaction { trim, compact } => {
                let mut v = json!({ "type": "set_compaction" });
                if let Some(t) = trim {
                    v["trim"] = json!(t);
                }
                if let Some(c) = compact {
                    v["compact"] = json!(c);
                }
                v
            }
            Cmd::Diff => json!({ "type": "diff" }),
            Cmd::Btw { id, question } => json!({ "type": "btw", "id": id, "question": question }),
            Cmd::Export(md) => json!({ "type": "export", "markdown": md }),
            Cmd::Sessions => json!({ "type": "sessions" }),
            Cmd::ContextBreakdown { tokens } => json!({ "type": "context_breakdown", "tokens": tokens }),
            Cmd::TaskLog(id) => json!({ "type": "task_log", "id": id }),
            Cmd::SubLog(id) => json!({ "type": "sub_log", "id": id }),
            Cmd::Resume(id) => json!({ "type": "resume", "id": id }),
            Cmd::Files => json!({ "type": "files" }),
        }
    }

    /// The line written to the process.
    pub fn line(&self) -> String {
        format!("{}\n", self.json())
    }
}

/// Mirrors `tui::app::COMMANDS`.
pub const COMMANDS: [(&str, &str); 24] = [
    ("/model", "Switch model (ChatGPT, Claude, Codex, Muse)"),
    ("/subagent-model", "Model sub-agents run on while the main model orchestrates"),
    ("/effort", "Set reasoning effort"),
    ("/ultracode", "Toggle Ultracode multi-agent mode (Claude, Codex & Gemini)"),
    ("/mode", "Permission mode: ask, auto-edit, plan, autopilot-plan, autopilot"),
    ("/new", "Start a new conversation"),
    ("/resume", "Resume a past session"),
    ("/btw", "Ask a side question about this session without interrupting the turn"),
    ("/compact", "Summarize the conversation to free context"),
    ("/compaction", "When to trim and auto-compact (% of context)"),
    ("/undo", "Undo the last turn: its messages and file changes"),
    ("/init", "Create an AGENTS.md for this project"),
    ("/review", "Review uncommitted changes"),
    ("/diff", "Show uncommitted git changes"),
    ("/cost", "Token usage, context breakdown and cost"),
    ("/copy", "Copy the last reply"),
    ("/export", "Save the conversation as Markdown"),
    ("/agents", "Sub-agents and background tasks (ctrl+g)"),
    ("/tasks", "Background shells and their output (ctrl+b)"),
    ("/mcp", "MCP servers in use"),
    ("/status", "Session, model and directory"),
    ("/sidebar", "Plan in a sidebar on wide panes (on/off)"),
    ("/login", "How to sign in to each backend"),
    ("/help", "Keys and commands"),
];

pub const INIT_PROMPT: &str = "Analyze this codebase and create an AGENTS.md file at the repository root with concise guidance for coding agents: what the project is, how it's laid out, how to build, run, test and lint it, code style and conventions, and anything non-obvious. If one exists, improve it instead.";
pub const REVIEW_PROMPT: &str = "Review the uncommitted changes in this repository (git diff, including staged). Look for bugs, regressions, missing edge cases and unclear code. Report findings ranked by severity with file:line references. Don't change any files.";

/// One line of the process's output, as an event; anything else is the process talking past the
/// protocol (a crash, a warning) and shows as a notice.
pub fn parse_line(line: &str) -> Option<Ev> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if line.starts_with('{') {
        if let Ok(ev) = serde_json::from_str::<Ev>(line) {
            return Some(ev);
        }
    }
    Some(Ev::Notice { text: line.to_string(), compaction: None })
}

/// Splits a byte stream into lines, keeping the partial tail for the next chunk.
#[derive(Default)]
pub struct LineBuffer {
    buf: Vec<u8>,
}

impl LineBuffer {
    /// The complete lines in `bytes` (with what an earlier push left unfinished). Linear in the
    /// input: a replayed history can be megabytes of lines in one push.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut lines = Vec::new();
        let mut start = 0;
        for (i, b) in self.buf.iter().enumerate() {
            if *b == b'\n' || *b == b'\r' {
                lines.push(String::from_utf8_lossy(&self.buf[start..i]).into_owned());
                start = i + 1;
            }
        }
        self.buf.drain(..start);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events() {
        let ev = parse_line(r#"{"type":"text_delta","id":"a","text":"hi"}"#).unwrap();
        assert!(matches!(ev, Ev::TextDelta { ref text, .. } if text == "hi"));
        let ev = parse_line(r#"{"type":"approval","id":"x","tool":"Bash","title":"ls","detail":"","questions":[]}"#).unwrap();
        assert!(matches!(ev, Ev::Approval(a) if a.id == "x"));
        assert!(matches!(parse_line(r#"{"type":"from_the_future"}"#), Some(Ev::Unknown)));
        assert!(matches!(parse_line("panic: oh no"), Some(Ev::Notice { .. })));
        assert!(parse_line("  ").is_none());
    }

    #[test]
    fn autopilot_keeps_the_old_wire_ids_and_accepts_the_new_names() {
        // Ids on the wire and in stored settings stay "yolo" / "yolo-plan".
        assert_eq!(Mode::Autopilot.id(), "yolo");
        assert_eq!(Mode::AutopilotPlan.id(), "yolo-plan");
        assert_eq!(serde_json::to_value(Mode::Autopilot).unwrap(), "yolo");
        assert_eq!(serde_json::to_value(Mode::AutopilotPlan).unwrap(), "yolo-plan");
        // Old and new ids both load.
        for (raw, want) in [("yolo", Mode::Autopilot), ("autopilot", Mode::Autopilot), ("yolo-plan", Mode::AutopilotPlan), ("autopilot-plan", Mode::AutopilotPlan)] {
            assert_eq!(serde_json::from_value::<Mode>(json!(raw)).unwrap(), want, "{raw}");
            assert_eq!(Mode::parse(raw), Some(want), "{raw}");
        }
        // Voice / slash command spellings.
        for (raw, want) in [("Autopilot", Mode::Autopilot), ("autopilot plan", Mode::AutopilotPlan), ("Yolo", Mode::Autopilot), ("yolo plan", Mode::AutopilotPlan), (" Auto-edit ", Mode::AutoEdit)] {
            assert_eq!(Mode::parse(raw), Some(want), "{raw}");
        }
        assert_eq!(Mode::parse("nonsense"), None);
        let ev = parse_line(r#"{"type":"ready","session":"s1","model":"m","mode":"autopilot","cwd":"/x","branch":null}"#).unwrap();
        assert!(matches!(ev, Ev::Ready { mode: Mode::Autopilot, .. }));
    }

    #[test]
    fn no_user_facing_mode_text_says_yolo() {
        for m in Mode::ALL {
            for text in [m.label(), m.hint()] {
                assert!(!text.to_lowercase().contains("yolo"), "{text}");
            }
        }
        assert_eq!(Mode::Autopilot.label(), "Autopilot");
        assert_eq!(Mode::AutopilotPlan.label(), "Autopilot plan");
        assert!(COMMANDS.iter().all(|(n, d)| !n.to_lowercase().contains("yolo") && !d.to_lowercase().contains("yolo")));
    }

    #[test]
    fn ready_carries_the_session() {
        let ev = parse_line(r#"{"type":"ready","session":"s1","model":"claude/opus","mode":"auto-edit","cwd":"/x","branch":"main"}"#).unwrap();
        let Ev::Ready { mode, branch, .. } = ev else { panic!() };
        assert_eq!(mode, Mode::AutoEdit);
        assert_eq!(branch.as_deref(), Some("main"));
    }

    #[test]
    fn commands_are_lines() {
        let c = Cmd::Send { text: "hi".into(), images: vec![], files: vec![], skill: None, steer: true };
        assert_eq!(c.json()["type"], "steer");
        assert!(c.line().ends_with('\n'));
        assert_eq!(Cmd::SetMode(Mode::AutopilotPlan).json()["mode"], "yolo-plan");
        assert_eq!(Cmd::SetEffort(None).json()["effort"], Value::Null);
        assert_eq!(Cmd::SetUltracode(true).json()["type"], "set_ultracode");
        assert_eq!(Cmd::SetUltracode(true).json()["ultracode"], true);
    }

    #[test]
    fn line_buffer_keeps_partial_lines() {
        let mut b = LineBuffer::default();
        assert_eq!(b.push(b"{\"a\":1}\n{\"b\""), ["{\"a\":1}"]);
        assert_eq!(b.push(b":2}\r\n"), ["{\"b\":2}", ""]);
    }
}
