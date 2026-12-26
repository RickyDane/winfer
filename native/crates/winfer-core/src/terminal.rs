//! Terminal sessions: an `alacritty_terminal` screen fed by the backend's PTY stream, kept
//! outside any view so layout changes and workspace switches never touch the running agent
//! (port of `src/features/terminal/xtermRegistry.ts`).

use crate::backend;
use crate::model::Pane;
use crate::standby;
use crate::theme;
use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{self, Rgb};
use parking_lot::Mutex;
use regex::Regex;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::Manager;
use tauri::ipc::{Channel, InvokeResponseBody};
use winfer_backend::pty;

/// Something a session reports to the app.
pub enum Event {
    Dirty(String),
    Title(String, String),
    /// OSC 9/777 message or bell.
    Notice(String, Option<String>),
    Output(String),
    DevUrl(String, String),
    Clipboard(String),
    FirstOutput(String),
    Spawned { pane_id: String, busy: bool, task: Option<String> },
    SpawnFailed(String),
    Worktree { pane_id: String, info: Option<crate::model::WorktreeInfo> },
    StartingProcess(String),
    /// Progress update for a pane's initial worktree/agent setup.
    Setup { pane_id: String, setup: crate::setup::ThreadSetup },
    /// Safe cancel/retry cleanup removed a half-made worktree; restores `cwd` and clears `worktree`.
    SetupClearedWorktree { pane_id: String, cwd: String },
    /// The pane's agent stands by: it has no process (see `standby`).
    Standby(String),
    /// Someone wrote to a pane whose agent stands by.
    Wake(String),
    Backend(String, serde_json::Value),
    OpenLink { pane_id: String, link: Link, editor: bool },
}

/// Something clickable in a terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Web(String),
    File { path: String, line: Option<usize> },
}

pub type Events = async_channel::Sender<Event>;

#[derive(Clone, Copy)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Proxy {
    pane_id: String,
    events: Events,
    input: mpsc::Sender<String>,
    size: Arc<Mutex<Size>>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::Title(title) => drop(self.events.try_send(Event::Title(self.pane_id.clone(), title))),
            TermEvent::Bell => drop(self.events.try_send(Event::Notice(self.pane_id.clone(), None))),
            TermEvent::PtyWrite(text) => drop(self.input.send(text)),
            TermEvent::ClipboardStore(_, text) => drop(self.events.try_send(Event::Clipboard(text))),
            TermEvent::ColorRequest(index, format) => {
                let p = theme::palette();
                let c = match index {
                    257 => p.background,
                    256 | 258 => p.foreground,
                    i if i < 16 => p.ansi[i],
                    _ => return,
                };
                let _ = self.input.send(format(Rgb { r: c[0], g: c[1], b: c[2] }));
            }
            TermEvent::TextAreaSizeRequest(format) => {
                let s = *self.size.lock();
                let _ = self.input.send(format(WindowSize { num_lines: s.rows as u16, num_cols: s.cols as u16, cell_width: 8, cell_height: 16 }));
            }
            _ => {}
        }
    }
}

/// Picks OSC 9 and 777 notifications out of the output (the terminal core ignores them).
#[derive(Default)]
struct OscScanner {
    state: u8,
    buffer: Vec<u8>,
}

impl OscScanner {
    fn feed(&mut self, bytes: &[u8], mut found: impl FnMut(&str)) {
        const MAX: usize = 4096;
        for &b in bytes {
            match self.state {
                0 if b == 0x1b => self.state = 1,
                1 if b == b']' => {
                    self.state = 2;
                    self.buffer.clear();
                }
                1 => self.state = 0,
                2 if b == 0x07 => {
                    self.finish(&mut found);
                    self.state = 0;
                }
                2 if b == 0x1b => self.state = 3,
                2 => {
                    if self.buffer.len() < MAX {
                        self.buffer.push(b);
                    } else {
                        self.state = 0;
                    }
                }
                3 => {
                    if b == b'\\' {
                        self.finish(&mut found);
                    }
                    self.state = 0;
                }
                _ => {}
            }
        }
    }

    fn finish(&self, found: &mut impl FnMut(&str)) {
        let text = String::from_utf8_lossy(&self.buffer);
        let Some((code, data)) = text.split_once(';') else { return };
        match code {
            "9" => found(data),
            "777" => {
                let mut parts = data.splitn(3, ';');
                if parts.next() == Some("notify") {
                    let joined: Vec<&str> = parts.filter(|p| !p.is_empty()).collect();
                    found(&joined.join(": "));
                }
            }
            _ => {}
        }
    }
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap());
static LOCAL_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https?://(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]):\d{2,5}(?:/[^\s"'<>)\]]*)?"#).unwrap());

/// The local dev-server URL in a chunk of output, if any (often colored inside the URL).
fn detect_dev_url(text: &str) -> Option<String> {
    let clean = ANSI.replace_all(text, "");
    let url = LOCAL_URL.find_iter(&clean).last()?;
    // "… on http://localhost:3000." ends the sentence, not the URL.
    let url = url.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?']);
    Some(url.replace("0.0.0.0", "localhost"))
}

/// What a URL can't run into inside a JSON string: escaped line breaks, quotes and colors.
fn unescape_json_text(text: &str) -> String {
    text.replace("\\n", " ").replace("\\r", " ").replace("\\t", " ").replace("\\\"", " ").replace("\\u001b", "\x1b")
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What a winfer code chat pane plugs into a session: the process speaks JSON lines instead of
/// drawing a screen, and text typed into the pane from elsewhere (send_to_pane, Approve) goes to
/// the chat's composer.
pub struct CodeHooks {
    pub tap: Box<dyn Fn(&[u8]) + Send + Sync>,
    pub input: Box<dyn Fn(&str) + Send + Sync>,
}

pub struct Session {
    pub pane_id: String,
    code: Mutex<Option<Arc<CodeHooks>>>,
    pub term: Mutex<Term<Proxy>>,
    parser: Mutex<ansi::Processor>,
    osc: Mutex<OscScanner>,
    pub size: Arc<Mutex<Size>>,
    input: mpsc::Sender<String>,
    pub spawned: AtomicBool,
    ready: AtomicBool,
    pub exited: AtomicBool,
    last_output: AtomicU64,
    /// A repaint was requested and not yet done.
    dirty: AtomicBool,
    pid: Mutex<Option<Option<u32>>>,
    /// Exits that came before the spawn returned (a restarted pane's old process).
    early_exits: Mutex<Vec<(u32, Option<u32>)>>,
    typed: Mutex<String>,
    events: Events,
    resize_tx: mpsc::Sender<(u16, u16)>,
    /// What the process was last started with, to start it again the same way.
    launch: Mutex<Option<(Pane, SpawnSettings)>>,
    /// Its thread is settled: no process, until `wake`.
    standby: AtomicBool,
    /// From `wake` until what was held went in.
    waking: AtomicBool,
    /// Input that came while there was no process to take it.
    held: Mutex<Vec<String>>,
    /// Processes `stand_by` ended: their exits are no news.
    ended: Mutex<Vec<Option<u32>>>,
    /// Since when the last of those is on its way out.
    ending: Mutex<Option<Instant>>,
    /// The pane shows its conversation, so a resumed chat needn't replay it.
    has_history: AtomicBool,
    replay: Mutex<Option<standby::ReplayFilter>>,
}

fn is_hover_report(data: &str) -> bool {
    data.strip_prefix("\x1b[<35;").is_some_and(|r| r.ends_with('M') && r[..r.len() - 1].chars().all(|c| c.is_ascii_digit() || c == ';'))
}

fn writer_thread(pane_id: String, rx: mpsc::Receiver<String>) {
    while let Ok(first) = rx.recv() {
        // Programs tracking the mouse get a report per cell crossed; only the last position
        // matters to one that's still catching up.
        let mut pending = vec![first];
        while let Ok(next) = rx.try_recv() {
            if is_hover_report(&next) && pending.last().is_some_and(|p| is_hover_report(p)) {
                pending.pop();
            }
            pending.push(next);
        }
        let data = pending.concat();
        if crate::connect_term::send_input(&pane_id, &data) {
            continue;
        }
        let app = backend::app();
        let _ = pty::pty_write(app.state(), pane_id.clone(), data);
    }
}

fn resize_thread(pane_id: String, rx: mpsc::Receiver<(u16, u16)>) {
    while let Ok(mut size) = rx.recv() {
        // Each resize makes a TUI repaint everything: during a drag it only gets the final one.
        while let Ok(next) = rx.recv_timeout(std::time::Duration::from_millis(60)) {
            size = next;
        }
        if crate::connect_term::send_resize(&pane_id, size.0, size.1) {
            continue;
        }
        let _ = pty::pty_resize(backend::app().state(), pane_id.clone(), size.0, size.1);
    }
}

impl Session {
    pub fn new(pane_id: &str, events: Events) -> Arc<Self> {
        let size = Arc::new(Mutex::new(Size { cols: 120, rows: 32 }));
        let (input, input_rx) = mpsc::channel();
        let (resize_tx, resize_rx) = mpsc::channel();
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        let proxy = Proxy { pane_id: pane_id.to_string(), events: events.clone(), input: input.clone(), size: size.clone() };
        let term = Term::new(config, &*size.lock(), proxy);
        let writer_id = pane_id.to_string();
        std::thread::spawn(move || writer_thread(writer_id, input_rx));
        let resize_id = pane_id.to_string();
        std::thread::spawn(move || resize_thread(resize_id, resize_rx));
        Arc::new(Self {
            pane_id: pane_id.to_string(),
            code: Mutex::new(None),
            term: Mutex::new(term),
            parser: Mutex::new(ansi::Processor::new()),
            osc: Mutex::new(OscScanner::default()),
            size,
            input,
            spawned: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            last_output: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            pid: Mutex::new(None),
            early_exits: Mutex::new(Vec::new()),
            typed: Mutex::new(String::new()),
            events,
            resize_tx,
            launch: Mutex::new(None),
            standby: AtomicBool::new(false),
            waking: AtomicBool::new(false),
            held: Mutex::new(Vec::new()),
            ended: Mutex::new(Vec::new()),
            ending: Mutex::new(None),
            has_history: AtomicBool::new(false),
            replay: Mutex::new(None),
        })
    }

    pub fn write_screen(&self, bytes: &[u8]) {
        {
            let mut term = self.term.lock();
            self.parser.lock().advance(&mut *term, bytes);
        }
        self.mark_dirty();
    }

    fn mark_dirty(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            let _ = self.events.try_send(Event::Dirty(self.pane_id.clone()));
        }
    }

    pub fn painted(&self) {
        self.dirty.store(false, Ordering::Release);
    }

    /// Output from the process (or, for a remote tile, from the other machine).
    pub fn on_output(self: &Arc<Self>, bytes: &[u8]) {
        // The last words of a process that was ended: what the pane shows stays.
        if self.is_standby() {
            return;
        }
        let filtered = {
            let mut replay = self.replay.lock();
            let out = replay.as_mut().map(|r| r.feed(bytes));
            if replay.as_ref().is_some_and(standby::ReplayFilter::done) {
                *replay = None;
            }
            out
        };
        let bytes = filtered.as_deref().unwrap_or(bytes);
        self.has_history.store(true, Ordering::Relaxed);
        crate::connect_term::tap(&self.pane_id, bytes, self.is_code());
        let first = self.last_output.swap(now_ms(), Ordering::Relaxed) == 0;
        if first {
            let _ = self.events.try_send(Event::FirstOutput(self.pane_id.clone()));
        }
        if let Some(code) = self.code.lock().clone() {
            (code.tap)(bytes);
            // A chat's dev server: in its tools' output (JSON lines; not the model's own address
            // or what anyone wrote).
            let text = String::from_utf8_lossy(bytes);
            let tool_output: String = text.lines().filter(|l| l.contains(r#""type":"tool_output""#) || l.contains(r#""type":"tool_end""#)).map(unescape_json_text).collect::<Vec<_>>().join(" ");
            if let Some(url) = detect_dev_url(&tool_output) {
                let _ = self.events.try_send(Event::DevUrl(self.pane_id.clone(), url));
            }
            return;
        }
        self.write_screen(bytes);
        let _ = self.events.try_send(Event::Output(self.pane_id.clone()));
        let mut notices = Vec::new();
        self.osc.lock().feed(bytes, |text| notices.push(text.to_string()));
        for notice in notices {
            let _ = self.events.try_send(Event::Notice(self.pane_id.clone(), Some(notice)));
        }
        if let Some(url) = detect_dev_url(&String::from_utf8_lossy(bytes)) {
            let _ = self.events.try_send(Event::DevUrl(self.pane_id.clone(), url));
        }
    }

    pub fn output_age_ms(&self) -> u64 {
        now_ms().saturating_sub(self.last_output.load(Ordering::Relaxed))
    }

    /// Input the user typed: tracks the current line, returns it when it's submitted.
    pub fn typed(&self, data: &str) -> Option<String> {
        self.send(data);
        if data.starts_with('\x1b') {
            return None;
        }
        let mut submitted = None;
        let mut typed = self.typed.lock();
        for ch in data.chars() {
            match ch {
                '\r' => submitted = Some(std::mem::take(&mut *typed)),
                '\x7f' => {
                    typed.pop();
                }
                c if c >= ' ' || c == '\n' => typed.push(c),
                _ => {}
            }
        }
        submitted
    }

    /// Makes this a winfer code chat session (before the process starts).
    pub fn attach_code(&self, hooks: CodeHooks) {
        *self.code.lock() = Some(Arc::new(hooks));
    }

    pub fn is_code(&self) -> bool {
        self.code.lock().is_some()
    }

    /// Writes protocol bytes to the process, bypassing the chat's input hook. Sent messages and
    /// answered approvals/questions go to the machines showing this chat.
    pub fn write_process(&self, data: &str) -> bool {
        if self.hold(data) {
            return true;
        }
        if self.ready.load(Ordering::Acquire) && !self.exited.load(Ordering::Relaxed) {
            let _ = self.input.send(data.to_string());
            let echo = crate::connect_term::chat_echo(data);
            if !echo.is_empty() {
                crate::connect_term::tap(&self.pane_id, echo.as_bytes(), true);
            }
            true
        } else {
            false
        }
    }

    /// Writes to the process through its one writer thread, so keys from another machine stay in
    /// order with each other and with what's typed here (no chat input hook). A chat's messages
    /// and approval/question answers from `peer` show here and on the other machines showing it.
    pub fn write_remote(&self, data: &str, peer: &str) {
        if !self.hold_for(data, Some(peer)) {
            let _ = self.input.send(data.to_string());
        } else if self.is_code() {
            // It was shown when it was taken.
            return;
        }
        let Some(code) = self.code.lock().clone() else { return };
        let echo = crate::connect_term::chat_echo(data);
        if !echo.is_empty() {
            crate::connect_term::tap_except(&self.pane_id, echo.as_bytes(), true, Some(peer));
            (code.tap)(echo.as_bytes());
        }
    }

    /// Replaces what the screen shows (the chat's transcript as text, for read_pane and summaries).
    pub fn set_screen_text(&self, text: &str) {
        let mut bytes = b"\x1b[2J\x1b[3J\x1b[H".to_vec();
        bytes.extend_from_slice(text.replace('\n', "\r\n").as_bytes());
        self.write_screen(&bytes);
    }

    /// Writes to the process as if typed.
    pub fn send(&self, data: &str) {
        if let Some(code) = self.code.lock().clone() {
            (code.input)(data);
            return;
        }
        if self.hold(data) {
            return;
        }
        if self.spawned.load(Ordering::Relaxed) && !self.exited.load(Ordering::Relaxed) {
            let _ = self.input.send(data.to_string());
        }
    }

    /// Pastes as one block when the program or the pane calls for it.
    pub fn paste(&self, text: &str, provider: &str) {
        let bracketed = self.term.lock().mode().contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE);
        let multi_line = text.trim_end().contains(['\r', '\n']);
        let clean = text.replace("\x1b[200~", "").replace("\x1b[201~", "").replace("\r\n", "\r").replace('\n', "\r");
        if bracketed || (multi_line && provider != "shell") {
            self.send(&format!("\x1b[200~{clean}\x1b[201~"));
        } else {
            self.send(&clean);
        }
    }

    /// The tile's size; ignored while a paired machine sizes this pane (see `connect_term`).
    pub fn resize(&self, cols: usize, rows: usize) {
        if crate::connect_term::sized_by(&self.pane_id).is_some() {
            return;
        }
        self.force_resize(cols, rows);
    }

    pub fn force_resize(&self, cols: usize, rows: usize) {
        let new = Size { cols: cols.max(2), rows: rows.max(2) };
        {
            let mut size = self.size.lock();
            if size.cols == new.cols && size.rows == new.rows {
                return;
            }
            *size = new;
        }
        self.term.lock().resize(new);
        if self.spawned.load(Ordering::Relaxed) {
            let _ = self.resize_tx.send((new.cols as u16, new.rows as u16));
        }
    }

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
        self.mark_dirty();
    }

    /// Finds `query` (case-insensitive) in the scrollback and selects the next or previous match,
    /// scrolling it into view: (index, count) of matches. An empty query clears the selection.
    pub fn search(&self, query: &str, forward: bool) -> Option<(usize, usize)> {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::{Selection, SelectionType};
        let mut term = self.term.lock();
        if query.is_empty() {
            term.selection = None;
            drop(term);
            self.mark_dirty();
            return None;
        }
        let needle: Vec<char> = query.to_lowercase().chars().collect();
        let grid = term.grid();
        let (rows, cols) = (grid.screen_lines() as i32, grid.columns());
        let mut matches: Vec<(i32, usize)> = Vec::new();
        for line in -(grid.history_size() as i32)..rows {
            let row = &grid[Line(line)];
            let chars: Vec<char> = (0..cols).map(|c| row[Column(c)].c.to_lowercase().next().unwrap_or(' ')).collect();
            if chars.len() >= needle.len() {
                for start in 0..=chars.len() - needle.len() {
                    if chars[start..start + needle.len()] == needle[..] {
                        matches.push((line, start));
                    }
                }
            }
        }
        if matches.is_empty() {
            term.selection = None;
            drop(term);
            self.mark_dirty();
            return Some((0, 0));
        }
        let current = term.selection.as_ref().and_then(|s| s.to_range(&term)).map(|r| (r.start.line.0, r.start.column.0));
        let index = match current.and_then(|c| matches.iter().position(|m| *m == c)) {
            Some(i) if forward => (i + 1) % matches.len(),
            Some(i) => (i + matches.len() - 1) % matches.len(),
            // A new search starts at the latest output.
            None => matches.len() - 1,
        };
        let (line, col) = matches[index];
        let mut selection = Selection::new(SelectionType::Simple, Point::new(Line(line), Column(col)), Side::Left);
        selection.update(Point::new(Line(line), Column(col + needle.len() - 1)), Side::Right);
        term.selection = Some(selection);
        // Scrolled so the match sits in view, about mid-screen when it was off screen.
        let offset = term.grid().display_offset() as i32;
        if line < -offset || line >= rows - offset {
            let target = (rows / 2 - line).clamp(0, term.grid().history_size() as i32);
            term.scroll_display(Scroll::Delta(target - offset));
        }
        drop(term);
        self.mark_dirty();
        Some((index, matches.len()))
    }

    // ---- standing by (see `standby`) ----

    /// Its process is up and takes input.
    pub fn running(&self) -> bool {
        self.ready.load(Ordering::Acquire) && !self.exited.load(Ordering::Relaxed) && !self.is_standby()
    }

    pub fn is_standby(&self) -> bool {
        self.standby.load(Ordering::Acquire)
    }

    /// On its way back up, or with input still to go in.
    pub fn is_waking(&self) -> bool {
        self.waking.load(Ordering::Acquire)
    }

    /// A session not started yet won't start a process: its thread is settled.
    pub fn keep_down(&self) {
        if !self.spawned.load(Ordering::Acquire) {
            self.standby.store(true, Ordering::Release);
        }
    }

    /// What the process was last started with (or would have been, standing by).
    pub fn launched(&self) -> Option<(Pane, SpawnSettings)> {
        self.launch.lock().clone()
    }

    /// Text typed but not sent; it is only in the process.
    pub fn has_unsent(&self) -> bool {
        !self.typed.lock().trim().is_empty()
    }

    /// Takes input meant for a process that stands by; `false` when there is one to take it.
    pub fn hold(&self, data: &str) -> bool {
        self.hold_for(data, None)
    }

    /// `hold`; `peer`: the machine it comes from, which shows its own messages already.
    fn hold_for(&self, data: &str, peer: Option<&str>) -> bool {
        let mut held = self.held.lock();
        let asleep = self.is_standby();
        if !asleep && !self.is_waking() {
            return false;
        }
        let chat = self.is_code();
        let what = standby::held(data, chat, !asleep || !held.is_empty());
        if what == standby::Held::Drop {
            return true;
        }
        held.push(data.to_string());
        drop(held);
        let echo = if chat { crate::connect_term::chat_echo(data) } else { String::new() };
        if !echo.is_empty() {
            crate::connect_term::tap_except(&self.pane_id, echo.as_bytes(), true, peer);
            if let Some(code) = peer.and_then(|_| self.code.lock().clone()) {
                (code.tap)(echo.as_bytes());
            }
        }
        if asleep && what == standby::Held::Wake {
            let _ = self.events.try_send(Event::Wake(self.pane_id.clone()));
        }
        true
    }

    /// Shows `bytes` as if the process had put them out, without counting as activity.
    fn show(&self, bytes: &[u8]) {
        crate::connect_term::tap(&self.pane_id, bytes, self.is_code());
        match self.code.lock().clone() {
            Some(code) => (code.tap)(bytes),
            None => self.write_screen(bytes),
        }
    }

    /// The conversation of a pane that stands by without having run here; nothing once it wakes.
    fn show_history(&self, bytes: &[u8]) {
        let _gate = self.replay.lock();
        if self.is_standby() && !self.has_history.swap(true, Ordering::Relaxed) {
            self.show(bytes);
        }
    }

    /// The process is about to be ended: from here on its output and exit are no news. `false`
    /// when there's none to end.
    fn fall_asleep(&self) -> bool {
        if !self.running() || self.is_waking() || crate::connect_term::is_remote(&self.pane_id) {
            return false;
        }
        {
            let _held = self.held.lock();
            self.standby.store(true, Ordering::Release);
        }
        self.ready.store(false, Ordering::Release);
        self.ended.lock().push(self.pid.lock().take().flatten());
        *self.ending.lock() = Some(Instant::now());
        self.show(if self.is_code() { standby::chat_note() } else { standby::terminal_note() }.as_bytes());
        true
    }

    /// Readies a session that stands by for a new process.
    fn wake_up(&self) -> bool {
        {
            // Input is held throughout: by `waking` from here on.
            let _held = self.held.lock();
            if !self.is_standby() {
                return false;
            }
            self.waking.store(true, Ordering::Release);
        }
        {
            let mut replay = self.replay.lock();
            *replay = (self.is_code() && self.has_history.load(Ordering::Relaxed)).then(Default::default);
            self.standby.store(false, Ordering::Release);
        }
        if !self.is_code() {
            self.show(standby::terminal_reset().as_bytes());
        }
        self.ready.store(false, Ordering::Release);
        self.exited.store(false, Ordering::Relaxed);
        self.last_output.store(0, Ordering::Relaxed);
        *self.pid.lock() = None;
        self.early_exits.lock().clear();
        self.typed.lock().clear();
        self.spawned.store(false, Ordering::Release);
        true
    }

    /// Blocks until the process that was told to end has (5 seconds at most).
    fn wait_ended(&self) {
        while self.ending.lock().is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether the exit of `pid` is one `stand_by` brought about.
    fn claim_ended(&self, pid: Option<u32>) -> bool {
        let mut ended = self.ended.lock();
        let Some(i) = ended.iter().position(|e| *e == pid) else { return false };
        ended.remove(i);
        *self.ending.lock() = None;
        true
    }

    /// Puts in what was held, once the process takes input. Blocks.
    fn release_held(&self) {
        let nap = |ms| std::thread::sleep(Duration::from_millis(ms));
        let up = |s: &Self| s.ready.load(Ordering::Acquire);
        let gone = |s: &Self| s.exited.load(Ordering::Relaxed) || s.is_standby();
        while !up(self) && !gone(self) {
            nap(50);
        }
        // A terminal agent reads its input once it has drawn; its history takes a moment.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.is_code() && !gone(self) && Instant::now() < deadline && (self.last_output.load(Ordering::Relaxed) == 0 || self.output_age_ms() < 1500) {
            nap(100);
        }
        // Keys now would pick an answer: the user does that first.
        let deadline = Instant::now() + Duration::from_secs(600);
        while !self.is_code() && !gone(self) && Instant::now() < deadline && standby::shows_picker(&self.read_text(30)) {
            nap(500);
        }
        loop {
            let keys = {
                let mut held = self.held.lock();
                let keys = std::mem::take(&mut *held);
                if keys.is_empty() || gone(self) {
                    self.waking.store(false, Ordering::Release);
                    return;
                }
                keys
            };
            for data in if self.is_code() { keys } else { standby::keystrokes(keys) } {
                let _ = self.input.send(data);
                if !self.is_code() {
                    nap(200);
                }
            }
        }
    }

    pub fn write_note(&self, text: &str) {
        self.write_screen(text.as_bytes());
    }

    /// Last `lines` lines of screen and scrollback as plain text.
    pub fn read_text(&self, lines: usize) -> String {
        let term = self.term.lock();
        let grid = term.grid();
        let top = -(grid.history_size() as i32);
        let text_of = |line: i32| {
            let row = &grid[Line(line)];
            let mut text: String = (0..grid.columns()).map(|c| row[Column(c)].c).collect();
            text.truncate(text.trim_end().len());
            text
        };
        // Blank rows below the last output don't count, so a short screen still reads.
        let mut bottom = grid.screen_lines() as i32;
        while bottom > top && text_of(bottom - 1).is_empty() {
            bottom -= 1;
        }
        let start = (bottom - lines as i32).max(top);
        (start..bottom).map(text_of).collect::<Vec<_>>().join("\n")
    }

    /// The logical line at a viewport row (wrapped rows joined) and the column's char index in it.
    pub fn logical_line(&self, row: usize, col: usize) -> (String, usize) {
        use alacritty_terminal::term::cell::Flags;
        let term = self.term.lock();
        let grid = term.grid();
        let offset = grid.display_offset() as i32;
        let columns = grid.columns();
        let wrapped = |line: i32| grid[Line(line)][Column(columns - 1)].flags.contains(Flags::WRAPLINE);
        let top_limit = -(grid.history_size() as i32);
        let bottom_limit = grid.screen_lines() as i32 - 1;
        let target = row as i32 - offset;
        let mut top = target;
        while top > top_limit && wrapped(top - 1) {
            top -= 1;
        }
        let mut bottom = target;
        while bottom < bottom_limit && wrapped(bottom) {
            bottom += 1;
        }
        let mut text = String::new();
        let mut index = 0;
        for line in top..=bottom {
            for c in 0..columns {
                let cell = &grid[Line(line)][Column(c)];
                if line == target && c == col {
                    index = text.chars().count();
                }
                if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    text.push(cell.c);
                }
            }
        }
        (text, index)
    }

    /// An OSC 8 hyperlink at a viewport cell.
    pub fn hyperlink_at(&self, row: usize, col: usize) -> Option<String> {
        let term = self.term.lock();
        let grid = term.grid();
        let offset = grid.display_offset() as i32;
        grid[Line(row as i32 - offset)][Column(col)].hyperlink().map(|h| h.uri().to_string())
    }

    /// `true` if this exit belongs to the running process (see `earlyExits` in the original).
    fn claim_exit(&self, code: u32, pid: Option<u32>) -> bool {
        let known = *self.pid.lock();
        let Some(current) = known else {
            self.early_exits.lock().push((code, pid));
            return false;
        };
        if pid.is_some() && current.is_some() && pid != current {
            return false;
        }
        self.mark_exited(code);
        true
    }

    fn mark_exited(&self, code: u32) {
        self.exited.store(true, Ordering::Relaxed);
        self.write_note(&format!("\r\n\x1b[2m[process exited with code {code}]\x1b[0m\r\n"));
    }
}

static WEB_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\b[a-z][\w+.-]*://[^\s"'<>]+"#).unwrap());

/// A file URI's path, if `uri` is one (`file://…`, `vscode://file/…`).
pub fn file_from_uri(uri: &str) -> Option<(String, Option<usize>)> {
    let rest = uri.strip_prefix("file://").or_else(|| uri.strip_prefix("vscode://file"))?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = url::Url::parse(&format!("file://{rest}")).ok().and_then(|u| u.to_file_path().ok()).map_or(rest.to_string(), |p| p.display().to_string());
    Some(split_position(&crate::folders::strip_drive_slash(&decoded)))
}

/// A tool's `path` argument as a path: a `file://` URI or `/C:/x` made plain.
pub fn tool_path(path: &str) -> String {
    match path.strip_prefix("file://") {
        Some(_) => file_from_uri(path).map_or_else(|| path.to_string(), |(p, _)| p),
        None => crate::folders::strip_drive_slash(path).into_owned(),
    }
}

/// Takes `:line`, `:line:col`, `:from-to` or `#L12` off the end of a path.
fn split_position(token: &str) -> (String, Option<usize>) {
    static POS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*?)(?::|#L)(\d+)(?:[:-]L?\d+)?$").unwrap());
    match POS.captures(token) {
        Some(c) => (c[1].to_string(), c[2].parse().ok()),
        None => (token.to_string(), None),
    }
}

/// The URL or file-looking token at char `index` of a line.
pub fn link_at(text: &str, index: usize) -> Option<Link> {
    let chars: Vec<char> = text.chars().collect();
    if index >= chars.len() {
        return None;
    }
    for m in WEB_URL.find_iter(text) {
        let start = text[..m.start()].chars().count();
        let end = start + m.as_str().chars().count();
        if (start..end).contains(&index) {
            let url = m.as_str().trim_end_matches(['.', ',', ';', ':', ')', ']', '}']);
            return Some(Link::Web(url.to_string()));
        }
    }
    let path_char = |c: char| c.is_alphanumeric() || "_.@+-/\\~:#".contains(c);
    if !path_char(chars[index]) {
        return None;
    }
    let mut start = index;
    while start > 0 && path_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = index + 1;
    while end < chars.len() && path_char(chars[end]) {
        end += 1;
    }
    let token: String = chars[start..end].iter().collect();
    let token = token.trim_end_matches(['.', ',', ':', ';']).trim_start_matches(':');
    let (path, line) = split_position(token);
    let name = path.rsplit(['/', '\\']).next().unwrap_or(&path);
    let has_extension = name.rsplit_once('.').is_some_and(|(_, e)| (1..=12).contains(&e.len()) && e.chars().any(char::is_alphabetic) && e.chars().all(char::is_alphanumeric));
    let known = ["Makefile", "Dockerfile", "LICENSE", "README", "Gemfile", "Justfile"].contains(&name);
    let dotfile = name.starts_with('.') && name.len() > 1;
    (has_extension || known || dotfile || path.contains('/')).then_some(Link::File { path, line })
}

/// Every live session, by pane id.
#[derive(Default)]
pub struct Sessions {
    map: Mutex<HashMap<String, Arc<Session>>>,
}

pub static SESSIONS: LazyLock<Sessions> = LazyLock::new(Sessions::default);

impl Sessions {
    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.map.lock().get(id).cloned()
    }

    pub fn get_or_create(&self, id: &str, events: &Events) -> Arc<Session> {
        self.map.lock().entry(id.to_string()).or_insert_with(|| Session::new(id, events.clone())).clone()
    }

    pub fn remove(&self, id: &str) -> Option<Arc<Session>> {
        self.map.lock().remove(id)
    }

}

/// A `pty://exit` event: `true` if it ended the pane's current process.
pub fn on_exit(pane_id: &str, code: u32, pid: Option<u32>) -> bool {
    SESSIONS.get(pane_id).is_some_and(|s| s.claim_exit(code, pid))
}

/// Whether the pane's agent stands by.
pub fn is_standby(pane_id: &str) -> bool {
    SESSIONS.get(pane_id).is_some_and(|s| s.is_standby())
}

/// Whether a `pty://exit` is that of a process `stand_by` ended: nothing to tell anyone.
pub fn stood_down(pane_id: &str, pid: Option<u32>) -> bool {
    SESSIONS.get(pane_id).is_some_and(|s| s.claim_ended(pid))
}

/// Ends the pane's process and what it started, and keeps everything else: the session, what it
/// shows, and its watchers on other machines. `false` when no process is up.
pub fn stand_by(pane_id: &str) -> bool {
    if !SESSIONS.get(pane_id).is_some_and(|s| s.fall_asleep()) {
        return false;
    }
    let id = pane_id.to_string();
    backend::background(move || pty::pty_kill(backend::app().state(), id));
    true
}

/// Ends the pane's process, unannounced, and waits until it's gone (5 seconds at most): its
/// session is about to go on in another program, and two must never write to it. Blocks.
pub fn vacate(pane_id: &str) {
    let Some(session) = SESSIONS.get(pane_id) else { return };
    session.fall_asleep();
    // Also one still starting, which doesn't fall asleep.
    pty::pty_kill(backend::app().state(), pane_id.to_string());
    session.wait_ended();
}

/// Forgets the session of a pane that was vacated: the next one is another program's. Machines
/// that show it are told it ended, and attach to the new one once they hear of it.
pub fn replaced(pane_id: &str) {
    SESSIONS.remove(pane_id);
    crate::connect_term::exited(pane_id, 0);
}

/// Starts the process of a pane that stands by again, resuming its session, with `pane` and
/// `settings` as they are now. `false` when it doesn't stand by.
pub fn wake(pane_id: &str, mut pane: Pane, settings: SpawnSettings, events: Events) -> bool {
    let Some(session) = SESSIONS.get(pane_id).filter(|s| s.wake_up()) else { return false };
    pane.resume |= pane.session_id.as_ref().is_some_and(|s| !s.is_empty());
    // Both went in when it first started.
    pane.prompt = None;
    pane.attachments.clear();
    std::thread::spawn(move || {
        // The kill goes by pane: it must be through before there's a new process to hit.
        session.wait_ended();
        // Closed or restarted meanwhile.
        if !SESSIONS.get(&session.pane_id).is_some_and(|s| Arc::ptr_eq(&s, &session)) {
            return;
        }
        spawn(session.clone(), pane, settings, events);
        session.release_held();
    });
    true
}

/// What `pty_spawn` needs to know, from the app's state at the moment the pane starts.
#[derive(Clone)]
pub struct SpawnSettings {
    pub auto_approve: bool,
    pub system_prompt: String,
    pub hidden_tools: Vec<String>,
    pub setup_script: Option<String>,
}

impl SpawnSettings {
    pub fn of(state: &crate::model::AppState, pane: &Pane) -> Self {
        // Standalone "No project" chores run directly in `~` without worktree isolation:
        // never inherit global `auto_approve` flags (`--dangerously-skip-permissions`, `--yolo`).
        let no_project = pane.workspace_id == crate::model::NO_PROJECT_WORKSPACE_ID;
        Self {
            // Nor does an agent someone else's message started: `--yolo` would beat its plan mode.
            auto_approve: !no_project && !pane.outside && state.auto_approve.contains(&pane.provider),
            system_prompt: state.system_prompt_of(),
            hidden_tools: state.hidden_tools(),
            setup_script: state.workspace_setup_script(&pane.workspace_id),
        }
    }
}

struct SetupRunHandle {
    token: u64,
    cancel: Arc<AtomicBool>,
}

static SETUP_RUN_SEQ: AtomicU64 = AtomicU64::new(1);
static SETUP_RUNS: LazyLock<Mutex<HashMap<String, SetupRunHandle>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn begin_setup_run(pane_id: &str) -> (u64, Arc<AtomicBool>) {
    let token = SETUP_RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    let mut map = SETUP_RUNS.lock();
    if let Some(prev) = map.insert(pane_id.to_string(), SetupRunHandle { token, cancel: cancel.clone() }) {
        prev.cancel.store(true, Ordering::Release);
    }
    (token, cancel)
}

fn finish_setup_run(pane_id: &str, token: u64) {
    let mut map = SETUP_RUNS.lock();
    if map.get(pane_id).is_some_and(|h| h.token == token) {
        map.remove(pane_id);
    }
}

/// Signals an in-flight setup run for `pane_id` to abort. Returns `true` if a live run was signalled.
pub fn cancel_setup(pane_id: &str) -> bool {
    let map = SETUP_RUNS.lock();
    if let Some(handle) = map.get(pane_id) {
        handle.cancel.store(true, Ordering::Release);
        true
    } else {
        false
    }
}

/// Cancels setup for `pane_id`. If a setup task is currently running, signals it so it aborts and
/// runs safe cleanup itself; otherwise runs safe cleanup off the UI thread for the failed/interrupted setup.
pub fn cancel_and_cleanup_setup(pane_id: String, mut setup: crate::setup::ThreadSetup, events: Events) {
    if cancel_setup(&pane_id) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let note = cleanup_on_abort(&pane_id, &mut setup, &events).await;
        setup.mark_cancelled(note, crate::setup::now_ms());
        let _ = events.try_send(Event::Setup { pane_id, setup });
    });
}

/// Retries a failed, interrupted, or cancelled setup (or skips the failed step when `start_anyway`
/// is true and safe). Always runs off the UI thread.
pub fn retry_setup(
    session: Arc<Session>,
    pane: Pane,
    settings: SpawnSettings,
    existing: crate::setup::ThreadSetup,
    start_anyway: bool,
    events: Events,
) {
    session.exited.store(false, Ordering::Relaxed);
    session.ready.store(false, Ordering::Release);
    session.spawned.store(true, Ordering::Release);
    run_setup_pipeline(session, pane, settings, Some(existing), Some(start_anyway), events);
}

/// Gives an agent pane its worktree, then starts its process. Runs off the UI thread.
pub fn spawn(session: Arc<Session>, pane: Pane, settings: SpawnSettings, events: Events) {
    if session.spawned.swap(true, Ordering::AcqRel) {
        return;
    }
    // Another machine's pane: its process runs there; attach to it.
    if let Some(remote) = pane.remote.clone() {
        crate::connect_term::register(&pane.id, &remote.peer, &remote.pane);
        session.ready.store(true, Ordering::Release);
        let size = *session.size.lock();
        crate::connect::send(&remote.peer, json!({"t": "term.attach", "paneId": remote.pane, "cols": size.cols, "rows": size.rows}));
        let _ = events.try_send(Event::Spawned { pane_id: pane.id.clone(), busy: false, task: None });
        let _ = settings;
        return;
    }
    *session.launch.lock() = Some((pane.clone(), settings.clone()));
    // Its thread is settled: no process, but what was said so far.
    if session.is_standby() {
        let _ = events.try_send(Event::Standby(pane.id.clone()));
        backend::background(move || {
            let past = standby::history(&pane, session.is_code());
            session.show_history(&past);
        });
        return;
    }
    run_setup_pipeline(session, pane, settings, None, None, events);
}

fn emit_setup(events: &Events, pane_id: &str, setup: &Option<crate::setup::ThreadSetup>) {
    if let Some(s) = setup {
        let _ = events.try_send(Event::Setup { pane_id: pane_id.to_string(), setup: s.clone() });
    }
}

async fn cleanup_on_abort(pane_id: &str, setup: &mut crate::setup::ThreadSetup, events: &Events) -> Option<String> {
    let created = setup.created.clone()?;
    let created_repo = created.repo.clone();
    let created_branch = created.created_branch;
    let app = backend::app().clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let wt_dir = winfer_backend::worktree::worktrees_dir_for(&app)?;
        Ok::<_, String>(crate::setup::cleanup_created(&wt_dir, &created))
    })
    .await;
    match res {
        Ok(Ok(rep)) => {
            if rep.removed_worktree {
                let restore_cwd = setup.source_cwd.clone().unwrap_or(created_repo);
                let _ = events.try_send(Event::SetupClearedWorktree {
                    pane_id: pane_id.to_string(),
                    cwd: restore_cwd,
                });
            }
            if rep.removed_worktree && (rep.removed_branch || !created_branch) {
                setup.created = None;
            } else if let Some(c) = setup.created.as_mut() {
                if rep.removed_worktree {
                    c.created_worktree = false;
                }
                if rep.removed_branch {
                    c.created_branch = false;
                }
            }
            rep.summary()
        }
        Ok(Err(e)) => Some(format!("Cleanup warning: {e}")),
        Err(e) => Some(format!("Cleanup warning: {e}")),
    }
}

fn run_setup_pipeline(
    session: Arc<Session>,
    mut pane: Pane,
    settings: SpawnSettings,
    existing: Option<crate::setup::ThreadSetup>,
    retry_start_anyway: Option<bool>,
    events: Events,
) {
    let id = pane.id.clone();
    let (token, cancel) = begin_setup_run(&id);

    tauri::async_runtime::spawn(async move {
        use crate::setup::{CreatedWorktree, ScriptOutcome, SetupKind, SetupStepId, ThreadSetup, now_ms};
        use winfer_backend::worktree::{CheckoutOutcome, FetchBaseOutcome, SubmodulesOutcome};

        let mut setup: Option<ThreadSetup>;
        let start_step: SetupStepId;

        if let Some(mut prev) = existing {
            let start_anyway = retry_start_anyway.unwrap_or(false);
            if start_anyway {
                let Some(failed) = prev.can_start_anyway() else {
                    finish_setup_run(&id, token);
                    return;
                };
                let skip_out = match failed {
                    SetupStepId::FetchBase => "Skipped after failure; using local base branch.",
                    _ => "Skipped after failure.",
                };
                prev.skip_step(failed, "skipped", Some(skip_out));
                if failed == SetupStepId::FetchBase {
                    prev.start_ref = None;
                }
                let Some(next) = failed.next_worktree_step() else {
                    finish_setup_run(&id, token);
                    return;
                };
                prev.prepare_retry(next, now_ms());
                start_step = next;
                setup = Some(prev);
            } else {
                // Check worktree existence off the UI thread before deciding safe resume step.
                let wt_path = prev.created.as_ref().map(|c| c.path.clone()).or_else(|| pane.worktree.as_ref().map(|w| w.path.clone()));
                let wt_exists = match wt_path {
                    Some(p) => tauri::async_runtime::spawn_blocking(move || {
                        let path = std::path::Path::new(&p);
                        path.is_dir() && path.join(".git").exists()
                    })
                    .await
                    .unwrap_or(false),
                    None => false,
                };
                let plan = prev.retry_plan(wt_exists);
                if plan.needs_cleanup() {
                    let _ = cleanup_on_abort(&id, &mut prev, &events).await;
                    if let Some(src) = prev.source_cwd.clone() {
                        pane.cwd = src;
                    }
                } else if wt_exists
                    && let Some(wt) = prev.created.as_ref()
                {
                    pane.cwd = wt.path.clone();
                }
                start_step = plan.start_step();
                prev.prepare_retry(start_step, now_ms());
                setup = Some(prev);
            }
            emit_setup(&events, &id, &setup);
        } else if pane.wants_worktree && pane.worktree.is_none() {
            setup = Some(ThreadSetup::new_worktree(&pane.cwd, now_ms()));
            start_step = SetupStepId::FetchBase;
            emit_setup(&events, &id, &setup);
        } else if !pane.resume {
            setup = Some(ThreadSetup::new_direct(&pane.cwd, now_ms()));
            start_step = SetupStepId::StartAgent;
            emit_setup(&events, &id, &setup);
        } else {
            setup = None;
            start_step = SetupStepId::StartAgent;
        }

        let source_cwd = setup
            .as_ref()
            .and_then(|s| s.source_cwd.clone())
            .unwrap_or_else(|| pane.cwd.clone());

        let is_worktree_flow = setup.as_ref().is_some_and(|s| s.kind == SetupKind::Worktree);
        let mut skip_worktree_steps = !is_worktree_flow;

        // ---- Step 1: Fetch base branch ----
        if !skip_worktree_steps && start_step.order() <= SetupStepId::FetchBase.order() {
            if let Some(s) = setup.as_mut() {
                s.start_step(SetupStepId::FetchBase, now_ms());
            }
            emit_setup(&events, &id, &setup);

            let dir = winfer_backend::pty::resolve_cwd(Some(&source_cwd));
            let c = cancel.clone();
            let fetched = tauri::async_runtime::spawn_blocking(move || {
                winfer_backend::worktree::fetch_base_for_worktree(&dir, &c)
            })
            .await;

            match fetched {
                Ok(FetchBaseOutcome::NotAGitRepo) => {
                    let _ = events.try_send(Event::Worktree { pane_id: id.clone(), info: None });
                    if pane.race_id.is_some() {
                        let msg = format!("{} isn't a git repository. Races and A/B tests need a worktree per agent, so this agent wasn't started.", pane.cwd);
                        session.write_note(&format!("\x1b[31m{msg}\x1b[0m\r\n"));
                        if let Some(s) = setup.as_mut() {
                            s.fail_step(SetupStepId::FetchBase, msg, now_ms(), None);
                        }
                        emit_setup(&events, &id, &setup);
                        let _ = events.try_send(Event::SpawnFailed(id.clone()));
                        finish_setup_run(&id, token);
                        return;
                    }
                    if let Some(s) = setup.as_mut() {
                        s.skip_step(SetupStepId::FetchBase, "skipped", Some("Not a git repository; using folder directly."));
                        s.skip_step(SetupStepId::CheckoutFiles, "skipped", None);
                        s.skip_step(SetupStepId::InitSubmodules, "none", None);
                        s.skip_step(SetupStepId::RunSetupScript, "skipped", None);
                        s.kind = SetupKind::Direct;
                    }
                    emit_setup(&events, &id, &setup);
                    skip_worktree_steps = true;
                }
                Ok(FetchBaseOutcome::Skipped { start_ref, output, .. }) => {
                    if let Some(s) = setup.as_mut() {
                        s.start_ref = Some(start_ref);
                        s.skip_step(SetupStepId::FetchBase, "skipped", Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(FetchBaseOutcome::Fetched { start_ref, output, .. }) => {
                    if let Some(s) = setup.as_mut() {
                        s.start_ref = Some(start_ref);
                        s.complete_step(SetupStepId::FetchBase, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(FetchBaseOutcome::Failed { error, output, .. }) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::FetchBase, &error, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
                Ok(FetchBaseOutcome::Cancelled) => {
                    if let Some(s) = setup.as_mut() {
                        let note = cleanup_on_abort(&id, s, &events).await;
                        s.mark_cancelled(note, now_ms());
                    }
                    emit_setup(&events, &id, &setup);
                    finish_setup_run(&id, token);
                    return;
                }
                Err(e) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::FetchBase, format!("Fetch task failed: {e}"), now_ms(), None);
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
            }
        }

        // ---- Step 2: Check out files ----
        if !skip_worktree_steps && start_step.order() <= SetupStepId::CheckoutFiles.order() {
            if let Some(s) = setup.as_mut() {
                s.start_step(SetupStepId::CheckoutFiles, now_ms());
            }
            emit_setup(&events, &id, &setup);

            let app = backend::app().clone();
            let dir = winfer_backend::pty::resolve_cwd(Some(&source_cwd));
            let work = pane.task_goal.clone().or_else(|| pane.prompt.clone()).filter(|_| !pane.local_only);
            let title = pane.title.clone();
            let branch = pane.worktree_branch.clone();
            let start_ref = setup.as_ref().and_then(|s| s.start_ref.clone());
            let c = cancel.clone();

            let checked = tauri::async_runtime::spawn_blocking(move || {
                let wt_dir = match winfer_backend::worktree::worktrees_dir_for(&app) {
                    Ok(d) => d,
                    Err(e) => return CheckoutOutcome::Failed { error: e, output: String::new(), partial: None },
                };
                winfer_backend::worktree::checkout_worktree_branch_from(
                    &wt_dir,
                    &dir,
                    work.as_deref(),
                    &title,
                    branch.as_deref(),
                    start_ref.as_deref(),
                    &c,
                )
            })
            .await;

            match checked {
                Ok(CheckoutOutcome::NotAGitRepo) => {
                    let _ = events.try_send(Event::Worktree { pane_id: id.clone(), info: None });
                    if pane.race_id.is_some() {
                        let msg = format!("{} isn't a git repository. Races and A/B tests need a worktree per agent, so this agent wasn't started.", pane.cwd);
                        session.write_note(&format!("\x1b[31m{msg}\x1b[0m\r\n"));
                        if let Some(s) = setup.as_mut() {
                            s.fail_step(SetupStepId::CheckoutFiles, msg, now_ms(), None);
                        }
                        emit_setup(&events, &id, &setup);
                        let _ = events.try_send(Event::SpawnFailed(id.clone()));
                        finish_setup_run(&id, token);
                        return;
                    }
                    if let Some(s) = setup.as_mut() {
                        s.skip_step(SetupStepId::CheckoutFiles, "skipped", Some("Not a git repository; using folder directly."));
                        s.skip_step(SetupStepId::InitSubmodules, "none", None);
                        s.skip_step(SetupStepId::RunSetupScript, "skipped", None);
                        s.kind = SetupKind::Direct;
                    }
                    emit_setup(&events, &id, &setup);
                    skip_worktree_steps = true;
                }
                Ok(CheckoutOutcome::Created { info, initial_head, output }) => {
                    let core_info = crate::model::WorktreeInfo {
                        repo: info.repo.clone(),
                        path: info.path.clone(),
                        branch: info.branch.clone(),
                        base: info.base.clone(),
                    };
                    if let Some(h) = crate::hooks::get() {
                        h.worktree_created(&pane.provider);
                    }
                    session.write_note(&format!("\x1b[2mworktree {} (from {}) at {}\x1b[0m\r\n", core_info.branch, core_info.base, core_info.path));
                    pane.cwd = core_info.path.clone();
                    let _ = events.try_send(Event::Worktree { pane_id: id.clone(), info: Some(core_info) });
                    if let Some(s) = setup.as_mut() {
                        s.created = Some(CreatedWorktree {
                            repo: info.repo,
                            path: info.path,
                            branch: info.branch,
                            base: info.base,
                            initial_head,
                            created_branch: true,
                            created_worktree: true,
                        });
                        s.complete_step(SetupStepId::CheckoutFiles, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(CheckoutOutcome::Failed { error, output, partial }) => {
                    if let Some(s) = setup.as_mut() {
                        if let Some(p) = partial {
                            s.created = Some(CreatedWorktree {
                                repo: p.repo,
                                path: p.path,
                                branch: p.branch,
                                base: p.base,
                                initial_head: None,
                                created_branch: p.created_branch,
                                created_worktree: p.created_worktree,
                            });
                        }
                        s.fail_step(SetupStepId::CheckoutFiles, &error, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
                Ok(CheckoutOutcome::Cancelled { partial }) => {
                    if let Some(s) = setup.as_mut() {
                        if let Some(p) = partial {
                            s.created = Some(CreatedWorktree {
                                repo: p.repo,
                                path: p.path,
                                branch: p.branch,
                                base: p.base,
                                initial_head: None,
                                created_branch: p.created_branch,
                                created_worktree: p.created_worktree,
                            });
                        }
                        let note = cleanup_on_abort(&id, s, &events).await;
                        s.mark_cancelled(note, now_ms());
                    }
                    emit_setup(&events, &id, &setup);
                    finish_setup_run(&id, token);
                    return;
                }
                Err(e) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::CheckoutFiles, format!("Checkout task failed: {e}"), now_ms(), None);
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
            }
        }

        // ---- Step 3: Init submodules ----
        if !skip_worktree_steps && start_step.order() <= SetupStepId::InitSubmodules.order() {
            if let Some(s) = setup.as_mut() {
                s.start_step(SetupStepId::InitSubmodules, now_ms());
            }
            emit_setup(&events, &id, &setup);

            let wt_dir = std::path::PathBuf::from(&pane.cwd);
            let c = cancel.clone();
            let subs = tauri::async_runtime::spawn_blocking(move || {
                winfer_backend::worktree::init_submodules_in(&wt_dir, &c)
            })
            .await;

            match subs {
                Ok(SubmodulesOutcome::None) => {
                    if let Some(s) = setup.as_mut() {
                        s.skip_step(SetupStepId::InitSubmodules, "none", None);
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(SubmodulesOutcome::Done { output }) => {
                    if let Some(s) = setup.as_mut() {
                        s.complete_step(SetupStepId::InitSubmodules, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(SubmodulesOutcome::Failed { error, output }) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::InitSubmodules, &error, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
                Ok(SubmodulesOutcome::Cancelled) => {
                    if let Some(s) = setup.as_mut() {
                        let note = cleanup_on_abort(&id, s, &events).await;
                        s.mark_cancelled(note, now_ms());
                    }
                    emit_setup(&events, &id, &setup);
                    finish_setup_run(&id, token);
                    return;
                }
                Err(e) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::InitSubmodules, format!("Submodules task failed: {e}"), now_ms(), None);
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
            }
        }

        // ---- Step 4: Run setup script ----
        if !skip_worktree_steps && start_step.order() <= SetupStepId::RunSetupScript.order() {
            if let Some(s) = setup.as_mut() {
                s.start_step(SetupStepId::RunSetupScript, now_ms());
            }
            emit_setup(&events, &id, &setup);

            let wt_dir = std::path::PathBuf::from(&pane.cwd);
            let created = setup.as_ref().and_then(|s| s.created.clone());
            let configured = settings.setup_script.clone();
            let c = cancel.clone();
            let script = tauri::async_runtime::spawn_blocking(move || {
                crate::setup::run_setup_script(&wt_dir, created.as_ref(), configured.as_deref(), &c)
            })
            .await;

            match script {
                Ok(ScriptOutcome::Skipped) => {
                    if let Some(s) = setup.as_mut() {
                        s.skip_step(SetupStepId::RunSetupScript, "skipped", None);
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(ScriptOutcome::Done { output }) => {
                    if let Some(s) = setup.as_mut() {
                        s.complete_step(SetupStepId::RunSetupScript, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                }
                Ok(ScriptOutcome::Failed { error, output }) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::RunSetupScript, &error, now_ms(), Some(&output));
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
                Ok(ScriptOutcome::Cancelled) => {
                    if let Some(s) = setup.as_mut() {
                        let note = cleanup_on_abort(&id, s, &events).await;
                        s.mark_cancelled(note, now_ms());
                    }
                    emit_setup(&events, &id, &setup);
                    finish_setup_run(&id, token);
                    return;
                }
                Err(e) => {
                    if let Some(s) = setup.as_mut() {
                        s.fail_step(SetupStepId::RunSetupScript, format!("Setup script task failed: {e}"), now_ms(), None);
                    }
                    emit_setup(&events, &id, &setup);
                    let _ = events.try_send(Event::SpawnFailed(id.clone()));
                    finish_setup_run(&id, token);
                    return;
                }
            }
        }

        // ---- Step 5: Start agent ----
        if cancel.load(Ordering::Acquire) {
            if let Some(s) = setup.as_mut() {
                let note = cleanup_on_abort(&id, s, &events).await;
                s.mark_cancelled(note, now_ms());
            }
            emit_setup(&events, &id, &setup);
            finish_setup_run(&id, token);
            return;
        }
        if let Some(s) = setup.as_mut() {
            s.start_step(SetupStepId::StartAgent, now_ms());
        }
        emit_setup(&events, &id, &setup);

        let _ = events.try_send(Event::StartingProcess(id.clone()));
        let size = *session.size.lock();
        let request = json!({
            "paneId": pane.id, "providerId": pane.provider, "cwd": pane.cwd, "workspaceId": pane.workspace_id,
            "resume": pane.resume, "session": if pane.resume { pane.session_id.clone() } else { None },
            // Pasted images go through the session itself (see CodeModel::new), not the start prompt.
            "prompt": if pane.attachments.is_empty() { pane.prompt.clone() } else { None }, "model": pane.model, "effort": pane.effort, "mode": pane.mode, "autoApprove": settings.auto_approve, "outside": pane.outside, "outsideCommands": pane.outside && crate::teams::commands(),
            "systemPrompt": settings.system_prompt, "plain": pane.plain,
            "hiddenTools": settings.hidden_tools, "account": pane.account_id, "cols": size.cols, "rows": size.rows,
            "serve": session.is_code(),
        });
        let request = match serde_json::from_value(request) {
            Ok(r) => r,
            Err(err) => {
                let msg = format!("Failed to start {}: {err}", pane.provider);
                session.write_note(&format!("\x1b[31m{msg}\x1b[0m\r\n"));
                if let Some(s) = setup.as_mut() {
                    s.fail_step(SetupStepId::StartAgent, msg, now_ms(), None);
                }
                emit_setup(&events, &id, &setup);
                let _ = events.try_send(Event::SpawnFailed(id.clone()));
                finish_setup_run(&id, token);
                return;
            }
        };
        let output = session.clone();
        let channel: Channel = Channel::new(move |body| {
            if let InvokeResponseBody::Raw(bytes) = body {
                output.on_output(&bytes);
            }
            Ok(())
        });
        match pty::pty_spawn(backend::app().clone(), request, channel).await {
            Ok(result) => {
                session.ready.store(true, Ordering::Release);
                let pid = serde_json::to_value(&result).ok().and_then(|v| v["pid"].as_u64()).map(|p| p as u32);
                *session.pid.lock() = Some(pid);
                if let Some(s) = setup.as_mut() {
                    s.complete_step(SetupStepId::StartAgent, now_ms(), None);
                }
                emit_setup(&events, &id, &setup);
                let busy = pane.provider != "shell" && !pane.resume && pane.attachments.is_empty() && pane.prompt.as_ref().is_some_and(|p| !p.trim().is_empty());
                let task = if busy { pane.prompt.clone() } else { None };
                let _ = events.try_send(Event::Spawned { pane_id: id.clone(), busy, task });
                let early: Vec<_> = std::mem::take(&mut *session.early_exits.lock());
                for (code, exit_pid) in early {
                    session.claim_exit(code, exit_pid);
                }
            }
            Err(err) => {
                *session.pid.lock() = Some(None);
                session.exited.store(true, Ordering::Relaxed);
                let msg = format!("Failed to start {}: {err}", pane.provider);
                session.write_note(&format!("\x1b[31m{msg}\x1b[0m\r\n"));
                if let Some(s) = setup.as_mut() {
                    s.fail_step(SetupStepId::StartAgent, msg, now_ms(), None);
                }
                emit_setup(&events, &id, &setup);
                let _ = events.try_send(Event::SpawnFailed(id.clone()));
            }
        }
        finish_setup_run(&id, token);
    });
}

/// Kills the process and forgets the session.
pub fn close(pane_id: &str) {
    cancel_setup(pane_id);
    SESSIONS.remove(pane_id);
    // A remote tile: detach; the pane keeps running on its machine.
    if let Some((peer, pane)) = crate::connect_term::unregister(pane_id) {
        crate::connect::send(&peer, json!({"t": "term.detach", "paneId": pane}));
        return;
    }
    let id = pane_id.to_string();
    backend::background(move || pty::pty_kill(backend::app().state(), id));
}

/// A point on the visible screen, in the terminal's coordinates.
pub fn viewport_point(display_offset: usize, line: usize, col: usize) -> Point {
    Point::new(Line(line as i32 - display_offset as i32), Column(col))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_walks_matches_from_the_latest() {
        let (tx, _rx) = async_channel::unbounded();
        let session = Session::new("search-test", tx);
        session.resize(40, 5);
        session.write_screen(b"alpha one\r\nbeta\r\nalpha two\r\n");
        assert_eq!(session.search("ALPHA", true), Some((1, 2)));
        assert_eq!(session.search("alpha", true), Some((0, 2)));
        assert_eq!(session.search("alpha", false), Some((1, 2)));
        assert_eq!(session.search("zzz", true), Some((0, 0)));
        assert_eq!(session.search("", true), None);
    }

    #[test]
    fn finds_notifications_across_chunks() {
        let mut scanner = OscScanner::default();
        let mut found = Vec::new();
        scanner.feed(b"x\x1b]9;hel", |t| found.push(t.to_string()));
        scanner.feed(b"lo\x07y\x1b]777;notify;Title;Body\x1b\\", |t| found.push(t.to_string()));
        scanner.feed(b"\x1b]0;a title\x07", |t| found.push(t.to_string()));
        assert_eq!(found, ["hello", "Title: Body"]);
    }

    #[test]
    fn finds_dev_urls_in_a_chats_json() {
        let line = r#"{"type":"tool_end","output":"Serving\nLocal: \u001b[36mhttp://localhost:8123/\u001b[39m\n"}"#;
        assert_eq!(detect_dev_url(&unescape_json_text(line)).as_deref(), Some("http://localhost:8123/"));
        assert_eq!(detect_dev_url("It runs on http://localhost:8123/.").as_deref(), Some("http://localhost:8123/"));
    }

    #[test]
    fn detects_colored_dev_urls() {
        let url = detect_dev_url("  Local: \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m\n");
        assert_eq!(url.as_deref(), Some("http://localhost:5173/"));
        assert_eq!(detect_dev_url("http://0.0.0.0:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(detect_dev_url("https://example.com:8080"), None);
    }

    #[test]
    fn links_are_found_under_the_pointer() {
        let line = "Read(src/app.ts:12) see https://example.com/a. done";
        assert_eq!(link_at(line, 7), Some(Link::File { path: "src/app.ts".to_string(), line: Some(12) }));
        assert_eq!(link_at(line, 30), Some(Link::Web("https://example.com/a".to_string())));
        assert_eq!(link_at(line, 48), None);
    }

    #[test]
    fn file_uris_parse() {
        assert_eq!(file_from_uri("file:///a/b.md"), Some(("/a/b.md".to_string(), None)));
        // Windows drive paths, wherever the link is clicked.
        for (uri, want) in [("file:///C:/a/b.png", "C:/a/b.png"), ("file:///c%3A/a", "c:/a"), ("file://localhost/C:/a", "C:/a")] {
            let (path, line) = file_from_uri(uri).unwrap();
            assert_eq!((path.replace('\\', "/"), line), (want.to_string(), None), "{uri}");
        }
        assert_eq!(file_from_uri("vscode://file/a/b.md:7:2"), Some(("/a/b.md".to_string(), Some(7))));
    }

    #[test]
    fn hover_reports_are_recognized() {
        assert!(is_hover_report("\x1b[<35;10;20M"));
        assert!(!is_hover_report("\x1b[<0;10;20M"));
    }

    #[test]
    fn write_process_waits_until_session_is_ready() {
        let (tx, _rx) = async_channel::unbounded();
        let session = Session::new("ready-test", tx);
        session.spawned.store(true, Ordering::Release);
        assert!(!session.write_process("{\"type\":\"set_mode\",\"mode\":\"yolo\"}\n"));
        session.ready.store(true, Ordering::Release);
        assert!(session.write_process("{\"type\":\"set_mode\",\"mode\":\"yolo\"}\n"));
        session.exited.store(true, Ordering::Release);
        assert!(!session.write_process("{\"type\":\"set_mode\",\"mode\":\"ask\"}\n"));
    }

    /// A session whose process `pid` is up, with what it was told and what it reports.
    fn running_session(id: &str, pid: u32) -> (Arc<Session>, async_channel::Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let session = SESSIONS.get_or_create(id, &tx);
        session.spawned.store(true, Ordering::Release);
        session.ready.store(true, Ordering::Release);
        *session.pid.lock() = Some(Some(pid));
        (session, rx)
    }

    fn wakes(rx: &async_channel::Receiver<Event>) -> usize {
        std::iter::from_fn(|| rx.try_recv().ok()).filter(|e| matches!(e, Event::Wake(_))).count()
    }

    #[test]
    fn standing_by_keeps_the_screen_and_its_end_is_no_exit() {
        let (session, rx) = running_session("standby-exit", 41);
        session.resize(140, 10);
        session.on_output(b"all done here\r\n");
        assert!(session.fall_asleep());
        assert!(!session.fall_asleep(), "only once");
        assert!(!session.running() && is_standby("standby-exit"));
        session.on_output(b"\x1b[2J\x1b[Hbye");
        let shown = session.read_text(20);
        assert!(shown.contains("all done here") && shown.contains(standby::NOTE) && !shown.contains("bye"), "{shown}");
        assert!(!stood_down("standby-exit", Some(7)), "another process' exit");
        assert!(stood_down("standby-exit", Some(41)));
        assert!(!session.exited.load(Ordering::Relaxed) && !session.read_text(20).contains("exited"));
        assert_eq!(wakes(&rx), 0);
    }

    #[test]
    fn writing_to_a_pane_that_stands_by_wakes_it_and_is_kept() {
        let (session, rx) = running_session("standby-keys", 42);
        assert!(session.fall_asleep());
        session.send("\x1b[<35;1;1M");
        session.send("\r");
        assert_eq!((wakes(&rx), session.held.lock().len()), (0, 0));
        session.send("go on");
        session.send("\r");
        assert_eq!(wakes(&rx), 1);
        // Up again: an exit of the old process that comes late still isn't the new one's.
        assert!(session.wake_up());
        assert!(!session.wake_up());
        *session.pid.lock() = Some(Some(43));
        assert!(stood_down("standby-keys", Some(42)));
        assert!(on_exit("standby-keys", 0, Some(43)), "the new one's counts");
        assert_eq!(*session.held.lock(), ["go on", "\r"]);
    }

    #[test]
    fn a_chat_that_stands_by_takes_messages_and_shows_its_history_once() {
        let (session, rx) = running_session("standby-chat", 44);
        let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
        let sink = seen.clone();
        session.attach_code(CodeHooks { tap: Box::new(move |b| sink.lock().extend_from_slice(b)), input: Box::new(|_| {}) });
        let shown = || String::from_utf8(seen.lock().clone()).unwrap();
        session.on_output(b"{\"type\":\"text\",\"id\":\"a\",\"text\":\"hi\"}\n");
        assert!(session.fall_asleep());
        assert!(shown().contains(standby::NOTE));
        assert!(session.write_process("{\"type\":\"set_mode\",\"mode\":\"plan\"}\n"));
        assert_eq!(wakes(&rx), 0, "changing a setting doesn't start it");
        session.write_remote("{\"type\":\"send\",\"text\":\"more\"}\n", "peer-a");
        assert_eq!(wakes(&rx), 1);
        assert!(shown().contains("more"), "another machine's message shows here");
        assert!(session.wake_up());
        // Still on its way up: later messages wait their turn.
        assert!(session.write_process("{\"type\":\"send\",\"text\":\"last\"}\n"));
        session.on_output(b"{\"type\":\"restore\",\"transcript\":[]}\n{\"type\":\"turn_start\"}\n");
        assert!(!shown().contains("restore") && shown().contains("turn_start"));
        session.ready.store(true, Ordering::Release);
        session.release_held();
        assert!(!session.is_waking() && session.held.lock().is_empty() && session.running());
    }

    #[test]
    fn a_settled_thread_opened_after_a_restart_shows_its_past_without_a_process() {
        let (tx, _rx) = async_channel::unbounded();
        let session = Session::new("standby-cold", tx);
        session.keep_down();
        assert!(session.is_standby() && !session.running());
        session.show_history(b"what was said\r\n");
        session.show_history(b"twice\r\n");
        let shown = session.read_text(10);
        assert!(shown.contains("what was said") && !shown.contains("twice"), "{shown}");
        assert!(session.wake_up());
        assert_eq!(session.read_text(10).trim(), "", "the resumed agent draws it itself");
        // One that runs isn't taken down this way.
        session.spawned.store(true, Ordering::Release);
        session.keep_down();
        assert!(!session.is_standby());
    }

    #[test]
    fn write_remote_echoes_answered_to_host_code_tap() {
        let (tx, _rx) = async_channel::unbounded();
        let session = Session::new("remote-answer-test", tx);
        let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
        let sink = seen.clone();
        session.attach_code(CodeHooks {
            tap: Box::new(move |bytes| sink.lock().extend_from_slice(bytes)),
            input: Box::new(|_| {}),
        });
        session.write_remote("{\"type\":\"answer\",\"id\":\"q1\",\"answers\":[\"Yes\"]}\n", "peer-a");
        let text = String::from_utf8(seen.lock().clone()).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(text.trim()).unwrap(), json!({"type": "answered", "id": "q1"}));
    }

    #[test]
    fn no_project_panes_never_inherit_global_auto_approve() {
        let mut s = crate::model::AppState::new();
        s.seed_home_workspace();
        s.auto_approve = vec!["claude".into(), "winfer".into(), "codex".into()];
        let ws_id = s.workspaces[0].id.clone();
        let np_id = s.ensure_no_project_workspace();

        let proj_pane = s.add_pane("claude", crate::model::AddPane { workspace_id: Some(ws_id), ..Default::default() });
        let chore_pane = s.add_pane("claude", crate::model::AddPane { workspace_id: Some(np_id.clone()), headless: true, worktree: Some(false), ..Default::default() });
        let winfer_chore = s.add_pane("winfer", crate::model::AddPane { workspace_id: Some(np_id), headless: true, worktree: Some(false), ..Default::default() });

        assert!(SpawnSettings::of(&s, s.pane(&proj_pane).unwrap()).auto_approve);
        assert!(!SpawnSettings::of(&s, s.pane(&chore_pane).unwrap()).auto_approve);
        assert!(!SpawnSettings::of(&s, s.pane(&winfer_chore).unwrap()).auto_approve);
        // Same project and agent, but started by someone else's message.
        s.pane_mut(&proj_pane).unwrap().outside = true;
        assert!(!SpawnSettings::of(&s, s.pane(&proj_pane).unwrap()).auto_approve);
    }
}
