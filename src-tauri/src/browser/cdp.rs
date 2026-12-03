//! Minimal Chrome DevTools Protocol client over a WebSocket (flattened sessions).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use super::log;

/// How often an idle connection is pinged, so a dead socket is noticed (and replaced) before
/// the panel needs it rather than when a click fails.
const PING_EVERY: Duration = Duration::from_secs(15);

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

#[derive(Debug, Clone)]
pub struct Event {
    pub method: String,
    pub params: Value,
    pub session_id: Option<String>,
}

/// Zero-copy borrowed `Page.screencastFrame` event (avoids allocating a multi-hundred-KB
/// `serde_json::Value` tree and base64 `String` on the hot path).
#[derive(Debug)]
pub struct ScreencastFrame<'a> {
    pub session_id: &'a str,
    pub data: &'a str,
    pub ack_id: u64,
    pub device_width: Option<f64>,
    pub device_height: Option<f64>,
}

#[derive(Deserialize)]
struct RawScreencastFrame<'a> {
    #[serde(rename = "sessionId")]
    session_id: Option<&'a str>,
    params: RawScreencastParams<'a>,
}

#[derive(Deserialize)]
struct RawScreencastParams<'a> {
    #[serde(borrow)]
    data: &'a str,
    #[serde(rename = "sessionId")]
    ack_id: u64,
    #[serde(default)]
    metadata: RawScreencastMetadata,
}

#[derive(Default, Deserialize)]
struct RawScreencastMetadata {
    #[serde(rename = "deviceWidth")]
    device_width: Option<f64>,
    #[serde(rename = "deviceHeight")]
    device_height: Option<f64>,
}

/// Fast-path parser for `Page.screencastFrame` messages: borrows the base64 payload directly from
/// `text` without constructing a `serde_json::Value` DOM tree. Returns `None` for any other CDP
/// message or malformed frame (which falls back to generic parsing).
pub(crate) fn parse_screencast_frame(text: &str) -> Option<ScreencastFrame<'_>> {
    // Quick prefix/substring reject before invoking serde (all normal responses/events skip it).
    if !text.contains("\"Page.screencastFrame\"") {
        return None;
    }
    let raw: RawScreencastFrame<'_> = serde_json::from_str(text).ok()?;
    let session_id = raw.session_id?;
    Some(ScreencastFrame {
        session_id,
        data: raw.params.data,
        ack_id: raw.params.ack_id,
        device_width: raw.params.metadata.device_width,
        device_height: raw.params.metadata.device_height,
    })
}

pub enum Incoming<'a> {
    Screencast(ScreencastFrame<'a>),
    Other(Event),
}

pub struct Cdp {
    out: mpsc::UnboundedSender<Message>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
    closed: Arc<watch::Sender<bool>>,
}

impl Cdp {
    pub async fn connect(
        ws_url: &str,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Arc<Self>, String> {
        Self::connect_inner(ws_url, false, move |incoming| {
            if let Incoming::Other(event) = incoming {
                on_event(event);
            }
        })
        .await
    }

    pub async fn connect_with_screencast(
        ws_url: &str,
        on_incoming: impl for<'a> Fn(Incoming<'a>) + Send + Sync + 'static,
    ) -> Result<Arc<Self>, String> {
        Self::connect_inner(ws_url, true, on_incoming).await
    }

    async fn connect_inner(
        ws_url: &str,
        fast_screencast: bool,
        on_incoming: impl for<'a> Fn(Incoming<'a>) + Send + Sync + 'static,
    ) -> Result<Arc<Self>, String> {
        // Chrome sends each message as one frame, and some (big DOM or network payloads) exceed
        // tungstenite's default limits, which would end the whole connection.
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let (ws, _) = tokio_tungstenite::connect_async_with_config(ws_url, Some(config), true)
            .await
            .map_err(|e| format!("CDP connect failed: {e}"))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut rx) = mpsc::unbounded_channel::<Message>();
        let pending: Arc<Pending> = Arc::default();
        let closed = Arc::new(watch::Sender::new(false));

        let writer_closed = closed.clone();
        tauri::async_runtime::spawn(async move {
            let mut ping = tokio::time::interval(PING_EVERY);
            ping.tick().await;
            loop {
                let msg = tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(msg) => msg,
                        None => break,
                    },
                    _ = ping.tick() => Message::Ping(Default::default()),
                };
                if let Err(err) = sink.send(msg).await {
                    log::warning!("CDP send failed: {err}");
                    break;
                }
            }
            writer_closed.send_replace(true);
            let _ = sink.close().await;
        });

        let reader_pending = pending.clone();
        let reader_closed = closed.clone();
        tauri::async_runtime::spawn(async move {
            let reason = loop {
                let msg = match stream.next().await {
                    Some(Ok(msg)) => msg,
                    Some(Err(err)) => break err.to_string(),
                    None => break "socket ended".to_string(),
                };
                if let Message::Close(frame) = &msg {
                    break format!("closed by browser ({frame:?})");
                }
                let Message::Text(text) = msg else { continue };
                if fast_screencast
                    && let Some(frame) = parse_screencast_frame(text.as_str())
                {
                    on_incoming(Incoming::Screencast(frame));
                    continue;
                }
                let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                if let Some(id) = obj.get("id").and_then(Value::as_u64) {
                    let result = match obj.remove("error") {
                        Some(err) => Err(err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("CDP error")
                            .to_string()),
                        None => Ok(obj.remove("result").unwrap_or(Value::Null)),
                    };
                    if let Some(tx) = reader_pending.lock().unwrap().remove(&id) {
                        let _ = tx.send(result);
                    }
                } else if let Some(Value::String(method)) = obj.remove("method") {
                    let params = obj.remove("params").unwrap_or(Value::Null);
                    let session_id = match obj.remove("sessionId") {
                        Some(Value::String(s)) => Some(s),
                        _ => None,
                    };
                    on_incoming(Incoming::Other(Event {
                        method,
                        params,
                        session_id,
                    }));
                }
            };
            reader_closed.send_replace(true);
            log::warning!("CDP connection lost: {reason}");
            // Connection closed: fail everything still waiting.
            for (_, tx) in reader_pending.lock().unwrap().drain() {
                let _ = tx.send(Err("browser connection closed".into()));
            }
        });

        Ok(Arc::new(Self {
            out,
            pending,
            next_id: AtomicU64::new(1),
            closed,
        }))
    }

    /// The socket is gone; calls on this connection can only fail.
    pub fn is_closed(&self) -> bool {
        *self.closed.borrow() || self.out.is_closed()
    }

    /// Resolves once the socket is gone.
    pub async fn closed(&self) {
        let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
    }

    /// Enqueues a CDP request on the WebSocket writer synchronously (preserving strict FIFO order)
    /// and returns a receiver for its reply so callers can pipeline multiple in-flight requests.
    pub fn call_start(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, String>>), String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session_id {
            msg["sessionId"] = json!(session);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if self.out.send(Message::text(msg.to_string())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("browser connection closed".to_string());
        }
        Ok((id, rx))
    }

    pub async fn call_wait(
        &self,
        method: &str,
        id: u64,
        rx: oneshot::Receiver<Result<Value, String>>,
    ) -> Result<Value, String> {
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("browser connection closed".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("{method} timed out"))
            }
        }
    }

    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        let (id, rx) = self.call_start(method, params, session_id)?;
        self.call_wait(method, id, rx).await
    }

    /// Fire-and-forget (used for screencast acks from the event loop).
    pub fn send(&self, method: &str, params: Value, session_id: Option<&str>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session_id {
            msg["sessionId"] = json!(session);
        }
        let _ = self.out.send(Message::text(msg.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_screencast_frame_zero_copy_and_skips_other_messages() {
        let msg = r#"{"method":"Page.screencastFrame","params":{"data":"SGVsbG8=","metadata":{"offsetTop":0,"pageScaleFactor":1,"deviceWidth":1200,"deviceHeight":800,"scrollOffsetX":0,"scrollOffsetY":120},"sessionId":42},"sessionId":"sess-1"}"#;
        let frame = parse_screencast_frame(msg).expect("should parse screencastFrame");
        assert_eq!(frame.session_id, "sess-1");
        assert_eq!(frame.data, "SGVsbG8=");
        assert_eq!(frame.ack_id, 42);
        assert_eq!(frame.device_width, Some(1200.0));
        assert_eq!(frame.device_height, Some(800.0));

        assert!(parse_screencast_frame(r#"{"id":1,"result":{}}"#).is_none());
        assert!(parse_screencast_frame(r#"{"method":"Page.loadEventFired","params":{}}"#).is_none());
    }
}
