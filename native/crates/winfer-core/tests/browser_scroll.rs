//! How long scrolling takes to settle on a slow page, with and without input merging, against
//! the browser panel's own headless Chromium:
//! `CHROME=…/chrome-headless-shell cargo test -p winfer-core --test browser_scroll -- --ignored --nocapture`

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;
use winfer_core::input_queue;

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Browser(Child);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn call(ws: &mut Socket, id: &mut u64, session: Option<&str>, method: &str, params: Value) -> Value {
    *id += 1;
    let mut msg = json!({ "id": *id, "method": method, "params": params });
    if let Some(s) = session {
        msg["sessionId"] = s.into();
    }
    ws.send(Message::text(msg.to_string())).await.unwrap();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(30), ws.next()).await.expect(method).unwrap().unwrap();
        let Ok(text) = next.to_text() else { continue };
        let answer: Value = serde_json::from_str(text).unwrap_or_default();
        if answer["id"] == *id {
            assert!(answer["error"].is_null(), "{method}: {answer}");
            return answer["result"].clone();
        }
    }
}

/// One second of wheel events at 120 Hz, down then (from the middle) up. Returns the number of
/// dispatches, ms from turning around until the page was told, and ms from the last event until
/// nothing was left.
async fn scroll(ws: &mut Socket, id: &mut u64, session: &str, merge: bool) -> (usize, u128, u128) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let producer = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_micros(8333));
        let mut turned = None;
        for i in 0..120 {
            tick.tick().await;
            if i == 60 {
                turned = Some(Instant::now());
            }
            let dy = if i < 60 { 40 } else { -40 };
            let _ = tx.send(json!({ "type": "mouseWheel", "x": 100, "y": 100, "deltaX": 0, "deltaY": dy, "modifiers": 0 }));
        }
        (turned.unwrap(), Instant::now())
    });
    let mut waiting: VecDeque<((), Value)> = VecDeque::new();
    let (mut sent, mut first_up) = (0, None);
    loop {
        if waiting.is_empty() {
            let Some(p) = rx.recv().await else { break };
            input_queue::push(&mut waiting, (), p);
        }
        // Without merging, one event leaves the (unbounded) channel per dispatch.
        while merge {
            let Ok(p) = rx.try_recv() else { break };
            input_queue::push(&mut waiting, (), p);
        }
        let (_, params) = waiting.pop_front().unwrap();
        let up = params["deltaY"].as_f64().unwrap_or(0.0) < 0.0;
        call(ws, id, Some(session), "Input.dispatchMouseEvent", params).await;
        sent += 1;
        if up && first_up.is_none() {
            first_up = Some(Instant::now());
        }
    }
    let done = Instant::now();
    let (turned, last) = producer.await.unwrap();
    (sent, first_up.unwrap().duration_since(turned).as_millis(), done.duration_since(last).as_millis())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs headless Chromium (set CHROME)"]
async fn merged_wheels_settle_quickly() {
    let chrome = std::env::var("CHROME").expect("CHROME: path to chrome-headless-shell");
    let profile = std::env::temp_dir().join(format!("winfer-scroll-{}", std::process::id()));
    let mut child = Command::new(chrome)
        .args(["--headless", "--remote-debugging-port=0", "--no-first-run", "about:blank"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let _browser = Browser(child);
    let mut lines = BufReader::new(stderr).lines();
    let url = lines.find_map(|l| l.unwrap().split_once("listening on ").map(|(_, u)| u.to_string())).unwrap();
    std::thread::spawn(move || lines.for_each(drop));
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut id = 0;
    let target = call(&mut ws, &mut id, None, "Target.createTarget", json!({ "url": "about:blank" })).await["targetId"].clone();
    let session = call(&mut ws, &mut id, None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true })).await["sessionId"].as_str().unwrap().to_string();
    // A tall page whose wheel handler takes 25 ms, as heavy pages do.
    let page = "document.body.style.height='100000px'; addEventListener('wheel', () => { const t = performance.now(); while (performance.now() - t < 25); }, { passive: false }); scrollTo(0, 50000)";
    call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({ "expression": page })).await;
    let mut settled = [0; 2];
    for (i, merge) in [false, true].into_iter().enumerate() {
        let (sent, turn, settle) = scroll(&mut ws, &mut id, &session, merge).await;
        println!("{}: {sent} dispatches for 120 events, reversal reached the page after {turn} ms, settled {settle} ms after the last event", if merge { "merged" } else { "one per event" });
        settled[i] = settle;
    }
    let _ = std::fs::remove_dir_all(profile);
    assert!(settled[1] < 200 && settled[1] < settled[0]);
}
