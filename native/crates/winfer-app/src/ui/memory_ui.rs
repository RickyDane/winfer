//! Jarvis's memory in the app: the store at `<data>/home/memory/`, the conductor's `memory_*`
//! tools and context excerpt, sync with paired desktops, and its Settings parts. The logic is in
//! `winfer_core::memory` and `winfer_connect::caps`.

use crate::theme::T_XS;
use super::settings_kit::panel;
use super::settings_system::{Look, button};
use super::*;

use std::path::PathBuf;

use serde_json::Value;
use winfer_connect::caps;
use winfer_core::memory::tools::{self, PendingForget};
use winfer_core::memory::{ConflictResolution, DEFAULT_PROMPT_MAX_TOKENS, MemoryStore, wire};

use crate::voice::{CONDUCTOR, HomePane, home_pane};

/// How often hand edits are picked up and expired entries pruned without anyone asking.
const REFRESH_TICKS: u32 = 15;

#[derive(Default)]
pub(super) struct Memory {
    store: Option<MemoryStore>,
    pending: PendingForget,
    sync: wire::Sync,
    /// The conductor's session and the excerpt it last got.
    given: Option<(EntityId, String)>,
    ticks: u32,
}

fn dir() -> PathBuf {
    PathBuf::from(super::home::home_dir()).join("memory")
}

fn machine_id() -> String {
    crate::connect::get().map_or_else(
        || winfer_connect::peers::Config::load(&crate::backend::data_dir().join("connect.json")).instance_id,
        |c| c.config().instance_id,
    )
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Whether memory may sync with this paired machine.
fn allowed(peer: &str) -> bool {
    crate::connect::get().is_some_and(|c| c.peers().iter().any(|p| p.peer_id == peer && caps::syncs_memory(p.kind, p.memory)))
}

fn send_all(messages: Vec<(String, wire::Message)>) {
    for (peer, msg) in messages {
        if allowed(&peer) {
            crate::connect::send(&peer, msg.encode());
        }
    }
}

impl Root {
    /// The store, opened on first use, with hand edits read in and expired entries pruned.
    pub(super) fn memory_store(&mut self) -> Result<&mut MemoryStore, String> {
        match &mut self.memory.store {
            Some(store) => store.reload().map_err(|e| e.to_string())?,
            None => self.memory.store = Some(MemoryStore::open(dir(), machine_id()).map_err(|e| e.to_string())?),
        }
        let store = self.memory.store.as_mut().ok_or_else(|| "Memory isn't available.".to_string())?;
        // What's saved now is local-only while the tier is on, and only then readable.
        store.set_local_tier(crate::local_tier::on());
        Ok(store)
    }

    /// Passes local changes on to the peers that sync.
    fn memory_push(&mut self) {
        if let Some(store) = &self.memory.store {
            send_all(self.memory.sync.push(store));
        }
    }

    fn memory_workspace(&self, cx: &App) -> Option<String> {
        self.state.read(cx).active().map(|w| w.name.clone())
    }

    /// The excerpt for the workspace the user is in.
    pub(super) fn memory_excerpt(&mut self, cx: &App) -> String {
        let workspace = self.memory_workspace(cx);
        self.memory_store().map(|s| s.prompt_excerpt(workspace.as_deref(), DEFAULT_PROMPT_MAX_TOKENS)).unwrap_or_default()
    }

    /// Remembers what a new conductor session got in its system prompt.
    pub(super) fn memory_given(&mut self, session: EntityId, excerpt: String) {
        self.memory.given = Some((session, excerpt));
    }

    /// Gives the conductor the excerpt with its next message when it changed.
    pub(super) fn memory_context(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.home_model(CONDUCTOR) else { return };
        let excerpt = self.memory_excerpt(cx);
        let id = model.entity_id();
        if self.memory.given.as_ref().is_some_and(|(s, e)| *s == id && *e == excerpt) {
            return;
        }
        model.update(cx, |m, _| m.context_note = Some(tools::prompt_note(&excerpt)));
        self.memory.given = Some((id, excerpt));
    }

    /// The names of the vault's secrets, which nothing saved may mention.
    pub(super) fn vault_secret_names(&self) -> Vec<String> {
        let mut plugins: Vec<String> = self.plugins.infos.iter().filter_map(|p| p["id"].as_str().map(str::to_string)).collect();
        if !plugins.iter().any(|p| p == "secrets") {
            plugins.push("secrets".into());
        }
        plugins.into_iter().filter_map(|p| winfer_backend::vault::vault_list(p).ok()).flatten().map(|s| s.key).collect()
    }

    /// Something was saved outside a tool call: peers and the conductor hear of it.
    pub(super) fn memory_changed(&mut self, cx: &mut Context<Self>) {
        self.memory_push();
        self.memory_context(cx);
    }

    /// A `memory_*` call; only the Home conductor has them.
    pub(super) fn memory_tool(&mut self, pane_id: &str, tool: &str, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        if home_pane(pane_id) != Some(HomePane::Conductor) {
            return Err("Only Home's orchestrator has Jarvis's memory.".into());
        }
        // The vault's secret names never go into memory.
        let secrets = self.vault_secret_names();
        let workspace = self.memory_workspace(cx);
        self.memory_store()?;
        let Memory { store, pending, .. } = &mut self.memory;
        let store = store.as_mut().ok_or("Memory isn't available.")?;
        store.secret_filter_mut().set_vault_names(secrets);
        let out = tools::run(store, pending, tool, a, workspace.as_deref(), now_ms())?;
        let mut text = out.text;
        if out.changed {
            self.memory_push();
            self.memory_context(cx);
        }
        if out.forgot {
            let waiting = self.memory_unreached();
            if !waiting.is_empty() {
                text.push_str(&format!("\nStill to be deleted on (when they connect): {}.", waiting.join(", ")));
            }
            text.push_str("\nUnpaired machines, backups and old chat transcripts aren't reached.");
        }
        Ok(text)
    }

    /// Paired desktops that sync memory but can't be reached now.
    fn memory_unreached(&self) -> Vec<String> {
        let Some(connect) = crate::connect::get() else { return Vec::new() };
        connect
            .peers()
            .into_iter()
            .filter(|p| caps::syncs_memory(p.kind, p.memory) && !(connect.is_up(&p.peer_id) && self.memory.sync.has(&p.peer_id)))
            .map(|p| p.name)
            .collect()
    }

    /// Tells a paired desktop whether we sync memory with it, and asks for what we're missing.
    pub(super) fn memory_greet(&mut self, peer: &str) {
        let Some(connect) = crate::connect::get() else { return };
        // Servers never hear of memory at all.
        if !connect.peers().iter().any(|p| p.peer_id == peer && p.kind == winfer_connect::pairing::Kind::Desktop) {
            return;
        }
        let on = allowed(peer);
        crate::connect::send(peer, caps::hello(if on { &[caps::MEMORY] } else { &[] }));
        if !on {
            self.memory.sync.drop_peer(peer);
        }
    }

    pub(super) fn memory_peer_down(&mut self, peer: &str) {
        self.memory.sync.drop_peer(peer);
    }

    /// `hello` and `mem.*` from a paired machine.
    pub(super) fn on_memory_message(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        if !allowed(peer) {
            return;
        }
        if msg["t"] == "hello" {
            if !caps::has(msg, caps::MEMORY) {
                self.memory.sync.drop_peer(peer);
            } else if let Ok(store) = self.memory_store() {
                let hello = wire::Message::Hello(store.hello());
                crate::connect::send(peer, hello.encode());
            }
            return;
        }
        let Some(message) = wire::Message::decode(msg) else { return };
        if self.memory_store().is_err() {
            return;
        }
        let Memory { store, sync, .. } = &mut self.memory;
        let Some(store) = store.as_mut() else { return };
        match sync.handle(store, peer, message) {
            Ok(handled) => {
                if let Some(reply) = handled.reply {
                    crate::connect::send(peer, reply.encode());
                }
                if handled.changed {
                    self.memory_push();
                    self.memory_context(cx);
                    cx.notify();
                }
            }
            Err(e) => eprintln!("[memory] sync with {peer}: {e}"),
        }
    }

    /// The per-machine switch in Settings → WinferConnect.
    pub(super) fn memory_switch(&mut self, peer: &str, on: bool, cx: &mut Context<Self>) {
        let Some(connect) = crate::connect::get() else { return };
        connect.set_memory(peer, on);
        self.memory_greet(peer);
        if on && let Ok(store) = self.memory_store() {
            let hello = wire::Message::Hello(store.hello());
            crate::connect::send(peer, hello.encode());
        }
        cx.notify();
    }

    /// Once a second: now and then pick up hand edits, prune, sync and refresh the excerpt.
    pub(super) fn tick_memory(&mut self, cx: &mut Context<Self>) {
        self.memory.ticks = self.memory.ticks.wrapping_add(1);
        if !self.memory.ticks.is_multiple_of(REFRESH_TICKS) || (self.memory.store.is_none() && !dir().exists()) {
            return;
        }
        if let Err(e) = self.memory_store().and_then(|s| s.prune_expired().map_err(|e| e.to_string())) {
            eprintln!("[memory] {e}");
            return;
        }
        self.memory_push();
        self.memory_context(cx);
    }

    /// Opens the memory files in the file viewer, where they can be edited.
    pub(super) fn open_memory(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.memory_store() {
            return self.toast(format!("Couldn't open the memory: {e}"), cx);
        }
        let root = dir();
        let me = root.join("ich.md");
        if !me.exists() {
            let _ = std::fs::write(&me, "# Ich\n");
        }
        let mut files: Vec<PathBuf> = ["leute.md", "beobachtet.md"].iter().map(|f| root.join(f)).filter(|p| p.exists()).collect();
        if let Ok(projects) = std::fs::read_dir(root.join("projekte")) {
            files.extend(projects.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")));
        }
        self.update_state(cx, |s| {
            s.settings_open = false;
            s.set_view(View::Workspace);
        });
        let open = |this: &mut Self, path: PathBuf, background: bool, cx: &mut Context<Self>| {
            let path = path.to_string_lossy().into_owned();
            this.viewer.update(cx, |v, cx| v.open(path, None, background, cx));
        };
        for file in files {
            open(self, file, true, cx);
        }
        open(self, me, false, cx);
    }

    /// Settings → WinferConnect: entries changed on two machines, until the user picks one.
    pub(super) fn memory_conflicts(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        if self.memory.store.is_none() {
            if !dir().exists() {
                return None;
            }
            self.memory_store().ok()?;
        }
        let store = self.memory.store.as_ref()?;
        let rows: Vec<(String, String, String, String)> = store
            .conflicts()
            .iter()
            .filter_map(|x| {
                let mine = store.get(&x.entry_id)?.text.clone();
                Some((x.entry_id.clone(), x.area.heading(), mine, x.loser_text.clone()))
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let mut list = panel(c);
        for (i, (id, area, mine, other)) in rows.into_iter().enumerate() {
            let choose = |key: &str, label: &'static str, resolution: ConflictResolution, cx: &mut Context<Self>| {
                let entry = id.clone();
                button(c, SharedString::from(format!("memory-{key}-{id}")), None, label, Look::Plain, true).on_click(cx.listener(move |this, _, _, cx| {
                    let done = this.memory_store().and_then(|s| s.resolve_conflict(&entry, resolution.clone()).map_err(|e| e.to_string()));
                    match done {
                        Ok(_) => {
                            this.memory_push();
                            this.memory_context(cx);
                        }
                        Err(e) => this.toast(e, cx),
                    }
                    cx.notify();
                }))
            };
            let keep = choose("keep", "Keep this", ConflictResolution::KeepWinner, cx);
            let take = choose("other", "Keep other", ConflictResolution::KeepLoser, cx);
            list = list.child(div().flex().items_center().gap_3().px_3p5().py_2p5().when(i > 0, |d| d.border_t_1().border_color(c.border))
                .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                    .child(div().text_size(T_XS).text_color(c.subtle).child(area))
                    .child(div().text_size(px(12.5)).text_color(c.fg).child(format!("This: {mine}")))
                    .child(div().text_size(px(12.5)).text_color(c.muted).child(format!("Other: {other}"))))
                .child(keep)
                .child(take));
        }
        Some(div().flex().flex_col().gap_2()
            .child(super::settings_kit::section_tight(c, "Memory conflicts", Some("changed on two machines".into())))
            .child(list))
    }
}

/// The tool list the conductor gets.
pub(super) fn agent_tools() -> Vec<Value> {
    tools::schemas()
}

pub(super) fn is_tool(name: &str) -> bool {
    tools::NAMES.contains(&name)
}

/// The excerpt's part of a new conductor's system prompt.
pub(super) fn system_part(excerpt: &str) -> String {
    if excerpt.trim().is_empty() { String::new() } else { tools::prompt_note(excerpt) }
}
