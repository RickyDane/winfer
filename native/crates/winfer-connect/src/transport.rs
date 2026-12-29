//! Transports carry frames (see `wire`) between two instances. The relay one reconnects
//! by itself; LAN ones are made per connection (`lan`).

use crate::keys::RoomKeys;
use crate::pulse::{CONNECT, LONGEST, PATIENCE, Patience, Pulse, SleepWatch};
use crate::wire::Packet;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

const MAX_BACKOFF_SECS: u64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    Relay,
    Lan,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TEvent {
    /// Connected (to the relay, or to the other instance on the LAN).
    Open,
    /// The relay's count of instances in the room (LAN connections are always 2).
    Presence(u32),
    /// The relay passes binary frames on (one from before closes the connection over them).
    TakesBinary,
    Frame(String),
    Binary(Vec<u8>),
    Closed { code: Option<u16>, error: Option<String> },
}

/// Sends frames on a transport; dropping it (or `stop`) closes it.
pub struct Transport {
    pub via: Via,
    out: mpsc::UnboundedSender<Packet>,
    stop: watch::Sender<bool>,
}

impl Transport {
    pub fn new(via: Via, out: mpsc::UnboundedSender<Packet>, stop: watch::Sender<bool>) -> Transport {
        Transport { via, out, stop }
    }

    pub fn send(&self, frame: impl Into<Packet>) -> bool {
        self.out.send(frame.into()).is_ok()
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn ws_base(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    }
}

pub fn relay_url(base: &str, room: &RoomKeys, inst: &str) -> String {
    format!("{}/r/{}?role=peer&inst={inst}&auth={}", ws_base(base), room.room, room.relay_auth)
}

/// `DELETE`s a relay room (revoke), closing it with 4001 for whoever is in it.
pub fn delete_room(base: &str, room: &RoomKeys) -> Result<(), String> {
    let url = format!("{}/r/{}?auth={}", base.trim().trim_end_matches('/'), room.room, room.relay_auth);
    match ureq::delete(&url).call() {
        Ok(_) | Err(ureq::Error::StatusCode(403)) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn message(packet: Packet) -> Message {
    match packet {
        Packet::Text(t) => Message::text(t),
        Packet::Binary(b) => Message::binary(b),
    }
}

/// Keeps a relay connection up until stopped, reporting through `events`.
pub fn relay(rt: &tokio::runtime::Handle, base: &str, room: &RoomKeys, inst: &str, events: mpsc::UnboundedSender<TEvent>) -> Transport {
    relay_with(rt, relay_url(base, room, inst), events, PATIENCE)
}

fn relay_with(rt: &tokio::runtime::Handle, url: String, events: mpsc::UnboundedSender<TEvent>, patience: Patience) -> Transport {
    let (out, mut rx) = mpsc::unbounded_channel::<Packet>();
    let (stop, mut stopped) = watch::channel(false);
    rt.spawn(async move {
        let mut backoff = 1;
        let mut sleep = SleepWatch::new();
        loop {
            if *stopped.borrow() {
                break;
            }
            // Frames queued while offline belong to a handshake that's gone.
            while rx.try_recv().is_ok() {}
            let connect = tokio::select! {
                // No Nagle: a small frame would wait for the answer to the one before it.
                r = tokio::time::timeout(CONNECT, tokio_tungstenite::connect_async_with_config(url.as_str(), None, true)) => r,
                _ = stopped.changed() => break,
            };
            let mut code = None;
            let error = match connect {
                Ok(Ok((ws, _))) => {
                    backoff = 1;
                    let _ = events.send(TEvent::Open);
                    let (mut sink, mut stream) = ws.split();
                    let mut pulse = Pulse::new(patience);
                    let mut tick = tokio::time::interval(Duration::from_secs(1).min(patience.ping));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    loop {
                        tokio::select! {
                            frame = stream.next() => {
                                pulse.heard(matches!(&frame, Some(Ok(Message::Text(t))) if t.as_str() == "pong"));
                                match frame {
                                    Some(Ok(Message::Text(text))) => {
                                        let text = text.as_str();
                                        if text == "pong" {
                                        } else if text.starts_with('{') {
                                            if let Ok(v) = serde_json::from_str::<Value>(text) && v["t"] == "presence" {
                                                if v["bin"] == true {
                                                    let _ = events.send(TEvent::TakesBinary);
                                                }
                                                let _ = events.send(TEvent::Presence(v["peers"].as_u64().unwrap_or(0) as u32));
                                            }
                                        } else {
                                            let _ = events.send(TEvent::Frame(text.to_string()));
                                        }
                                    }
                                    Some(Ok(Message::Binary(sealed))) => {
                                        let _ = events.send(TEvent::Binary(sealed.into()));
                                    }
                                    Some(Ok(Message::Close(frame))) => {
                                        code = frame.map(|f: CloseFrame| u16::from(f.code));
                                        break None;
                                    }
                                    None => break None,
                                    Some(Ok(_)) => {}
                                    Some(Err(e)) => break Some(e.to_string()),
                                }
                            }
                            out = rx.recv() => {
                                let Some(out) = out else { break None };
                                pulse.sent += out.size() as u64;
                                if let Err(e) = in_time(sink.feed(message(out))).await {
                                    break Some(e);
                                }
                                let mut err = None;
                                for _ in 0..16 {
                                    let Ok(more) = rx.try_recv() else { break };
                                    pulse.sent += more.size() as u64;
                                    if let Err(e) = in_time(sink.feed(message(more))).await {
                                        err = Some(e);
                                        break;
                                    }
                                }
                                if let Some(e) = err {
                                    break Some(e);
                                }
                                if let Err(e) = in_time(sink.flush()).await {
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
                                return;
                            }
                        }
                    }
                }
                Ok(Err(tokio_tungstenite::tungstenite::Error::Http(r))) => Some(format!("relay answered {}", r.status())),
                Ok(Err(e)) => Some(e.to_string()),
                Err(_) => Some("the relay didn't answer in time".into()),
            };
            let _ = events.send(TEvent::Closed { code, error });
            // Revoked rooms (4001) stay closed; a replaced socket (4000) means this instance
            // connected again elsewhere, which the newer connection handles.
            if matches!(code, Some(4001) | Some(4000)) {
                break;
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
    Transport::new(Via::Relay, out, stop)
}

/// A write that doesn't get anywhere fails: the connection is dead, but the system still waits.
async fn in_time(write: impl Future<Output = Result<(), tokio_tungstenite::tungstenite::Error>>) -> Result<(), String> {
    match tokio::time::timeout(LONGEST, write).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("the relay stopped taking data".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_urls() {
        let room = RoomKeys { room: "R".into(), relay_auth: "A".into() };
        assert_eq!(relay_url("https://relay.example.dev/", &room, "I"), "wss://relay.example.dev/r/R?role=peer&inst=I&auth=A");
        assert_eq!(relay_url("http://localhost:8787", &room, "I"), "ws://localhost:8787/r/R?role=peer&inst=I&auth=A");
    }
    /// The network goes without a word: the connection stays open, but nothing comes through.
    #[test]
    fn a_silent_connection_is_replaced() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/", listener.local_addr().unwrap());
            let (tx, mut events) = mpsc::unbounded_channel();
            let patience = Patience { ping: Duration::from_millis(50), quiet: Duration::from_millis(400), woken: Duration::from_millis(100) };
            let _relay = relay_with(&tokio::runtime::Handle::current(), url, tx, patience);
            // The first answers its pings for a while, then never again.
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = tokio_tungstenite::accept_async(stream).await.unwrap();
            let since = Instant::now();
            while since.elapsed() < Duration::from_millis(800) {
                assert_eq!(first.next().await.unwrap().unwrap().to_text().unwrap(), "ping");
                first.send(Message::text("pong")).await.unwrap();
            }
            assert_eq!(events.recv().await, Some(TEvent::Open));
            assert!(events.try_recv().is_err(), "answered: it stays");
            let closed = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap();
            assert!(matches!(closed, Some(TEvent::Closed { code: None, error: Some(_) })), "{closed:?}");
            let second = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
            let _second = tokio_tungstenite::accept_async(second.0).await.unwrap();
            assert_eq!(events.recv().await, Some(TEvent::Open));
        });
    }
}
