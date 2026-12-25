//! Microsoft Teams (docs/plans/teams-integration.md): signs the user in, keeps one Graph
//! subscription on their chats and reports the messages that matter. Graph can only push to a
//! public address, so notifications come through the relay's `/teams/<inbox>` (relay/src/teams.ts),
//! which sees IDs only; the text is fetched from here. With replies on, the relay also passes a
//! message's text to the decision model, without keeping it ([`Teams::decide`]). Only [`Teams::send`] writes to Teams,
//! when the user clicks Send on a draft ([`desk`]).
//!
//! The UI hears `teams://changed`, `teams://message` (a [`Message`]) and `teams://missed`.

pub mod desk;
mod graph;
pub mod rules;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::Emitter;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{self, Message as Frame};
use winfer_connect::store::SecretStore;

use crate::reminders::{now_ms, read_json, write_json};
use desk::{Desk, Item};
use graph::{Endpoints, Fail, SignIn, call};
pub use rules::{Account, ChatKind, Groups, Message};

/// Graph's limit for chat subscriptions is 60 minutes.
const LIFETIME_MS: i64 = 55 * 60_000;
/// Renewed once less than this is left.
const RENEW_LEFT_MS: i64 = 15 * 60_000;
const TICK: Duration = Duration::from_secs(30);
/// Microsoft allows reading for changes without a subscription once a day.
const CATCH_UP_EVERY_MS: i64 = 24 * 3_600_000;
const SAVE_EVERY_MS: i64 = 5 * 60_000;
const MAX_WAIT: u64 = 300;
/// How far to look for a chat to write to.
const CHAT_PAGES: usize = 8;
const RECENT: usize = 20;
const SEEN: usize = 500;

/// What's kept in `teams.json`. No tokens and no messages.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Config {
    enabled: bool,
    groups: Groups,
    external: bool,
    notify: bool,
    /// Prepare replies: the messages then go to the user's AI provider.
    replies: bool,
    /// The projects (workspace ids) agents may look into.
    projects: Vec<String>,
    /// Which messages go where, in the user's words. None: the default.
    rules: Option<desk::Rules>,
    limits: desk::Limits,
    /// Agents on messages may run commands and use the web. Off: they read files, see [`commands`].
    commands: bool,
    /// The sign-in includes the permission to send.
    can_send: bool,
    account: Option<Account>,
    subscription: Option<Subscription>,
    /// When the connection was last known to work, Unix ms.
    last_live: i64,
    last_catch_up: i64,
}

impl Default for Config {
    fn default() -> Self {
        Config { enabled: true, groups: Groups::default(), external: false, notify: true, replies: false, projects: Vec::new(), rules: None, limits: desk::Limits::default(), commands: false, can_send: false, account: None, subscription: None, last_live: 0, last_catch_up: 0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Subscription {
    id: String,
    until: i64,
}

/// What's kept in the keychain, as one value.
#[derive(Clone, Serialize, Deserialize)]
struct Secrets {
    refresh: String,
    /// The relay inbox and the token that claims it. Both random, one pair per sign-in.
    inbox: String,
    auth: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Signed out or switched off.
    Off,
    Connecting,
    Live,
    /// It tries again by itself.
    Waiting(String),
    /// It needs the user.
    Stopped(String),
}

/// What the settings page shows.
#[derive(Clone, Debug)]
pub struct Status {
    pub enabled: bool,
    pub account: Option<Account>,
    pub phase: Phase,
    pub signing_in: bool,
    pub sign_in_error: Option<String>,
    pub groups: Groups,
    pub external: bool,
    pub notify: bool,
    pub replies: bool,
    pub projects: Vec<String>,
    /// Which messages go where, for the decision model.
    pub rules: desk::Rules,
    pub limits: desk::Limits,
    pub commands: bool,
    pub can_send: bool,
}

/// Plain text for a message: sent as text, Teams drops its line breaks. Nothing in it is markup.
fn html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\n', "<br>")
}

#[derive(Clone, Debug)]
pub enum Event {
    Changed,
    Message(Message),
    /// Unread messages from while winfer was away: who wrote.
    Missed(Vec<String>),
}

type OnEvent = Box<dyn Fn(Event) + Send + Sync>;

struct Live {
    phase: Phase,
    sign_in: Option<Arc<AtomicBool>>,
    sign_in_error: Option<String>,
    recent: VecDeque<Message>,
    seen: VecDeque<String>,
}

struct Inner {
    at: Endpoints,
    path: PathBuf,
    store: SecretStore,
    config: Mutex<Config>,
    secrets: Mutex<Option<Secrets>>,
    /// The access token and when it ends. Held while refreshing, so only one refresh runs.
    access: Mutex<Option<(String, i64)>>,
    live: Mutex<Live>,
    desk: Mutex<Desk>,
    /// Counts starts; a running connection ends once it isn't the newest.
    run: watch::Sender<u64>,
    on: OnEvent,
}

#[derive(Clone)]
pub struct Teams(Arc<Inner>);

static TEAMS: OnceLock<Teams> = OnceLock::new();

/// Whether agents that messages start may run commands and use the web, without asking. The user's
/// choice, off by default: it lets whoever can write to them try to mislead one.
pub fn commands() -> bool {
    get().is_some_and(|t| t.0.config.lock().commands)
}

/// The service, once the backend has started it (never on a server: signing in needs a browser).
pub fn get() -> Option<&'static Teams> {
    TEAMS.get()
}

pub fn start(app: tauri::AppHandle, data_dir: &Path) {
    let store = SecretStore::keychain(&format!("{}.teams", crate::backend::identifier()));
    let teams = Teams::new(Endpoints::default(), data_dir.join("teams.json"), store, Box::new(move |event| {
        let _ = match event {
            Event::Changed => app.emit("teams://changed", ()),
            Event::Message(m) => app.emit("teams://message", json!(m)),
            Event::Missed(names) => app.emit("teams://missed", json!({ "names": names })),
        };
    }));
    let _ = TEAMS.set(teams.clone());
    teams.restart();
}

fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, s) = (secs.div_euclid(86_400) + 719_468, secs.rem_euclid(86_400));
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

// Windows' credential store takes 2,560 bytes of UTF-16 per value, less than a refresh token.
const PART: usize = if cfg!(windows) { 1000 } else { usize::MAX };

fn save_secret(store: &SecretStore, value: &str) -> Result<(), String> {
    let parts: Vec<&[u8]> = value.as_bytes().chunks(PART).collect();
    store.set("parts", &parts.len().to_string())?;
    for (n, part) in parts.iter().enumerate() {
        store.set(&format!("account-{n}"), std::str::from_utf8(part).map_err(|e| e.to_string())?)?;
    }
    Ok(())
}

fn load_secret(store: &SecretStore) -> Option<String> {
    let parts: usize = store.get("parts")?.parse().ok()?;
    (0..parts.min(64)).map(|n| store.get(&format!("account-{n}"))).collect()
}

fn delete_secret(store: &SecretStore) {
    let parts: usize = store.get("parts").and_then(|p| p.parse().ok()).unwrap_or(0);
    for n in 0..parts.min(64) {
        let _ = store.delete(&format!("account-{n}"));
    }
    let _ = store.delete("parts");
}

impl Inner {
    fn emit(&self, event: Event) {
        (self.on)(event);
    }

    fn save(&self, change: impl FnOnce(&mut Config)) {
        let mut config = self.config.lock();
        change(&mut config);
        if let Err(e) = write_json(&self.path, &*config) {
            eprintln!("teams: couldn't save: {e}");
        }
    }

    fn desk_path(&self) -> PathBuf {
        self.path.with_file_name("teams-drafts.json")
    }

    /// Changes the desk and saves it.
    fn on_desk<T>(&self, change: impl FnOnce(&mut Desk) -> T) -> T {
        let mut desk = self.desk.lock();
        let out = change(&mut desk);
        if let Err(e) = write_json(&self.desk_path(), &*desk) {
            eprintln!("teams: couldn't save the drafts: {e}");
        }
        out
    }

    fn set_phase(&self, run: u64, phase: Phase) {
        {
            let mut live = self.live.lock();
            // An older connection has nothing to say anymore.
            if *self.run.borrow() != run || live.phase == phase {
                return;
            }
            live.phase = phase;
        }
        self.emit(Event::Changed);
    }

    fn secrets(&self) -> Option<Secrets> {
        let mut secrets = self.secrets.lock();
        if secrets.is_none() {
            *secrets = load_secret(&self.store).and_then(|s| serde_json::from_str(&s).ok());
        }
        secrets.clone()
    }

    fn set_secrets(&self, new: Secrets) -> Result<(), String> {
        let mut secrets = self.secrets.lock();
        save_secret(&self.store, &serde_json::to_string(&new).map_err(|e| e.to_string())?)?;
        *secrets = Some(new);
        Ok(())
    }

    /// An access token, refreshed when it's about to end.
    fn access(&self) -> Result<String, Fail> {
        let mut access = self.access.lock();
        if let Some((token, until)) = &*access
            && now_ms() < *until
        {
            return Ok(token.clone());
        }
        let secrets = self.secrets().ok_or_else(|| Fail::SignIn("The sign-in is missing from the keychain.".into()))?;
        let can_send = self.config.lock().can_send;
        let tokens = graph::refresh(&self.at, &secrets.refresh, can_send)?;
        if let Some(refresh) = tokens.refresh {
            // Signed out or in again meanwhile: that one wins.
            if self.secrets().is_some_and(|now| now.inbox == secrets.inbox) {
                self.set_secrets(Secrets { refresh, ..secrets }).map_err(Fail::Offline)?;
            }
        }
        *access = Some((tokens.access.clone(), tokens.until));
        Ok(tokens.access)
    }

    fn graph(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Fail> {
        match call(&self.at, &self.access()?, method, path, body) {
            Err(Fail::Http(401, _)) => {
                *self.access.lock() = None;
                match call(&self.at, &self.access()?, method, path, body) {
                    Err(Fail::Http(401, m)) => Err(Fail::SignIn(format!("Microsoft no longer accepts the sign-in: {m}"))),
                    other => other,
                }
            }
            other => other,
        }
    }

    fn hook(&self, secrets: &Secrets) -> String {
        format!("{}/teams/{}", self.at.relay, secrets.inbox)
    }

    /// Makes sure the subscription lasts; true when it had to be made anew, so that messages
    /// before it may have been missed.
    fn subscribe(&self, run: u64) -> Result<bool, Fail> {
        let (account, old) = {
            let config = self.config.lock();
            (config.account.clone().ok_or_else(|| Fail::SignIn("Not signed in.".into()))?, config.subscription.clone())
        };
        let secrets = self.secrets().ok_or_else(|| Fail::SignIn("The sign-in is missing from the keychain.".into()))?;
        let until = now_ms() + LIFETIME_MS;
        if let Some(old) = old.filter(|s| s.until > now_ms()) {
            match self.graph("PATCH", &format!("/subscriptions/{}", rules::encode(&old.id)), Some(&json!({ "expirationDateTime": iso(until) }))) {
                Ok(_) => {
                    self.save(|c| c.subscription = Some(Subscription { id: old.id, until }));
                    return Ok(false);
                }
                // Gone or refused: a new one.
                Err(Fail::Http(..)) => {}
                Err(e) => return Err(e),
            }
        }
        let body = json!({
            "changeType": "created",
            "notificationUrl": self.hook(&secrets),
            "resource": format!("/users/{}/chats/getAllMessages", account.id),
            "includeResourceData": false,
            // As `clientStateFor` in relay/src/teams.ts.
            "clientState": graph::sha(&format!("winfer-teams-client-state:{}", secrets.auth)),
            "expirationDateTime": iso(until),
        });
        let made = match self.graph("POST", "/subscriptions", Some(&body)) {
            // One of ours that we lost track of is in the way: only that one is removed.
            Err(Fail::Http(403 | 409, why)) => {
                let all = self.graph("GET", "/subscriptions", None)?;
                let ours: Vec<&str> = all["value"].as_array().into_iter().flatten().filter(|s| s["notificationUrl"] == body["notificationUrl"]).filter_map(|s| s["id"].as_str()).collect();
                if ours.is_empty() {
                    return Err(Fail::Http(403, why));
                }
                for id in ours {
                    let _ = self.graph("DELETE", &format!("/subscriptions/{}", rules::encode(id)), None);
                }
                self.graph("POST", "/subscriptions", Some(&body))?
            }
            other => other?,
        };
        let id = made["id"].as_str().ok_or_else(|| Fail::Offline("no subscription in the answer".into()))?.to_string();
        if *self.run.borrow() != run {
            // Switched off while this was under way.
            let _ = self.graph("DELETE", &format!("/subscriptions/{}", rules::encode(&id)), None);
            return Ok(false);
        }
        self.save(|c| c.subscription = Some(Subscription { id, until }));
        Ok(true)
    }

    /// One look at the chats for what came in while there was no subscription, at most once a day.
    fn catch_up(&self) {
        let config = self.config.lock().clone();
        let Some(me) = config.account else { return };
        if config.last_live == 0 || now_ms() - config.last_catch_up < CATCH_UP_EVERY_MS {
            return;
        }
        self.save(|c| c.last_catch_up = now_ms());
        match self.graph("GET", "/me/chats?$expand=lastMessagePreview&$orderby=lastMessagePreview/createdDateTime%20desc&$top=50", None) {
            Ok(chats) => {
                let names = rules::missed(&chats, config.last_live, &me, config.groups, config.external);
                if !names.is_empty() {
                    self.emit(Event::Missed(names));
                }
            }
            Err(e) => eprintln!("teams: couldn't look for missed messages: {e}"),
        }
    }

    /// The user's latest chats, as recipients.
    fn chats(&self, me: &Account) -> Result<Vec<rules::Recipient>, Fail> {
        const LATEST: &str = "&$orderby=lastMessagePreview/createdDateTime%20desc";
        let first = |order: &str| format!("/me/chats?$expand=members{order}&$top=50");
        let mut page = match self.graph("GET", &first(LATEST), None) {
            // Microsoft documents both, but not together.
            Err(Fail::Http(400, _)) => self.graph("GET", &first(""), None)?,
            other => other?,
        };
        let mut all = rules::recipients(&page, me);
        // With members, a page may be only 25.
        for _ in 1..CHAT_PAGES {
            let Some(next) = page["@odata.nextLink"].as_str().and_then(|l| l.strip_prefix(&format!("{}/v1.0", self.at.graph))).map(str::to_string) else { break };
            page = self.graph("GET", &next, None)?;
            all.extend(rules::recipients(&page, me));
        }
        Ok(all)
    }

    /// Fetches the message a notification is about and passes it on if it counts.
    fn receive(&self, run: u64, item: &Value) {
        if item["changeType"].as_str().is_some_and(|c| c != "created") {
            return;
        }
        let Some((chat, id)) = item["resource"].as_str().and_then(rules::parse_resource) else { return };
        let key = format!("{chat}/{id}");
        {
            let mut live = self.live.lock();
            if live.seen.contains(&key) {
                return;
            }
            live.seen.push_back(key);
            if live.seen.len() > SEEN {
                live.seen.pop_front();
            }
        }
        let path = format!("/chats/{}/messages/{}", rules::encode(&chat), rules::encode(&id));
        let mut tries = 0;
        let msg = loop {
            tries += 1;
            match self.graph("GET", &path, None) {
                Ok(msg) => break msg,
                Err(Fail::Offline(_)) if tries < 4 => std::thread::sleep(Duration::from_secs(tries * 2)),
                Err(e) => return eprintln!("teams: couldn't fetch a message: {e}"),
            }
        };
        let config = self.config.lock().clone();
        let Some(me) = config.account else { return };
        // Switched off or signed out while fetching.
        if *self.run.borrow() != run {
            return;
        }
        let checked = rules::check(&msg, &chat, &me, config.groups, config.external);
        if checked == Err(rules::Skip::Own) && self.on_desk(|d| d.answered(&chat, &id, &rules::plain(&msg["body"]))) {
            self.emit(Event::Changed);
        }
        if let Ok(message) = checked {
            {
                let mut live = self.live.lock();
                live.recent.push_front(message.clone());
                live.recent.truncate(RECENT);
            }
            self.emit(Event::Message(message));
        }
    }

    /// Takes the subscription and the relay inbox down, as far as that works.
    fn unsubscribe(&self, subscription: Option<Subscription>, inbox: Option<Secrets>) {
        if let Some(s) = subscription.filter(|s| s.until > now_ms())
            && let Err(e) = self.graph("DELETE", &format!("/subscriptions/{}", rules::encode(&s.id)), None)
        {
            eprintln!("teams: couldn't end the subscription, it runs out by itself: {e}");
        }
        if let Some(secrets) = inbox {
            let _ = graph::agent().delete(format!("{}?auth={}", self.hook(&secrets), secrets.auth)).call();
        }
    }
}

/// How a connection ended.
enum End {
    Retry(String),
    Stop(String),
}

impl From<Fail> for End {
    fn from(fail: Fail) -> End {
        match fail {
            Fail::SignIn(m) => End::Stop(m),
            other => End::Retry(other.to_string()),
        }
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, End> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| End::Retry(e.to_string()))
}

/// One connection to the relay with a subscription behind it. `went_live`: it worked at some point.
async fn session(inner: &Arc<Inner>, run: u64, went_live: &mut bool) -> End {
    match connected(inner, run, went_live).await {
        Ok(end) | Err(end) => end,
    }
}

async fn connected(inner: &Arc<Inner>, run: u64, went_live: &mut bool) -> Result<End, End> {
    let i = inner.clone();
    let secrets = blocking(move || i.secrets()).await?.ok_or_else(|| End::Stop("The sign-in is missing from the keychain.".into()))?;
    let url = format!("{}?auth={}", inner.hook(&secrets), secrets.auth).replacen("http", "ws", 1);
    let mut ws = match tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(url.as_str())).await {
        Ok(Ok((ws, _))) => ws,
        // Never the URL: it carries the inbox's token.
        Ok(Err(tungstenite::Error::Http(r))) => return Err(End::Retry(format!("The relay answered {}.", r.status().as_u16()))),
        Ok(Err(e)) => return Err(End::Retry(format!("Couldn't reach the relay: {e}"))),
        Err(_) => return Err(End::Retry("The relay didn't answer.".into())),
    };
    // The relay answers Graph's check of the address only while this is connected.
    let i = inner.clone();
    let fresh = blocking(move || i.subscribe(run)).await??;
    if fresh {
        // Before `last_live` moves on.
        let i = inner.clone();
        blocking(move || i.catch_up()).await?;
    }
    *went_live = true;
    inner.save(|c| c.last_live = now_ms());
    inner.set_phase(run, Phase::Live);

    let mut tick = tokio::time::interval(TICK);
    tick.tick().await;
    let (mut heard, mut ticked, mut saved) = (now_ms(), now_ms(), now_ms());
    loop {
        tokio::select! {
            frame = ws.next() => match frame {
                Some(Ok(Frame::Text(text))) => {
                    heard = now_ms();
                    let Ok(mut frame) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                    if frame["t"] == "notifications" && let Some(items) = frame["items"].as_array_mut().map(std::mem::take) {
                        let i = inner.clone();
                        tauri::async_runtime::spawn_blocking(move || items.iter().for_each(|item| i.receive(run, item)));
                    }
                }
                Some(Ok(Frame::Close(close))) => return Ok(match close.map(|c| u16::from(c.code)) {
                    Some(4000) => End::Stop("Another copy of winfer took over this connection.".into()),
                    _ => End::Retry("The relay closed the connection.".into()),
                }),
                Some(Ok(_)) => heard = now_ms(),
                Some(Err(e)) => return Ok(End::Retry(format!("The connection to the relay broke: {e}"))),
                None => return Ok(End::Retry("The relay closed the connection.".into())),
            },
            _ = tick.tick() => {
                let now = now_ms();
                // After sleep the socket looks open but is dead.
                if now - ticked > 4 * TICK.as_millis() as i64 || now - heard > 3 * TICK.as_millis() as i64 {
                    return Ok(End::Retry("The connection to the relay went quiet.".into()));
                }
                ticked = now;
                if ws.send(Frame::text("ping")).await.is_err() {
                    return Ok(End::Retry("The connection to the relay broke.".into()));
                }
                if now - saved > SAVE_EVERY_MS {
                    saved = now;
                    inner.save(|c| c.last_live = now);
                }
                if inner.config.lock().subscription.as_ref().is_none_or(|s| s.until - now < RENEW_LEFT_MS) {
                    let i = inner.clone();
                    match blocking(move || i.subscribe(run)).await? {
                        Ok(_) => {}
                        Err(Fail::SignIn(m)) => return Ok(End::Stop(m)),
                        // There's time left: the next tick tries again.
                        Err(e) if inner.config.lock().subscription.as_ref().is_some_and(|s| s.until > now) => eprintln!("teams: couldn't renew yet: {e}"),
                        Err(e) => return Ok(e.into()),
                    }
                }
            }
        }
    }
}

async fn keep(inner: Arc<Inner>, run: u64) {
    let mut runs = inner.run.subscribe();
    let mut wait = 2;
    loop {
        // Keeps saying why while it tries again. Its own statement: `set_phase` takes the lock too.
        let waiting = matches!(inner.live.lock().phase, Phase::Waiting(_));
        if !waiting {
            inner.set_phase(run, Phase::Connecting);
        }
        let mut went_live = false;
        let end = tokio::select! {
            end = session(&inner, run, &mut went_live) => end,
            _ = runs.wait_for(|r| *r != run) => return,
        };
        if went_live {
            wait = 2;
        }
        match end {
            End::Stop(why) => return inner.set_phase(run, Phase::Stopped(why)),
            End::Retry(why) => inner.set_phase(run, Phase::Waiting(why)),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            _ = runs.wait_for(|r| *r != run) => return,
        }
        wait = (wait * 2).min(MAX_WAIT);
    }
}

impl Teams {
    fn new(at: Endpoints, path: PathBuf, store: SecretStore, on: OnEvent) -> Teams {
        let config: Config = read_json(&path);
        let mut desk: Desk = read_json(&path.with_file_name("teams-drafts.json"));
        desk.reopen();
        Teams(Arc::new(Inner {
            at, path, store, on,
            desk: Mutex::new(desk),
            config: Mutex::new(config),
            secrets: Mutex::new(None),
            access: Mutex::new(None),
            live: Mutex::new(Live { phase: Phase::Off, sign_in: None, sign_in_error: None, recent: VecDeque::new(), seen: VecDeque::new() }),
            run: watch::channel(0).0,
        }))
    }

    /// Ends the running connection and, if signed in and switched on, starts one.
    fn restart(&self) {
        let mut run = 0;
        self.0.run.send_modify(|r| {
            *r += 1;
            run = *r;
        });
        let on = {
            let config = self.0.config.lock();
            config.enabled && config.account.is_some()
        };
        self.0.set_phase(run, if on { Phase::Connecting } else { Phase::Off });
        if on {
            tauri::async_runtime::spawn(keep(self.0.clone(), run));
        }
    }

    pub fn status(&self) -> Status {
        let config = self.0.config.lock().clone();
        let live = self.0.live.lock();
        Status {
            enabled: config.enabled,
            account: config.account,
            phase: live.phase.clone(),
            signing_in: live.sign_in.is_some(),
            sign_in_error: live.sign_in_error.clone(),
            groups: config.groups,
            external: config.external,
            notify: config.notify,
            replies: config.replies,
            projects: config.projects,
            rules: config.rules.unwrap_or_default(),
            limits: config.limits,
            commands: config.commands,
            can_send: config.can_send,
        }
    }

    /// The last messages that got through, newest first. Only in memory.
    pub fn recent(&self) -> Vec<Message> {
        self.0.live.lock().recent.iter().cloned().collect()
    }

    pub fn admin_link(&self) -> String {
        self.0.at.admin_link()
    }

    /// Starts a sign-in; returns the page to open in the browser. `replies`: also asks for the
    /// permission to send, and prepares replies once it's given.
    pub fn sign_in(&self, replies: bool) -> Result<String, String> {
        self.cancel_sign_in();
        let sign_in = SignIn::begin(&self.0.at, replies).inspect_err(|e| self.0.live.lock().sign_in_error = Some(format!("Couldn't start the sign-in: {e}")))?;
        let url = sign_in.url.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut live = self.0.live.lock();
            live.sign_in = Some(cancel.clone());
            live.sign_in_error = None;
        }
        let teams = self.clone();
        std::thread::spawn(move || {
            let result = teams.finish_sign_in(sign_in, &cancel);
            {
                let mut live = teams.0.live.lock();
                // A newer sign-in has its own say.
                if live.sign_in.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                    live.sign_in = None;
                    live.sign_in_error = result.err();
                }
            }
            teams.0.emit(Event::Changed);
        });
        self.0.emit(Event::Changed);
        Ok(url)
    }

    fn finish_sign_in(&self, sign_in: SignIn, cancel: &AtomicBool) -> Result<(), String> {
        let inner = &self.0;
        let Some(tokens) = sign_in.finish(&inner.at, cancel).map_err(|e| e.to_string())? else { return Ok(()) };
        let refresh = tokens.refresh.ok_or("Microsoft didn't allow winfer to stay signed in.")?;
        let me = call(&inner.at, &tokens.access, "GET", "/me?$select=id,displayName,userPrincipalName", None).map_err(|e| e.to_string())?;
        let id = me["id"].as_str().ok_or("Microsoft didn't say who signed in.")?.to_string();
        let account = Account {
            tenant: tenant_of(&tokens.access).unwrap_or_default(),
            name: rules::person(me["displayName"].as_str().unwrap_or_default()),
            email: me["userPrincipalName"].as_str().unwrap_or_default().to_string(),
            id,
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        // Signing in again replaces the old connection, whoever it was for.
        let same = inner.config.lock().account.as_ref().is_some_and(|a| a.id == account.id);
        let projects = if same { inner.config.lock().projects.clone() } else { Vec::new() };
        self.drop_account();
        inner.set_secrets(Secrets { refresh, inbox: graph::random::<16>(), auth: graph::random::<32>() }).map_err(|e| format!("Couldn't save the sign-in in the keychain: {e}"))?;
        *inner.access.lock() = Some((tokens.access, tokens.until));
        inner.save(|c| {
            c.account = Some(account);
            c.enabled = true;
            c.can_send = tokens.can_send;
            c.replies = tokens.can_send;
            c.projects = projects;
            c.last_live = 0;
        });
        self.restart();
        Ok(())
    }

    pub fn cancel_sign_in(&self) {
        let mut live = self.0.live.lock();
        if let Some(cancel) = live.sign_in.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        live.sign_in_error = None;
        drop(live);
        self.0.emit(Event::Changed);
    }

    /// Ends the connection and forgets the account. Blocks on the network.
    fn drop_account(&self) {
        let inner = &self.0;
        let subscription = {
            let mut subscription = None;
            inner.save(|c| {
                subscription = c.subscription.take();
                c.account = None;
                (c.replies, c.can_send) = (false, false);
                c.projects.clear();
            });
            inner.on_desk(Desk::clear);
            subscription
        };
        self.restart();
        let secrets = inner.secrets();
        if secrets.is_some() {
            inner.unsubscribe(subscription, secrets);
        }
        delete_secret(&inner.store);
        *inner.secrets.lock() = None;
        *inner.access.lock() = None;
        let mut live = inner.live.lock();
        live.recent.clear();
        live.seen.clear();
    }

    pub fn sign_out(&self) {
        self.cancel_sign_in();
        let teams = self.clone();
        std::thread::spawn(move || {
            teams.drop_account();
            teams.0.emit(Event::Changed);
        });
    }

    pub fn set_enabled(&self, on: bool) {
        let mut subscription = None;
        self.0.save(|c| {
            c.enabled = on;
            if !on {
                // Off on purpose: what comes meanwhile wasn't missed.
                c.last_live = 0;
                subscription = c.subscription.take();
            }
        });
        self.restart();
        if subscription.is_some() {
            let inner = self.0.clone();
            std::thread::spawn(move || inner.unsubscribe(subscription, None));
        }
        self.0.emit(Event::Changed);
    }

    /// Tries again now instead of waiting.
    pub fn retry(&self) {
        self.restart();
    }

    pub fn set_groups(&self, groups: Groups) {
        self.0.save(|c| c.groups = groups);
        self.0.emit(Event::Changed);
    }

    pub fn set_external(&self, on: bool) {
        self.0.save(|c| c.external = on);
        self.0.emit(Event::Changed);
    }

    pub fn set_notify(&self, on: bool) {
        self.0.save(|c| c.notify = on);
        self.0.emit(Event::Changed);
    }

    /// Off also drops the replies that were prepared. On needs [`Status::can_send`]; sign in with replies otherwise.
    pub fn set_replies(&self, on: bool) {
        self.0.save(|c| c.replies = on && c.can_send);
        if !on {
            self.0.on_desk(Desk::clear_replies);
        }
        self.0.emit(Event::Changed);
    }

    pub fn set_project(&self, id: &str, on: bool) {
        self.0.save(|c| {
            c.projects.retain(|p| p != id);
            if on {
                c.projects.push(id.to_string());
            }
        });
        self.0.emit(Event::Changed);
    }

    /// Which messages go where. What's empty is the default again.
    pub fn set_rules(&self, rules: desk::Rules) {
        self.0.save(|c| c.rules = Some(rules.tidy()).filter(desk::Rules::custom));
        self.0.emit(Event::Changed);
    }

    pub fn set_limits(&self, limits: desk::Limits) {
        self.0.save(|c| c.limits = limits);
        self.0.emit(Event::Changed);
    }

    pub fn set_commands(&self, on: bool) {
        self.0.save(|c| c.commands = on);
        self.0.emit(Event::Changed);
    }

    // ---- replies ----

    /// Asks the decision model about an item, through the relay. Blocks on the network.
    pub fn decide(&self, item: &Item, projects: &[String]) -> Result<desk::Decision, String> {
        let secrets = self.0.secrets().ok_or("The sign-in is missing from the keychain.")?;
        let rules = self.0.config.lock().rules.clone().unwrap_or_default();
        let answer = graph::decide(&self.0.hook(&secrets), &secrets.auth, &desk::decide_input(item, projects, &rules))?;
        Ok(desk::judge(&answer, projects, rules.custom()))
    }

    pub fn items(&self) -> Vec<Item> {
        self.0.desk.lock().items().to_vec()
    }

    /// Changes what's prepared (see [`Desk`]), saves it and tells the UI.
    pub fn desk<T>(&self, change: impl FnOnce(&mut Desk) -> T) -> T {
        let out = self.0.on_desk(change);
        self.0.emit(Event::Changed);
        out
    }

    /// Reads the desk, for drawing: nothing is saved or announced.
    pub fn look<T>(&self, read: impl FnOnce(&Desk) -> T) -> T {
        read(&self.0.desk.lock())
    }

    /// Whether agents can be offered to draft messages.
    pub fn connected(&self) -> bool {
        let s = self.status();
        s.enabled && s.account.is_some() && !matches!(s.phase, Phase::Off | Phase::Stopped(_))
    }

    /// Drafts a message to the chat `to` means, for the user to send. Blocks on the network. The
    /// error is for the agent.
    pub fn propose(&self, pane: &str, to: &str, text: &str) -> Result<Item, String> {
        let chats = self.recipients()?;
        let to = rules::pick(&chats, to)?;
        self.desk(|d| d.propose(to, pane, text, now_ms()))
    }

    /// Another message to the chat `pane` was started for, and to no other. Its agent learns nothing
    /// about the user's other chats. Blocks on the network.
    pub fn propose_again(&self, pane: &str, text: &str) -> Result<Item, String> {
        let gone = "This thread's Teams chat can't be found anymore. The user can write there in Teams.";
        let chat = self.desk(|d| d.chat_of(pane).map(str::to_string)).ok_or(gone)?;
        let chats = self.recipients()?;
        let to = chats.iter().find(|r| r.chat == chat).ok_or(gone)?;
        self.desk(|d| d.propose(to, pane, text, now_ms()))
    }

    fn recipients(&self) -> Result<Vec<rules::Recipient>, String> {
        if !self.connected() {
            return Err("Teams isn't connected. The user can change that in Settings → Integrations → Microsoft Teams.".into());
        }
        let me = self.0.config.lock().account.clone().ok_or("Nobody is signed in to Teams.")?;
        self.0.chats(&me).map_err(|e| format!("Couldn't look up the user's Teams chats: {e}"))
    }

    /// Sends `text` as the user to the chat the item came from. Only for the user's own click.
    /// Blocks on the network; how it went is also in the item's step.
    pub fn send(&self, id: &str, text: &str) -> Result<(), String> {
        if !self.0.config.lock().can_send {
            return Err("winfer may not send yet. Turn replies on in Settings → Integrations → Microsoft Teams.".into());
        }
        let chat = self.desk(|d| d.sending(id, text))?;
        // Before the message goes out: a failure here means it wasn't sent.
        if let Err(e) = self.0.access() {
            self.desk(|d| d.fail(id, e.to_string()));
            return Err(e.to_string());
        }
        // As cleaned: exactly what's saved is sent.
        let text = self.0.desk.lock().get(id).map(|i| i.text.clone()).ok_or("That draft is gone.")?;
        let body = json!({ "body": { "contentType": "html", "content": html(&text) } });
        match self.0.graph("POST", &format!("/chats/{}/messages", rules::encode(&chat)), Some(&body)) {
            Ok(made) => {
                self.desk(|d| d.sent(id, made["id"].as_str()));
                Ok(())
            }
            Err(Fail::Offline(e)) => {
                self.desk(|d| d.unsure(id, e.clone()));
                Err(format!("It isn't clear whether the reply was sent ({e}). Look in Teams first."))
            }
            Err(e) => {
                self.desk(|d| d.fail(id, e.to_string()));
                Err(e.to_string())
            }
        }
    }
}

/// The organization in an access token. Only compared with a sender's, so not verified.
fn tenant_of(access: &str) -> Option<String> {
    use base64::Engine;
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(access.split('.').nth(1)?).ok()?;
    serde_json::from_slice::<Value>(&claims).ok()?["tid"].as_str().map(str::to_string)
}

#[cfg(test)]
mod tests;
