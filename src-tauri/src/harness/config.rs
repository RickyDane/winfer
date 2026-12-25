//! `winfer code` settings and paths: `<data>/harness/config.json`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::event::Mode;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// `backend/model`; empty picks the first backend that's available.
    pub model: String,
    pub effort: Option<String>,
    /// Ultracode multi-agent mode (Claude Code's `ultracode` flag, Codex's multi-agent + ultra effort, Antigravity's `/swarm`).
    pub ultracode: bool,
    pub mode: Mode,
    /// Extra MCP servers for every backend: `{ name: { command, args, env } }`.
    pub mcp_servers: serde_json::Map<String, Value>,
    /// Commands always allowed (first word), for the ChatGPT backend.
    pub allowed_commands: Vec<String>,
    /// Prompt history, newest last.
    pub history: Vec<String>,
    /// Context fill (%) at which old tool output is trimmed (ChatGPT backend); 0 = off.
    pub trim_at: u8,
    /// Context fill (%) at which the conversation is summarized; 0 = off.
    pub compact_at: u8,
    /// Show the plan in a sidebar on the right when the terminal is wide enough.
    pub plan_sidebar: bool,
    /// When every account is out of usage, wait for the limit to reset, then continue the session
    /// and send the messages that came in meanwhile (Claude Code and Codex).
    pub auto_resume: bool,
    /// The model subagents run on, per backend id ("chatgpt", "claude", "codex"); a missing or
    /// empty entry means the main model.
    pub subagents: std::collections::BTreeMap<String, SubagentModel>,
    /// A custom or local API provider (`local/<model>`), see local_llm.rs.
    /// Kept in sync with the first enabled entry in `local_apis` for backwards compatibility.
    pub local: LocalLlm,
    /// Configured custom and local API endpoints (Settings → WinferCode → Custom APIs).
    #[serde(default)]
    pub local_apis: Vec<LocalLlm>,
}

/// Wire protocol spoken with the configured custom/local API server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApiFormat {
    /// Detect from the endpoint URL and API key (Anthropic, Gemini, OpenAI Chat Completions,
    /// or OpenAI Responses with automatic fallback to Chat Completions).
    #[default]
    Auto,
    /// Anthropic Messages API (`/v1/messages`, `x-api-key`, `anthropic-version`).
    Anthropic,
    /// OpenAI Responses API (`/v1/responses`).
    OpenaiResponses,
    /// OpenAI Chat Completions API (`/v1/chat/completions`).
    OpenaiChat,
    /// Google Gemini API (via its official OpenAI-compatible `/v1beta/openai` endpoint).
    Gemini,
}

/// OpenRouter provider routing preferences (`provider` object on `/chat/completions`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenRouterProvider {
    pub only: Vec<String>,
    pub order: Vec<String>,
    pub ignore: Vec<String>,
    pub allow_fallbacks: Option<bool>,
    pub require_parameters: Option<bool>,
    pub data_collection: Option<String>,
    pub zdr: Option<bool>,
    pub quantizations: Vec<String>,
    pub sort: Option<String>,
}

impl OpenRouterProvider {
    /// Serializes configured preferences into OpenRouter's snake_case `provider` JSON object.
    /// Returns `None` when no routing option is set.
    pub fn to_request_json(&self) -> Option<Value> {
        let mut obj = serde_json::Map::new();
        let clean_list = |list: &[String]| -> Vec<String> {
            list.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
        };
        let only = clean_list(&self.only);
        if !only.is_empty() {
            obj.insert("only".into(), serde_json::json!(only));
        }
        let order = clean_list(&self.order);
        if !order.is_empty() {
            obj.insert("order".into(), serde_json::json!(order));
        }
        let ignore = clean_list(&self.ignore);
        if !ignore.is_empty() {
            obj.insert("ignore".into(), serde_json::json!(ignore));
        }
        if let Some(v) = self.allow_fallbacks {
            obj.insert("allow_fallbacks".into(), serde_json::json!(v));
        }
        if let Some(v) = self.require_parameters {
            obj.insert("require_parameters".into(), serde_json::json!(v));
        }
        if let Some(v) = self.data_collection.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("data_collection".into(), serde_json::json!(v));
        }
        if let Some(v) = self.zdr {
            obj.insert("zdr".into(), serde_json::json!(v));
        }
        let quantizations = clean_list(&self.quantizations);
        if !quantizations.is_empty() {
            obj.insert("quantizations".into(), serde_json::json!(quantizations));
        }
        if let Some(v) = self.sort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("sort".into(), serde_json::json!(v));
        }
        (!obj.is_empty()).then_some(Value::Object(obj))
    }
}

/// Where a custom or local model API listens (Settings → WinferCode → Custom APIs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalLlm {
    /// Unique sanitized slug for this endpoint (e.g. `"default"`, `"openrouter"`, `"ollama"`).
    #[serde(default)]
    pub id: String,
    /// Optional human-readable display name.
    #[serde(default)]
    pub name: String,
    /// Offer its models in the picker.
    pub enabled: bool,
    /// Host name, IP, or full base URL (`https://api.anthropic.com`, `http://127.0.0.1:8000/v1`).
    pub host: String,
    /// 0 = none (the scheme's default, or port embedded in `host`).
    pub port: u16,
    /// The API's path on the server (ignored when `host` already carries a path).
    pub path: String,
    /// API key: `x-api-key` for Anthropic, `Authorization: Bearer` for OpenAI/Gemini/compatible.
    pub api_key: String,
    /// Protocol to speak; `auto` detects from endpoint URL / API key.
    pub format: ApiFormat,
    /// Tokens; 0 = what the server reports for the model.
    pub context_window: u64,
    /// The thinking levels to offer for its models, as their chat templates name them (Qwen3.8:
    /// low, medium, xhigh); "none" turns thinking off. Empty: only the model default.
    pub efforts: Vec<String>,
    /// Also pass the level to the chat template (`chat_template_kwargs`), which is where
    /// llama.cpp, oMLX and most MLX servers let a model's template see it.
    pub template_effort: bool,
    /// Thinking-token caps per level, sent as `thinking_budget` (oMLX enforces it) or
    /// Anthropic `thinking.budget_tokens`; a level without one thinks as long as the model wants.
    pub thinking_budgets: std::collections::BTreeMap<String, u64>,
    /// Give the models a `web_search` tool when the server searches the web (oMLX).
    pub web_search: bool,
    /// OpenRouter provider routing preferences (only sent for `openrouter.ai` endpoints).
    #[serde(default)]
    pub openrouter_provider: OpenRouterProvider,
}

impl Default for LocalLlm {
    fn default() -> Self {
        LocalLlm {
            id: String::new(),
            name: String::new(),
            enabled: false,
            host: "127.0.0.1".into(), port: 8000, path: "/v1".into(), api_key: String::new(),
            format: ApiFormat::Auto,
            context_window: 0,
            efforts: ["none", "low", "medium", "xhigh"].map(String::from).into(),
            template_effort: true,
            thinking_budgets: [("low".to_string(), 1024), ("medium".to_string(), 4096)].into(),
            web_search: true,
            openrouter_provider: OpenRouterProvider::default(),
        }
    }
}

/// Sanitizes an endpoint slug to lowercase `[a-z0-9_-]` with no `/`.
pub fn sanitize_endpoint_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            out.push(c);
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('-');
            prev_sep = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Derives a default slug from an endpoint's name, host, or `"default"`.
pub fn derive_endpoint_id(c: &LocalLlm) -> String {
    let from_id = sanitize_endpoint_id(&c.id);
    if !from_id.is_empty() {
        return from_id;
    }
    let from_name = sanitize_endpoint_id(&c.name);
    if !from_name.is_empty() {
        return from_name;
    }
    if let Some(host) = crate::net_lock::host_of(&c.host) {
        let base = if host == "127.0.0.1" || host == "localhost" || host == "::1" {
            "local".to_string()
        } else {
            let trimmed = host.strip_prefix("api.").unwrap_or(&host);
            trimmed.split('.').next().unwrap_or(trimmed).to_string()
        };
        let s = sanitize_endpoint_id(&base);
        if !s.is_empty() {
            return s;
        }
    }
    "default".into()
}

/// Ensures every entry in `apis` has a unique, non-empty, sanitized `id`.
pub fn normalize_local_api_ids(apis: &mut [LocalLlm]) {
    let mut used = std::collections::HashSet::new();
    for api in apis.iter_mut() {
        let base = derive_endpoint_id(api);
        let mut candidate = base.clone();
        let mut n = 2usize;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        api.id = candidate;
    }
}

/// The model (and effort) a backend's subagents run on while the main model orchestrates.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubagentModel {
    /// The backend's own model id (no `backend/` prefix); empty = the main model.
    pub model: String,
    pub effort: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            model: String::new(),
            effort: None,
            ultracode: false,
            mode: Mode::Ask,
            mcp_servers: Default::default(),
            allowed_commands: Vec::new(),
            history: Vec::new(),
            trim_at: 60,
            compact_at: 85,
            plan_sidebar: true,
            auto_resume: true,
            subagents: Default::default(),
            local: LocalLlm::default(),
            local_apis: Vec::new(),
        }
    }
}

pub fn dir() -> PathBuf {
    // Tests never touch the user's sessions, config or checkpoints.
    if cfg!(test) {
        return std::env::temp_dir().join(format!("winfer-harness-test-{}", std::process::id()));
    }
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("dev.winfer.app").join("harness")
}

/// What the removed "lean" setups wrote: the folders of links to picked skills and Codex's short
/// prompt. Removing a folder drops its links, never the skills they point at.
pub fn remove_lean_leftovers() {
    remove_lean_leftovers_in(&dir());
}

fn remove_lean_leftovers_in(dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(dir.join("lean-skills"));
    let _ = std::fs::remove_file(dir.join("codex-lean-prompt.md"));
}

impl Config {
    /// The subagent model set for a backend (by id), if any: `(model, effort)`.
    pub fn subagent_for(&self, backend: &str) -> (Option<String>, Option<String>) {
        match self.subagents.get(backend).filter(|s| !s.model.trim().is_empty()) {
            Some(s) => (Some(s.model.trim().to_string()), s.effort.clone().filter(|e| !e.is_empty() && e != "default")),
            None => (None, None),
        }
    }

    /// Sets (or with `model` None/empty, clears) a backend's subagent model.
    pub fn set_subagent(&mut self, backend: &str, model: Option<String>, effort: Option<String>) {
        match model.filter(|m| !m.trim().is_empty()) {
            Some(model) => {
                let effort = effort.filter(|e| !e.is_empty() && e != "default");
                self.subagents.insert(backend.to_string(), SubagentModel { model, effort });
            }
            None => {
                self.subagents.remove(backend);
            }
        }
    }

    /// Migrates legacy single `local` into `local_apis`, normalizes unique ids, and keeps
    /// `local` synced with the primary endpoint.
    pub fn normalize_local_apis(&mut self) {
        if self.local_apis.is_empty() && (self.local.enabled || self.local != LocalLlm::default()) {
            let mut migrated = self.local.clone();
            if migrated.id.trim().is_empty() {
                migrated.id = "default".into();
            }
            self.local_apis.push(migrated);
        }
        normalize_local_api_ids(&mut self.local_apis);
        self.sync_local_from_apis();
    }

    /// Syncs the legacy `local` field with the first enabled endpoint in `local_apis`
    /// (or the first endpoint if none are enabled, or `LocalLlm::default()` if empty).
    pub fn sync_local_from_apis(&mut self) {
        self.local = self
            .local_apis
            .iter()
            .find(|a| a.enabled)
            .or_else(|| self.local_apis.first())
            .cloned()
            .unwrap_or_default();
    }

    /// All enabled custom/local API endpoints.
    pub fn enabled_local_apis(&self) -> Vec<LocalLlm> {
        self.local_apis.iter().filter(|a| a.enabled).cloned().collect()
    }

    pub fn load() -> Self {
        let mut c: Self = std::fs::read_to_string(dir().join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        c.normalize_local_apis();
        c
    }

    pub fn save(&self) {
        // Tests must never touch the user's settings.
        if cfg!(test) {
            return;
        }
        let _ = std::fs::create_dir_all(dir());
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(dir().join("config.json"), text);
        }
    }

    /// Changes the saved settings in place (re-read first), so the app's Settings and running
    /// `winfer code` sessions don't overwrite each other's changes.
    pub fn update(f: impl FnOnce(&mut Config)) -> Config {
        let mut c = Config::load();
        f(&mut c);
        c.save();
        c
    }

    pub fn push_history(&mut self, entry: &str) {
        if entry.trim().is_empty() || self.history.last().is_some_and(|l| l == entry) {
            return;
        }
        self.history.push(entry.to_string());
        let extra = self.history.len().saturating_sub(500);
        self.history.drain(..extra);
    }
}

/// `--clean`: leave out what the user added to winfer code (MCP servers, global instructions).
static CLEAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_clean() {
    CLEAN.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn clean() -> bool {
    CLEAN.load(std::sync::atomic::Ordering::Relaxed)
}

/// What the running turn may not do or must ask about (`{"deny": [tools], "ask": [tools]}`), over
/// everything the user's own settings allow. Set by the app with a mode for one turn; only Claude
/// Code can be held to it. Kept here so that a restarted one gets it too.
static TURN_RULES: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

pub fn set_turn_rules(rules: Option<Value>) {
    *TURN_RULES.lock().unwrap() = rules;
}

pub fn turn_rules() -> Option<Value> {
    TURN_RULES.lock().unwrap().clone()
}

/// `--outside-commands`: the user lets a chat like that run commands and use the web.
static OUTSIDE_COMMANDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_outside_commands() {
    OUTSIDE_COMMANDS.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn outside_commands() -> bool {
    OUTSIDE_COMMANDS.load(std::sync::atomic::Ordering::Relaxed)
}

/// `--outside`: someone else's message started this chat (native `Pane::outside`). It looks
/// things up in the project's files and hands over its draft: no edit tools, no other servers, and
/// commands only with [`set_outside_commands`].
static OUTSIDE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_outside() {
    OUTSIDE.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn outside() -> bool {
    OUTSIDE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The MCP servers every backend gets: winfer's own (set by the app on panes, like pi's
/// `WINFER_PI_MCP`) plus the user's.
pub fn mcp_servers(config: &Config) -> serde_json::Map<String, Value> {
    let mut servers = std::env::var("WINFER_HARNESS_MCP")
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, Value>>(&t).ok())
        .unwrap_or_default();
    if outside() {
        servers.retain(|name, _| name == "winfer");
        return servers;
    }
    // "Alles lokal": none of the user's own servers (they may reach anywhere); the conductor
    // only winfer's.
    if crate::net_lock::locked() {
        if crate::net_lock::conductor() {
            servers.retain(|name, _| name == "winfer");
        }
        return servers;
    }
    if !clean() {
        for (k, v) in &config.mcp_servers {
            servers.insert(k.clone(), v.clone());
        }
    }
    servers
}

/// Project instructions: AGENTS.md (or CLAUDE.md) from the cwd up to the repo root, plus the
/// user's global `~/.config/winfer/AGENTS.md`.
pub fn project_instructions(cwd: &std::path::Path) -> String {
    let mut parts = Vec::new();
    if let Some(home) = dirs::home_dir().filter(|_| !clean()) {
        if let Ok(text) = std::fs::read_to_string(home.join(".config/winfer/AGENTS.md")) {
            parts.push(text);
        }
    }
    let mut found = Vec::new();
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        for name in ["AGENTS.md", "CLAUDE.md"] {
            if let Ok(text) = std::fs::read_to_string(d.join(name)) {
                found.push(format!("# {}\n\n{text}", d.join(name).display()));
                break;
            }
        }
        if d.join(".git").exists() {
            break;
        }
        dir = d.parent();
    }
    found.reverse();
    parts.extend(found);
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openrouter_provider_to_request_json_emits_snake_case_and_omits_empty() {
        assert_eq!(OpenRouterProvider::default().to_request_json(), None);

        let p = OpenRouterProvider {
            only: vec![" wafer/fp8 ".into(), "".into()],
            order: vec!["deepinfra".into(), "together".into()],
            ignore: vec!["azure".into()],
            allow_fallbacks: Some(false),
            require_parameters: Some(true),
            data_collection: Some("deny".into()),
            zdr: Some(true),
            quantizations: vec!["fp8".into(), "bf16".into()],
            sort: Some("throughput".into()),
        };
        let j = p.to_request_json().expect("should emit json");
        assert_eq!(
            j,
            serde_json::json!({
                "only": ["wafer/fp8"],
                "order": ["deepinfra", "together"],
                "ignore": ["azure"],
                "allow_fallbacks": false,
                "require_parameters": true,
                "data_collection": "deny",
                "zdr": true,
                "quantizations": ["fp8", "bf16"],
                "sort": "throughput"
            })
        );
    }

    #[test]
    fn migrates_legacy_local_and_normalizes_unique_ids_and_syncs() {
        // Default untouched config stays empty.
        let mut empty = Config::default();
        empty.normalize_local_apis();
        assert!(empty.local_apis.is_empty());
        assert_eq!(empty.local, LocalLlm::default());

        // Legacy enabled local migrates into local_apis with "default" id.
        let mut legacy = Config::default();
        legacy.local.enabled = true;
        legacy.local.host = "https://openrouter.ai/api/v1".into();
        legacy.normalize_local_apis();
        assert_eq!(legacy.local_apis.len(), 1);
        assert_eq!(legacy.local_apis[0].id, "default");
        assert_eq!(legacy.local.id, "default");
        assert_eq!(legacy.enabled_local_apis().len(), 1);

        // Unique id normalization sanitizes slashes/spaces and deduplicates collisions.
        let mut multi = Config::default();
        multi.local_apis = vec![
            LocalLlm { id: "Open/Router!".into(), enabled: false, host: "https://openrouter.ai/api/v1".into(), ..Default::default() },
            LocalLlm { id: "open-router".into(), enabled: true, host: "https://openrouter.ai/api/v1".into(), ..Default::default() },
            LocalLlm { id: "".into(), name: "My Ollama".into(), enabled: true, host: "http://127.0.0.1:11434/v1".into(), ..Default::default() },
        ];
        multi.normalize_local_apis();
        assert_eq!(multi.local_apis[0].id, "open-router");
        assert_eq!(multi.local_apis[1].id, "open-router-2");
        assert_eq!(multi.local_apis[2].id, "my-ollama");
        // `local` syncs to the first enabled endpoint.
        assert_eq!(multi.local.id, "open-router-2");
        assert_eq!(multi.enabled_local_apis().len(), 2);

        // Clearing local_apis resets `local` to default.
        multi.local_apis.clear();
        multi.sync_local_from_apis();
        assert_eq!(multi.local, LocalLlm::default());
    }

    #[test]
    fn saved_lean_settings_are_ignored_and_what_lean_wrote_goes_without_the_skills_it_linked() {
        let old = r#"{"model":"claude/opus","leanBridges":true,"leanAllSkills":false,"leanSkills":["caveman"],"leanCodex":true,"leanCodexPrompt":true}"#;
        let c: super::Config = serde_json::from_str(old).unwrap();
        assert_eq!(c.model, "claude/opus");

        let root = std::env::temp_dir().join(format!("winfer-unlean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (harness, skill) = (root.join("harness"), root.join("skills/caveman"));
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "x").unwrap();
        let links = harness.join("lean-skills/abc/.claude/skills");
        std::fs::create_dir_all(&links).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&skill, links.join("caveman")).unwrap();
        std::fs::write(harness.join("codex-lean-prompt.md"), "x").unwrap();
        std::fs::write(harness.join("config.json"), old).unwrap();

        super::remove_lean_leftovers_in(&harness);
        assert!(!harness.join("lean-skills").exists() && !harness.join("codex-lean-prompt.md").exists());
        assert!(harness.join("config.json").exists());
        assert!(skill.join("SKILL.md").exists(), "the linked skill is the user's");
        let _ = std::fs::remove_dir_all(&root);
    }
}
