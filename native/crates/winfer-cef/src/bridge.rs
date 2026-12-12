//! The DevTools endpoint the rest of winfer uses. Chromium's own (behind it) knows nothing of the
//! engine's profiles: over DevTools it can't make one, open a tab that has a place in winfer's
//! window, save a download or read one profile's cookies. This answers those commands from the
//! engine, so that winfer's backend, its agents' proxy and Playwright see an ordinary Chromium.
//! Everything else passes through untouched.

use crate::{Download, DownloadState, Opened};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

type Res<T> = Result<T, String>;

/// The engine's main-thread calls, as the bridge's tasks make them.
pub(crate) trait Engine: Send + Sync + 'static {
    fn open_tab(&self, profile: String, url: String, ready: Box<dyn FnOnce(Res<Opened>) + Send>);
    fn close_tab(&self, target: String);
    fn close_profile(&self, name: String);
    /// A DevTools command to one of the profile's tabs, without a connection; None: it has no tab.
    fn call(&self, profile: String, method: &'static str, params: Value, ready: Box<dyn FnOnce(Option<Res<Value>>) + Send>);
    fn set_permission(&self, profile: String, origin: Option<String>, permission: String, allow: Option<bool>, done: Box<dyn FnOnce() + Send>);
    fn cancel_download(&self, guid: String);
}

/// How one connection wants a context's downloads (`Browser.setDownloadBehavior`).
struct DownloadRule {
    conn: u64,
    session: Option<String>,
    context: String,
    /// None: refused.
    dir: Option<PathBuf>,
    /// Files get their real name at the end, not the download's id.
    named: bool,
    events: bool,
}

#[derive(Default)]
struct State {
    /// Browser context id → the engine's profile.
    contexts: HashMap<String, String>,
    /// Tabs of the bridge's own, which no client hears of, and how many are being opened.
    helpers: HashSet<String>,
    opening: usize,
    /// Contexts that end with the connection that made them.
    temporary: Vec<(u64, String)>,
    connections: HashMap<u64, mpsc::UnboundedSender<Message>>,
    /// Connections that hear of all targets (`Target.setDiscoverTargets`).
    discovering: HashSet<u64>,
    /// Tabs a client gets the page events of (`Page.enable`), its dialogs among them.
    watched: HashSet<String>,
    /// The newest one for a context decides where its files go.
    downloads: Vec<DownloadRule>,
    /// Permissions set over a connection, undone when it ends: (connection, context, origin, name).
    permissions: Vec<(u64, String, Option<String>, String)>,
}

pub(crate) struct Bridge {
    engine: Arc<dyn Engine>,
    /// Chromium's own endpoint.
    browser: u16,
    state: Mutex<State>,
    /// A helper tab opened or closed.
    helped: Notify,
}

impl Bridge {
    pub(crate) fn new(engine: Arc<dyn Engine>, browser: u16) -> Arc<Self> {
        Arc::new(Self { engine, browser, state: Mutex::default(), helped: Notify::new() })
    }

    /// Listens on a port of its own, which is returned.
    pub(crate) fn serve(self: &Arc<Self>) -> std::io::Result<u16> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("browser-bridge").enable_all().build()?;
        let bridge = self.clone();
        runtime.spawn(async move {
            let Ok(listener) = TcpListener::from_std(listener) else { return };
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let bridge = bridge.clone();
                tokio::spawn(async move {
                    if let Err(err) = bridge.connection(stream, port).await {
                        log::warn!("browser bridge: {err}");
                    }
                });
            }
        });
        // It lives as long as the app.
        std::mem::forget(runtime);
        Ok(port)
    }

    async fn connection(self: Arc<Self>, mut stream: TcpStream, own: u16) -> Res<()> {
        let head = request_head(&stream).await?;
        if head.is_empty() {
            return Ok(());
        }
        let lower = head.to_ascii_lowercase();
        // Browsers send an origin, DevTools clients don't: a web page must not drive the browser.
        if lower.contains("\r\norigin:") {
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            return Err("refused a web page".into());
        }
        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
        if lower.contains("upgrade: websocket") {
            return self.websocket(stream, path).await;
        }
        let mut consumed = vec![0; head.len() + 4];
        stream.read_exact(&mut consumed).await.map_err(|e| e.to_string())?;
        // `/json/new` would open a window of Chromium's own.
        let (status, body) = if path.starts_with("/json/new") { (405, "use Target.createTarget".into()) } else { get(self.browser, &path).await? };
        let body = body.replace(&format!("127.0.0.1:{}", self.browser), &format!("127.0.0.1:{own}"));
        let reply = format!("HTTP/1.1 {status} -\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(reply.as_bytes()).await.map_err(|e| e.to_string())?;
        let _ = stream.shutdown().await;
        Ok(())
    }

    async fn websocket(self: Arc<Self>, stream: TcpStream, path: String) -> Res<()> {
        let path = if path.starts_with("/devtools/browser") {
            let (_, version) = get(self.browser, "/json/version").await?;
            let url = serde_json::from_str::<Value>(&version).ok().and_then(|v| v["webSocketDebuggerUrl"].as_str().map(str::to_string)).ok_or("the browser names no endpoint")?;
            url.splitn(4, '/').nth(3).map(|p| format!("/{p}")).ok_or("the browser names no endpoint")?
        } else {
            path
        };
        // Screenshots and the like come in one big frame.
        let config = WebSocketConfig::default().max_message_size(None).max_frame_size(None);
        let client = tokio_tungstenite::accept_async_with_config(stream, Some(config)).await.map_err(|e| format!("handshake: {e}"))?;
        let (browser, _) =
            tokio_tungstenite::connect_async_with_config(format!("ws://127.0.0.1:{}{path}", self.browser), Some(config), false).await.map_err(|e| format!("connect to the browser: {e}"))?;
        let (mut client_tx, mut client_rx) = client.split();
        let (mut browser_tx, mut browser_rx) = browser.split();
        let (to_client, mut queue) = mpsc::unbounded_channel::<Message>();
        let (to_browser, mut to_browser_queue) = mpsc::unbounded_channel::<Message>();
        let release = to_browser.clone();

        static NEXT: AtomicU64 = AtomicU64::new(1);
        let conn = Arc::new(Connection {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            bridge: self.clone(),
            to_client: to_client.clone(),
            seen: Mutex::default(),
            attached: Notify::new(),
        });
        self.state.lock().unwrap().connections.insert(conn.id, to_client.clone());
        let _ended = Ended(conn.clone());

        let writer = async move {
            while let Some(msg) = queue.recv().await {
                if client_tx.send(msg).await.is_err() {
                    break;
                }
            }
        };
        let commands = {
            let conn = conn.clone();
            async move {
                while let Some(Ok(msg)) = client_rx.next().await {
                    if let Message::Text(text) = &msg {
                        if let Some(command) = Command::of(text) {
                            // Each on its own: opening a tab must not hold up the commands that
                            // let it load.
                            tokio::spawn(conn.clone().answer(command));
                            continue;
                        }
                        conn.notice(text);
                    }
                    if to_browser.send(msg).is_err() {
                        break;
                    }
                }
            }
        };
        let forward = async move {
            while let Some(msg) = to_browser_queue.recv().await {
                if browser_tx.send(msg).await.is_err() {
                    break;
                }
            }
        };
        let events = async move {
            while let Some(Ok(msg)) = browser_rx.next().await {
                let heard = match &msg {
                    Message::Text(text) => conn.hear(text).await,
                    _ => Heard::Pass,
                };
                match heard {
                    Heard::Pass => {
                        if to_client.send(msg).is_err() {
                            break;
                        }
                    }
                    Heard::Attached(text) => {
                        let msg = text.map(Message::text).unwrap_or(msg);
                        if to_client.send(msg).is_err() {
                            break;
                        }
                        conn.attached.notify_waiters();
                    }
                    Heard::Hide => {}
                    Heard::Replace(text) => {
                        if to_client.send(Message::text(text)).is_err() {
                            break;
                        }
                    }
                    Heard::Release(session) => {
                        let detach = json!({ "id": RELEASE, "method": "Target.detachFromTarget", "params": { "sessionId": session } });
                        let _ = release.send(Message::text(detach.to_string()));
                    }
                }
            }
        };
        tokio::select! {
            _ = writer => {}
            _ = forward => {}
            _ = commands => {}
            _ = events => {}
        }
        Ok(())
    }

    fn profile(&self, context: &str) -> Res<String> {
        self.state.lock().unwrap().contexts.get(context).cloned().ok_or_else(|| format!("Failed to find browser context with id {context}"))
    }

    /// The engine opened a tab: from then on its context is known.
    pub(crate) fn opened(&self, profile: &str, context: &str) {
        self.state.lock().unwrap().contexts.insert(context.into(), profile.into());
    }

    /// A tab of the engine's own is on its way, which no client is to hear of: until [`Self::hide`]
    /// names it, clients hear of no new tab.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn hiding(&self) {
        self.state.lock().unwrap().opening += 1;
    }

    /// The tab [`Self::hiding`] announced; None: it didn't open.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn hide(&self, target: Option<&str>) {
        {
            let mut state = self.state.lock().unwrap();
            state.opening = state.opening.saturating_sub(1);
            if let Some(target) = target {
                state.helpers.insert(target.into());
            }
        }
        self.helped.notify_waiters();
    }

    /// Whether a client hears of this tab's dialogs, and so answers them.
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn watched(&self, target: &str) -> bool {
        self.state.lock().unwrap().watched.contains(target)
    }

    pub(crate) fn closed(&self, target: &str) {
        let mut state = self.state.lock().unwrap();
        state.watched.remove(target);
        if state.helpers.contains(target) {
            self.helped.notify_waiters();
        }
    }

    async fn open(&self, profile: String, url: &str) -> Res<Opened> {
        let (tx, rx) = oneshot::channel();
        self.engine.open_tab(profile, url.into(), Box::new(move |opened| _ = tx.send(opened)));
        tokio::time::timeout(Duration::from_secs(20), rx).await.map_err(|_| "the tab didn't open in time")?.map_err(|_| "the browser went away")?
    }

    /// An empty tab for as long as `f` takes: some things only a tab can be asked.
    async fn with_helper<T>(&self, profile: String, f: impl AsyncFnOnce(&Opened) -> T) -> Res<T> {
        self.state.lock().unwrap().opening += 1;
        let opened = self.open(profile, "about:blank").await;
        {
            let mut state = self.state.lock().unwrap();
            state.opening -= 1;
            if let Ok(opened) = &opened {
                state.helpers.insert(opened.target.clone());
            }
        }
        self.helped.notify_waiters();
        let opened = opened?;
        let out = f(&opened).await;
        let closed = self.helped.notified();
        tokio::pin!(closed);
        closed.as_mut().enable();
        self.engine.close_tab(opened.target);
        let _ = tokio::time::timeout(Duration::from_secs(2), closed).await;
        Ok(out)
    }

    /// Whether `target` is the bridge's own, once that's certain.
    async fn is_helper(&self, target: &str) -> bool {
        loop {
            let helped = self.helped.notified();
            tokio::pin!(helped);
            helped.as_mut().enable();
            {
                let state = self.state.lock().unwrap();
                if state.opening == 0 || state.helpers.contains(target) {
                    return state.helpers.contains(target);
                }
            }
            helped.await;
        }
    }

    async fn ask(&self, profile: &str, method: &'static str, params: &Value) -> Res<Option<Value>> {
        let (tx, rx) = oneshot::channel();
        self.engine.call(profile.into(), method, params.clone(), Box::new(move |answer| _ = tx.send(answer)));
        tokio::time::timeout(Duration::from_secs(10), rx).await.map_err(|_| format!("{method} got no answer"))?.map_err(|_| "the browser went away")?.transpose()
    }

    /// Asks one of the profile's tabs, or a helper when it has none.
    async fn call(&self, profile: &str, method: &'static str, params: Value) -> Res<Value> {
        if let Some(answer) = self.ask(profile, method, &params).await? {
            return Ok(answer);
        }
        self.with_helper(profile.into(), async |_| self.ask(profile, method, &params).await).await??.ok_or_else(|| "the browser has no tab to ask".into())
    }

    async fn set_permission(&self, profile: String, origin: Option<String>, name: String, allow: Option<bool>) {
        let (tx, rx) = oneshot::channel();
        self.engine.set_permission(profile, origin, name, allow, Box::new(move || _ = tx.send(())));
        let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
    }

    /// Where `profile`'s next download goes; None refuses it.
    /// A page has a new title, which Chromium itself only tells along with other changes.
    pub(crate) fn titled(&self, tab: &Opened, url: &str, title: &str) {
        let state = self.state.lock().unwrap();
        if state.helpers.contains(&tab.target) {
            return;
        }
        let info = json!({ "targetId": tab.target, "type": "page", "title": title, "url": url, "attached": true, "canAccessOpener": false, "browserContextId": tab.context });
        let event = json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": info } }).to_string();
        for to in state.discovering.iter().filter_map(|id| state.connections.get(id)) {
            let _ = to.send(Message::text(event.clone()));
        }
    }

    pub(crate) fn download_dir(&self, profile: &str) -> Option<PathBuf> {
        let state = self.state.lock().unwrap();
        let rule = state.downloads.iter().rev().find(|r| state.contexts.get(&r.context).is_some_and(|p| p == profile))?;
        rule.dir.clone()
    }

    pub(crate) fn download(&self, d: &Download) {
        let state = self.state.lock().unwrap();
        let Some(context) = state.contexts.iter().find(|(_, p)| **p == d.profile).map(|(id, _)| id) else { return };
        let mut file = None;
        if d.state == DownloadState::Completed
            && let Some(rule) = state.downloads.iter().rev().find(|r| r.context == *context)
            && let Some(dir) = &rule.dir
        {
            let path = dir.join(&d.guid);
            let named = dir.join(std::path::Path::new(&d.name).file_name().unwrap_or(d.guid.as_ref()));
            file = Some(if rule.named && !named.exists() && std::fs::rename(&path, &named).is_ok() { named } else { path });
        }
        let mut event = if d.state == DownloadState::Began {
            json!({ "method": "Browser.downloadWillBegin", "params": { "frameId": d.target, "guid": d.guid, "url": d.url, "suggestedFilename": d.name } })
        } else {
            let name = match d.state {
                DownloadState::Completed => "completed",
                DownloadState::Canceled => "canceled",
                _ => "inProgress",
            };
            let mut params = json!({ "guid": d.guid, "totalBytes": d.total, "receivedBytes": d.received, "state": name });
            if let Some(file) = file {
                params["filePath"] = json!(file);
            }
            json!({ "method": "Browser.downloadProgress", "params": params })
        };
        for rule in state.downloads.iter().filter(|r| r.context == *context && r.events) {
            let Some(to) = state.connections.get(&rule.conn) else { continue };
            event.as_object_mut().unwrap().remove("sessionId");
            if let Some(session) = &rule.session {
                event["sessionId"] = session.as_str().into();
            }
            let _ = to.send(Message::text(event.to_string()));
        }
    }
}

/// The id of the bridge's own commands on a client's connection.
const RELEASE: u64 = 2_000_000_001;

enum Heard {
    Pass,
    /// A session with a target; another message in its place, if any.
    Attached(Option<String>),
    Hide,
    /// A session with a helper tab, which would keep it waiting for the client.
    Release(String),
    /// Another message in its place.
    Replace(String),
}

/// WebView2 announces the webview a page's new window opens in as an "other" target until it has
/// loaded something, and clients pass over those: it is a page. Whether it was.
fn page_of_popup(info: &mut Value) -> bool {
    let popup = cfg!(windows)
        && info["type"] == "other"
        && info["openerId"].as_str().is_some_and(|o| !o.is_empty());
    if popup {
        info["type"] = "page".into();
    }
    popup
}

/// One client's connection.
struct Connection {
    id: u64,
    bridge: Arc<Bridge>,
    to_client: mpsc::UnboundedSender<Message>,
    seen: Mutex<Seen>,
    attached: Notify,
}

/// What passed through to the client.
#[derive(Default)]
struct Seen {
    /// The client attaches to new targets by itself (`Target.setAutoAttach`).
    auto_attach: bool,
    /// Session id → (target, context).
    sessions: HashMap<String, (String, String)>,
    /// Sessions with helper tabs.
    hidden: HashSet<String>,
    /// The client's `Target.getTargets` under way, by id: helper tabs are taken out of the answers.
    listings: HashSet<u64>,
}

/// Undoes what the connection set, as Chromium does.
struct Ended(Arc<Connection>);

impl Drop for Ended {
    fn drop(&mut self) {
        let (id, bridge) = (self.0.id, &self.0.bridge);
        let (permissions, contexts) = {
            let mut state = bridge.state.lock().unwrap();
            state.connections.remove(&id);
            state.discovering.remove(&id);
            state.downloads.retain(|r| r.conn != id);
            let (gone, kept) = std::mem::take(&mut state.permissions).into_iter().partition::<Vec<_>, _>(|p| p.0 == id);
            state.permissions = kept;
            let permissions: Vec<_> = gone.into_iter().filter_map(|(_, context, origin, name)| Some((state.contexts.get(&context)?.clone(), origin, name))).collect();
            let temporary: Vec<_> = state.temporary.extract_if(.., |(conn, _)| *conn == id).collect();
            let contexts: Vec<_> = temporary.iter().filter_map(|(_, context)| state.contexts.remove(context)).collect();
            (permissions, contexts)
        };
        for (profile, origin, name) in permissions {
            bridge.engine.set_permission(profile, origin, name, None, Box::new(|| ()));
        }
        for profile in contexts {
            bridge.engine.close_profile(profile);
        }
    }
}

/// A command the bridge answers itself.
struct Command {
    id: u64,
    session: Option<String>,
    method: String,
    params: Value,
}

impl Command {
    fn of(text: &str) -> Option<Self> {
        let method = method_of(text)?;
        let ours = match method.split_once('.')? {
            ("Browser", m) => !matches!(m, "getVersion" | "getBrowserCommandLine" | "getHistograms" | "getHistogram"),
            ("Storage", m) => matches!(m, "getCookies" | "setCookies" | "clearCookies"),
            ("Target", m) => matches!(m, "createTarget" | "createBrowserContext" | "disposeBrowserContext" | "getBrowserContexts"),
            _ => false,
        };
        if !ours {
            return None;
        }
        let mut v: Value = serde_json::from_str(text).ok()?;
        Some(Self { id: v["id"].as_u64()?, session: v["sessionId"].as_str().map(str::to_string), method: method.to_string(), params: v["params"].take() })
    }
}

impl Connection {
    /// A command on its way to Chromium.
    fn notice(&self, text: &str) {
        let Some(method @ ("Target.setAutoAttach" | "Target.setDiscoverTargets" | "Target.getTargets" | "Page.enable")) = method_of(text) else { return };
        let Ok(v) = serde_json::from_str::<Value>(text) else { return };
        if method == "Target.getTargets" {
            if let Some(id) = v["id"].as_u64() {
                self.seen.lock().unwrap().listings.insert(id);
            }
            return;
        }
        if method == "Page.enable" {
            let target = v["sessionId"].as_str().and_then(|s| self.seen.lock().unwrap().sessions.get(s).map(|(target, _)| target.clone()));
            self.bridge.state.lock().unwrap().watched.extend(target);
            return;
        }
        if !v["sessionId"].is_null() {
            return;
        }
        if method == "Target.setAutoAttach" {
            self.seen.lock().unwrap().auto_attach = v["params"]["autoAttach"] == true;
        } else {
            let mut state = self.bridge.state.lock().unwrap();
            if v["params"]["discover"] == true { state.discovering.insert(self.id) } else { state.discovering.remove(&self.id) };
        }
    }

    /// A message on its way to the client.
    async fn hear(&self, text: &str) -> Heard {
        // Answers start with their id.
        if text.starts_with("{\"id\":") {
            if text.starts_with(&format!("{{\"id\":{RELEASE},")) {
                return Heard::Hide;
            }
            let listing = !self.seen.lock().unwrap().listings.is_empty();
            if listing
                && let Ok(mut v) = serde_json::from_str::<Value>(text)
                && v["sessionId"].is_null()
                && let Some(id) = v["id"].as_u64()
                && self.seen.lock().unwrap().listings.remove(&id)
            {
                let helpers = self.bridge.state.lock().unwrap().helpers.clone();
                if let Some(infos) = v["result"]["targetInfos"].as_array_mut() {
                    infos.retain(|info| !helpers.contains(info["targetId"].as_str().unwrap_or_default()));
                }
                return Heard::Replace(v.to_string());
            }
            return Heard::Pass;
        }
        let Some(method) = method_of(text) else { return Heard::Pass };
        let Some(what) = method.strip_prefix("Target.") else {
            let hidden = { let seen = self.seen.lock().unwrap(); !seen.hidden.is_empty() && session_of(text).is_some_and(|s| seen.hidden.contains(s)) };
            return if hidden { Heard::Hide } else { Heard::Pass };
        };
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return Heard::Pass };
        let paged = page_of_popup(&mut v["params"]["targetInfo"]);
        let p = &v["params"];
        let str = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let (target, session) = (str(&p["targetInfo"]["targetId"]), str(&p["sessionId"]));
        // The developer tools are a page of the browser's, but no tab of anyone's.
        if p["targetInfo"]["url"].as_str().is_some_and(|u| u.starts_with("devtools://")) {
            self.bridge.state.lock().unwrap().helpers.insert(target.clone());
        }
        match what {
            "targetCreated" | "targetInfoChanged" if self.bridge.is_helper(&target).await => Heard::Hide,
            "targetDestroyed" if self.bridge.state.lock().unwrap().helpers.contains(p["targetId"].as_str().unwrap_or_default()) => Heard::Hide,
            "attachedToTarget" => {
                // Frames and workers of a tab come over its session; only tabs can be helpers.
                if v["sessionId"].is_null() && self.bridge.is_helper(&target).await {
                    self.seen.lock().unwrap().hidden.insert(session.clone());
                    return Heard::Release(session);
                }
                self.seen.lock().unwrap().sessions.insert(session, (target, str(&p["targetInfo"]["browserContextId"])));
                Heard::Attached(paged.then(|| v.to_string()))
            }
            "detachedFromTarget" => {
                let mut seen = self.seen.lock().unwrap();
                seen.sessions.remove(&session);
                if seen.hidden.remove(&session) { Heard::Hide } else { Heard::Pass }
            }
            _ if paged => Heard::Replace(v.to_string()),
            _ => Heard::Pass,
        }
    }

    async fn answer(self: Arc<Self>, command: Command) {
        let mut v = match self.run(&command).await {
            Ok(result) => json!({ "id": command.id, "result": result }),
            Err(err) => json!({ "id": command.id, "error": { "code": -32000, "message": err } }),
        };
        if let Some(session) = &command.session {
            v["sessionId"] = session.as_str().into();
        }
        let _ = self.to_client.send(Message::text(v.to_string()));
    }

    /// The context a command is about: the one it names, or its tab's.
    fn context(&self, c: &Command) -> Res<String> {
        if let Some(context) = c.params["browserContextId"].as_str() {
            return Ok(context.to_string());
        }
        let of_tab = c.session.as_ref().and_then(|s| self.seen.lock().unwrap().sessions.get(s).map(|(_, context)| context.clone()));
        of_tab.ok_or_else(|| "browserContextId is missing".into())
    }

    async fn run(&self, c: &Command) -> Res<Value> {
        let bridge = &self.bridge;
        let p = &c.params;
        match c.method.as_str() {
            // About the default context, where no tab ever is; Playwright asks on connecting.
            "Browser.setDownloadBehavior" | "Browser.grantPermissions" | "Browser.setPermission" | "Browser.resetPermissions" if self.context(c).is_err() => Ok(json!({})),
            "Target.createBrowserContext" => {
                // Only a tab tells the context's id.
                let context = bridge.with_helper(crate::guid(), async |tab| tab.context.clone()).await?;
                if p["disposeOnDetach"] == true {
                    bridge.state.lock().unwrap().temporary.push((self.id, context.clone()));
                }
                Ok(json!({ "browserContextId": context }))
            }
            "Target.disposeBrowserContext" => {
                let context = self.context(c)?;
                let profile = bridge.profile(&context)?;
                let mut state = bridge.state.lock().unwrap();
                state.contexts.remove(&context);
                state.downloads.retain(|r| r.context != context);
                drop(state);
                bridge.engine.close_profile(profile);
                Ok(json!({}))
            }
            "Target.getBrowserContexts" => Ok(json!({ "browserContextIds": bridge.state.lock().unwrap().contexts.keys().collect::<Vec<_>>() })),
            "Target.createTarget" => {
                let profile = bridge.profile(&self.context(c)?)?;
                let opened = bridge.open(profile, p["url"].as_str().unwrap_or("about:blank")).await?;
                self.wait_attached(&opened.target).await;
                Ok(json!({ "targetId": opened.target }))
            }
            "Storage.getCookies" => bridge.call(&bridge.profile(&self.context(c)?)?, "Network.getAllCookies", json!({})).await,
            "Storage.setCookies" => bridge.call(&bridge.profile(&self.context(c)?)?, "Network.setCookies", json!({ "cookies": p["cookies"] })).await,
            "Storage.clearCookies" => bridge.call(&bridge.profile(&self.context(c)?)?, "Network.clearBrowserCookies", json!({})).await,
            "Browser.setDownloadBehavior" => {
                let context = self.context(c)?;
                bridge.profile(&context)?;
                let behavior = p["behavior"].as_str().unwrap_or("default");
                let dir = p["downloadPath"].as_str().map(PathBuf::from).filter(|_| behavior.starts_with("allow"));
                if behavior.starts_with("allow") && dir.is_none() {
                    return Err("downloadPath not provided".into());
                }
                let mut state = bridge.state.lock().unwrap();
                state.downloads.retain(|r| (r.conn, &r.context) != (self.id, &context));
                if behavior != "default" {
                    state.downloads.push(DownloadRule { conn: self.id, session: c.session.clone(), context, dir, named: behavior == "allow", events: p["eventsEnabled"] == true });
                }
                Ok(json!({}))
            }
            "Browser.cancelDownload" => {
                bridge.engine.cancel_download(p["guid"].as_str().unwrap_or_default().into());
                Ok(json!({}))
            }
            "Browser.grantPermissions" => {
                for name in p["permissions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    self.set_permission(&self.context(c)?, p["origin"].as_str(), name, Some(true)).await?;
                }
                Ok(json!({}))
            }
            "Browser.setPermission" => {
                let name = p["permission"]["name"].as_str().unwrap_or_default();
                let allow = match p["setting"].as_str() {
                    Some("granted") => Some(true),
                    Some("denied") => Some(false),
                    _ => None,
                };
                self.set_permission(&self.context(c)?, p["origin"].as_str(), permission_type(name).ok_or_else(|| format!("Invalid permission descriptor: {name}"))?, allow).await?;
                Ok(json!({}))
            }
            "Browser.resetPermissions" => {
                let context = self.context(c)?;
                let profile = bridge.profile(&context)?;
                let set: Vec<_> = bridge.state.lock().unwrap().permissions.extract_if(.., |(_, at, ..)| *at == context).collect();
                for (_, _, origin, name) in set {
                    bridge.set_permission(profile.clone(), origin, name, None).await;
                }
                Ok(json!({}))
            }
            // Tabs have no window of their own: the panel sizes them.
            "Browser.getWindowForTarget" => Ok(json!({ "windowId": 1, "bounds": window_bounds() })),
            "Browser.getWindowBounds" => Ok(json!({ "bounds": window_bounds() })),
            "Browser.setWindowBounds" | "Browser.setContentsSize" => Ok(json!({})),
            // It is winfer itself.
            "Browser.close" | "Browser.crash" | "Browser.crashGpuProcess" => Err("winfer's browser stays open; close its tabs instead".into()),
            other => Err(format!("'{other}' isn't supported by winfer's browser")),
        }
    }

    async fn set_permission(&self, context: &str, origin: Option<&str>, name: &str, allow: Option<bool>) -> Res<()> {
        let profile = self.bridge.profile(context)?;
        if !crate::PERMISSIONS.contains(&name) {
            return match name {
                // Pages may do these without being asked.
                "clipboardSanitizedWrite" | "storageAccess" | "topLevelStorageAccess" => Ok(()),
                _ => Err(format!("winfer's browser can't set the permission {name}")),
            };
        }
        let origin = origin.map(str::to_string);
        let entry = (self.id, context.to_string(), origin.clone(), name.to_string());
        {
            let mut state = self.bridge.state.lock().unwrap();
            state.permissions.retain(|e| *e != entry);
            if allow.is_some() {
                state.permissions.push(entry);
            }
        }
        self.bridge.set_permission(profile, origin, name.to_string(), allow).await;
        Ok(())
    }

    /// Chromium attaches a client that asked for it to a new tab before it answers the command
    /// that opened the tab, and Playwright counts on that.
    async fn wait_attached(&self, target: &str) {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            let attached = self.attached.notified();
            tokio::pin!(attached);
            attached.as_mut().enable();
            {
                let seen = self.seen.lock().unwrap();
                if !seen.auto_attach || seen.sessions.values().any(|(t, _)| t == target) {
                    return;
                }
            }
            let _ = tokio::time::timeout_at(until.into(), attached).await;
        }
        log::warn!("the browser didn't attach to a new tab");
    }
}

fn window_bounds() -> Value {
    json!({ "left": 0, "top": 0, "width": 1280, "height": 800, "windowState": "normal" })
}

/// A web permission's name as `Browser.grantPermissions` has it.
fn permission_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "geolocation" => "geolocation",
        "notifications" | "push" => "notifications",
        "camera" => "videoCapture",
        "microphone" => "audioCapture",
        "background-sync" => "backgroundSync",
        "accelerometer" | "gyroscope" | "magnetometer" | "ambient-light-sensor" => "sensors",
        "payment-handler" => "paymentHandler",
        "idle-detection" => "idleDetection",
        "clipboard-read" => "clipboardReadWrite",
        "clipboard-write" => "clipboardSanitizedWrite",
        "storage-access" => "storageAccess",
        "window-management" => "windowManagement",
        "local-fonts" => "localFonts",
        "midi" => "midi",
        _ => return None,
    })
}

/// The `"method":"…"` value, found without parsing: some commands carry megabytes.
fn method_of(text: &str) -> Option<&str> {
    let rest = text.split_once("\"method\"")?.1.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    rest.split_once('"').map(|(m, _)| m)
}

/// The session an event belongs to: the last field.
fn session_of(text: &str) -> Option<&str> {
    let tail = text.get(text.len().checked_sub(200).filter(|i| text.is_char_boundary(*i)).unwrap_or(0)..)?;
    let rest = tail.rsplit_once("\"sessionId\":\"")?.1;
    rest.split_once('"').map(|(id, _)| id)
}

/// The request line and headers, left in the stream for the WebSocket handshake.
async fn request_head(stream: &TcpStream) -> Res<String> {
    let mut buf = vec![0u8; 16 * 1024];
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let n = stream.peek(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(String::new());
        }
        if let Some(end) = buf[..n].windows(4).position(|w| w == b"\r\n\r\n") {
            return Ok(String::from_utf8_lossy(&buf[..end]).into_owned());
        }
        if n == buf.len() || Instant::now() > deadline {
            return Err("unreadable request".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A plain request to Chromium's endpoint: status and body.
async fn get(port: u16, path: &str) -> Res<(u16, String)> {
    let ask = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
        // It keeps the connection open regardless: read what the length says.
        let mut answer = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = stream.read(&mut buf).await?;
            answer.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&answer).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()));
                if n == 0 || length.is_some_and(|l| body.len() >= l) {
                    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(502);
                    return Ok((status, body.to_string()));
                }
            }
            if n == 0 {
                return Err(std::io::Error::other("no answer"));
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ask).await.map_err(|_| "the browser didn't answer".to_string())?.map_err(|e: std::io::Error| format!("the browser isn't reachable: {e}"))
}
