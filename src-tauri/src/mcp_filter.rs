//! `winfer mcp-filter`: an MCP server run behind winfer, which leaves some of its tools out, asks
//! winfer before each call (the browser gate) and starts the browser's server only once a tool of
//! it is used.
//!
//! Every agent with a browser gets Playwright's MCP server, few ever call it, and it takes about
//! 220 MB and half a second to start. So its handshake and tool list are answered here (they
//! never change for the pinned [`PLAYWRIGHT`]) and the server starts on the first call.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use serde_json::{Value, json};

use super::{BROWSER_GATE_TOOL, BrowserGate, Call, GATE_ENV, ON_DEMAND_ENV, forward, gate_env, hide_tools, mark_core, on_demand};
use crate::browser::PLAYWRIGHT;

/// What `tools/list` of [`PLAYWRIGHT`] says (without `$schema`); see the test that compares them.
const PLAYWRIGHT_TOOLS: &str = include_str!("browser/playwright-tools.json");
/// The id of the handshake with a server started late.
const START_ID: &str = "winfer-start";

/// Entry point for `winfer mcp-filter <tools> -- <command> [args]`: runs the MCP server
/// `command` with stdin passed through and its `tools/list` replies without `tools`
/// (comma-separated). With [`GATE_ENV`] set it is also the browser gate: every `tools/call` is
/// asked of winfer first (see [`BrowserGate`]). Exits with the server's exit code.
pub fn run_filter(args: &[String]) -> i32 {
    let (Some(hidden), Some("--"), Some(command)) = (args.first(), args.get(1).map(String::as_str), args.get(2)) else {
        eprintln!("usage: winfer mcp-filter <tools> -- <command> [args]");
        return 2;
    };
    let late = args[2..].iter().any(|a| a == PLAYWRIGHT);
    let filter = Arc::new(Filter {
        command: args[2..].to_vec(),
        hidden: hidden.split(',').filter(|t| !t.is_empty()).map(String::from).collect(),
        seen: Mutex::default(),
        hello: Mutex::default(),
        running: AtomicBool::new(false),
    });
    let gate = gate_env();
    let mut server = None;
    if !late {
        match filter.spawn() {
            Ok((child, stdin, stdout)) => {
                filter.pass_replies(child, stdout);
                server = Some(stdin);
            }
            Err(err) => {
                eprintln!("winfer mcp-filter: couldn't start {command}: {err}");
                return 1;
            }
        }
    }
    // One thread writes to the server, in the order messages came in, and starts it if need be:
    // this one goes on answering meanwhile. `None` once the agent closed its end.
    let (tx, rx) = mpsc::channel::<String>();
    let writer = {
        let filter = filter.clone();
        std::thread::spawn(move || filter.write(rx, server))
    };
    let to_server = Arc::new(Mutex::new(Some(tx)));
    let send = |to: &Mutex<Option<mpsc::Sender<String>>>, line: String| {
        if let Some(tx) = to.lock().unwrap().as_ref() {
            let _ = tx.send(line);
        }
    };
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let message = (late || gate.is_some()).then(|| serde_json::from_str::<Value>(&line).ok()).flatten();
        if late
            && let Some(message) = &message
            && filter.answer(message)
        {
            continue;
        }
        let Some((env, (id, tool, args))) = gate.clone().zip(message.as_ref().and_then(BrowserGate::call_of)) else {
            send(&to_server, line);
            continue;
        };
        let question = filter.seen.lock().unwrap().question(&tool, &args);
        let to_server = to_server.clone();
        // A call may wait for the user's answer: the others go on meanwhile.
        std::thread::spawn(move || {
            let call = Call { id: String::new(), tool: BROWSER_GATE_TOOL.into(), args: question, pane_id: env.2.clone(), cwd: None };
            match BrowserGate::verdict(&forward(&env.0, &env.1, &call)) {
                Ok(()) => send(&to_server, line),
                Err(why) => say(&BrowserGate::refusal(&id, &why).to_string()),
            }
        });
    }
    // The agent closed its end: so does the server's stdin, and it answers what it still has.
    to_server.lock().unwrap().take();
    let _ = writer.join();
    while filter.running.load(Ordering::SeqCst) {
        // `pass_replies` ends the process with the server's exit code.
        std::thread::park();
    }
    0
}

/// One line to the agent.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

struct Filter {
    command: Vec<String>,
    hidden: Vec<String>,
    seen: Mutex<BrowserGate>,
    /// The agent's `initialize` parameters, for a server started late.
    hello: Mutex<Value>,
    /// The server was started.
    running: AtomicBool,
}

impl Filter {
    /// Answers what needs no server, for one that starts late; whether `message` is done with.
    fn answer(&self, message: &Value) -> bool {
        let method = message["method"].as_str().unwrap_or_default();
        let result = match method {
            "initialize" => {
                *self.hello.lock().unwrap() = message["params"].clone();
                json!({
                    "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "Playwright", "version": PLAYWRIGHT.rsplit('@').next() }
                })
            }
            "tools/list" => json!({ "tools": serde_json::from_str::<Value>(PLAYWRIGHT_TOOLS).unwrap_or_default() }),
            "ping" => json!({}),
            // The server gets one of its own when it starts.
            "notifications/initialized" => return true,
            // Nothing runs yet that it could be about.
            m if m.starts_with("notifications/") => return !self.running.load(Ordering::SeqCst),
            // Only a tool call is worth starting the server for. Codex asks `server/discover`
            // before `initialize`: started for that, the server is introduced with no
            // parameters, never answers, and every call waits behind it.
            m if !m.is_empty() && m != "tools/call" && !self.running.load(Ordering::SeqCst) => {
                if !message["id"].is_null() {
                    say(&json!({ "jsonrpc": "2.0", "id": message["id"], "error": { "code": -32601, "message": "Method not found" } }).to_string());
                }
                return true;
            }
            _ => return false,
        };
        let mut reply = json!({ "jsonrpc": "2.0", "id": message["id"], "result": result });
        self.tidy(&mut reply);
        say(&reply.to_string());
        true
    }

    /// Hides and marks the tools of a `tools/list` reply; whether it changed.
    fn tidy(&self, reply: &mut Value) -> bool {
        let hid = hide_tools(reply, &self.hidden);
        (on_demand() && mark_core(reply)) || hid
    }

    /// Writes what comes in to the server, starting it with the first message if it isn't yet.
    fn write(self: Arc<Self>, lines: mpsc::Receiver<String>, mut server: Option<ChildStdin>) {
        for line in lines {
            if server.is_none() {
                match self.start_late() {
                    Ok(stdin) => server = Some(stdin),
                    Err(why) => {
                        // The next call tries again.
                        if let Some(id) = serde_json::from_str::<Value>(&line).ok().and_then(|m| m.get("id").cloned()) {
                            let text = format!("The browser's MCP server didn't start: {why}");
                            say(&json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": text }], "isError": true } }).to_string());
                        }
                        continue;
                    }
                }
            }
            if let Some(w) = server.as_mut() {
                let _ = writeln!(w, "{line}");
            }
        }
    }

    fn spawn(&self) -> std::io::Result<(Child, ChildStdin, BufReader<ChildStdout>)> {
        let direct = without_npx(&self.command);
        let command = direct.as_ref().unwrap_or(&self.command);
        let mut cmd = Command::new(&command[0]);
        cmd.args(&command[1..]).stdin(Stdio::piped()).stdout(Stdio::piped());
        // The browser server doesn't get winfer's channel.
        for k in [GATE_ENV, ON_DEMAND_ENV, "WINFER_HOOK", "WINFER_TOKEN", "WINFER_PANE_ID"] {
            cmd.env_remove(k);
        }
        // From the GUI binary on Windows, a console program (`cmd /c npx`) would open a window.
        let mut child = crate::env::no_window(&mut cmd).spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok((child, stdin, stdout))
    }

    /// Starts the server and introduces the agent to it, as the agent did to us.
    fn start_late(self: &Arc<Self>) -> Result<ChildStdin, String> {
        let (mut child, mut stdin, mut stdout) = self.spawn().map_err(|e| format!("{}: {e}", self.command[0]))?;
        let hello = json!({ "jsonrpc": "2.0", "id": START_ID, "method": "initialize", "params": self.hello.lock().unwrap().clone() });
        let _ = writeln!(stdin, "{hello}");
        loop {
            let mut line = String::new();
            if !stdout.read_line(&mut line).is_ok_and(|n| n > 0) {
                let _ = child.kill();
                let code = child.wait().ok().and_then(|s| s.code()).map_or(String::new(), |c| format!(" (exit code {c})"));
                return Err(format!("it ended right away{code}. It needs Node.js, and the network the first time."));
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(m) if m["id"] == START_ID => break,
                Ok(_) => say(line.trim_end()),
                // Not a message (npx may print one of its own).
                Err(_) => {}
            }
        }
        let _ = writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        self.pass_replies(child, stdout);
        Ok(stdin)
    }

    /// Passes the server's messages on to the agent, and ends with the server.
    fn pass_replies(self: &Arc<Self>, mut child: Child, stdout: BufReader<ChildStdout>) {
        self.running.store(true, Ordering::SeqCst);
        let me = self.clone();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let parsed = (line.contains("\"tools\"") || line.contains("Page URL") || line.contains("[ref=")).then(|| serde_json::from_str::<Value>(&line).ok()).flatten();
                if let Some(v) = &parsed {
                    me.seen.lock().unwrap().observe(v);
                }
                // Only a reply that lists tools is rewritten; everything else is passed on byte for byte.
                let rewritten = parsed.and_then(|mut v| me.tidy(&mut v).then(|| v.to_string()));
                say(rewritten.as_deref().unwrap_or(&line));
            }
            std::process::exit(child.wait().ok().and_then(|s| s.code()).unwrap_or(1));
        });
    }
}

/// `npx … @playwright/mcp@<version> <args>` as `node <its script> <args>`, once npx has fetched
/// that version: npx itself takes longer to start than the server, and stays in memory
/// (~100 MB) as long as it runs.
fn without_npx(command: &[String]) -> Option<Vec<String>> {
    let at = command.iter().position(|a| a == PLAYWRIGHT)?;
    let cache = ["npm_config_cache", "NPM_CONFIG_CACHE"].iter().find_map(|k| std::env::var_os(k)).map(std::path::PathBuf::from).or_else(|| {
        if cfg!(windows) { std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("npm-cache")) } else { dirs::home_dir().map(|h| h.join(".npm")) }
    })?;
    let script = fetched(&cache.join("_npx"))?;
    Some(["node".to_string(), script.to_string_lossy().into_owned()].into_iter().chain(command[at + 1..].iter().cloned()).collect())
}

/// The script of [`PLAYWRIGHT`] in npx's cache, if npx finished installing it.
fn fetched(npx: &std::path::Path) -> Option<std::path::PathBuf> {
    let (name, version) = PLAYWRIGHT.rsplit_once('@')?;
    std::fs::read_dir(npx).ok()?.flatten().find_map(|e| {
        let modules = e.path().join("node_modules");
        let package = modules.join(name);
        let info: Value = serde_json::from_str(&std::fs::read_to_string(package.join("package.json")).ok()?).ok()?;
        // npm writes this file last.
        let done = info["version"] == version && modules.join(".package-lock.json").is_file();
        let script = package.join(info["bin"].as_str().or_else(|| info["bin"]["playwright-mcp"].as_str())?);
        (done && script.is_file()).then_some(script)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<Value> {
        serde_json::from_str(PLAYWRIGHT_TOOLS).unwrap()
    }

    #[test]
    fn the_tool_list_is_complete() {
        let tools = tools();
        assert!(tools.len() > 20);
        for t in &tools {
            assert!(t["name"].as_str().is_some_and(|n| n.starts_with("browser_")) && t["description"].is_string() && t["inputSchema"]["type"] == "object", "{t}");
        }
        assert!(["browser_tabs", "browser_navigate", "browser_snapshot", "browser_click"].iter().all(|n| tools.iter().any(|t| t["name"] == *n)));
    }

    #[test]
    fn only_a_tool_call_starts_the_server() {
        let filter = Filter { command: Vec::new(), hidden: Vec::new(), seen: Mutex::default(), hello: Mutex::default(), running: AtomicBool::new(false) };
        for method in ["server/discover", "initialize", "tools/list", "resources/list"] {
            assert!(filter.answer(&json!({ "id": 0, "method": method })), "{method}");
        }
        assert!(!filter.answer(&json!({ "id": 1, "method": "tools/call" })));
    }

    #[test]
    fn npx_is_left_out_once_the_version_is_there() {
        let (name, version) = PLAYWRIGHT.rsplit_once('@').unwrap();
        let npx = std::env::temp_dir().join(format!("winfer-npx-{:x}", rand::random::<u64>()));
        assert_eq!(fetched(&npx), None);
        let modules = npx.join("abc").join("node_modules");
        let package = modules.join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("cli.js"), "").unwrap();
        let info = |v: &str| std::fs::write(package.join("package.json"), json!({ "version": v, "bin": { "playwright-mcp": "cli.js" } }).to_string()).unwrap();
        info(version);
        // Still being installed.
        assert_eq!(fetched(&npx), None);
        std::fs::write(modules.join(".package-lock.json"), "{}").unwrap();
        assert_eq!(fetched(&npx), Some(package.join("cli.js")));
        // Another version isn't ours.
        info("0.0.1");
        assert_eq!(fetched(&npx), None);
        let _ = std::fs::remove_dir_all(&npx);
        assert_eq!(without_npx(&["some-server".into()]), None);
    }

    /// Run after changing [`PLAYWRIGHT`]: `cargo test -p winfer-backend playwright_lists -- --ignored`.
    #[test]
    #[ignore = "starts Playwright's MCP server through npx"]
    fn playwright_lists_the_tools_we_say() {
        let spec = crate::browser::playwright_server("http://127.0.0.1:9");
        let mut child = Command::new(&spec.command).args(&spec.args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for m in [json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })] {
            writeln!(stdin, "{m}").unwrap();
        }
        let list = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(&l).ok()).find(|m| m["id"] == 2).unwrap();
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        let mut real = list["result"]["tools"].as_array().unwrap().clone();
        for t in &mut real {
            t["inputSchema"].as_object_mut().unwrap().remove("$schema");
        }
        assert_eq!(real, tools(), "update browser/playwright-tools.json");
    }
}
