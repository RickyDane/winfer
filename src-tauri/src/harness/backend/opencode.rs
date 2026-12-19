//! OpenCode bridge: `opencode acp`, OpenCode's Agent Client Protocol server, through winfer's
//! ACP client ([`super::acp`]). Model, effort and the plan agent are the session's config options;
//! the `task` tool's subagents become tasks.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};

use super::acp::{self, Agent, Call, Ctx};
use super::{In, LineProcess, Opts};
use crate::harness::event::{Ev, Events, Mode, ModelInfo, TaskEv};
use crate::harness::tools::short_path;

/// The models `opencode` offers, as `opencode/<provider>/<model>` specs; empty when it isn't installed.
pub fn models() -> Vec<ModelInfo> {
    if crate::env::find_command("opencode").is_none() {
        return Vec::new();
    }
    let (tx, rx) = channel();
    let Ok(_proc) = LineProcess::spawn("opencode", &["models".to_string()], &[], &std::env::temp_dir(), tx) else {
        return Vec::new();
    };
    let mut out = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(In::Line(line)) => {
                out.push_str(&line);
                out.push('\n');
            }
            Ok(In::Closed) => break,
            _ => return Vec::new(),
        }
    }
    crate::providers::parse_models(&out)
        .into_iter()
        .filter_map(|m| {
            let (provider, model) = m.id.split_once('/')?;
            Some(ModelInfo { spec: format!("opencode/{}", m.id), label: label(model), detail: format!("OpenCode · {provider}"), efforts: efforts(provider, model) })
        })
        .collect()
}

/// OpenCode's default effort variants per provider (`packages/core/src/variant.ts`); models.dev
/// can narrow them, so they are a best guess. Minimal isn't listed: it goes to OpenCode as low.
fn efforts(provider: &str, model: &str) -> Option<Vec<String>> {
    let list: &[&str] = match provider {
        "anthropic" if model.contains("4-6") || model.contains("4.6") => &["low", "medium", "high", "max"],
        "anthropic" if ["fable", "mythos"].iter().any(|f| model.contains(f)) => &["low", "medium", "high", "xhigh", "max"],
        "anthropic" => &["none", "low", "medium", "high", "xhigh", "max"],
        "openai" => &["none", "low", "medium", "high", "xhigh"],
        "google" => &["low", "medium", "high"],
        _ => return None,
    };
    Some(list.iter().map(|s| s.to_string()).collect())
}

/// A readable name for a model id: `gpt-5.6-luna-fast` → "GPT-5.6 Luna Fast".
fn label(id: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for word in id.split(['-', '_']).filter(|w| !w.is_empty()) {
        let numeric = word.starts_with(|c: char| c.is_ascii_digit());
        let acronym = ["gpt", "glm", "vl", "ai", "oss", "llm"].contains(&word);
        let w = if acronym || (numeric && word.len() <= 5) {
            word.to_ascii_uppercase()
        } else {
            let mut c = word.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        };
        // "GPT-5.6", not "GPT 5.6".
        match words.last_mut() {
            Some(last) if numeric && last.chars().all(|c| c.is_ascii_uppercase()) && last.len() <= 3 => {
                last.push('-');
                last.push_str(&w);
            }
            _ => words.push(w),
        }
    }
    words.join(" ")
}

/// Every edit, command and fetch asks, so the bridge can decide per mode (and follow mode
/// changes mid-session); OpenCode's defaults allow them all. Added to the user's own
/// `OPENCODE_CONFIG_CONTENT`, if set.
fn config_env(existing: Option<&str>) -> String {
    let mut config = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if !config["permission"].is_object() {
        config["permission"] = json!({});
    }
    for tool in ["edit", "bash", "webfetch"] {
        config["permission"][tool] = json!("ask");
    }
    config.to_string()
}

/// OpenCode as an ACP [`Agent`]: `opencode acp`.
pub struct OpenCode;

impl Agent for OpenCode {
    fn name(&self) -> &'static str {
        "OpenCode"
    }

    fn command(&self, _opts: &Opts) -> (String, Vec<String>, Vec<(String, String)>) {
        let config = config_env(std::env::var("OPENCODE_CONFIG_CONTENT").ok().as_deref());
        ("opencode".into(), vec!["acp".into()], vec![("OPENCODE_CONFIG_CONTENT".into(), config)])
    }

    fn mode_value(&self, mode: Mode) -> &'static str {
        if mode.plans() { "plan" } else { "build" }
    }

    fn tool_title(&self, name: &str, input: &Value) -> String {
        title(name, input)
    }

    /// The `task` tool is a subagent. OpenCode sends nothing from its session, so what's known
    /// of it is what it was asked and, at the end, its report.
    fn on_tool(&mut self, cx: &Ctx, id: &str, call: &mut Call) {
        if call.name != "task" || call.subagent {
            return;
        }
        let Some(agent) = call.input["subagent_type"].as_str() else { return };
        call.subagent = true;
        let text = |key: &str| call.input[key].as_str().map(str::to_string);
        cx.emit(Ev::Task(TaskEv {
            id: id.to_string(),
            tool_id: Some(id.to_string()),
            title: text("description"),
            description: text("description"),
            agent: Some(agent.to_string()),
            prompt: text("prompt"),
            status: Some("running".into()),
            ..Default::default()
        }));
    }

    fn on_tool_end(&mut self, cx: &Ctx, id: &str, call: &Call, ok: bool, output: &str, update: &Value) {
        if !call.subagent {
            return;
        }
        let report = task_report(output);
        if !report.is_empty() {
            cx.emit(Ev::Sub { task: id.to_string(), ev: Box::new(Ev::Text { id: format!("{id}-report"), text: report.to_string() }) });
        }
        let model = &update["rawOutput"]["metadata"]["model"];
        let model = model["providerID"].as_str().zip(model["modelID"].as_str()).map(|(p, m)| format!("{p}/{m}"));
        cx.emit(Ev::Task(TaskEv { id: id.to_string(), status: Some(if ok { "done" } else { "failed" }.into()), model, ..Default::default() }));
    }
}

pub fn run(opts: Opts, rx: Receiver<In>, me: Sender<In>, events: Events) {
    acp::run(OpenCode, opts, rx, me, events);
}

/// A `task` result without the wrapping OpenCode puts around the subagent's report.
fn task_report(output: &str) -> &str {
    output.split_once("<task_result>").map_or(output, |(_, rest)| rest.rsplit_once("</task_result>").map_or(rest, |(report, _)| report)).trim()
}

/// A one-line summary of an OpenCode tool call for its card.
pub fn title(name: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    let path = || short_path(&input["path"].as_str().or(input["filePath"].as_str()).unwrap_or("").to_string());
    let t = match name {
        "shell" | "bash" => s("command"),
        "read" | "write" | "edit" | "multiedit" | "list" => path(),
        "grep" => format!("{} {}", s("pattern"), path()).trim_end().to_string(),
        "glob" => s("pattern"),
        "webfetch" => s("url"),
        "websearch" | "codesearch" => s("query"),
        "task" => s("description"),
        "skill" => s("name"),
        "todowrite" | "todoread" => "update todos".into(),
        "apply_patch" | "patch" => s("patchText")
            .lines()
            .filter_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|p| l.strip_prefix(p)))
            .map(short_path)
            .collect::<Vec<_>>()
            .join(", "),
        n if n.contains("winfer") && n.ends_with("bg") => crate::harness::tools::title("bg", input),
        _ => input.as_object().and_then(|o| o.values().find_map(|v| v.as_str().map(str::to_string))).unwrap_or_default(),
    };
    t.lines().next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::event::{Cmd, Compacted, Compaction, Decision, UserMsg};

    fn bridge(mode: Mode) -> (acp::Client<OpenCode>, Receiver<Ev>) {
        let (tx, rx) = channel();
        let opts = Opts {
            cwd: "/tmp".into(),
            model: "opencode/big-pickle".into(),
            effort: None,
            ultracode: false,
            mode,
            resume: None,
            system: Some("Be brief.".into()),
            mcp: Default::default(),
            allowed_commands: vec!["ls".into()],
            trim_at: 0,
            compact_at: 0,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        let mut b = acp::Client::new(OpenCode, &opts, tx);
        b.session = Some("ses_1".into());
        (b, rx)
    }

    fn update(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "ses_1", "update": update } })
    }

    #[test]
    fn a_task_call_is_a_subagent_with_its_prompt_and_report() {
        let (mut b, rx) = bridge(Mode::Yolo);
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "task", "kind": "think", "status": "pending", "rawInput": {} })));
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Task(_))), "not before it says which agent");
        let input = json!({ "description": "Read notes", "prompt": "Read notes.txt", "subagent_type": "general" });
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress", "rawInput": input })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.agent.as_deref() == Some("general") && t.prompt.as_deref() == Some("Read notes.txt") && t.status.as_deref() == Some("running"))), "{evs:?}");
        let result = "<task id=\"ses_2\" state=\"completed\">\n<task_result>\nhello\n</task_result>\n</task>";
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": result } }],
            "rawOutput": { "metadata": { "model": { "providerID": "opencode", "modelID": "big-pickle" } } } })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Sub { task, ev } if task == "t1" && matches!(&**ev, Ev::Text { text, .. } if text == "hello"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.status.as_deref() == Some("done") && t.model.as_deref() == Some("opencode/big-pickle"))), "{evs:?}");
    }

    #[test]
    fn labels_model_ids() {
        assert_eq!(label("gpt-5.6-luna-fast"), "GPT-5.6 Luna Fast");
        assert_eq!(label("big-pickle"), "Big Pickle");
        assert_eq!(label("glm-5.3-flash-free"), "GLM-5.3 Flash Free");
    }

    #[test]
    fn asks_for_permission_unless_the_mode_allows() {
        let (mut b, rx) = bridge(Mode::Ask);
        let req = json!({ "jsonrpc": "2.0", "id": 0, "method": "session/request_permission", "params": { "sessionId": "ses_1",
            "toolCall": { "toolCallId": "c1", "name": "write", "kind": "edit", "rawInput": { "path": "/tmp/x.txt", "content": "hi" },
                "content": [{ "type": "diff", "path": "/tmp/x.txt", "oldText": null, "newText": "hi\n" }] },
            "options": [{ "optionId": "once", "kind": "allow_once" }, { "optionId": "always", "kind": "allow_always" }, { "optionId": "reject", "kind": "reject_once" }] } });
        b.on_message(&req);
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::ToolStart { name, .. } if name == "write"));
        let Some(Ev::Approval(a)) = evs.get(1) else { panic!("{evs:?}") };
        assert!(a.diff.as_deref().is_some_and(|d| d.contains("+hi")));
        b.on_cmd(Cmd::Approve(a.id.clone(), Decision::Deny));
        assert_eq!(b.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "reject");

        let (mut b, rx) = bridge(Mode::AutoEdit);
        b.on_message(&req);
        assert_eq!(b.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "once");
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Approval(_))));
    }

    #[test]
    fn a_compaction_is_followed_in_both_shapes() {
        let (mut b, rx) = bridge(Mode::Yolo);
        let part = |text: &str| json!({ "type": "text", "text": text });
        b.on_message(&update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress" })));
        b.on_message(&update(json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": part("The go") })));
        b.on_message(&update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "completed", "summary": [part("The "), part("goal")] })));
        b.on_message(&update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c2", "status": "cancelled" })));
        b.on_message(&update(json!({ "sessionUpdate": "session_info_update", "_meta": { "opencode/compaction": { "status": "started" } } })));
        b.on_message(&update(json!({ "sessionUpdate": "session_info_update", "_meta": { "opencode/compaction": { "status": "failed", "error": { "message": "Overloaded" } } } })));
        b.on_message(&update(json!({ "sessionUpdate": "session_info_update", "title": "Renamed" })));
        let said: Vec<Compaction> = rx.try_iter().filter_map(|e| if let Ev::Compaction(c) = e { Some(c) } else { None }).collect();
        assert_eq!(said, [
            Compaction::Started,
            Compaction::Delta("The go".into()),
            Compaction::Summary("The goal".into()),
            Compaction::Done(Compacted::default()),
            Compaction::Failed(None),
            Compaction::Started,
            Compaction::Failed(Some("Overloaded".into())),
        ]);
    }

    #[test]
    fn maps_a_turn() {
        let (mut b, rx) = bridge(Mode::Yolo);
        b.on_cmd(Cmd::Send(UserMsg { text: "hello".into(), ..Default::default() }));
        let prompt = b.outbox.pop().unwrap();
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Be brief.\n\nhello");
        b.on_message(&update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": "pong" } })));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "shell", "kind": "execute", "status": "pending", "rawInput": {} })));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress", "rawInput": { "command": "ls" } })));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "a.txt\n" } }] })));
        b.on_message(&update(json!({ "sessionUpdate": "usage_update", "used": 100, "size": 1000, "cost": { "amount": 0.5 } })));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 4, "cachedReadTokens": 90 } } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::TurnStart));
        assert!(evs.iter().any(|e| matches!(e, Ev::TextDelta { text, .. } if text == "pong")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { id, name, title, .. } if id == "c1" && name == "shell" && title.is_empty())));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { id, title, .. } if id == "c1" && title == "ls")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, output, .. } if output == "a.txt\n")));
        assert!(evs.iter().any(|e| matches!(e, Ev::Usage(u) if u.input == 100 && u.cached == 90 && u.context == 100 && u.window == 1000)));
        assert!(matches!(evs.last(), Some(Ev::TurnDone)));
        assert!(!b.busy);
    }

    #[test]
    fn mcp_servers_become_acp_servers() {
        let mut servers = serde_json::Map::new();
        servers.insert("winfer".into(), json!({ "command": "/bin/winfer", "args": ["mcp-stdio"], "env": { "A": "1" } }));
        let acp = acp::mcp_servers(&servers);
        assert_eq!(acp[0], json!({ "name": "winfer", "command": "/bin/winfer", "args": ["mcp-stdio"], "env": [{ "name": "A", "value": "1" }] }));
    }

    #[test]
    fn permissions_ask_on_top_of_the_users_config() {
        let config: Value = serde_json::from_str(&config_env(Some(r#"{"theme":"dark","permission":{"read":"allow"}}"#))).unwrap();
        assert_eq!(config["theme"], "dark");
        assert_eq!(config["permission"], json!({ "read": "allow", "edit": "ask", "bash": "ask", "webfetch": "ask" }));
    }

    #[test]
    fn active_window_counts_thoughts_and_pauses_for_tools_and_approvals() {
        let (mut b, rx) = bridge(Mode::Ask);
        b.on_cmd(Cmd::Send(UserMsg { text: "check".into(), ..Default::default() }));
        let prompt = b.outbox.pop().unwrap();
        // Main-session thoughts feed `streamed()` (not `streamed_sub()`).
        b.on_message(&update(json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": "t".repeat(120) } })));
        std::thread::sleep(std::time::Duration::from_millis(120));
        b.on_message(&update(json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": "u".repeat(120) } })));
        let live = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(live.turn_streamed, 30, "thought chunks count toward main-agent turn_streamed (excluding chunk 1)");
        assert!(live.turn_active_ms >= 100, "live turn_active_ms reported: {}", live.turn_active_ms);

        // Permission prompt + tool execution pause the active window.
        let req = json!({ "jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": { "sessionId": "ses_1",
            "toolCall": { "toolCallId": "c1", "name": "shell", "kind": "execute", "rawInput": { "command": "pwd" } },
            "options": [{ "optionId": "once", "kind": "allow_once" }] } });
        b.on_message(&req);
        std::thread::sleep(std::time::Duration::from_millis(90));
        b.on_cmd(Cmd::Approve("p9".into(), Decision::Allow));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress", "content": [] })));
        std::thread::sleep(std::time::Duration::from_millis(90));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [] })));
        std::thread::sleep(std::time::Duration::from_millis(50));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 100, "outputTokens": 180, "cachedReadTokens": 0 } } }));
        let done = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(done.turn_streamed, 180);
        assert!(done.turn_active_ms >= 150, "expected >=150ms active window, got {}ms", done.turn_active_ms);
        assert!(done.turn_active_ms < 300, "approval+tool pause (180ms) must be excluded, got {}ms", done.turn_active_ms);
    }

    #[test]
    fn pending_tool_keeps_window_open_and_aborted_turn_clears_calls() {
        let (mut b, rx) = bridge(Mode::Yolo);
        // Turn 1: a `pending` tool call (model still streaming args) is abandoned when the turn ends early.
        b.on_cmd(Cmd::Send(UserMsg { text: "edit big file".into(), ..Default::default() }));
        let p1 = b.outbox.pop().unwrap();
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c_stale", "name": "write", "kind": "edit", "status": "pending", "rawInput": {} })));
        std::thread::sleep(std::time::Duration::from_millis(80));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": p1["id"], "result": { "stopReason": "cancelled", "usage": { "inputTokens": 50, "outputTokens": 120, "cachedReadTokens": 0 } } }));
        let u1 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u1.turn_streamed, 120);
        assert!(u1.turn_active_ms >= 65, "pending tool arg streaming must count toward window_active, got {}ms", u1.turn_active_ms);
        assert!(b.calls.is_empty(), "aborted turn must clear unfinished tool calls");

        // Turn 2: tool execution pauses and resumes cleanly (not blocked by Turn 1's stale call).
        b.on_cmd(Cmd::Send(UserMsg { text: "next".into(), ..Default::default() }));
        let p2 = b.outbox.pop().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(40));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c2", "name": "shell", "kind": "execute", "status": "pending", "rawInput": {} })));
        std::thread::sleep(std::time::Duration::from_millis(40));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "in_progress", "rawInput": { "command": "ls" } })));
        std::thread::sleep(std::time::Duration::from_millis(120));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "completed", "content": [] })));
        std::thread::sleep(std::time::Duration::from_millis(60));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": p2["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 20, "outputTokens": 100, "cachedReadTokens": 0 } } }));
        let u2 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u2.turn_streamed, 100);
        assert_eq!(u2.turn_input, 20);
        assert!(u2.turn_active_ms >= 120, "Turn 2 active window (40+40+60ms) must resume after tool, got {}ms", u2.turn_active_ms);
        assert!(u2.turn_active_ms < 230, "Turn 2 in_progress tool (120ms) must be excluded, got {}ms", u2.turn_active_ms);
    }

    #[test]
    fn thought_tokens_count_toward_final_tps_without_double_counting() {
        let (mut b, rx) = bridge(Mode::Yolo);
        // Turn 1: OpenCode ACP reports thoughtTokens separately from outputTokens (totalTokens = sum).
        b.on_cmd(Cmd::Send(UserMsg { text: "think".into(), ..Default::default() }));
        let p1 = b.outbox.pop().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        b.on_message(&json!({
            "jsonrpc": "2.0",
            "id": p1["id"],
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 100,
                    "cachedReadTokens": 50,
                    "outputTokens": 80,
                    "thoughtTokens": 300,
                    "totalTokens": 530
                }
            }
        }));
        let u1 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u1.turn, 380);
        assert_eq!(u1.turn_streamed, 380);
        assert!(u1.turn_active_ms >= 50);

        // Turn 2: ACP server that already rolled thoughtTokens into outputTokens must not double-count.
        b.on_cmd(Cmd::Send(UserMsg { text: "again".into(), ..Default::default() }));
        let p2 = b.outbox.pop().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        b.on_message(&json!({
            "jsonrpc": "2.0",
            "id": p2["id"],
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 100,
                    "outputTokens": 380,
                    "thoughtTokens": 300,
                    "totalTokens": 480
                }
            }
        }));
        let u2 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u2.turn, 380);
        assert_eq!(u2.turn_streamed, 380);
    }
}
