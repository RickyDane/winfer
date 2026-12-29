//! One phone's connection to the relay: a WebSocket winfer dials out to (so no port has to be
//! open), reconnecting with backoff. Frames are sealed and opened here; the rest of winfer
//! sends and receives plain JSON.
//!
//! A phone that says it reads the compact form (`caps` in what it sends) gets that, in binary frames
//! where the relay takes them. Everyone in the room gets the same frames, and an old version of the app
//! may still be open in another tab: then it's the old form for all ([`Reads`]).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use super::compact::{self, Zip};
use super::crypto::{Keys, random};
use super::pulse::{CONNECT, LONGEST, PATIENCE, Pulse, SleepWatch};

const MAX_BACKOFF_SECS: u64 = 60;

/// Browsers have deflate; zstd only the newest.
const DEFLATE: Zip = Zip {
    zip: |body| {
        let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        out.write_all(body).ok()?;
        out.finish().ok()
    },
    unzip: |zipped, len| {
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(zipped).take(len as u64 + 1).read_to_end(&mut out).ok()?;
        (out.len() == len).then_some(out)
    },
    max: 16 << 20,
    media: &["panel.frame"],
};

/// What those in the room read, by what they sent.
#[derive(Default)]
struct Reads {
    compact: bool,
    /// One of them is an older version: it doesn't say `caps`.
    old: bool,
}

impl Reads {
    /// A message from its plaintext, noting how it came.
    fn open(&mut self, plain: &[u8]) -> Option<Value> {
        if plain.first() != Some(&b'{') {
            let msg = compact::unpack(plain, &DEFLATE)?;
            self.compact = true;
            return Some(msg);
        }
        let mut msg: Value = serde_json::from_slice(plain).ok()?;
        let caps = msg.as_object_mut()?.remove("caps");
        if caps.as_ref().and_then(Value::as_array).is_some_and(|c| c.iter().any(|c| c == compact::CAP)) {
            self.compact = true;
        } else {
            self.old = true;
        }
        Some(msg)
    }

    fn seal(&self, msg: Value, keys: &Keys, binary: bool) -> Message {
        if !self.compact || self.old {
            return Message::text(keys.seal(msg.to_string().as_bytes()));
        }
        let packed = compact::pack(msg, &DEFLATE);
        if binary { Message::binary(keys.seal_bytes(&packed, random())) } else { Message::text(keys.seal(&packed)) }
    }
}

/// A write that doesn't get anywhere fails: the connection is dead, but the system still waits.
async fn in_time(write: impl Future<Output = Result<(), tokio_tungstenite::tungstenite::Error>>) -> Result<(), String> {
    match tokio::time::timeout(LONGEST, write).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("the relay stopped taking data".into()),
    }
}

#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnState {
    /// Connected to the relay.
    pub connected: bool,
    /// Phones in the room right now.
    pub phones: u32,
    pub error: Option<String>,
}

pub struct Conn {
    tx: mpsc::UnboundedSender<Value>,
    stop: watch::Sender<bool>,
    pub state: Arc<Mutex<ConnState>>,
}

impl Conn {
    /// Queues a message for the phone; dropped when no phone is listening.
    pub fn send(&self, msg: &Value) {
        if self.state.lock().unwrap().phones > 0 {
            let _ = self.tx.send(msg.clone());
        }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `wss://host/r/<room>?role=desktop&auth=<token>` from the relay's https URL.
pub fn ws_url(base: &str, room: &str, auth: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{base}/r/{room}?role=desktop&auth={auth}")
}

/// Connects in the background until stopped. `on_message` gets the phone's decrypted
/// messages, `on_change` is called when the connection or the phones in the room change.
pub fn spawn(
    base: String,
    room: String,
    keys: Arc<Keys>,
    on_message: impl Fn(Value) + Send + Sync + 'static,
    on_change: impl Fn() + Send + Sync + 'static,
) -> Conn {
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let (stop, mut stopped) = watch::channel(false);
    let state = Arc::new(Mutex::new(ConnState::default()));
    let shared = state.clone();
    let set = move |f: &dyn Fn(&mut ConnState)| {
        f(&mut shared.lock().unwrap());
        on_change();
    };
    tauri::async_runtime::spawn(async move {
        let url = ws_url(&base, &room, &keys.auth_token);
        let mut backoff = 1;
        let mut sleep = SleepWatch::new();
        loop {
            if *stopped.borrow() {
                break;
            }
            // What was queued while offline is stale; the phone asks again when it reconnects.
            while rx.try_recv().is_ok() {}
            let connect = tokio::select! {
                // No Nagle: a small frame would wait for the answer to the one before it.
                r = tokio::time::timeout(CONNECT, tokio_tungstenite::connect_async_with_config(url.as_str(), None, true)) => r,
                _ = stopped.changed() => break,
            };
            match connect {
                Ok(Ok((ws, _))) => {
                    backoff = 1;
                    set(&|s| {
                        s.connected = true;
                        s.error = None;
                    });
                    let (mut sink, mut stream) = ws.split();
                    let (mut reads, mut binary) = (Reads::default(), false);
                    let mut pulse = Pulse::new(PATIENCE);
                    let mut tick = tokio::time::interval(Duration::from_secs(1));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    let reason = loop {
                        tokio::select! {
                            frame = stream.next() => {
                              pulse.heard(matches!(&frame, Some(Ok(Message::Text(t))) if t.as_str() == "pong"));
                              match frame {
                                Some(Ok(Message::Text(text))) => {
                                    let text = text.as_str();
                                    if text == "pong" {
                                    } else if text.starts_with('{') {
                                        // The relay's presence report.
                                        if let Ok(v) = serde_json::from_str::<Value>(text)
                                            && v["t"] == "presence"
                                        {
                                            let phones = v["phones"].as_u64().unwrap_or(0) as u32;
                                            binary = v["bin"] == true;
                                            if phones == 0 {
                                                reads = Reads::default();
                                            }
                                            set(&|s| s.phones = phones);
                                        }
                                    } else if let Some(msg) = keys.open(text).and_then(|p| reads.open(&p)) {
                                        on_message(msg);
                                    }
                                }
                                Some(Ok(Message::Binary(sealed))) => {
                                    if let Some(msg) = keys.open_bytes(&sealed).and_then(|p| reads.open(&p)) {
                                        on_message(msg);
                                    }
                                }
                                Some(Ok(Message::Close(_))) | None => break None,
                                Some(Ok(_)) => {}
                                Some(Err(e)) => break Some(e.to_string()),
                              }
                            }
                            out = rx.recv() => {
                                let Some(out) = out else { break None };
                                let frame = reads.seal(out, &keys, binary);
                                pulse.sent += frame.len() as u64;
                                if let Err(e) = in_time(sink.send(frame)).await {
                                    break Some(e);
                                }
                            }
                            _ = tick.tick() => {
                                if sleep.slept() {
                                    pulse.woke();
                                }
                                if pulse.dead() {
                                    break Some("the relay stopped answering".into());
                                }
                                if pulse.ping() && let Err(e) = in_time(sink.send(Message::text("ping"))).await {
                                    break Some(e);
                                }
                            }
                            _ = stopped.changed() => {
                                let _ = tokio::time::timeout(CONNECT, sink.send(Message::Close(None))).await;
                                break None;
                            }
                        }
                    };
                    set(&|s| {
                        s.connected = false;
                        s.phones = 0;
                        s.error = reason.clone();
                    });
                }
                failed => {
                    let error = match failed {
                        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(r))) => format!("relay answered {}", r.status()),
                        Ok(Err(e)) => e.to_string(),
                        _ => "the relay didn't answer in time".into(),
                    };
                    set(&|s| s.error = Some(error.clone()));
                }
            }
            let retry = Instant::now() + Duration::from_secs(backoff);
            backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
            while Instant::now() < retry {
                tokio::select! {
                    _ = tokio::time::sleep((retry - Instant::now()).min(Duration::from_secs(1))) => {}
                    _ = stopped.changed() => return,
                }
                // Back from sleep: the network probably is, too.
                if sleep.slept() {
                    backoff = 1;
                    break;
                }
            }
        }
    });
    Conn { tx, stop, state }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn relay_urls() {
        assert_eq!(ws_url("https://relay.example.dev/", "R", "A"), "wss://relay.example.dev/r/R?role=desktop&auth=A");
        assert_eq!(ws_url("http://localhost:8787", "R", "A"), "ws://localhost:8787/r/R?role=desktop&auth=A");
    }

    #[test]
    fn the_new_form_only_when_everyone_there_reads_it() {
        let keys = Keys::derive(&[7; 32]);
        let msg = json!({"t": "term.out", "paneId": "p", "data": "aGVsbG8gaGVsbG8="});
        let plain = |m: &Message| keys.open(m.to_text().unwrap()).unwrap();
        let mut reads = Reads::default();
        assert_eq!(plain(&reads.seal(msg.clone(), &keys, true)), msg.to_string().as_bytes());
        // A new phone says so, and the layers above don't see it.
        assert_eq!(reads.open(br#"{"t":"hello","caps":["compact"]}"#), Some(json!({"t": "hello"})));
        let Message::Binary(sealed) = reads.seal(msg.clone(), &keys, true) else { panic!("not binary") };
        assert_eq!(Reads::default().open(&keys.open_bytes(&sealed).unwrap()), Some(msg.clone()));
        // A relay from before takes only text.
        assert_eq!(Reads::default().open(&plain(&reads.seal(msg.clone(), &keys, false))), Some(msg.clone()));
        // An old version in another tab.
        assert!(reads.open(br#"{"t":"hello"}"#).is_some());
        assert_eq!(plain(&reads.seal(msg.clone(), &keys, true)), msg.to_string().as_bytes());
        // After a reconnect no phone says hello again; one that writes the new form reads it.
        let mut reads = Reads::default();
        assert_eq!(reads.open(&compact::pack(msg.clone(), &DEFLATE)), Some(msg));
        assert!(reads.compact && !reads.old);
    }

    /// The phone's tests read the same ones.
    #[test]
    fn matches_the_shared_compact_vectors() {
        let vectors: Value = serde_json::from_str(include_str!("../../../docs/mobile/test-vectors.json")).unwrap();
        let all = vectors["compact"].as_array().unwrap();
        assert!(all.len() >= 4);
        for v in all {
            let packed = crate::mobile::crypto::unb64(v["packed"].as_str().unwrap()).unwrap();
            assert_eq!(compact::unpack(&packed, &DEFLATE).as_ref(), Some(&v["msg"]), "{}", v["about"]);
        }
        // Too large, or not what it says.
        let mut lies = compact::pack(json!({"t": "x", "s": "y".repeat(5000)}), &DEFLATE);
        for len in [10u32, 5_000_000, u32::MAX] {
            lies[1..5].copy_from_slice(&len.to_be_bytes());
            assert_eq!(compact::unpack(&lies, &DEFLATE), None);
        }
    }
}

#[cfg(test)]
mod tls_smoke {
    /// wss works with the bundled TLS stack (needs network): `cargo test -- --ignored wss_connects`.
    #[test]
    #[ignore]
    fn wss_connects() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (ws, _) = tokio_tungstenite::connect_async("wss://echo.websocket.org").await.unwrap();
            drop(ws);
        });
    }
}
