//! Winfer Connect in the desktop app: the service (`winfer-connect`) started with the backend, its
//! events carried to the UI as `connect://changed`, `connect://peer` and `connect://message`.

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};
use tauri::Emitter;
use winfer_connect::pairing::Kind;
use winfer_connect::peers::Persist;
use winfer_connect::store::SecretStore;
use winfer_connect::{Connect, Event};

static CONNECT: OnceLock<Connect> = OnceLock::new();
/// Peers that asked for this instance's panes (`panes.get`): they get its status pushes.
static SUBSCRIBERS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The service, once the backend has started it.
pub fn get() -> Option<&'static Connect> {
    CONNECT.get()
}

pub fn start(app: tauri::AppHandle, data_dir: &std::path::Path) {
    let server = crate::backend::profile().server;
    if !server {
        crate::vault_sync::start(app.clone());
    }
    // Servers usually have no keychain (no Secret Service): a 0600 file in the data dir.
    let store = if server && std::env::var_os("WINFER_VAULT_FILE").is_none() {
        SecretStore::file(&data_dir.join("secrets.json"), "connect")
    } else {
        SecretStore::keychain(&format!("{}.connect", crate::backend::identifier()))
    };
    let on = Arc::new(move |event: Event| {
        if std::env::var_os("WINFER_CONNECT_TRACE").is_some() && !matches!(event, Event::Changed) {
            // Never a pushed sign-in in a log.
            match &event {
                Event::Message { peer, msg } if msg.get("parts").is_some() || msg.get("logins").is_some() => eprintln!("[connect] Message from {peer}: {} (sign-in not shown)", msg["t"]),
                Event::Message { peer, msg } if crate::vault_sync::is_message(msg) => eprintln!("[connect] Message from {peer}: {} (secrets not shown)", msg["t"]),
                _ => eprintln!("[connect] {event:?}"),
            }
        }
        let _ = match event {
            Event::Changed => {
                // Links to machines no longer paired go (one unpaired while this one was off, say).
                // Not while the list is empty: it loads after the first events, and a failed read
                // lacks machines, too. An unpairing seen here goes through `Unpaired` below.
                if let Some(c) = CONNECT.get().filter(|c| c.unread().is_none()) {
                    let paired: Vec<String> = c.peers().into_iter().map(|p| p.peer_id).collect();
                    if !paired.is_empty() {
                        crate::accounts_sync::retain_peers(&paired);
                        crate::git_logins::retain_peers(&paired);
                        if !server {
                            crate::cloud::get().retain_peers(&paired);
                        }
                    }
                }
                app.emit("connect://changed", ())
            }
            Event::PeerUp(peer) => {
                crate::devices::link_changed(&peer);
                if !server {
                    crate::connect_browser::peer_up(&app, &peer);
                    crate::vault_sync::peer_up(&peer);
                }
                app.emit("connect://peer", json!({"peer": peer, "up": true}))
            }
            Event::Unpaired(peer) => {
                // Its pushed sign-ins leave with it, even when it was the last machine paired.
                if let Some(c) = CONNECT.get().filter(|c| c.unread().is_none()) {
                    let paired: Vec<String> = c.peers().into_iter().map(|p| p.peer_id).filter(|p| *p != peer).collect();
                    crate::accounts_sync::retain_peers(&paired);
                    crate::git_logins::retain_peers(&paired);
                    if !server {
                        crate::cloud::get().retain_peers(&paired);
                    }
                }
                Ok(())
            }
            Event::PeerDown(peer) => {
                crate::connect_term::drop_peer(&peer);
                crate::connect_devices::peer_down(&peer);
                crate::connect_files::peer_down(&peer);
                crate::browser_host::drop_client(&peer);
                if !server {
                    crate::connect_browser::peer_down(&app, &peer);
                    crate::vault_sync::peer_down(&peer);
                }
                unsubscribe(&peer);
                app.emit("connect://peer", json!({"peer": peer, "up": false}))
            }
            Event::Notice { ok, text } => {
                if server {
                    eprintln!("{text}");
                }
                app.emit("connect://notice", json!({"ok": ok, "text": text}))
            }
            Event::Message { peer, msg } if crate::connect_devices::intercept(&peer, &msg) => Ok(()),
            Event::Message { peer, msg } if crate::connect_files::intercept(&peer, &msg) => Ok(()),
            Event::Message { peer, msg } if msg["t"] == "browser.call" => {
                crate::browser_host::on_request(&peer, &msg);
                Ok(())
            }
            Event::Message { peer, msg } if !server && crate::vault_sync::intercept(&peer, &msg) => Ok(()),
            Event::Message { peer, msg } if !server && crate::connect_browser::intercept(&app, &peer, &msg) => Ok(()),
            Event::Message { peer, msg } => app.emit("connect://message", json!({"peer": peer, "msg": msg})),
        };
    });
    let connect = Connect::new(Persist::new(data_dir, store), if server { Kind::Server } else { Kind::Desktop }, on);
    if CONNECT.set(connect.clone()).is_ok() {
        // Reading the peers may ask for the keychain: off the startup path.
        std::thread::spawn(move || {
            connect.start();
            // Development aid: join a pair link at launch, confirming by itself.
            #[cfg(debug_assertions)]
            if let Ok(link) = std::env::var("WINFER_NATIVE_CONNECT_JOIN") {
                let auto = std::env::var_os("WINFER_NATIVE_CONNECT_CONFIRM").is_some();
                if let Err(e) = connect.pair_join_link(&link, auto) {
                    eprintln!("[connect] join: {e}");
                }
            }
            // Development aid: make a pair link and leave it in a file for another instance, and the
            // next one once that has paired.
            #[cfg(debug_assertions)]
            if let Ok(path) = std::env::var("WINFER_NATIVE_CONNECT_LINK_FILE") {
                let c = connect.clone();
                let _ = std::fs::write(&path, c.pair_create_link());
                std::thread::spawn(move || {
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        if matches!(c.status().pairing, Some(winfer_connect::PairStatus::Done { .. })) {
                            let _ = std::fs::write(&path, c.pair_create_link());
                        }
                    }
                });
            }
            // Development aid: confirm every pairing code by itself.
            #[cfg(debug_assertions)]
            if std::env::var_os("WINFER_NATIVE_CONNECT_CONFIRM").is_some() {
                let c = connect.clone();
                std::thread::spawn(move || {
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        if let Some(winfer_connect::PairStatus::Code { confirmed: false, .. }) = c.status().pairing {
                            c.pair_confirm();
                        }
                    }
                });
            }
            // Development aid: ask the first instance seen on the network to pair.
            #[cfg(debug_assertions)]
            if std::env::var_os("WINFER_NATIVE_CONNECT_PAIR_NEARBY").is_some() {
                for _ in 0..30 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    if let Some(n) = connect.status().nearby.first() {
                        if let Err(e) = connect.pair_nearby(&n.id) {
                            eprintln!("[connect] pair nearby: {e}");
                        }
                        break;
                    }
                }
            }
        });
    }
}

/// Sends to one peer (dropped while its link is down). A phone (`phone:<device id>`, see
/// [`phone_peer`]) gets it over its mobile relay, in order.
pub fn send(peer: &str, msg: Value) {
    if let Some(device) = peer.strip_prefix(PHONE) {
        let _ = winfer_backend::mobile::mobile_send(Some(device.to_string()), msg);
        return;
    }
    if let Some(connect) = get() {
        connect.send(peer, msg);
    }
}

pub fn subscribe(peer: &str) {
    SUBSCRIBERS.lock().unwrap().insert(peer.to_string());
}

/// The peers watching this instance.
pub fn subscribers() -> Vec<String> {
    SUBSCRIBERS.lock().unwrap().iter().cloned().collect()
}

pub fn unsubscribe(peer: &str) {
    SUBSCRIBERS.lock().unwrap().remove(peer);
}

/// What the mobile bridge tells every phone also goes to the peers watching this instance.
pub fn broadcast(msg: &Value) {
    let peers: Vec<String> = SUBSCRIBERS.lock().unwrap().iter().cloned().collect();
    for peer in peers {
        send(&peer, msg.clone());
    }
}

/// Mobile-protocol device ids for peers: `connect:<peer id>`.
pub fn device(peer: &str) -> String {
    format!("connect:{peer}")
}

pub fn peer_of(device: &str) -> Option<&str> {
    device.strip_prefix("connect:")
}

/// A paired machine for a phone's list of them (`machines.get`), as far as the link tells.
pub fn phone_row(p: &winfer_connect::PeerView) -> Value {
    json!({
        "id": p.peer_id, "name": p.name, "server": p.kind == Kind::Server,
        "online": p.link.via.is_some(), "via": p.link.via, "rttMs": p.link.via.and(p.link.rtt_ms), "lastSeen": p.last_seen,
    })
}

const PHONE: &str = "phone:";

/// A phone as a stream peer (terminals, panel frames): `phone:<device id>`.
pub fn phone_peer(device: &str) -> String {
    format!("{PHONE}{device}")
}

pub fn is_phone(peer: &str) -> bool {
    peer.starts_with(PHONE)
}

/// A peer's name, for "from ‹machine›" in the activity log.
pub fn peer_name(peer: &str) -> Option<String> {
    get()?.peers().into_iter().find(|p| p.peer_id == peer).map(|p| p.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_hears_no_more_than_it_shows() {
        let mut p = winfer_connect::PeerView { peer_id: "p".into(), name: "box".into(), kind: Kind::Server, created_at: 1, last_seen: Some(2), notify: true, memory: true, vaults: Vec::new(), link: Default::default() };
        p.link.rtt_ms = Some(9);
        assert_eq!(phone_row(&p), json!({"id": "p", "name": "box", "server": true, "online": false, "via": null, "rttMs": null, "lastSeen": 2}));
        p.link.via = Some("lan");
        let up = phone_row(&p);
        assert_eq!((&up["online"], &up["via"], &up["rttMs"]), (&json!(true), &json!("lan"), &json!(9)));
    }
}
