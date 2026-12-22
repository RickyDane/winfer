//! winfer's own tools, for the ChatGPT backend (the bridges use their CLI's tools).

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::diff;
use super::event::Todo;

/// How much a tool may do without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Read,
    Edit,
    Exec,
}

/// `bg` only runs something new on `start`.
pub fn risk(name: &str, args: &Value) -> Risk {
    match canonical(name) {
        "bg" if args["action"].as_str().map_or(!args["cmd"].is_string(), |a| a != "start") => Risk::Read,
        "read" | "grep" | "glob" | "todo" => Risk::Read,
        "write" | "edit" => Risk::Edit,
        _ => Risk::Exec,
    }
}

/// Current tool names for older ones (saved sessions replay with them).
fn canonical(name: &str) -> &str {
    match name {
        "ls" => "read",
        "web_fetch" => "fetch",
        "todo_write" => "todo",
        other => other,
    }
}

/// Arguments with older parameter names renamed to the current ones.
fn normalize(args: &Value) -> Value {
    let mut args = args.clone();
    if let Some(o) = args.as_object_mut() {
        for (old, new) in [("file_path", "path"), ("old_string", "old"), ("new_string", "new"), ("replace_all", "all"), ("command", "cmd"), ("timeout_ms", "timeout"), ("ignore_case", "i"), ("todos", "items")] {
            if let Some(v) = o.remove(old) {
                o.entry(new).or_insert(v);
            }
        }
    }
    args
}

/// What Home's local conductor ("Alles lokal") gets of winfer's own tools: reading and asking.
/// No shell, no writing, no web, no subagents.
const LOCAL_CONDUCTOR_TOOLS: &[&str] = &["read", "grep", "glob", "todo", ASK_USER];

/// Whether this process offers (and runs) the built-in tool `name`. "mcp" is the MCP servers'.
pub fn offered(name: &str) -> bool {
    offered_in(name, crate::net_lock::locked(), crate::net_lock::conductor())
}

fn offered_in(name: &str, locked: bool, conductor: bool) -> bool {
    let name = canonical(name);
    if conductor {
        return name == "mcp" || LOCAL_CONDUCTOR_TOOLS.contains(&name);
    }
    !(locked && matches!(name, "fetch" | "web_search"))
}

/// `edit`'s description (winfer code's tool and winfer's MCP server share it).
pub const EDIT_DESCRIPTION: &str = "Replace exact text in files. Put all changes in one call: applied in order, all or none. old must be unique (all: every match).";

/// `edit`'s parameters: any number of replacements, in `path` or in a file of their own.
pub fn edit_properties() -> Value {
    let s = json!({ "type": "string" });
    json!({
        "path": s,
        "edits": { "type": "array", "items": {
            "type": "object",
            "properties": { "old": s, "new": s, "all": { "type": "boolean" }, "path": { "type": "string", "description": "if another file" } },
            "required": ["old", "new"],
        } },
    })
}

/// Function tool definitions for the Responses API: deliberately terse (they're sent with
/// every request).
pub fn definitions() -> Vec<Value> {
    let f = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "type": "function",
            "name": name,
            "description": description,
            "parameters": { "type": "object", "properties": properties, "required": required },
        })
    };
    let s = json!({ "type": "string" });
    let n = json!({ "type": "integer" });
    let b = json!({ "type": "boolean" });
    let mut tools = vec![
        f("read", "Read file (numbered lines) or list dir.", json!({ "path": s, "offset": n, "limit": n }), &["path"]),
        f("write", "Create/overwrite file.", json!({ "path": s, "content": s }), &["path", "content"]),
        f("edit", EDIT_DESCRIPTION, edit_properties(), &["path", "edits"]),
        f("bash", shell_description(), json!({ "cmd": s, "timeout": n }), &["cmd"]),
        f(
            "bg",
            super::bg::DESCRIPTION,
            json!({ "action": { "enum": ["start", "read", "stop", "list"] }, "cmd": s, "name": s, "description": s, "id": s, "until": s, "wait": n }),
            &["action"],
        ),
        f("grep", "Regex search file contents (i: ignore case).", json!({ "pattern": s, "path": s, "glob": s, "i": b }), &["pattern"]),
        f("glob", "Find files by glob, newest first.", json!({ "pattern": s, "path": s }), &["pattern"]),
        f("fetch", "Fetch URL as text.", json!({ "url": s }), &["url"]),
        f(
            "todo",
            "Set task list for multi-step work.",
            json!({ "items": { "type": "array", "items": { "type": "object", "properties": { "content": s, "status": { "enum": ["pending", "in_progress", "completed"] } } } } }),
            &["items"],
        ),
    ];
    if !bg_enabled() {
        tools.retain(|t| t["name"] != "bg");
    }
    tools.retain(|t| t["name"].as_str().is_some_and(offered));
    tools
}

/// winfer code's question tool, for backends without one the TUI can show (Codex, the ChatGPT
/// API; Claude Code has AskUserQuestion). The questions show as the TUI's picker, which the
/// phone answers too.
pub const ASK_USER: &str = "ask_user";

pub const ASK_USER_DESCRIPTION: &str = "Ask the user 1-4 questions whenever progress needs their input, a decision, or a manual action (for example reconnecting a device, signing in, or granting access). Use this tool instead of asking in chat or ending with a blocker. The call waits for their answers; they can pick an option or type their own. For a manual action, explain what to do in the question and offer completion/defer options; wait for the answer before continuing. Don't use background-task polling to wait for a human response. Don't ask what you can find out or sensibly decide yourself; put a recommended option first, marked \"(Recommended)\", when there is one.";

/// JSON schema of `ask_user`'s arguments (the same shape as Claude Code's AskUserQuestion).
pub fn ask_user_schema() -> Value {
    let s = json!({ "type": "string" });
    json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "minItems": 1,
                "maxItems": 4,
                "items": {
                    "type": "object",
                    "properties": {
                        "header": { "type": "string", "description": "Short label, max 12 chars" },
                        "question": s,
                        "options": {
                            "type": "array",
                            "description": "2-4 choices",
                            "items": { "type": "object", "properties": { "label": s, "description": s }, "required": ["label"] },
                        },
                        "multiSelect": { "type": "boolean" },
                    },
                    "required": ["question", "options"],
                },
            },
        },
        "required": ["questions"],
    })
}

/// `ask_user` as a Responses API function tool.
pub fn ask_user_definition() -> Value {
    json!({ "type": "function", "name": ASK_USER, "description": ASK_USER_DESCRIPTION, "parameters": ask_user_schema() })
}

/// The tool result for the user's `answers` (one per question, in order).
pub fn ask_user_result(questions: &[super::event::Question], answers: &[String]) -> String {
    let lines: Vec<String> = questions.iter().zip(answers).map(|(q, a)| format!("\"{}\" → \"{}\"", q.question, a)).collect();
    format!("The user answered:\n{}", lines.join("\n"))
}

/// What `ask_user` returns when the user dismissed the questions.
pub const ASK_USER_DECLINED: &str = "The user dismissed the questions without answering. Don't ask again; go on with your best judgement or ask in plain text.";

/// Whether agents get the `bg` tool (`WINFER_CODE_NO_BG=1` turns it off, e.g. to compare).
pub fn bg_enabled() -> bool {
    std::env::var_os("WINFER_CODE_NO_BG").is_none_or(|v| v.is_empty() || v == "0")
}

pub struct Ctx<'a> {
    pub cwd: &'a Path,
    pub stop: Arc<AtomicBool>,
    /// Live output (bash).
    pub output: &'a dyn Fn(&str),
    /// The tool call's id (links a `bg` task to its card).
    pub call_id: &'a str,
    /// Whose `bg` tasks these are (one backend's).
    pub bg_owner: &'a str,
    /// Original contents of files this turn changed (None: didn't exist), for /undo.
    pub snapshots: &'a mut HashMap<PathBuf, Option<String>>,
    /// What this session has read, so an unchanged re-read costs a line instead of the file.
    pub reads: &'a ReadCache,
}

/// (path, offset, limit) → (modified, size) at the last read.
pub type ReadCache = std::sync::Mutex<HashMap<(PathBuf, usize, usize), (std::time::SystemTime, u64)>>;

pub struct Outcome {
    pub ok: bool,
    pub output: String,
    pub diff: Option<String>,
    pub todos: Option<Vec<Todo>>,
}

impl Outcome {
    pub(super) fn ok(output: impl Into<String>) -> Self {
        Outcome { ok: true, output: output.into(), diff: None, todos: None }
    }
    pub(super) fn err(output: impl Into<String>) -> Self {
        Outcome { ok: false, output: output.into(), diff: None, todos: None }
    }
}

pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = shellexpand_home(path);
    if path.is_absolute() { path } else { cwd.join(path) }
}

fn shellexpand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// `path` relative to the working directory (or with `~`), for display.
pub fn short_path(path: &str) -> String {
    let p = Path::new(path);
    if let Ok(cwd) = std::env::current_dir() {
        if let Some(rel) = p.strip_prefix(&cwd).ok().filter(|r| !r.as_os_str().is_empty()) {
            return rel.to_string_lossy().into_owned();
        }
    }
    if let Some(home) = dirs::home_dir() {
        if let Ok(rel) = p.strip_prefix(&home) {
            return format!("~/{}", rel.to_string_lossy());
        }
    }
    path.to_string()
}

/// The card title for a call.
pub fn title(name: &str, args: &Value) -> String {
    let args = &normalize(args);
    let s = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let t = match canonical(name) {
        "read" | "write" => short_path(&s("path")),
        "edit" => {
            let mut paths: Vec<String> = Vec::new();
            for p in edit_items(args).iter().filter_map(|e| e["path"].as_str()).map(short_path) {
                if !paths.contains(&p) {
                    paths.push(p);
                }
            }
            paths.join(", ")
        }
        "bash" => s("cmd"),
        "bg" => match args["cmd"].as_str() {
            // A start shows the task's name when the agent gave one.
            Some(cmd) => format!("{} {}", s("action"), super::bg::label(&s("name"), cmd)),
            None => format!("{} {}", s("action"), s("id")),
        }
        .trim()
        .to_string(),
        "grep" => format!("{}{}", s("pattern"), args["path"].as_str().map(|p| format!(" in {p}")).unwrap_or_default()),
        "glob" => s("pattern"),
        "fetch" => s("url"),
        "todo" => "update todos".into(),
        ASK_USER => args["questions"][0]["question"].as_str().unwrap_or("").to_string(),
        _ => args.as_object().and_then(|o| o.values().find_map(|v| v.as_str().map(str::to_string))).unwrap_or_default(),
    };
    t.lines().next().unwrap_or("").to_string()
}

/// The diff an edit would make, for its approval prompt.
pub fn preview(cwd: &Path, name: &str, args: &Value) -> Option<String> {
    let args = &normalize(args);
    match canonical(name) {
        "write" => {
            let path = resolve(cwd, args["path"].as_str()?);
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            Some(diff::unified(&short_path(&path.to_string_lossy()), &old, args["content"].as_str()?))
        }
        "edit" => Some(plan_edits(cwd, args).ok()?.iter().map(FileEdit::diff).collect()),
        _ => None,
    }
}

/// The replacements of an `edit` call (normalized `args`), each with its `path`: those in
/// `edits`, and one given at the top level (the tool's older form).
pub(super) fn edit_items(args: &Value) -> Vec<Value> {
    // Some models send the list as a JSON string.
    let parsed = args["edits"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok());
    let list = parsed.as_ref().unwrap_or(&args["edits"]).as_array().cloned().unwrap_or_default();
    let mut items: Vec<Value> = Vec::new();
    if list.is_empty() || args["old"].is_string() {
        items.push(json!({ "path": args["path"], "old": args["old"], "new": args["new"], "all": args["all"] }));
    }
    for e in list {
        let mut e = normalize(&e);
        if e["path"].as_str().is_none_or(str::is_empty) && e.is_object() {
            e["path"] = args["path"].clone();
        }
        items.push(e);
    }
    items
}

/// The files an `edit` call names; none when it's malformed.
pub(super) fn edit_paths(cwd: &Path, args: &Value) -> Vec<PathBuf> {
    edit_items(&normalize(args)).iter().map(|e| e["path"].as_str().map(|p| resolve(cwd, p))).collect::<Option<_>>().unwrap_or_default()
}

/// The replacements of an `edit` call as a diff, without its files (they may have changed since).
pub(super) fn edit_snippets(args: &Value) -> Option<String> {
    let mut out = String::new();
    // Snippets rarely end in a newline; the diff would remark on each.
    let whole = |s: &str| if s.is_empty() || s.ends_with('\n') { s.to_string() } else { format!("{s}\n") };
    for e in edit_items(&normalize(args)) {
        out.push_str(&diff::unified(&short_path(e["path"].as_str()?), &whole(e["old"].as_str()?), &whole(e["new"].as_str()?)));
    }
    Some(out)
}

/// A file as an `edit` call changes it.
pub(super) struct FileEdit {
    pub path: PathBuf,
    pub old: String,
    pub new: String,
}

impl FileEdit {
    pub fn diff(&self) -> String {
        diff::unified(&short_path(&self.path.to_string_lossy()), &self.old, &self.new)
    }
}

/// What an `edit` call makes of its files, nothing written yet. Each replacement sees the ones
/// before it. When any fails, the error names every one that does, so one retry can fix them all.
fn plan_edits(cwd: &Path, args: &Value) -> Result<Vec<FileEdit>, String> {
    let items = edit_items(args);
    let mut files: Vec<(PathBuf, FileEdit)> = Vec::new();
    let mut errors = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let mut apply = || -> Result<(), String> {
            let path = resolve(cwd, item["path"].as_str().filter(|p| !p.is_empty()).ok_or("path is required")?);
            // One file may be spelled in several ways; its edits must build on each other.
            let key = path.canonicalize().unwrap_or_else(|_| path.clone());
            let at = match files.iter().position(|(k, _)| *k == key) {
                Some(at) => at,
                None => {
                    let old = std::fs::read_to_string(&path).map_err(|e| match e.kind() {
                        std::io::ErrorKind::NotFound => format!("{} doesn't exist", path.display()),
                        _ => format!("couldn't read {}: {e}", path.display()),
                    })?;
                    files.push((key, FileEdit { path, new: old.clone(), old }));
                    files.len() - 1
                }
            };
            let file = &mut files[at].1;
            file.new = apply_edit(&file.new, item)?;
            Ok(())
        };
        if let Err(e) = apply() {
            errors.push(if items.len() == 1 { e } else { format!("edit {} ({}): {e}", i + 1, short_path(item["path"].as_str().unwrap_or("no path"))) });
        }
    }
    match errors.len() {
        0 => Ok(files.into_iter().map(|(_, f)| f).collect()),
        _ if items.len() == 1 => Err(errors.remove(0)),
        n => Err(format!("Nothing was changed: {n} of {} edits failed. Fix them and send all edits again.\n{}", items.len(), errors.join("\n"))),
    }
}

/// Runs an `edit` call: every file it names is changed, or none. Returns the changed files and
/// the reply.
pub(super) fn edit_files(cwd: &Path, args: &Value) -> Result<(Vec<FileEdit>, Outcome), String> {
    let files = plan_edits(cwd, &normalize(args))?;
    for (i, f) in files.iter().enumerate() {
        if let Err(e) = std::fs::write(&f.path, &f.new) {
            for done in &files[..=i] {
                let _ = std::fs::write(&done.path, &done.old);
            }
            return Err(format!("Nothing was changed: couldn't write {}: {e}", f.path.display()));
        }
    }
    let diffs: Vec<String> = files.iter().map(FileEdit::diff).collect();
    let said: Vec<String> = files
        .iter()
        .zip(&diffs)
        .map(|(f, d)| {
            let (add, del) = diff::stat(d);
            format!("{} (+{add} -{del})", short_path(&f.path.to_string_lossy()))
        })
        .collect();
    let out = Outcome { ok: true, output: format!("Updated {}", said.join(", ")), diff: Some(diffs.concat()), todos: None };
    Ok((files, out))
}

fn apply_edit(old: &str, args: &Value) -> Result<String, String> {
    let from = args["old"].as_str().ok_or("old is required")?;
    let to = args["new"].as_str().ok_or("new is required")?;
    if from.is_empty() {
        return Err("old is empty; use write to create files".into());
    }
    let count = old.matches(from).count();
    // Text copied from `read` has plain newlines, whatever the file uses.
    if count == 0 && from.contains('\n') && !from.contains('\r') && old.contains("\r\n") {
        let crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
        return apply_edit(old, &json!({ "old": crlf(from), "new": crlf(to), "all": args["all"] }));
    }
    match (count,args["all"].as_bool().unwrap_or(false)) {
        (0, _) => Err("old not found; copy the text exactly from read.".into()),
        (1, _) | (_, true) => Ok(old.replace(from, to)),
        (n, false) => Err(format!("old matches {n} times; add context or set all")),
    }
}

pub fn run(name: &str, args: &Value, ctx: &mut Ctx) -> Outcome {
    let args = &normalize(args);
    match canonical(name) {
        "read" => read(ctx, args),
        "write" => write(args, ctx),
        "edit" => match edit_files(ctx.cwd, args) {
            Ok((files, out)) => {
                for f in files {
                    ctx.reads.lock().unwrap().retain(|(p, _, _), _| *p != f.path);
                    ctx.snapshots.entry(f.path).or_insert(Some(f.old));
                }
                out
            }
            Err(e) => Outcome::err(e),
        },
        "bash" => bash(args, ctx),
        "bg" => super::bg::run(args, ctx.cwd, &ctx.stop, ctx.call_id, ctx.bg_owner),
        "grep" => grep(ctx.cwd, args),
        "glob" => glob(ctx.cwd, args),
        "fetch" => web_fetch(args),
        "todo" => match serde_json::from_value::<Vec<Todo>>(args["items"].clone()) {
            Ok(todos) => Outcome { ok: true, output: "ok".into(), diff: None, todos: Some(todos) },
            Err(e) => Outcome::err(format!("invalid todos: {e}")),
        },
        _ => Outcome::err(format!("unknown tool {name}")),
    }
}

const READ_LINES: usize = 500;
const LINE_CHARS: usize = 500;

fn read(ctx: &Ctx, args: &Value) -> Outcome {
    let path = args["path"].as_str().unwrap_or(".");
    let path = resolve(ctx.cwd, path);
    if path.is_dir() {
        return ls(&path);
    }
    let offset = args["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let limit = args["limit"].as_u64().unwrap_or(READ_LINES as u64) as usize;
    let stamp = std::fs::metadata(&path).ok().map(|m| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len()));
    let key = (path.clone(), offset, limit);
    if let Some(stamp) = stamp {
        let mut reads = ctx.reads.lock().unwrap();
        if reads.get(&key) == Some(&stamp) {
            return Outcome::ok("(unchanged since your last read)");
        }
        reads.insert(key, stamp);
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => return Outcome::err(format!("couldn't read {}: {e}", path.display())),
    };
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Outcome::err(format!("{} is a binary file ({} bytes)", path.display(), bytes.len()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    let mut out = String::new();
    for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let line = if line.len() > LINE_CHARS { &line[..line.floor_char_boundary(LINE_CHARS)] } else { line };
        out.push_str(&format!("{}\t{line}\n", i + 1));
    }
    if offset - 1 + limit < total {
        out.push_str(&format!("… {} more lines (offset={})\n", total - (offset - 1 + limit), offset + limit));
    }
    if out.is_empty() {
        out = "(empty file)".into();
    }
    Outcome::ok(out)
}

fn write(args: &Value, ctx: &mut Ctx) -> Outcome {
    let Some(p) = args["path"].as_str() else { return Outcome::err("path is required") };
    let Some(new) = args["content"].as_str() else { return Outcome::err("content is required") };
    let path = resolve(ctx.cwd, p);
    let old = std::fs::read_to_string(&path).ok();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    ctx.snapshots.entry(path.clone()).or_insert_with(|| old.clone());
    ctx.reads.lock().unwrap().retain(|(p, _, _), _| *p != path);
    if let Err(e) = std::fs::write(&path, new) {
        return Outcome::err(format!("couldn't write {}: {e}", path.display()));
    }
    let short = short_path(&path.to_string_lossy());
    let d = diff::unified(&short, old.as_deref().unwrap_or(""), new);
    let (add, del) = diff::stat(&d);
    let verb = if old.is_none() { "Created" } else { "Updated" };
    Outcome { ok: true, output: format!("{verb} {short} (+{add} -{del})"), diff: Some(d), todos: None }
}

const MAX_OUTPUT: usize = 10_000;

/// Keeps the start and end of long output.
pub fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let head = text.floor_char_boundary(max / 2);
    let tail = text.ceil_char_boundary(text.len() - max / 2);
    format!("{}\n… [{} bytes omitted] …\n{}", &text[..head], tail - head, &text[tail..])
}

/// The program and arguments that run a command line: PowerShell on Windows (pwsh when
/// installed), else the user's bash/zsh, else /bin/sh.
fn shell() -> (String, Vec<&'static str>) {
    let sh = crate::env::user_shell();
    let name = crate::env::shell_name(&sh);
    if cfg!(windows) {
        // RemoteSigned, not Bypass: local scripts (npm.ps1 shims) still run, and endpoint
        // protection (Sophos "Lockdown") flags hidden PowerShell started with Bypass.
        return (sh, vec!["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned"]);
    }
    if matches!(name.as_str(), "bash" | "zsh") { (sh, vec!["-c"]) } else { ("/bin/sh".into(), vec!["-c"]) }
}

/// The shell the `bash` tool and `!` commands run, as a tool card name: `PowerShell` on
/// Windows, else `Bash`/`Zsh`/`Sh` (what `shell()` picks).
pub fn shell_display() -> &'static str {
    if cfg!(windows) {
        return "PowerShell";
    }
    match crate::env::shell_name(&shell().0).as_str() {
        "bash" => "Bash",
        "zsh" => "Zsh",
        _ => "Sh",
    }
}

/// The `bash` tool's description, naming the shell commands run in.
fn shell_description() -> &'static str {
    if cfg!(windows) {
        "Run PowerShell (not bash, not for reading files; timeout ms, default 120000)."
    } else {
        "Run shell command (timeout ms, default 120000)."
    }
}

/// PowerShell: UTF-8 output, no progress bars, and the exit code of the last native command
/// (or 1 when a cmdlet failed) instead of always 0/1. `Get-Content` reads UTF-8 (Windows
/// PowerShell 5.1 reads BOM-less files as ANSI), and `head`/`tail` work when no such program is
/// installed, since agents pipe into them out of bash habit.
fn powershell_script(command: &str) -> String {
    format!(
        "$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; $OutputEncoding=[System.Text.Encoding]::UTF8; $PSDefaultParameterValues['Get-Content:Encoding']='UTF8'\n\
         if (-not (Get-Command head -ErrorAction SilentlyContinue)) {{ function head {{ param([int]$n = 10, [string]$Path) $c = [Math]::Abs($n); if ($Path) {{ Get-Content -LiteralPath $Path -TotalCount $c }} else {{ $input | Select-Object -First $c }} }} }}\n\
         if (-not (Get-Command tail -ErrorAction SilentlyContinue)) {{ function tail {{ param([int]$n = 10, [string]$Path) $c = [Math]::Abs($n); if ($Path) {{ Get-Content -LiteralPath $Path -Tail $c }} else {{ $input | Select-Object -Last $c }} }} }}\n\
         $global:LASTEXITCODE=0\n{command}\nif (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }} else {{ exit $LASTEXITCODE }}"
    )
}

/// The environment variable that carries the script to PowerShell.
const POWERSHELL_SCRIPT_VAR: &str = "WINFER_PS_SCRIPT";

/// How PowerShell gets `script`: in [`POWERSHELL_SCRIPT_VAR`], run by a short `-Command`. The
/// variable reaches it intact, where `-Command` loses embedded quotes on Windows PowerShell 5.1.
/// Not `-EncodedCommand`: endpoint protection (Sophos "Lockdown") blocks hidden PowerShell
/// started with base64 commands. Scripts too long for a variable (32767 chars) fall back to
/// `-Command`. Returns the arguments and the variable to set, if any.
fn powershell_args(script: &str) -> ([String; 2], Option<(&'static str, String)>) {
    if script.encode_utf16().count() < 30_000 {
        let run = format!("& ([scriptblock]::Create($env:{POWERSHELL_SCRIPT_VAR}))");
        (["-Command".into(), run], Some((POWERSHELL_SCRIPT_VAR, script.into())))
    } else {
        (["-Command".into(), script.into()], None)
    }
}

fn bash(args: &Value, ctx: &mut Ctx) -> Outcome {
    let Some(command) = args["cmd"].as_str() else { return Outcome::err("cmd is required") };
    let timeout = Duration::from_millis(args["timeout"].as_u64().unwrap_or(120_000).min(600_000));
    run_shell(command, ctx.cwd, timeout, &ctx.stop, ctx.output)
}

/// Runs `command` through the user's shell, streaming output; stops on timeout or `stop`.
pub fn run_shell(command: &str, cwd: &Path, timeout: Duration, stop: &AtomicBool, output: &dyn Fn(&str)) -> Outcome {
    let mut cmd = shell_command(command, cwd);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::err(format!("couldn't run the command: {e}")),
    };
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 || tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let started = Instant::now();
    let mut text = String::new();
    let mut ended = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                output(&chunk);
                if text.len() < MAX_OUTPUT * 4 {
                    text.push_str(&chunk);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => {}
        }
        if stop.load(Ordering::Relaxed) {
            ended = Some("interrupted by the user");
            break;
        }
        if started.elapsed() > timeout {
            ended = Some("timed out");
            break;
        }
    }
    if ended.is_some() {
        kill_tree(&mut child);
    }
    let status = child.wait().ok();
    let mut out = clip(&strip_ansi(&text), MAX_OUTPUT);
    if let Some(why) = ended {
        out.push_str(&format!("\n[command {why} after {:.0}s]", started.elapsed().as_secs_f32()));
        return Outcome::err(out);
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    if out.trim().is_empty() {
        out = "(no output)".into();
    }
    if code != 0 {
        out.push_str(&format!("\n[exit code {code}]"));
    }
    Outcome { ok: code == 0, output: out, diff: None, todos: None }
}

/// `command` for the user's shell in its own process group, so `kill_tree` gets all of it.
pub fn shell_command(command: &str, cwd: &Path) -> Command {
    let (sh, flags) = shell();
    let mut cmd = Command::new(sh);
    cmd.args(flags).current_dir(cwd);
    if cfg!(windows) {
        let (args, var) = powershell_args(&powershell_script(command));
        cmd.args(args);
        if let Some((name, script)) = var {
            cmd.env(name, script);
        }
    } else {
        cmd.arg(command);
    }
    cmd.env("PATH", crate::env::path_var()).env("TERM", "dumb").env("NO_COLOR", "1").env("GIT_PAGER", "cat").env("PAGER", "cat");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    crate::env::no_window(&mut cmd);
    cmd
}

pub fn kill_tree(child: &mut std::process::Child) {
    kill_group(child.id());
    let _ = child.kill();
}

/// Kills the process group (Windows: tree) of a `shell_command` process by its pid.
pub fn kill_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    // PowerShell's children (node, cargo…) outlive it otherwise.
    #[cfg(windows)]
    {
        let mut kill = Command::new("taskkill");
        kill.args(["/T", "/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null());
        let _ = crate::env::no_window(&mut kill).status();
    }
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                for c in chars.by_ref() {
                    if c == '\x07' {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if c == '\r' {
            continue;
        } else {
            out.push(c);
        }
    }
    out
}

fn grep(cwd: &Path, args: &Value) -> Outcome {
    let Some(pattern) = args["pattern"].as_str() else { return Outcome::err("pattern is required") };
    let path = args["path"].as_str().map(|p| resolve(cwd, p)).unwrap_or_else(|| cwd.to_path_buf());
    let mut cmd;
    if crate::env::find_command("rg").is_some() {
        cmd = Command::new(crate::env::program("rg"));
        cmd.args(["-n", "--no-heading", "--color", "never", "-M", "200", "--max-count", "30"]);
        if args["i"].as_bool() == Some(true) {
            cmd.arg("-i");
        }
        if let Some(g) = args["glob"].as_str() {
            cmd.args(["-g", g]);
        }
        cmd.arg("-e").arg(pattern).arg(&path);
    } else {
        cmd = Command::new(crate::env::program("grep"));
        cmd.args(["-rnEI", "--exclude-dir=.git", "--exclude-dir=node_modules", "--exclude-dir=target"]);
        if args["i"].as_bool() == Some(true) {
            cmd.arg("-i");
        }
        if let Some(g) = args["glob"].as_str() {
            cmd.arg(format!("--include={g}"));
        }
        cmd.arg("-e").arg(pattern).arg(&path);
    }
    cmd.current_dir(cwd).env("PATH", crate::env::path_var());
    crate::env::no_window(&mut cmd);
    match cmd.output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            let base = format!("{}/", cwd.display());
            let lines: Vec<String> = text.lines().take(GREP_MAX).map(|l| grep_line(l.strip_prefix(&base).or_else(|| l.strip_prefix("./")).unwrap_or(l))).collect();
            if lines.is_empty() {
                let err = String::from_utf8_lossy(&out.stderr);
                if !err.trim().is_empty() && !out.status.success() && out.status.code() != Some(1) {
                    return Outcome::err(err.trim().to_string());
                }
                return Outcome::ok("No matches.");
            }
            let more = text.lines().count().saturating_sub(GREP_MAX);
            let mut s = lines.join("\n");
            if more > 0 {
                s.push_str(&format!("\n… {more} more matches"));
            }
            Outcome::ok(clip(&s, GREP_CHARS))
        }
        Err(e) => Outcome::err(format!("search failed: {e}")),
    }
}

/// Files under `root` (respecting .gitignore), as paths relative to it.
pub fn walk(root: &Path, limit: usize) -> Vec<(PathBuf, std::time::SystemTime)> {
    let mut out = Vec::new();
    for entry in ignore::WalkBuilder::new(root).hidden(true).build().flatten() {
        if entry.file_type().is_some_and(|t| t.is_file()) {
            let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
            out.push((entry.path().strip_prefix(root).unwrap_or(entry.path()).to_path_buf(), modified));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

fn glob(cwd: &Path, args: &Value) -> Outcome {
    let Some(pattern) = args["pattern"].as_str() else { return Outcome::err("pattern is required") };
    let root = args["path"].as_str().map(|p| resolve(cwd, p)).unwrap_or_else(|| cwd.to_path_buf());
    let matcher = match globset::GlobBuilder::new(pattern).literal_separator(false).build() {
        Ok(g) => g.compile_matcher(),
        Err(e) => return Outcome::err(format!("bad pattern: {e}")),
    };
    let mut hits: Vec<_> = walk(&root, 200_000).into_iter().filter(|(p, _)| matcher.is_match(p)).collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1));
    let total = hits.len();
    let mut s: Vec<String> = hits.iter().take(GLOB_MAX).map(|(p, _)| p.to_string_lossy().replace('\\', "/")).collect();
    if total > GLOB_MAX {
        s.push(format!("… {} more", total - GLOB_MAX));
    }
    Outcome::ok(if s.is_empty() { "No files matched.".into() } else { s.join("\n") })
}

const GREP_MAX: usize = 100;
/// Characters a match line keeps: a minified bundle or generated page is one line of megabytes,
/// and a single match in it would fill the context (rg's own cap, `-M 200`, only applies with rg).
const GREP_LINE: usize = 300;
/// The whole result's cap.
const GREP_CHARS: usize = 20_000;

/// A `path:line:text` match, its text cut to [`GREP_LINE`] characters.
fn grep_line(line: &str) -> String {
    if line.len() <= GREP_LINE {
        return line.to_string();
    }
    let cut = line.floor_char_boundary(GREP_LINE);
    format!("{} … [long line cut: {} more chars]", &line[..cut], line.len() - cut)
}
const GLOB_MAX: usize = 100;

fn ls(path: &Path) -> Outcome {
    let entries = match std::fs::read_dir(&path) {
        Ok(e) => e,
        Err(e) => return Outcome::err(format!("couldn't list {}: {e}", path.display())),
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) { format!("{name}/") } else { name }
        })
        .collect();
    names.sort();
    Outcome::ok(if names.is_empty() { "(empty)".into() } else { names.join("\n") })
}

fn web_fetch(args: &Value) -> Outcome {
    let Some(url) = args["url"].as_str() else { return Outcome::err("url is required") };
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into();
    let mut res = match agent.get(url).header("User-Agent", "winfer-code").call() {
        Ok(r) => r,
        Err(e) => return Outcome::err(format!("couldn't fetch {url}: {e}")),
    };
    let status = res.status().as_u16();
    let html = res.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("html"));
    let body = res.body_mut().with_config().limit(5 * 1024 * 1024).read_to_string().unwrap_or_default();
    let text = if html { html_text(&body) } else { body };
    let out = clip(&text, 15_000);
    if (200..300).contains(&status) { Outcome::ok(out) } else { Outcome::err(format!("HTTP {status}\n{out}")) }
}

/// Rough HTML → text: drops scripts/styles/tags, keeps line structure.
fn html_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let lower: String = rest.chars().take(10).collect::<String>().to_ascii_lowercase();
        let skip_to = if lower.starts_with("<script") {
            Some("</script>")
        } else if lower.starts_with("<style") {
            Some("</style>")
        } else {
            None
        };
        if let Some(end) = skip_to {
            match rest.to_ascii_lowercase().find(end) {
                Some(i) => rest = &rest[i + end.len()..],
                None => rest = "",
            }
            continue;
        }
        let tag_end = rest.find('>').map(|i| i + 1).unwrap_or(rest.len());
        let tag = rest[..tag_end].to_ascii_lowercase();
        if ["<p", "<br", "<div", "<li", "<h1", "<h2", "<h3", "<h4", "<tr", "</p", "</div", "</h"].iter().any(|t| tag.starts_with(t)) {
            out.push('\n');
        }
        rest = &rest[tag_end..];
    }
    out.push_str(rest);
    let out = out.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'");
    let mut lines: Vec<&str> = Vec::new();
    for line in out.lines().map(str::trim) {
        if line.is_empty() && lines.last().is_some_and(|l| l.is_empty()) {
            continue;
        }
        lines.push(line);
    }
    lines.join("\n").trim().to_string()
}

/// An image file as (media type, base64), for model input.
pub fn image_base64(path: &Path) -> Option<(&'static str, String)> {
    let media = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    let bytes = std::fs::read(path).ok()?;
    Some((media, base64::engine::general_purpose::STANDARD.encode(bytes)))
}

#[cfg(test)]
mod grep_tests {
    use super::*;

    #[test]
    fn long_match_lines_are_cut() {
        let dir = std::env::temp_dir().join(format!("winfer-grep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A generated page: one line of a megabyte with the match in it.
        std::fs::write(dir.join("graph.html"), format!("<script>{} disk-container {}</script>", "x".repeat(500_000), "y".repeat(500_000))).unwrap();
        std::fs::write(dir.join("style.css"), ".disk-container { display: flex; }\n").unwrap();
        let out = grep(&dir, &json!({ "pattern": "disk-container" }));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.ok);
        assert!(out.output.len() < 2_000, "{} chars", out.output.len());
        assert!(out.output.contains("style.css:1:.disk-container"));
    }

    #[test]
    fn grep_line_keeps_short_lines() {
        assert_eq!(grep_line("a.rs:1:fn main() {}"), "a.rs:1:fn main() {}");
        let long = format!("a.js:1:{}", "z".repeat(1_000));
        assert!(grep_line(&long).ends_with("[long line cut: 707 more chars]"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_gets_the_script_through_a_variable() {
        let script = "Get-Content -LiteralPath 'C:\\a b\\[x].txt' | head -n 2; \"é\"";
        let ([flag, arg], var) = powershell_args(script);
        assert_eq!(flag, "-Command");
        assert_eq!(arg, "& ([scriptblock]::Create($env:WINFER_PS_SCRIPT))");
        assert_eq!(var, Some(("WINFER_PS_SCRIPT", script.to_string())));
        let long = "x".repeat(30_000);
        assert_eq!(powershell_args(&long), (["-Command".to_string(), long.clone()], None));
    }

    #[cfg(windows)]
    #[test]
    fn powershell_reads_awkward_paths_and_accepts_head() {
        let d = std::env::temp_dir().join(format!("winfer-pwsh-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a 'b' [c].txt"), "één\ntwo\nthree\n").unwrap();
        let o = run_shell(
            "Get-Content -LiteralPath \"a 'b' [c].txt\" | head -n 2",
            &d,
            Duration::from_secs(60),
            &AtomicBool::new(false),
            &|_| {},
        );
        let _ = std::fs::remove_dir_all(&d);
        assert!(o.ok, "{}", o.output);
        assert!(o.output.contains("één") && o.output.contains("two") && !o.output.contains("three"), "{}", o.output);
    }

    fn ctx_run(name: &str, args: Value, dir: &Path) -> (Outcome, HashMap<PathBuf, Option<String>>) {
        ctx_run_with(name, args, dir, &ReadCache::default())
    }

    fn ctx_run_with(name: &str, args: Value, dir: &Path, reads: &ReadCache) -> (Outcome, HashMap<PathBuf, Option<String>>) {
        let mut snaps = HashMap::new();
        let out = {
            let mut ctx = Ctx { cwd: dir, stop: Arc::new(AtomicBool::new(false)), output: &|_| {}, call_id: "call", bg_owner: "", snapshots: &mut snaps, reads };
            run(name, &args, &mut ctx)
        };
        (out, snaps)
    }

    #[test]
    fn tool_definitions_stay_lean() {
        let size = serde_json::to_string(&definitions()).unwrap().len();
        // ~2.63 KB with bg (its name/description args; ~2.13 KB without; was ~3.5 KB), ~2.67 KB
        // with Windows' longer shell description; most of it is JSON schema boilerplate. `edit`'s
        // list of replacements takes ~0.25 KB of it and saves a whole request per extra change.
        assert!(size < 2700,"tool definitions grew to {size} bytes");
    }

    #[test]
    fn unchanged_rereads_are_stubbed_until_an_edit() {
        let d = tempdir("dedupe");
        let reads = ReadCache::default();
        std::fs::write(d.join("a.txt"), "x\n").unwrap();
        let (o, _) = ctx_run_with("read", json!({ "path": "a.txt" }), &d, &reads);
        assert_eq!(o.output, "1\tx\n");
        let (o, _) = ctx_run_with("read", json!({ "path": "a.txt" }), &d, &reads);
        assert!(o.output.contains("unchanged"));
        let (o, _) = ctx_run_with("edit", json!({ "path": "a.txt", "old": "x", "new": "y" }), &d, &reads);
        assert!(o.ok);
        let (o, _) = ctx_run_with("read", json!({ "path": "a.txt" }), &d, &reads);
        assert_eq!(o.output, "1\ty\n");
    }

    #[test]
    fn old_tool_and_argument_names_still_work() {
        let d = tempdir("alias");
        std::fs::write(d.join("a.txt"), "x").unwrap();
        let (o, _) = ctx_run("ls", json!({ "path": "." }), &d);
        assert_eq!(o.output, "a.txt");
        assert_eq!(risk("todo_write", &Value::Null), Risk::Read);
        assert_eq!(risk("bg", &json!({ "action": "start", "cmd": "npm run dev" })), Risk::Exec);
        assert_eq!(risk("bg", &json!({ "action": "read", "id": "bg1" })), Risk::Read);
        assert_eq!(risk("bg", &json!({ "cmd": "npm run dev" })), Risk::Exec);
        assert_eq!(title("bash", &json!({ "command": "ls -la" })), "ls -la");
    }

    fn tempdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("winfer-tools-{name}-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn write_edit_read_roundtrip() {
        let d = tempdir("rw");
        let (o, snaps) = ctx_run("write", json!({ "path": "a.txt", "content": "one\ntwo\n" }), &d);
        assert!(o.ok && o.output.starts_with("Created"));
        assert_eq!(snaps.get(&d.join("a.txt")), Some(&None));
        let (o, _) = ctx_run("edit", json!({ "path": "a.txt", "old_string": "two", "new_string": "2" }), &d);
        assert!(o.ok, "{}", o.output);
        assert!(o.diff.unwrap().contains("+2"));
        let (o, _) = ctx_run("edit", json!({ "path": "a.txt", "old_string": "nope", "new_string": "x" }), &d);
        assert!(!o.ok);
        let (o, _) = ctx_run("read", json!({ "path": "a.txt" }), &d);
        assert_eq!(o.output, "1\tone\n2\t2\n");
    }

    #[test]
    fn one_edit_call_changes_many_places_and_files() {
        let d = tempdir("batch");
        std::fs::write(d.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(d.join("b.txt"), "x x\r\ny\r\n").unwrap();
        // The second edit builds on the first, "./a.txt" is the same file, CRLF files keep theirs.
        let args = json!({ "path": "a.txt", "edits": [
            { "old": "one", "new": "1" },
            { "old": "1\ntwo", "new": "1\n2", "path": "" },
            { "path": "b.txt", "old": "x", "new": "z", "all": true },
            { "path": "./a.txt", "old": "three", "new": "3" },
            { "file_path": "b.txt", "old_string": "z\ny", "new_string": "z\nY\n!" },
        ] });
        assert!(preview(&d, "edit", &args).unwrap().contains("+Y"));
        let (o, snaps) = ctx_run("edit", args.clone(), &d);
        assert!(o.ok, "{}", o.output);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "1\n2\n3\n");
        assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "z z\r\nY\r\n!\r\n");
        assert!(o.output.contains("a.txt (+3 -3), ") && o.output.contains("b.txt (+3 -2)"), "{}", o.output);
        assert_eq!(snaps.get(&d.join("a.txt")), Some(&Some("one\ntwo\nthree\n".into())));
        assert_eq!(snaps.len(), 2);
        assert_eq!(title("edit", &json!({ "path": "a.txt", "edits": [{ "old": "a" }, { "path": "b.txt" }, {}] })), "a.txt, b.txt");
        // The list as a string.
        let (o, _) = ctx_run("edit", json!({ "path": "a.txt", "edits": "[{\"old\":\"1\",\"new\":\"one\"}]" }), &d);
        assert!(o.ok, "{}", o.output);
    }

    #[test]
    fn a_failing_edit_leaves_every_file_alone_and_names_all_failures() {
        let d = tempdir("atomic");
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        let (o, snaps) = ctx_run("edit", json!({ "path": "a.txt", "edits": [{ "old": "one", "new": "1" }, { "old": "nope", "new": "" }, { "path": "c.txt", "old": "x", "new": "y" }] }), &d);
        assert!(!o.ok && snaps.is_empty());
        assert!(o.output.contains("2 of 3") && o.output.contains("edit 2 (a.txt): old not found") && o.output.contains("edit 3 (c.txt)"), "{}", o.output);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one\n");
        assert!(!ctx_run("edit", json!({ "path": "a.txt", "edits": [] }), &d).0.ok);
    }

    #[test]
    fn edit_needs_a_unique_match() {
        let d = tempdir("uniq");
        std::fs::write(d.join("b.txt"), "x x").unwrap();
        let (o, _) = ctx_run("edit", json!({ "path": "b.txt", "old_string": "x", "new_string": "y" }), &d);
        assert!(!o.ok && o.output.contains("2 times"));
        let (o, _) = ctx_run("edit", json!({ "path": "b.txt", "old_string": "x", "new_string": "y", "replace_all": true }), &d);
        assert!(o.ok);
        assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "y y");
    }

    #[cfg(unix)]
    #[test]
    fn bash_reports_exit_codes() {
        let d = tempdir("sh");
        let (o, _) = ctx_run("bash", json!({ "cmd": "echo hi; exit 3" }), &d);
        assert!(!o.ok);
        assert!(o.output.contains("hi") && o.output.contains("exit code 3"));
    }

    #[test]
    fn glob_finds_files() {
        let d = tempdir("glob");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/x.rs"), "").unwrap();
        std::fs::write(d.join("y.ts"), "").unwrap();
        let (o, _) = ctx_run("glob", json!({ "pattern": "**/*.rs" }), &d);
        assert_eq!(o.output, "src/x.rs");
    }

    #[test]
    fn clips_long_output_in_the_middle() {
        let s = "a".repeat(100) + &"b".repeat(100);
        let c = clip(&s, 50);
        assert!(c.starts_with("aaaa") && c.ends_with("bbbb") && c.contains("omitted"));
    }

    #[test]
    fn html_to_text() {
        assert_eq!(html_text("<html><style>x{}</style><p>Hi &amp; bye</p><script>1</script><div>end</div>"), "Hi & bye\n\nend");
    }

    #[test]
    fn local_only_sessions_lose_web_tools_and_the_conductor_its_shell() {
        for name in ["read", "bash", "write", "agent", "mcp"] {
            assert!(offered_in(name, true, false), "{name}");
        }
        for name in ["fetch", "web_fetch", "web_search"] {
            assert!(offered_in(name, false, false), "{name}");
            assert!(!offered_in(name, true, false), "{name}");
        }
        for name in ["read", "grep", "glob", "todo", ASK_USER, "mcp"] {
            assert!(offered_in(name, true, true), "{name}");
        }
        for name in ["bash", "bg", "write", "edit", "fetch", "web_search", "agent"] {
            assert!(!offered_in(name, true, true), "{name}");
        }
    }
}
