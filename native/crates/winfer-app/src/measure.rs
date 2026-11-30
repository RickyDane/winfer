//! `winfer-native --measure-local-model <spec> [--server URL]`: how well a local model calls
//! Jarvis's tools (docs/plans/jarvis-desktop.md 2.11). A fixed set of requests, German and
//! English, each asked once through the server's Responses API as the conductor asks it; reports
//! whether the expected tool was called with the expected arguments, and how long it took.

use serde_json::{Value, json};
use std::time::{Duration, Instant};
use winfer_backend::harness::config::{Config, LocalLlm};
use winfer_backend::net_lock;

const INSTRUCTIONS: &str = "You are Jarvis, winfer's voice assistant, running locally. Use a tool when one does what the user asks; otherwise answer in one short sentence. Never invent tools.";

struct Case {
    say: &'static str,
    /// The tool expected (`None`: a plain answer).
    tool: Option<&'static str>,
    /// Argument values that must appear (lowercase, contained).
    args: &'static [(&'static str, &'static str)],
}

const CASES: &[Case] = &[
    Case { say: "Which agents are open right now?", tool: Some("list_panes"), args: &[] },
    Case { say: "Welche Aufgaben sind offen?", tool: Some("list_tasks"), args: &[] },
    Case { say: "Focus pane 3.", tool: Some("focus_pane"), args: &[("pane", "3")] },
    Case { say: "Wechsle in den Workspace api.", tool: Some("switch_workspace"), args: &[("workspace", "api")] },
    Case { say: "Remind me in 20 minutes to check the build.", tool: Some("remind"), args: &[("minutes", "20"), ("message", "build")] },
    Case { say: "Merk dir: ich trinke meinen Kaffee schwarz.", tool: Some("memory_remember"), args: &[("text", "schwarz")] },
    Case { say: "Show me the file src/main.rs.", tool: Some("open_file"), args: &[("path", "main.rs")] },
    Case { say: "Was steht in Pane 2?", tool: Some("read_pane"), args: &[("pane", "2")] },
    Case { say: "Beende den Sprachmodus.", tool: Some("end_voice_mode"), args: &[] },
    Case { say: "What is two plus two?", tool: None, args: &[] },
    Case { say: "Wie sagt man „Guten Morgen“ auf Englisch?", tool: None, args: &[] },
    Case { say: "Tell agent 4 to use option two.", tool: Some("send_to_pane"), args: &[("pane", "4"), ("text", "two")] },
];

fn tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, props: &[(&str, &str)], required: &[&str]| {
        let properties: serde_json::Map<String, Value> = props.iter().map(|(k, t)| (k.to_string(), json!({ "type": t }))).collect();
        json!({ "type": "function", "name": name, "description": description, "parameters": { "type": "object", "properties": properties, "required": required } })
    };
    vec![
        tool("list_panes", "List the agent panes and their status.", &[], &[]),
        tool("list_tasks", "List Home's tasks.", &[], &[]),
        tool("read_pane", "Read what a pane shows.", &[("pane", "string")], &["pane"]),
        tool("focus_pane", "Bring a pane into focus.", &[("pane", "string")], &["pane"]),
        tool("switch_workspace", "Switch to a workspace by name.", &[("workspace", "string")], &["workspace"]),
        tool("remind", "Set a reminder.", &[("message", "string"), ("in_minutes", "number")], &["message"]),
        tool("memory_remember", "Remember a fact about the user.", &[("text", "string")], &["text"]),
        tool("open_file", "Show a file to the user.", &[("path", "string")], &["path"]),
        tool("send_to_pane", "Type a message to an agent in a pane.", &[("pane", "string"), ("text", "string")], &["pane", "text"]),
        tool("end_voice_mode", "Close voice mode when the user says goodbye or asks to end it.", &[], &[]),
    ]
}

/// Whether a Responses API reply did what `case` expects; `Err` says what it did instead.
fn score(case: &Case, reply: &Value) -> Result<(), String> {
    let output = reply["output"].as_array().ok_or_else(|| format!("no output: {}", reply["error"]))?;
    let calls: Vec<&Value> = output.iter().filter(|o| o["type"] == "function_call").collect();
    let Some(expected) = case.tool else {
        return match calls.first() {
            Some(c) => Err(format!("called {} instead of answering", c["name"].as_str().unwrap_or("?"))),
            None if output.iter().any(|o| o["type"] == "message") => Ok(()),
            None => Err("no answer".into()),
        };
    };
    let call = calls.first().ok_or("answered without a tool")?;
    if call["name"] != expected {
        return Err(format!("called {}", call["name"].as_str().unwrap_or("?")));
    }
    let args: Value = call["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).ok_or("arguments aren't JSON")?;
    for (key, want) in case.args {
        // `minutes` also as `in_minutes`.
        let found = args.as_object().is_some_and(|o| o.iter().any(|(k, v)| k.contains(key) && v.to_string().to_lowercase().contains(want)));
        if !found {
            return Err(format!("{key} is wrong: {args}"));
        }
    }
    Ok(())
}

fn ask(server: &LocalLlm, model: &str, say: &str) -> Result<Value, String> {
    let url = format!("{}/responses", winfer_backend::local_llm::base_url(server));
    net_lock::check(&url, "the local model server")?;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(300))).proxy(None).max_redirects(0).http_status_as_error(false).build().into();
    let mut req = agent.post(&url);
    if !server.api_key.trim().is_empty() {
        req = req.header("Authorization", &format!("Bearer {}", server.api_key.trim()));
    }
    let body = json!({ "model": model, "instructions": INSTRUCTIONS, "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": say }] }], "tools": tools(), "stream": false, "store": false });
    let mut res = req.send_json(&body).map_err(|e| format!("couldn't reach {url}: {e}"))?;
    let status = res.status().as_u16();
    let json: Value = res.body_mut().read_json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(format!("{url} answered {status}: {}", json["error"]));
    }
    Ok(json)
}

/// The command; returns the exit code. `args`: the model (`local/<id>` or `<id>`; empty: the
/// server's first) and optionally `--server URL`.
pub fn run(args: &[String]) -> i32 {
    // Only ever this machine and its network.
    net_lock::set_locked(true);
    let mut server = Config::load().local;
    let mut model = String::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--server" {
            let url = it.next().cloned().unwrap_or_default();
            server = LocalLlm { host: url, port: 0, path: String::new(), ..server };
        } else {
            model = a.strip_prefix("local/").unwrap_or(a).to_string();
        }
    }
    if model.is_empty() {
        match winfer_backend::local_llm::list(&server) {
            Ok(list) if !list.is_empty() => model = list[0].id.clone(),
            Ok(_) => return fail("the server lists no models"),
            Err(e) => return fail(&e),
        }
    }
    println!("model {model} at {}", winfer_backend::local_llm::base_url(&server));
    let (mut passed, mut times) = (0, Vec::new());
    for case in CASES {
        let start = Instant::now();
        let reply = match ask(&server, &model, case.say) {
            Ok(r) => r,
            Err(e) => return fail(&e),
        };
        let took = start.elapsed().as_secs_f64();
        times.push(took);
        let result = score(case, &reply);
        passed += usize::from(result.is_ok());
        println!("{} {took:6.1}s  {}  {}", if result.is_ok() { "ok  " } else { "FAIL" }, case.say, result.err().unwrap_or_default());
    }
    times.sort_by(f64::total_cmp);
    println!("{passed}/{} correct ({}%), median {:.1}s, slowest {:.1}s", CASES.len(), passed * 100 / CASES.len(), times[times.len() / 2], times[times.len() - 1]);
    0
}

fn fail(why: &str) -> i32 {
    eprintln!("measure-local-model: {why}");
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_tool_calls_and_answers() {
        let case = |say: &str| CASES.iter().find(|c| c.say.starts_with(say)).unwrap();
        let call = |name: &str, args: Value| json!({ "output": [{ "type": "reasoning" }, { "type": "function_call", "name": name, "arguments": args.to_string() }] });
        let answer = json!({ "output": [{ "type": "message" }] });
        assert!(score(case("Remind me"), &call("remind", json!({ "message": "Check the build", "in_minutes": 20 }))).is_ok());
        assert!(score(case("Remind me"), &call("remind", json!({ "message": "Check the build", "in_minutes": 5 }))).is_err());
        assert!(score(case("Focus pane"), &call("read_pane", json!({ "pane": "3" }))).is_err());
        assert!(score(case("Focus pane"), &answer).is_err());
        assert!(score(case("What is two"), &answer).is_ok());
        assert!(score(case("What is two"), &call("list_panes", json!({}))).is_err());
        assert!(CASES.iter().all(|c| c.tool.is_none_or(|t| tools().iter().any(|x| x["name"] == t))));
    }
}
