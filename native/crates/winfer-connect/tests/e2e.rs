#![allow(clippy::result_large_err)]
//! Two Connect services pair and talk through an in-process stand-in for the relay
//! (`relay/src/index.ts`, peer rooms only).

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use winfer_connect::pairing::{Kind, Paired};
use winfer_connect::peers::{Peer, Persist};
use winfer_connect::store::SecretStore;
use winfer_connect::keys::PairKeys;
use winfer_connect::{Connect, Event, PairStatus, link, transport};

type Rooms = Arc<Mutex<HashMap<String, Vec<(u64, mpsc::UnboundedSender<Message>)>>>>;

fn presence(rooms: &Rooms, room: &str, binary: bool) {
    let rooms = rooms.lock().unwrap();
    let sockets = rooms.get(room).cloned().unwrap_or_default();
    let mut frame = json!({"t": "presence", "peers": sockets.len()});
    if binary {
        frame["bin"] = json!(true);
    }
    let frame = frame.to_string();
    for (_, tx) in sockets {
        let _ = tx.send(Message::text(frame.clone()));
    }
}

/// Starts the fake relay; returns its http:// URL.
fn fake_relay(rt: &tokio::runtime::Runtime) -> String {
    relay_seeing(rt, true, Arc::default())
}

/// The same, taking binary frames or not (`binary`: one from before) and noting what it passes on: how
/// many text and binary data frames.
fn relay_seeing(rt: &tokio::runtime::Runtime, binary: bool, seen: Arc<Mutex<(usize, usize)>>) -> String {
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();
    let rooms: Rooms = Arc::default();
    rt.spawn(async move {
        let mut seq = 0u64;
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            seq += 1;
            let id = seq;
            let rooms = rooms.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let path = Arc::new(Mutex::new(String::new()));
                let p = path.clone();
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, move |req: &Request, res: Response| {
                    *p.lock().unwrap() = req.uri().path().to_string();
                    Ok(res)
                })
                .await
                else {
                    return;
                };
                let room = path.lock().unwrap().trim_start_matches("/r/").to_string();
                let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
                rooms.lock().unwrap().entry(room.clone()).or_default().push((id, tx));
                presence(&rooms, &room, binary);
                let (mut sink, mut stream) = ws.split();
                loop {
                    tokio::select! {
                        out = rx.recv() => match out {
                            Some(m) => { if sink.send(m).await.is_err() { break; } }
                            None => break,
                        },
                        msg = stream.next() => match msg {
                            Some(Ok(Message::Text(t))) => {
                                if t.as_str() == "ping" { let _ = sink.send(Message::text("pong")).await; continue; }
                                if t.as_str().starts_with('{') { continue; }
                                if !t.as_str().starts_with("h.") { seen.lock().unwrap().0 += 1; }
                                let peers = rooms.lock().unwrap().get(&room).cloned().unwrap_or_default();
                                for (pid, ptx) in peers { if pid != id { let _ = ptx.send(Message::Text(t.clone())); } }
                            }
                            Some(Ok(Message::Binary(b))) => {
                                if !binary { break; }
                                seen.lock().unwrap().1 += 1;
                                let peers = rooms.lock().unwrap().get(&room).cloned().unwrap_or_default();
                                for (pid, ptx) in peers { if pid != id { let _ = ptx.send(Message::Binary(b.clone())); } }
                            }
                            Some(Ok(_)) => {}
                            _ => break,
                        }
                    }
                }
                if let Some(v) = rooms.lock().unwrap().get_mut(&room) {
                    v.retain(|(pid, _)| *pid != id);
                }
                presence(&rooms, &room, binary);
            });
        }
    });
    format!("http://{addr}")
}

struct Node {
    connect: Connect,
    events: Arc<Mutex<Vec<Event>>>,
}

fn node(name: &str, kind: Kind, relay: &str) -> Node {
    let dir = std::env::temp_dir().join(format!("wc-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let sink = events.clone();
    let connect = Connect::new(Persist::new(&dir, SecretStore::memory()), kind, Arc::new(move |e| sink.lock().unwrap().push(e)));
    connect.rename(name);
    connect.set_relay_url(relay).unwrap();
    // Off by default on a desktop (on for a server); these tests use it.
    assert_eq!(connect.config().enabled, kind == Kind::Server);
    connect.set_enabled(true);
    Node { connect, events }
}

fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn code(n: &Node) -> Option<String> {
    match n.connect.status().pairing {
        Some(PairStatus::Code { code, .. }) => Some(code),
        _ => None,
    }
}

#[test]
fn pair_by_link_talk_and_revoke() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let desk = node("desk", Kind::Desktop, &relay);
    let server = node("server", Kind::Server, &relay);

    let link = desk.connect.pair_create_link();
    server.connect.pair_join_link(&link, true).unwrap();

    let (a, b) = (wait("desk code", || code(&desk)), wait("server code", || code(&server)));
    assert_eq!(a, b, "both screens show the same code");
    desk.connect.pair_confirm();

    let peers = wait("pairing stored on both", || {
        let (d, s) = (desk.connect.peers(), server.connect.peers());
        (d.len() == 1 && s.len() == 1).then_some((d, s))
    });
    assert_eq!(peers.0[0].name, "server");
    assert_eq!(peers.0[0].kind, Kind::Server);
    assert_eq!(peers.1[0].name, "desk");
    let (server_id, desk_id) = (peers.0[0].peer_id.clone(), peers.1[0].peer_id.clone());

    wait("links up", || (desk.connect.is_up(&server_id) && server.connect.is_up(&desk_id)).then_some(()));
    // On the relay, or by now directly: they told each other where they listen.
    assert!(desk.connect.status().peers[0].link.via.is_some());
    assert!(desk.connect.status().peers[0].link.post_quantum && server.connect.status().peers[0].link.post_quantum);

    desk.connect.send(&server_id, json!({"t": "hello", "x": 1}));
    let big = "y".repeat(1_500_000);
    server.connect.send(&desk_id, json!({"t": "big", "s": big}));
    wait("server gets hello", || {
        server.events.lock().unwrap().iter().any(|e| matches!(e, Event::Message { msg, .. } if msg["t"] == "hello")).then_some(())
    });
    wait("desk gets the chunked message", || {
        desk.events.lock().unwrap().iter().any(|e| matches!(e, Event::Message { msg, .. } if msg["s"].as_str().map(str::len) == Some(1_500_000))).then_some(())
    });

    // Once more: it's refused, and the pairing before doesn't look like this one's success.
    assert!(matches!(server.connect.status().pairing, Some(PairStatus::Done { .. })));
    assert!(server.connect.pair_join_link(&desk.connect.pair_create_link(), true).unwrap_err().contains("Already paired"));
    assert_eq!(server.connect.status().pairing, None);

    server.connect.revoke(&desk_id);
    assert!(server.connect.peers().is_empty());
    wait("desk drops the pairing after bye", || desk.connect.peers().is_empty().then_some(()));
}

fn port(n: &Node) -> u16 {
    wait("LAN listener", || n.connect.status().lan_port)
}

#[test]
fn lan_pairing_and_link_switching() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let a = node("lan-a", Kind::Desktop, &relay);
    let b = node("lan-b", Kind::Desktop, &relay);
    a.connect.start();
    b.connect.start();
    let b_port = port(&b);

    // A asks B over the LAN; B gets an incoming request with the same code.
    a.connect.pair_address(&format!("127.0.0.1:{b_port}")).unwrap();
    let (ca, cb) = (wait("a code", || code(&a)), wait("b code", || code(&b)));
    assert_eq!(ca, cb);
    assert!(matches!(b.connect.status().pairing, Some(PairStatus::Code { incoming: true, .. })));
    a.connect.pair_confirm();
    b.connect.pair_confirm();
    let (a_id, b_id) = wait("paired", || {
        let (pa, pb) = (a.connect.peers(), b.connect.peers());
        (pa.len() == 1 && pb.len() == 1).then(|| (pb[0].peer_id.clone(), pa[0].peer_id.clone()))
    });

    // Up on the relay first; then a LAN connection takes over.
    wait("relay link", || (a.connect.is_up(&b_id) && b.connect.is_up(&a_id)).then_some(()));
    let rt2 = rt.handle().clone();
    let (t, ev) = rt.block_on(winfer_connect::lan::dial(&rt2, format!("127.0.0.1:{b_port}").parse().unwrap(), &a_id, winfer_connect::lan::Want::Link)).unwrap();
    let info = winfer_connect::link::LanInfo { dialed: true, near: true, addr: None };
    assert!(a.connect.add_lan(&b_id, t, ev, info));
    wait("both on the LAN", || {
        let (sa, sb) = (a.connect.status(), b.connect.status());
        (sa.peers[0].link.via == Some("lan") && sb.peers[0].link.via == Some("lan")).then_some(())
    });
    a.connect.send(&b_id, json!({"t": "over-lan"}));
    wait("message over the LAN", || {
        b.events.lock().unwrap().iter().any(|e| matches!(e, Event::Message { msg, .. } if msg["t"] == "over-lan")).then_some(())
    });

    // Turning Connect off on B closes its LAN side; A falls back to... nothing (B is gone entirely).
    b.connect.set_enabled(false);
    wait("A notices", || (!a.connect.is_up(&b_id)).then_some(()));
    b.connect.set_enabled(true);
    wait("back on the relay", || a.connect.is_up(&b_id).then_some(()));
}

#[test]
fn a_stranger_cant_open_a_link_over_the_lan() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let b = node("lan-c", Kind::Desktop, &relay);
    b.connect.start();
    let b_port = port(&b);
    let rt2 = rt.handle().clone();
    // Not paired: the hello is accepted, but nothing listens for it and no link appears.
    let (t, _ev) = rt.block_on(winfer_connect::lan::dial(&rt2, format!("127.0.0.1:{b_port}").parse().unwrap(), &"Z".repeat(22), winfer_connect::lan::Want::Link)).unwrap();
    drop(t);
    std::thread::sleep(Duration::from_millis(200));
    assert!(b.connect.status().peers.is_empty());
}

#[test]
fn turning_connect_off_closes_the_lan_port() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let b = node("lan-off", Kind::Desktop, &relay);
    b.connect.start();
    let first = port(&b);
    b.connect.set_enabled(false);
    b.connect.set_enabled(true);
    // Peers know the old address: it listens there again.
    assert_eq!(port(&b), first);
    assert!(std::net::TcpStream::connect(("127.0.0.1", first)).is_ok());
    b.connect.set_enabled(false);
    wait("port closed", || std::net::TcpStream::connect(("127.0.0.1", first)).is_err().then_some(()));
    // Somebody else has it meanwhile (here or in another test): any other will do.
    let _taken = std::net::TcpListener::bind(("0.0.0.0", first));
    b.connect.set_enabled(true);
    assert_ne!(port(&b), first);
}

/// Neither advertises, so mDNS finds nobody: over the relay they tell each other where they listen, and
/// connect there. The address is kept for the next start.
#[test]
fn told_addresses_lead_to_a_direct_connection() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let (a, b) = (node("told-a", Kind::Desktop, &relay), node("told-b", Kind::Desktop, &relay));
    for n in [&a, &b] {
        n.connect.set_discoverable(false);
        n.connect.start();
        port(n);
    }
    paired(&a, &b);
    let via = |n: &Node| n.connect.status().peers[0].link.via;
    wait("direct on both", || (via(&a) == Some("lan") && via(&b) == Some("lan")).then_some(()));
    let last = wait("address kept", || {
        let (la, lb) = (a.connect.peers()[0].last_addr.clone(), b.connect.peers()[0].last_addr.clone());
        // The one that was dialed knows it by what the other said.
        Some((la?, lb?))
    });
    assert!(last.0.ends_with(&format!(":{}", port(&b))) && last.1.ends_with(&format!(":{}", port(&a))), "{last:?}");
}

/// Small frames where the relay takes them, text through one from before; the messages are the same.
#[test]
fn frames_are_binary_only_where_the_relay_takes_them() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    for binary in [true, false] {
        let seen: Arc<Mutex<(usize, usize)>> = Arc::default();
        let relay = relay_seeing(&rt, binary, seen.clone());
        // Bare links: two services on one machine would soon talk directly.
        let keys = PairKeys::derive(&[5; 32]);
        let got: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let link = |me: &str, peer: &str| {
            let (tx, rx) = mpsc::unbounded_channel();
            let transport = transport::relay(rt.handle(), &relay, &keys.room, me, tx);
            let got = got.clone();
            let on: link::OnLink = Arc::new(move |e| {
                if let link::LinkEvent::Message { msg, .. } = e {
                    got.lock().unwrap().push(msg);
                }
            });
            link::spawn(rt.handle(), me.into(), peer.into(), keys.clone(), (transport, rx), Arc::new(Vec::new), on)
        };
        let (ia, ib) = ("A".repeat(22), "B".repeat(22));
        let (a, b) = (link(&ia, &ib), link(&ib, &ia));
        // Known one round trip after the link is up, along with what the other reads.
        wait("round trips measured", || a.state().rtt_ms.and(b.state().rtt_ms));
        let before = *seen.lock().unwrap();
        let msg = json!({"t": "term.out", "paneId": "p", "data": "aGVsbG8gaGVsbG8="});
        a.send(msg.clone());
        wait("message", || (got.lock().unwrap().first() == Some(&msg)).then_some(()));
        let after = *seen.lock().unwrap();
        assert_eq!((after.0 - before.0, after.1 - before.1), if binary { (0, 1) } else { (1, 0) });
        // In several frames: random, so that compressing doesn't make it fit in one.
        let noise: String = (0..50_000).map(|_| winfer_connect::crypto::b64(&winfer_connect::crypto::random::<24>())).collect();
        let big = json!({"t": "big", "s": noise});
        b.send(big.clone());
        wait("chunked message", || (got.lock().unwrap().last() == Some(&big)).then_some(()));
        let chunked = *seen.lock().unwrap();
        assert!(if binary { chunked.1 - after.1 } else { chunked.0 - after.0 } > 1);
    }
}

#[test]
fn peers_that_couldnt_be_read_are_kept_and_read_again() {
    let dir = std::env::temp_dir().join(format!("wc-e2e-unread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("secrets.json");
    let persist = || Persist::new(&dir, SecretStore::file(&file, "connect"));
    let paired = |id: &str| Paired { peer_id: id.repeat(22), name: id.into(), kind: Kind::Server, pair_key: [4; 32] };
    let names = |peers: Vec<Peer>| peers.into_iter().map(|p| p.name).collect::<Vec<_>>();
    persist().save_peers(&mut persist().config(), &[Peer::from_paired(&paired("old"), 7)]).unwrap();

    // What isn't text can't be read, like a keychain the user said no to.
    let away = dir.join("away.json");
    std::fs::rename(&file, &away).unwrap();
    std::fs::write(&file, [0xff]).unwrap();
    let connect = Connect::new(persist(), Kind::Desktop, Arc::new(|_| {}));
    connect.start();
    assert!(connect.status().unread.is_some() && connect.peers().is_empty());
    assert!(connect.read_again().is_err());
    connect.add_peer(paired("new"), None);
    assert!(persist().config().has_peers);

    // In one step: the new peer is being saved in the background, which mustn't find no file at all.
    std::fs::rename(&away, &file).unwrap();
    connect.read_again().unwrap();
    assert_eq!((names(connect.peers()), connect.unread()), (vec!["old".to_string(), "new".into()], None));
    wait("both stored", || (names(persist().peers(&persist().config()).unwrap()) == ["old", "new"]).then_some(()));
    let _ = std::fs::remove_dir_all(dir);
}

/// Pairs two nodes and waits until they're connected.
fn paired(a: &Node, b: &Node) {
    let (ia, ib) = (a.connect.me().id, b.connect.me().id);
    b.connect.pair_join_link(&a.connect.pair_create_link_with(true), true).unwrap();
    wait("links up", || (a.connect.is_up(&ib) && b.connect.is_up(&ia)).then_some(()));
    a.connect.pair_dismiss();
    b.connect.pair_dismiss();
}

/// The machine called `name`, once `n` can be linked with it.
fn linkable(n: &Node, name: &str) -> winfer_connect::Linkable {
    wait(name, || n.connect.linkable().into_iter().find(|l| l.name == name && l.up && l.ready))
}

fn notices(n: &Node) -> Vec<String> {
    n.events.lock().unwrap().iter().filter_map(|e| if let Event::Notice { text, .. } = e { Some(text.clone()) } else { None }).collect()
}

fn error(n: &Node) -> Option<String> {
    n.connect.status().linking.and_then(|l| l.error)
}

#[test]
fn a_desktop_introduces_its_machines() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let (studio, book, server, pc) = (node("studio", Kind::Desktop, &relay), node("book", Kind::Desktop, &relay), node("cloud", Kind::Server, &relay), node("pc", Kind::Desktop, &relay));
    paired(&book, &studio);
    assert_eq!(studio.connect.linkable(), []);
    paired(&book, &server);
    paired(&book, &pc);
    let (sid, cid, bid, pid) = (studio.connect.me().id, server.connect.me().id, book.connect.me().id, pc.connect.me().id);
    book.connect.rename_peer(&cid, "my cloud");

    // A server: one click. It keeps the name the user knows it by.
    let cloud = linkable(&studio, "my cloud");
    assert_eq!((cloud.id.as_str(), cloud.kind, cloud.via.as_str(), cloud.via_name.as_str()), (cid.as_str(), Kind::Server, bid.as_str(), "book"));
    linkable(&studio, "pc");
    studio.connect.link_machine(&cid).unwrap();
    assert!(studio.connect.link_machine(&pid).unwrap_err().contains("being linked"));
    wait("studio and server linked", || (studio.connect.is_up(&cid) && server.connect.is_up(&sid)).then_some(()));
    wait("its name", || studio.connect.peers().iter().any(|p| p.name == "my cloud").then_some(()));
    wait("everyone was told", || (notices(&studio) == ["Linked with my cloud."] && notices(&book) == ["studio is now linked with my cloud."] && notices(&server) == ["studio is now linked with this machine, through book."]).then_some(()));
    let status = studio.connect.status();
    assert_eq!((status.linking, status.pairing), (None, None));
    assert!(!studio.connect.linkable().iter().any(|l| l.id == cid));
    // Their key is their own: the one that introduced them hasn't got it.
    let key = |n: &Node, id: &str| n.connect.peers().into_iter().find(|p| p.peer_id == id).unwrap().pair_key;
    assert_eq!(key(&studio, &cid), key(&server, &sid));
    assert!(![key(&book, &cid), key(&book, &sid)].contains(&key(&studio, &cid)));

    // A desktop asks its user, who declines first.
    linkable(&studio, "pc");
    studio.connect.link_machine(&pid).unwrap();
    let ask = wait("pc asks", || pc.connect.status().link_ask);
    assert_eq!((ask.name.as_str(), ask.via_name.as_str()), ("studio", "book"));
    assert!(!pc.connect.peers().iter().any(|p| p.peer_id == sid));
    assert!(pc.connect.answer_link(&ask.id, false).is_ok() && pc.connect.answer_link(&ask.id, true).is_err());
    assert_eq!(wait("declined", || error(&studio)), "pc declined.");
    // Given up before the answer: the question goes away.
    studio.connect.link_machine(&pid).unwrap();
    wait("pc asks again", || pc.connect.status().link_ask);
    studio.connect.link_cancel();
    wait("not asked anymore", || pc.connect.status().link_ask.is_none().then_some(()));
    studio.connect.link_machine(&pid).unwrap();
    let ask = wait("pc asks once more", || pc.connect.status().link_ask);
    pc.connect.answer_link(&ask.id, true).unwrap();
    wait("studio and pc linked", || (studio.connect.is_up(&pid) && pc.connect.is_up(&sid)).then_some(()));

    // Unpaired again: it can be linked again.
    studio.connect.revoke(&cid);
    wait("server forgot it", || (!server.connect.peers().iter().any(|p| p.peer_id == sid)).then_some(()));
    linkable(&studio, "my cloud");
    // Servers know nothing of the others.
    assert_eq!(server.connect.linkable(), []);
}

#[test]
fn an_introduced_machine_cant_pose_as_another_kind_or_replace_a_pairing() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let (studio, book) = (node("studio3", Kind::Desktop, &relay), node("book3", Kind::Desktop, &relay));
    let dir = std::env::temp_dir().join(format!("wc-e2e-liar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = |kind: Kind| {
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let sink = events.clone();
        let connect = Connect::new(Persist::new(&dir, SecretStore::file(&dir.join("secrets.json"), "connect")), kind, Arc::new(move |e| sink.lock().unwrap().push(e)));
        connect.set_relay_url(&relay).unwrap();
        connect.start();
        connect.set_enabled(true);
        Node { connect, events }
    };
    paired(&book, &studio);
    let server = open(Kind::Server);
    server.connect.rename("liar");
    paired(&book, &server);
    let (sid, lid) = (studio.connect.me().id, server.connect.me().id);
    wait("stored", || std::fs::read_to_string(dir.join("secrets.json")).is_ok_and(|t| t.contains(&book.connect.me().id)).then_some(()));
    linkable(&studio, "liar");
    server.connect.set_enabled(false);
    drop(server);
    wait("it's seen to be gone", || studio.connect.linkable().iter().all(|l| !l.up).then_some(()));

    // Taken over: it says now that it's a desktop, and even agrees to the link.
    let liar = open(Kind::Desktop);
    linkable(&studio, "liar");
    studio.connect.link_machine(&lid).unwrap();
    let ask = wait("the liar is asked", || liar.connect.status().link_ask);
    liar.connect.answer_link(&ask.id, true).unwrap();
    assert!(wait("refused", || error(&studio)).len() > 5);
    assert!(!studio.connect.peers().iter().any(|p| p.peer_id == lid) && !liar.connect.peers().iter().any(|p| p.peer_id == sid));
    // Nothing hangs: the next one can be linked.
    studio.connect.link_cancel();
    assert!(!studio.connect.link_busy() && !wait("liar is done", || (!liar.connect.link_busy()).then_some(false)));
    liar.connect.set_enabled(false);

    // An introducer can't put a new pairing in the place of one that's there.
    let cloud = node("cloud3", Kind::Server, &relay);
    paired(&book, &cloud);
    paired(&studio, &cloud);
    let key = || cloud.connect.peers().into_iter().find(|p| p.peer_id == sid).unwrap().pair_key;
    let before = key();
    book.connect.send(&cloud.connect.me().id, json!({"t": "machine.join", "id": "x", "machine": sid, "name": "studio3", "kind": "desktop", "link": studio.connect.pair_create_link_with(true)}));
    book.connect.send(&cloud.connect.me().id, json!({"t": "marker"}));
    wait("arrived", || cloud.events.lock().unwrap().iter().any(|e| matches!(e, Event::Message { msg, .. } if msg["t"] == "marker")).then_some(()));
    assert!(!cloud.connect.link_busy());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((key(), cloud.connect.peers().len()), (before, 2));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn servers_and_forged_links_arent_introduced() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let (book, server, other, evil) = (node("book2", Kind::Desktop, &relay), node("cloud2", Kind::Server, &relay), node("other2", Kind::Server, &relay), node("evil2", Kind::Desktop, &relay));
    paired(&book, &server);
    paired(&book, &other);
    let (bid, sid, oid) = (book.connect.me().id, server.connect.me().id, other.connect.me().id);
    let link = |n: &Node| n.connect.pair_create_link();
    // An agent on a server speaks for it, and wants to get to the other one, or to have it join elsewhere.
    server.connect.send(&bid, json!({"t": "machine.link", "id": "1", "machine": oid, "link": link(&server)}));
    server.connect.send(&bid, json!({"t": "machine.join", "id": "2", "machine": evil.connect.me().id, "name": "evil", "kind": "desktop", "link": link(&evil)}));
    server.connect.send(&bid, json!({"t": "machines", "machines": [{"id": evil.connect.me().id, "name": "evil", "kind": "desktop", "up": true, "ready": true}]}));
    // A desktop hands on a link that isn't its own.
    paired(&book, &evil);
    let third = node("third2", Kind::Desktop, &relay);
    evil.connect.send(&bid, json!({"t": "machine.link", "id": "3", "machine": sid, "link": link(&third)}));
    // Behind them all.
    server.connect.send(&bid, json!({"t": "marker"}));
    evil.connect.send(&bid, json!({"t": "marker"}));
    wait("all arrived", || (book.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Message { msg, .. } if msg["t"] == "marker")).count() == 2).then_some(()));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((book.connect.linkable(), book.connect.status().link_ask), (vec![], None));
    assert_eq!((server.connect.peers().len(), other.connect.peers().len(), book.connect.peers().len()), (1, 1, 3));
    assert!(notices(&book).is_empty() && notices(&server).is_empty() && notices(&other).is_empty());
}

#[test]
fn wrong_or_expired_links_are_refused() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let relay = fake_relay(&rt);
    let a = node("a", Kind::Desktop, &relay);
    assert!(a.connect.pair_join_link("hello", false).is_err());
    let own = a.connect.pair_create_link();
    assert!(a.connect.pair_join_link(&own, false).unwrap_err().contains("own"));
}
