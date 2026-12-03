//! The browser gate as it runs: `winfer-native mcp-filter` in front of a stand-in browser
//! server (this test binary again, echoing what reaches it, so it exists on every platform).
//! A gated filter that can't reach winfer passes nothing that acts on the browser (fail
//! closed); everything else goes through.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

/// Set on the filter, which hands it on to its server: [`stand_in_browser_server`] then echoes.
const STAND_IN: &str = "WINFER_TEST_STAND_IN";

/// Not a test of its own: the stand-in browser server, when the filter starts this binary as one.
#[test]
fn stand_in_browser_server() {
    if std::env::var_os(STAND_IN).is_none() {
        return;
    }
    let mut out = std::io::stdout();
    // Ends the line the test runner has begun.
    writeln!(out).unwrap();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        writeln!(out, "{line}").unwrap();
        out.flush().unwrap();
    }
    std::process::exit(0);
}

fn filter(gated: bool) -> std::process::Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_winfer-native"));
    cmd.args(["mcp-filter", "", "--"]).arg(std::env::current_exe().expect("this test binary"));
    cmd.args(["stand_in_browser_server", "--exact", "--nocapture", "--test-threads=1"]);
    cmd.env(STAND_IN, "1").stdin(Stdio::piped()).stdout(Stdio::piped());
    cmd.env_remove("WINFER_BROWSER_GATE");
    if gated {
        // Nothing listens on port 9 (discard): winfer can't be reached.
        cmd.env("WINFER_BROWSER_GATE", "home-orch").env("WINFER_HOOK", "127.0.0.1:9").env("WINFER_TOKEN", "x").env("WINFER_PANE_ID", "home-orch");
    }
    cmd.spawn().expect("starts")
}

fn exchange(gated: bool, lines: &[&str], expect: usize) -> Vec<String> {
    let mut child = filter(gated);
    let mut stdin = child.stdin.take().unwrap();
    for l in lines {
        writeln!(stdin, "{l}").unwrap();
    }
    stdin.flush().unwrap();
    // Only the JSON-RPC lines: the stand-in's test runner prints a few of its own first.
    let out = BufReader::new(child.stdout.take().unwrap());
    let got = out.lines().map_while(Result::ok).filter(|l| l.starts_with('{')).take(expect).collect();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    got
}

const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
const CLICK: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"browser_click","arguments":{"ref":"e1","element":"Log in"}}}"#;

#[test]
fn a_gated_filter_without_winfer_refuses_the_call() {
    let got = exchange(true, &[LIST, CLICK], 2);
    assert!(got.contains(&LIST.to_string()), "{got:?}");
    assert!(!got.contains(&CLICK.to_string()), "the call reached the browser server: {got:?}");
    let refusal: serde_json::Value = serde_json::from_str(got.iter().find(|l| l.contains("\"id\":2")).expect("a reply to the call")).unwrap();
    assert_eq!(refusal["result"]["isError"], true);
    assert!(refusal["result"]["content"][0]["text"].as_str().unwrap().contains("couldn't reach winfer"));
}

#[test]
fn an_ungated_filter_passes_calls_through() {
    let got = exchange(false, &[LIST, CLICK], 2);
    assert_eq!(got, vec![LIST.to_string(), CLICK.to_string()]);
}
