//! Winfer Connect terminals (docs/plans/winfer-connect.md, "Remote terminal tiles").
//!
//! Host side: every pane's output is kept in a ring (what a peer gets when it attaches) and
//! copied to the peers attached to it. A peer that attaches or types takes over the pane's size.
//! Client side: a tile showing another machine's pane is a [`terminal::Session`] whose process is
//! over there: its keys and size go out as `term.in` / `term.resize`, its output comes back as
//! `term.out`. winfer code chat panes travel the same way (their process speaks JSON lines).

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::json;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

/// What a newly attached peer gets of a terminal's past (bytes).
const TERM_RING: usize = 1 << 20;
/// Chat panes need more: their history is JSON lines.
const CHAT_RING: usize = 8 << 20;
/// What a phone gets of it (its relay frames are at most 1 MiB, sealed and base64'd twice).
const PHONE_RING: usize = 256 << 10;

/// The latest lines cut from a chat's ring that still hold: what it runs as (model, mode,
/// effort) and what it offers. A peer replays them before the ring, or a long chat would show
/// the defaults there.
#[derive(Default, Clone)]
struct Kept {
    ready: Vec<u8>,
    models: Vec<u8>,
    skills: Vec<u8>,
    /// Switches since `ready`.
    model: Vec<u8>,
    mode: Vec<u8>,
}

impl Kept {
    /// Takes what still holds from `cut`, whole lines about to be dropped.
    fn fold(&mut self, cut: &[u8]) {
        for line in cut.split_inclusive(|b| *b == b'\n') {
            let Ok(text) = std::str::from_utf8(line) else { continue };
            // Cheap first: most lines are deltas and tool output, not worth parsing.
            if !["ready", "models", "skills", "model", "mode"].iter().any(|k| text.contains(&format!("\"type\":\"{k}\""))) {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { continue };
            let slot = match v["type"].as_str() {
                Some("ready") => {
                    self.model.clear();
                    self.mode.clear();
                    &mut self.ready
                }
                Some("models") => &mut self.models,
                Some("skills") => &mut self.skills,
                Some("model") => &mut self.model,
                Some("mode") => &mut self.mode,
                _ => continue,
            };
            *slot = line.to_vec();
        }
    }

    fn lines(&self) -> Vec<u8> {
        [&self.ready, &self.models, &self.skills, &self.model, &self.mode].into_iter().flatten().copied().collect()
    }
}

#[derive(Default)]
struct Tapped {
    ring: VecDeque<u8>,
    kept: Kept,
    watchers: BTreeSet<String>,
}

static HOST: LazyLock<Mutex<HashMap<String, Tapped>>> = LazyLock::new(Mutex::default);
/// Panes a peer is sizing (pane → peer).
static SIZED: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
/// Tiles showing another machine's pane: local pane id → (peer, its pane id).
static REMOTE: LazyLock<Mutex<HashMap<String, (String, String)>>> = LazyLock::new(Mutex::default);
/// Remote tiles whose size the host took back.
static RECLAIMED: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

pub fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn unb64(text: &str) -> Vec<u8> {
    B64.decode(text).unwrap_or_default()
}

// ---- host ----

/// A local pane's output (called for every chunk the process writes).
pub fn tap(pane: &str, bytes: &[u8], chat: bool) {
    tap_except(pane, bytes, chat, None);
}

/// `tap`, but not live to `except` (a peer that already shows these bytes).
pub fn tap_except(pane: &str, bytes: &[u8], chat: bool, except: Option<&str>) {
    if is_remote(pane) {
        return;
    }
    let mut host = HOST.lock().unwrap();
    let t = host.entry(pane.to_string()).or_default();
    t.ring.extend(bytes);
    let cap = if chat { CHAT_RING } else { TERM_RING };
    if t.ring.len() > cap {
        let mut cut = t.ring.len() - cap;
        // Chats restart on a line, so the first replayed line parses.
        if chat {
            while cut < t.ring.len() && t.ring[cut - 1] != b'\n' {
                cut += 1;
            }
        }
        let dropped = t.ring.drain(..cut);
        if chat {
            t.kept.fold(&dropped.collect::<Vec<u8>>());
        }
    }
    if t.watchers.is_empty() {
        return;
    }
    let msg = json!({"t": "term.out", "paneId": pane, "data": b64(bytes)});
    for peer in t.watchers.iter().filter(|p| Some(p.as_str()) != except) {
        crate::connect::send(peer, msg.clone());
    }
}

/// The events a chat process doesn't echo back for commands written to it: `send`/`steer` as
/// `user` lines, and `approve`/`answer` as `answered` lines. The host feeds these to everyone
/// showing the chat except the sender (which applied them locally).
pub fn chat_echo(data: &str) -> String {
    let mut out = String::new();
    for line in data.lines().map(str::trim).filter(|l| l.starts_with('{')) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        match v["type"].as_str() {
            Some("send" | "steer") => {
                let text = v["text"].as_str().unwrap_or_default().trim();
                let files = v["files"].as_array().into_iter().flatten().filter_map(|f| f["name"].as_str());
                let shown = crate::code::state::shown_text(text, v["skill"].as_str(), files);
                let paths = v["files"].as_array().into_iter().flatten().filter_map(|f| f["path"].as_str());
                let images: Vec<String> = v["images"].as_array().into_iter().flatten()
                    .filter_map(|i| Some(format!("data:{};base64,{}", i["mime"].as_str()?, i["data"].as_str()?)))
                    .chain(crate::code::state::picture_paths(paths))
                    .collect();
                if shown.is_empty() && images.is_empty() {
                    continue;
                }
                out.push_str(&json!({"type": "user", "text": shown, "images": images}).to_string());
                out.push('\n');
            }
            Some("approve" | "answer") => {
                let id = v["id"].as_str().unwrap_or_default();
                if !id.is_empty() {
                    out.push_str(&json!({"type": "answered", "id": id}).to_string());
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    out
}

/// A peer attaches: `term.snapshot` with what it missed, then the live output. Sent under the
/// lock `tap` takes, so no chunk comes before the snapshot or twice.
pub fn attach(pane: &str, peer: &str, chat: bool, provider: &str) {
    let mut host = HOST.lock().unwrap();
    let t = host.entry(pane.to_string()).or_default();
    t.watchers.insert(peer.to_string());
    let snapshot = past_for(peer, t.kept.clone(), t.ring.iter().copied().collect(), chat);
    // In parts: the peer shows the first while the rest is on its way, and no part is a frame of
    // megabytes to decode at once. The rest go as `term.out`, which every peer appends.
    let mut parts = snapshot_parts(&snapshot).into_iter();
    let first = parts.next().unwrap_or_default();
    crate::connect::send(peer, json!({"t": "term.snapshot", "paneId": pane, "data": b64(first), "chat": chat, "provider": provider}));
    for part in parts {
        crate::connect::send(peer, json!({"t": "term.out", "paneId": pane, "data": b64(part)}));
    }
}

/// How much of a pane's past goes in one message.
const SNAPSHOT_PART: usize = 256 << 10;

/// `past` cut into parts of about `SNAPSHOT_PART`, each ending on a line where there is one.
fn snapshot_parts(past: &[u8]) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let mut rest = past;
    while rest.len() > SNAPSHOT_PART {
        let cut = rest[SNAPSHOT_PART..].iter().position(|b| *b == b'\n').map_or(rest.len(), |i| SNAPSHOT_PART + i + 1);
        let (part, tail) = rest.split_at(cut);
        parts.push(part);
        rest = tail;
    }
    if !rest.is_empty() || parts.is_empty() {
        parts.push(rest);
    }
    parts
}

/// What `peer` gets of a pane's past: a phone's relay carries frames up to 1 MiB (base64'd and
/// sealed), so it gets less, from the start of a line. A chat's `kept` lines come first.
fn past_for(peer: &str, mut kept: Kept, mut ring: Vec<u8>, chat: bool) -> Vec<u8> {
    if crate::connect::is_phone(peer) && ring.len() > PHONE_RING {
        let mut cut = ring.len() - PHONE_RING;
        while cut < ring.len() && ring[cut - 1] != b'\n' {
            cut += 1;
        }
        let dropped = ring.drain(..cut);
        if chat {
            kept.fold(&dropped.collect::<Vec<u8>>());
        }
    }
    let mut past = kept.lines();
    past.append(&mut ring);
    past
}

pub fn detach(pane: &str, peer: &str) {
    if let Some(t) = HOST.lock().unwrap().get_mut(pane) {
        t.watchers.remove(peer);
    }
    let mut sized = SIZED.lock().unwrap();
    if sized.get(pane).is_some_and(|p| p == peer) {
        sized.remove(pane);
    }
}

/// A peer went away: it watches and sizes nothing anymore.
pub fn drop_peer(peer: &str) {
    for t in HOST.lock().unwrap().values_mut() {
        t.watchers.remove(peer);
    }
    SIZED.lock().unwrap().retain(|_, p| p != peer);
}

/// The pane's process exited: tell its watchers.
pub fn exited(pane: &str, code: u32) {
    let watchers = HOST.lock().unwrap().remove(pane).map(|t| t.watchers).unwrap_or_default();
    SIZED.lock().unwrap().remove(pane);
    for peer in watchers {
        crate::connect::send(&peer, json!({"t": "term.exit", "paneId": pane, "code": code}));
    }
}

/// Which peer sizes this pane, if one does (the local tile then leaves the size alone).
pub fn sized_by(pane: &str) -> Option<String> {
    SIZED.lock().unwrap().get(pane).cloned()
}

pub fn set_sized_by(pane: &str, peer: &str) {
    SIZED.lock().unwrap().insert(pane.to_string(), peer.to_string());
}

/// The local tile takes the size back; tells the peer.
pub fn reclaim(pane: &str) {
    if let Some(peer) = SIZED.lock().unwrap().remove(pane) {
        crate::connect::send(&peer, json!({"t": "term.reclaim", "paneId": pane}));
    }
}

// ---- client ----

pub fn register(local: &str, peer: &str, pane: &str) {
    REMOTE.lock().unwrap().insert(local.to_string(), (peer.to_string(), pane.to_string()));
}

pub fn unregister(local: &str) -> Option<(String, String)> {
    RECLAIMED.lock().unwrap().remove(local);
    REMOTE.lock().unwrap().remove(local)
}

pub fn is_remote(local: &str) -> bool {
    REMOTE.lock().unwrap().contains_key(local)
}

pub fn remote_of(local: &str) -> Option<(String, String)> {
    REMOTE.lock().unwrap().get(local).cloned()
}

/// The local tiles showing a peer's pane.
pub fn locals_of(peer: &str, pane: &str) -> Vec<String> {
    REMOTE.lock().unwrap().iter().filter(|(_, (p, r))| p == peer && r == pane).map(|(l, _)| l.clone()).collect()
}

pub fn locals_of_peer(peer: &str) -> Vec<String> {
    REMOTE.lock().unwrap().iter().filter(|(_, (p, _))| p == peer).map(|(l, _)| l.clone()).collect()
}

/// Keys for a remote tile go to its machine; false when the tile isn't remote.
pub fn send_input(local: &str, data: &str) -> bool {
    let Some((peer, pane)) = remote_of(local) else { return false };
    // Typing takes the size back from the host.
    if RECLAIMED.lock().unwrap().remove(local)
        && let Some(session) = crate::terminal::SESSIONS.get(local)
    {
        let size = *session.size.lock();
        crate::connect::send(&peer, json!({"t": "term.resize", "paneId": pane, "cols": size.cols, "rows": size.rows}));
    }
    crate::connect::send(&peer, json!({"t": "term.in", "paneId": pane, "data": b64(data.as_bytes())}));
    true
}

/// A remote tile's new size; false when the tile isn't remote.
pub fn send_resize(local: &str, cols: u16, rows: u16) -> bool {
    let Some((peer, pane)) = remote_of(local) else { return false };
    if !RECLAIMED.lock().unwrap().contains(local) {
        crate::connect::send(&peer, json!({"t": "term.resize", "paneId": pane, "cols": cols, "rows": rows}));
    }
    true
}

pub fn set_reclaimed(local: &str, reclaimed: bool) {
    let mut set = RECLAIMED.lock().unwrap();
    if reclaimed {
        set.insert(local.to_string());
    } else {
        set.remove(local);
    }
}

pub fn is_reclaimed(local: &str) -> bool {
    RECLAIMED.lock().unwrap().contains(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_chat_still_says_what_it_runs_as() {
        let pane = "test-kept-pane";
        let ready = "{\"mode\":\"yolo\",\"model\":\"claude/opus\",\"type\":\"ready\"}\n";
        let mode = "{\"mode\":\"plan\",\"type\":\"mode\"}\n";
        tap(pane, ready.as_bytes(), true);
        tap(pane, mode.as_bytes(), true);
        let delta = format!("{{\"text\":\"{}\",\"type\":\"text_delta\"}}\n", "x".repeat(1 << 16));
        for _ in 0..=CHAT_RING / delta.len() {
            tap(pane, delta.as_bytes(), true);
        }
        let host = HOST.lock().unwrap();
        let t = &host[pane];
        for peer in ["desktop", "phone:one"] {
            let past = past_for(peer, t.kept.clone(), t.ring.iter().copied().collect(), true);
            assert!(past.starts_with(format!("{ready}{mode}").as_bytes()), "{peer}");
        }
    }

    #[test]
    fn snapshot_parts_end_on_lines_and_add_up() {
        assert_eq!(snapshot_parts(b""), [b"" as &[u8]]);
        assert_eq!(snapshot_parts(b"a\nb\n"), [b"a\nb\n" as &[u8]]);
        let line = [b'x'; 1000];
        let mut past = Vec::new();
        for _ in 0..1000 {
            past.extend_from_slice(&line);
            past.push(b'\n');
        }
        let parts = snapshot_parts(&past);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.ends_with(b"\n") && p.len() <= SNAPSHOT_PART + 1001));
        assert_eq!(parts.concat(), past);
        // No line ending: one part, cut nowhere.
        assert_eq!(snapshot_parts(&vec![b'x'; SNAPSHOT_PART * 2]).len(), 1);
    }

    fn ring(pane: &str) -> Vec<u8> {
        HOST.lock().unwrap().get(pane).map(|t| t.ring.iter().copied().collect()).unwrap_or_default()
    }

    #[test]
    fn rings_keep_the_tail_and_chats_restart_on_a_line() {
        let pane = "ring-test";
        tap(pane, &vec![b'x'; TERM_RING + 10], false);
        assert_eq!(ring(pane).len(), TERM_RING);
        let chat = "ring-chat";
        let line = b"{\"t\":\"text\"}\n";
        for _ in 0..(CHAT_RING / line.len() + 5) {
            tap(chat, line, true);
        }
        let snap = ring(chat);
        assert!(snap.len() <= CHAT_RING);
        assert!(snap.starts_with(b"{\"t\""));
    }

    #[test]
    fn chat_commands_echo_as_user_and_answered_lines() {
        let data = concat!(
            r#"{"type":"send","text":"fix it","skill":"review","files":[{"name":"a.txt","data":"eA=="},{"name":"b.png","path":"/up/b.png"}],"images":[{"mime":"image/png","data":"aQ=="}]}"#, "\n",
            r#"{"type":"interrupt"}"#, "\n",
            r#"{"type":"steer","text":"also tests"}"#, "\n",
            r#"{"type":"answer","id":"q1","answers":["Classic"]}"#, "\n",
            r#"{"type":"approve","id":"a1","decision":"allow"}"#, "\n",
        );
        let echo = chat_echo(data);
        let lines: Vec<serde_json::Value> = echo.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], json!({"type": "user", "text": "/review fix it\n[File: a.txt]\n[File: b.png]", "images": ["data:image/png;base64,aQ==", "/up/b.png"]}));
        assert_eq!(lines[1]["text"], "also tests");
        assert_eq!(lines[2], json!({"type": "answered", "id": "q1"}));
        assert_eq!(lines[3], json!({"type": "answered", "id": "a1"}));
        assert!(matches!(crate::code::protocol::parse_line(echo.lines().next().unwrap()), Some(crate::code::protocol::Ev::User { images, .. }) if images.len() == 2));
        assert!(matches!(crate::code::protocol::parse_line(echo.lines().nth(2).unwrap()), Some(crate::code::protocol::Ev::Answered { id }) if id == "q1"));
        assert!(matches!(crate::code::protocol::parse_line(echo.lines().nth(3).unwrap()), Some(crate::code::protocol::Ev::Answered { id }) if id == "a1"));
        assert_eq!(chat_echo("ls\r"), "");
    }

    #[test]
    fn phones_get_a_shorter_past_from_a_line() {
        let ring: Vec<u8> = b"0123456789\n".iter().copied().cycle().take(PHONE_RING * 2).collect();
        assert_eq!(past_for("ABCDEFGHIJKLMNOPQRSTUV", Kept::default(), ring.clone(), true).len(), ring.len());
        let phone = past_for(&crate::connect::phone_peer("dev"), Kept::default(), ring, true);
        assert!(phone.len() <= PHONE_RING && phone.len() > PHONE_RING - 11);
        assert!(phone.starts_with(b"0123"));
    }

    #[test]
    fn remote_tiles_map_both_ways() {
        let local = "p-remote-test".to_string();
        register(&local, "ABCDEFGHIJKLMNOPQRSTUV", "p-1");
        assert!(is_remote(&local));
        assert_eq!(locals_of("ABCDEFGHIJKLMNOPQRSTUV", "p-1"), vec![local.clone()]);
        assert_eq!(unregister(&local).unwrap().1, "p-1");
        assert!(!is_remote(&local));
    }
}
