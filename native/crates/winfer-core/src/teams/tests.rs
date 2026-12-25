//! The whole flow against stand-ins for Microsoft and the relay: sign in, receive, sign out.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Instant;

use super::*;

/// What the stand-ins saw, "METHOD path body".
type Log = Arc<Mutex<Vec<String>>>;

fn respond(mut stream: TcpStream, log: &Log) {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let (head, body) = loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        data.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&data).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case("content-length")).map_or(0, |(_, v)| v.trim().parse().unwrap());
            let chunked = head.to_ascii_lowercase().contains("transfer-encoding: chunked");
            if if chunked { body.ends_with("0\r\n\r\n") } else { body.len() >= length } {
                break (head.to_string(), body.to_string());
            }
        }
        if n == 0 {
            return;
        }
    };
    let mut first = head.lines().next().unwrap().split(' ');
    let (method, path) = (first.next().unwrap(), first.next().unwrap());
    // Without whitespace: ureq pretty-prints JSON in debug builds.
    log.lock().push(format!("{method} {path} {}", body.split_whitespace().collect::<String>()));
    let (status, json) = match (method, path.split('?').next().unwrap()) {
        ("POST", "/organizations/oauth2/v2.0/token") => {
            // {"tid":"home"}
            (200, json!({ "access_token": "x.eyJ0aWQiOiJob21lIn0.x", "refresh_token": "r2", "expires_in": 3600, "scope": "openid https://graph.microsoft.com/Chat.Read https://graph.microsoft.com/ChatMessage.Send" }))
        }
        ("GET", "/v1.0/me") => (200, json!({ "id": "me", "displayName": "Me", "userPrincipalName": "me@example.com" })),
        ("POST", p) if p.starts_with("/v1.0/chats/") => (if body.contains("overloaded") { 503 } else { 201 }, json!({ "id": "sent-1" })),
        // Sorted and with members isn't documented, so it may be refused.
        ("GET", "/v1.0/me/chats") if path.contains("orderby") && path.contains("members") => (400, json!({ "error": { "message": "not supported" } })),
        ("GET", "/v1.0/me/chats") if path.contains("skiptoken") => (200, json!({ "value": [{ "id": "19:bob@unq.gbl.spaces", "chatType": "oneOnOne", "members": [{ "userId": "bob", "displayName": "Bob" }] }] })),
        ("GET", "/v1.0/me/chats") => {
            let host = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("host: ").map(str::to_string)).unwrap();
            (200, json!({ "value": [], "@odata.nextLink": format!("http://{host}/v1.0/me/chats?$skiptoken=2") }))
        }
        ("POST", "/v1.0/subscriptions") => (201, json!({ "id": "sub-1" })),
        ("GET", p) if p.starts_with("/v1.0/chats/") => {
            let from = if p.contains("/own") { "me" } else { "ada" };
            (200, json!({
                "id": "1", "messageType": "message", "createdDateTime": "2026-12-25T09:51:00Z",
                "from": { "user": { "id": from, "displayName": "Ada", "userIdentityType": "aadUser", "tenantId": "home" } },
                "body": { "contentType": "text", "content": "Can you check the login bug?" },
            }))
        }
        ("DELETE", _) => (204, Value::Null),
        ("POST", "/teams/busy/decide") => (429, Value::Null),
        ("POST", "/teams/mine/decide") if head.to_ascii_lowercase().contains("authorization: bearer token") => (200, json!({ "answer": 0.5 })),
        _ => (404, json!({ "error": { "message": "unknown" } })),
    };
    let body = if json.is_null() { String::new() } else { json.to_string() };
    let _ = write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn microsoft(log: Log) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || respond(stream, &log));
        }
    });
    url
}

#[test]
fn the_relay_is_asked_for_a_decision() {
    let relay = microsoft(Log::default());
    let ask = |inbox: &str, auth: &str| graph::decide(&format!("{relay}/teams/{inbox}"), auth, &json!({ "message": "hi" }));
    assert_eq!(ask("mine", "token"), Ok(json!({ "answer": 0.5 })));
    assert_eq!(ask("busy", "token"), Err("Too many decisions for now.".into()));
    // The address is a secret.
    assert!(!ask("mine", "other").unwrap_err().contains("mine"));
    assert!(!graph::decide("http://127.0.0.1:9/teams/mine", "token", &Value::Null).unwrap_err().contains("mine"));
}

/// The shipped questions, defaults and limits against the real model, through a relay. The file has
/// `[[want, message, [[from, text]]], ...]`; want: any of a(gent), q(uick, for Home), i(gnore), u(ser). At most 60 an hour.
/// `WINFER_TEAMS_CASES=cases.json cargo test -p winfer-core --lib decides_sensibly -- --ignored --nocapture`
#[test]
#[ignore = "asks the real model"]
fn decides_sensibly() {
    use desk::{Action, Rules, decide_input, judge};
    let cases: Vec<(String, String, Vec<(String, String)>)> = serde_json::from_str(&std::fs::read_to_string(std::env::var("WINFER_TEAMS_CASES").unwrap()).unwrap()).unwrap();
    winfer_connect::tls::install();
    let relay = Endpoints::default().relay;
    let (inbox, auth) = (graph::random::<16>(), graph::random::<32>());
    let hook = format!("{relay}/teams/{inbox}");
    let url = format!("{hook}?auth={auth}");
    // Claims the inbox.
    let ws = tauri::async_runtime::block_on(tokio_tungstenite::connect_async(url.replacen("http", "ws", 1))).unwrap();
    let projects = ["shop".to_string(), "website".to_string()];
    let rules = Rules::default();
    let mut wrong = 0;
    for (want, text, earlier) in &cases {
        let mut desk = Desk::default();
        let m = |id: usize, from: &str, text: &str| Message { chat: "c".into(), id: id.to_string(), kind: ChatKind::Direct, from: from.into(), text: text.into(), external: false, at: 0 };
        let id = desk.add(&m(0, "Ada Example", text), 0);
        let mut ask = decide_input(&desk.take_ready(&id, i64::MAX).unwrap(), &projects, &rules);
        ask["earlier"] = earlier.iter().map(|(from, text)| json!({ "from": from, "text": text })).collect();
        let got = graph::decide(&hook, &auth, &ask).map(|a| judge(&a, &projects, false));
        let is = match got.as_ref().map(|d| &d.action) {
            Ok(Action::Agent { quick: true, .. }) => 'q',
            Ok(Action::Agent { .. }) => 'a',
            Ok(Action::Nothing) => 'i',
            Ok(_) => 'u',
            Err(_) => 'x',
        };
        if !want.contains(is) {
            wrong += 1;
            println!("want {want}, got {got:?}: {text}");
        }
    }
    drop(ws);
    let _ = graph::agent().delete(url).call();
    println!("right {} of {}", cases.len() - wrong, cases.len());
}

/// Takes connections and passes on the frames given to it.
fn relay(frames: async_channel::Receiver<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    tauri::async_runtime::spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        while let Ok((stream, _)) = listener.accept().await {
            let frames = frames.clone();
            tauri::async_runtime::spawn(async move {
                // The inbox's DELETE isn't a websocket: dropped.
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                let _ = ws.send(Frame::text(r#"{"t":"ready"}"#)).await;
                loop {
                    tokio::select! {
                        frame = frames.recv() => match frame {
                            Ok(frame) => ws.send(Frame::text(frame)).await.unwrap(),
                            Err(_) => return,
                        },
                        got = ws.next() => if !matches!(got, Some(Ok(_))) { return },
                    }
                }
            });
        }
    });
    url
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn notification(message: &str) -> String {
    json!({ "t": "notifications", "items": [{ "changeType": "created", "resource": format!("chats('19:a_b@unq.gbl.spaces')/messages('{message}')") }] }).to_string()
}

#[test]
fn signs_in_receives_and_signs_out() {
    let dir = std::env::temp_dir().join(format!("winfer-teams-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log = Log::default();
    let (frames, rx) = async_channel::unbounded();
    let url = microsoft(log.clone());
    let at = Endpoints { login: url.clone(), graph: url, relay: relay(rx), client_id: "app".into() };
    let (tx, events) = mpsc::channel();
    let teams = Teams::new(at, dir.join("teams.json"), SecretStore::memory(), Box::new(move |e| {
        if let Event::Message(m) = e {
            tx.send(m).unwrap();
        }
    }));
    teams.restart();
    assert_eq!(teams.status().phase, Phase::Off);

    // The browser comes back with a code.
    let page = url::Url::parse(&teams.sign_in(true).unwrap()).unwrap();
    assert!(teams.status().signing_in);
    let get = |key: &str| page.query_pairs().find(|(k, _)| k == key).unwrap().1.into_owned();
    let back = get("redirect_uri").replace("localhost", "127.0.0.1");
    assert!(ureq::get(&format!("{back}/?code=c&state=wrong")).call().is_err());
    ureq::get(&format!("{back}/?code=c&state={}", get("state"))).call().unwrap();
    wait_for("live", || teams.status().phase == Phase::Live);
    let status = teams.status();
    assert_eq!(status.account.unwrap(), Account { id: "me".into(), tenant: "home".into(), name: "Me".into(), email: "me@example.com".into() });
    assert!(!status.signing_in && status.sign_in_error.is_none());

    // The subscription never asks for content, and the relay's token stays out of it.
    let secrets = teams.0.secrets().unwrap();
    let made = log.lock().iter().find(|l| l.starts_with("POST /v1.0/subscriptions")).unwrap().clone();
    assert!(made.contains(r#""includeResourceData":false"#) && made.contains("/users/me/chats/getAllMessages"), "{made}");
    assert!(!made.contains(&secrets.auth));

    // The user's own message is dropped, and one that arrives twice counts once.
    for message in ["own", "1", "1"] {
        frames.send_blocking(notification(message)).unwrap();
    }
    let got = events.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!((got.from.as_str(), got.text.as_str()), ("Ada", "Can you check the login bug?"));
    assert!(events.recv_timeout(Duration::from_millis(400)).is_err());
    assert_eq!(teams.recent().len(), 1);

    // A drafted reply goes to the chat it came from, once, and only what was approved.
    assert!(teams.status().can_send && teams.status().replies);
    let draft = |text: &str| {
        let id = teams.desk(|d| d.add(&got, 0));
        teams.desk(|d| d.take_ready(&id, i64::MAX)).unwrap();
        assert!(teams.desk(|d| d.drafted(&id, text.into(), String::new())));
        id
    };
    let posts = || log.lock().iter().filter(|l| l.starts_with("POST /v1.0/chats/")).cloned().collect::<Vec<_>>();
    let id = draft("Draft");
    assert!(posts().is_empty());
    teams.send(&id, "Edited <b> & so\n- on").unwrap();
    assert!(teams.send(&id, "Edited").is_err());
    assert_eq!(posts().len(), 1);
    // The log is without whitespace.
    let sent = posts()[0].strip_prefix("POST /v1.0/chats/19%3Aa_b%40unq.gbl.spaces/messages ").map(|b| serde_json::from_str::<Value>(b).unwrap());
    assert_eq!(sent, Some(json!({ "body": { "contentType": "html", "content": "Edited&lt;b&gt;&amp;so<br>-on" } })));
    // An unclear answer isn't tried again.
    let id = draft("overloaded");
    assert!(teams.send(&id, "overloaded").is_err() && teams.send(&id, "overloaded").is_err());
    assert_eq!(posts().len(), 2);
    assert!(matches!(teams.items()[0].step, desk::Step::Unsure(_)));
    // The user answering in Teams withdraws it.
    frames.send_blocking(notification("own2")).unwrap();
    wait_for("withdrawn", || teams.items().is_empty());
    // A message an agent drafts goes nowhere until the user sends it.
    assert!(teams.propose("pane", "Ada", "Hi").unwrap_err().contains("None of the user's 1"));
    let to_bob = teams.propose("pane", "bob", "Moved").unwrap();
    assert_eq!((posts().len(), to_bob.to().as_str()), (2, "Bob"));
    teams.send(&to_bob.id, &to_bob.text).unwrap();
    assert!(posts()[2].starts_with("POST /v1.0/chats/19%3Abob%40unq.gbl.spaces/messages "));
    // The thread a chat's message started can write there again, and nowhere else.
    teams.desk(|d| d.working(&to_bob, "bobs".into(), String::new(), 0));
    let again = teams.propose_again("bobs", "One more thing").unwrap();
    assert_eq!((again.chat.as_str(), again.to().as_str(), posts().len()), (to_bob.chat.as_str(), "Bob", 3));
    assert!(teams.propose_again("pane", "x").is_err());
    // Without the permission nothing is posted.
    let id = draft("x");
    teams.0.save(|c| c.can_send = false);
    assert!(teams.send(&id, "x").is_err());
    assert_eq!(posts().len(), 3);

    // Neither tokens nor messages are in the file.
    let saved = std::fs::read_to_string(dir.join("teams.json")).unwrap();
    assert!(saved.contains("sub-1"));
    for private in ["r2", &secrets.auth, "login bug"] {
        assert!(!saved.contains(private), "{private}");
    }

    teams.sign_out();
    wait_for("signed out", || teams.0.secrets().is_none() && teams.recent().is_empty());
    assert_eq!(teams.status().phase, Phase::Off);
    assert!(teams.status().account.is_none());
    assert!(log.lock().iter().any(|l| l.starts_with("DELETE /v1.0/subscriptions/sub-1")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn times_are_written_as_graph_wants_them() {
    for ms in [0, 951_782_400_000, 1_798_192_260_000, 1_835_308_799_000] {
        assert_eq!(crate::usage_auth::parse_rfc3339_ms(&iso(ms)), Some(ms));
    }
    assert_eq!(iso(951_782_400_000), "2000-02-29T00:00:00Z");
}

#[test]
fn secrets_survive_being_split() {
    let store = SecretStore::memory();
    save_secret(&store, "a refresh token").unwrap();
    assert_eq!(load_secret(&store).as_deref(), Some("a refresh token"));
    delete_secret(&store);
    assert_eq!(load_secret(&store), None);
}
