//! Google Antigravity: winfer code's bridge to `agy acp`, Antigravity's Agent Client Protocol
//! server, through winfer's ACP client ([`super::acp`]).
//!
//! One long-lived process holds the conversation (its ACP session id is the conversation id, so
//! `session/resume` continues it). Prompts stream back text, thoughts and tool calls; permission
//! prompts and `ask_question` forms reach winfer code's approvals and picker; `session/cancel`
//! interrupts and a prompt sent while one runs steers it. Model, thinking level and mode are the
//! session's config options. winfer's system prompt goes in as Antigravity's appended system
//! prompt (`_meta.antigravity.systemPrompt.append`).
//!
//! Subagents (`invoke_subagent`) and `/swarm` workers (Ultracode) run in conversations of their
//! own that ACP doesn't stream: they are followed through Antigravity's `brain/` directory
//! (`subagents/*.json`, the swarm's `members.json`, `plan.json` and `board.jsonl`, and each
//! worker's `transcript.jsonl`).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use serde_json::{Value, json};

use super::acp::{self, Agent, Call, Ctx};
use super::{In, LineProcess, Opts};
use crate::harness::event::{Cmd, Ev, Events, Mode, ModelInfo, TaskEv, Todo, UserMsg};

/// Effort suffixes `agy models` attaches to per-level model variants, lowest first.
const EFFORT_SUFFIXES: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Splits an effort-suffixed Antigravity model id (`gemini-4-neon-xhigh` → `("gemini-4-neon", Some("xhigh"))`).
pub(crate) fn split_effort(id: &str) -> (&str, Option<&str>) {
    for level in EFFORT_SUFFIXES {
        if let Some(base) = id.strip_suffix(&format!("-{level}")) {
            if !base.is_empty() {
                return (base, Some(level));
            }
        }
    }
    (id, None)
}

/// Drops a trailing effort tag from `agy models`' label (`Gemini 4 Neon (XHigh)` → `Gemini 4 Neon`),
/// keeping non-effort parentheticals like `Orchestrator (Neon)` intact.
fn clean_label(label: &str) -> String {
    let trimmed = label.trim();
    if let Some(open) = trimmed.rfind('(') {
        if let Some(inside) = trimmed[open + 1..].strip_suffix(')') {
            let tag = inside.trim().to_ascii_lowercase();
            if matches!(tag.as_str(), "low" | "medium" | "high" | "xhigh" | "extra" | "extra high" | "extra-high" | "max") {
                return trimmed[..open].trim_end().to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Consolidates `agy models`' per-effort variants by base slug so each model appears once and its
/// reasoning level is controlled solely through the effort picker.
fn consolidate(parsed: &[crate::providers::ModelInfo]) -> Vec<ModelInfo> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (String, Vec<&'static str>)> = HashMap::new();
    for m in parsed {
        let (base, level) = split_effort(&m.id);
        let entry = groups.entry(base.to_string()).or_insert_with(|| {
            order.push(base.to_string());
            (clean_label(&m.label), Vec::new())
        });
        if let Some(l) = level {
            if let Some(&canonical) = EFFORT_SUFFIXES.iter().find(|&&s| s == l) {
                if !entry.1.contains(&canonical) {
                    entry.1.push(canonical);
                }
            }
        }
    }
    order
        .into_iter()
        .map(|base| {
            let (label, seen) = groups.remove(&base).unwrap();
            let levels: Vec<String> = EFFORT_SUFFIXES.iter().filter(|l| seen.contains(l)).map(|s| (*s).to_string()).collect();
            let efforts = if levels.len() > 1 {
                Some(levels)
            } else if levels.len() == 1 || base.contains("orchestrator") {
                // Single fixed level (e.g. gpt-oss-120b-medium) or Orchestrator: no adjustable effort.
                Some(Vec::new())
            } else if base.starts_with("gemini-3.1-pro") {
                Some(["low", "high"].map(String::from).into())
            } else {
                Some(["low", "medium", "high"].map(String::from).into())
            };
            ModelInfo { detail: detail(&base), spec: format!("agy/{base}"), efforts, label }
        })
        .collect()
}

/// The models `agy` offers, consolidated by base slug as `agy/<model>` specs; empty when it isn't installed.
pub fn models() -> Vec<ModelInfo> {
    static CACHE: std::sync::Mutex<Option<Vec<ModelInfo>>> = std::sync::Mutex::new(None);
    if crate::env::find_command("agy").is_none() {
        return Vec::new();
    }
    if let Some(hit) = CACHE.lock().unwrap().clone() {
        return hit;
    }
    let Some(out) = list_models() else { return Vec::new() };
    let list = consolidate(&crate::providers::parse_models(&out));
    if !list.is_empty() {
        *CACHE.lock().unwrap() = Some(list.clone());
    }
    list
}

/// `agy models`' output, or None if it fails or takes longer than 8 seconds.
fn list_models() -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    // The default sign-in may be out: any signed-in account can list them.
    let account = crate::accounts::pick("agy", &[]);
    let mut args = crate::accounts::args_for(account.as_deref());
    args.push("models".to_string());
    let proc = LineProcess::spawn("agy", &args, &super::env_pairs(&crate::accounts::env_for(account.as_deref())), &std::env::temp_dir(), tx).ok()?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut out = String::new();
    loop {
        match rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            Ok(In::Line(line)) => {
                out.push_str(&line);
                out.push('\n');
            }
            Ok(In::Closed) => break,
            Ok(In::Cmd(_)) => {}
            Err(_) => return None,
        }
    }
    drop(proc);
    Some(out)
}

/// The picker's (and Home's list_models) description: a tier hint for the models tasks use, else the vendor.
fn detail(id: &str) -> String {
    let hint = match id {
        "gemini-4-hydrogen" => "fast · small tasks",
        "gemini-4-neon" => "medium–big tasks",
        _ => vendor(id),
    };
    format!("Antigravity · {hint}")
}

fn vendor(id: &str) -> &'static str {
    if id.starts_with("gemini") {
        "Google"
    } else if id.starts_with("claude") {
        "Anthropic"
    } else if id.starts_with("gpt") {
        "OpenAI"
    } else {
        "model"
    }
}

fn push_unique(list: &mut Vec<String>, rule: String) {
    if !list.iter().any(|r| r == &rule) {
        list.push(rule);
    }
}

/// Session-only `--settings` JSON that adds `rule` to the user's own allow rules (for `agy` run
/// in a terminal pane).
pub(crate) fn allow_settings(rule: &str) -> String {
    with_allowed(rule, user_settings().as_ref())
}

fn with_allowed(rule: &str, existing: Option<&Value>) -> String {
    let mut perms = existing.and_then(|v| v["permissions"].as_object()).cloned().unwrap_or_default();
    let mut allow: Vec<String> = perms.get("allow").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    push_unique(&mut allow, rule.into());
    perms.insert("allow".into(), json!(allow));
    json!({ "permissions": perms }).to_string()
}

fn user_settings() -> Option<Value> {
    let path = dirs::home_dir()?.join(".gemini/antigravity-cli/settings.json");
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Claude Code's names for Antigravity's tools, so their cards look the same.
pub(crate) fn display_name(name: &str, input: &Value) -> String {
    if name == "call_mcp_tool" {
        let server = input["ServerName"].as_str().unwrap_or("");
        let tool = input["ToolName"].as_str().unwrap_or("");
        if !server.is_empty() && !tool.is_empty() {
            return format!("{server} · {tool}");
        }
    }
    if let Some(rest) = name.strip_prefix("mcp_") {
        if let Some((server, tool)) = rest.split_once('_') {
            if !server.is_empty() && !tool.is_empty() {
                return format!("{server} · {tool}");
            }
        }
    }
    match name {
        "run_command" => "Bash",
        "view_file" | "read_file" => "Read",
        "write_file" | "write_to_file" => "Write",
        "edit_file" | "replace_file_content" | "multi_replace_file_content" | "sed_file" | "notebook_edit" => "Edit",
        "grep_search" => "Grep",
        "find_by_name" => "Glob",
        "list_dir" => "List",
        "search_web" => "WebSearch",
        "read_url_content" => "WebFetch",
        "invoke_subagent" | "browser_subagent" => "Agent",
        "ask_question" => "Question",
        "swarm" => "Swarm",
        "post_message" => "Swarm post",
        "read_board" => "Swarm board",
        "swarm_wait" => "Swarm wait",
        // The plan tool: named like the other backends' so it gets their card treatment.
        "update_steps" => "Todos",
        other => other,
    }
    .to_string()
}

/// An `update_steps` call's checklist (the full list every time), as winfer's plan.
fn todos_of(input: &Value) -> Option<Vec<Todo>> {
    let todos: Vec<Todo> = input["steps"]
        .as_array()?
        .iter()
        .filter_map(|step| {
            let content = step["title"].as_str().map(str::trim).filter(|t| !t.is_empty())?.to_string();
            let status = match step["status"].as_str() {
                Some("done") => "completed",
                Some(s @ ("in_progress" | "skipped" | "failed")) => s,
                _ => "pending",
            };
            Some(Todo { content, status: status.into() })
        })
        .collect();
    (!todos.is_empty()).then_some(todos)
}

/// A file a tool works on, from its parameters.
fn path_of(input: &Value) -> Option<&str> {
    ["Path", "TargetFile", "AbsolutePath", "FilePath", "File", "path", "file_path"].iter().find_map(|k| input[k].as_str()).filter(|p| !p.is_empty())
}

/// An MCP call's arguments in one short line (`a: 2, b: 3`).
fn args_summary(args: &Value) -> String {
    let Some(args) = args.as_object() else { return String::new() };
    let line = args
        .iter()
        .map(|(k, v)| format!("{k}: {}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))
        .collect::<Vec<_>>()
        .join(", ")
        .replace('\n', " ");
    if line.chars().count() > 80 { format!("{}…", line.chars().take(79).collect::<String>()) } else { line }
}

pub(crate) fn title(name: &str, input: &Value) -> String {
    if name == "call_mcp_tool" {
        let args = &input["Arguments"];
        if input["ServerName"].as_str() == Some("winfer") && input["ToolName"].as_str() == Some("bg") {
            return crate::harness::tools::title("bg", args);
        }
        let known = super::claude::title(input["ToolName"].as_str().unwrap_or(name), args);
        return if known.is_empty() { args_summary(args) } else { known };
    }
    if name == "mcp_winfer_bg" {
        return crate::harness::tools::title("bg", input);
    }
    let first = |keys: &[&str]| keys.iter().find_map(|k| input[k].as_str()).map(str::to_string);
    let t = match name {
        "update_steps" => Some("update plan".into()),
        "ask_question" => input["questions"][0]["question"].as_str().map(str::to_string),
        "run_command" => first(&["CommandLine", "Command", "command"]),
        "list_dir" => first(&["DirectoryPath", "Path"]).map(|p| crate::harness::tools::short_path(&p)),
        "grep_search" => first(&["Query", "Pattern"]).map(|q| match first(&["SearchPath", "SearchDirectory", "Path"]) {
            Some(p) => format!("{q} {}", crate::harness::tools::short_path(&p)),
            None => q,
        }),
        "find_by_name" => first(&["Pattern", "SearchDirectory"]),
        "search_web" => first(&["query", "Query"]),
        "read_url_content" => first(&["Url", "URL", "url"]),
        "swarm" => {
            let action = input["action"].as_str().unwrap_or("");
            let name = input["name"].as_str().unwrap_or("");
            let summary = match action {
                "add" => {
                    if let Some(tasks) = input["tasks"].as_array().filter(|t| !t.is_empty()) {
                        format!("add {name} ({} tasks)", tasks.len())
                    } else if let Some(n) = input["n"].as_u64().filter(|n| *n > 1) {
                        format!("add {name} ×{n}")
                    } else if !name.is_empty() {
                        format!("add {name}")
                    } else {
                        "add worker".into()
                    }
                }
                "title" => input["title"].as_str().filter(|t| !t.is_empty()).map(|t| format!("title: {t}")).unwrap_or_else(|| "title".into()),
                "kill" if !name.is_empty() => format!("kill {name}"),
                "model" => {
                    let target = if name.is_empty() { "coordinator" } else { name };
                    match input["model"].as_str().filter(|m| !m.is_empty()) {
                        Some(m) => format!("model {target} → {m}"),
                        None => format!("model {target}"),
                    }
                }
                "channel" => {
                    let op = input["op"].as_str().unwrap_or("");
                    let ch = input["channel"].as_str().unwrap_or("");
                    format!("channel {op} {ch}").trim().to_string()
                }
                other if !other.is_empty() => other.to_string(),
                _ => String::new(),
            };
            (!summary.is_empty()).then_some(summary)
        }
        "post_message" => {
            let text = input["text"].as_str().unwrap_or("");
            let ch = input["channel"].as_str().filter(|c| !c.is_empty() && *c != "main");
            let line = text.lines().next().unwrap_or("").trim();
            match (ch, line.is_empty()) {
                (Some(c), false) => Some(format!("#{c} {line}")),
                (Some(c), true) => Some(format!("#{c}")),
                (None, false) => Some(line.to_string()),
                (None, true) => None,
            }
        }
        "read_board" => {
            let ch = input["channel"].as_str().filter(|c| !c.is_empty());
            let since = input["since"].as_u64();
            match (ch, since) {
                (Some(c), Some(n)) => Some(format!("#{c} since #{n}")),
                (Some(c), None) => Some(format!("#{c}")),
                (None, Some(n)) => Some(format!("since #{n}")),
                (None, None) => Some("read board".into()),
            }
        }
        "swarm_wait" => match input["since"].as_u64() {
            Some(n) => Some(format!("waiting after #{n}")),
            None => Some("waiting for board".into()),
        },
        _ => path_of(input).map(crate::harness::tools::short_path),
    };
    // Anything else: its first string parameter.
    t.map(|t| t.lines().next().unwrap_or("").to_string()).unwrap_or_else(|| super::claude::title(name, input))
}

/// Whether `text` already begins with an explicit `/swarm` slash command.
fn strip_leading_swarm(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix("/swarm")?;
    if rest.is_empty() {
        Some("")
    } else if rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// One-shot note sent when Ultracode is turned off after `/swarm` was invoked in this conversation.
const SWARM_EXIT_NOTE: &str = "Ultracode is now off. Handle subsequent requests directly without starting a new swarm unless the user explicitly asks for one.";

/// A spawned Antigravity subagent (or `/swarm` worker) tracked via its `transcript.jsonl` on disk.
struct Subagent {
    agent: String,
    log_path: Option<PathBuf>,
    /// Byte offset already parsed in `log_path`.
    offset: u64,
    tools: u64,
    model: Option<String>,
    last: Option<String>,
    /// True once the subagent sent a message back to the parent via `send_message`.
    sent_reply: bool,
    /// True when the latest observed step was an error.
    saw_error: bool,
    /// True once a terminal `Ev::Task` status has been emitted (for one-shot subagents) or a
    /// swarm worker was killed.
    done: bool,
    /// True for multi-turn `/swarm` workers (lifecycle driven by `swarm/members.json`).
    is_swarm: bool,
    /// Last emitted status string, to avoid redundant `Ev::Task` events.
    status: String,
    /// Last emitted task summary (from `plan.json` or brief).
    description: Option<String>,
    /// Calls shown in its transcript that have no result yet, oldest first.
    open: Vec<String>,
}

/// Live on-disk state for an Antigravity `/swarm` session (`brain/<id>/.system_generated/swarm/`).
#[derive(Default)]
struct SwarmState {
    active: bool,
    title: String,
    /// The plan's one-line goal (`plan.json` `goal.line`), sent as the board's description.
    goal: Option<String>,
    members_sig: Option<(u64, std::time::SystemTime)>,
    plan_sig: Option<(u64, std::time::SystemTime)>,
    plan_tasks: HashMap<String, String>,
    briefs: HashMap<String, String>,
    board_offset: u64,
    board_posts: u64,
    last_post: Option<String>,
    /// Workers that posted `[done]` since their last `working` phase.
    worker_done: HashSet<String>,
    coordinator_done: bool,
    /// The coordinator's turn is still open (it may be about to add workers).
    turn_open: bool,
    board_emitted_status: Option<String>,
    board_emitted_title: Option<String>,
    board_emitted_posts: u64,
    board_emitted_last: Option<String>,
    board_emitted_goal: Option<String>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16)) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    if decoded.is_empty() {
        return None;
    }
    #[cfg(windows)]
    let decoded = {
        let b = decoded.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            decoded[1..].to_string()
        } else {
            decoded
        }
    };
    Some(PathBuf::from(decoded))
}

fn default_brain_dir() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(".gemini/antigravity-cli/brain"))
}

fn subagent_log_in(brain_dir: Option<&Path>, conv_id: &str) -> Option<PathBuf> {
    Some(brain_dir?.join(conv_id).join(".system_generated/logs/transcript.jsonl"))
}

fn swarm_dir_in(brain_dir: Option<&Path>, session_id: &str) -> Option<PathBuf> {
    Some(brain_dir?.join(session_id).join(".system_generated/swarm"))
}

fn file_sig(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// Formats an Antigravity worker/subagent `transcript.jsonl` tail into human-readable log lines
/// for winfer's Task Output viewer.
pub(crate) fn format_transcript_log(raw: &str) -> String {
    let mut out = Vec::new();
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let step_type = v["type"].as_str().unwrap_or("");
        let status = v["status"].as_str().unwrap_or("");
        match step_type {
            "USER_INPUT" => {
                if let Some(c) = v["content"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let preview: String = c.lines().take(3).collect::<Vec<_>>().join("\n");
                    out.push(format!("▶ {preview}"));
                }
            }
            "PLANNER_RESPONSE" => {
                for tc in v["tool_calls"].as_array().into_iter().flatten() {
                    let name = tc["name"].as_str().unwrap_or("");
                    if !name.is_empty() {
                        let args = decode_transcript_args(&tc["args"]);
                        out.push(format!("• {}", format_subagent_tool(name, &args)));
                    }
                }
                if let Some(c) = v["content"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    out.push(c.to_string());
                }
            }
            "GENERIC" if status == "ERROR" => {
                if let Some(err) = v["error"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    out.push(format!("✖ {err}"));
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        raw.trim().to_string()
    } else {
        out.join("\n")
    }
}

/// Formats an Antigravity `/swarm` `board.jsonl` tail into a readable chronological message feed
/// for winfer's Task Output viewer.
pub(crate) fn format_board_log(raw: &str) -> String {
    let mut posts = Vec::new();
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let seq = v["seq"].as_u64();
        let agent = v["agent"].as_str().unwrap_or("unknown");
        let text = v["text"].as_str().unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let mut head = match seq {
            Some(n) => format!("#{n} {agent}"),
            None => agent.to_string(),
        };
        if let Some(ch) = v["channel"].as_str().filter(|c| !c.is_empty() && *c != "main") {
            head.push_str(&format!(" · #{ch}"));
        }
        if let Some(kind) = v["kind"].as_str().filter(|k| !k.is_empty()) {
            head.push_str(&format!(" [{kind}]"));
        }
        if let Some(t) = v["time"].as_str().filter(|t| !t.is_empty()) {
            let short = t.split_whitespace().last().unwrap_or(t);
            head.push_str(&format!(" · {short}"));
        }
        posts.push(format!("{head}\n{text}"));
    }
    if posts.is_empty() {
        raw.trim().to_string()
    } else {
        posts.join("\n\n")
    }
}

/// Parses an Antigravity `/swarm` `board.jsonl` tail into posts for winfer's swarm timeline:
/// `seq`, `agent`, `kind` (`brief` or empty), `channel`, `text` as written, `time` as the board
/// stamps it (local `HH:MM:SS`) and `at`, that time in Unix ms. Lines cut by the tail are skipped.
pub(crate) fn board_posts(raw: &str) -> Vec<Value> {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["text"].as_str().is_some_and(|t| !t.trim().is_empty()))
        .map(|v| {
            let stamp = v["time"].as_str().unwrap_or("");
            json!({
                "seq": v["seq"].as_u64(),
                "agent": v["agent"].as_str().unwrap_or("unknown"),
                "kind": v["kind"].as_str().unwrap_or(""),
                "channel": v["channel"].as_str().filter(|c| *c != "main").unwrap_or(""),
                "text": v["text"].as_str().unwrap_or("").trim(),
                "time": stamp.split_whitespace().last().unwrap_or(stamp),
                "at": board_time_ms(stamp),
            })
        })
        .collect()
}

/// A board stamp (`2026-11-26 12:30:24`, local time) in Unix ms.
fn board_time_ms(stamp: &str) -> Option<i64> {
    let (date, time) = stamp.trim().split_once(' ')?;
    let mut d = date.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':').map(|n| n.parse::<i64>().ok());
    let (h, min, sec) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    // Days since 1970-01-01 of a calendar date (Howard Hinnant's algorithm).
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let local = days * 86_400 + h * 3600 + min * 60 + sec;
    Some((local - local_offset(local)) * 1000)
}

/// Seconds local time is ahead of UTC around `secs` (Unix seconds).
#[cfg(unix)]
fn local_offset(secs: i64) -> i64 {
    let time = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&time, &mut tm) };
    tm.tm_gmtoff as i64
}

/// Seconds local time is ahead of UTC around `secs` (Unix seconds).
#[cfg(windows)]
fn local_offset(secs: i64) -> i64 {
    let time = secs as libc::time_t;
    let (mut local, mut utc): (libc::tm, libc::tm) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    unsafe {
        libc::localtime_s(&mut local, &time);
        libc::gmtime_s(&mut utc, &time);
    }
    let of_day = |t: &libc::tm| t.tm_hour as i64 * 3600 + t.tm_min as i64 * 60 + t.tm_sec as i64;
    // Local and UTC are at most a day apart; across New Year the day of the year wraps.
    let days = if local.tm_year == utc.tm_year { (local.tm_yday - utc.tm_yday) as i64 } else if local.tm_year > utc.tm_year { 1 } else { -1 };
    days * 86_400 + of_day(&local) - of_day(&utc)
}

/// Whether a board post begins with `[done]` (optionally preceded by `@mentions`).
fn is_done_post(text: &str) -> bool {
    let mut rest = text.trim_start();
    while rest.starts_with('@') {
        match rest.split_once(char::is_whitespace) {
            Some((_, after)) => rest = after.trim_start(),
            None => return false,
        }
    }
    rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("[done]")
}

/// Extracts `(target_name, summary)` from a coordinator brief post (`@worker You own ...`).
fn parse_brief_post(text: &str) -> Option<(String, String)> {
    let rest = text.trim_start().strip_prefix('@')?;
    let (name, body) = rest.split_once(char::is_whitespace)?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let summary = truncate_line(body, 120);
    (!summary.is_empty()).then(|| (name.to_string(), summary))
}

/// Decodes `args` from an Antigravity `transcript.jsonl` tool call, where values are often
/// JSON-encoded strings (e.g. `"CommandLine": "\"ls -la\""`).
pub(crate) fn decode_transcript_args(raw: &Value) -> Value {
    let Some(map) = raw.as_object() else {
        return raw.clone();
    };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (k, v) in map {
        let decoded = match v.as_str() {
            Some(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| Value::String(s.to_string())),
            None => v.clone(),
        };
        out.insert(k.clone(), decoded);
    }
    Value::Object(out)
}

fn truncate_line(s: &str, max: usize) -> String {
    let first = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if first.chars().count() <= max {
        first.to_string()
    } else {
        let mut out: String = first.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub(crate) fn format_subagent_tool(name: &str, args: &Value) -> String {
    let shown = display_name(name, args);
    let t = title(name, args);
    let line = if t.is_empty() || t == shown { shown } else { format!("{shown} {t}") };
    truncate_line(&line, 72)
}

/// Antigravity as an ACP [`Agent`], with what it runs beside the main conversation.
pub(crate) struct Agy {
    events: Events,
    session: Option<String>,
    /// The session's model (base slug), for the subagents that run on it.
    model: String,
    /// Names of winfer's MCP servers attached to the session: their tools run without asking.
    mcp: Vec<String>,
    /// Spawned subagents (and `/swarm` workers) keyed by their Antigravity `conversation_id`.
    subagents: HashMap<String, Subagent>,
    /// `subagents/*.json` files already registered.
    seen_subagents: HashSet<String>,
    /// The `invoke_subagent` call whose subagent hasn't shown up yet, and its prompt.
    spawning: Option<(String, Option<String>)>,
    /// Antigravity's `brain/` directory (overrideable in tests).
    brain_dir: Option<PathBuf>,
    /// Live state synced from `brain/<session>/.system_generated/swarm/`.
    swarm: SwarmState,
    /// Ultracode multi-agent mode (Antigravity's `/swarm` coordinator skill).
    ultracode: bool,
    /// True once `/swarm` has been expanded on this conversation so follow-up turns don't re-inject it.
    swarm_invoked: bool,
    /// True after Ultracode is toggled off following a `/swarm` turn; sends a one-shot exit note.
    swarm_exit_pending: bool,
}

impl Agy {
    pub(crate) fn new(opts: &Opts, events: Events) -> Self {
        Agy {
            events,
            session: opts.resume.clone(),
            model: split_effort(&opts.model).0.to_string(),
            mcp: opts.mcp.keys().cloned().collect(),
            subagents: HashMap::new(),
            seen_subagents: HashSet::new(),
            spawning: None,
            brain_dir: default_brain_dir(),
            swarm: SwarmState::default(),
            ultracode: opts.ultracode,
            swarm_invoked: false,
            swarm_exit_pending: false,
        }
    }

    fn emit(&self, ev: Ev) {
        let _ = self.events.send(ev);
    }

    fn set_ultracode(&mut self, on: bool) {
        self.ultracode = on;
        if on {
            self.swarm_exit_pending = false;
        } else if self.swarm_invoked {
            self.swarm_invoked = false;
            self.swarm_exit_pending = true;
        }
    }

    /// Registers subagents `invoke_subagent` started, from `brain/<session>/.system_generated/subagents/`.
    fn scan_subagents(&mut self) {
        let Some(session) = self.session.clone() else { return };
        let Some(dir) = self.brain_dir.as_ref().map(|b| b.join(&session).join(".system_generated/subagents")) else { return };
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let mut found: Vec<(std::time::SystemTime, String, Value)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") || self.seen_subagents.contains(&name) {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(entry.path()) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
            let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            found.push((modified, name, v));
        }
        found.sort_by_key(|(t, _, _)| *t);
        for (_, file, v) in found {
            self.seen_subagents.insert(file);
            let Some(conv_id) = v["conversationId"].as_str().filter(|s| !s.is_empty()).map(String::from) else { continue };
            if self.subagents.contains_key(&conv_id) {
                continue;
            }
            let desc = &v["subagentDescriptor"];
            let agent = desc["typeName"].as_str().filter(|s| !s.is_empty()).unwrap_or("sub-agent").to_string();
            let role = desc["role"].as_str().filter(|s| !s.is_empty()).map(String::from);
            let log_path = subagent_log_in(self.brain_dir.as_deref(), &conv_id);
            let output_file = log_path.as_ref().map(|p| p.to_string_lossy().into_owned());
            let model = (!self.model.is_empty()).then(|| self.model.clone());
            self.subagents.insert(
                conv_id.clone(),
                Subagent {
                    agent: agent.clone(),
                    log_path,
                    offset: 0,
                    open: Vec::new(),
                    tools: 0,
                    model: model.clone(),
                    last: None,
                    sent_reply: false,
                    saw_error: false,
                    done: false,
                    is_swarm: false,
                    status: "running".into(),
                    description: role.clone(),
                },
            );
            let (tool_id, prompt) = self.spawning.take().unzip();
            self.emit(Ev::Task(TaskEv {
                id: conv_id,
                tool_id,
                prompt: prompt.flatten(),
                title: Some(role.unwrap_or_else(|| agent.clone())),
                agent: Some(agent),
                tools: Some(0),
                status: Some("running".into()),
                output_file,
                model,
                ..Default::default()
            }));
        }
    }

    /// Everything followed on disk, newest first.
    fn poll_all(&mut self) {
        self.poll_swarm();
        self.scan_subagents();
        self.poll_subagents();
    }

    /// The text a message goes to Antigravity as: skills as slash commands, Ultracode's `/swarm`.
    fn message_text(&mut self, msg: &UserMsg) -> String {
        let explicit_swarm = msg.skill.as_deref() == Some("swarm") || (msg.skill.is_none() && strip_leading_swarm(&msg.text).is_some());
        let invoke_swarm = self.ultracode && !self.swarm_invoked;
        if invoke_swarm || explicit_swarm {
            self.swarm_invoked = true;
            self.swarm_exit_pending = false;
        }
        let note = (!self.ultracode && !explicit_swarm && std::mem::take(&mut self.swarm_exit_pending)).then_some(SWARM_EXIT_NOTE);
        let mut text = match msg.skill.as_deref() {
            Some("swarm") => msg.text.clone(),
            Some(skill) => format!("/{skill} {}", msg.text).trim_end().to_string(),
            None => strip_leading_swarm(&msg.text).map(str::to_string).unwrap_or_else(|| msg.text.clone()),
        };
        if let Some(note) = note {
            text = format!("<system>\n{note}\n</system>\n\n{text}");
        }
        // `/swarm` must lead the message so Antigravity expands its swarm skill.
        if invoke_swarm || explicit_swarm {
            text = if text.is_empty() { "/swarm".to_string() } else { format!("/swarm {text}") };
        }
        text
    }

    fn has_running_subagents(&self) -> bool {
        self.subagents.values().any(|s| !s.done && (!s.is_swarm || s.status == "running"))
    }

    fn has_active_swarm(&self) -> bool {
        self.swarm.active && self.subagents.values().any(|s| s.is_swarm && !s.done)
    }

    /// Registers one or more `/swarm` workers immediately from a `swarm{action:"add"}` tool result.
    fn register_swarm_add(&mut self, tool_id: &str, input: &Value, output: &str) {
        let Ok(v) = serde_json::from_str::<Value>(output) else { return };
        if v["status"].as_str() != Some("added") {
            return;
        }
        self.swarm.active = true;
        let model = v["model"].as_str().filter(|m| !m.is_empty()).map(|m| split_effort(m).0.to_string()).or_else(|| (!self.model.is_empty()).then(|| self.model.clone()));
        let brief = input["brief"].as_str().map(|b| truncate_line(b, 120)).filter(|s| !s.is_empty());
        let mut pairs: Vec<(String, String)> = Vec::new();
        if let (Some(name), Some(cid)) = (v["name"].as_str().filter(|s| !s.is_empty()), v["conversation_id"].as_str().filter(|s| !s.is_empty())) {
            pairs.push((name.to_string(), cid.to_string()));
        } else if let (Some(names), Some(cids)) = (v["names"].as_array(), v["conversation_ids"].as_array()) {
            for (n, c) in names.iter().zip(cids.iter()) {
                if let (Some(name), Some(cid)) = (n.as_str().filter(|s| !s.is_empty()), c.as_str().filter(|s| !s.is_empty())) {
                    pairs.push((name.to_string(), cid.to_string()));
                }
            }
        }
        for (name, conv_id) in pairs {
            if let Some(b) = &brief {
                self.swarm.briefs.entry(name.clone()).or_insert_with(|| b.clone());
            }
            if self.subagents.contains_key(&conv_id) {
                continue;
            }
            let log_path = subagent_log_in(self.brain_dir.as_deref(), &conv_id);
            let output_file = log_path.as_ref().map(|p| p.to_string_lossy().into_owned());
            let desc = self.swarm.plan_tasks.get(&name).cloned().or_else(|| brief.clone());
            self.subagents.insert(
                conv_id.clone(),
                Subagent {
                    agent: name.clone(),
                    log_path,
                    offset: 0,
                    open: Vec::new(),
                    tools: 0,
                    model: model.clone(),
                    last: None,
                    sent_reply: false,
                    saw_error: false,
                    done: false,
                    is_swarm: true,
                    status: "running".into(),
                    description: desc.clone(),
                },
            );
            self.emit(Ev::Task(TaskEv {
                id: conv_id,
                tool_id: Some(tool_id.to_string()),
                title: Some(name.clone()),
                description: desc,
                agent: Some(name),
                tools: Some(0),
                last: None,
                status: Some("running".into()),
                output_file,
                exit_code: None,
                model: model.clone(),
                ..Default::default()
            }));
        }
    }


    /// Syncs `/swarm` roster, task plan, and board posts from `brain/<session>/.system_generated/swarm/`.
    fn poll_swarm(&mut self) {
        let Some(session) = self.session.clone() else { return };
        let Some(dir) = swarm_dir_in(self.brain_dir.as_deref(), &session) else { return };
        let members_path = dir.join("members.json");
        let plan_path = dir.join("plan.json");
        let board_path = dir.join("board.jsonl");

        // 1. Tail `board.jsonl` first so `[done]` posts and briefs are known before status mapping.
        let mut worker_board_posts: Vec<(String, String)> = Vec::new();
        if let Ok(mut file) = std::fs::File::open(&board_path) {
            if let Ok(len) = file.metadata().map(|m| m.len()) {
                if len > self.swarm.board_offset && file.seek(SeekFrom::Start(self.swarm.board_offset)).is_ok() {
                    self.swarm.active = true;
                    let mut reader = BufReader::new(file);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        let Ok(n) = reader.read_line(&mut line) else { break };
                        if n == 0 || !line.ends_with('\n') {
                            break;
                        }
                        self.swarm.board_offset += n as u64;
                        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                        let seq = v["seq"].as_u64().unwrap_or(self.swarm.board_posts + 1);
                        self.swarm.board_posts = self.swarm.board_posts.max(seq);
                        let agent = v["agent"].as_str().unwrap_or("");
                        let kind = v["kind"].as_str().unwrap_or("");
                        let text = v["text"].as_str().unwrap_or("");
                        if kind == "brief" {
                            if let Some((target, summary)) = parse_brief_post(text) {
                                self.swarm.briefs.entry(target).or_insert(summary);
                            }
                            if self.swarm.last_post.is_none() {
                                let preview = truncate_line(text, 96);
                                if !preview.is_empty() {
                                    self.swarm.last_post = Some(format!("#{seq} {agent}: {preview}"));
                                }
                            }
                            continue;
                        }
                        let preview = truncate_line(text, 96);
                        if !preview.is_empty() {
                            self.swarm.last_post = Some(format!("#{seq} {agent}: {preview}"));
                        }
                        if agent == "coordinator" {
                            if is_done_post(text) {
                                self.swarm.coordinator_done = true;
                            }
                        } else if !agent.is_empty() {
                            self.swarm.coordinator_done = false;
                            if is_done_post(text) {
                                self.swarm.worker_done.insert(agent.to_string());
                            }
                            if !preview.is_empty() {
                                worker_board_posts.push((agent.to_string(), format!("Posted #{seq}: {preview}")));
                            }
                        }
                    }
                }
            }
        }

        // 2. Read `plan.json` when modified for per-worker task summaries and goal title.
        if let Some(sig) = file_sig(&plan_path) {
            if self.swarm.plan_sig != Some(sig) {
                self.swarm.plan_sig = Some(sig);
                if let Ok(raw) = std::fs::read_to_string(&plan_path) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        self.swarm.active = true;
                        if self.swarm.title.is_empty() {
                            if let Some(t) = v["goal"]["title"].as_str().filter(|s| !s.trim().is_empty()) {
                                self.swarm.title = t.trim().to_string();
                            }
                        }
                        if let Some(line) = v["goal"]["line"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            self.swarm.goal = Some(line.to_string());
                        }
                        if let Some(tasks) = v["tasks"].as_object() {
                            for (name, desc) in tasks {
                                if let Some(s) = desc.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                                    self.swarm.plan_tasks.insert(name.clone(), s.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Read `members.json` when modified to discover workers (including nested helpers) and
        //    update their live working/waiting/completed/stopped states and models.
        let mut updates: Vec<TaskEv> = Vec::new();
        if let Some(sig) = file_sig(&members_path) {
            if self.swarm.members_sig != Some(sig) || !worker_board_posts.is_empty() {
                self.swarm.members_sig = Some(sig);
                if let Ok(raw) = std::fs::read_to_string(&members_path) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        self.swarm.active = true;
                        if let Some(t) = v["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            self.swarm.title = t.to_string();
                        }
                        if let Some(members) = v["members"].as_object() {
                            let mut ordered: Vec<(&String, &Value)> = members.iter().collect();
                            ordered.sort_by_key(|(k, _)| *k);
                            for (name, info) in ordered {
                                if name == "coordinator" || info["role"].as_str() == Some("coordinator") {
                                    continue;
                                }
                                let Some(conv_id) = info["conversation_id"].as_str().filter(|s| !s.is_empty()) else { continue };
                                let killed = info["killed"].as_bool().unwrap_or(false);
                                let phase = info["phase"].as_str().unwrap_or("");
                                let wake = info["wake_mode"].as_str().unwrap_or("");
                                if wake == "working" {
                                    self.swarm.worker_done.remove(name.as_str());
                                }
                                let status = if killed {
                                    "stopped"
                                } else if wake == "working" {
                                    "running"
                                } else if phase == "STOPPED" {
                                    "stopped"
                                } else if self.swarm.worker_done.contains(name.as_str()) {
                                    "completed"
                                } else {
                                    "waiting"
                                };
                                let model = info["applied_model"]
                                    .as_str()
                                    .or_else(|| info["model"].as_str())
                                    .filter(|m| !m.is_empty())
                                    .map(|m| split_effort(m).0.to_string());
                                let desc = self.swarm.plan_tasks.get(name).cloned().or_else(|| self.swarm.briefs.get(name).cloned());

                                if let Some(sub) = self.subagents.get_mut(conv_id) {
                                    sub.is_swarm = true;
                                    let status_changed = sub.status != status;
                                    let model_changed = model.is_some() && sub.model != model;
                                    let desc_changed = desc.is_some() && sub.description != desc;
                                    if status_changed {
                                        sub.status = status.to_string();
                                        sub.done = killed;
                                    }
                                    if model_changed {
                                        sub.model = model.clone();
                                    }
                                    if desc_changed {
                                        sub.description = desc.clone();
                                    }
                                    if status_changed || model_changed || desc_changed {
                                        updates.push(TaskEv {
                                            id: conv_id.to_string(),
                                            agent: Some(sub.agent.clone()),
                                            description: desc_changed.then(|| desc).flatten(),
                                            tools: Some(sub.tools),
                                            status: status_changed.then(|| status.to_string()),
                                            model: model_changed.then(|| model).flatten(),
                                            ..Default::default()
                                        });
                                    }
                                } else {
                                    let log_path = subagent_log_in(self.brain_dir.as_deref(), conv_id);
                                    let output_file = log_path.as_ref().map(|p| p.to_string_lossy().into_owned());
                                    self.subagents.insert(
                                        conv_id.to_string(),
                                        Subagent {
                                            agent: name.clone(),
                                            log_path,
                                            offset: 0,
                                            open: Vec::new(),
                                            tools: 0,
                                            model: model.clone(),
                                            last: None,
                                            sent_reply: false,
                                            saw_error: false,
                                            done: killed,
                                            is_swarm: true,
                                            status: status.to_string(),
                                            description: desc.clone(),
                                        },
                                    );
                                    updates.push(TaskEv {
                                        id: conv_id.to_string(),
                                        title: Some(name.clone()),
                                        description: desc,
                                        agent: Some(name.clone()),
                                        tools: Some(0),
                                        status: Some(status.to_string()),
                                        output_file,
                                        model,
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // Apply latest board posts onto their author workers' `last` lines.
        for (author, note) in worker_board_posts {
            if let Some((cid, sub)) = self.subagents.iter_mut().find(|(_, s)| s.is_swarm && s.agent == author) {
                sub.last = Some(note.clone());
                updates.push(TaskEv {
                    id: cid.clone(),
                    agent: Some(sub.agent.clone()),
                    tools: Some(sub.tools),
                    last: Some(note),
                    ..Default::default()
                });
            }
        }

        // 4. Emit/update the synthetic `swarm-board` task carrying the swarm title, post count,
        //    latest board message, and `board.jsonl` path for the live Board output sheet.
        if self.swarm.active {
            let any_working = self.subagents.values().any(|s| s.is_swarm && s.status == "running");
            let any_alive = self.subagents.values().any(|s| s.is_swarm && !s.done);
            let any_worker = self.subagents.values().any(|s| s.is_swarm);
            let board_status = if any_working || (!any_worker && self.swarm.turn_open) {
                "running"
            } else if !any_alive || self.swarm.coordinator_done {
                "completed"
            } else {
                "waiting"
            };
            let title = if self.swarm.title.is_empty() { "Swarm".to_string() } else { self.swarm.title.clone() };
            let changed = self.swarm.board_emitted_status.as_deref() != Some(board_status)
                || self.swarm.board_emitted_title.as_deref() != Some(title.as_str())
                || self.swarm.board_emitted_posts != self.swarm.board_posts
                || self.swarm.board_emitted_last != self.swarm.last_post
                || self.swarm.board_emitted_goal != self.swarm.goal;
            if changed {
                self.swarm.board_emitted_status = Some(board_status.to_string());
                self.swarm.board_emitted_title = Some(title.clone());
                self.swarm.board_emitted_posts = self.swarm.board_posts;
                self.swarm.board_emitted_last = self.swarm.last_post.clone();
                self.swarm.board_emitted_goal = self.swarm.goal.clone();
                updates.push(TaskEv {
                    id: format!("swarm-board:{session}"),
                    title: Some(title),
                    description: self.swarm.goal.clone(),
                    agent: Some("swarm-board".into()),
                    tools: Some(self.swarm.board_posts),
                    last: self.swarm.last_post.clone(),
                    status: Some(board_status.into()),
                    output_file: Some(board_path.to_string_lossy().into_owned()),
                    ..Default::default()
                });
            }
        }

        for t in updates {
            self.emit(Ev::Task(t));
        }
    }

    /// Reads newly appended lines from each running subagent's `transcript.jsonl` and emits
    /// `Ev::Task` progress or completion updates.
    fn poll_subagents(&mut self) {
        let mut updates: Vec<TaskEv> = Vec::new();
        // What each wrote, for its own transcript.
        let mut said: Vec<Ev> = Vec::new();
        for (id, sub) in &mut self.subagents {
            if sub.done {
                continue;
            }
            let mut say = |ev: Ev| said.push(Ev::Sub { task: id.clone(), ev: Box::new(ev) });
            let Some(path) = sub.log_path.as_deref() else { continue };
            let Ok(mut file) = std::fs::File::open(path) else { continue };
            let Ok(len) = file.metadata().map(|m| m.len()) else { continue };
            if len <= sub.offset {
                continue;
            }
            if file.seek(SeekFrom::Start(sub.offset)).is_err() {
                continue;
            }
            let mut reader = BufReader::new(file);
            let mut line = String::new();
            let mut changed = false;
            let mut model_changed = false;
            let mut terminal: Option<&'static str> = None;
            loop {
                line.clear();
                let Ok(n) = reader.read_line(&mut line) else { break };
                if n == 0 || !line.ends_with('\n') {
                    // Wait for the writer to finish the line before advancing `offset`.
                    break;
                }
                sub.offset += n as u64;
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(m) = v["model"].as_str().filter(|m| !m.is_empty()) {
                    let base = split_effort(m).0.to_string();
                    if sub.model.as_deref() != Some(base.as_str()) {
                        sub.model = Some(base);
                        model_changed = true;
                        changed = true;
                    }
                }
                let step_type = v["type"].as_str().unwrap_or("");
                let status = v["status"].as_str().unwrap_or("");
                match step_type {
                    "PLANNER_RESPONSE" => {
                        let calls = v["tool_calls"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                        let step = sub.offset;
                        if let Some(text) = v["content"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            say(Ev::Text { id: format!("{id}-{step}"), text: text.to_string() });
                        }
                        for (n, tc) in calls.iter().enumerate() {
                            let name = tc["name"].as_str().unwrap_or("");
                            let args = decode_transcript_args(&tc["args"]);
                            if name == "send_message" {
                                if let Some(text) = args["Message"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                                    say(Ev::Text { id: format!("{id}-{step}-{n}"), text: text.to_string() });
                                }
                            } else if !name.is_empty() {
                                let call = format!("{id}-{step}-{n}");
                                say(Ev::ToolStart { id: call.clone(), name: display_name(name, &args), title: title(name, &args), input: Value::Null });
                                sub.open.push(call);
                            }
                        }
                        if !calls.is_empty() {
                            sub.saw_error = false;
                            for tc in calls {
                                let name = tc["name"].as_str().unwrap_or("");
                                if name == "send_message" {
                                    sub.sent_reply = true;
                                    sub.last = Some("Reporting results".into());
                                    changed = true;
                                    continue;
                                }
                                if !name.is_empty() {
                                    let args = decode_transcript_args(&tc["args"]);
                                    sub.tools += 1;
                                    sub.last = Some(format_subagent_tool(name, &args));
                                    changed = true;
                                }
                            }
                        } else if status == "DONE" {
                            if sub.is_swarm {
                                if let Some(c) = v["content"].as_str().map(|c| truncate_line(c, 72)).filter(|s| !s.is_empty()) {
                                    sub.last = Some(c);
                                    changed = true;
                                }
                            } else {
                                terminal = Some("completed");
                                changed = true;
                            }
                        }
                    }
                    "GENERIC" => {
                        if matches!(status, "DONE" | "ERROR") && !sub.open.is_empty() {
                            let output = v["error"].as_str().unwrap_or("").to_string();
                            say(Ev::ToolEnd { id: sub.open.remove(0), ok: status == "DONE", output, diff: None });
                        }
                        if status == "ERROR" {
                            sub.saw_error = true;
                            let err = v["error"].as_str().unwrap_or("");
                            if err.contains("permission check failed") || err.contains("user denied permission") {
                                sub.last = Some("Permission denied".into());
                                if !sub.is_swarm {
                                    terminal = Some("failed");
                                }
                                changed = true;
                            } else if sub.is_swarm && !err.is_empty() {
                                sub.last = Some(truncate_line(err, 72));
                                changed = true;
                            }
                        } else if status == "DONE" {
                            sub.saw_error = false;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = terminal {
                for call in sub.open.drain(..) {
                    say(Ev::ToolEnd { id: call, ok: end == "completed", output: String::new(), diff: None });
                }
            }
            if changed {
                if terminal.is_some() {
                    sub.done = true;
                }
                updates.push(TaskEv {
                    id: id.clone(),
                    agent: Some(sub.agent.clone()),
                    tools: Some(sub.tools),
                    last: sub.last.clone(),
                    status: terminal.map(str::to_string),
                    model: model_changed.then(|| sub.model.clone()).flatten(),
                    ..Default::default()
                });
            }
        }
        for t in updates {
            self.emit(Ev::Task(t));
        }
        for ev in said {
            self.emit(ev);
        }
    }

    /// Reconciles running subagents once a parent turn finishes with a `result` event.
    /// Swarm workers intentionally keep running after the coordinator parks, so only one-shot
    /// `invoke_subagent` workers settle here.
    fn settle_subagents_on_result(&mut self, ok: bool) {
        self.poll_swarm();
        self.poll_subagents();
        let mut updates = Vec::new();
        for (id, sub) in &mut self.subagents {
            if sub.done || sub.is_swarm {
                continue;
            }
            let status = if sub.saw_error || !ok {
                Some("failed")
            } else if sub.sent_reply {
                Some("completed")
            } else {
                None
            };
            if let Some(status) = status {
                sub.done = true;
                updates.push(TaskEv {
                    id: id.clone(),
                    agent: Some(sub.agent.clone()),
                    tools: Some(sub.tools),
                    last: sub.last.clone(),
                    status: Some(status.into()),
                    ..Default::default()
                });
            }
        }
        for t in updates {
            self.emit(Ev::Task(t));
        }
    }

    /// Marks every still-running subagent (and active swarm board) with `status` (e.g. `"stopped"` on interrupt or exit).
    fn finish_subagents(&mut self, status: &str) {
        let mut updates = Vec::new();
        for (id, sub) in &mut self.subagents {
            if sub.done {
                continue;
            }
            sub.done = true;
            sub.status = status.to_string();
            updates.push(TaskEv {
                id: id.clone(),
                agent: Some(sub.agent.clone()),
                tools: Some(sub.tools),
                last: sub.last.clone(),
                status: Some(status.into()),
                ..Default::default()
            });
        }
        if self.swarm.active {
            if let Some(session) = &self.session {
                if self.swarm.board_emitted_status.as_deref() != Some(status) {
                    self.swarm.board_emitted_status = Some(status.to_string());
                    updates.push(TaskEv {
                        id: format!("swarm-board:{session}"),
                        agent: Some("swarm-board".into()),
                        status: Some(status.into()),
                        ..Default::default()
                    });
                }
            }
        }
        for t in updates {
            self.emit(Ev::Task(t));
        }
    }
}

impl Agent for Agy {
    fn name(&self) -> &'static str {
        "Antigravity"
    }

    fn command(&self, opts: &Opts) -> (String, Vec<String>, Vec<(String, String)>) {
        let mut args = crate::accounts::args_for(opts.account.as_deref());
        args.push("acp".into());
        ("agy".into(), args, opts.account_env())
    }

    fn accounts(&self) -> Option<&'static str> {
        Some("agy")
    }

    fn pool(&self, model: &str) -> Option<&'static str> {
        crate::accounts::agy_pool(model)
    }

    /// Legacy specs carry the effort in the model id (`gemini-4-neon-high`).
    fn model(&self, spec: &str) -> (String, Option<String>) {
        let (base, effort) = split_effort(spec);
        (base.to_string(), effort.map(String::from))
    }

    fn effort_option(&self) -> &'static str {
        "thought_level"
    }

    /// Yolo is accept-edits with every other prompt answered here: Antigravity's own `auto`
    /// mode isn't available to every account.
    fn mode_value(&self, mode: Mode) -> &'static str {
        match mode {
            Mode::Ask => "default",
            Mode::AutoEdit | Mode::Yolo => "accept-edits",
            Mode::Plan | Mode::YoloPlan => "plan",
        }
    }

    fn system_meta(&self, system: &str) -> Option<Value> {
        Some(json!({ "antigravity": { "systemPrompt": { "append": system } } }))
    }

    fn tool_name(&self, name: &str, input: &Value) -> String {
        display_name(name, input)
    }

    fn tool_title(&self, name: &str, input: &Value) -> String {
        title(name, input)
    }

    /// "MCP Tool usage_status" under a "winfer · usage_status" card.
    fn hides_title(&self, title: &str) -> bool {
        title.starts_with("MCP Tool ")
    }

    fn todos(&self, name: &str, input: &Value) -> Option<Vec<Todo>> {
        (name == "update_steps").then(|| todos_of(input)).flatten()
    }

    /// winfer's own MCP tools (attached for this session) don't ask.
    fn auto_allow(&self, name: &str, input: &Value) -> bool {
        let server = match name {
            "call_mcp_tool" => input["ServerName"].as_str().unwrap_or(""),
            n => n.strip_prefix("mcp_").and_then(|r| r.split_once('_')).map_or("", |(s, _)| s),
        };
        !server.is_empty() && self.mcp.iter().any(|m| m == server)
    }

    fn path_of<'v>(&self, input: &'v Value) -> Option<&'v str> {
        path_of(input)
    }

    fn prompt_text(&mut self, msg: &UserMsg) -> String {
        self.message_text(msg)
    }

    fn steers(&self) -> bool {
        true
    }

    fn on_cmd(&mut self, _cx: &Ctx, cmd: Cmd) -> Option<Cmd> {
        match cmd {
            Cmd::SetUltracode(on) => self.set_ultracode(on),
            Cmd::Send(_) | Cmd::Steer(_) => {
                self.swarm.turn_open = true;
                return Some(cmd);
            }
            Cmd::SetModel(ref m) => {
                self.model = split_effort(m).0.to_string();
                return Some(cmd);
            }
            Cmd::Undo { .. } => self.emit(Ev::Undone(Err("Antigravity's CLI can't rewind a conversation.".into()))),
            Cmd::StopTask(ref id) if !crate::harness::bg::stop(id) => self.emit(Ev::Notice("Antigravity can't stop that task from here; Esc stops the turn and its sub-agents.".into())),
            Cmd::StopTask(_) => {}
            Cmd::Interrupt | Cmd::Shutdown => {
                self.finish_subagents("stopped");
                return Some(cmd);
            }
            cmd => return Some(cmd),
        }
        None
    }

    fn on_session(&mut self, cx: &Ctx) {
        self.session = cx.session.map(String::from);
        if !cx.model.is_empty() {
            self.model = split_effort(cx.model).0.to_string();
        }
        self.poll_all();
    }

    fn on_tool_end(&mut self, _cx: &Ctx, id: &str, call: &Call, ok: bool, output: &str, update: &Value) {
        match call.name.as_str() {
            "invoke_subagent" | "browser_subagent" => {
                let prompt = ["Prompt", "prompt", "Task"].iter().find_map(|k| call.input[*k].as_str()).map(String::from);
                self.spawning = Some((id.to_string(), prompt));
                self.poll_all();
            }
            "swarm" | "post_message" | "read_board" | "swarm_wait" if ok => {
                if call.name == "swarm" && call.input["action"].as_str() == Some("add") {
                    let raw = update["rawOutput"]["output"].as_str().unwrap_or(output);
                    self.register_swarm_add(id, &call.input, raw);
                }
                self.poll_all();
            }
            _ => {}
        }
    }

    fn on_turn_end(&mut self, _cx: &Ctx, ok: bool) {
        self.swarm.turn_open = false;
        self.settle_subagents_on_result(ok);
        self.spawning = None;
    }

    fn poll_every(&self) -> Option<Duration> {
        if self.has_running_subagents() {
            Some(Duration::from_millis(250))
        } else if self.has_active_swarm() || self.spawning.is_some() {
            Some(Duration::from_millis(1000))
        } else {
            None
        }
    }

    fn poll(&mut self, _cx: &Ctx) {
        self.poll_all();
    }

    fn working(&self) -> bool {
        self.has_running_subagents() || self.has_active_swarm()
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn on_exit(&mut self, _cx: &Ctx) {
        self.finish_subagents("stopped");
    }
}

pub fn run(opts: Opts, rx: Receiver<In>, me: Sender<In>, events: Events) {
    let agent = Agy::new(&opts, events.clone());
    acp::run(agent, opts, rx, me, events);
}

#[cfg(test)]
mod tests {
    #[test]
    fn board_stamps_turn_into_unix_ms_in_order() {
        let a = super::board_time_ms("2026-11-26 12:30:24").unwrap();
        let b = super::board_time_ms("2026-11-26 12:41:21").unwrap();
        assert_eq!(b - a, (10 * 60 + 57) * 1000);
        assert!(super::board_time_ms("not a time").is_none());
        let raw = "{\"seq\":1,\"agent\":\"coordinator\",\"time\":\"2026-11-26 12:30:24\",\"kind\":\"brief\",\"text\":\"@shell You own it\"}\n{\"seq\":2,\"agent\":\"shell\",\"text\":\"  \"}\n{\"seq\":3,";
        let posts = super::board_posts(raw);
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["text"], "@shell You own it");
        assert_eq!(posts[0]["at"], a);
    }

    use super::*;
    use crate::harness::backend::acp::tests::opts;

    #[test]
    fn consolidates_models_and_includes_xhigh() {
        let raw = |id: &str, label: &str| crate::providers::ModelInfo { id: id.into(), label: label.into() };
        let parsed = vec![
            raw("gemini-4-neon-high", "Gemini 4 Neon (High)"),
            raw("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)"),
            raw("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
            raw("gemini-4-neon-low", "Gemini 4 Neon (Low)"),
            raw("gemini-4-argon-medium", "Gemini 4 Argon (Medium)"),
            raw("gemini-4-argon-high", "Gemini 4 Argon (High)"),
            raw("gemini-4-argon-low", "Gemini 4 Argon (Low)"),
            raw("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
            raw("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
        ];
        let out = consolidate(&parsed);
        let specs: Vec<&str> = out.iter().map(|m| m.spec.as_str()).collect();
        assert_eq!(specs, ["agy/gemini-4-neon", "agy/gemini-4-argon", "agy/gemini-pro-orchestrator-neon", "agy/gpt-oss-120b"]);
        assert_eq!(out[0].label, "Gemini 4 Neon");
        assert_eq!(out[0].detail, "Antigravity · medium–big tasks");
        assert_eq!(out[1].detail, "Antigravity · Google");
        assert_eq!(detail("gemini-4-hydrogen"), "Antigravity · fast · small tasks");
        assert_eq!(out[0].efforts, Some(vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()]));
        assert_eq!(out[1].efforts, Some(vec!["low".into(), "medium".into(), "high".into()]));
        assert_eq!(out[2].label, "Orchestrator (Neon)");
        assert_eq!(out[2].efforts, Some(vec![]));
        assert_eq!(out[3].label, "GPT-OSS 120B");
        assert_eq!(out[3].efforts, Some(vec![]));
    }

    fn test_agy(tx: Sender<Ev>, model: &str) -> Agy {
        let mut o = opts(Mode::Ask);
        o.model = model.into();
        let mut b = Agy::new(&o, tx);
        b.brain_dir = None;
        b
    }

    fn client(mode: Mode) -> (acp::Client<Agy>, std::sync::mpsc::Receiver<Ev>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut o = opts(mode);
        o.mcp.insert("winfer".into(), json!({ "command": "/bin/winfer" }));
        o.system = Some("Be brief.".into());
        let mut agent = Agy::new(&o, tx.clone());
        agent.brain_dir = None;
        let mut c = acp::Client::new(agent, &o, tx);
        c.session = Some("conv".into());
        (c, rx)
    }

    fn update(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "conv", "update": update } })
    }

    #[test]
    fn tool_calls_become_cards_with_claude_codes_names() {
        let (mut c, rx) = client(Mode::Yolo);
        c.on_cmd(Cmd::Send(UserMsg { text: "list".into(), ..Default::default() }));
        let prompt = c.outbox.pop().unwrap();
        // The system prompt went in as Antigravity's own, not in front of the message.
        assert_eq!(prompt["params"]["prompt"][0]["text"], "list");
        let input = json!({ "CommandLine": "ls -la", "toolSummary": "List" });
        c.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "run_command", "kind": "execute", "status": "in_progress", "title": "ls -la", "rawInput": input })));
        c.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "name": "run_command", "kind": "execute", "status": "completed",
            "rawOutput": { "output": "Command exited with code 0.", "exit_code": 0 }, "content": [{ "type": "content", "content": { "type": "text", "text": "Command exited with code 0." } }] })));
        c.on_message(&json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 100, "outputTokens": 20, "cachedReadTokens": 50, "thoughtTokens": 15, "totalTokens": 170 } } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "Bash" && title == "ls -la")), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, output, .. } if output == "Command exited with code 0.")));
        let u = evs.iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!((u.input, u.cached, u.output), (150, 50, 20));
        assert!(matches!(evs.last(), Some(Ev::TurnDone)));
    }

    #[test]
    fn sessions_carry_the_system_prompt_and_settings_map_to_antigravitys() {
        let (c, _rx) = client(Mode::Ask);
        assert_eq!(c.agent.system_meta("x").unwrap()["antigravity"]["systemPrompt"]["append"], "x");
        assert_eq!(c.agent.mode_value(Mode::Yolo), "accept-edits");
        assert_eq!(c.agent.mode_value(Mode::YoloPlan), "plan");
        assert_eq!(c.agent.model("gemini-4-neon-xhigh"), ("gemini-4-neon".into(), Some("xhigh".into())));
        assert_eq!(c.agent.effort_option(), "thought_level");
        assert_eq!((c.agent.accounts(), c.agent.pool("gemini-4-neon"), c.agent.pool("claude-opus-5-5")), (Some("agy"), Some("gemini"), Some("other")));
        // An account's folder comes before the subcommand; the default sign-in runs plain.
        let mut o = opts(Mode::Ask);
        assert_eq!(c.agent.command(&o), ("agy".into(), vec!["acp".into()], Vec::new()));
        o.account = Some("agy:command-test".into());
        let (_, args, env) = c.agent.command(&o);
        assert!(args[0].starts_with("--gemini_dir=") && args[0].ends_with("command-test") && args[1] == "acp");
        assert_eq!(env, [("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(), "1".to_string())]);
        assert!(c.agent.auto_allow("call_mcp_tool", &json!({ "ServerName": "winfer", "ToolName": "bg" })));
        assert!(c.agent.auto_allow("mcp_winfer_open_url", &json!({})));
        assert!(!c.agent.auto_allow("call_mcp_tool", &json!({ "ServerName": "github" })));
    }

    #[test]
    fn update_steps_becomes_the_plan() {
        let (mut c, rx) = client(Mode::Yolo);
        let steps = json!({ "steps": [
            { "status": "done", "title": "Alpha" }, { "status": "in_progress", "title": "Beta" },
            { "status": "skipped", "title": "Gamma" }, { "status": "failed", "title": "Delta" },
            { "status": "pending", "title": "Epsilon" } ] });
        c.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "u1", "name": "update_steps", "kind": "other", "status": "in_progress", "rawInput": steps })));
        c.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "u1", "name": "update_steps", "kind": "other", "status": "completed", "rawInput": steps })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        let plans: Vec<&Vec<Todo>> = evs.iter().filter_map(|e| match e { Ev::Todos(t) => Some(t), _ => None }).collect();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].iter().map(|t| t.content.as_str()).collect::<Vec<_>>(), ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"]);
        assert_eq!(plans[0].iter().map(|t| t.status.as_str()).collect::<Vec<_>>(), ["completed", "in_progress", "skipped", "failed", "pending"]);
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "Todos" && title == "update plan")));
    }

    #[test]
    fn an_edit_shows_its_diff() {
        let dir = std::env::temp_dir().join(format!("winfer-agy-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello.txt");
        std::fs::write(&file, "hi\n").unwrap();
        let (mut c, rx) = client(Mode::Yolo);
        let input = json!({ "Path": file.to_string_lossy(), "Target": "hi", "Replacement": "hello" });
        c.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "e1", "name": "edit_file", "kind": "edit", "status": "in_progress", "rawInput": input })));
        std::fs::write(&file, "hello\n").unwrap();
        c.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "e1", "name": "edit_file", "kind": "edit", "status": "completed", "rawInput": input })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, .. } if name == "Edit")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, diff: Some(d), .. } if d.contains("-hi") && d.contains("+hello"))), "{evs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invoked_subagents_are_found_in_the_brain_and_followed() {
        let brain = std::env::temp_dir().join(format!("winfer-agy-subs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brain);
        let subs = brain.join("conv/.system_generated/subagents");
        let log = brain.join("sub-1/.system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(&subs).unwrap();
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut b = test_agy(tx, "gemini-4-neon");
        b.brain_dir = Some(brain.clone());
        b.session = Some("conv".into());
        std::fs::write(subs.join("sub-1.json"), json!({ "conversationId": "sub-1", "subagentDescriptor": { "typeName": "self", "role": "Directory Lister" }, "state": "SUBAGENT_STATE_ALIVE" }).to_string()).unwrap();
        let mut call = Call::default();
        call.name = "invoke_subagent".into();
        let (etx, _erx) = std::sync::mpsc::channel();
        let cx = Ctx { events: &etx, session: Some("conv"), model: "gemini-4-neon" };
        b.on_tool_end(&cx, "call_9", &call, true, "", &json!({}));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "sub-1" && t.tool_id.as_deref() == Some("call_9") && t.title.as_deref() == Some("Directory Lister") && t.status.as_deref() == Some("running"))), "{evs:?}");
        assert!(b.working() && b.poll_every().is_some());

        std::fs::write(&log, concat!(
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"list_dir","args":{"DirectoryPath":"\"/repo\""}}]}"#, "\n",
            r#"{"step_index":2,"type":"GENERIC","status":"DONE"}"#, "\n",
            r#"{"step_index":3,"type":"PLANNER_RESPONSE","status":"DONE","content":"Only . and .."}"#, "\n",
        )).unwrap();
        b.poll(&cx);
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Sub { task, ev } if task == "sub-1" && matches!(&**ev, Ev::ToolStart { name, .. } if name == "List"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "sub-1" && t.status.as_deref() == Some("completed"))), "{evs:?}");
        assert!(!b.working());
        let _ = std::fs::remove_dir_all(&brain);
    }

    #[test]
    fn subagent_permission_denial_marks_task_failed() {
        let brain = std::env::temp_dir().join(format!("winfer-agy-sub-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brain);
        let subs = brain.join("conv/.system_generated/subagents");
        let log = brain.join("sub-err/.system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(&subs).unwrap();
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut b = test_agy(tx, "gemini-4-neon");
        b.brain_dir = Some(brain.clone());
        b.session = Some("conv".into());
        std::fs::write(subs.join("sub-err.json"), json!({ "conversationId": "sub-err", "subagentDescriptor": { "typeName": "research", "role": "Backend Explorer" } }).to_string()).unwrap();
        b.scan_subagents();
        let _ = rx.try_iter().count();
        std::fs::write(
            &log,
            r#"{"step_index":2,"type":"GENERIC","status":"ERROR","error":"permission check failed for unsandboxed \"ls\": user denied permission to run command"}"#.to_string() + "\n",
        ).unwrap();
        b.poll_subagents();
        assert!(!b.has_running_subagents());
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::Task(t) if t.id == "sub-err" && t.status.as_deref() == Some("failed") && t.last.as_deref() == Some("Permission denied")), "{evs:?}");
        let _ = std::fs::remove_dir_all(&brain);
    }

    #[test]
    fn ultracode_invokes_swarm_once_and_notifies_on_exit() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut b = test_agy(tx, "gemini-4-neon");
        let msg = |text: &str| UserMsg { text: text.into(), images: Vec::new(), skill: None };
        b.set_ultracode(true);
        assert_eq!(b.message_text(&msg("refactor parser")), "/swarm refactor parser");
        // While Ultracode stays on, `/swarm` isn't expanded again.
        assert_eq!(b.message_text(&msg("check tests too")), "check tests too");
        // Turning it off sends a one-shot exit note.
        b.set_ultracode(false);
        let text = b.message_text(&msg("quick question"));
        assert!(text.contains(SWARM_EXIT_NOTE) && text.ends_with("quick question"), "{text}");
        assert_eq!(b.message_text(&msg("another question")), "another question");
        // Re-enabling it doesn't double a `/swarm` the user typed.
        b.set_ultracode(true);
        assert_eq!(b.message_text(&msg("/swarm ship it")), "/swarm ship it");
        let skill = UserMsg { text: "tidy".into(), images: Vec::new(), skill: Some("review".into()) };
        assert_eq!(b.message_text(&skill), "/review tidy");
    }

    #[test]
    fn swarm_tracks_workers_plan_board_and_transcripts_across_turns() {
        let brain = std::env::temp_dir().join(format!("winfer-agy-swarm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brain);
        let session = "coord-1";
        let swarm_dir = brain.join(session).join(".system_generated/swarm");
        let w1_log = brain.join("w1-conv").join(".system_generated/logs/transcript.jsonl");
        let w2_log = brain.join("w2-conv").join(".system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(&swarm_dir).unwrap();
        std::fs::create_dir_all(w1_log.parent().unwrap()).unwrap();
        std::fs::create_dir_all(w2_log.parent().unwrap()).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let mut b = test_agy(tx, "gemini-4-neon");
        b.brain_dir = Some(brain.clone());
        b.session = Some(session.into());

        // Coordinator adds worker `shell-architect` via `swarm` tool.
        let add_out = json!({
            "status": "added",
            "name": "shell-architect",
            "model": "gemini-4-neon-high",
            "conversation_id": "w1-conv",
            "note": "ok"
        }).to_string();
        let mut call = Call::default();
        call.name = "swarm".into();
        call.input = json!({ "action": "add", "name": "shell-architect", "brief": "Scaffold OS shell" });
        let (etx, _erx) = std::sync::mpsc::channel();
        let cx = Ctx { events: &etx, session: Some(session), model: "gemini-4-neon" };
        b.on_tool_end(&cx, "s8", &call, true, &add_out, &json!({}));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "w1-conv" && t.agent.as_deref() == Some("shell-architect") && t.status.as_deref() == Some("running") && t.output_file.is_some())), "{evs:?}");
        assert!(b.has_running_subagents());
        assert!(b.has_active_swarm());

        // Coordinator parks (`result`), workers stay active.
        b.settle_subagents_on_result(true);
        let _ = rx.try_iter().count();
        assert!(b.has_running_subagents(), "swarm workers keep running after coordinator parks");

        // On-disk swarm state arrives: plan.json, members.json (including nested helper w2), board.jsonl, and worker transcript.
        std::fs::write(
            swarm_dir.join("plan.json"),
            json!({
                "goal": { "title": "Build Web OS" },
                "tasks": {
                    "shell-architect": "Scaffold shell and VFS",
                    "verifier": "Run build and browser QA"
                }
            }).to_string(),
        ).unwrap();
        std::fs::write(
            swarm_dir.join("members.json"),
            json!({
                "title": "Windows 10 Web OS",
                "members": {
                    "coordinator": { "conversation_id": session, "role": "coordinator", "phase": "RUNNING", "wake_mode": "mentions", "killed": false, "model": "gemini-4-neon-high" },
                    "shell-architect": { "conversation_id": "w1-conv", "role": "worker", "phase": "RUNNING", "wake_mode": "working", "killed": false, "model": "gemini-4-neon-high" },
                    "verifier": { "conversation_id": "w2-conv", "role": "worker", "phase": "RUNNING", "wake_mode": "mentions", "killed": false, "model": "gemini-4-argon-medium" }
                }
            }).to_string(),
        ).unwrap();
        std::fs::write(
            swarm_dir.join("board.jsonl"),
            concat!(
                r#"{"seq":1,"agent":"coordinator","kind":"brief","text":"@shell-architect Scaffold OS shell","time":"2026-11-26 11:46:38"}"#, "\n",
                r#"{"seq":2,"agent":"shell-architect","text":"@verifier [contracts-ready] VFS ready","time":"2026-11-26 11:47:10"}"#, "\n",
            ),
        ).unwrap();
        std::fs::write(
            &w1_log,
            concat!(
                r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","model":"gemini-4-neon-high","tool_calls":[{"name":"write_file","args":{"Path":"\"/repo/src/os.ts\""}}]}"#, "\n",
            ),
        ).unwrap();

        b.poll_swarm();
        b.poll_subagents();
        let evs: Vec<Ev> = rx.try_iter().collect();
        // Plan summary applied to w1, nested worker w2 discovered as `waiting`, board task emitted, w1 transcript tailed.
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "w1-conv" && t.description.as_deref() == Some("Scaffold shell and VFS"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "w2-conv" && t.agent.as_deref() == Some("verifier") && t.status.as_deref() == Some("waiting") && t.model.as_deref() == Some("gemini-4-argon"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.agent.as_deref() == Some("swarm-board") && t.title.as_deref() == Some("Windows 10 Web OS") && t.tools == Some(2) && t.status.as_deref() == Some("running"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "w1-conv" && t.tools == Some(1) && t.last.as_deref() == Some("Write /repo/src/os.ts"))), "{evs:?}");

        // Worker posts `[done]` and transitions to `mentions` -> marked `completed`.
        use std::io::Write;
        let mut bf = std::fs::OpenOptions::new().append(true).open(swarm_dir.join("board.jsonl")).unwrap();
        writeln!(bf, r#"{{"seq":3,"agent":"shell-architect","text":"@coordinator [done] Shell complete","time":"2026-11-26 11:48:00"}}"#).unwrap();
        drop(bf);
        std::fs::write(
            swarm_dir.join("members.json"),
            json!({
                "title": "Windows 10 Web OS",
                "members": {
                    "coordinator": { "conversation_id": session, "role": "coordinator", "phase": "RUNNING", "wake_mode": "mentions", "killed": false, "model": "gemini-4-neon-high" },
                    "shell-architect": { "conversation_id": "w1-conv", "role": "worker", "phase": "RUNNING", "wake_mode": "mentions", "killed": false, "model": "gemini-4-neon-high" },
                    "verifier": { "conversation_id": "w2-conv", "role": "worker", "phase": "RUNNING", "wake_mode": "mentions", "killed": true, "model": "gemini-4-argon-medium" }
                }
            }).to_string(),
        ).unwrap();
        b.poll_swarm();
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "w1-conv" && t.status.as_deref() == Some("completed"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "w2-conv" && t.status.as_deref() == Some("stopped"))), "{evs:?}");

        // Formatted board and transcript logs are human-readable.
        let board_text = format_board_log(&std::fs::read_to_string(swarm_dir.join("board.jsonl")).unwrap());
        assert!(board_text.contains("#1 coordinator [brief] · 11:46:38") && board_text.contains("#3 shell-architect · 11:48:00"), "{board_text}");
        let tr_text = format_transcript_log(&std::fs::read_to_string(&w1_log).unwrap());
        assert!(tr_text.contains("• Write /repo/src/os.ts"), "{tr_text}");
        // The board also parses into posts for the timeline, each stamped in Unix ms.
        let posts = board_posts(&std::fs::read_to_string(swarm_dir.join("board.jsonl")).unwrap());
        assert_eq!(posts[0]["seq"], 1);
        assert_eq!(posts[0]["kind"], "brief");
        assert_eq!(posts[0]["time"], "11:46:38");
        assert!(posts[0]["at"].as_i64().is_some_and(|ms| ms > 1_700_000_000_000), "{posts:?}");
        assert_eq!(posts[2]["agent"], "shell-architect");

        let _ = std::fs::remove_dir_all(&brain);
    }

    #[test]
    fn a_new_swarm_board_runs_until_the_turn_ends() {
        let brain = std::env::temp_dir().join(format!("winfer-agy-board-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brain);
        let dir = brain.join("coord").join(".system_generated/swarm");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("members.json"), r#"{"title":"Two files","members":{}}"#).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut b = test_agy(tx, "gemini-4-neon");
        b.brain_dir = Some(brain.clone());
        b.session = Some("coord".into());
        let (etx, _erx) = std::sync::mpsc::channel();
        let cx = Ctx { events: &etx, session: Some("coord"), model: "gemini-4-neon" };
        b.on_cmd(&cx, Cmd::Send(Default::default()));
        b.poll_swarm();
        let board = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Task(t) = e { t.status } else { None }).last();
        // Titled, no worker yet: the coordinator is still setting it up.
        assert_eq!(board(&rx).as_deref(), Some("running"));
        b.on_turn_end(&cx, true);
        assert_eq!(board(&rx).as_deref(), Some("completed"));
        let _ = std::fs::remove_dir_all(&brain);
    }

    #[test]
    fn swarm_tool_cards_format_cleanly() {
        assert_eq!(display_name("swarm", &json!({})), "Swarm");
        assert_eq!(title("swarm", &json!({ "action": "add", "name": "parser", "brief": "own parser" })), "add parser");
        assert_eq!(title("swarm", &json!({ "action": "add", "name": "worker", "tasks": ["a", "b"] })), "add worker (2 tasks)");
        assert_eq!(title("swarm", &json!({ "action": "title", "title": "Parser rewrite" })), "title: Parser rewrite");
        assert_eq!(title("swarm", &json!({ "action": "status" })), "status");
        assert_eq!(display_name("post_message", &json!({})), "Swarm post");
        assert_eq!(title("post_message", &json!({ "channel": "ui", "text": "@worker check diff\nline2" })), "#ui @worker check diff");
        assert_eq!(display_name("read_board", &json!({})), "Swarm board");
        assert_eq!(title("read_board", &json!({ "since": 4 })), "since #4");
        assert_eq!(display_name("swarm_wait", &json!({})), "Swarm wait");
        assert_eq!(title("swarm_wait", &json!({ "since": 7 })), "waiting after #7");
    }


    #[test]
    fn file_uri_decodes_spaces() {
        assert_eq!(
            file_uri_to_path("file:///Volumes/(DGD)%20Dane%20Game%20Drive/transcript.jsonl"),
            Some(PathBuf::from("/Volumes/(DGD) Dane Game Drive/transcript.jsonl")),
        );
    }

    #[test]
    fn mcp_tool_cards_format_cleanly() {
        let lazy = json!({ "ServerName": "winfer", "ToolName": "bg", "Arguments": { "action": "list" } });
        assert_eq!(display_name("call_mcp_tool", &lazy), "winfer · bg");
        assert_eq!(title("call_mcp_tool", &lazy), "list");
        let calc = json!({ "ServerName": "calc", "ToolName": "secret_add", "Arguments": { "a": 2, "b": 3 } });
        assert_eq!(title("call_mcp_tool", &calc), "a: 2, b: 3");
        assert!(test_agy(std::sync::mpsc::channel().0, "").hides_title("MCP Tool usage_status"));
        assert_eq!(display_name("mcp_winfer_open_url", &json!({ "url": "http://localhost:1420" })), "winfer · open_url");
    }

}
