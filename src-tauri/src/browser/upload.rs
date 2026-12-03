//! A page's file chooser, answered with files the user picks in the native picker.
//!
//! Headless Chromium has no picker, so each of our tab sessions asks to hear of one
//! (`Page.setInterceptFileChooserDialog`). Only this machine's panel can answer: winferd offers
//! no call for it, so nothing remote can name a file to send.
//!
//! Agent compatibility: interception is per session, so an agent's own (Playwright's
//! `filechooser`) still hears of the chooser and answers it; a tab an agent is driving never
//! reaches the panel.

use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tauri::{AppHandle, State};

use super::{BrowserManager, Instance, Res, instance, log, short};

/// An agent counts as driving a tab this long after it last acted on it.
const DRIVING: Duration = Duration::from_secs(30);

impl Instance {
    pub(super) fn file_chooser_opened(&self, target: &str, params: &Value) {
        let Some(node) = params["backendNodeId"].as_i64() else { return };
        if self.agent_seen.lock().unwrap().get(target).is_some_and(|at: &Instant| at.elapsed() < DRIVING) {
            return;
        }
        self.choosers.lock().unwrap().insert(target.to_string(), node);
        let payload = json!({ "workspaceId": self.workspace_id, "targetId": target, "node": node, "multiple": params["mode"] == "selectMultiple" });
        let _ = crate::diagnostics::emit_logged(&self.app, "browser://file-chooser", payload);
    }
}

/// Gives the file input behind the chooser `node` the files the user picked. Refused once the
/// page navigated, so they can't land in a page that didn't ask.
pub async fn browser_set_files(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    node: i64,
    files: Vec<PathBuf>,
) -> Res<()> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    {
        let mut choosers = instance.choosers.lock().unwrap();
        if choosers.get(&target_id) != Some(&node) {
            return Err("The page changed while you were choosing; nothing was sent.".into());
        }
        choosers.remove(&target_id);
    }
    if files.is_empty() || !files.iter().all(|f| f.is_absolute() && f.is_file()) {
        return Err("Only files can be uploaded.".into());
    }
    let what = format!("[{workspace_id}] choose {} file(s) in tab {}", files.len(), short(&target_id));
    log::check(&what, instance.call_target(&target_id, "DOM.setFileInputFiles", json!({ "files": files, "backendNodeId": node })).await).map(drop)
}

#[cfg(test)]
mod tests {
    use super::super::cdp::Cdp;
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn real_chromium_takes_picked_files_beside_an_agents_interception() {
        let tmp = std::env::temp_dir().join(format!("winfer-up-{:x}", rand::random::<u32>()));
        let Some(exe) = super::super::chrome::find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = super::super::chrome::launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = super::super::chrome::ChromeGuard(launched.child);
        std::fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("picked.txt");
        std::fs::write(&file, "hi").unwrap();
        tauri::async_runtime::block_on(async {
            let ws = super::super::chrome::wait_ws_url(launched.port, Duration::from_secs(45)).unwrap();
            let (tx, rx) = mpsc::channel::<(usize, Value)>();
            let mut connections = Vec::new();
            let mut target = Value::Null;
            // Ours and an agent's, both intercepting the same tab.
            for who in 0..2 {
                let tx = tx.clone();
                let cdp = Cdp::connect(&ws, move |ev| {
                    if ev.method == "Page.fileChooserOpened" {
                        let _ = tx.send((who, ev.params.clone()));
                    }
                })
                .await
                .unwrap();
                if who == 0 {
                    target = cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None).await.unwrap()["targetId"].clone();
                }
                let session = cdp.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).await.unwrap()["sessionId"].as_str().unwrap().to_string();
                cdp.call("Page.enable", json!({}), Some(&session)).await.unwrap();
                cdp.call("Page.setInterceptFileChooserDialog", json!({ "enabled": true }), Some(&session)).await.unwrap();
                connections.push((cdp, session));
            }
            let (cdp, session) = &connections[0];
            let page = "document.body.innerHTML='<input type=file style=position:fixed;inset:0;width:100%;height:100%>'";
            cdp.call("Runtime.evaluate", json!({ "expression": page }), Some(session)).await.unwrap();
            for kind in ["mousePressed", "mouseReleased"] {
                cdp.call("Input.dispatchMouseEvent", json!({ "type": kind, "x": 20, "y": 20, "button": "left", "clickCount": 1 }), Some(session)).await.unwrap();
            }
            let heard = [rx.recv_timeout(Duration::from_secs(5)).unwrap(), rx.recv_timeout(Duration::from_secs(5)).unwrap()];
            assert_ne!(heard[0].0, heard[1].0, "both sessions hear of the chooser");
            cdp.call("DOM.setFileInputFiles", json!({ "files": [file], "backendNodeId": heard[0].1["backendNodeId"] }), Some(session)).await.unwrap();
            let name = cdp.call("Runtime.evaluate", json!({ "expression": "document.querySelector('input').files[0].name", "returnByValue": true }), Some(session)).await.unwrap();
            assert_eq!(name["result"]["value"], "picked.txt");
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
