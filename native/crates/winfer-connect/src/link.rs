//! One logical connection to a paired instance over the best transport it has: the relay is kept
//! up as the fallback, a LAN connection is preferred while it's there. Each transport runs its own
//! handshake. A direct connection that isn't on this network (a VPN, a public address) carries traffic only
//! if it answers no slower than the relay. When the transport carrying traffic changes, `LinkEvent::Up` fires again so the
//! layers above resubscribe (mirrors, terminals and chats re-snapshot; nothing is replayed). What's still on
//! its way over the slower relay then arrives before what follows on the direct connection ([`Order`]).

use crate::handshake::{Handshake, Role};
use crate::keys::PairKeys;
use crate::compact;
use crate::pulse::SleepWatch;
use crate::transport::{TEvent, Transport, Via};
use crate::wire::{self, Channel, Frame};
use serde::Serialize;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const HS_RETRY: Duration = Duration::from_secs(5);
/// Two sides that dial each other at once have to keep the same connection: this long, the one dialed by
/// the smaller id.
const DIAL_RACE: Duration = Duration::from_secs(10);
/// How much slower than the relay (ms) a direct connection may answer: one hop less is worth it.
const DIRECT_SLACK: u32 = 5;

/// `WINFER_CONNECT_TRACE=1` prints the link's steps to stderr.
fn trace(text: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("WINFER_CONNECT_TRACE").is_some()) {
        eprintln!("[link] {}", text());
    }
}

fn ping_every(via: Via) -> Duration {
    match via {
        Via::Lan => Duration::from_secs(5),
        Via::Relay => Duration::from_secs(30),
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LinkState {
    /// The transport carrying traffic: `lan`, `direct` (not on this network) or `relay`; None while
    /// the link is down.
    pub via: Option<&'static str>,
    pub relay_connected: bool,
    /// There's a direct connection, on this network or not, carrying traffic or not.
    pub lan: bool,
    /// It's on this network.
    #[serde(skip)]
    pub lan_near: bool,
    /// Where the peer listens, as far as that connection tells.
    #[serde(skip)]
    pub lan_addr: Option<SocketAddr>,
    /// The transport carrying traffic has post-quantum keys (both sides know handshake version 2).
    pub post_quantum: bool,
    pub rtt_ms: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum LinkEvent {
    Up { peer: String },
    Down { peer: String },
    Message { peer: String, msg: Value },
    /// Where the peer says it listens.
    Addrs { peer: String, addrs: Vec<String> },
    /// The relay room was deleted, or the peer said `bye`: the pairing is gone.
    Revoked { peer: String },
    /// State (transport, RTT, errors) changed.
    Changed { peer: String },
}

pub type OnLink = Arc<dyn Fn(LinkEvent) + Send + Sync>;
/// Where this instance listens (`ip:port`), for the peer to connect directly.
pub type MyAddrs = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// How a direct connection came about.
#[derive(Clone, Copy, Debug)]
pub struct LanInfo {
    /// This instance dialed it.
    pub dialed: bool,
    /// The other end is on this network, not behind a VPN or the internet.
    pub near: bool,
    /// Where the peer listens, if known.
    pub addr: Option<SocketAddr>,
}

enum Cmd {
    Send(Value),
    AddLan(Transport, mpsc::UnboundedReceiver<TEvent>, LanInfo),
    Stop,
}

pub struct Link {
    pub peer: String,
    cmds: mpsc::UnboundedSender<Cmd>,
    pub state: Arc<Mutex<LinkState>>,
}

impl Link {
    /// Messages sent while the link is down are dropped; callers resend on `Up`.
    pub fn send(&self, msg: Value) {
        let _ = self.cmds.send(Cmd::Send(msg));
    }

    /// Hands over a LAN connection to this peer (dialed or accepted).
    pub fn add_lan(&self, transport: Transport, events: mpsc::UnboundedReceiver<TEvent>, info: LanInfo) {
        let _ = self.cmds.send(Cmd::AddLan(transport, events, info));
    }

    pub fn is_up(&self) -> bool {
        self.state.lock().unwrap().via.is_some()
    }

    pub fn state(&self) -> LinkState {
        self.state.lock().unwrap().clone()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.cmds.send(Cmd::Stop);
    }
}

/// How long messages wait for the ones sent before them over the relay.
const LATE: Duration = Duration::from_secs(2);

/// Keeps messages in order when the peer moves from the relay to a direct connection: its last word on
/// the relay is `_moved {n}`, its first on the new path `_here {n}`. What follows that waits for the former.
#[derive(Default)]
struct Order {
    /// The newest `_moved`.
    moved: u64,
    held: Option<Held>,
}

struct Held {
    n: u64,
    since: Instant,
    messages: Vec<Value>,
}

impl Order {
    fn here(&mut self, n: u64) {
        if n > self.moved {
            let messages = self.held.take().map(|h| h.messages).unwrap_or_default();
            self.held = Some(Held { n, since: Instant::now(), messages });
        }
    }

    fn moved(&mut self, n: u64) {
        self.moved = self.moved.max(n);
    }

    /// The message, unless it has to wait.
    fn take(&mut self, via: Via, msg: Value) -> Option<Value> {
        match &mut self.held {
            Some(h) if via == Via::Lan => {
                h.messages.push(msg);
                None
            }
            _ => Some(msg),
        }
    }

    /// Those that waited long enough: the relay is done, gone, or too slow.
    fn release(&mut self, relay_gone: bool) -> Vec<Value> {
        let moved = self.moved;
        self.held.take_if(|h| relay_gone || h.n <= moved || h.since.elapsed() > LATE).map(|h| h.messages).unwrap_or_default()
    }
}

struct Path {
    via: Via,
    transport: Transport,
    hs: Handshake,
    channel: Option<Channel>,
    present: bool,
    hs_sent: Option<Instant>,
    ping_sent: Option<(u64, Instant)>,
    last_ping: Instant,
    missed: u32,
    /// The transport takes binary frames.
    binary: bool,
    rtt: Option<u32>,
    /// The quickest answer on this channel.
    best_rtt: Option<u32>,
    lan: LanInfo,
    since: Instant,
}

impl Path {
    fn new(via: Via, transport: Transport, me: &str, peer: &str, keys: PairKeys) -> Path {
        Path { via, transport, hs: Handshake::new(me, peer, keys), channel: None, present: false, hs_sent: None, ping_sent: None, last_ping: Instant::now(), missed: 0, binary: via == Via::Lan, rtt: None, best_rtt: None, lan: LanInfo { dialed: false, near: true, addr: None }, since: Instant::now() }
    }

    fn start(&mut self) {
        trace(|| format!("{:?} start ({:?})", self.via, self.hs.role));
        self.channel = None;
        self.missed = 0;
        self.ping_sent = None;
        let hello = self.hs.start();
        self.hs_sent = Some(Instant::now());
        self.transport.send(wire::handshake(&hello));
    }

    /// Pings the peer: at once on a new channel (`addrs`: with where this instance listens).
    fn ping(&mut self, addrs: Option<Vec<String>>) {
        let ts = now_ms();
        self.last_ping = Instant::now();
        self.ping_sent = Some((ts, Instant::now()));
        let mut ping = json!({"t": "_ping", "ts": ts, "caps": [compact::CAP]});
        if let Some(addrs) = addrs.filter(|a| !a.is_empty()) {
            ping["addrs"] = json!(addrs);
        }
        self.send(ping);
    }

    fn ponged(&mut self, ms: u32) {
        self.missed = 0;
        self.rtt = Some(ms);
        self.best_rtt = Some(self.best_rtt.map_or(ms, |b| b.min(ms)));
    }

    /// Whether this direct connection should carry traffic (it does already: `carries`).
    fn beats(&self, relay: &Path, carries: bool) -> bool {
        self.channel.is_some()
            && (self.lan.near || carries || relay.channel.is_none() || matches!((self.best_rtt, relay.best_rtt), (Some(d), Some(r)) if d <= r + DIRECT_SLACK))
    }

    fn send(&mut self, msg: Value) -> bool {
        let Some(channel) = self.channel.as_mut() else { return false };
        for frame in channel.send(msg, self.binary) {
            if !self.transport.send(frame) {
                return false;
            }
        }
        true
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Starts the link task: `relay` is the always-on relay transport and its events.
pub fn spawn(rt: &tokio::runtime::Handle, me: String, peer: String, keys: PairKeys, relay: (Transport, mpsc::UnboundedReceiver<TEvent>), addrs: MyAddrs, on: OnLink) -> Link {
    let (cmds, mut cmd_rx) = mpsc::unbounded_channel();
    let state = Arc::new(Mutex::new(LinkState::default()));
    let shared = state.clone();
    let peer_id = peer.clone();
    rt.spawn(async move {
        let (relay_t, mut relay_rx) = relay;
        let mut relay = Path::new(Via::Relay, relay_t, &me, &peer, keys.clone());
        let mut lan: Option<(Path, mpsc::UnboundedReceiver<TEvent>)> = None;
        let mut active: Option<Via> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut sleep = SleepWatch::new();
        // The state last reported, so data frames and ticks don't each fire Changed.
        let mut reported = LinkState::default();

        // Which ready path carries traffic; fires Up/Down/Changed as that changes.
        let settle = |relay: &mut Path, lan: &mut Option<(Path, mpsc::UnboundedReceiver<TEvent>)>, active: &mut Option<Via>, reported: &mut LinkState| {
            let best = if lan.as_ref().is_some_and(|(p, _)| p.beats(relay, *active == Some(Via::Lan))) {
                Some(Via::Lan)
            } else if relay.channel.is_some() {
                Some(Via::Relay)
            } else {
                None
            };
            // A peer that says what it reads knows these, too.
            if (*active, best) == (Some(Via::Relay), Some(Via::Lan))
                && relay.channel.as_ref().is_some_and(|c| c.compact)
                && let Some((direct, _)) = lan.as_mut()
            {
                let n = now_ms();
                relay.send(json!({"t": "_moved", "n": n}));
                direct.send(json!({"t": "_here", "n": n}));
            }
            let (relay, lan) = (&*relay, &*lan);
            let carrying = match best {
                Some(Via::Lan) => lan.as_ref().map(|(p, _)| p),
                Some(Via::Relay) => Some(relay),
                None => None,
            };
            let now = {
                let mut s = shared.lock().unwrap();
                s.post_quantum = carrying.and_then(|p| p.channel.as_ref()).is_some_and(|c| c.post_quantum);
                s.via = carrying.map(|p| match p.via {
                    Via::Relay => "relay",
                    Via::Lan if p.lan.near => "lan",
                    Via::Lan => "direct",
                });
                // While it's down, the last one stays.
                s.rtt_ms = carrying.map_or(s.rtt_ms, |p| p.rtt);
                let direct = lan.as_ref().map(|(p, _)| p).filter(|p| p.channel.is_some());
                s.lan = direct.is_some();
                s.lan_near = direct.is_some_and(|p| p.lan.near);
                s.lan_addr = direct.and_then(|p| p.lan.addr);
                s.clone()
            };
            if best != *active {
                trace(|| format!("active {:?} -> {best:?}", *active));
                *active = best;
                on(if best.is_some() { LinkEvent::Up { peer: peer.clone() } } else { LinkEvent::Down { peer: peer.clone() } });
            }
            if now != *reported {
                *reported = now;
                on(LinkEvent::Changed { peer: peer.clone() });
            }
        };

        // Handles one transport event on a path; returns false when the pairing is revoked.
        let handle = |path: &mut Path, ev: TEvent, shared: &Mutex<LinkState>, order: &mut Order| -> Result<(), ()> {
            match ev {
                TEvent::Open => {
                    if path.via == Via::Relay {
                        path.binary = false;
                        shared.lock().unwrap().relay_connected = true;
                    }
                }
                TEvent::TakesBinary => path.binary = true,
                TEvent::Presence(n) => {
                    let present = n >= 2;
                    if present && !path.present {
                        path.present = true;
                        path.start();
                    } else if !present {
                        path.present = false;
                        path.channel = None;
                    }
                }
                TEvent::Closed { code, error } => {
                    trace(|| format!("{:?} closed {code:?} {error:?}", path.via));
                    path.present = false;
                    path.channel = None;
                    if path.via == Via::Relay {
                        let mut s = shared.lock().unwrap();
                        s.relay_connected = false;
                        s.error = error;
                    }
                    if code == Some(4001) {
                        return Err(());
                    }
                }
                ev @ (TEvent::Frame(_) | TEvent::Binary(_)) => match if let TEvent::Frame(text) = &ev { wire::parse(text) } else if let TEvent::Binary(sealed) = ev { Some(Frame::Data(sealed)) } else { None } {
                    Some(Frame::Handshake(msg)) => {
                        trace(|| format!("{:?} got {}", path.via, msg["t"]));
                        let step = path.hs.on_message(&msg);
                        match step {
                        Ok(step) => {
                            if let Some(reply) = step.reply {
                                path.transport.send(wire::handshake(&reply));
                            }
                            if msg["t"] == "hs0" {
                                // The responder lost its side: whatever channel we had is over.
                                path.channel = None;
                                path.hs_sent = Some(Instant::now());
                            } else if step.channel.is_some() {
                                path.channel = step.channel;
                                path.hs_sent = None;
                                path.missed = 0;
                                (path.rtt, path.best_rtt) = (None, None);
                                shared.lock().unwrap().error = None;
                                // How far the peer is, and what both can do: known one round trip from now.
                                path.ping(Some(addrs()));
                            } else if path.hs.role == Role::Responder {
                                // Answered a new hs1: the old channel is over.
                                path.channel = None;
                            }
                        }
                        Err(e) => {
                            trace(|| format!("{:?} handshake error {e:?}", path.via));
                            shared.lock().unwrap().error = Some(format!("handshake: {e:?}"));
                        }
                        }
                    }
                    Some(Frame::Data(sealed)) => {
                        let Some(channel) = path.channel.as_mut() else {
                            trace(|| format!("{:?} data without a channel, dropped", path.via));
                            return Ok(());
                        };
                        match channel.receive(&sealed) {
                            Ok(Some(msg)) => {
                                match msg["t"].as_str() {
                                    Some("_ping") => {
                                        // Never taken back: an older peer doesn't say anything.
                                        channel.compact |= msg["caps"].as_array().is_some_and(|c| c.iter().any(|c| c == compact::CAP));
                                        path.send(json!({"t": "_pong", "ts": msg["ts"]}));
                                        if let Some(at) = msg["addrs"].as_array() {
                                            on(LinkEvent::Addrs { peer: peer.clone(), addrs: at.iter().filter_map(|a| a.as_str().map(str::to_string)).collect() });
                                        }
                                    }
                                    Some("_pong") => {
                                        if let Some((ts, at)) = path.ping_sent.take()
                                            && msg["ts"].as_u64() == Some(ts)
                                        {
                                            path.ponged(at.elapsed().as_millis() as u32);
                                        }
                                    }
                                    Some("bye") => return Err(()),
                                    Some("_here") => order.here(msg["n"].as_u64().unwrap_or(0)),
                                    Some("_moved") => order.moved(msg["n"].as_u64().unwrap_or(0)),
                                    _ => {
                                        if let Some(msg) = order.take(path.via, msg) {
                                            on(LinkEvent::Message { peer: peer.clone(), msg });
                                        }
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(e) => {
                                trace(|| format!("{:?} open failed {e:?}", path.via));
                                // Out of step: start over.
                                path.channel = None;
                                if path.present {
                                    path.start();
                                }
                            }
                        }
                    }
                    None => {}
                },
            }
            Ok(())
        };

        let mut order = Order::default();
        let revoked = loop {
            let lan_ev = async {
                match lan.as_mut() {
                    Some((_, rx)) => rx.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                ev = relay_rx.recv() => {
                    let Some(ev) = ev else { break false };
                    if handle(&mut relay, ev, &shared, &mut order).is_err() { break true; }
                }
                ev = lan_ev => {
                    match ev {
                        Some(ev) => {
                            let (path, _) = lan.as_mut().expect("lan path");
                            if handle(path, ev, &shared, &mut order).is_err() { break true; }
                            if !path.present && path.channel.is_none() && path.hs_sent.is_none() {
                                lan = None;
                            }
                        }
                        None => lan = None,
                    }
                }
                cmd = cmd_rx.recv() => match cmd {
                    Some(Cmd::Send(msg)) => {
                        trace(|| format!("send {} via {active:?}", msg["t"]));
                        let bye = msg["t"] == "bye";
                        let sent = match active {
                            Some(Via::Lan) => lan.as_mut().is_some_and(|(p, _)| p.send(msg)),
                            Some(Via::Relay) => relay.send(msg),
                            None => false,
                        };
                        if !sent && bye {
                            // Best effort on whatever is up.
                            relay.send(json!({"t": "bye"}));
                        }
                    }
                    Some(Cmd::AddLan(transport, rx, info)) => {
                        trace(|| format!("add LAN (had one: {})", lan.is_some()));
                        // A working LAN path stays: anyone on the network can say hello with a
                        // paired id, and only the handshake would prove it. A dead one goes after
                        // three silent pings, and the other side dials again. Only one on this network
                        // takes the place of one that isn't.
                        let by_smaller = |i: &LanInfo| i.dialed == (relay.hs.role == Role::Initiator);
                        let keep = lan.as_ref().is_some_and(|(p, _)| {
                            if p.channel.is_some() { p.lan.near || !info.near } else { p.since.elapsed() < DIAL_RACE && by_smaller(&p.lan) && !by_smaller(&info) }
                        });
                        if keep {
                            transport.stop();
                            continue;
                        }
                        let mut path = Path::new(Via::Lan, transport, &me, &peer, keys.clone());
                        path.present = true;
                        path.lan = info;
                        path.start();
                        lan = Some((path, rx));
                    }
                    Some(Cmd::Stop) | None => {
                        relay.transport.stop();
                        if let Some((p, _)) = &lan { p.transport.stop(); }
                        return;
                    }
                },
                _ = tick.tick() => {
                    if sleep.slept() && let Some((p, _)) = lan.as_mut() && p.channel.is_some() {
                        // Probably on another network now: one unanswered ping is enough. (The relay's
                        // transport looks after itself.)
                        p.missed = 2;
                        p.ping(None);
                    }
                    let mut paths: Vec<&mut Path> = vec![&mut relay];
                    if let Some((p, _)) = lan.as_mut() { paths.push(p); }
                    for path in paths {
                        if path.present && path.channel.is_none() && path.hs_sent.is_none_or(|t| t.elapsed() > HS_RETRY) {
                            path.start();
                        }
                        if path.channel.is_some() && path.last_ping.elapsed() >= ping_every(path.via) {
                            if path.ping_sent.is_some() {
                                path.missed += 1;
                            }
                            if path.missed >= 3 {
                                // Silent for three pings: this path is dead.
                                path.channel = None;
                                if path.via == Via::Lan { path.present = false; path.transport.stop(); }
                                continue;
                            }
                            // Addresses change; on the relay they're worth telling again.
                            path.ping((path.via == Via::Relay).then(|| addrs()));
                        }
                    }
                    if lan.as_ref().is_some_and(|(p, _)| !p.present && p.channel.is_none()) {
                        lan = None;
                    }
                }
            }
            for msg in order.release(relay.channel.is_none()) {
                on(LinkEvent::Message { peer: peer.clone(), msg });
            }
            settle(&mut relay, &mut lan, &mut active, &mut reported);
        };
        shared.lock().unwrap().via = None;
        if revoked {
            on(LinkEvent::Revoked { peer: peer.clone() });
        } else if active.is_some() {
            on(LinkEvent::Down { peer: peer.clone() });
        }
    });
    Link { peer: peer_id, cmds, state }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(msgs: Vec<Value>) -> Vec<u64> {
        msgs.iter().map(|m| m.as_u64().unwrap()).collect()
    }

    #[test]
    fn what_the_relay_still_carries_comes_first() {
        let mut o = Order::default();
        o.here(5);
        assert_eq!(o.take(Via::Lan, json!(3)), None);
        assert_eq!(o.take(Via::Relay, json!(1)), Some(json!(1)));
        assert_eq!(o.take(Via::Lan, json!(4)), None);
        assert!(o.release(false).is_empty());
        o.moved(5);
        assert_eq!(numbers(o.release(false)), [3, 4]);
        assert_eq!(o.take(Via::Lan, json!(5)), Some(json!(5)));
        // The relay was quicker: nothing waits.
        o.moved(6);
        o.here(6);
        assert_eq!(o.take(Via::Lan, json!(6)), Some(json!(6)));
        // It went before it was done: nothing waits for good.
        o.here(7);
        assert_eq!(o.take(Via::Lan, json!(7)), None);
        assert_eq!(numbers(o.release(true)), [7]);
    }
}
