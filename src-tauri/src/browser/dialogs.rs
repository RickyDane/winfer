//! JavaScript dialogs (`alert`/`confirm`/`prompt`/`beforeunload`).
//!
//! Agent compatibility: the backend never answers a dialog by itself. It only tells the panel
//! about it (`browser://dialog`); if an agent answers it on its own session,
//! `Page.javascriptDialogClosed` clears the panel's sheet.

use serde_json::{Value, json};
use tauri::{AppHandle, State};

use super::{BrowserManager, Instance, Res, instance, log, short};

impl Instance {
    /// A page opened (`Some`) or closed a dialog: remember it and tell the panel.
    pub(super) fn dialog_changed(&self, target: &str, opening: Option<&Value>) {
        let payload = match opening {
            Some(params) => {
                let payload = payload(&self.workspace_id, target, params);
                self.dialogs.lock().unwrap().insert(target.to_string(), payload.clone());
                payload
            }
            None => {
                if self.dialogs.lock().unwrap().remove(target).is_none() {
                    return;
                }
                json!({ "workspaceId": self.workspace_id, "targetId": target, "open": false })
            }
        };
        let _ = crate::diagnostics::emit_logged(&self.app, "browser://dialog", payload);
    }

    /// Tells a panel that just attached to `target` about a dialog it may have missed.
    pub(super) fn resend_dialog(&self, target: &str) {
        let payload = self.dialogs.lock().unwrap().get(target).cloned();
        if let Some(payload) = payload {
            let _ = crate::diagnostics::emit_logged(&self.app, "browser://dialog", payload);
        }
    }
}

fn payload(workspace_id: &str, target: &str, params: &Value) -> Value {
    // A page's message can be huge; the panel shows only the start of it.
    let clip = |key: &str| params[key].as_str().unwrap_or_default().chars().take(4000).collect::<String>();
    json!({
        "workspaceId": workspace_id,
        "targetId": target,
        "open": true,
        "type": clip("type"),
        "message": clip("message"),
        "url": clip("url"),
        "defaultPrompt": clip("defaultPrompt"),
    })
}

/// Responds to an open JS dialog (`alert`/`confirm`/`prompt`/`beforeunload`) on a tab.
pub async fn browser_handle_dialog(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    accept: bool,
    prompt_text: Option<String>,
) -> Res<()> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let mut params = json!({ "accept": accept });
    if let Some(text) = prompt_text {
        params["promptText"] = json!(text);
    }
    let what = format!("[{workspace_id}] handle JS dialog in tab {}", short(&target_id));
    log::check(
        &what,
        instance
            .call_target(&target_id, "Page.handleJavaScriptDialog", params)
            .await,
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::super::cdp::Cdp;
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn real_chromium_reports_and_answers_js_dialogs() {
        let tmp = std::env::temp_dir().join(format!("winfer-dlg-{:x}", rand::random::<u32>()));
        let Some(exe) = super::super::chrome::find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = super::super::chrome::launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = super::super::chrome::ChromeGuard(launched.child);
        tauri::async_runtime::block_on(async {
            let (tx, rx) = mpsc::channel::<(String, Value)>();
            let ws = super::super::chrome::wait_ws_url(launched.port, Duration::from_secs(45)).unwrap();
            let cdp = Cdp::connect(&ws, move |ev| {
                if ev.method.starts_with("Page.javascriptDialog") {
                    let _ = tx.send((ev.method.clone(), ev.params.clone()));
                }
            })
            .await
            .unwrap();
            let target = cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None).await.unwrap()["targetId"].as_str().unwrap().to_string();
            let session = cdp.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).await.unwrap()["sessionId"].as_str().unwrap().to_string();
            cdp.call("Page.enable", json!({}), Some(&session)).await.unwrap();
            let (c, s) = (cdp.clone(), session.clone());
            let prompt = tokio::spawn(async move {
                c.call("Runtime.evaluate", json!({ "expression": "prompt('Your name?', 'default')", "returnByValue": true }), Some(&s)).await.unwrap()
            });
            let (method, params) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(method, "Page.javascriptDialogOpening");
            let p = payload("w", &target, &params);
            assert_eq!((p["type"].as_str(), p["message"].as_str(), p["defaultPrompt"].as_str()), (Some("prompt"), Some("Your name?"), Some("default")));
            cdp.call("Page.handleJavaScriptDialog", json!({ "accept": true, "promptText": "Ricky" }), Some(&session)).await.unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, "Page.javascriptDialogClosed");
            assert_eq!(prompt.await.unwrap()["result"]["value"], "Ricky");
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
