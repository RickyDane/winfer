//! App state and input handling for the `winfer code` TUI.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use serde_json::json;

use super::anim::Tween;
use super::composer::Composer;
use super::picker::{PickItem, PickKind, Picker};
use super::selection::{self, Clicks, Selection};
use super::transcript::{Block, Item, NoticeKind, Status};
use crate::harness::backend::{self, Handle, Kind, Opts};
use crate::harness::checkpoint::{self, Done, Job};
use crate::harness::config::{self, Config};
use crate::harness::event::{Approval, Cmd, Compaction, Decision, Ev, Mode, ModelInfo, Skill, TaskEv, Todo, Tps, Usage, UserMsg};
use crate::harness::session::{self, Entry, Saved};
use crate::harness::tools;

pub enum Msg {
    Term(Event),
    Agent(u64, Ev),
    Models(Vec<ModelInfo>),
    Files(Vec<String>),
    Shell { id: String, command: String, output: String, ok: bool },
    Checkpoint(Done),
    /// A `/btw` side question's answer.
    Btw { id: String, answer: Result<String, String> },
}

/// A `/btw` side question, shown in its own modal (not the transcript, where it would get lost
/// while the agent works).
pub struct Btw {
    pub id: String,
    pub question: String,
    /// None while it's being answered.
    pub answer: Option<Result<String, String>>,
    /// The modal is showing; closing it early reopens it when the answer arrives.
    pub open: bool,
    /// Lines scrolled down in the answer.
    pub scroll: u16,
    pub started: Instant,
}

/// A background task's output, opened from the task list (`/tasks`, ctrl+b): its log, re-read
/// while it shows so it follows the process live.
pub struct TaskLog {
    /// The task, as the task list's value (its card id, else its task id).
    pub value: String,
    pub title: String,
    /// The log's tail, without terminal escapes.
    pub text: String,
    /// Lines scrolled up from the end; 0 follows new output.
    pub scroll: u16,
    /// Last re-read of the log.
    pub read: Option<Instant>,
}

/// Bytes of a log the output view shows at most (its tail).
pub(crate) const TASK_LOG_MAX: u64 = 256 * 1024;

/// The last `max` bytes of a file, starting at a line boundary when cut.
pub(crate) fn read_tail(path: &Path, max: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let offset = len.saturating_sub(max);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(if offset > 0 { text.split_once('\n').map_or(text.as_ref(), |(_, tail)| tail) } else { &text }.to_string())
}

/// Log text as a terminal would leave it: escapes dropped and a carriage return (progress bars)
/// overwriting the line it's on.
pub(crate) fn clean_log(raw: &str) -> String {
    raw.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let line = line.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");
            tools::strip_ansi(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A user turn, for /undo: its message in the transcript and whether the workspace was
/// snapshotted before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    pub id: u64,
    /// The user's message in `items`.
    pub item: usize,
    /// Handed to the backend (queued and starting turns aren't yet).
    pub sent: bool,
    /// The checkpoint thread snapshotted the workspace before it.
    pub checkpoint: bool,
}

pub struct Launch {
    pub model: String,
    pub resume: Option<String>,
    pub cont: bool,
    pub prompt: Option<String>,
    pub mode: Option<Mode>,
    pub system: Option<String>,
    /// `--effort`: for this launch's chat, unless a resumed one kept its own.
    pub effort: Option<String>,
}

pub(crate) const BTW_SYSTEM: &str = "You answer a quick side question from the user about their ongoing coding-agent session, \
shown below as a transcript (it may still be in progress). Answer only from the transcript, briefly and directly. \
You can't run tools or change anything; if the transcript doesn't tell, say so.";
/// How much of the transcript a `/btw` question sees, newest first.
pub(crate) const BTW_CONTEXT_BYTES: usize = 120_000;

pub const COMMANDS: [(&str, &str); 27] = [
    ("/model", "Switch model (ChatGPT, Claude, Codex, Muse)"),
    ("/fast", "Toggle fast mode (increased usage)"),
    ("/subagent-model", "Model sub-agents run on while the main model orchestrates"),
    ("/effort", "Set reasoning effort (ctrl+r cycles)"),
    ("/mode", "Permission mode: ask, auto-edit, plan, yolo-plan, yolo"),
    ("/new", "Start a new conversation"),
    ("/resume", "Resume a past session"),
    ("/btw", "Ask a side question about this session without interrupting the turn"),
    ("/compact", "Summarize the conversation to free context"),
    ("/compaction", "When to trim and auto-compact (% of context)"),
    ("/undo", "Undo the last turn: its messages and file changes"),
    ("/revert", "Same as /undo"),
    ("/init", "Create an AGENTS.md for this project"),
    ("/diff", "Show uncommitted git changes"),
    ("/cost", "Token usage and cost"),
    ("/copy", "Copy the last reply"),
    ("/export", "Save the conversation as Markdown"),
    ("/agents", "Sub-agents running and finished (ctrl+g)"),
    ("/tasks", "Background shells running and finished (ctrl+b)"),
    ("/mcp", "MCP servers in use"),
    ("/login", "How to sign in to each backend"),
    ("/help", "Keys and commands"),
    ("/clear", "Clear the screen and start over"),
    ("/review", "Review uncommitted changes"),
    ("/status", "Session, model and directory"),
    ("/sidebar", "Show the plan in a right sidebar when wide (on/off)"),
    ("/quit", "Exit"),
];

/// How long a turn that outlived its background tasks waits for the turn on their report.
const REPORT_GRACE: Duration = Duration::from_secs(15);

const VERBS: [&str; 10] = ["Orbiting", "Charting", "Drifting", "Calibrating", "Navigating", "Stargazing", "Launching", "Docking", "Transmitting", "Warping"];

pub struct Completion {
    pub items: Vec<PickItem>,
    pub selected: usize,
    pub start: usize,
    pub slash: bool,
}

/// A subagent as the status bar and `/agents` show it.
pub struct Subagent<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub status: Status,
    pub started: Instant,
    pub ended: Option<Instant>,
    /// Tool calls it has made so far and the latest one (while it runs).
    pub steps: usize,
    pub last: &'a str,
    /// The model it runs on ("" if unknown).
    pub model: &'a str,
    /// Index of its card in `App::items`.
    pub item: usize,
}

/// A task the backend runs on its own, as its events describe it (see `Ev::Task`).
#[derive(Debug, Clone)]
pub struct Task {
    pub id: String,
    pub tool_id: Option<String>,
    pub title: String,
    /// What a background task is for, when the agent said.
    pub description: String,
    pub agent: bool,
    pub status: Status,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub tools: usize,
    pub last: String,
    pub output_file: Option<PathBuf>,
    pub exit_code: Option<i32>,
    /// The model a subagent runs on, when the backend says.
    pub model: String,
    polled: Option<Instant>,
}

/// Tool cards that are subagents: Claude Code's Task/Agent tool, Codex's subagents and
/// winfer code's `agent` tool all show as "Agent".
pub fn is_subagent(name: &str) -> bool {
    matches!(name, "Agent" | "Task")
}

/// Progress through an approval's questions (Claude Code's AskUserQuestion); `approval_choice`
/// is the highlighted row: an option, or the last row for a typed answer.
#[derive(Debug, Default)]
pub struct Answering {
    /// The question on screen.
    pub index: usize,
    /// Options ticked so far (multi-select questions).
    pub picked: Vec<usize>,
    /// The typed answer.
    pub other: String,
    /// Answers to the questions before this one.
    pub answers: Vec<String>,
}

pub struct App {
    pub tx: Sender<Msg>,
    pub epoch: Instant,
    pub cwd: PathBuf,
    pub branch: Option<String>,
    pub config: Config,
    pub items: Vec<Item>,
    pub composer: Composer,
    pub kind: Kind,
    pub model: String,
    pub actual_model: String,
    pub handle: Option<Handle>,
    generation: u64,
    pub alive: bool,
    pub busy: bool,
    pub turn_started: Instant,
    /// Output speed of the running turn.
    pub tps: Tps,
    /// The user's turn is still going: its agent turn ended while background tasks ran, so a
    /// turn the backend starts on their reports continues it (same clock) rather than a new one.
    pub turn_open: bool,
    pub verb: &'static str,
    pub approvals: VecDeque<Approval>,
    pub approval_choice: usize,
    pub answering: Answering,
    pub picker: Option<Picker>,
    pub btw: Option<Btw>,
    /// A background task's output, open over the transcript.
    pub task_log: Option<TaskLog>,
    pub overlay: Tween,
    pub completion: Option<Completion>,
    pub todos: Vec<Todo>,
    /// When every step of the plan got done (it shows briefly, then hides).
    pub plan_done: Option<Instant>,
    /// The plan above the prompt shows every step (else one compact line); click or ctrl+x.
    pub plan_open: bool,
    /// Screen rows of the plan above the prompt, from the last draw (for clicks).
    pub plan_rows: Option<(u16, u16)>,
    /// Background tasks (subagents keep running after their Agent card's call returns).
    pub tasks: Vec<Task>,
    pub usage: Usage,
    pub ctx_shown: Tween,
    pub queue: Vec<UserMsg>,
    pub toast: Option<(String, Instant, NoticeKind)>,
    pub models: Vec<ModelInfo>,
    pub files: Vec<String>,
    /// Skills the backend can run, invoked as `/name args`.
    pub skills: Vec<Skill>,
    pub scroll: usize,
    /// A clicked card's item and the transcript row its header sat on: the next draw keeps it there,
    /// so the card opens downward and pushes what follows past the bottom.
    pub anchor: Option<(usize, usize)>,
    /// How far `scroll` may exceed the transcript's height for a held card (only ever shrinks).
    pub hold: usize,
    /// Text marked with the mouse in the transcript, and where the transcript was last drawn.
    pub selection: Option<Selection>,
    pub view: selection::View,
    /// The settled part of the transcript as last rendered.
    pub tcache: super::view::TranscriptCache,
    /// First transcript line of each item (usize::MAX if it drew nothing), from the last draw.
    pub item_rows: Vec<usize>,
    clicks: Clicks,
    pub expanded: bool,
    pub quit_armed: Option<Instant>,
    pub quit: bool,
    pub saved: Saved,
    /// This launch's `--mode`/`--yolo`.
    launch_mode: Option<Mode>,
    system: Option<String>,
    shell_context: Vec<String>,
    shell_seq: u64,
    hooked: bool,
    /// The backend session and where it's kept (transcript or log), for winfer's context breakdown.
    usage_source: Option<(String, String)>,
    /// When usage was last sent to winfer, and whether newer usage waits: live counts can come
    /// several times a second, the header only needs a few.
    usage_sent: Option<Instant>,
    usage_unsent: bool,
    /// Whether winfer was last told this pane is working (a turn or background task runs).
    reported_working: bool,
    /// Snapshots the workspace around turns, for /undo (None in tests).
    checkpoints: Option<checkpoint::Worker>,
    /// User turns of this backend session, oldest first.
    pub turns: Vec<Turn>,
    next_turn: u64,
    /// The message waiting for its turn's snapshot before it goes to the backend.
    starting: Option<(u64, UserMsg)>,
    /// An undo was sent to the backend and not yet answered.
    undoing: bool,
}

impl App {
    pub fn new(tx: Sender<Msg>, launch: Launch) -> App {
        let mut app = App::blank(tx, &launch);
        let reply = app.tx.clone();
        app.checkpoints = Some(checkpoint::Worker::start(app.cwd.clone(), checkpoint::store(), session::new_id(), move |d| {
            let _ = reply.send(Msg::Checkpoint(d));
        }));
        let resume = launch.resume.clone().or_else(|| {
            launch.cont.then(|| session::list().into_iter().find(|s| s.cwd == app.saved.cwd).map(|s| s.id)).flatten()
        });
        match resume.and_then(|id| session::load(&id)) {
            Some(saved) => app.restore(saved, launch.effort.as_deref(), true),
            None => app.start_backend(None),
        }
        app.load_async();
        if let Some(p) = launch.prompt.filter(|p| !p.trim().is_empty()) {
            app.composer.set(&p);
            app.submit();
        }
        app
    }

    /// The app without a backend running yet.
    pub fn blank(tx: Sender<Msg>, launch: &Launch) -> App {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut config = Config::load();
        if let Some(m) = launch.mode {
            config.mode = m;
        }
        // `config.model`, `config.effort` and `config.mode` are this chat's from here on; none is
        // written back.
        let mode = Some(config.mode);
        config.effort = session::effort_level(&session::pick_effort(None, launch.effort.as_deref(), config.effort.as_deref()));
        let spec = if !launch.model.is_empty() { launch.model.clone() } else { config.model.clone() };
        let (kind, model) = backend::parse_spec(&spec);
        let branch = git_branch(&cwd);
        let mut app = App {
            tx,
            epoch: Instant::now(),
            cwd: cwd.clone(),
            branch,
            config,
            items: Vec::new(),
            composer: Composer::default(),
            kind,
            model,
            actual_model: String::new(),
            handle: None,
            generation: 0,
            alive: false,
            busy: false,
            turn_started: Instant::now(),
            tps: Tps::default(),
            turn_open: false,
            verb: VERBS[0],
            approvals: VecDeque::new(),
            approval_choice: 0,
            answering: Answering::default(),
            picker: None,
            btw: None,
            task_log: None,
            overlay: Tween::new(0.0),
            completion: None,
            todos: Vec::new(),
            plan_done: None,
            plan_open: false,
            plan_rows: None,
            tasks: Vec::new(),
            usage: Usage::default(),
            ctx_shown: Tween::new(0.0),
            queue: Vec::new(),
            toast: None,
            models: Vec::new(),
            files: Vec::new(),
            skills: Vec::new(),
            scroll: 0,
            anchor: None,
            hold: 0,
            selection: None,
            view: selection::View::default(),
            tcache: Default::default(),
            item_rows: Vec::new(),
            clicks: Clicks::default(),
            expanded: false,
            quit_armed: None,
            quit: false,
            saved: Saved { id: session::new_id(), created: session::now(), cwd: cwd.to_string_lossy().into_owned(), mode, ..Default::default() },
            launch_mode: launch.mode,
            system: launch.system.clone(),
            shell_context: Vec::new(),
            shell_seq: 0,
            hooked: false,
            usage_source: None,
            usage_sent: None,
            usage_unsent: false,
            reported_working: false,
            checkpoints: None,
            turns: Vec::new(),
            next_turn: 0,
            starting: None,
            undoing: false,
        };
        app.saved.model = app.spec();
        app
    }

    pub fn spec(&self) -> String {
        if self.model.is_empty() { self.kind.id().to_string() } else { format!("{}/{}", self.kind.id(), self.model) }
    }

    /// Speed is part of the selected spec; backend model reports may omit the suffix.
    pub fn is_fast(&self) -> bool {
        let model = if self.model.is_empty() { &self.actual_model } else { &self.model };
        model.strip_suffix("-fast").is_some_and(|base| !base.is_empty())
    }

    fn load_async(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Models(backend::all_models()));
        });
        let tx = self.tx.clone();
        let cwd = self.cwd.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Files(project_files(&cwd)));
        });
    }

    fn start_backend(&mut self, resume: Option<String>) {
        self.skills.clear();
        if let Some(h) = self.handle.take() {
            h.send(Cmd::Shutdown);
            for task in self.tasks.iter_mut().filter(|t| !t.agent && t.status == Status::Running) {
                task.status = Status::Failed;
                task.ended = Some(Instant::now());
            }
            self.sync_shell_cards();
        }
        self.generation += 1;
        let generation = self.generation;
        let (etx, erx) = channel::<Ev>();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for ev in erx {
                if tx.send(Msg::Agent(generation, ev)).is_err() {
                    break;
                }
            }
        });
        let opts = Opts {
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            effort: self.config.effort.clone(),
            ultracode: self.config.ultracode,
            mode: self.config.mode,
            resume,
            system: self.system.clone(),
            mcp: config::mcp_servers(&self.config),
            allowed_commands: self.config.allowed_commands.clone(),
            trim_at: self.config.trim_at,
            compact_at: self.config.compact_at,
            bg_owner: String::new(),
            sub_model: self.config.subagent_for(self.kind.id()).0,
            sub_effort: self.config.subagent_for(self.kind.id()).1,
            account: backend::account_for(self.kind, &self.model, self.saved.account.as_deref()),
        };
        self.saved.account = opts.account.clone();
        self.handle = Some(backend::start(self.kind, opts, etx));
        self.alive = true;
        self.busy = false;
        self.turn_open = false;
        self.approvals.clear();
        self.report_status();
    }

    fn send(&self, cmd: Cmd) {
        if let Some(h) = &self.handle {
            h.send(cmd);
        }
    }

    pub fn notice(&mut self, text: impl Into<String>, kind: NoticeKind) {
        self.items.push(Item::new(Block::Notice { text: text.into(), kind }));
        self.scroll = 0;
    }

    pub fn toast(&mut self, text: impl Into<String>, kind: NoticeKind) {
        self.toast = Some((text.into(), Instant::now(), kind));
    }

    /// Whether anything on screen is moving (the loop ticks fast only then).
    pub fn animating(&self) -> bool {
        self.working()
            || self.items.is_empty()
            || self.overlay.moving()
            || self.picker.is_some()
            || self.btw.as_ref().is_some_and(|b| b.open)
            || self.task_log.is_some()
            || self.ctx_shown.moving()
            || !self.approvals.is_empty()
            || self.toast.as_ref().is_some_and(|t| t.1.elapsed() < Duration::from_millis(4000))
            || self.items.iter().rev().take(8).any(Item::animated)
    }

    // ---- agent events ----

    fn find(&mut self, pred: impl Fn(&Block) -> bool) -> Option<&mut Item> {
        self.items.iter_mut().rev().take(400).find(|i| pred(&i.block))
    }

    fn end_reasoning(&mut self) {
        for item in self.items.iter_mut().rev().take(20) {
            if let Block::Reasoning { ended, .. } = &mut item.block {
                if ended.is_none() {
                    *ended = Some(Instant::now());
                    item.touch();
                }
            }
        }
    }

    pub fn on_agent(&mut self, generation: u64, ev: Ev) {
        if generation != self.generation {
            return;
        }
        self.apply_agent(ev);
        self.report_status();
    }

    /// Whether the agent is doing anything: a turn runs, or a subagent or shell it started in
    /// the background still does (Claude Code ends the turn before those finish).
    pub fn working(&self) -> bool {
        self.busy || self.background_running() || self.awaiting_report()
    }

    pub fn background_running(&self) -> bool {
        self.running_subagents() > 0 || self.running_shells() > 0
    }

    /// The turn outlived its background work, which just ended: the backend starts a turn on its
    /// report next, so the agent isn't done yet. Bounded, in case no report turn comes.
    fn awaiting_report(&self) -> bool {
        self.turn_open
            && !self.busy
            && self.tasks.iter().filter_map(|t| t.ended).any(|ended| ended.elapsed() < REPORT_GRACE)
    }

    /// Tells winfer when the pane starts or stops working, so it isn't "done" while background
    /// tasks still run, nor in the moment between their end and the turn on their report.
    pub fn report_status(&mut self) {
        let working = self.working();
        if working == self.reported_working {
            return;
        }
        self.reported_working = working;
        if working {
            // Saved as the turn starts (and after each tool) too, so winfer's phone thread
            // shows the prompt and progress before the turn ends.
            self.save();
            hook("turn_start", json!({ "session_id": self.saved.id }));
        } else {
            let reply = self.items.iter().rev().find_map(|i| match &i.block {
                Block::Assistant { text, .. } => Some(text.clone()),
                _ => None,
            });
            hook("turn_done", json!({ "session_id": self.saved.id, "last_assistant_message": reply.unwrap_or_default() }));
        }
    }

    /// Where the backend keeps this session's conversation: Claude Code's transcript, Codex's
    /// session log, the ChatGPT backend's saved items. Looked up once per backend session.
    fn usage_source(&mut self) -> Option<String> {
        if std::env::var("WINFER_PANE_ID").map_or(true, |p| p.is_empty()) {
            return None;
        }
        let session = self.saved.backend_session.clone()?;
        if let Some((s, path)) = &self.usage_source {
            if *s == session {
                return Some(path.clone());
            }
        }
        let path = session_log(self.kind, &session, &self.saved.cwd)?;
        self.usage_source = Some((session, path.clone()));
        Some(path)
    }

    /// Sends context fill and spend to winfer for the pane header's meter and cost chip, with
    /// the backend and its session's log so winfer can break the context down and know whose
    /// plan limits apply.
    /// Sends the latest usage if it hasn't gone out yet and the last send was over half a second
    /// ago; the main loop calls it again, so what waits goes out shortly after.
    pub fn flush_usage(&mut self) {
        if !self.usage_unsent || self.usage_sent.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.usage_unsent = false;
        self.usage_sent = Some(Instant::now());
        let u = self.usage.clone();
        self.report_usage(&u);
    }

    fn report_usage(&mut self, u: &Usage) {
        let source = self.usage_source();
        let model = if self.actual_model.is_empty() { &self.model } else { &self.actual_model };
        report_usage(self.kind, model, source, u);
    }

    fn apply_agent(&mut self, ev: Ev) {
        match ev {
            Ev::Session(s) => {
                self.saved.backend_session = Some(s);
                if !self.hooked {
                    self.hooked = true;
                    // Claude Code names its session only once the first turn runs: "idle" then
                    // would mark the pane idle mid-turn (turn_start already carried the id).
                    if !self.reported_working {
                        hook("session_start", json!({ "session_id": self.saved.id }));
                    }
                }
            }
            Ev::Model(m) => self.actual_model = m,
            // This chat's only: the saved default mode stays what the user picked.
            Ev::Mode(m) => {
                self.config.mode = m;
                self.saved.mode = Some(m);
                self.save();
            }
            Ev::TextDelta { id, text } => {
                self.end_reasoning();
                match self.find(|b| matches!(b, Block::Assistant { id: i, .. } if *i == id)) {
                    Some(item) => {
                        if let Block::Assistant { text: t, .. } = &mut item.block {
                            t.push_str(&text);
                        }
                        item.touch();
                    }
                    None => self.items.push(Item::new(Block::Assistant { id, text })),
                }
            }
            Ev::Text { id, text } => {
                self.end_reasoning();
                match self.find(|b| matches!(b, Block::Assistant { id: i, .. } if *i == id)) {
                    Some(item) => {
                        if let Block::Assistant { text: t, .. } = &mut item.block {
                            *t = text;
                        }
                        item.touch();
                    }
                    None if !text.trim().is_empty() => self.items.push(Item::new(Block::Assistant { id, text })),
                    None => {}
                }
            }
            Ev::ReasoningDelta { id, text } => match self.find(|b| matches!(b, Block::Reasoning { id: i, .. } if *i == id)) {
                Some(item) => {
                    if let Block::Reasoning { text: t, ended, .. } = &mut item.block {
                        t.push_str(&text);
                        *ended = None;
                    }
                    item.touch();
                }
                None => self.items.push(Item::new(Block::Reasoning { id, text, started: Instant::now(), ended: None })),
            },
            Ev::ReasoningEnd { id } => {
                if id.is_empty() {
                    self.end_reasoning();
                } else if let Some(item) = self.find(|b| matches!(b, Block::Reasoning { id: i, .. } if *i == id)) {
                    if let Block::Reasoning { ended, .. } = &mut item.block {
                        if ended.is_none() {
                            *ended = Some(Instant::now());
                            item.touch();
                        }
                    }
                } else {
                    self.end_reasoning();
                }
            }
            Ev::ToolStart { id, name, title, .. } => {
                self.end_reasoning();
                if is_subagent(&name) {
                    for task in self.tasks.iter_mut().filter(|t| t.tool_id.as_deref() == Some(id.as_str())) {
                        task.agent = true;
                    }
                }
                if name == "Todos" || name == "TodoWrite" {
                    return;
                }
                match self.find(|b| matches!(b, Block::Tool { id: i, .. } if *i == id)) {
                    Some(item) => {
                        if let Block::Tool { name: n, title: t, .. } = &mut item.block {
                            if !name.is_empty() {
                                *n = name;
                            }
                            if !title.is_empty() {
                                *t = title;
                            }
                        }
                        item.touch();
                    }
                    None => self.items.push(Item::new(Block::Tool {
                        id,
                        name,
                        title,
                        output: String::new(),
                        diff: None,
                        status: Status::Running,
                        started: Instant::now(),
                        ended: None,
                    })),
                }
                self.sync_shell_cards();
            }
            Ev::ToolOutput { id, chunk } => {
                if let Some(item) = self.find(|b| matches!(b, Block::Tool { id: i, .. } if *i == id)) {
                    if let Block::Tool { output, .. } = &mut item.block {
                        if output.len() < 400_000 {
                            output.push_str(&chunk);
                        }
                    }
                    item.touch();
                }
            }
            Ev::ToolEnd { id, ok, output, diff } => {
                if let Some(item) = self.find(|b| matches!(b, Block::Tool { id: i, .. } if *i == id)) {
                    if let Block::Tool { output: o, diff: d, status, ended, .. } = &mut item.block {
                        if !output.is_empty() || o.is_empty() {
                            *o = output;
                        }
                        *d = diff;
                        *status = if ok { Status::Ok } else { Status::Failed };
                        *ended = Some(Instant::now());
                    }
                    item.touch();
                }
                self.sync_shell_cards();
                self.save();
            }
            Ev::Approval(a) => {
                if self.approvals.is_empty() {
                    self.approval_choice = 0;
                    self.answering = Answering::default();
                    let message = if a.questions.is_empty() { format!("{}: {}", a.tool, a.title) } else { a.title.clone() };
                    hook("needs_input", json!({ "session_id": self.saved.id, "message": message }));
                    bell();
                }
                self.approvals.push_back(a);
                self.scroll = 0;
            }
            Ev::Task(t) => self.on_task(t),
            // Subagents show as tasks here; their transcripts are for the app.
            Ev::Sub { .. } => {}
            Ev::Skills(s) => self.skills = s,
            Ev::Todos(t) => {
                let done = !t.is_empty() && t.iter().all(Todo::settled);
                self.plan_done = if done { self.plan_done.or(Some(Instant::now())) } else { None };
                self.todos = t;
            }
            Ev::Usage(u) => {
                let pct = if u.window > 0 { u.context as f32 / u.window as f32 } else { 0.0 };
                self.ctx_shown.set(pct, 600);
                if self.busy {
                    self.tps.sample(Instant::now(), u.turn_streamed);
                    self.tps.reported(u.turn_streamed, u.turn_active_ms);
                }
                self.usage = u;
                self.usage_unsent = true;
                self.flush_usage();
            }
            Ev::Notice(n) => self.notice(n, NoticeKind::Info),
            Ev::Compaction(c) => match c {
                Compaction::Started => self.notice("Compacting the conversation…", NoticeKind::Info),
                Compaction::Done(_) => self.notice("Context compacted.", NoticeKind::Info),
                Compaction::Failed(Some(e)) => self.notice(format!("Couldn't compact the context: {e}"), NoticeKind::Error),
                Compaction::Failed(None) => self.notice("Compacting stopped. Nothing was removed.", NoticeKind::Info),
                Compaction::Delta(_) | Compaction::Summary(_) => {}
            },
            Ev::Error(e) => self.notice(e, NoticeKind::Error),
            Ev::TurnStart => {
                if !self.busy {
                    self.busy = true;
                    // A turn on background tasks' reports continues the user's turn.
                    if !self.turn_open {
                        self.turn_open = true;
                        self.turn_started = Instant::now();
                        self.tps = Tps::default();
                        self.verb = VERBS[rand::random::<u32>() as usize % VERBS.len()];
                    }
                }
            }
            Ev::TurnDone => self.turn_done(),
            Ev::Undone(result) => self.undone(result),
            Ev::BgNote(note) => self.bg_note(note),
            Ev::Account { id, .. } => self.saved.account = Some(id),
            // The bridge says what it holds and when it continues in notices.
            Ev::LimitWait { .. } => {}
            Ev::Exited(reason) => {
                self.alive = false;
                self.busy = false;
                self.turn_open = false;
                self.approvals.clear();
                for task in &mut self.tasks {
                    if task.status == Status::Running {
                        task.status = Status::Failed;
                        task.ended = Some(Instant::now());
                    }
                }
                self.sync_shell_cards();
                self.finish_running();
                self.notice(format!("{reason}\nUse /model to pick another backend, or /new to retry."), NoticeKind::Error);
            }
        }
    }

    fn finish_running(&mut self) {
        self.end_reasoning();
        let background: Vec<_> = self.tasks.iter().filter(|t| t.status == Status::Running).filter_map(|t| t.tool_id.as_deref()).collect();
        for item in self.items.iter_mut().rev().take(50) {
            if let Block::Tool { id, status, ended, .. } = &mut item.block {
                if *status == Status::Running && !background.contains(&id.as_str()) {
                    *status = Status::Failed;
                    *ended = Some(Instant::now());
                    item.touch();
                }
            }
        }
    }

    fn turn_done(&mut self) {
        // The workspace as the turn left it (a later turn the backend starts on its own, e.g. on a
        // background task's report, counts as part of the last user turn).
        if let (Some(w), Some(t)) = (&self.checkpoints, self.turns.iter().rev().find(|t| t.sent && t.checkpoint)) {
            w.send(Job::End(t.id));
        }
        let was_busy = self.busy;
        self.busy = false;
        self.approvals.clear();
        self.finish_running();
        // Background tasks still running keep the turn open: the agent isn't idle yet, and the
        // backend may start a turn on their reports.
        // (Not after the user stopped everything: that ends the turn.)
        let settled = !self.turn_open || !self.background_running();
        if settled {
            self.turn_open = false;
        }
        // A thin rule with the turn's time, once the agent has shown something for it.
        if was_busy && settled && self.items.last().is_some_and(|i| !matches!(i.block, Block::User { .. } | Block::TurnTime { .. })) {
            self.items.push(Item::new(Block::TurnTime { took: self.turn_started.elapsed() }));
        }
        self.save();
        if !self.queue.is_empty() {
            let msg = self.queue.remove(0);
            self.dispatch(msg);
        } else if was_busy && !self.kind.native() && self.kind.compacts() && self.needs_compact() {
            // The ChatGPT backend compacts itself; the bridges are told to at the threshold.
            self.busy = true;
            self.send(Cmd::Compact);
        }
    }

    fn needs_compact(&self) -> bool {
        let p = self.config.compact_at as u64;
        p > 0 && self.usage.window > 0 && self.usage.context * 100 > self.usage.window * p
    }

    fn save(&mut self) {
        let mut transcript = Vec::new();
        for item in &self.items {
            let (role, text) = match &item.block {
                Block::User { text } => ("user", text.clone()),
                Block::Assistant { text, .. } => ("assistant", text.clone()),
                Block::Tool { id, name, title, status, .. } => {
                    // A background call returns at once; its task says how it really is.
                    let task = self.tasks.iter().find(|t| t.tool_id.as_deref() == Some(id.as_str()));
                    let state = match task.map_or(*status, |t| t.status) {
                        Status::Running => "running",
                        Status::Ok => "done",
                        Status::Failed => "failed",
                    };
                    let background = item.background || task.is_some();
                    transcript.push(Entry { role: "tool".into(), text: format!("{name}\t{title}"), state: Some(state.into()), background, ..Default::default() });
                    continue;
                }
                Block::Notice { text, kind: NoticeKind::Info } => ("notice", text.clone()),
                _ => continue,
            };
            transcript.push(Entry { role: role.into(), text, ..Default::default() });
        }
        // (A session whose only turn was undone is still saved, emptied.)
        if transcript.iter().all(|e| e.role != "user") && self.saved.transcript.is_empty() {
            return;
        }
        self.saved.transcript = transcript;
        self.saved.updated = session::now();
        self.saved.model = self.spec();
        self.saved.effort = Some(self.config.effort.clone().unwrap_or_else(|| "default".into()));
        self.saved.usage = Some(self.usage.clone());
        session::save(&self.saved);
    }

    /// `effort_flag` (the launch's `--effort`) only counts for a chat that never kept its own.
    /// `at_launch`: it's the chat the launch opens (see [`session::pick_mode`]).
    fn restore(&mut self, mut saved: Saved, effort_flag: Option<&str>, at_launch: bool) {
        let (own, live) = session::pick_mode(saved.mode, self.launch_mode, at_launch, Config::load().mode);
        saved.mode = Some(own);
        self.config.mode = live;
        let effort = session::pick_effort(saved.effort.as_deref(), effort_flag, Config::load().effort.as_deref());
        self.config.effort = session::effort_level(&effort);
        let (kind, model) = backend::parse_spec(&saved.model);
        self.kind = kind;
        self.model = model;
        self.usage = saved.restored_usage();
        self.ctx_shown.set(self.usage.context as f32 / self.usage.window.max(1) as f32, 0);
        self.usage_source = None;
        self.usage_sent = None;
        self.items.clear();
        for e in &saved.transcript {
            let block = match e.role.as_str() {
                "user" => Block::User { text: e.text.clone() },
                "assistant" => Block::Assistant { id: String::new(), text: e.text.clone() },
                "tool" => {
                    let (name, title) = e.text.split_once('\t').unwrap_or((&e.text, ""));
                    Block::Tool {
                        id: String::new(),
                        name: name.into(),
                        title: title.into(),
                        output: String::new(),
                        diff: None,
                        status: Status::Ok,
                        started: Instant::now(),
                        ended: Some(Instant::now()),
                    }
                }
                _ => Block::Notice { text: e.text.clone(), kind: NoticeKind::Info },
            };
            self.items.push(Item::new(block));
        }
        let resume = saved.backend_session.clone();
        self.saved = saved;
        self.report_usage(&self.usage.clone());
        self.forget_turns();
        self.notice(format!("Resumed session · {}", session::ago(self.saved.updated)), NoticeKind::Success);
        self.start_backend(resume);
    }

    // ---- sending ----

    /// Sends what's in the prompt. While the agent works it goes into the running turn (see
    /// [`Self::steer`]); an empty prompt then sends the queued messages that way instead.
    pub fn submit(&mut self) {
        self.submit_as(false);
    }

    /// `queue`: while the agent works, hold the message for after the turn instead of steering.
    pub fn submit_as(&mut self, queue: bool) {
        let (text, shown, mut images) = self.composer.take();
        self.completion = None;
        let trimmed = text.trim();
        if trimmed.is_empty() && images.is_empty() {
            if self.busy && !queue && !self.queue.is_empty() {
                self.steer_queued();
            }
            return;
        }
        self.config.push_history(shown.trim());
        let entry = shown.trim().to_string();
        Config::update(|c| c.push_history(&entry));
        let skill = self.skill_call(trimmed);
        if skill.is_none() && trimmed.starts_with('/') && !trimmed.starts_with("//") && !trimmed.contains('\n') {
            self.command(trimmed);
            return;
        }
        if let Some(cmd) = trimmed.strip_prefix('!') {
            self.shell(cmd.trim().to_string());
            return;
        }
        let text = match &skill {
            Some((_, args)) => args.clone(),
            None => text,
        };
        let mut full = text.clone();
        let attached = self.mentions(&text, &mut images);
        if !attached.is_empty() {
            full.push_str(&attached);
        }
        if !self.shell_context.is_empty() {
            full = format!("{}\n\n{full}", std::mem::take(&mut self.shell_context).join("\n\n"));
        }
        self.items.push(Item::new(Block::User { text: shown.trim_end().to_string() }));
        // A steering message is part of the running turn, not one of its own.
        let steer = self.busy && !queue;
        if !steer {
            self.turns.push(Turn { id: self.next_turn, item: self.items.len() - 1, sent: false, checkpoint: false });
            self.next_turn += 1;
        }
        if self.saved.title.is_empty() {
            self.saved.title = shown.lines().next().unwrap_or("").chars().take(80).collect();
        }
        self.scroll = 0;
        let msg = UserMsg { text: full, images, skill: skill.map(|(name, _)| name) };
        if steer {
            self.steer(vec![msg]);
        } else if self.busy {
            self.queue.push(msg);
        } else {
            self.dispatch(msg);
        }
    }

    /// Sends messages into the running turn: the model reads them at its next step, after the
    /// tool calls in flight, instead of once the turn is over.
    fn steer(&mut self, msgs: Vec<UserMsg>) {
        let mut msgs = msgs.into_iter();
        let Some(mut msg) = msgs.next() else { return };
        for m in msgs {
            msg.text = format!("{}\n\n{}", msg.text, m.text);
            msg.images.extend(m.images);
            msg.skill = None;
        }
        // The turn's first message still waits for its checkpoint: they go together.
        if let Some((_, first)) = &mut self.starting {
            first.text = format!("{}\n\n{}", first.text, msg.text);
            first.images.extend(msg.images);
            return;
        }
        self.send(Cmd::Steer(msg));
    }

    /// Sends the queued messages into the running turn now instead of after it.
    pub fn steer_queued(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        // Their turns become part of the running one (only queued turns are unsent while busy,
        // besides the one waiting for its checkpoint).
        let starting = self.starting.as_ref().map(|(id, _)| *id);
        self.turns.retain(|t| t.sent || Some(t.id) == starting);
        let msgs = std::mem::take(&mut self.queue);
        self.steer(msgs);
    }

    /// `/name args` → (name, args) when `name` is one of the backend's skills and not a built-in
    /// command (those win).
    fn skill_call(&self, line: &str) -> Option<(String, String)> {
        let rest = line.strip_prefix('/')?;
        let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if COMMANDS.iter().any(|(c, _)| c[1..] == *name) || !self.skills.iter().any(|s| s.name == name) {
            return None;
        }
        Some((name.to_string(), args.trim().to_string()))
    }

    fn dispatch(&mut self, mut msg: UserMsg) {
        // Compaction levels changed in the app's Settings apply from the next turn.
        let saved = Config::load();
        if (saved.trim_at, saved.compact_at) != (self.config.trim_at, self.config.compact_at) {
            self.config.trim_at = saved.trim_at;
            self.config.compact_at = saved.compact_at;
            self.send(Cmd::SetCompaction { trim: saved.trim_at, compact: saved.compact_at });
        }
        if let Some(pending) = self.saved.pending_handoff.take() {
            let branch = git_branch(&self.cwd);
            let git_status = crate::harness::handoff::git_status_short(&self.cwd);
            let notes = std::collections::HashMap::new();
            if let Some(digest) = crate::harness::handoff::build_digest(&crate::harness::handoff::HandoffContext {
                from_spec: &pending.from_spec,
                from_actual: pending.from_actual.as_deref(),
                to_spec: &pending.to_spec,
                cwd: &self.cwd,
                branch: branch.as_deref(),
                git_status: git_status.as_deref(),
                todos: &self.todos,
                transcript: &self.saved.transcript,
                tool_notes: &notes,
            }) {
                crate::harness::handoff::wrap_user_message(&mut msg, &digest);
            }
        }
        if !self.alive {
            // The new backend doesn't know the old one's turns.
            self.turns.retain(|t| !t.sent);
            self.start_backend(self.saved.backend_session.clone());
        }
        self.busy = true;
        self.turn_open = true;
        self.turn_started = Instant::now();
        self.tps = Tps::default();
        self.verb = VERBS[rand::random::<u32>() as usize % VERBS.len()];
        // Snapshot the workspace first, so /undo can put back whatever the turn changes.
        match (&self.checkpoints, self.turns.iter().find(|t| !t.sent).map(|t| t.id)) {
            (Some(w), Some(id)) => {
                w.send(Job::Begin(id));
                self.starting = Some((id, msg));
            }
            (_, id) => {
                if let Some(t) = self.turns.iter_mut().find(|t| Some(t.id) == id) {
                    t.sent = true;
                }
                self.send(Cmd::Send(msg));
            }
        }
    }

    /// The checkpoint thread's answers.
    pub fn on_checkpoint(&mut self, done: Done) {
        match done {
            Done::Began(id, ok) => {
                let Some((_, msg)) = self.starting.take_if(|(s, _)| *s == id) else { return };
                if let Some(t) = self.turns.iter_mut().find(|t| t.id == id) {
                    t.sent = true;
                    t.checkpoint = ok;
                }
                self.send(Cmd::Send(msg));
            }
            Done::Restored(Ok(paths)) => self.notice(undone_text(&paths), NoticeKind::Success),
            Done::Restored(Err(e)) => self.notice(format!("Undid the last turn, but couldn't restore its files: {e}"), NoticeKind::Error),
        }
    }

    /// A fresh conversation: nothing to undo.
    fn forget_turns(&mut self) {
        self.turns.clear();
        self.starting = None;
        self.undoing = false;
        if let Some(w) = &self.checkpoints {
            w.send(Job::Clear);
        }
    }

    /// /undo: drops the last turn from the conversation (the backend first, then the
    /// transcript) and puts back the files it changed.
    fn undo(&mut self) {
        if self.busy || self.starting.is_some() {
            self.toast("Wait for the turn to finish (or press Esc) before /undo.", NoticeKind::Error);
        } else if self.undoing {
            self.toast("Already undoing…", NoticeKind::Info);
        } else if !self.alive {
            self.toast("The agent isn't running; nothing to undo.", NoticeKind::Error);
        } else if let Some(turn) = self.turns.last() {
            self.undoing = true;
            // Without a workspace snapshot, the backend reverts what file changes it tracked.
            self.send(Cmd::Undo { files: !turn.checkpoint });
        } else {
            self.toast("Nothing to undo in this session.", NoticeKind::Info);
        }
    }

    /// The backend's answer to /undo.
    fn undone(&mut self, result: Result<Vec<String>, String>) {
        self.undoing = false;
        let files = match result {
            Ok(files) => files,
            Err(e) => return self.notice(format!("Couldn't undo: {e}"), NoticeKind::Error),
        };
        let Some(turn) = self.turns.pop() else { return };
        // The transcript goes back to before the message, which returns to the prompt to edit.
        if let Some(Block::User { text }) = self.items.get(turn.item).map(|i| &i.block) {
            let text = text.clone();
            self.items.truncate(turn.item);
            if self.composer.text.trim().is_empty() {
                self.composer.set(&text);
            }
        }
        self.todos.clear();
        self.approvals.clear();
        self.scroll = 0;
        self.selection = None;
        match &self.checkpoints {
            Some(w) if turn.checkpoint => w.send(Job::Restore(turn.id)),
            _ => self.notice(undone_text(&files), NoticeKind::Success),
        }
        self.save();
    }

    /// `@path` mentions: images are attached, small text files inlined.
    fn mentions(&self, text: &str, images: &mut Vec<PathBuf>) -> String {
        mentions(&self.cwd, self.kind, text, images)
    }

    fn shell(&mut self, command: String) {
        if command.is_empty() {
            return;
        }
        self.shell_seq += 1;
        let id = format!("shell-{}", self.shell_seq);
        self.items.push(Item::new(Block::Tool {
            id: id.clone(),
            name: tools::shell_display().into(),
            title: command.clone(),
            output: String::new(),
            diff: None,
            status: Status::Running,
            started: Instant::now(),
            ended: None,
        }));
        self.scroll = 0;
        let tx = self.tx.clone();
        let cwd = self.cwd.clone();
        std::thread::spawn(move || {
            let stop = std::sync::atomic::AtomicBool::new(false);
            let out = tools::run_shell(&command, &cwd, Duration::from_secs(600), &stop, &|_| {});
            let _ = tx.send(Msg::Shell { id, command, output: out.output, ok: out.ok });
        });
    }

    /// `/btw <question>`: answered on the side by a separate, tool-less call that sees the
    /// session so far. The running turn isn't interrupted and the agent never sees it.
    fn btw(&mut self, question: String) {
        if question.is_empty() {
            self.toast("Usage: /btw <question about this session>", NoticeKind::Error);
            return;
        }
        self.shell_seq += 1;
        let id = format!("btw-{}", self.shell_seq);
        self.btw = Some(Btw { id: id.clone(), question: question.clone(), answer: None, open: true, scroll: 0, started: Instant::now() });
        self.overlay = Tween::new(0.0);
        self.overlay.set(1.0, 180);
        let system = BTW_SYSTEM.to_string();
        let user = format!(
            "<session cwd=\"{}\" status=\"{}\">\n{}\n</session>\n\nQuestion: {question}",
            self.cwd.to_string_lossy(),
            if self.busy { "the agent is still working on the last message" } else { "idle" },
            self.btw_context(BTW_CONTEXT_BYTES),
        );
        let (provider, model) = (self.kind.id(), self.model.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let answer = crate::llm::respond(provider, &model, &system, &user);
            let _ = tx.send(Msg::Btw { id, answer });
        });
    }

    /// The transcript as plain text for a `/btw` question, keeping its most recent `max` bytes.
    fn btw_context(&self, max: usize) -> String {
        let mut out = String::new();
        for item in &self.items {
            match &item.block {
                Block::User { text } => out.push_str(&format!("[user]\n{text}\n\n")),
                Block::Assistant { text, .. } => out.push_str(&format!("[assistant]\n{text}\n\n")),
                Block::Tool { name, title, output, diff, .. } => {
                    let body = diff.as_deref().unwrap_or(output).trim();
                    out.push_str(&format!("[tool {name}] {title}\n{}\n\n", tools::clip(body, 1500)));
                }
                _ => {}
            }
        }
        if out.len() > max {
            let start = out.ceil_char_boundary(out.len() - max);
            out = format!("… [earlier conversation omitted] …\n{}", &out[start..]);
        }
        out.trim_end().to_string()
    }

    /// A `/btw` answer: (re)opens its modal. Answers to replaced questions are dropped.
    pub fn on_btw(&mut self, id: String, answer: Result<String, String>) {
        let Some(b) = self.btw.as_mut().filter(|b| b.id == id) else { return };
        b.answer = Some(answer.map(|a| a.trim().to_string()));
        if !b.open {
            b.open = true;
            b.scroll = 0;
            self.overlay = Tween::new(0.0);
            self.overlay.set(1.0, 180);
        }
    }

    /// Keys while the `/btw` modal shows. Closing it before the answer arrives keeps waiting.
    fn btw_key(&mut self, k: KeyEvent) {
        let Some(b) = &mut self.btw else { return };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                if b.answer.is_some() {
                    self.btw = None;
                } else {
                    b.open = false;
                    self.toast("The answer opens when it's ready.", NoticeKind::Info);
                }
            }
            KeyCode::Char('c') if ctrl => {
                if b.answer.is_some() {
                    self.btw = None;
                } else {
                    b.open = false;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => b.scroll = b.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => b.scroll = b.scroll.saturating_add(1),
            KeyCode::PageUp => b.scroll = b.scroll.saturating_sub(10),
            KeyCode::PageDown | KeyCode::Char(' ') => b.scroll = b.scroll.saturating_add(10),
            KeyCode::Home | KeyCode::Char('g') => b.scroll = 0,
            KeyCode::Char('y') => {
                if let Some(Ok(a)) = &b.answer {
                    copy(a);
                    self.toast("Copied the answer.", NoticeKind::Success);
                }
            }
            _ => {}
        }
    }

    /// The `/btw` modal is showing and takes the keys.
    pub fn btw_showing(&self) -> bool {
        self.picker.is_none() && self.task_log.is_none() && self.btw.as_ref().is_some_and(|b| b.open)
    }

    pub fn on_shell(&mut self, id: String, command: String, output: String, ok: bool) {
        if let Some(item) = self.find(|b| matches!(b, Block::Tool { id: i, .. } if *i == id)) {
            if let Block::Tool { output: o, status, ended, .. } = &mut item.block {
                *o = output.clone();
                *status = if ok { Status::Ok } else { Status::Failed };
                *ended = Some(Instant::now());
            }
            item.touch();
        }
        self.shell_context.push(format!("<shell command=\"{command}\">\n{}\n</shell>", tools::clip(&output, 3000)));
    }

    // ---- commands ----

    fn command(&mut self, line: &str) {
        let (cmd, arg) = line.split_once(' ').map(|(c, a)| (c, a.trim())).unwrap_or((line, ""));
        match cmd {
            "/help" | "/?" => self.help(),
            "/fast" => self.toggle_fast(),
            "/model" | "/models" => {
                if arg.is_empty() {
                    self.open_models();
                } else {
                    self.switch_model(arg);
                }
            }
            "/subagent-model" | "/submodel" => {
                let mut words = arg.split_whitespace();
                match words.next() {
                    None => self.open_sub_models(),
                    Some("main" | "default" | "same") => self.set_subagent("", None),
                    Some(m) => {
                        let m = m.strip_prefix(&format!("{}/", self.kind.id())).unwrap_or(m).to_string();
                        self.set_subagent(&m, words.next());
                    }
                }
            }
            "/effort" => {
                if arg.is_empty() {
                    self.open_effort();
                } else {
                    self.set_effort(arg);
                }
            }
            "/mode" | "/permissions" => match arg {
                "" => self.open_modes(),
                m => match serde_json::from_value::<Mode>(json!(m)) {
                    Ok(m) => self.set_mode(m),
                    Err(_) => self.toast("Modes: ask, auto-edit, plan, yolo-plan, yolo", NoticeKind::Error),
                },
            },
            "/new" | "/clear" | "/reset" => self.new_session(),
            "/resume" | "/sessions" => self.open_sessions(),
            "/compact" => {
                if self.busy {
                    self.toast("Wait for the turn to finish.", NoticeKind::Error);
                } else {
                    self.send(Cmd::Compact);
                }
            }
            "/btw" => self.btw(arg.to_string()),
            "/compaction" | "/autocompact" => self.compaction_command(arg),
            "/undo" | "/revert" => self.undo(),
            "/init" => {
                let prompt = "Analyze this codebase and create an AGENTS.md file at the repository root with concise guidance for coding agents: what the project is, how it's laid out, how to build, run, test and lint it, code style and conventions, and anything non-obvious. If one exists, improve it instead.";
                self.composer.set(prompt);
                self.submit_as(true);
            }
            "/review" => {
                let prompt = "Review the uncommitted changes in this repository (git diff, including staged). Look for bugs, regressions, missing edge cases and unclear code. Report findings ranked by severity with file:line references. Don't change any files.";
                self.composer.set(prompt);
                self.submit_as(true);
            }
            "/diff" => self.diff(),
            "/cost" | "/usage" => self.cost(),
            "/status" => self.status(),
            "/sidebar" => {
                let on = match arg {
                    "on" => true,
                    "off" => false,
                    _ => !self.config.plan_sidebar,
                };
                self.config.plan_sidebar = on;
                config::Config::update(|c| c.plan_sidebar = on);
                self.toast(if on { "Plan sidebar on (shows when the pane is wide enough)" } else { "Plan sidebar off" }, NoticeKind::Success);
            }
            "/agents" | "/subagents" => self.open_agents(),
            "/tasks" | "/shells" | "/bashes" => self.open_tasks(),
            "/copy" => self.copy_last(),
            "/export" => self.export(),
            "/mcp" => {
                let servers = config::mcp_servers(&self.config);
                let text = if servers.is_empty() {
                    "No MCP servers. Add them under \"mcpServers\" in ~/Library/Application Support/dev.winfer.app/harness/config.json (inside winfer, its own server is added automatically).".to_string()
                } else {
                    format!("MCP servers: {}", servers.keys().cloned().collect::<Vec<_>>().join(", "))
                };
                self.notice(text, NoticeKind::Info);
            }
            "/login" => self.notice(
                "ChatGPT: winfer → Settings → AI → Sign in with ChatGPT.\nClaude Code: run `claude` once and /login (its own subscription or API key).\nCodex: run `codex login`.",
                NoticeKind::Info,
            ),
            "/quit" | "/exit" | "/q" => self.quit = true,
            _ => self.toast(format!("Unknown command {cmd} — try /help"), NoticeKind::Error),
        }
    }

    fn help(&mut self) {
        let mut s = String::from("Keys\n  enter send · shift/alt+enter or ctrl+j newline · esc interrupt · ctrl+c clear/quit\n  shift+tab permission mode · ctrl+o expand details · ctrl+p command palette · ctrl+t model · ctrl+r effort · ctrl+g sub-agents · ctrl+b background tasks (ctrl+x there stops one) · ctrl+x plan (or click it)\n  ↑/↓ history · pgup/pgdn or wheel scroll · @ attach file · ctrl+v paste image · ! run shell command\n  drag to select and copy · double-click a word · triple-click a line · shift+drag for the terminal's own selection\n\nCommands\n");
        for (c, d) in COMMANDS {
            s.push_str(&format!("  {c:<10} {d}\n"));
        }
        self.notice(s.trim_end().to_string(), NoticeKind::Info);
    }

    pub fn open_models(&mut self) {
        let current = self.spec();
        let mut items: Vec<PickItem> = self
            .models
            .iter()
            .map(|m| {
                let group = match m.spec.split('/').next().and_then(Kind::from_id) {
                    Some(Kind::ChatGpt) => "ChatGPT account",
                    Some(k) => k.label(),
                    None => "Codex",
                };
                let tier = super::view::ModelTier::of(&m.spec, &m.detail).glyph();
                PickItem::new(format!("{tier} {}", m.label), m.detail.clone(), m.spec.clone()).group(group).current(m.spec == current)
            })
            .collect();
        if items.is_empty() {
            items.push(PickItem::new(current.clone(), "current", current.clone()).current(true));
        }
        let mut p = Picker::new(PickKind::Model, "Model", items);
        p.loading = self.models.is_empty();
        self.open(p);
    }

    /// `/subagent-model`: the current backend's models, for its subagents.
    fn open_sub_models(&mut self) {
        if !matches!(self.kind, Kind::ChatGpt | Kind::Local | Kind::Claude | Kind::Codex) {
            self.toast(format!("{}'s sub-agents run on its main model.", self.kind.label()), NoticeKind::Info);
            return;
        }
        let (cur, _) = self.config.subagent_for(self.kind.id());
        let cur = cur.unwrap_or_default();
        let prefix = format!("{}/", self.kind.id());
        let mut items = vec![PickItem::new("Same as main model", "sub-agents inherit the model you orchestrate with", "").current(cur.is_empty())];
        items.extend(self.models.iter().filter_map(|m| {
            let id = m.spec.strip_prefix(&prefix)?;
            let tier = super::view::ModelTier::of(&m.spec, &m.detail).glyph();
            Some(PickItem::new(format!("{tier} {}", m.label), m.detail.clone(), id).current(id == cur))
        }));
        let mut p = Picker::new(PickKind::SubModel, "Sub-agent model", items);
        p.loading = self.models.is_empty();
        self.open(p);
    }

    /// The subagents' effort for `model`, from its efforts (or the usual levels).
    fn open_sub_effort(&mut self, model: &str) {
        let spec = format!("{}/{model}", self.kind.id());
        let (_, cur) = self.config.subagent_for(self.kind.id());
        let cur = cur.unwrap_or_default();
        let levels: Vec<String> = match self.models.iter().find(|m| m.spec == spec).and_then(|m| m.efforts.clone()) {
            Some(e) => e,
            None => self.effort_levels().iter().filter(|l| !l.is_empty()).map(|l| l.to_string()).collect(),
        };
        let mut items = vec![PickItem::new("Default", "the model's default", format!("{model}\t")).current(cur.is_empty())];
        items.extend(levels.iter().map(|l| PickItem::new(l.clone(), "", format!("{model}\t{l}")).current(*l == cur)));
        self.open(Picker::new(PickKind::SubEffort, "Sub-agent effort", items));
    }

    /// Sets the model ("" = the main one) and effort the current backend's subagents run on.
    fn set_subagent(&mut self, model: &str, effort: Option<&str>) {
        let model = Some(model.trim().to_string()).filter(|m| !m.is_empty());
        let effort = effort.map(str::to_string).filter(|e| !e.is_empty() && e != "default");
        let kind = self.kind.id();
        let (m, e) = (model.clone(), effort.clone());
        self.config.set_subagent(kind, m.clone(), e.clone());
        Config::update(|c| c.set_subagent(kind, m, e));
        self.send(Cmd::SetSubagent { model: model.clone(), effort: effort.clone() });
        let text = match (&model, &effort) {
            (None, _) => "Sub-agents: same as main model".to_string(),
            (Some(m), None) => format!("Sub-agents: {}", super::view::friendly_model(m)),
            (Some(m), Some(e)) => format!("Sub-agents: {} · {e}", super::view::friendly_model(m)),
        };
        self.toast(text, NoticeKind::Success);
    }

    fn open_effort(&mut self) {
        let cur = self.config.effort.clone().unwrap_or_default();
        let items = [("", "Default", "the model's default"), ("minimal", "Minimal", "fastest"), ("low", "Low", ""), ("medium", "Medium", ""), ("high", "High", "deeper reasoning"), ("xhigh", "Extra high", "hardest problems"), ("max", "Max", "Claude only")]
            .iter()
            .map(|(v, l, d)| PickItem::new(*l, *d, *v).current(*v == cur))
            .collect();
        self.open(Picker::new(PickKind::Effort, "Reasoning effort", items));
    }

    fn open_modes(&mut self) {
        let cur = self.config.mode;
        let items = [
            (Mode::Ask, "Ask", "ask before edits, commands and network"),
            (Mode::AutoEdit, "Auto-edit", "file edits go through; commands ask"),
            (Mode::Plan, "Plan", "read-only: explore and plan, no changes"),
            (Mode::YoloPlan, "Yolo-plan", "plan without approving tool calls; still no edits"),
            (Mode::Yolo, "Yolo", "nothing asks — be careful"),
        ]
        .iter()
        .map(|(m, l, d)| PickItem::new(*l, *d, m.label()).current(*m == cur))
        .collect();
        self.open(Picker::new(PickKind::Mode, "Permission mode", items));
    }

    fn open_sessions(&mut self) {
        let cwd = self.saved.cwd.clone();
        let mut list = session::list();
        list.sort_by_key(|s| (s.cwd != cwd, std::cmp::Reverse(s.updated)));
        let items: Vec<PickItem> = list
            .into_iter()
            .take(200)
            .map(|s| {
                let title = if s.title.is_empty() { "(untitled)".to_string() } else { s.title.clone() };
                let here = if s.cwd == cwd { String::new() } else { format!(" · {}", tools::short_path(&s.cwd)) };
                PickItem::new(title, format!("{} · {}{here}", session::ago(s.updated), s.model), s.id.clone())
                    .group(if s.cwd == cwd { "This directory" } else { "Elsewhere" })
            })
            .collect();
        if items.is_empty() {
            self.toast("No saved sessions yet.", NoticeKind::Info);
            return;
        }
        self.open(Picker::new(PickKind::Session, "Resume session", items));
    }

    /// `/compaction`, `/compaction trim 50`, `/compaction full off`.
    fn compaction_command(&mut self, arg: &str) {
        let mut parts = arg.split_whitespace();
        match (parts.next(), parts.next()) {
            (None, _) => self.open_compaction(),
            (Some(which @ ("trim" | "micro" | "full" | "compact" | "auto")), Some(value)) => {
                let percent = match value.trim_end_matches('%') {
                    "off" | "0" => Some(0),
                    v => v.parse::<u8>().ok().filter(|p| (10..=99).contains(p)),
                };
                match percent {
                    Some(p) => self.set_compaction(matches!(which, "trim" | "micro"), p),
                    None => self.toast("Use a percentage from 10 to 99, or off", NoticeKind::Error),
                }
            }
            (Some("trim" | "micro"), None) => self.open_percent(PickKind::TrimAt),
            (Some("full" | "compact" | "auto"), None) => self.open_percent(PickKind::CompactAt),
            _ => self.toast("Usage: /compaction [trim|full] [percent|off]", NoticeKind::Error),
        }
    }

    fn open_compaction(&mut self) {
        let pct = |p: u8| if p == 0 { "off".to_string() } else { format!("at {p}% of context") };
        let items = vec![
            PickItem::new("Micro-compact", format!("{} · trims old tool output", pct(self.config.trim_at)), "trim"),
            PickItem::new("Full compact", format!("{} · summarizes the conversation", pct(self.config.compact_at)), "full"),
        ];
        self.open(Picker::new(PickKind::Compaction, "Compaction", items));
    }

    fn open_percent(&mut self, kind: PickKind) {
        let (title, current) = match kind {
            PickKind::TrimAt => ("Micro-compact at", self.config.trim_at),
            _ => ("Full compact at", self.config.compact_at),
        };
        let mut items = vec![PickItem::new("Off", "never", "0").current(current == 0)];
        for p in (30..=95).step_by(5) {
            let note = match (kind, p) {
                (PickKind::TrimAt, 60) | (PickKind::CompactAt, 85) => "default",
                _ => "",
            };
            items.push(PickItem::new(format!("{p}%"), note, p.to_string()).current(current == p));
        }
        self.open(Picker::new(kind, title, items));
    }

    fn set_compaction(&mut self, trim: bool, percent: u8) {
        let set = move |c: &mut Config| if trim { c.trim_at = percent } else { c.compact_at = percent };
        set(&mut self.config);
        Config::update(set);
        self.send(Cmd::SetCompaction { trim: self.config.trim_at, compact: self.config.compact_at });
        let what = if trim { "Micro-compact" } else { "Full compact" };
        let when = if percent == 0 { "off".to_string() } else { format!("at {percent}%") };
        let mut msg = format!("{what} {when}");
        let (t, c) = (self.config.trim_at, self.config.compact_at);
        if t > 0 && c > 0 && t >= c {
            msg.push_str(" — micro-compact won't run unless it's below full compact");
        }
        self.toast(msg, NoticeKind::Success);
    }

    /// Subagents of this conversation (Claude Code Task/Agent calls, Codex collab agents), read
    /// off their tool cards: running ones first, oldest first, then finished ones, newest first.
    pub fn subagents(&self) -> Vec<Subagent<'_>> {
        let mut out: Vec<Subagent> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(item, i)| match &i.block {
                Block::Tool { id, name, title, output, status, started, ended, .. } if is_subagent(name) && !id.is_empty() => {
                    // A background subagent's call returns at once; its task says how it really is.
                    let task = self.tasks.iter().find(|t| t.tool_id.as_deref() == Some(id.as_str()));
                    let call = *status;
                    let status = task.map_or(call, |t| t.status);
                    let running = status == Status::Running;
                    let ended = if running { None } else { task.and_then(|t| t.ended).or(*ended) };
                    // While its call runs (a foreground agent), Claude Code's bridge streams one
                    // line per tool the subagent calls; a backgrounded call's output is just a receipt.
                    let steps: Vec<&str> = if running && call == Status::Running { output.lines().filter(|l| !l.trim().is_empty()).collect() } else { Vec::new() };
                    let last = match task.filter(|t| !t.last.is_empty()) {
                        Some(t) => t.last.as_str(),
                        None => steps.last().copied().unwrap_or(""),
                    };
                    let model = task.map_or("", |t| t.model.as_str());
                    Some(Subagent { id, title, status, started: *started, ended, steps: steps.len().max(task.map_or(0, |t| t.tools)), last, model, item })
                }
                _ => None,
            })
            .collect();
        // Subagent tasks with no card (e.g. started before this session was resumed).
        for t in &self.tasks {
            let carded = t.tool_id.as_deref().is_some_and(|id| out.iter().any(|a| a.id == id));
            if t.agent && !carded {
                out.push(Subagent { id: &t.id, title: &t.title, status: t.status, started: t.started, ended: t.ended, steps: t.tools, last: &t.last, model: &t.model, item: usize::MAX });
            }
        }
        out.sort_by_key(|a| (a.status != Status::Running, if a.status == Status::Running { a.item as i64 } else { -(a.item as i64) }));
        out
    }

    pub fn running_subagents(&self) -> usize {
        self.subagents().iter().filter(|a| a.status == Status::Running).count()
    }

    #[cfg(test)]
    pub fn on_agent_task(&mut self, t: TaskEv) {
        self.on_task(t);
    }

    fn on_task(&mut self, t: TaskEv) {
        let i = match self.tasks.iter().position(|x| x.id == t.id) {
            Some(i) => i,
            None => {
                self.tasks.push(Task {
                    id: t.id.clone(),
                    tool_id: None,
                    title: String::new(),
                    description: String::new(),
                    agent: false,
                    status: Status::Running,
                    started: Instant::now(),
                    ended: None,
                    tools: 0,
                    last: String::new(),
                    output_file: None,
                    exit_code: None,
                    model: String::new(),
                    polled: None,
                });
                self.tasks.len() - 1
            }
        };
        let task = &mut self.tasks[i];
        if t.tool_id.is_some() {
            task.tool_id = t.tool_id;
        }
        if let Some(title) = t.title {
            task.title = title;
        }
        if let Some(d) = t.description {
            task.description = d;
        }
        task.agent |= t.agent.is_some();
        task.agent |= task.tool_id.as_deref().is_some_and(|id| self.items.iter().any(|i| matches!(&i.block, Block::Tool { id: card, name, .. } if card == id && is_subagent(name))));
        if let Some(path) = t.output_file {
            task.output_file = Some(path.into());
        }
        if t.exit_code.is_some() {
            task.exit_code = t.exit_code;
        }
        if let Some(n) = t.tools {
            task.tools = n as usize;
        }
        if let Some(l) = t.last {
            task.last = l;
        }
        if let Some(m) = t.model {
            task.model = m;
        }
        match t.status.as_deref() {
            Some("running" | "pending") if task.ended.is_none() => {
                task.status = Status::Running;
                task.ended = None;
            }
            Some("completed") => {
                task.status = Status::Ok;
                task.ended.get_or_insert_with(Instant::now);
            }
            Some("running" | "pending") => {}
            Some(_) => {
                task.status = Status::Failed;
                task.ended.get_or_insert_with(Instant::now);
            }
            None => {}
        }
        self.sync_shell_cards();
        self.poll_shell_output();
        // Background work starting or ending shows on winfer's phone thread.
        if t.status.is_some() && !self.saved.transcript.is_empty() {
            self.save();
        }
    }

    pub fn running_shells(&self) -> usize {
        self.tasks.iter().filter(|t| !t.agent && t.status == Status::Running).count()
    }

    fn sync_shell_cards(&mut self) {
        for task in self.tasks.iter().filter(|t| !t.agent) {
            if let Some(item) = self.items.iter_mut().find(|i| matches!(&i.block, Block::Tool { id, name, .. } if task.tool_id.as_deref() == Some(id) && matches!(super::transcript::tool_kind(name).1, super::transcript::ToolKind::Shell))) {
                if let Block::Tool { status, ended, title, .. } = &mut item.block {
                    if !item.background || *status != task.status || *ended != task.ended || item.exit_code != task.exit_code {
                        *status = task.status;
                        *ended = task.ended;
                        if !task.title.is_empty() {
                            *title = task.title.clone();
                        }
                        item.background = true;
                        item.exit_code = task.exit_code;
                        item.touch();
                    }
                }
            }
        }
    }

    /// Read a bounded tail at most once a second, including one final read on completion.
    pub fn poll_shell_output(&mut self) {
        for task in self.tasks.iter_mut().filter(|t| !t.agent && t.output_file.is_some()) {
            if task.polled.is_some_and(|at| if task.status == Status::Running { at.elapsed() < Duration::from_secs(1) } else { task.ended.is_none_or(|end| at >= end) }) {
                continue;
            }
            task.polled = Some(Instant::now());
            let Some(item) = self.items.iter_mut().find(|i| matches!(&i.block, Block::Tool { id, .. } if task.tool_id.as_deref() == Some(id))) else { continue };
            if let Ok(text) = read_tail(task.output_file.as_ref().unwrap(), 16_384) {
                if let Block::Tool { output, .. } = &mut item.block {
                    if *output != text {
                        *output = text;
                        item.touch();
                    }
                }
            }
        }
    }

    fn agent_items(&self) -> Vec<PickItem> {
        let now = Instant::now();
        self.subagents()
            .into_iter()
            .take(60)
            .map(|a| {
                let took = super::anim::elapsed(a.ended.unwrap_or(now).duration_since(a.started));
                let detail = match a.status {
                    Status::Running if a.steps > 0 => format!("{took} · {} tool{} · {}", a.steps, if a.steps == 1 { "" } else { "s" }, a.last),
                    Status::Running => format!("{took} · starting"),
                    Status::Ok => format!("done in {took}"),
                    Status::Failed => format!("stopped after {took}"),
                };
                let detail = if a.model.is_empty() { detail } else { format!("{} · {detail}", super::view::friendly_model(a.model)) };
                let label = if a.title.trim().is_empty() { "(sub-agent)".to_string() } else { a.title.to_string() };
                PickItem::new(label, detail, a.id).group(if a.status == Status::Running { "Running" } else { "Finished" })
            })
            .collect()
    }

    pub fn open_agents(&mut self) {
        let items = self.agent_items();
        if items.is_empty() {
            self.toast("No sub-agents in this conversation yet.", NoticeKind::Info);
            return;
        }
        self.open(Picker::new(PickKind::Agents, "Sub-agents", items));
    }

    /// Stops the running subagent picked in `/agents` (by its card id or task id).
    fn stop_agent(&mut self, value: &str) {
        let task = self.tasks.iter().find(|t| t.id == value || t.tool_id.as_deref() == Some(value));
        match task {
            Some(t) if t.status == Status::Running => {
                let id = t.id.clone();
                self.send(Cmd::StopTask(id));
                self.toast("Stopping sub-agent…", NoticeKind::Info);
            }
            Some(_) => self.toast("That sub-agent already finished.", NoticeKind::Info),
            // A foreground agent with no task: only interrupting the turn stops it.
            None => self.toast("Can't stop that one on its own; esc interrupts the turn.", NoticeKind::Info),
        }
    }

    /// Background shells (non-agent tasks): running ones first, oldest first, then finished
    /// ones, newest first. The value is the card id to jump to, else the task id.
    fn task_items(&self) -> Vec<PickItem> {
        let now = Instant::now();
        let mut shells: Vec<&Task> = self.tasks.iter().filter(|t| !t.agent).collect();
        shells.sort_by(|a, b| {
            let (ra, rb) = (a.status == Status::Running, b.status == Status::Running);
            rb.cmp(&ra).then_with(|| if ra { a.started.cmp(&b.started) } else { b.started.cmp(&a.started) })
        });
        shells
            .into_iter()
            .take(60)
            .map(|t| {
                let card = t.tool_id.as_deref().and_then(|id| {
                    self.items.iter().find_map(|i| match &i.block {
                        Block::Tool { id: card, title, output, .. } if card == id => Some((title.as_str(), output.as_str())),
                        _ => None,
                    })
                });
                let took = super::anim::elapsed(t.ended.unwrap_or(now).duration_since(t.started));
                let last = card.and_then(|(_, out)| out.lines().rev().find(|l| !l.trim().is_empty())).map(str::trim).unwrap_or("");
                let detail = match (t.status, t.exit_code) {
                    (Status::Running, _) if !last.is_empty() => format!("{took} · {last}"),
                    (Status::Running, _) => format!("{took} · running"),
                    (_, Some(code)) => format!("exit {code} after {took}"),
                    (Status::Ok, None) => format!("done in {took}"),
                    (_, None) => format!("stopped after {took}"),
                };
                let detail = if t.description.is_empty() { detail } else { format!("{} · {detail}", t.description) };
                let title = Some(t.title.trim()).filter(|s| !s.is_empty()).or_else(|| card.map(|(title, _)| title.trim()).filter(|s| !s.is_empty()));
                let label = title.unwrap_or("(background shell)").to_string();
                let value = t.tool_id.clone().unwrap_or_else(|| t.id.clone());
                PickItem::new(label, detail, value).group(if t.status == Status::Running { "Running" } else { "Finished" })
            })
            .collect()
    }

    pub fn open_tasks(&mut self) {
        let items = self.task_items();
        if items.is_empty() {
            self.toast("No background tasks in this conversation yet.", NoticeKind::Info);
            return;
        }
        self.open(Picker::new(PickKind::Tasks, "Background tasks", items));
    }

    /// Tells the agent what happened to one of its `bg` tasks: shown, and sent as the next message.
    fn bg_note(&mut self, note: String) {
        if !self.alive {
            return;
        }
        self.notice(note.clone(), NoticeKind::Info);
        let msg = UserMsg { text: format!("[winfer] {note}"), images: Vec::new(), skill: None };
        if self.busy {
            self.queue.push(msg);
        } else {
            self.dispatch(msg);
        }
    }

    /// Stops the running background shell picked in `/tasks` (by its card id or task id).
    fn stop_task(&mut self, value: &str) {
        let task = self.tasks.iter().find(|t| !t.agent && (t.id == value || t.tool_id.as_deref() == Some(value)));
        match task {
            Some(t) if t.status == Status::Running => {
                let id = t.id.clone();
                self.send(Cmd::StopTask(id));
                self.toast("Stopping background task…", NoticeKind::Info);
            }
            Some(_) => self.toast("That task already finished.", NoticeKind::Info),
            None => self.toast("Can't find that task.", NoticeKind::Info),
        }
    }

    /// The background shell a task list value names (its card id or task id).
    fn shell_task(&self, value: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| !t.agent && (t.id == value || t.tool_id.as_deref() == Some(value)))
    }

    /// Opens the output of the background shell picked in the task list.
    fn open_task_log(&mut self, value: &str, title: String) {
        if self.shell_task(value).is_none() {
            self.toast("Can't find that task.", NoticeKind::Info);
            return;
        }
        self.task_log = Some(TaskLog { value: value.to_string(), title, text: String::new(), scroll: 0, read: None });
        self.refresh_task_log();
        self.overlay = Tween::new(0.0);
        self.overlay.set(1.0, 180);
    }

    /// Re-reads the open task output (a few times a second while the task runs, once after it
    /// ends). Without a log file it shows the output its card has.
    pub fn refresh_task_log(&mut self) {
        let Some(log) = &self.task_log else { return };
        let Some(task) = self.shell_task(&log.value) else { return };
        let running = task.status == Status::Running;
        if log.read.is_some_and(|at| if running { at.elapsed() < Duration::from_millis(250) } else { task.ended.is_none_or(|end| at >= end + Duration::from_millis(500)) }) {
            return;
        }
        let from_file = task.output_file.as_deref().and_then(|p| read_tail(p, TASK_LOG_MAX).ok());
        let raw = from_file.or_else(|| {
            let id = task.tool_id.as_deref()?;
            self.items.iter().find_map(|i| match &i.block {
                Block::Tool { id: card, output, .. } if card == id => Some(output.clone()),
                _ => None,
            })
        });
        let Some(log) = &mut self.task_log else { return };
        log.read = Some(Instant::now());
        if let Some(raw) = raw {
            log.text = clean_log(&raw);
        }
    }

    /// The open task output's task, for its header.
    pub fn task_log_task(&self) -> Option<&Task> {
        self.task_log.as_ref().and_then(|l| self.shell_task(&l.value))
    }

    /// Keys while a task's output shows: scroll (0 follows new output), stop, jump to its card,
    /// copy; esc goes back to the task list.
    fn task_log_key(&mut self, k: KeyEvent) {
        let Some(log) = &mut self.task_log else { return };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => {
                self.task_log = None;
                self.open_tasks();
            }
            KeyCode::Char('c') if ctrl => self.task_log = None,
            KeyCode::Char('x') if ctrl => {
                let value = log.value.clone();
                self.stop_task(&value);
            }
            KeyCode::Enter => {
                let value = log.value.clone();
                self.task_log = None;
                self.jump_to_tool(&value);
            }
            KeyCode::Up | KeyCode::Char('k') => log.scroll = log.scroll.saturating_add(1),
            KeyCode::Down | KeyCode::Char('j') => log.scroll = log.scroll.saturating_sub(1),
            KeyCode::PageUp => log.scroll = log.scroll.saturating_add(10),
            KeyCode::PageDown | KeyCode::Char(' ') => log.scroll = log.scroll.saturating_sub(10),
            KeyCode::Home | KeyCode::Char('g') => log.scroll = u16::MAX,
            KeyCode::End | KeyCode::Char('G') | KeyCode::Char('f') => log.scroll = 0,
            KeyCode::Char('y') => {
                copy(&log.text);
                self.toast("Copied the output.", NoticeKind::Success);
            }
            _ => {}
        }
    }

    /// Keeps an open subagent or task list live: new entries, progress and elapsed times.
    pub fn refresh_agents(&mut self) {
        let Some(kind) = self.picker.as_ref().map(|p| p.kind).filter(|k| k.is_live()) else { return };
        let items = if kind == PickKind::Tasks { self.task_items() } else { self.agent_items() };
        let Some(p) = &mut self.picker else { return };
        let chosen = p.chosen().map(|i| i.value.clone());
        p.items = items;
        let visible = p.visible();
        p.selected = chosen.and_then(|c| visible.iter().position(|&i| p.items[i].value == c)).unwrap_or(0).min(visible.len().saturating_sub(1));
    }

    /// Scrolls the transcript so the tool card with this id is at the top.
    fn jump_to_tool(&mut self, id: &str) {
        let Some(idx) = self.items.iter().position(|i| matches!(&i.block, Block::Tool { id: t, .. } if t == id)) else { return };
        let Some(&row) = self.item_rows.get(idx).filter(|r| **r != usize::MAX) else { return };
        let h = self.view.bottom.saturating_sub(self.view.top) as usize;
        self.scroll = self.view.lines.len().saturating_sub(row + h);
        self.selection = None;
    }

    pub fn open_palette(&mut self) {
        let items = COMMANDS.iter().map(|(c, d)| PickItem::new(*c, *d, *c)).collect();
        self.open(Picker::new(PickKind::Palette, "Commands", items));
    }

    fn open(&mut self, p: Picker) {
        self.picker = Some(p);
        self.overlay = Tween::new(0.0);
        self.overlay.set(1.0, 180);
    }

    fn pick(&mut self) {
        let Some(p) = self.picker.take() else { return };
        let Some(item) = p.chosen().cloned() else { return };
        match p.kind {
            PickKind::Model => self.switch_model(&item.value),
            PickKind::Effort => self.set_effort(&item.value),
            // Claude Code has no effort setting for subagents.
            PickKind::SubModel if item.value.is_empty() || self.kind == Kind::Claude => self.set_subagent(&item.value, None),
            PickKind::SubModel => self.open_sub_effort(&item.value),
            PickKind::SubEffort => {
                let (m, e) = item.value.split_once('\t').unwrap_or((item.value.as_str(), ""));
                let (m, e) = (m.to_string(), e.to_string());
                self.set_subagent(&m, Some(&e));
            }
            PickKind::Mode => {
                if let Ok(m) = serde_json::from_value::<Mode>(json!(item.value)) {
                    self.set_mode(m);
                }
            }
            PickKind::Palette => self.command(&item.value),
            PickKind::Compaction => self.open_percent(if item.value == "trim" { PickKind::TrimAt } else { PickKind::CompactAt }),
            PickKind::TrimAt | PickKind::CompactAt => {
                if let Ok(percent) = item.value.parse::<u8>() {
                    self.set_compaction(p.kind == PickKind::TrimAt, percent);
                }
            }
            PickKind::Agents => self.jump_to_tool(&item.value),
            PickKind::Tasks => self.open_task_log(&item.value, item.label.clone()),
            PickKind::Session => {
                if self.busy {
                    self.send(Cmd::Interrupt);
                }
                if let Some(saved) = session::load(&item.value) {
                    self.todos.clear();
                    self.usage = Usage::default();
                    self.restore(saved, None, false);
                }
            }
        }
    }

    fn toggle_fast(&mut self) {
        let model = if self.model.is_empty() { &self.actual_model } else { &self.model };
        let fast = self.is_fast();
        let target = if fast { model.strip_suffix("-fast").unwrap().to_string() } else { format!("{model}-fast") };
        let spec = format!("{}/{target}", self.kind.id());
        // Always allow turning it off, including before the model list has arrived.
        if !fast && !self.models.iter().any(|m| m.spec == spec) {
            self.toast("Fast mode is not available for this model. Use /model to choose another model.", NoticeKind::Info);
            return;
        }
        self.switch_model(&spec);
        self.toast(if fast { "Fast mode off" } else { "Fast mode on: increased usage" }, NoticeKind::Success);
    }

    fn switch_model(&mut self, spec: &str) {
        let (kind, model) = backend::parse_spec(spec);
        let label = if model.is_empty() { kind.label().to_string() } else { format!("{} · {model}", kind.label()) };
        if kind == self.kind && self.alive {
            self.model = model.clone();
            self.actual_model = model.clone();
            self.send(Cmd::SetModel(model));
            self.toast(format!("Model: {label}"), NoticeKind::Success);
        } else {
            self.save();
            let from_spec = self.saved.pending_handoff.as_ref().map(|p| p.from_spec.clone()).unwrap_or_else(|| self.spec());
            let from_actual = self
                .saved
                .pending_handoff
                .as_ref()
                .and_then(|p| p.from_actual.clone())
                .or_else(|| (!self.actual_model.is_empty()).then(|| self.actual_model.clone()));
            let has_ctx = crate::harness::handoff::has_context(&self.saved.transcript);
            self.kind = kind;
            self.model = model;
            self.actual_model.clear();
            self.saved.backend_session = None;
            self.usage = Usage::default();
            self.ctx_shown.set(0.0, 300);
            self.forget_turns();
            self.start_backend(None);
            if has_ctx {
                let to_spec = self.spec();
                self.saved.pending_handoff = Some(crate::harness::session::PendingHandoff {
                    from_spec: from_spec.clone(),
                    from_actual,
                    to_spec: to_spec.clone(),
                    marker_index: None,
                });
                self.notice(format!("Context handoff: {from_spec} → {label}"), NoticeKind::Info);
            } else {
                self.saved.pending_handoff = None;
                self.toast(format!("Model: {label}"), NoticeKind::Success);
            }
        }
        self.saved.model = self.spec();
        self.save();
    }

    /// The effort levels ctrl+r steps through for this backend ("" = the model's default).
    fn effort_levels(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::Claude => &["", "low", "medium", "high", "xhigh", "max"],
            _ => &["", "minimal", "low", "medium", "high", "xhigh"],
        }
    }

    /// ctrl+r: next effort level, applied to the running session.
    fn cycle_effort(&mut self) {
        let levels = self.effort_levels();
        let cur = self.config.effort.as_deref().unwrap_or("");
        let next = levels.iter().position(|l| *l == cur).map_or(0, |i| (i + 1) % levels.len());
        self.set_effort(levels[next]);
    }

    fn set_effort(&mut self, e: &str) {
        let e = Some(e.to_string()).filter(|e| !e.is_empty() && e != "default");
        self.config.effort = e.clone();
        self.save();
        self.send(Cmd::SetEffort(e.clone()));
        self.toast(format!("Effort: {}", e.as_deref().unwrap_or("default")), NoticeKind::Success);
    }

    pub fn set_mode(&mut self, m: Mode) {
        // This chat's only: the global default is changed in Settings.
        self.config.mode = m;
        self.saved.mode = Some(m);
        self.save();
        self.send(Cmd::SetMode(m));
        self.toast(format!("Mode: {}", m.label()), if m == Mode::Yolo { NoticeKind::Error } else { NoticeKind::Success });
    }

    fn new_session(&mut self) {
        if self.busy {
            self.send(Cmd::Interrupt);
        }
        self.items.clear();
        self.todos.clear();
        self.tasks.clear();
        self.queue.clear();
        self.turn_open = false;
        self.usage = Usage::default();
        self.ctx_shown = Tween::new(0.0);
        self.saved = Saved { id: session::new_id(), created: session::now(), cwd: self.cwd.to_string_lossy().into_owned(), model: self.spec(), mode: Some(self.config.mode), ..Default::default() };
        self.forget_turns();
        // A fresh session is idle, not a finished turn; say so now (the backend may only name
        // its session once the next turn runs) so winfer drops the "working" its Enter guessed.
        self.reported_working = false;
        self.start_backend(None);
        self.hooked = true;
        hook("session_start", json!({ "session_id": self.saved.id }));
        self.epoch = Instant::now();
    }

    fn diff(&mut self) {
        let out = std::process::Command::new("git").args(["diff", "HEAD", "--no-color"]).current_dir(&self.cwd).output();
        match out {
            Ok(o) if o.status.success() => {
                let d = String::from_utf8_lossy(&o.stdout).into_owned();
                if d.trim().is_empty() {
                    self.toast("No uncommitted changes.", NoticeKind::Info);
                    return;
                }
                let files = d.matches("\ndiff --git").count() + usize::from(d.starts_with("diff --git"));
                let clean: String = d.lines().filter(|l| !l.starts_with("diff --git") && !l.starts_with("index ")).collect::<Vec<_>>().join("\n");
                self.items.push(Item::new(Block::Tool {
                    id: String::new(),
                    name: "Diff".into(),
                    title: format!("{files} file{}", if files == 1 { "" } else { "s" }),
                    output: String::new(),
                    diff: Some(clean),
                    status: Status::Ok,
                    started: Instant::now(),
                    ended: Some(Instant::now()),
                }));
                self.scroll = 0;
            }
            _ => self.toast("Not a git repository.", NoticeKind::Error),
        }
    }

    fn cost(&mut self) {
        let u = &self.usage;
        let mut s = format!(
            "Tokens: {} in ({} cached) · {} out\nContext: {} of {} ({:.0}%)",
            super::anim::tokens(u.input),
            super::anim::tokens(u.cached),
            super::anim::tokens(u.output),
            super::anim::tokens(u.context),
            super::anim::tokens(u.window),
            if u.window > 0 { u.context as f64 * 100.0 / u.window as f64 } else { 0.0 }
        );
        let pct = |p: u8| if p == 0 { "off".to_string() } else { format!("{p}%") };
        s.push_str(&format!("\nMicro-compact {} · full compact {} (/compaction)", pct(self.config.trim_at), pct(self.config.compact_at)));
        if u.input > 0 {
            s.push_str(&format!("\nCache hits: {:.0}% of input", u.cached as f64 * 100.0 / u.input as f64));
        }
        match (u.cost, self.kind) {
            (Some(c), _) => s.push_str(&format!("\nCost: ${c:.4} (API pricing; your plan may cover it)")),
            (None, Kind::ChatGpt) => {
                let tools = serde_json::to_string(&crate::harness::backend::chatgpt::tool_definitions()).map(|t| t.len()).unwrap_or(0);
                s.push_str(&format!("\nBilled to your ChatGPT plan · tools ≈{} tokens per request", tools / 4));
            }
            (None, _) => {}
        }
        self.notice(s, NoticeKind::Info);
    }

    fn status(&mut self) {
        let s = format!(
            "Session {} · {}\nModel {} ({})\nMode {} · effort {}\nDirectory {}{}",
            self.saved.id,
            self.saved.backend_session.as_deref().unwrap_or("not started"),
            self.spec(),
            if self.actual_model.is_empty() { "…" } else { &self.actual_model },
            self.config.mode.label(),
            self.config.effort.as_deref().unwrap_or("default"),
            self.cwd.display(),
            self.branch.as_ref().map(|b| format!(" ({b})")).unwrap_or_default(),
        );
        self.notice(s, NoticeKind::Info);
    }

    fn copy_last(&mut self) {
        let Some(text) = self.items.iter().rev().find_map(|i| match &i.block {
            Block::Assistant { text, .. } => Some(text.clone()),
            _ => None,
        }) else {
            self.toast("Nothing to copy yet.", NoticeKind::Info);
            return;
        };
        copy(&text);
        self.toast("Copied the last reply.", NoticeKind::Success);
    }

    fn export(&mut self) {
        let mut md = format!("# {}\n\n", if self.saved.title.is_empty() { "winfer code session" } else { &self.saved.title });
        for item in &self.items {
            match &item.block {
                Block::User { text } => md.push_str(&format!("## You\n\n{text}\n\n")),
                Block::Assistant { text, .. } => md.push_str(&format!("## Assistant\n\n{text}\n\n")),
                Block::Tool { name, title, output, diff, .. } => {
                    md.push_str(&format!("**{name}** `{title}`\n\n"));
                    if let Some(d) = diff {
                        md.push_str(&format!("```diff\n{d}\n```\n\n"));
                    } else if !output.trim().is_empty() {
                        md.push_str(&format!("```\n{}\n```\n\n", tools::clip(output.trim(), 4000)));
                    }
                }
                _ => {}
            }
        }
        let path = self.cwd.join(format!("winfer-session-{}.md", self.saved.id));
        match std::fs::write(&path, md) {
            Ok(_) => self.notice(format!("Saved {}", tools::short_path(&path.to_string_lossy())), NoticeKind::Success),
            Err(e) => self.notice(format!("Couldn't save: {e}"), NoticeKind::Error),
        }
    }

    // ---- input ----

    pub fn on_term(&mut self, ev: Event) {
        if let Ok(path) = std::env::var("WINFER_CODE_DEBUG") {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                use std::io::Write;
                let _ = writeln!(f, "{ev:?}");
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Paste(s) => {
                if let Some(p) = &mut self.picker {
                    let f = format!("{}{}", p.filter, s.trim());
                    p.set_filter(f);
                } else if let Some(n) = self.approvals.front().and_then(|a| a.questions.get(self.answering.index)).map(|q| q.options.len()) {
                    // A pasted answer goes to the typed-answer row.
                    self.approval_choice = n;
                    self.answering.other.push_str(&s.split_whitespace().collect::<Vec<_>>().join(" "));
                } else if s.trim().is_empty() {
                    // Terminals paste nothing when the clipboard holds only an image.
                    self.paste_image();
                } else {
                    self.composer.paste(&s);
                    self.update_completion();
                }
            }
            Event::Mouse(m) => self.on_mouse(m),
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if self.btw_showing() => {
                if let Some(b) = &mut self.btw {
                    b.scroll = if m.kind == MouseEventKind::ScrollUp { b.scroll.saturating_sub(3) } else { b.scroll.saturating_add(3) };
                }
            }
            MouseEventKind::ScrollUp => self.scroll += 3,
            MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_sub(3),
            MouseEventKind::Down(MouseButton::Left) => {
                if self.btw_showing() {
                    return;
                }
                if self.picker.is_none() && self.plan_rows.is_some_and(|(top, bottom)| m.row >= top && m.row < bottom) {
                    self.plan_open = !self.plan_open;
                    self.selection = None;
                    return;
                }
                if self.picker.is_some() || !self.view.contains(m.row) {
                    self.selection = None;
                    return;
                }
                let p = self.view.point(m.column, m.row);
                match self.clicks.click(m.column, m.row) {
                    2 => {
                        self.selection = Some(self.view.word(p));
                        self.copy_selection();
                    }
                    3 => {
                        self.selection = Some(self.view.line(p));
                        self.copy_selection();
                    }
                    _ => self.selection = Some(Selection::at(p)),
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(sel) = self.selection.as_mut().filter(|s| s.dragging) else { return };
                // Dragging past the edges scrolls the transcript.
                if m.row < self.view.top {
                    self.scroll += 1;
                } else if m.row >= self.view.bottom {
                    self.scroll = self.scroll.saturating_sub(1);
                }
                sel.head = self.view.point(m.column, m.row);
                sel.moved = true;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(sel) = self.selection.as_mut().filter(|s| s.dragging) else { return };
                sel.dragging = false;
                if sel.moved {
                    self.copy_selection();
                } else {
                    // A plain click clears the mark; on a tool card's header it opens or collapses it.
                    let line = sel.head.line;
                    self.selection = None;
                    self.toggle_card_at(line);
                }
            }
            _ => {}
        }
    }

    /// Opens or collapses the tool card whose header is this transcript line, like the plan.
    fn toggle_card_at(&mut self, line: usize) {
        let Some(idx) = self.item_rows.iter().position(|&r| r == line) else { return };
        let Some(item) = self.items.get_mut(idx).filter(|i| matches!(i.block, Block::Tool { .. })) else { return };
        item.open = !item.open;
        item.touch();
        let row = (self.view.y - self.view.top) as usize + line.saturating_sub(self.view.start);
        self.anchor = Some((idx, row));
    }

    /// Keys while the agent's questions are on screen: ↑↓ pick a row, space ticks an option of a
    /// multi-select question, digits pick an option, typing goes to the last row, enter answers
    /// and moves on (the last answer sends them all), esc declines.
    fn on_question_key(&mut self, a: &Approval, code: KeyCode, ctrl: bool) {
        let q = &a.questions[self.answering.index.min(a.questions.len() - 1)];
        let n = q.options.len();
        let typing = self.approval_choice >= n;
        let toggle = |app: &mut App, i: usize| match app.answering.picked.iter().position(|&p| p == i) {
            Some(at) => {
                app.answering.picked.remove(at);
            }
            None => app.answering.picked.push(i),
        };
        let mut answer = None;
        match code {
            KeyCode::Esc => {
                self.approvals.pop_front();
                self.approval_choice = 0;
                self.answering = Answering::default();
                self.send(Cmd::Approve(a.id.clone(), Decision::Deny));
                self.toast("Declined", NoticeKind::Info);
                hook("approved", json!({ "session_id": self.saved.id }));
                return;
            }
            KeyCode::Up | KeyCode::BackTab => self.approval_choice = (self.approval_choice + n) % (n + 1),
            KeyCode::Down | KeyCode::Tab => self.approval_choice = (self.approval_choice + 1) % (n + 1),
            KeyCode::PageUp => self.scroll += 10,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Backspace if typing => {
                self.answering.other.pop();
            }
            KeyCode::Char(c) if typing && !ctrl => self.answering.other.push(c),
            KeyCode::Char(' ') if q.multi => toggle(self, self.approval_choice),
            KeyCode::Char(c @ '1'..='9') if !ctrl && (c as usize - '1' as usize) < n => {
                let i = c as usize - '1' as usize;
                self.approval_choice = i;
                if q.multi {
                    toggle(self, i);
                } else {
                    answer = Some(q.options[i].0.clone());
                }
            }
            KeyCode::Enter => {
                let other = self.answering.other.trim().to_string();
                answer = if q.multi {
                    let mut picked = self.answering.picked.clone();
                    if picked.is_empty() && !typing {
                        picked.push(self.approval_choice);
                    }
                    picked.sort_unstable();
                    let mut parts: Vec<String> = picked.iter().map(|&i| q.options[i].0.clone()).collect();
                    if !other.is_empty() {
                        parts.push(other);
                    }
                    Some(parts.join(", "))
                } else if typing {
                    Some(other)
                } else {
                    Some(q.options[self.approval_choice].0.clone())
                };
            }
            _ => {}
        }
        let Some(answer) = answer.filter(|a| !a.is_empty()) else { return };
        let done = &mut self.answering;
        done.answers.push(answer);
        done.index += 1;
        done.picked.clear();
        done.other.clear();
        self.approval_choice = 0;
        if self.answering.index >= a.questions.len() {
            let answers = std::mem::take(&mut self.answering).answers;
            self.approvals.pop_front();
            self.send(Cmd::Answer(a.id.clone(), answers));
            hook("approved", json!({ "session_id": self.saved.id }));
        }
    }

    /// Copies the marked text to the clipboard; the mark stays until the next click or key.
    fn copy_selection(&mut self) {
        let Some(sel) = &self.selection else { return };
        let text = self.view.text(sel);
        if text.trim().is_empty() {
            self.selection = None;
            return;
        }
        copy(&text);
        let lines = text.lines().count();
        let what = if lines > 1 { format!("{lines} lines") } else { format!("{} characters", text.chars().count()) };
        self.toast(format!("Copied {what}"), NoticeKind::Success);
    }

    /// Attaches the clipboard's image (a screenshot, a copied picture) to the prompt.
    fn paste_image(&mut self) {
        match super::clipboard::save_image() {
            Some(path) => self.composer.attach_image(path),
            None => self.notice("No image on the clipboard", NoticeKind::Info),
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);

        // Any key drops the mouse mark; ctrl+c (or esc) with a mark only copies/clears it.
        if let Some(sel) = self.selection.take() {
            if ctrl && k.code == KeyCode::Char('c') {
                self.selection = Some(sel);
                self.copy_selection();
                self.selection = None;
                return;
            }
            if k.code == KeyCode::Esc {
                return;
            }
        }

        if self.btw_showing() {
            self.btw_key(k);
            return;
        }

        if self.task_log.is_some() {
            self.task_log_key(k);
            return;
        }

        if ctrl && k.code == KeyCode::Char('c') {
            if self.picker.is_some() {
                self.picker = None;
            } else if !self.composer.is_empty() {
                self.composer.clear();
                self.completion = None;
            } else if self.working() {
                self.interrupt();
            } else if self.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
                self.quit = true;
            } else {
                self.quit_armed = Some(Instant::now());
            }
            return;
        }
        if ctrl && k.code == KeyCode::Char('d') && self.composer.is_empty() {
            self.quit = true;
            return;
        }

        if let Some(p) = &mut self.picker {
            match k.code {
                KeyCode::Esc => self.picker = None,
                KeyCode::Enter => self.pick(),
                KeyCode::Up => p.move_by(-1),
                KeyCode::Down | KeyCode::Tab => p.move_by(1),
                KeyCode::Char('p') | KeyCode::Char('k') if ctrl => p.move_by(-1),
                KeyCode::Char('n') | KeyCode::Char('j') if ctrl => p.move_by(1),
                KeyCode::Char('x') if ctrl && p.kind.is_live() => {
                    let kind = p.kind;
                    if let Some(value) = p.chosen().map(|i| i.value.clone()) {
                        if kind == PickKind::Tasks {
                            self.stop_task(&value);
                        } else {
                            self.stop_agent(&value);
                        }
                    }
                }
                KeyCode::PageUp => p.move_by(-8),
                KeyCode::PageDown => p.move_by(8),
                KeyCode::Backspace => {
                    let mut f = p.filter.clone();
                    f.pop();
                    p.set_filter(f);
                }
                KeyCode::Char(c) if !ctrl => {
                    let f = format!("{}{c}", p.filter);
                    p.set_filter(f);
                }
                _ => {}
            }
            return;
        }

        if let Some(a) = self.approvals.front().filter(|a| !a.questions.is_empty()).cloned() {
            self.on_question_key(&a, k.code, ctrl);
            return;
        }

        if let Some(a) = self.approvals.front().cloned() {
            let decide = |app: &mut App, d: Decision| {
                app.approvals.pop_front();
                app.approval_choice = 0;
                app.answering = Answering::default();
                app.send(Cmd::Approve(a.id.clone(), d));
                if d == Decision::Deny {
                    app.toast("Declined", NoticeKind::Info);
                }
                hook("approved", json!({ "session_id": app.saved.id }));
            };
            match k.code {
                KeyCode::Char('y') | KeyCode::Char('1') => decide(self, Decision::Allow),
                KeyCode::Char('a') | KeyCode::Char('2') => decide(self, Decision::Always),
                KeyCode::Char('n') | KeyCode::Char('3') | KeyCode::Esc => decide(self, Decision::Deny),
                KeyCode::Left | KeyCode::Up => self.approval_choice = (self.approval_choice + 2) % 3,
                KeyCode::Right | KeyCode::Down | KeyCode::Tab => self.approval_choice = (self.approval_choice + 1) % 3,
                KeyCode::Enter => {
                    let d = [Decision::Allow, Decision::Always, Decision::Deny][self.approval_choice];
                    decide(self, d);
                }
                KeyCode::Char('o') if ctrl => self.toggle_expanded(),
                KeyCode::PageUp => self.scroll += 10,
                KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
                _ => {}
            }
            return;
        }

        if let Some(c) = &mut self.completion {
            let n = c.items.len();
            match k.code {
                KeyCode::Up => {
                    c.selected = (c.selected + n - 1) % n;
                    return;
                }
                KeyCode::Down => {
                    c.selected = (c.selected + 1) % n;
                    return;
                }
                KeyCode::Tab => {
                    self.accept_completion(false);
                    return;
                }
                KeyCode::Enter if !shift && !alt => {
                    let slash = c.slash;
                    self.accept_completion(slash);
                    return;
                }
                KeyCode::Esc => {
                    self.completion = None;
                    return;
                }
                _ => {}
            }
        }

        match k.code {
            KeyCode::Enter if shift || alt => self.composer.insert("\n"),
            KeyCode::Char('j') if ctrl => self.composer.insert("\n"),
            KeyCode::Char('v') if ctrl => self.paste_image(),
            KeyCode::Enter => {
                // A trailing backslash continues the line.
                if self.composer.text[..self.composer.cursor].ends_with('\\') {
                    self.composer.backspace();
                    self.composer.insert("\n");
                } else {
                    self.submit();
                }
            }
            KeyCode::Esc => {
                if self.working() {
                    self.interrupt();
                } else if !self.composer.is_empty() {
                    self.composer.clear();
                }
            }
            KeyCode::BackTab => self.set_mode(self.config.mode.next()),
            KeyCode::Tab if shift => self.set_mode(self.config.mode.next()),
            // While the agent works: hold the message for after the turn instead of steering.
            KeyCode::Tab if self.busy && !self.composer.is_empty() => self.submit_as(true),
            KeyCode::Char('o') if ctrl => self.toggle_expanded(),
            KeyCode::Char('p') if ctrl => self.open_palette(),
            KeyCode::Char('t') if ctrl => self.open_models(),
            KeyCode::Char('r') if ctrl => self.cycle_effort(),
            KeyCode::Char('g') if ctrl => self.open_agents(),
            KeyCode::Char('b') if ctrl => self.open_tasks(),
            KeyCode::Char('x') if ctrl => self.plan_open = !self.plan_open,
            KeyCode::Char('l') if ctrl => self.scroll = 0,
            KeyCode::Char('a') if ctrl => self.composer.home(),
            KeyCode::Char('e') if ctrl => self.composer.end(),
            KeyCode::Char('u') if ctrl => self.composer.kill_to_start(),
            KeyCode::Char('k') if ctrl => self.composer.kill_to_end(),
            KeyCode::Char('w') if ctrl => self.composer.delete_word(),
            KeyCode::Backspace if alt || ctrl => self.composer.delete_word(),
            KeyCode::Char('b') if alt => self.composer.word_left(),
            KeyCode::Char('f') if alt => self.composer.word_right(),
            KeyCode::Left if alt || ctrl => self.composer.word_left(),
            KeyCode::Right if alt || ctrl => self.composer.word_right(),
            KeyCode::Char(c) if !ctrl => {
                let mut buf = [0u8; 4];
                self.composer.insert(c.encode_utf8(&mut buf));
            }
            KeyCode::Backspace => self.composer.backspace(),
            KeyCode::Delete => self.composer.delete(),
            KeyCode::Left => self.composer.left(),
            KeyCode::Right => self.composer.right(),
            KeyCode::Home => self.composer.home(),
            KeyCode::End => self.composer.end(),
            KeyCode::Up if shift => self.scroll += 1,
            KeyCode::Down if shift => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Up => {
                if !self.composer.up() {
                    let h = self.config.history.clone();
                    self.composer.history_prev(&h);
                }
            }
            KeyCode::Down => {
                if !self.composer.down() {
                    let h = self.config.history.clone();
                    self.composer.history_next(&h);
                }
            }
            KeyCode::PageUp => self.scroll += 10,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            _ => {}
        }
        self.update_completion();
    }

    fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
        self.toast(if self.expanded { "Showing details" } else { "Hiding details" }, NoticeKind::Info);
    }

    /// Stops all work: the running turn and every background subagent and shell.
    fn interrupt(&mut self) {
        if self.starting.take().is_some() {
            // The backend never got the message.
            self.busy = false;
        } else if self.busy {
            self.send(Cmd::Interrupt);
        }
        // The user stopped the work: whatever reports still arrive start a new turn.
        self.turn_open = false;
        self.turns.retain(|t| t.sent);
        let running: Vec<String> = self.tasks.iter().filter(|t| t.status == Status::Running).map(|t| t.id.clone()).collect();
        for id in &running {
            self.send(Cmd::StopTask(id.clone()));
        }
        self.queue.clear();
        self.approvals.clear();
        let what = match (self.busy, running.len()) {
            (_, 0) => "Interrupted".to_string(),
            (true, n) => format!("Interrupted · stopping {n} background task{}", if n == 1 { "" } else { "s" }),
            (false, n) => format!("Stopping {n} background task{}", if n == 1 { "" } else { "s" }),
        };
        self.notice(what, NoticeKind::Error);
        hook("interrupted", json!({ "session_id": self.saved.id }));
        self.reported_working = false;
    }

    fn update_completion(&mut self) {
        // A recalled history entry gets no menu, so Up/Down keep stepping through history.
        if self.composer.browsing_history() {
            self.completion = None;
            return;
        }
        let text = &self.composer.text;
        if text.starts_with('/') && !text.contains(' ') && !text.contains('\n') {
            let q = &text[1..];
            let mut items: Vec<(i64, PickItem)> = COMMANDS
                .iter()
                .filter_map(|(c, d)| super::picker::score(q, &c[1..]).map(|s| (s, PickItem::new(*c, *d, *c))))
                .chain(self.skills.iter().filter_map(|sk| {
                    let c = format!("/{}", sk.name);
                    let d: String = sk.description.lines().next().unwrap_or("").chars().take(60).collect();
                    super::picker::score(q, &sk.name).map(|s| (s - 1, PickItem::new(c.clone(), format!("skill · {d}"), c)))
                }))
                .collect();
            items.sort_by(|a, b| b.0.cmp(&a.0));
            let items: Vec<PickItem> = items.into_iter().map(|(_, i)| i).take(8).collect();
            self.completion = (!items.is_empty()).then(|| Completion { items, selected: 0, start: 0, slash: true });
            return;
        }
        let (start, word) = self.composer.current_word();
        if let Some(q) = word.strip_prefix('@') {
            let mut scored: Vec<(i64, &String)> = self
                .files
                .iter()
                .filter_map(|f| {
                    let name = f.rsplit('/').next().unwrap_or(f);
                    let s = super::picker::score(q, f)?;
                    let bonus = if super::picker::score(q, name).is_some() { 30 } else { 0 };
                    Some((s + bonus, f))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.len().cmp(&b.1.len())));
            let items: Vec<PickItem> = scored.into_iter().take(8).map(|(_, f)| PickItem::new(f.clone(), "", f.clone())).collect();
            self.completion = (!items.is_empty()).then(|| Completion { items, selected: 0, start, slash: false });
            return;
        }
        self.completion = None;
    }

    fn accept_completion(&mut self, run: bool) {
        let Some(c) = self.completion.take() else { return };
        let Some(item) = c.items.get(c.selected) else { return };
        if c.slash {
            self.composer.set(&item.value);
            if run {
                self.submit();
            } else {
                self.composer.insert(" ");
            }
        } else {
            self.composer.replace_word(c.start, &format!("@{} ", item.value));
        }
    }
}

/// `@path` mentions: images are attached, small text files inlined.
pub fn mentions(cwd: &Path, kind: Kind, text: &str, images: &mut Vec<PathBuf>) -> String {
    let mut out = String::new();
    // Someone else wrote that text: it mustn't pull in files, from anywhere on the disk at that.
    if crate::harness::config::outside() {
        return out;
    }
    for word in super::composer::path_words(text) {
        let Some(p) = word.strip_prefix('@') else { continue };
        let p = p.trim_end_matches(|c: char| ",.;:)!?".contains(c));
        let path = tools::resolve(cwd, p);
        if !path.is_file() {
            continue;
        }
        if tools::image_base64(&path).is_some() {
            images.push(path);
            continue;
        }
        // Claude Code and Codex read `@path` themselves; inlining would pay for it twice.
        if !kind.native() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if meta.len() > 100_000 {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(&path) {
            out.push_str(&format!("\n\n<file path=\"{p}\">\n{content}\n</file>"));
        }
    }
    out
}

/// Files under `cwd` (gitignore-aware, capped), sorted: the `@` completion list.
pub fn project_files(cwd: &Path) -> Vec<String> {
    let mut files: Vec<String> = tools::walk(cwd, 50_000).into_iter().map(|(p, _)| p.to_string_lossy().into_owned()).collect();
    files.sort();
    files
}

/// What /undo did, for the transcript.
fn undone_text(paths: &[String]) -> String {
    match paths.len() {
        0 => "Undid the last turn (no file changes to revert).".into(),
        n if n <= 8 => format!("Undid the last turn · reverted {}", paths.join(", ")),
        n => format!("Undid the last turn · reverted {} and {} more", paths[..6].join(", "), n - 6),
    }
}

pub(crate) fn git_branch(cwd: &std::path::Path) -> Option<String> {
    crate::env::no_window(std::process::Command::new("git").args(["rev-parse", "--abbrev-ref", "HEAD"]).current_dir(cwd))
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Where a backend keeps a session's conversation, for the context breakdown: Claude Code's
/// transcript, Codex's session log, the ChatGPT backend's saved items.
pub fn session_log(kind: Kind, session: &str, cwd: &str) -> Option<String> {
    let path = match kind {
        Kind::Claude => crate::usage::claude_transcript(session, cwd),
        Kind::Codex => crate::usage::codex_log(Some(session), cwd).filter(|p| p.to_string_lossy().contains(session)),
        Kind::ChatGpt | Kind::Local => Some(backend::chatgpt::session_path(session)),
        _ => None,
    }?;
    Some(path.to_string_lossy().into_owned())
}

/// Shared by the terminal and web sessions so the pane header follows both, including resume.
pub fn report_usage(kind: Kind, model: &str, source: Option<String>, u: &Usage) {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    hook("usage", usage_report(kind, model, source, u, at));
}

fn usage_report(kind: Kind, model: &str, source: Option<String>, u: &Usage, at: u64) -> serde_json::Value {
    // Some backends only report tokens. Reuse the Usage page's prices, but identify this as
    // an estimate at the current model's price (earlier turns/subagents may use other models).
    static PRICES: std::sync::OnceLock<crate::usage_history::Prices> = std::sync::OnceLock::new();
    let estimated = u.cost.is_none();
    let cost = u.cost.or_else(|| {
        // Claude's input count excludes cache reads/writes; don't apply OpenAI's convention.
        if !matches!(kind, Kind::Codex | Kind::ChatGpt) { return None; }
        let price = PRICES.get_or_init(crate::usage_history::Prices::load).get(model)?;
        Some(price.cost(u.input.saturating_sub(u.cached), u.output, u.cached.min(u.input), 0))
    });
    json!({
        "backend": kind.id(),
        "context": (u.window > 0).then(|| json!({ "usedPercent": u.context as f64 * 100.0 / u.window as f64, "tokens": u.context, "window": u.window, "at": at, "source": source, "provider": kind.id() })),
        "spend": { "cost": cost, "estimated": estimated && cost.is_some(), "model": model, "input": u.input, "output": u.output, "cached": u.cached, "turn": u.turn, "at": at },
    })
}

/// Reports status to winfer when running in one of its panes (no-op otherwise).
pub fn hook(event: &str, body: serde_json::Value) {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let (addr, token, pane) = (var("WINFER_HOOK"), var("WINFER_TOKEN"), var("WINFER_PANE_ID"));
    // Tests run by an agent in a pane inherit its env: they must not report as that pane (a
    // test's session_start would point the pane at the test's empty session).
    if cfg!(test) || addr.is_empty() || pane.is_empty() {
        return;
    }
    // One sender thread, so winfer gets the events in the order they happened (a thread each
    // could deliver turn_start after the session_start that followed it).
    static QUEUE: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<(String, String)>>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(String, String)>();
        std::thread::spawn(move || {
            for (event, body) in rx {
                crate::hooks::send_hook(&addr, &token, &pane, "winfer", &event, body);
            }
        });
        std::sync::Mutex::new(tx)
    });
    let _ = queue.lock().unwrap().send((event.to_string(), body.to_string()));
}


fn bell() {
    use std::io::Write;
    let _ = std::io::stdout().write_all(b"\x07");
    let _ = std::io::stdout().flush();
}

/// Copies text to the clipboard: the OS tool when there is one, else OSC 52 (works over SSH).
pub fn copy(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let tools: &[(&str, &[&str])] = &[("pbcopy", &[]), ("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("clip", &[])];
    for (cmd, args) in tools {
        if crate::env::find_command(cmd).is_some() {
            if let Ok(mut child) = std::process::Command::new(cmd).args(*args).stdin(std::process::Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                let _ = child.wait();
                return;
            }
        }
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let _ = write!(std::io::stdout(), "\x1b]52;c;{b64}\x07");
    let _ = std::io::stdout().flush();
}

/// Reads terminal input on its own thread.
pub fn spawn_input(tx: Sender<Msg>) {
    std::thread::spawn(move || {
        loop {
            match event::poll(Duration::from_millis(250)) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if tx.send(Msg::Term(ev)).is_err() {
                            return;
                        }
                    }
                    Err(_) => return,
                },
                Ok(false) => {}
                Err(_) => return,
            }
        }
    });
}

pub fn drain(app: &mut App, rx: &Receiver<Msg>, first: Msg) {
    let handle = |app: &mut App, m: Msg| match m {
        Msg::Term(e) => app.on_term(e),
        Msg::Agent(g, e) => app.on_agent(g, e),
        Msg::Models(m) => {
            app.models = m;
            if let Some(p) = &app.picker {
                if matches!(p.kind, PickKind::Model | PickKind::SubModel) {
                    let filter = p.filter.clone();
                    if p.kind == PickKind::Model {
                        app.open_models();
                    } else {
                        app.open_sub_models();
                    }
                    if let Some(p) = &mut app.picker {
                        p.set_filter(filter);
                        p.opened -= Duration::from_secs(1);
                    }
                    app.overlay = Tween::new(1.0);
                }
            }
        }
        Msg::Files(f) => app.files = f,
        Msg::Shell { id, command, output, ok } => app.on_shell(id, command, output, ok),
        Msg::Checkpoint(d) => app.on_checkpoint(d),
        Msg::Btw { id, answer } => app.on_btw(id, answer),
    };
    handle(app, first);
    while let Ok(m) = rx.try_recv() {
        handle(app, m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn pane_cost_report_estimates_openai_tokens_without_double_counting_cache() {
        let u = Usage { input: 1_000_000, cached: 800_000, output: 100_000, ..Default::default() };
        for kind in [Kind::Codex, Kind::ChatGpt] {
            let report = usage_report(kind, "gpt-5.4", None, &u, 42);
            // 200k uncached * $2.50 + 800k cached * $0.25 + 100k output * $15.
            assert!((report["spend"]["cost"].as_f64().unwrap() - 2.2).abs() < 1e-9);
            assert_eq!(report["spend"]["estimated"], true);
            assert_eq!(report["spend"]["at"], 42);
            assert!(report["context"].is_null(), "costs don't require a context window");
        }
    }

    #[test]
    fn pane_cost_report_preserves_reported_prices_and_unknown_models() {
        let mut u = Usage { cost: Some(0.75), window: 100, context: 25, ..Default::default() };
        let report = usage_report(Kind::Claude, "unknown", Some("log".into()), &u, 42);
        assert_eq!(report["spend"]["cost"], 0.75);
        assert_eq!(report["spend"]["estimated"], false);
        assert_eq!(report["context"]["usedPercent"], 25.0);
        assert_eq!(report["context"]["source"], "log");
        u.cost = None;
        let report = usage_report(Kind::Codex, "unknown", None, &u, 42);
        assert!(report["spend"]["cost"].is_null());
        assert_eq!(report["spend"]["estimated"], false);
    }

    fn app() -> App {
        let (tx, _rx) = channel();
        let launch = Launch { model: "claude/opus".into(), resume: None, cont: false, prompt: None, mode: Some(Mode::Ask), system: None, effort: None };
        let mut a = App::blank(tx, &launch);
        a.config = Config::default();
        a
    }

    #[test]
    fn btw_answers_in_a_modal_without_touching_the_turn() {
        let mut a = app();
        a.items.push(Item::new(Block::User { text: "fix the parser".into() }));
        a.items.push(Item::new(Block::Assistant { id: "m1".into(), text: "Looking at parse.rs".into() }));
        let ctx = a.btw_context(10_000);
        assert!(ctx.contains("[user]\nfix the parser") && ctx.contains("Looking at parse.rs"));
        assert!(a.btw_context(20).starts_with("… [earlier conversation omitted]"));

        a.busy = true;
        let n = a.items.len();
        a.btw = Some(Btw { id: "btw-1".into(), question: "what file?".into(), answer: None, open: true, scroll: 0, started: Instant::now() });
        // Esc before the answer only hides the modal.
        a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(a.btw.as_ref().is_some_and(|b| !b.open));
        // A stale answer is dropped; the right one reopens the modal.
        a.on_btw("btw-0".into(), Ok("old".into()));
        assert!(a.btw.as_ref().unwrap().answer.is_none());
        a.on_btw("btw-1".into(), Ok("parse.rs\n".into()));
        let b = a.btw.as_ref().unwrap();
        assert!(b.open && matches!(&b.answer, Some(Ok(t)) if t == "parse.rs"));
        // Typing while it shows doesn't reach the composer; esc closes it.
        a.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(a.composer.is_empty());
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        a.overlay = Tween::new(1.0);
        term.draw(|f| super::super::view::draw(f, &mut a)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("what file?") && screen.contains("parse.rs"));
        a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(a.btw.is_none());
        // Nothing went into the chat or the running turn.
        assert_eq!(a.items.len(), n);
        assert!(a.busy && a.queue.is_empty() && a.turns.is_empty());
    }

    #[test]
    fn undo_drops_the_last_turn_and_returns_its_message() {
        let mut a = app();
        a.alive = true;
        let g = a.generation;
        let turn = |a: &mut App, text: &str, reply: &str| {
            a.composer.set(text);
            a.submit();
            a.on_agent(g, Ev::TurnStart);
            a.on_agent(g, Ev::Text { id: format!("m-{text}"), text: reply.into() });
            a.on_agent(g, Ev::TurnDone);
        };
        turn(&mut a, "first", "one");
        turn(&mut a, "second", "two");
        assert_eq!(a.turns.len(), 2);
        assert!(a.turns.iter().all(|t| t.sent && !t.checkpoint));
        let users = |a: &App| a.items.iter().filter(|i| matches!(i.block, Block::User { .. })).count();

        // Busy: refused.
        a.busy = true;
        a.command("/undo");
        assert!(!a.undoing);
        a.busy = false;

        a.command("/undo");
        assert!(a.undoing);
        // The backend couldn't: the transcript stays.
        a.on_agent(g, Ev::Undone(Err("nope".into())));
        assert!(!a.undoing && users(&a) == 2 && a.turns.len() == 2);

        a.command("/undo");
        a.on_agent(g, Ev::Undone(Ok(vec!["a.txt".into()])));
        assert_eq!(users(&a), 1);
        assert_eq!(a.turns.len(), 1);
        assert_eq!(a.composer.text, "second");
        assert!(!a.items.iter().any(|i| matches!(&i.block, Block::Assistant { text, .. } if text == "two")));
        assert!(matches!(&a.items.last().unwrap().block, Block::Notice { text, .. } if text.contains("reverted a.txt")));

        // A message typed meanwhile isn't overwritten.
        a.composer.set("draft");
        a.command("/undo");
        a.on_agent(g, Ev::Undone(Ok(Vec::new())));
        assert_eq!((users(&a), a.composer.text.as_str()), (0, "draft"));
        a.command("/undo");
        assert!(!a.undoing);
    }

    #[test]
    fn a_turn_waits_for_its_snapshot_and_esc_cancels_it() {
        let mut a = app();
        a.alive = true;
        let (tx, rx) = channel();
        a.checkpoints = Some(checkpoint::Worker::start(PathBuf::from("/nonexistent-winfer-dir"), std::env::temp_dir(), "t".into(), move |d| {
            let _ = tx.send(d);
        }));
        a.composer.set("go");
        a.submit();
        assert!(a.busy && a.starting.is_some() && !a.turns[0].sent);
        // No usable folder: the turn starts without a checkpoint.
        let done = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        a.on_checkpoint(done);
        assert!(a.starting.is_none() && a.turns[0].sent && !a.turns[0].checkpoint);

        a.busy = false;
        a.composer.set("again");
        a.submit();
        assert!(a.starting.is_some());
        a.interrupt();
        assert!(!a.busy && a.starting.is_none() && a.turns.len() == 1);
        // Its late answer is ignored.
        a.on_checkpoint(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(a.turns.len(), 1);
    }

    #[test]
    fn subagent_model_picks_the_backends_models_then_an_effort() {
        let mut a = app();
        a.kind = Kind::Codex;
        a.models = vec![
            ModelInfo { spec: "codex/gpt-big".into(), label: "Big".into(), detail: String::new(), efforts: Some(vec!["low".into(), "high".into()]) },
            ModelInfo { spec: "claude/haiku".into(), label: "Haiku".into(), detail: String::new(), efforts: None },
        ];
        a.command("/subagent-model");
        let p = a.picker.as_ref().unwrap();
        assert_eq!(p.kind, PickKind::SubModel);
        assert_eq!(p.items.iter().map(|i| i.value.as_str()).collect::<Vec<_>>(), ["", "gpt-big"]);
        a.picker.as_mut().unwrap().selected = 1;
        a.pick();
        let p = a.picker.as_ref().unwrap();
        assert_eq!(p.kind, PickKind::SubEffort);
        assert_eq!(p.items.len(), 3);
        a.picker.as_mut().unwrap().selected = 1;
        a.pick();
        assert_eq!(a.config.subagent_for("codex"), (Some("gpt-big".into()), Some("low".into())));
        a.command("/subagent-model main");
        assert_eq!(a.config.subagent_for("codex"), (None, None));
    }

    #[test]
    fn enter_steers_the_running_turn_and_tab_queues() {
        let mut a = app();
        a.alive = true;
        a.composer.set("fix the parser");
        a.submit();
        assert!(a.busy && a.turns.len() == 1);

        // Enter while it works: into the running turn, shown, no turn of its own.
        a.composer.set("use the new lexer");
        key(&mut a, KeyCode::Enter);
        assert!(a.queue.is_empty() && a.turns.len() == 1);
        assert!(matches!(&a.items.last().unwrap().block, Block::User { text } if text == "use the new lexer"));

        // Tab holds it for after the turn.
        a.composer.set("then run the tests");
        key(&mut a, KeyCode::Tab);
        a.composer.set("and commit");
        key(&mut a, KeyCode::Tab);
        assert_eq!((a.queue.len(), a.turns.len()), (2, 3));

        // Enter on an empty prompt sends the queued ones now; their turns join the running one.
        key(&mut a, KeyCode::Enter);
        assert!(a.queue.is_empty() && a.turns.len() == 1 && a.busy);
    }

    #[test]
    fn steering_before_the_snapshot_joins_the_first_message() {
        let mut a = app();
        a.alive = true;
        a.checkpoints = Some(checkpoint::Worker::start(PathBuf::from("/nonexistent-winfer-dir"), std::env::temp_dir(), "t".into(), |_| {}));
        a.composer.set("go");
        a.submit();
        a.composer.set("and hurry");
        a.submit();
        let (_, msg) = a.starting.as_ref().unwrap();
        assert_eq!(msg.text, "go\n\nand hurry");
        assert_eq!(a.turns.len(), 1);
    }

    #[test]
    fn compaction_thresholds_parse_and_pick() {
        let mut a = app();
        a.compaction_command("trim 45");
        assert_eq!(a.config.trim_at, 45);
        a.compaction_command("full off");
        assert_eq!(a.config.compact_at, 0);
        a.compaction_command("full 120");
        assert_eq!(a.config.compact_at, 0);
        a.compaction_command("");
        assert_eq!(a.picker.as_ref().unwrap().kind, PickKind::Compaction);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.picker.as_ref().unwrap().kind, PickKind::CompactAt);
        for c in "80".chars() {
            key(&mut a, KeyCode::Char(c));
        }
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.config.compact_at, 80);
        a.usage = Usage { context: 90, window: 100, ..Default::default() };
        assert!(a.needs_compact());
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| super::super::view::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    fn key(app: &mut App, code: KeyCode) {
        app.on_term(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    #[test]
    fn ctrl_r_cycles_effort() {
        let mut a = app();
        let ctrl_r = |a: &mut App| a.on_term(Event::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)));
        ctrl_r(&mut a);
        assert_eq!(a.config.effort.as_deref(), Some("low"));
        for _ in 0..4 {
            ctrl_r(&mut a);
        }
        assert_eq!(a.config.effort.as_deref(), Some("max"));
        ctrl_r(&mut a);
        assert_eq!(a.config.effort, None);
    }

    #[test]
    fn effort_and_fast_mode_are_saved_with_the_chat() {
        let mut a = app();
        a.kind = Kind::Codex;
        a.model = "gpt-6.1-sol".into();
        a.alive = true;
        a.models = vec![ModelInfo { spec: "codex/gpt-6.1-sol-fast".into(), label: "GPT Fast".into(), detail: String::new(), efforts: None }];
        a.items.push(Item::new(Block::User { text: "hello".into() }));
        a.command("/fast");
        a.set_effort("high");
        let saved = session::load(&a.saved.id).unwrap();
        assert_eq!((saved.model.as_str(), saved.effort.as_deref()), ("codex/gpt-6.1-sol-fast", Some("high")));
        a.set_effort("default");
        assert_eq!(session::load(&a.saved.id).unwrap().effort.as_deref(), Some("default"));
        let _ = std::fs::remove_file(config::dir().join("sessions").join(format!("{}.json", a.saved.id)));
    }

    #[test]
    fn mode_is_saved_with_the_chat_and_a_resume_never_widens_it() {
        let mut a = app();
        a.items.push(Item::new(Block::User { text: "hello".into() }));
        let (id, global) = (a.saved.id.clone(), Config::load().mode);
        a.set_mode(Mode::Plan);
        assert_eq!(session::load(&id).unwrap().mode, Some(Mode::Plan));
        assert_eq!(Config::load().mode, global, "only Settings changes the default");
        a.on_agent(a.generation, Ev::Mode(Mode::Ask));
        assert_eq!((a.config.mode, session::load(&id).unwrap().mode), (Mode::Ask, Some(Mode::Ask)));
        let _ = std::fs::remove_file(config::dir().join("sessions").join(format!("{id}.json")));
    }

    #[test]
    fn history_steps_past_slash_commands() {
        let mut a = app();
        a.config.history = vec!["fix it".into(), "/model".into()];
        key(&mut a, KeyCode::Up);
        assert_eq!(a.composer.text, "/model");
        assert!(a.completion.is_none());
        key(&mut a, KeyCode::Up);
        assert_eq!(a.composer.text, "fix it");
        key(&mut a, KeyCode::Down);
        assert_eq!(a.composer.text, "/model");
        // Editing the recalled command brings the menu back.
        key(&mut a, KeyCode::Backspace);
        assert!(a.completion.is_some());
    }

    #[test]
    fn fast_command_toggles_the_current_models_advertised_variant() {
        let mut a = app();
        a.kind = Kind::Codex;
        a.model = "gpt-6.1-sol".into();
        a.alive = true;
        a.models = vec![ModelInfo { spec: "codex/gpt-6.1-sol-fast".into(), label: "GPT Fast".into(), detail: String::new(), efforts: None }];
        for c in "/fast".chars() {
            key(&mut a, KeyCode::Char(c));
        }
        assert!(a.completion.as_ref().unwrap().items.iter().any(|i| i.value == "/fast"));
        key(&mut a, KeyCode::Enter);
        assert!(a.composer.is_empty());
        assert!(a.is_fast());
        assert_eq!(a.model, "gpt-6.1-sol-fast");
        // The switch is this chat's alone: new agents keep the global default.
        assert_eq!(a.config.model, Config::default().model);
        assert_eq!(a.saved.model, a.spec());
        // Reports of the underlying model must not hide the active speed tier.
        a.on_agent(a.generation, Ev::Model("gpt-6.1-sol".into()));
        let s = screen(&mut a, 100, 30);
        assert!(s.contains('⚡') && s.contains("fast"), "{s}");
        // The status bar keeps the indicator after the welcome screen disappears.
        a.items.push(Item::new(Block::User { text: "hello".into() }));
        let s = screen(&mut a, 100, 30);
        assert!(s.contains('⚡') && s.contains("fast"), "{s}");
        a.models.clear();
        a.command("/fast");
        assert!(!a.is_fast());
        assert_eq!(a.model, "gpt-6.1-sol");
        // The switch is this chat's alone: new agents keep the global default.
        assert_eq!(a.config.model, Config::default().model);
        assert_eq!(a.saved.model, a.spec());
        let s = screen(&mut a, 100, 30);
        assert!(!s.contains('⚡'), "{s}");
    }

    #[test]
    fn fast_command_leaves_unsupported_models_unchanged() {
        let mut a = app();
        a.models = vec![ModelInfo { spec: "codex/gpt-6.1-sol-fast".into(), label: "GPT Fast".into(), detail: String::new(), efforts: None }];
        let spec = a.spec();
        a.command("/fast");
        assert_eq!(a.spec(), spec);
        assert!(!a.is_fast());
        assert!(a.toast.as_ref().unwrap().0.contains("not available"));
    }

    #[test]
    fn fast_indicator_handles_launch_and_resolved_default_models() {
        let mut a = app();
        a.kind = Kind::Codex;
        a.model = "gpt-6.1-sol-fast".into();
        let s = screen(&mut a, 100, 30);
        assert!(s.contains('⚡') && s.contains("fast"), "{s}");
        a.model.clear();
        a.actual_model = "gpt-6.1-sol-fast".into();
        assert!(a.is_fast());
        a.actual_model = "-fast".into();
        assert!(!a.is_fast());
    }

    #[test]
    fn slash_completion_opens_the_model_picker() {
        let mut a = app();
        a.models = vec![ModelInfo { spec: "claude/opus".into(), label: "Claude Opus".into(), detail: "d".into(), efforts: None }];
        for c in "/model".chars() {
            key(&mut a, KeyCode::Char(c));
        }
        assert!(a.completion.is_some());
        key(&mut a, KeyCode::Enter);
        assert!(a.picker.is_some());
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("Claude Opus"), "{s}");
    }

    #[test]
    fn clicking_a_tool_card_opens_and_collapses_it() {
        let mut a = app();
        let now = Instant::now();
        let diff = crate::harness::diff::unified("a.txt", "a\nb\nc\nd\ne\n", "a\nB\nc\nD\nE\n");
        a.items.push(Item::new(Block::Tool { id: "1".into(), name: "Edit".into(), title: "a.txt".into(), output: String::new(), diff: Some(diff), status: Status::Ok, started: now, ended: Some(now) }));
        a.items[0].born = now - Duration::from_secs(5);
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("▸") && s.contains("+ B") && !s.contains("+ E"), "{s}");
        let click = |a: &mut App| {
            let row = a.view.y + (a.item_rows[0] - a.view.start) as u16;
            for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
                a.on_term(Event::Mouse(MouseEvent { kind, column: 10, row, modifiers: KeyModifiers::NONE }));
            }
        };
        click(&mut a);
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("▾") && s.contains("+ E") && s.contains("  c"), "{s}");
        click(&mut a);
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("▸") && !s.contains("+ E"), "{s}");
    }

    #[test]
    fn an_opened_tool_card_keeps_its_header_in_place_and_pushes_the_rest_down() {
        // Short transcripts (bottom-aligned) and long ones (following the bottom) alike.
        for before in [0, 40] {
            let mut a = app();
            let now = Instant::now();
            for i in 0..before {
                a.items.push(Item::new(Block::User { text: format!("message {i}") }));
            }
            let output: String = (1..=8).map(|i| format!("line {i}\n")).collect();
            a.items.push(Item::new(Block::Tool { id: "1".into(), name: "Bash".into(), title: "seq 8".into(), output, diff: None, status: Status::Ok, started: now, ended: Some(now) }));
            a.items.push(Item::new(Block::Assistant { id: "a".into(), text: "after the card\n\none\n\ntwo\n\nthree\n\nfour".into() }));
            for i in &mut a.items {
                i.born = now - Duration::from_secs(5);
            }
            let card = before;
            let header = |a: &mut App| {
                screen(a, 100, 30);
                a.view.y + (a.item_rows[card] - a.view.start) as u16
            };
            let row = header(&mut a);
            // Different columns each time, so the clicks don't count as a double-click.
            let click = |a: &mut App, row: u16, column: u16| {
                for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
                    a.on_term(Event::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }));
                }
            };
            click(&mut a, row, 10);
            assert!(a.items[card].open);
            assert_eq!(header(&mut a), row, "opening moved the header (before={before})");
            let s = screen(&mut a, 100, 30);
            assert!(s.contains("line 8") && !s.contains("four") && a.scroll > 0, "{s}");
            click(&mut a, row, 30);
            assert!(!a.items[card].open);
            assert_eq!(header(&mut a), row, "collapsing moved the header (before={before})");
            let s = screen(&mut a, 100, 30);
            assert!(s.contains("four") && a.scroll == 0, "{s}");
        }
    }

    #[test]
    fn clicking_the_plan_opens_and_collapses_it() {
        let mut a = app();
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.busy = true;
        a.todos = vec![
            Todo { content: "Read the code".into(), status: "completed".into() },
            Todo { content: "Fix the pager".into(), status: "in_progress".into() },
            Todo { content: "Write a test".into(), status: "pending".into() },
        ];
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("▸ plan") && !s.contains("Write a test"), "{s}");
        let (top, _) = a.plan_rows.expect("plan drawn");
        let click = |a: &mut App| a.on_term(Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 5, row: top, modifiers: KeyModifiers::NONE }));
        click(&mut a);
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("▾ plan") && s.contains("Read the code") && s.contains("Write a test"), "{s}");
        let (top, _) = a.plan_rows.unwrap();
        let click = |a: &mut App| a.on_term(Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 5, row: top, modifiers: KeyModifiers::NONE }));
        click(&mut a);
        assert!(!a.plan_open);
        // ctrl+x does the same.
        a.on_term(Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)));
        assert!(a.plan_open);
    }

    #[test]
    fn finished_plan_clears_away() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.busy = true;
        let todo = |s: &str| Todo { content: "Ship it".into(), status: s.into() };
        a.on_agent(g, Ev::Todos(vec![todo("in_progress")]));
        assert!(screen(&mut a, 100, 30).contains("Ship it"));
        a.on_agent(g, Ev::Todos(vec![todo("completed")]));
        // Still up for a moment, even while the agent keeps working…
        let s = screen(&mut a, 100, 30);
        assert!(s.contains("1/1") && s.contains("all done"), "{s}");
        // …then gone.
        a.plan_done = Some(Instant::now() - Duration::from_secs(10));
        assert!(!screen(&mut a, 100, 30).contains("1/1"));
    }

    #[test]
    fn plan_goes_to_a_sidebar_when_wide() {
        let mut a = app();
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.busy = true;
        a.todos = vec![
            Todo { content: "Read the code".into(), status: "completed".into() },
            Todo { content: "Fix the off-by-one in the pager".into(), status: "in_progress".into() },
        ];
        a.config.plan_sidebar = true;
        let wide = screen(&mut a, 140, 30);
        let row = |s: &str, needle: &str| s.lines().find(|l| l.contains(needle)).map(|l| l.find(needle).unwrap()).unwrap_or(0);
        // On the right, next to the conversation.
        assert!(row(&wide, "Fix the off-by-one") > 90, "{wide}");
        assert!(wide.contains("plan") && wide.contains("1/2"), "{wide}");
        // Narrow: above the prompt instead.
        let narrow = screen(&mut a, 100, 30);
        // Narrow: one compact line above the prompt (the finished step isn't listed).
        assert!(narrow.lines().any(|l| l.contains("plan") && l.contains("1/2") && l.contains("Fix the off-by-one")), "{narrow}");
        assert!(!narrow.contains("Read the code"), "{narrow}");
        // Off: never on the side.
        a.config.plan_sidebar = false;
        let off = screen(&mut a, 140, 30);
        assert!(off.lines().any(|l| l.contains("1/2") && l.contains("Fix the off-by-one")), "{off}");
    }

    #[test]
    fn background_shell_output_is_bounded_and_missing_files_are_safe() {
        let mut a = app();
        let g = a.generation;
        let path = std::env::temp_dir().join(format!("winfer-bg-{}.output", session::new_id()));
        a.on_agent(g, Ev::ToolStart { id: "bash1".into(), name: "Bash".into(), title: "watch".into(), input: json!({}) });
        a.on_agent(g, Ev::Task(TaskEv {
            id: "bg1".into(), tool_id: Some("bash1".into()), status: Some("running".into()),
            output_file: Some(path.to_string_lossy().into_owned()), ..Default::default()
        }));
        assert_eq!(a.running_shells(), 1);
        std::fs::write(&path, format!("{}\nlatest output\n", "x".repeat(40_000))).unwrap();
        a.tasks[0].polled = None;
        a.poll_shell_output();
        assert!(matches!(&a.items[0].block, Block::Tool { output, .. } if output == "latest output\n"));
        a.on_agent(g, Ev::Task(TaskEv { id: "bg1".into(), status: Some("completed".into()), exit_code: Some(0), ..Default::default() }));
        let s = screen(&mut a, 80, 20);
        assert!(s.contains("exit 0") && !s.contains("⇢ 1 bg"), "{s}");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn codex_commands_outliving_the_turn_stay_running_until_they_exit() {
        // Codex: the card has no result yet at turn end; output streams in after it.
        let mut a = app();
        let g = a.generation;
        a.on_agent(g, Ev::TurnStart);
        a.on_agent(g, Ev::ToolStart { id: "c1".into(), name: "PowerShell".into(), title: "watch #811".into(), input: json!({}) });
        a.on_agent(g, Ev::Task(TaskEv { id: "c1".into(), tool_id: Some("c1".into()), title: Some("watch #811".into()), status: Some("running".into()), ..Default::default() }));
        a.on_agent(g, Ev::TurnDone);
        a.on_agent(g, Ev::ToolOutput { id: "c1".into(), chunk: "#811: inProgress\n".into() });
        assert!(matches!(&a.items[0].block, Block::Tool { status: Status::Running, ended: None, .. }));
        assert_eq!(a.running_shells(), 1);
        let s = screen(&mut a, 100, 20);
        assert!(s.contains("⇢ bg") && !s.contains("failed"), "{s}");
        a.on_agent(g, Ev::Task(TaskEv { id: "c1".into(), status: Some("completed".into()), exit_code: Some(0), ..Default::default() }));
        a.on_agent(g, Ev::ToolEnd { id: "c1".into(), ok: true, output: "#811: succeeded\n".into(), diff: None });
        assert!(matches!(&a.items[0].block, Block::Tool { status: Status::Ok, output, .. } if output.contains("succeeded")));
        assert_eq!(a.running_shells(), 0);
        let s = screen(&mut a, 100, 20);
        assert!(s.contains("exit 0") && !s.contains("⇢ 1 bg"), "{s}");
    }

    #[test]
    fn background_shell_cards_survive_turn_end_and_show_output_and_exit() {
        let mut a = app();
        let g = a.generation;
        let path = std::env::temp_dir().join(format!("winfer-bg-{}.output", session::new_id()));
        std::fs::write(&path, "Watching CI\n").unwrap();
        a.items.push(Item::new(Block::User { text: "watch CI".into() }));
        a.on_agent(g, Ev::ToolStart { id: "bash1".into(), name: "Bash".into(), title: "gh run watch 123".into(), input: json!({}) });
        let task = |status: &str, exit_code| Ev::Task(TaskEv {
            id: "bg1".into(), tool_id: Some("bash1".into()), status: Some(status.into()),
            output_file: Some(path.to_string_lossy().into_owned()), exit_code, ..Default::default()
        });
        a.on_agent(g, task("running", None));
        a.on_agent(g, Ev::ToolEnd { id: "bash1".into(), ok: true, output: "background receipt".into(), diff: None });
        a.finish_running();
        assert_eq!(a.running_shells(), 1);
        assert_eq!(a.running_subagents(), 0);
        a.tasks[0].polled = None;
        let s = screen(&mut a, 100, 25);
        assert!(s.contains("⇢ bg") && s.contains("⇢ 1 bg") && s.contains("Watching CI"), "{s}");
        assert!(matches!(&a.items[1].block, Block::Tool { status: Status::Running, ended: None, .. }));
        std::fs::write(&path, "CI failed\n").unwrap();
        a.on_agent(g, task("failed", Some(1)));
        // A late launch receipt must not revive a finished task.
        a.on_agent(g, task("running", None));
        let s = screen(&mut a, 100, 25);
        assert_eq!(a.running_shells(), 0);
        assert!(!s.contains("⇢ 1 bg") && s.contains("exit 1") && s.contains("CI failed"), "{s}");
        assert!(matches!(&a.items[1].block, Block::Tool { status: Status::Failed, ended: Some(_), .. }));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn background_subagents_stay_running_until_their_task_ends() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.on_agent(g, Ev::ToolStart { id: "t1".into(), name: "Agent".into(), title: "Map the repo".into(), input: json!({}) });
        // Claude Code returns a backgrounded agent's call at once.
        a.on_agent(g, Ev::ToolEnd { id: "t1".into(), ok: true, output: "Launched in the background".into(), diff: None });
        assert_eq!(a.running_subagents(), 0);
        let task = |status: Option<&str>, tools: Option<u64>| Ev::Task(TaskEv { id: "k1".into(), tool_id: Some("t1".into()), agent: Some("Explore".into()), status: status.map(str::to_string), tools, last: Some("Grep".into()), ..Default::default() });
        a.on_agent(g, task(Some("running"), None));
        a.on_agent(g, task(None, Some(4)));
        assert_eq!(a.running_subagents(), 1);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("1 agent · Map the repo · 4 tools · Grep"), "{s}");
        // The turn ends but the agent keeps going: still working, the rule says why.
        a.on_agent(g, Ev::TurnStart);
        a.on_agent(g, Ev::TurnDone);
        assert!(!a.busy && a.working() && a.animating() && a.reported_working);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("1 background agent running…"), "{s}");
        a.on_agent(g, task(Some("completed"), None));
        assert_eq!(a.running_subagents(), 0);
        let s = screen(&mut a, 120, 30);
        assert!(!s.contains("1 agent") && !s.contains("background agent"), "{s}");
        // Not done yet: the backend starts a turn on the agent's report, and that ends the work.
        assert!(a.working() && a.reported_working);
        a.on_agent(g, Ev::TurnStart);
        assert!(a.reported_working);
        a.on_agent(g, Ev::TurnDone);
        assert!(!a.working() && !a.reported_working);
    }

    #[test]
    fn a_missing_report_turn_ends_the_work_after_a_grace() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        let task = |status: &str| Ev::Task(TaskEv { id: "s1".into(), status: Some(status.into()), ..Default::default() });
        a.on_agent(g, Ev::TurnStart);
        a.on_agent(g, task("running"));
        a.on_agent(g, Ev::TurnDone);
        a.on_agent(g, task("completed"));
        assert!(a.working() && a.reported_working);
        a.tasks[0].ended = Some(Instant::now() - REPORT_GRACE);
        a.report_status();
        assert!(!a.working() && !a.reported_working);
    }

    #[test]
    fn a_session_named_mid_turn_or_cleared_keeps_the_status_true() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.on_agent(g, Ev::TurnStart);
        // Claude Code names its session in the first turn: still working, no idle in between.
        a.on_agent(g, Ev::Session("s1".into()));
        assert!(a.hooked && a.reported_working);
        // /clear: a fresh, idle session, not a finished turn.
        a.new_session();
        assert!(a.hooked && !a.reported_working && a.items.is_empty());
    }

    #[test]
    fn a_finished_turn_ends_with_its_time() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        // Nothing shown for the turn: no rule.
        a.on_agent(g, Ev::TurnStart);
        a.on_agent(g, Ev::TurnDone);
        assert!(matches!(a.items.last().unwrap().block, Block::User { .. }));
        a.on_agent(g, Ev::TurnStart);
        a.items.push(Item::new(Block::Assistant { id: "a".into(), text: "done".into() }));
        a.on_agent(g, Ev::TurnDone);
        assert!(matches!(a.items.last().unwrap().block, Block::TurnTime { .. }));
        // Once its intro has played.
        a.items.last_mut().unwrap().born -= Duration::from_secs(1);
        let s = screen(&mut a, 60, 12);
        assert!(s.contains("── 0s ──"), "{s}");
    }

    #[test]
    fn a_turn_on_background_reports_continues_the_users_turn() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.on_agent(g, Ev::TurnStart);
        let started = Instant::now() - Duration::from_secs(30);
        a.turn_started = started;
        a.on_agent(g, Ev::Task(TaskEv { id: "k1".into(), agent: Some("Explore".into()), status: Some("running".into()), ..Default::default() }));
        a.items.push(Item::new(Block::Assistant { id: "a".into(), text: "waiting on it".into() }));
        a.on_agent(g, Ev::TurnDone);
        // Not idle yet: no turn time, the clock keeps going.
        assert!(a.turn_open && !matches!(a.items.last().unwrap().block, Block::TurnTime { .. }));
        a.on_agent(g, Ev::Task(TaskEv { id: "k1".into(), status: Some("completed".into()), ..Default::default() }));
        // The backend picks up the report: same turn, same clock.
        a.on_agent(g, Ev::TurnStart);
        assert_eq!(a.turn_started, started);
        a.items.push(Item::new(Block::Assistant { id: "b".into(), text: "done".into() }));
        a.on_agent(g, Ev::TurnDone);
        assert!(!a.turn_open);
        assert_eq!(a.items.iter().filter(|i| matches!(i.block, Block::TurnTime { .. })).count(), 1);
        assert!(matches!(a.items.last().unwrap().block, Block::TurnTime { took } if took >= Duration::from_secs(30)));
        // The next turn the backend starts on its own is a new one.
        a.on_agent(g, Ev::TurnStart);
        assert!(a.turn_started > started);
    }

    #[test]
    fn esc_stops_background_tasks_after_the_turn_ends() {
        let mut a = app();
        let g = a.generation;
        a.items.push(Item::new(Block::User { text: "go".into() }));
        a.on_agent(g, Ev::TurnStart);
        a.on_agent(g, Ev::Task(TaskEv { id: "k1".into(), agent: Some("Explore".into()), status: Some("running".into()), ..Default::default() }));
        a.on_agent(g, Ev::Task(TaskEv { id: "b1".into(), title: Some("npm run dev".into()), status: Some("running".into()), ..Default::default() }));
        a.on_agent(g, Ev::TurnDone);
        assert!(!a.busy && a.working());
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("esc to stop"), "{s}");
        key(&mut a, KeyCode::Esc);
        assert!(a.items.iter().any(|i| matches!(&i.block, Block::Notice { text, .. } if text == "Stopping 2 background tasks")));
        assert!(!a.reported_working);
        // The backend reports them stopped: nothing runs any more.
        a.on_agent(g, Ev::Task(TaskEv { id: "k1".into(), status: Some("stopped".into()), ..Default::default() }));
        a.on_agent(g, Ev::Task(TaskEv { id: "b1".into(), status: Some("killed".into()), ..Default::default() }));
        assert!(!a.working());
        // With nothing running, esc only clears the prompt.
        let n = a.items.len();
        key(&mut a, KeyCode::Esc);
        assert_eq!(a.items.len(), n);
    }

    #[test]
    fn background_shells_list_in_their_picker_and_stop_from_it() {
        let mut a = app();
        let g = a.generation;
        a.on_term(Event::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)));
        assert!(a.picker.is_none(), "nothing to list yet");
        a.on_agent(g, Ev::TurnStart);
        a.on_agent(g, Ev::ToolStart { id: "c1".into(), name: "Bash".into(), title: "pnpm dev".into(), input: json!({}) });
        a.on_agent(g, Ev::Task(TaskEv { id: "b1".into(), tool_id: Some("c1".into()), status: Some("running".into()), ..Default::default() }));
        a.on_agent(g, Ev::ToolOutput { id: "c1".into(), chunk: "ready on :5173\n".into() });
        a.on_agent(g, Ev::Task(TaskEv { id: "b2".into(), title: Some("cargo test".into()), status: Some("running".into()), ..Default::default() }));
        a.on_agent(g, Ev::Task(TaskEv { id: "b2".into(), status: Some("failed".into()), exit_code: Some(101), ..Default::default() }));
        a.on_agent(g, Ev::TurnDone);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("ctrl+b tasks"), "{s}");

        a.on_term(Event::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)));
        assert_eq!(a.picker.as_ref().unwrap().kind, PickKind::Tasks);
        a.overlay = Tween::new(1.0);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("Background tasks") && s.contains("Running") && s.contains("Finished") && s.contains("ctrl+x stop"), "{s}");
        assert!(s.contains("pnpm dev") && s.contains("ready on :5173") && s.contains("cargo test") && s.contains("exit 101"), "{s}");

        // The running shell is listed first; ctrl+x stops it by its task id.
        a.on_term(Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)));
        assert_eq!(a.toast.as_ref().map(|t| t.0.as_str()), Some("Stopping background task…"));
    }

    #[test]
    fn a_background_shell_opens_from_its_picker_and_follows_its_log_live() {
        let mut a = app();
        let g = a.generation;
        let path = std::env::temp_dir().join(format!("winfer-bg-{}.output", session::new_id()));
        std::fs::write(&path, "\x1b[32mstarting\x1b[0m\nprogress 10%\rprogress 50%\n").unwrap();
        a.on_agent(g, Ev::Task(TaskEv {
            id: "bg1".into(), title: Some("vite dev server".into()), description: Some("Serves the app".into()), status: Some("running".into()),
            output_file: Some(path.to_string_lossy().into_owned()), ..Default::default()
        }));
        a.open_tasks();
        a.on_term(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        assert!(a.picker.is_none() && a.task_log.is_some());
        a.overlay = Tween::new(1.0);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("vite dev server") && s.contains("Serves the app") && s.contains("running") && s.contains("following live"), "{s}");
        assert!(s.contains("starting") && s.contains("progress 50%") && !s.contains("progress 10%"), "{s}");

        // New output shows on a later read.
        std::fs::write(&path, "starting\nready on :5173\n").unwrap();
        a.task_log.as_mut().unwrap().read = None;
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("ready on :5173"), "{s}");

        // Esc goes back to the list.
        a.on_term(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(a.task_log.is_none() && a.picker.as_ref().is_some_and(|p| p.kind == PickKind::Tasks));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn subagents_show_in_the_status_bar_and_their_picker() {
        let mut a = app();
        let g = a.generation;
        let start = |a: &mut App, id: &str, title: &str| a.on_agent(g, Ev::ToolStart { id: id.into(), name: "Agent".into(), title: title.into(), input: json!({}) });
        a.items.push(Item::new(Block::User { text: "go".into() }));
        start(&mut a, "t1", "Find auth code");
        start(&mut a, "t2", "Review tests");
        a.on_agent(g, Ev::ToolOutput { id: "t1".into(), chunk: "Grep login src\nRead auth.rs\n".into() });
        a.on_agent(g, Ev::ToolEnd { id: "t2".into(), ok: true, output: "fine".into(), diff: None });
        assert_eq!(a.running_subagents(), 1);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("1 agent · Find auth code"), "{s}");

        start(&mut a, "t3", "Check docs");
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("2 agents"), "{s}");

        a.on_term(Event::Key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)));
        assert_eq!(a.picker.as_ref().unwrap().kind, PickKind::Agents);
        a.overlay = Tween::new(1.0);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("Sub-agents") && s.contains("Running") && s.contains("Finished") && s.contains("ctrl+x stop"), "{s}");
        assert!(s.contains("2 tools · Read auth.rs") && s.contains("done in"), "{s}");

        // The list stays live while open.
        a.on_agent(g, Ev::ToolEnd { id: "t1".into(), ok: true, output: "found".into(), diff: None });
        screen(&mut a, 120, 30);
        let p = a.picker.as_ref().unwrap();
        assert_eq!(p.items.iter().filter(|i| i.group == "Running").count(), 1);

        // Enter jumps to the chosen agent's card.
        for _ in 0..30 {
            a.items.push(Item::new(Block::Assistant { id: format!("m{}", a.items.len()), text: "filler".into() }));
        }
        screen(&mut a, 120, 30);
        key(&mut a, KeyCode::Enter);
        assert!(a.picker.is_none());
        assert!(a.scroll > 0);
        let s = screen(&mut a, 120, 30);
        assert!(s.contains("Check docs"), "{s}");
    }

    #[test]
    fn renders_the_welcome_and_a_conversation() {
        let mut a = app();
        let s = screen(&mut a, 90, 30);
        assert!(s.contains("winfer code"), "{s}");
        a.items.push(Item::new(Block::User { text: "hello".into() }));
        a.items.push(Item::new(Block::Assistant { id: "1".into(), text: "**Hi** there\n\n- a\n- b".into() }));
        let s = screen(&mut a, 90, 30);
        assert!(s.contains("Hi there") && s.contains("• a"), "{s}");
    }

    #[test]
    fn answers_the_agents_questions_one_by_one() {
        use crate::harness::event::Question;
        let mut a = app();
        let opts = |l: &[&str]| l.iter().map(|o| (o.to_string(), format!("about {o}"))).collect();
        let questions = vec![
            Question { header: "Lib".into(), question: "Which library?".into(), options: opts(&["serde", "nom"]), multi: false },
            Question { header: "Targets".into(), question: "Which targets?".into(), options: opts(&["mac", "linux", "windows"]), multi: true },
            Question { header: "Name".into(), question: "Crate name?".into(), options: Vec::new(), multi: false },
        ];
        let g = a.generation;
        a.on_agent(g, Ev::Approval(Approval { id: "q".into(), tool: "AskUserQuestion".into(), title: "Which library?".into(), questions, ..Default::default() }));
        let s = screen(&mut a, 90, 30);
        assert!(s.contains("Which library?") && s.contains("1. serde") && s.contains("about nom") && s.contains("1/3") && s.contains("waiting for your answer"), "{s}");
        key(&mut a, KeyCode::Char('2'));
        assert_eq!(a.answering.answers, ["nom"]);
        // Multi-select: tick two, enter.
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Char(' '));
        assert!(screen(&mut a, 90, 30).contains("[x] windows"));
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.answering.answers, ["nom", "mac, windows"]);
        // No options: typing goes straight to the answer; enter with nothing typed does nothing.
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.answering.answers.len(), 2);
        for c in "fastx".chars() {
            key(&mut a, KeyCode::Char(c));
        }
        key(&mut a, KeyCode::Backspace);
        assert!(screen(&mut a, 90, 30).contains("fast▏"));
        key(&mut a, KeyCode::Enter);
        assert!(a.approvals.is_empty() && a.answering.answers.is_empty());
    }

    #[test]
    fn renders_an_approval() {
        let mut a = app();
        a.approvals.push_back(Approval { id: "x".into(), tool: "Bash".into(), title: "rm -rf build".into(), detail: String::new(), diff: None, ..Default::default() });
        let s = screen(&mut a, 90, 30);
        assert!(s.contains("Allow Bash?") && s.contains("rm -rf build"), "{s}");
        key(&mut a, KeyCode::Char('n'));
        assert!(a.approvals.is_empty());
    }

    #[test]
    fn mouse_drag_marks_transcript_text() {
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let mut a = app();
        a.items.push(Item::new(Block::Assistant { id: "1".into(), text: "alpha beta\n\ngamma delta".into() }));
        let s = screen(&mut a, 60, 20);
        let rows: Vec<&str> = s.lines().collect();
        let y0 = rows.iter().position(|r| r.contains("alpha")).unwrap() as u16;
        let y1 = rows.iter().position(|r| r.contains("gamma")).unwrap() as u16;
        let col = |row: &str, word: &str| row[..row.find(word).unwrap()].chars().count() as u16;
        let x0 = col(rows[y0 as usize], "beta");
        let x1 = col(rows[y1 as usize], "gamma") + 4;
        let mouse = |kind, column, row| Event::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
        a.on_term(mouse(MouseEventKind::Down(MouseButton::Left), x0, y0));
        a.on_term(mouse(MouseEventKind::Drag(MouseButton::Left), x1, y1));
        let sel = a.selection.unwrap();
        assert_eq!(a.view.text(&sel), "beta\n\ngamma");
        let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
        term.draw(|f| super::super::view::draw(f, &mut a)).unwrap();
        assert_eq!(term.backend().buffer()[(x0, y0)].bg, super::super::theme::SELECTION());
        // A key press drops the mark.
        key(&mut a, KeyCode::Esc);
        assert!(a.selection.is_none());
    }
}
