//! The browser gate as it runs: `winfer-native mcp-filter` in front of a stand-in browser
//! server (`cat`, which echoes what reaches it). A gated filter that can't reach winfer passes
//! nothing that acts on the browser (fail closed); everything else goes through.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn filter(gated: bool) -> std::process::Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_winfer-native"));
    cmd.args(["mcp-filter", "", "--", "/bin/cat"]).stdin(Stdio::piped()).stdout(Stdio::piped());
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
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut got = Vec::new();
    for _ in 0..expect {
        let mut line = String::new();
        if out.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        got.push(line.trim().to_string());
    }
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
