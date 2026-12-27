//! The one-line summary of a tool call. Backends title a call with its first string argument,
//! which for MCP tools is often just an id ("1"); this is applied when a call is drawn, so saved
//! chats read properly too.

use serde_json::Value;

/// Arguments that say what a call is about, best first.
const DESCRIPTIVE: &[&str] = &["title", "goal", "name", "summary", "description", "text", "message", "query", "path", "url", "prompt", "reason"];

/// What to show next to a tool's name. `title` is the backend's own summary; empty means the
/// name alone says enough.
pub fn display_title(name: &str, input: &Value, title: &str) -> String {
    // Some backends nest an MCP call's arguments.
    let input = ["args", "arguments"].iter().map(|k| &input[*k]).find(|v| v.is_object()).unwrap_or(input);
    let title = title.trim();
    let winfer = name.strip_prefix("winfer · ").or_else(|| name.strip_prefix("mcp__winfer__"));
    if let Some(tool) = winfer {
        if tool.starts_with("list_") {
            return String::new();
        }
        if let Some(summary) = winfer_summary(tool, input).filter(|s| !s.is_empty()) {
            return summary;
        }
    }
    let mcp = winfer.is_some() || name.starts_with("mcp__") || name.contains(" · ");
    // Short commands, patterns and file names are meaningful for built-in tools.
    let needs_help = if mcp { title.is_empty() || is_bare(title) } else { is_number(title) && !matches!(name, "Bash" | "Grep" | "Glob") };
    if needs_help { fallback(input, title) } else { title.to_string() }
}

/// The summary of a known winfer tool; `None` for the others, empty when its arguments lack it.
fn winfer_summary(tool: &str, input: &Value) -> Option<String> {
    let s = |k: &str| value(&input[k]).unwrap_or_default();
    // "Task 1" + `sep` + `rest`; a task's own orchestrator doesn't name its task.
    let task = |sep: &str, rest: String| {
        let id = s("task");
        let id = id.trim_start_matches("Task ").trim_start_matches('#');
        match (id.is_empty(), rest.is_empty()) {
            (true, _) => rest,
            (false, true) => format!("Task {id}"),
            (false, false) => format!("Task {id}{sep}{rest}"),
        }
    };
    Some(match tool {
        "close_task" => {
            let stage = s("stage");
            task(" · ", if stage.is_empty() { "merged".into() } else { stage })
        }
        "update_task" => {
            let stage = s("stage");
            if stage.is_empty() { task(" · ", s("summary")) } else { task(" → ", stage) }
        }
        "task_say" => task(": ", s("text")),
        "failover_agent" => s("target"),
        "fork_task" => task(" · ", s("context")),
        "set_task_model" => task(" → ", s("model")),
        "start_task" => s("goal"),
        "update_app" | "update_machines" => s("action"),
        "cloud_servers" => [s("action").replace('_', " "), s("name")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · "),
        "install_winfer_os" => {
            let on = if s("host").is_empty() { s("name") } else { s("host") };
            if on.is_empty() { s("action") } else { format!("{} on {on}", s("action")) }
        }
        "read_pane" | "send_to_pane" | "answer_agent" => {
            let pane = s("pane");
            if pane.is_empty() { pane } else { format!("pane {pane}") }
        }
        "bg" => {
            let action = s("action");
            let what = ["name", "cmd", "id"].iter().map(|k| s(k)).find(|v| !v.is_empty());
            match what {
                Some(what) if !action.is_empty() => format!("{action} · {what}"),
                _ => String::new(),
            }
        }
        "open_file" => s("path"),
        _ => return None,
    })
}

/// A string or number argument's first line.
fn value(v: &Value) -> Option<String> {
    let text = match v {
        Value::String(s) => s.trim().lines().next().unwrap_or("").to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '#')
}

/// Says nothing without its argument's name.
fn is_bare(s: &str) -> bool {
    is_number(s) || s.chars().count() <= 2
}

/// A descriptive argument, else the title if it says something, else a value with its key
/// ("task 1").
fn fallback(input: &Value, title: &str) -> String {
    let args = input.as_object();
    let described = DESCRIPTIVE.iter().filter_map(|k| args?.get(*k).and_then(value)).find(|v| !is_bare(v));
    if let Some(v) = described {
        return v;
    }
    if !is_bare(title) {
        return title.to_string();
    }
    let keyed = args.into_iter().flatten().find_map(|(k, v)| value(v).filter(|v| title.is_empty() || v == title).map(|v| format!("{k} {v}")));
    // A number nothing explains is left out.
    keyed.unwrap_or_else(|| if is_number(title) { String::new() } else { title.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn winfer(tool: &str, input: Value) -> String {
        display_title(&format!("winfer · {tool}"), &input, "1")
    }

    #[test]
    fn winfer_tools_read_as_sentences() {
        assert_eq!(winfer("close_task", json!({ "task": "1" })), "Task 1 · merged");
        assert_eq!(winfer("close_task", json!({ "task": 2, "stage": "cancelled" })), "Task 2 · cancelled");
        assert_eq!(winfer("update_task", json!({ "task": "1", "stage": "ready" })), "Task 1 → ready");
        assert_eq!(winfer("update_task", json!({ "stage": "ready" })), "ready");
        assert_eq!(winfer("task_say", json!({ "task": "1", "text": "go on\nmore" })), "Task 1: go on");
        assert_eq!(winfer("fork_task", json!({ "task": "1" })), "Task 1");
        assert_eq!(winfer("set_task_model", json!({ "task": "1", "model": "codex/x" })), "Task 1 → codex/x");
        assert_eq!(winfer("start_task", json!({ "workspace": "api", "goal": "Fix login" })), "Fix login");
        assert_eq!(winfer("install_winfer_os", json!({ "action": "install", "name": "box" })), "install on box");
        assert_eq!(winfer("install_winfer_os", json!({ "action": "status" })), "status");
        assert_eq!(winfer("cloud_servers", json!({ "action": "set_up", "name": "box" })), "set up · box");
        assert_eq!(winfer("cloud_servers", json!({ "action": "list" })), "list");
        assert_eq!(winfer("read_pane", json!({ "pane": "winfer/1" })), "pane winfer/1");
        assert_eq!(winfer("send_to_pane", json!({ "pane": 1, "text": "hi" })), "pane 1");
        assert_eq!(winfer("bg", json!({ "action": "start", "cmd": "npm run dev", "name": "dev server" })), "start · dev server");
        assert_eq!(winfer("list_panes", json!({ "workspace": "api" })), "");
        assert_eq!(winfer("open_file", json!({ "path": "docs/plan.md" })), "docs/plan.md");
        assert_eq!(display_title("mcp__winfer__close_task", &json!({ "task": "1" }), "1"), "Task 1 · merged");
        assert_eq!(display_title("winfer · close_task", &json!({ "args": { "task": "1" } }), ""), "Task 1 · merged");
    }

    #[test]
    fn bare_values_get_their_key_or_a_better_argument() {
        assert_eq!(display_title("jira · get", &json!({ "task": "1" }), "1"), "task 1");
        assert_eq!(display_title("jira · get", &json!({ "task": 1 }), ""), "task 1");
        assert_eq!(display_title("jira · get", &json!({ "id": "7", "title": "Broken build" }), "7"), "Broken build");
        assert_eq!(display_title("jira · get", &Value::Null, "1"), "");
        assert_eq!(display_title("winfer · review_action", &json!({ "review": "3" }), "3"), "review 3");
    }

    #[test]
    fn good_titles_stay() {
        assert_eq!(display_title("Bash", &json!({ "command": "ls" }), "ls"), "ls");
        assert_eq!(display_title("Read", &json!({ "file_path": "a.rs" }), "a.rs"), "a.rs");
        assert_eq!(display_title("winfer · bg", &Value::Null, "start server"), "start server");
        assert_eq!(display_title("winfer · visualize", &json!({ "title": "Perf" }), "Perf"), "Perf");
    }
}
