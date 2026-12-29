//! Downloads from a workspace's tabs: Chrome saves them under their id in a private staging
//! folder, and finished ones move into the user's Downloads folder under a sanitized name that
//! replaces nothing. Nothing is ever opened.
//!
//! A download is reported on the page's session (`Page.download…`) whoever set the behaviour, and
//! on our browser connection (`Browser.download…`) only while ours is the one set.
//!
//! Agent compatibility: an agent that sets its own download behaviour keeps it (the last one set
//! on a context wins), and its files stay where it put them; the user's downloads made meanwhile
//! are copied out. What a tab an agent is driving downloads never reaches the user's Downloads.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::cdp::Cdp;
use super::{BrowserManager, Instance, Res, Told, context, data_dir, instance, log};
use tauri::{AppHandle, State};

/// An agent counts as driving a tab this long after it last acted on it.
const DRIVING: Duration = Duration::from_secs(30);
/// How often a running download's progress goes to the panel.
const EVERY: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Downloads {
    running: HashMap<String, Download>,
    /// Agent connections that set their own download behaviour, with the folder their files land
    /// in under the download's id (None: somewhere else, or refused).
    agents: Vec<(u64, Option<PathBuf>)>,
    /// Tabs opened to download a file again, and whether that began.
    retries: HashMap<String, bool>,
}

pub(super) struct Download {
    name: String,
    /// Where it's from, if it can be asked for again.
    url: Option<String>,
    /// The user canceled it.
    canceled: bool,
    /// One of this workspace's tabs started it.
    ours: bool,
    by_agent: bool,
    told: Instant,
}

impl Instance {
    fn staging_dir(&self) -> Option<PathBuf> {
        let ws = context::sanitize_filename(&self.workspace_id, "workspace", None);
        data_dir(&self.app).ok().map(|d| d.join("browser-downloads").join(ws))
    }

    /// Has Chrome save the context's downloads in the staging folder, unless an agent decides.
    pub(super) async fn apply_download_behavior(&self, cdp: &Cdp) {
        if !self.downloads.lock().unwrap().agents.is_empty() {
            return;
        }
        let (Some(context), Some(dir)) = (self.context.lock().unwrap().clone(), self.staging_dir()) else { return };
        if let Err(err) = std::fs::create_dir_all(&dir) {
            log::warning!("[{}] no folder for downloads: {err}", self.workspace_id);
            return;
        }
        let params = json!({ "behavior": "allowAndName", "browserContextId": context, "downloadPath": dir, "eventsEnabled": true });
        if let Err(err) = cdp.call("Browser.setDownloadBehavior", params, None).await {
            log::warning!("[{}] downloads: {err}", self.workspace_id);
        }
    }

    pub(super) fn agent_download_behavior(&self, conn: u64, dir: Option<PathBuf>) {
        let mut d = self.downloads.lock().unwrap();
        d.agents.retain(|(c, _)| *c != conn);
        d.agents.push((conn, dir));
    }

    /// That agent connection ended, and Chrome drops what it set: set ours again.
    pub(super) fn agent_downloads_released(self: &Arc<Self>, conn: u64) {
        self.downloads.lock().unwrap().agents.retain(|(c, _)| *c != conn);
        let instance = self.clone();
        tauri::async_runtime::spawn(async move {
            // Chrome resets the behaviour when it notices the connection is gone.
            tokio::time::sleep(Duration::from_millis(700)).await;
            let cdp = instance.cdp.lock().unwrap().clone();
            if let Some(cdp) = cdp {
                instance.apply_download_behavior(&cdp).await;
            }
        });
    }

    /// `tab`: the tab whose session reported it; the browser's own report names only a frame.
    pub(super) fn download_began(&self, tab: Option<&str>, params: &Value) {
        let Some(id) = params["guid"].as_str().filter(|id| safe_id(id)) else { return };
        let frame = tab.unwrap_or_else(|| params["frameId"].as_str().unwrap_or_default());
        let ours = self.has_tab(frame);
        let by_agent = {
            let seen = self.agent_seen.lock().unwrap();
            let driving = |(at, _): &Told| at.elapsed() < DRIVING;
            // A frame inside a page doesn't name its tab: any driven tab counts then.
            if ours { seen.get(frame).is_some_and(driving) } else { seen.values().any(driving) }
        };
        let name = context::sanitize_filename(params["suggestedFilename"].as_str().unwrap_or_default(), "download", None);
        let url = params["url"].as_str().filter(|u| web_url(u)).map(str::to_string);
        let mut downloads = self.downloads.lock().unwrap();
        if let Some(began) = downloads.retries.get_mut(frame) {
            *began = true;
        }
        let download = downloads.running.entry(id.to_string()).or_insert(Download { name, url, canceled: false, ours, by_agent, told: Instant::now() - EVERY });
        if tab.is_some() && ours {
            (download.ours, download.by_agent) = (true, by_agent);
        }
    }

    pub(super) fn download_progress(self: &Arc<Self>, params: &Value) {
        let Some(id) = params["guid"].as_str().filter(|id| safe_id(id)).map(str::to_string) else { return };
        let state = params["state"].as_str().unwrap_or_default();
        let staged = self.staging_dir().map(|d| d.join(&id));
        let (download, agent_dirs) = {
            let mut d = self.downloads.lock().unwrap();
            if state == "inProgress" {
                let Some(download) = d.running.get_mut(&id) else { return };
                // Another workspace's download can be reported here too; ours has a tab or a file.
                let known = download.ours || staged.as_ref().is_some_and(|p| p.exists() || p.with_extension("crdownload").exists());
                if !known || download.by_agent || download.told.elapsed() < EVERY {
                    return;
                }
                download.told = Instant::now();
                let payload = self.download_payload(&id, download, "progress", params, None);
                drop(d);
                self.emit_download(payload);
                return;
            }
            let Some(download) = d.running.remove(&id) else { return };
            (download, d.agents.iter().filter_map(|(_, dir)| dir.clone()).collect::<Vec<_>>())
        };
        let staged = staged.filter(|p| p.is_file());
        let ours = download.ours || staged.is_some();
        if !ours {
            return;
        }
        if download.by_agent {
            // Not in our folder: it's the agent's business, nothing to say.
            let Some(path) = &staged else { return };
            let _ = std::fs::remove_file(path);
            let payload = self.download_payload(&id, &download, "failed", params, Some("Not saved: an agent was using the tab."));
            self.emit_download(payload);
            return;
        }
        if state != "completed" {
            let (state, message) = if download.canceled { ("canceled", None) } else { ("failed", Some("Interrupted before it finished.")) };
            let payload = self.download_payload(&id, &download, state, params, message);
            self.emit_download(payload);
            return;
        }
        // Copied, not moved, out of an agent's folder: it's still the agent's file.
        let source = staged.map(|p| (p, true)).or_else(|| agent_dirs.iter().map(|d| d.join(&id)).find(|p| p.is_file()).map(|p| (p, false)));
        let (instance, params) = (self.clone(), params.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let saved = match source {
                Some((path, remove)) => context::downloads_dir().and_then(|dir| save_new(&path, &dir, &download.name)).inspect(|_| {
                    if remove {
                        let _ = std::fs::remove_file(&path);
                    }
                }),
                None => Err("An agent's browser connection took this download.".into()),
            };
            let payload = match saved {
                Ok(path) => {
                    let mut payload = instance.download_payload(&id, &download, "saved", &params, None);
                    if let Some(name) = path.file_name() {
                        payload["name"] = json!(name.to_string_lossy());
                    }
                    payload["path"] = json!(path);
                    payload
                }
                Err(err) => instance.download_payload(&id, &download, "failed", &params, Some(&err)),
            };
            instance.emit_download(payload);
        });
    }

    fn download_payload(&self, id: &str, download: &Download, state: &str, params: &Value, message: Option<&str>) -> Value {
        json!({
            "workspaceId": self.workspace_id,
            "id": id,
            "name": download.name,
            "url": download.url,
            "state": state,
            "received": params["receivedBytes"].as_f64().unwrap_or(0.0),
            "total": params["totalBytes"].as_f64().unwrap_or(0.0),
            "message": message,
        })
    }

    fn emit_download(&self, payload: Value) {
        let _ = crate::diagnostics::emit_logged(&self.app, "browser://download", payload);
    }
}

/// Ends a running download; the panel hears of it as `canceled`.
pub async fn browser_download_cancel(app: AppHandle, manager: State<'_, BrowserManager>, workspace_id: String, id: String) -> Res<()> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let mark = |canceled: bool| instance.downloads.lock().unwrap().running.get_mut(&id).map(|d| d.canceled = canceled);
    mark(true).ok_or("That download has already ended.")?;
    let context = instance.context.lock().unwrap().clone();
    let result = instance.cdp().await?.call("Browser.cancelDownload", json!({ "guid": id, "browserContextId": context }), None).await;
    if result.is_err() {
        mark(false);
    }
    log::check(&format!("[{workspace_id}] cancel a download"), result).map(drop)
}

/// Downloads `url` again, through a tab of its own that closes once the download began. When a
/// page comes instead of a file (a login, say), the tab stays and its id is returned.
pub async fn browser_download_retry(app: AppHandle, manager: State<'_, BrowserManager>, workspace_id: String, url: String) -> Res<Option<String>> {
    if !web_url(&url) {
        return Err("That download can't be started again.".into());
    }
    let instance = instance(&app, &manager, &workspace_id).await?;
    let tab = instance.open_tab("about:blank").await?;
    instance.downloads.lock().unwrap().retries.insert(tab.clone(), false);
    let loaded = instance.call_target(&tab, "Page.navigate", json!({ "url": url })).await;
    let began = || instance.downloads.lock().unwrap().retries.get(&tab) == Some(&true);
    // The answer and the download's start come in either order.
    let deadline = Instant::now() + Duration::from_secs(3);
    while !began() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let began = instance.downloads.lock().unwrap().retries.remove(&tab) == Some(true);
    let error = match &loaded {
        _ if began => None,
        Ok(res) => res["errorText"].as_str().filter(|e| !e.is_empty()).map(str::to_string),
        Err(err) => Some(err.to_string()),
    };
    if !began && error.is_none() {
        return Ok(Some(tab));
    }
    let closed = instance.cdp().await?.call("Target.closeTarget", json!({ "targetId": tab }), None).await;
    let _ = log::check(&format!("[{workspace_id}] close a download's tab"), closed);
    error.map_or(Ok(None), |e| Err(format!("Couldn't download it again: {e}").into()))
}

/// Only these can be asked for again: a page's own `blob:` is gone with it.
fn web_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Chrome's download ids are GUIDs; nothing else becomes part of a path.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Copies `source` into `dir` as a new file named after `name`; never replaces one.
fn save_new(source: &Path, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let mut from = std::fs::File::open(source).map_err(|e| e.to_string())?;
    for _ in 0..10 {
        let to = context::unique_path_in_dir(dir, name)?;
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(mut file) => {
                return match std::io::copy(&mut from, &mut file) {
                    Ok(_) => Ok(to),
                    Err(e) => {
                        let _ = std::fs::remove_file(&to);
                        Err(format!("couldn't save the download: {e}"))
                    }
                };
            }
            // Something took the name since it was picked.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("couldn't save the download: {e}")),
        }
    }
    Err("couldn't find a free name in Downloads".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn saving_never_replaces_and_stays_in_the_folder() {
        let tmp = std::env::temp_dir().join(format!("winfer-dl-{:x}", rand::random::<u32>()));
        let dir = tmp.join("Downloads");
        std::fs::create_dir_all(&dir).unwrap();
        let source = tmp.join("guid");
        std::fs::write(&source, "new").unwrap();
        std::fs::write(dir.join("a.txt"), "old").unwrap();
        let saved = save_new(&source, &dir, "a.txt").unwrap();
        assert_eq!(saved.file_name().unwrap(), "a (1).txt");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old");
        let outside = save_new(&source, &dir, "../../evil").unwrap();
        assert_eq!(outside.parent().unwrap(), std::fs::canonicalize(&dir).unwrap());
        assert!(!safe_id("../x") && safe_id("0a1b-2c"));
        assert!(web_url("https://a.b/c") && !web_url("blob:https://a.b/c") && !web_url("file:///etc/passwd"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn real_chromium_downloads_into_staging_also_beside_an_agents_behaviour() {
        let tmp = std::env::temp_dir().join(format!("winfer-dlr-{:x}", rand::random::<u32>()));
        let Some(exe) = super::super::chrome::find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = super::super::chrome::launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = super::super::chrome::ChromeGuard(launched.child);
        tauri::async_runtime::block_on(async {
            let ws = super::super::chrome::wait_ws_url(launched.port, Duration::from_secs(45)).unwrap();
            let (tx, rx) = mpsc::channel::<(String, Value)>();
            let ours = Cdp::connect(&ws, move |ev| {
                if ev.method.contains(".download") {
                    let _ = tx.send((ev.method.clone(), ev.params.clone()));
                }
            })
            .await
            .unwrap();
            let agent = Cdp::connect(&ws, |_| {}).await.unwrap();
            let context = ours.call("Target.createBrowserContext", json!({}), None).await.unwrap()["browserContextId"].clone();
            let target = ours.call("Target.createTarget", json!({ "url": "about:blank", "browserContextId": context }), None).await.unwrap()["targetId"].clone();
            let session = ours.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).await.unwrap()["sessionId"].as_str().unwrap().to_string();
            ours.call("Page.enable", json!({}), Some(&session)).await.unwrap();
            let link = "document.body.innerHTML='<a download=x.bin href=data:application/octet-stream,hi style=position:fixed;inset:0>get</a>'";
            // Ours first, then an agent's set over it: the page's session hears of both.
            for (cdp, dir) in [(&ours, tmp.join("staging")), (&agent, tmp.join("agent"))] {
                std::fs::create_dir_all(&dir).unwrap();
                cdp.call("Browser.setDownloadBehavior", json!({ "behavior": "allowAndName", "browserContextId": context, "downloadPath": dir, "eventsEnabled": true }), None).await.unwrap();
                // A real click: Chrome holds back a page's further downloads made without one.
                ours.call("Runtime.evaluate", json!({ "expression": link }), Some(&session)).await.unwrap();
                for kind in ["mousePressed", "mouseReleased"] {
                    ours.call("Input.dispatchMouseEvent", json!({ "type": kind, "x": 20, "y": 20, "button": "left", "clickCount": 1 }), Some(&session)).await.unwrap();
                }
                let mut id = String::new();
                loop {
                    let (method, p) = rx.recv_timeout(Duration::from_secs(10)).expect("the page's session hears of the download");
                    if method == "Page.downloadWillBegin" {
                        id = p["guid"].as_str().unwrap().to_string();
                    } else if method == "Page.downloadProgress" && p["state"] == "completed" && p["guid"] == id.as_str() {
                        break;
                    }
                }
                assert!(safe_id(&id));
                assert_eq!(std::fs::read_to_string(dir.join(&id)).unwrap(), "hi");
            }
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
