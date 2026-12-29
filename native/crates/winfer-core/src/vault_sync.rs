//! A plugin's vault (the Secrets plugin's keys and logins) kept the same on paired desktops, over
//! Winfer Connect (docs/connect/protocol.md, "Secrets").
//!
//! Off until the user switches it on for a machine, and nothing goes to or is taken from one that
//! hasn't switched it on for this one as well. Never with servers.
//!
//! Each secret carries a version per machine that changed it ([`Track`]). A side that has seen all
//! of the other's changes wins; when both changed a secret without knowing of each other, neither
//! value is touched: both keep theirs until the user picks one ([`resolve`]). A deletion travels
//! the same way, but loses to a change made elsewhere at the same time.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tauri::Emitter;
use winfer_backend::vault::{self, Index, SecretInfo, Track};
use winfer_connect::pairing::Kind;

/// How often changes nobody announced (a plugin switched on or off) are looked for.
const LOOK_EVERY: Duration = Duration::from_secs(15);

/// Machine id → its last change (Unix ms, always growing).
type Versions = BTreeMap<String, u64>;

/// Whether `a` includes every change in `b`.
fn covers(a: &Versions, b: &Versions) -> bool {
    b.iter().all(|(id, n)| a.get(id).is_some_and(|m| m >= n))
}

fn union(a: &Versions, b: &Versions) -> Versions {
    let mut out = a.clone();
    for (id, n) in b {
        let have = out.entry(id.clone()).or_default();
        *have = (*have).max(*n);
    }
    out
}

/// Notes a change made here. By the clock, so that it's newer than any before it even when what
/// was noted then got lost (an older winfer rewrote the file).
fn bump(versions: &mut Versions, me: &str, now: u64) {
    let mine = versions.entry(me.to_string()).or_default();
    *mine = mine.saturating_add(1).max(now);
}

/// A secret, or its deletion, on the wire. Its `Debug` leaves the value out.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    key: String,
    versions: Versions,
    #[serde(default)]
    gone: bool,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    meta: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Item({} {:?}{})", self.key, self.versions, if self.gone { " gone" } else { "" })
    }
}

/// Where the values are (the keychain).
trait Values {
    fn get(&self, key: &str) -> Result<String, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// Brings the tracks up to what the user did since: added, changed and deleted secrets.
fn note_changes(index: &mut Index, me: &str, now: u64) {
    for (key, info) in &index.secrets {
        let track = index.sync.entry(key.clone()).or_default();
        if track.versions.is_empty() || track.gone || track.updated_at != info.updated_at || track.meta != info.meta {
            bump(&mut track.versions, me, now);
            (track.gone, track.updated_at, track.meta) = (false, info.updated_at, info.meta.clone());
        }
    }
    for key in std::mem::take(&mut index.deleted) {
        if let Some(track) = index.sync.get_mut(&key).filter(|t| !t.gone && !index.secrets.contains_key(&key)) {
            bump(&mut track.versions, me, now);
            (track.gone, track.updated_at, track.meta) = (true, 0, Map::new());
        }
    }
    // Missing though nobody deleted it (the file was replaced): not a deletion to pass on.
    let secrets = &index.secrets;
    index.sync.retain(|key, track| track.gone || secrets.contains_key(key));
}

/// Makes a secret here what `item` says.
fn take(index: &mut Index, values: &dyn Values, item: &Item, versions: Versions) -> Result<(), String> {
    if item.gone {
        if index.secrets.contains_key(&item.key) {
            values.delete(&item.key)?;
            index.secrets.remove(&item.key);
        }
    } else {
        values.set(&item.key, item.value.as_deref().ok_or("it came without a value")?)?;
        index.secrets.insert(item.key.clone(), SecretInfo { key: item.key.clone(), meta: item.meta.clone(), updated_at: item.updated_at });
    }
    index.sync.insert(item.key.clone(), Track { versions, updated_at: item.updated_at, meta: item.meta.clone(), gone: item.gone });
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Merged {
    /// The secret here stays as it is.
    Kept,
    Taken,
    /// Changed on both sides; `same_value`: only its details differ.
    Conflict { same_value: bool },
}

/// Merges another machine's `item` into the vault, whose changes are noted already.
fn merge(index: &mut Index, values: &dyn Values, item: &Item) -> Result<Merged, String> {
    if !vault::valid_key(&item.key) || item.versions.is_empty() {
        return Err("it isn't a valid secret".into());
    }
    let Some(ours) = index.sync.get(&item.key).cloned() else {
        take(index, values, item, item.versions.clone())?;
        return Ok(Merged::Taken);
    };
    if covers(&ours.versions, &item.versions) {
        return Ok(Merged::Kept);
    }
    if covers(&item.versions, &ours.versions) {
        take(index, values, item, item.versions.clone())?;
        return Ok(Merged::Taken);
    }
    let both = union(&ours.versions, &item.versions);
    if ours.gone && !item.gone {
        take(index, values, item, both)?;
        return Ok(Merged::Taken);
    }
    if !ours.gone && !item.gone {
        let same_value = Some(values.get(&item.key)?) == item.value;
        if !same_value || ours.meta != item.meta {
            return Ok(Merged::Conflict { same_value });
        }
    }
    if let Some(track) = index.sync.get_mut(&item.key) {
        track.versions = both;
    }
    Ok(Merged::Kept)
}

/// A paired desktop.
#[derive(Clone, Debug)]
struct Partner {
    id: String,
    name: String,
    /// The plugins whose vault the user syncs with it, sorted.
    vaults: Vec<String>,
}

/// What the engine needs of the app; tests bring their own.
trait Host {
    fn me(&self) -> String;
    fn now(&self) -> u64;
    fn partners(&self) -> Vec<Partner>;
    fn open<R>(&self, plugin: &str, f: impl FnOnce(&mut Index, &dyn Values) -> R) -> Result<R, String>;
    fn send(&self, peer: &str, msg: Value);
    /// Something the plugin's page shows is different now.
    fn changed(&self);
}

/// A machine that's connected.
#[derive(Default)]
struct Link {
    /// What we last told it we sync.
    told: Option<Vec<String>>,
    /// What it says it syncs with us; None: it never said (an older winfer).
    theirs: Option<Vec<String>>,
    /// By plugin and key: the changes it has seen. Only once it sent its `vault.have`.
    known: BTreeMap<String, BTreeMap<String, Versions>>,
}

impl Link {
    fn syncs(&self, plugin: &str) -> bool {
        let has = |list: &Option<Vec<String>>| list.as_ref().is_some_and(|l| l.iter().any(|p| p == plugin));
        has(&self.told) && has(&self.theirs)
    }
}

/// Another machine's version of a secret changed on both, until the user picks one.
struct Clash {
    item: Item,
    same_value: bool,
    /// Our versions it was compared with.
    against: Versions,
}

struct Engine<H> {
    host: H,
    links: BTreeMap<String, Link>,
    /// By plugin, then (key, peer).
    clashes: BTreeMap<String, BTreeMap<(String, String), Clash>>,
}

impl<H: Host> Engine<H> {
    fn new(host: H) -> Self {
        Engine { host, links: BTreeMap::new(), clashes: BTreeMap::new() }
    }

    /// Its link is up, or changed between LAN and relay, which each side notices at another time:
    /// what it said before still holds, but what was on its way may be lost.
    fn up(&mut self, peer: &str) {
        let link = self.links.entry(peer.to_string()).or_default();
        link.told = None;
        link.known.clear();
        self.refresh();
        self.host.changed();
    }

    fn down(&mut self, peer: &str) {
        self.links.remove(peer);
        self.refresh();
        self.host.changed();
    }

    /// Follows the user's switches and passes on what changed here.
    fn refresh(&mut self) {
        let partners = self.host.partners();
        self.links.retain(|id, _| partners.iter().any(|p| p.id == *id));
        for (plugin, clashes) in &mut self.clashes {
            clashes.retain(|(_, peer), _| partners.iter().any(|p| p.id == *peer && p.vaults.contains(plugin)));
        }
        let mut started = Vec::new();
        for p in &partners {
            let Some(link) = self.links.get_mut(&p.id).filter(|l| l.told.as_ref() != Some(&p.vaults)) else { continue };
            link.told = Some(p.vaults.clone());
            link.known.retain(|plugin, _| p.vaults.contains(plugin));
            self.host.send(&p.id, json!({"t": "vault.hello", "on": p.vaults}));
            started.extend(p.vaults.iter().filter(|v| link.syncs(v)).map(|v| (p.id.clone(), v.clone())));
        }
        for (peer, plugin) in started {
            self.send_have(&peer, &plugin);
        }
        let mut plugins: Vec<String> = self.links.values().flat_map(|l| l.known.keys().cloned()).collect();
        plugins.sort();
        plugins.dedup();
        for plugin in plugins {
            self.push(&plugin);
        }
    }

    /// Tells a machine which changes we have, so it sends the others.
    fn send_have(&self, peer: &str, plugin: &str) {
        let (me, now) = (self.host.me(), self.host.now());
        let have = self.host.open(plugin, |index, _| {
            note_changes(index, &me, now);
            index.sync.iter().map(|(k, t)| (k.clone(), t.versions.clone())).collect::<BTreeMap<_, _>>()
        });
        match have {
            Ok(have) => self.host.send(peer, json!({"t": "vault.have", "plugin": plugin, "have": have})),
            Err(e) => eprintln!("[vault] {plugin}: {e}"),
        }
    }

    fn message(&mut self, peer: &str, msg: &Value) {
        let plugin = msg["plugin"].as_str().unwrap_or_default();
        match msg["t"].as_str().unwrap_or_default() {
            "vault.hello" => {
                let on: Vec<String> = msg["on"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
                // Switched off here since we last told it: it hears that first.
                self.refresh();
                if !self.host.partners().iter().any(|p| p.id == peer) {
                    return;
                }
                let link = self.links.entry(peer.to_string()).or_default();
                link.known.retain(|plugin, _| on.contains(plugin));
                link.theirs = Some(on.clone());
                self.refresh();
                for plugin in on.iter().filter(|p| self.links[peer].syncs(p)) {
                    self.send_have(peer, plugin);
                }
                self.host.changed();
            }
            "vault.have" => {
                let Ok(have) = serde_json::from_value::<BTreeMap<String, Versions>>(msg["have"].clone()) else { return };
                self.refresh();
                let Some(link) = self.links.get_mut(peer).filter(|l| l.syncs(plugin)) else { return };
                link.known.insert(plugin.to_string(), have);
                self.push(plugin);
            }
            "vault.put" => {
                self.refresh();
                if self.links.get(peer).is_some_and(|l| l.syncs(plugin)) {
                    let items = msg["items"].as_array().into_iter().flatten().filter_map(|v| serde_json::from_value::<Item>(v.clone()).ok()).collect();
                    self.put(peer, plugin, items);
                }
            }
            _ => {}
        }
    }

    fn put(&mut self, peer: &str, plugin: &str, items: Vec<Item>) {
        let (me, now) = (self.host.me(), self.host.now());
        let clashes = self.clashes.entry(plugin.to_string()).or_default();
        let Some(link) = self.links.get_mut(peer) else { return };
        let done = self.host.open(plugin, |index, values| {
            note_changes(index, &me, now);
            for item in items {
                let merged = match merge(index, values, &item) {
                    Ok(merged) => merged,
                    // It stays unseen, and comes again with the next connection.
                    Err(e) => {
                        eprintln!("[vault] {plugin}: {} from another machine: {e}", item.key);
                        continue;
                    }
                };
                if let Some(known) = link.known.get_mut(plugin) {
                    let seen = known.entry(item.key.clone()).or_default();
                    *seen = union(seen, &item.versions);
                }
                let id = (item.key.clone(), peer.to_string());
                match merged {
                    Merged::Conflict { same_value } => {
                        let against = index.sync.get(&item.key).map(|t| t.versions.clone()).unwrap_or_default();
                        clashes.insert(id, Clash { item, same_value, against });
                    }
                    _ => {
                        clashes.remove(&id);
                    }
                }
            }
        });
        if let Err(e) = done {
            eprintln!("[vault] {plugin}: {e}");
        }
        self.push(plugin);
        self.host.changed();
    }

    /// Sends every connected machine the changes it hasn't seen.
    fn push(&mut self, plugin: &str) {
        let (me, now) = (self.host.me(), self.host.now());
        let clashes = self.clashes.entry(plugin.to_string()).or_default();
        let links: Vec<(&String, &mut BTreeMap<String, Versions>)> =
            self.links.iter_mut().filter(|(_, l)| l.syncs(plugin)).filter_map(|(id, l)| l.known.get_mut(plugin).map(|k| (id, k))).collect();
        if links.is_empty() {
            return;
        }
        let out = self.host.open(plugin, |index, values| {
            note_changes(index, &me, now);
            // A conflict may be over: the secret was changed to the same, or deleted here.
            let before = clashes.len();
            clashes.retain(|(key, _), clash| {
                let ours = index.sync.get(key).map(|t| t.versions.clone()).unwrap_or_default();
                if ours == clash.against {
                    return true;
                }
                clash.against = ours;
                match merge(index, values, &clash.item) {
                    Ok(Merged::Conflict { same_value }) => {
                        clash.same_value = same_value;
                        true
                    }
                    Ok(_) => false,
                    Err(_) => true,
                }
            });
            let mut read: BTreeMap<String, Option<String>> = BTreeMap::new();
            let mut out = Vec::new();
            for (peer, known) in links {
                let mut items = Vec::new();
                for (key, track) in &index.sync {
                    let seen = known.get(key).cloned().unwrap_or_default();
                    if covers(&seen, &track.versions) {
                        continue;
                    }
                    let value = if track.gone {
                        None
                    } else {
                        let value = read.entry(key.clone()).or_insert_with(|| values.get(key).inspect_err(|e| eprintln!("[vault] {plugin}: couldn't read {key}: {e}")).ok());
                        // Not marked as sent: tried again the next time.
                        let Some(value) = value else { continue };
                        Some(value.clone())
                    };
                    known.insert(key.clone(), union(&seen, &track.versions));
                    items.push(Item { key: key.clone(), versions: track.versions.clone(), gone: track.gone, updated_at: track.updated_at, meta: track.meta.clone(), value });
                }
                if !items.is_empty() {
                    out.push((peer.clone(), items));
                }
            }
            (out, clashes.len() != before)
        });
        match out {
            Ok((out, settled)) => {
                for (peer, items) in out {
                    self.host.send(&peer, json!({"t": "vault.put", "plugin": plugin, "items": items}));
                }
                if settled {
                    self.host.changed();
                }
            }
            Err(e) => eprintln!("[vault] {plugin}: {e}"),
        }
    }

    /// Ends a conflict: `theirs` takes the other machine's version, else ours goes to it.
    fn resolve(&mut self, plugin: &str, key: &str, peer: &str, theirs: bool) -> Result<(), String> {
        let (me, now) = (self.host.me(), self.host.now());
        let id = (key.to_string(), peer.to_string());
        let clash = self.clashes.get(plugin).and_then(|c| c.get(&id)).ok_or("That's settled already.")?;
        self.host.open(plugin, |index, values| {
            note_changes(index, &me, now);
            let ours = index.sync.get(key).map(|t| t.versions.clone()).unwrap_or_default();
            let mut versions = union(&ours, &clash.item.versions);
            bump(&mut versions, &me, now);
            if theirs {
                return take(index, values, &clash.item, versions);
            }
            index.sync.get_mut(key).ok_or("The secret isn't here anymore.")?.versions = versions;
            Ok(())
        })??;
        if let Some(clashes) = self.clashes.get_mut(plugin) {
            clashes.remove(&id);
        }
        self.push(plugin);
        self.host.changed();
        Ok(())
    }

    /// The paired desktops and how each stands: `on` is our switch, `theirs` its own (null: it
    /// didn't say).
    fn machines(&self, plugin: &str) -> Value {
        let row = |p: Partner| {
            let link = self.links.get(&p.id);
            let theirs = link.and_then(|l| l.theirs.as_ref()).map(|t| t.iter().any(|v| v == plugin));
            json!({"id": p.id, "name": p.name, "online": link.is_some(), "on": p.vaults.iter().any(|v| v == plugin), "theirs": theirs})
        };
        self.host.partners().into_iter().map(row).collect()
    }

    fn conflicts(&self, plugin: &str) -> Value {
        let names: BTreeMap<String, String> = self.host.partners().into_iter().map(|p| (p.id, p.name)).collect();
        let row = |((key, peer), clash): (&(String, String), &Clash)| {
            json!({"key": key, "machine": peer, "name": names.get(peer), "updatedAt": clash.item.updated_at, "sameValue": clash.same_value})
        };
        self.clashes.get(plugin).into_iter().flatten().map(row).collect()
    }
}

// ---- in the app ----

struct Keychain(String);

impl Values for Keychain {
    fn get(&self, key: &str) -> Result<String, String> {
        vault::values::get(&self.0, key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        vault::values::set(&self.0, key, value)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        vault::values::delete(&self.0, key)
    }
}

struct Live(tauri::AppHandle);

impl Host for Live {
    fn me(&self) -> String {
        crate::connect::get().map(|c| c.config().instance_id).unwrap_or_default()
    }
    fn now(&self) -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
    }
    fn partners(&self) -> Vec<Partner> {
        let peers = crate::connect::get().map(|c| c.peers()).unwrap_or_default();
        let partner = |p: winfer_connect::peers::Peer| {
            let mut vaults = p.vaults;
            vaults.retain(|v| winfer_backend::plugins::is_enabled(v));
            vaults.sort();
            Partner { id: p.peer_id, name: p.name, vaults }
        };
        peers.into_iter().filter(|p| p.kind == Kind::Desktop).map(partner).collect()
    }
    fn open<R>(&self, plugin: &str, f: impl FnOnce(&mut Index, &dyn Values) -> R) -> Result<R, String> {
        let values = Keychain(vault::service(plugin));
        vault::with_index(plugin, |index| f(index, &values))
    }
    fn send(&self, peer: &str, msg: Value) {
        crate::connect::send(peer, msg);
    }
    fn changed(&self) {
        let _ = self.0.emit("vault://changed", ());
    }
}

enum Job {
    Up(String),
    Down(String),
    Message(String, Value),
    Refresh,
}

static ENGINE: Mutex<Option<Engine<Live>>> = Mutex::new(None);
static JOBS: OnceLock<Sender<Job>> = OnceLock::new();

fn engine() -> MutexGuard<'static, Option<Engine<Live>>> {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts syncing (desktops only). It has a thread of its own: the keychain may take its time.
pub fn start(app: tauri::AppHandle) {
    let (tx, rx) = channel();
    if JOBS.set(tx).is_err() {
        return;
    }
    *engine() = Some(Engine::new(Live(app)));
    std::thread::spawn(move || {
        loop {
            let job = match rx.recv_timeout(LOOK_EVERY) {
                Ok(job) => job,
                Err(RecvTimeoutError::Timeout) => Job::Refresh,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let mut guard = engine();
            let Some(engine) = guard.as_mut() else { return };
            match job {
                Job::Up(peer) => engine.up(&peer),
                Job::Down(peer) => engine.down(&peer),
                Job::Message(peer, msg) => engine.message(&peer, &msg),
                Job::Refresh => engine.refresh(),
            }
        }
    });
}

fn job(job: Job) {
    if let Some(jobs) = JOBS.get() {
        let _ = jobs.send(job);
    }
}

pub fn peer_up(peer: &str) {
    job(Job::Up(peer.to_string()));
}

pub fn peer_down(peer: &str) {
    job(Job::Down(peer.to_string()));
}

/// Takes a `vault.*` message; false for any other.
pub fn intercept(peer: &str, msg: &Value) -> bool {
    let ours = is_message(msg);
    if ours {
        job(Job::Message(peer.to_string(), msg.clone()));
    }
    ours
}

pub fn is_message(msg: &Value) -> bool {
    msg["t"].as_str().is_some_and(|t| t.starts_with("vault."))
}

/// A vault or a switch was changed: the other machines hear of it.
pub fn refresh() {
    job(Job::Refresh);
}

/// The user's switch for a paired desktop.
pub fn set(plugin: &str, peer: &str, on: bool) -> Result<(), String> {
    let connect = crate::connect::get().ok_or("WinferConnect isn't running.")?;
    if !connect.set_vault(peer, plugin, on) {
        return Err("That computer isn't paired with this one.".into());
    }
    refresh();
    Ok(())
}

/// The paired desktops, for the plugin's page. May wait for the keychain, as the next two.
pub fn machines(plugin: &str) -> Value {
    engine().as_ref().map_or(json!([]), |e| e.machines(plugin))
}

pub fn conflicts(plugin: &str) -> Value {
    engine().as_ref().map_or(json!([]), |e| e.conflicts(plugin))
}

pub fn resolve(plugin: &str, key: &str, peer: &str, theirs: bool) -> Result<(), String> {
    engine().as_mut().ok_or("Secrets aren't syncing.")?.resolve(plugin, key, peer, theirs)
}

#[cfg(test)]
mod tests;
