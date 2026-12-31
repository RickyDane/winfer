//! Several Claude Code / Codex / Antigravity sign-ins, used in order: when one account's plan runs
//! out, agents continue on the next.
//!
//! The first account of each agent is its default sign-in (`~/.claude`, `~/.codex`, `~/.gemini`). Every other
//! account gets its own config dir (`CLAUDE_CONFIG_DIR` / `CODEX_HOME`) under winfer's data dir,
//! which keeps its credentials apart: Claude Code names its Keychain entry after the config dir,
//! Codex keeps `auth.json` in it. Sessions, settings and skills are symlinked from the default
//! dir, so a session started on one account resumes on another.
//!
//! Antigravity (`agy`) has no variable for its folder but a flag, `--gemini_dir=<dir>`
//! ([`args_for`]), which has to come before any subcommand. The flag alone isn't enough: agy looks in
//! the system keyring first, where there's one item for the whole machine, whatever the folder. With
//! `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` it never asks the keyring and keeps the sign-in in
//! `<dir>/antigravity-cli/antigravity-oauth-token`, so accounts can run side by side with the user's
//! own HOME. Its shared CLI server is one per folder too. Older CLIs ignore the variable and would
//! mix the accounts, so they get none ([`check`]).
//!
//! The list lives in a JSON file (not the app's database) because `winfer code` reads it too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT: &str = "default";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    /// "claude", "codex" or "agy".
    pub provider: String,
    pub label: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    /// In failover order.
    #[serde(default)]
    accounts: Vec<Account>,
    /// Account id → when its usage resets (unix ms); 0 when unknown. `<id>#<pool>` when only one
    /// of the account's quotas is out ([`agy_pool`]).
    #[serde(default)]
    exhausted: BTreeMap<String, i64>,
    /// The user turned off moving agents to another account at a usage limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stay_on_account: bool,
    /// Account id → when the agent said it isn't signed in (unix ms). Holds until its sign-in
    /// files change (signed in again).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    signed_out: BTreeMap<String, i64>,
    /// Account id → the agent's own memory, where the user chose otherwise than its settings say
    /// ([`set_memory`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    memory: BTreeMap<String, bool>,
}

/// An account as the app shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    #[serde(flatten)]
    pub account: Account,
    pub dir: String,
    pub signed_in: bool,
    /// The sign-in's email, when its credential file records one.
    pub email: Option<String>,
    /// Out of usage until (unix ms; 0 = unknown), if so.
    pub exhausted_until: Option<i64>,
    /// Whether the agent keeps a memory of its own on this account; None when it can't be switched.
    pub memory: Option<bool>,
}

pub const PROVIDERS: [&str; 3] = ["claude", "codex", "agy"];

/// Antigravity's quotas, which run out apart: Gemini's, and the one of the other vendors' models.
pub const AGY_POOLS: [&str; 2] = ["gemini", "other"];

/// Which of [`AGY_POOLS`] an Antigravity model uses (`agy/gemini-4-neon`, `claude-opus-5-5`); None
/// when no model is named.
pub fn agy_pool(model: &str) -> Option<&'static str> {
    let model = model.trim().to_ascii_lowercase();
    let name = model.strip_prefix("agy/").unwrap_or(&model);
    if name.is_empty() || name == "agy" || name == "default" {
        return None;
    }
    Some(if name.contains("gemini") { "gemini" } else { "other" })
}

/// The key an account's run-out is marked under: the account, or one of its quotas.
pub fn pool_key(id: &str, pool: Option<&str>) -> String {
    pool.map_or_else(|| id.to_string(), |p| format!("{id}#{p}"))
}

fn base() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("winfer-accounts-test-{}", std::process::id()));
    }
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("dev.winfer.app")
}

fn file_path() -> PathBuf {
    base().join("accounts.json")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// An exhausted account with no known reset is retried after this long.
const UNKNOWN_RESET_MS: i64 = 30 * 60 * 1000;

fn load() -> File {
    let mut file: File = std::fs::read_to_string(file_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    for provider in PROVIDERS {
        if !file.accounts.iter().any(|a| a.provider == provider && a.id == default_id(provider)) {
            let at = file.accounts.iter().position(|a| a.provider == provider).unwrap_or(file.accounts.len());
            file.accounts.insert(at, Account { id: default_id(provider), provider: provider.into(), label: "Default".into(), enabled: true });
        }
    }
    file
}

fn save(file: &File) -> Result<(), String> {
    let path = file_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// The default account's id for an agent ("claude:default").
pub fn default_id(provider: &str) -> String {
    format!("{provider}:{DEFAULT}")
}

pub fn provider_of(id: &str) -> &str {
    id.split(':').next().unwrap_or(id)
}

fn is_default(id: &str) -> bool {
    id.ends_with(&format!(":{DEFAULT}"))
}

/// The agent's own config dir: what it uses with no override.
pub fn default_dir(provider: &str) -> Option<PathBuf> {
    let (var, name) = match provider {
        "claude" => ("CLAUDE_CONFIG_DIR", ".claude"),
        "codex" => ("CODEX_HOME", ".codex"),
        // Tests link folders into it: never the real one.
        "agy" if cfg!(test) => return Some(base().join("home/.gemini")),
        "agy" => return dirs::home_dir().map(|h| h.join(".gemini")),
        _ => return None,
    };
    crate::env::env_var(var)
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(name)))
}

/// Where an account keeps its sign-in and state.
pub fn dir(id: &str) -> Option<PathBuf> {
    let provider = provider_of(id);
    if is_default(id) {
        return default_dir(provider);
    }
    let name = id.split_once(':')?.1;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then(|| base().join("accounts").join(provider).join(name))
}

/// The config dir the agent runs with on `account` (None: the default sign-in).
pub fn config_dir(provider: &str, account: Option<&str>) -> Option<PathBuf> {
    account.and_then(dir).or_else(|| default_dir(provider))
}

/// Whether the agent itself sees this dir as overridden (Claude Code's Keychain naming).
pub fn overridden(id: &str) -> bool {
    let var = match provider_of(id) {
        "claude" => "CLAUDE_CONFIG_DIR",
        "codex" => "CODEX_HOME",
        _ => return !is_default(id),
    };
    !is_default(id) || crate::env::env_var(var).is_some()
}

/// What an account shares with the default dir. Never credentials or the account record.
fn shared(provider: &str) -> &'static [&'static str] {
    match provider {
        "claude" => &["projects", "settings.json", "CLAUDE.md", "agents", "commands", "skills", "plugins", "todos", "file-history", "shell-snapshots", "plans"],
        "codex" => &["sessions", "archived_sessions", "config.toml", "AGENTS.md", "prompts", "skills", "history.jsonl", "rules"],
        // Not `daemon` (the shared CLI server's address), `plugin_data` or `mcp`: they belong to the sign-in.
        // `presence` has the locks of the open conversations, so it goes with them.
        "agy" => &[
            "GEMINI.md", "config", "skills", "agents",
            "antigravity-cli/settings.json", "antigravity-cli/keybindings.json", "antigravity-cli/history.jsonl", "antigravity-cli/agents", "antigravity-cli/plugins", "antigravity-cli/knowledge",
            "antigravity-cli/conversations", "antigravity-cli/conversation_summaries.db", "antigravity-cli/brain", "antigravity-cli/implicit", "antigravity-cli/annotations", "antigravity-cli/media_cas", "antigravity-cli/presence",
        ],
        _ => &[],
    }
}

/// Creates the account's dir and links its shared state from the default dir. Idempotent.
pub fn ensure_links(id: &str) -> Result<(), String> {
    if is_default(id) {
        return Ok(());
    }
    let provider = provider_of(id);
    let (Some(dir), Some(primary)) = (dir(id), default_dir(provider)) else { return Err(format!("Unknown account {id}")) };
    if provider == "agy" {
        for name in ["antigravity-cli/settings.json", "antigravity-cli/keybindings.json"] {
            adopt_rewritten(&primary.join(name), &dir.join(name)).map_err(|e| format!("Couldn't link {name}: {e}"))?;
        }
        seed_agy_onboarding(&primary, &dir);
    }
    link_shared(&primary, &dir, shared(provider))
}

/// A shared file the agent saved by replacing it is no longer a link: what was saved goes to the
/// default dir (unless that one is newer), and the link is made again.
fn adopt_rewritten(source: &Path, target: &Path) -> std::io::Result<()> {
    if !target.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Ok(());
    }
    if modified_ms(target) > modified_ms(source) {
        if let Some(parent) = source.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = source.with_extension("winfer-tmp");
        std::fs::copy(target, &tmp)?;
        std::fs::rename(&tmp, source)?;
    }
    std::fs::remove_file(target)
}

/// Antigravity's first-run setup, once done for the default sign-in, isn't asked again: it would
/// take the first text typed into a terminal pane.
fn seed_agy_onboarding(primary: &Path, dir: &Path) {
    let name = "antigravity-cli/cache/onboarding.json";
    let done = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|v| v["onboardingComplete"] == true);
    let (source, target) = (primary.join(name), dir.join(name));
    if done(&source) && !done(&target) {
        let _ = target.parent().map(std::fs::create_dir_all);
        let _ = std::fs::copy(source, target);
    }
}

fn link_shared(primary: &Path, dir: &Path, names: &[&str]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for name in names {
        let source = primary.join(name);
        let target = dir.join(name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if target.symlink_metadata().is_ok() {
            // A shared folder deleted from the default dir leaves the link dangling, and the agent
            // can't write through it (e.g. Claude Code's plan files): make the folder again.
            if target.is_symlink() && !source.exists() && !name.contains('.') {
                std::fs::create_dir_all(&source).map_err(|e| e.to_string())?;
            }
            continue;
        }
        // Folders the agent would create later are made now, so they're shared from the start.
        if !source.exists() {
            if name.contains('.') {
                continue;
            }
            std::fs::create_dir_all(&source).map_err(|e| e.to_string())?;
        }
        symlink(&source, &target).map_err(|e| format!("Couldn't link {name}: {e}"))?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(source: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, target)
}

#[cfg(windows)]
fn symlink(source: &Path, target: &Path) -> std::io::Result<()> {
    if source.is_dir() { std::os::windows::fs::symlink_dir(source, target) } else { std::os::windows::fs::symlink_file(source, target) }
}

/// Claude Code's account record (`.claude.json`): copied once without the sign-in, so a new
/// account keeps project trust and MCP servers and skips onboarding.
fn seed_claude_state(dir: &Path) {
    let target = dir.join(".claude.json");
    if target.exists() {
        return;
    }
    let source = if crate::env::env_var("CLAUDE_CONFIG_DIR").is_some() {
        default_dir("claude").map(|d| d.join(".claude.json"))
    } else {
        dirs::home_dir().map(|h| h.join(".claude.json"))
    };
    let Some(mut state) = source
        .and_then(|s| std::fs::read_to_string(s).ok())
        .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
    else {
        return;
    };
    if let Some(obj) = state.as_object_mut() {
        for key in ["oauthAccount", "userID", "primaryApiKey", "customApiKeyResponses", "s1mAccessCache", "cachedGrowthBookFeatures", "cachedStatsigGates"] {
            obj.remove(key);
        }
    }
    let _ = std::fs::write(target, serde_json::to_vec_pretty(&state).unwrap_or_default());
}

/// The environment that runs an agent on this account: nothing for the default sign-in.
pub fn env_for(id: Option<&str>) -> Vec<(String, String)> {
    let Some(id) = id.filter(|id| !is_default(id)) else { return Vec::new() };
    let Some(dir) = dir(id) else { return Vec::new() };
    if let Err(e) = ensure_links(id) {
        eprintln!("winfer: account {id}: {e}");
    }
    let (var, value) = match provider_of(id) {
        "claude" => ("CLAUDE_CONFIG_DIR", dir.to_string_lossy().into_owned()),
        "agy" => ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1".into()),
        _ => ("CODEX_HOME", dir.to_string_lossy().into_owned()),
    };
    vec![(var.to_string(), value)]
}

/// The arguments that run an agent on this account, before all others; goes with [`env_for`].
/// Only Antigravity takes its folder this way.
pub fn args_for(id: Option<&str>) -> Vec<String> {
    let Some(id) = id.filter(|id| !is_default(id) && provider_of(id) == "agy") else { return Vec::new() };
    dir(id).map(|d| vec![format!("--gemini_dir={}", d.to_string_lossy())]).unwrap_or_default()
}

// Memory -----------------------------------------------------------------------------------------
//
// What Claude Code (auto memory) and Codex (memories) note down by themselves and read again in later
// sessions. Their settings files are shared by all accounts, so one account's choice is given to the
// agent as it starts, and only where it differs from those files. Antigravity only has a memory for
// some sign-ins and doesn't say for which, so there's nothing to show for it.

const CLAUDE_NO_MEMORY: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";

/// What an agent's own settings say about its memory.
#[derive(Debug, Clone, Copy, PartialEq)]
struct OwnMemory {
    on: bool,
    /// Set in a place that outranks what winfer starts the agent with.
    fixed: bool,
}

/// Claude Code's: on by default. Its variable outranks `autoMemoryEnabled` both ways, and the one in
/// the settings' `env` outranks the one it's started with.
fn claude_memory(settings: &Value, var: Option<&str>) -> OwnMemory {
    let on = |v: &str| match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(false),
        "0" | "false" | "no" | "off" => Some(true),
        _ => None,
    };
    if let Some(on) = settings["env"][CLAUDE_NO_MEMORY].as_str().and_then(on) {
        return OwnMemory { on, fixed: true };
    }
    OwnMemory { on: var.and_then(on).unwrap_or(settings["autoMemoryEnabled"] != false), fixed: false }
}

/// Whether Codex's config has it neither write nor read memories, whatever the feature says.
fn codex_memory_unused(config: &toml::Table) -> bool {
    let off = |key: &str| config.get("memories").and_then(|m| m.get(key)).and_then(toml::Value::as_bool) == Some(false);
    off("generate_memories") && off("use_memories")
}

/// Codex's: a feature that's off by default.
fn codex_memory(config: &toml::Table) -> OwnMemory {
    let feature = config.get("features").and_then(|f| f.get("memories")).and_then(toml::Value::as_bool).unwrap_or(false);
    OwnMemory { on: feature && !codex_memory_unused(config), fixed: false }
}

/// A settings file as the account's agent reads it: the default dir's when it isn't linked yet.
fn settings_text(id: &str, name: &str) -> String {
    let dirs = [dir(id), default_dir(provider_of(id))];
    let text = dirs.into_iter().flatten().find_map(|d| std::fs::read_to_string(d.join(name)).ok()).unwrap_or_default();
    text.trim_start_matches('\u{feff}').to_string()
}

fn codex_config(id: &str) -> toml::Table {
    settings_text(id, "config.toml").parse().unwrap_or_default()
}

fn own_memory(id: &str) -> Option<OwnMemory> {
    match provider_of(id) {
        "claude" => {
            let settings = serde_json::from_str(&settings_text(id, "settings.json")).unwrap_or_default();
            Some(claude_memory(&settings, crate::env::env_var(CLAUDE_NO_MEMORY).as_deref()))
        }
        "codex" => Some(codex_memory(&codex_config(id))),
        _ => None,
    }
}

fn memory_in(file: &File, id: &str, own: OwnMemory) -> bool {
    file.memory.get(id).copied().filter(|_| !own.fixed).unwrap_or(own.on)
}

/// Records the user's choice; none is kept where it's what the agent's settings say, so that a later
/// change there (Claude Code's `/memory`) counts.
fn choose_memory(file: &mut File, id: &str, own: OwnMemory, on: bool) -> Result<(), String> {
    if own.on == on {
        file.memory.remove(id);
    } else if own.fixed {
        return Err(format!("Claude Code's settings.json sets {CLAUDE_NO_MEMORY} under \"env\", which decides this for every account. Remove it there first."));
    } else {
        file.memory.insert(id.to_string(), on);
    }
    Ok(())
}

/// Turns the agent's own memory on or off for one account, for the sessions started from now on. What
/// it has noted down so far stays.
pub fn set_memory(id: &str, on: bool) -> Result<(), String> {
    let own = own_memory(id).ok_or("This agent's memory can't be switched from here.")?;
    let mut file = load();
    if !file.accounts.iter().any(|a| a.id == id) {
        return Err("Unknown account".into());
    }
    choose_memory(&mut file, id, own, on)?;
    save(&file)
}

/// The user's choice for the account `provider` runs on (None: its default sign-in).
fn chosen_memory(provider: &str, account: Option<&str>) -> Option<(String, bool)> {
    let id = account.map_or_else(|| default_id(provider), String::from);
    let on = *load().memory.get(&id)?;
    Some((id, on))
}

/// The environment that gives Claude Code the account's choice of memory. Unlike [`env_for`], the
/// default sign-in can have one too.
pub fn memory_env(provider: &str, account: Option<&str>) -> Option<(String, String)> {
    let (_, on) = chosen_memory(provider, account).filter(|_| provider == "claude")?;
    Some((CLAUDE_NO_MEMORY.into(), if on { "0" } else { "1" }.into()))
}

/// The same for Codex, which takes it as arguments.
pub fn memory_args(provider: &str, account: Option<&str>) -> Vec<String> {
    let Some((id, on)) = chosen_memory(provider, account).filter(|_| provider == "codex") else { return Vec::new() };
    codex_memory_args(on, on && codex_memory_unused(&codex_config(&id)))
}

fn codex_memory_args(on: bool, unused: bool) -> Vec<String> {
    let mut args = vec![if on { "--enable" } else { "--disable" }, "memories"];
    if unused {
        args.extend(["-c", "memories.generate_memories=true", "-c", "memories.use_memories=true"]);
    }
    args.into_iter().map(String::from).collect()
}

/// The oldest Antigravity CLI seen to keep sign-ins apart (see the top of this file).
const AGY_MIN: [u32; 3] = [1, 5, 25];

fn agy_separates(version: Option<&str>) -> Result<(), String> {
    let Some(version) = version else { return Err("winfer can't tell which Antigravity CLI this is, so it only uses its default sign-in.".into()) };
    let mut parts = version.split(|c: char| !c.is_ascii_digit()).map(|p| p.parse::<u32>().unwrap_or(0));
    let have = [parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0)];
    if have >= AGY_MIN {
        return Ok(());
    }
    Err(format!("Antigravity {version} has one sign-in for the whole machine. Update it (agy update) to use several accounts."))
}

/// Whether the agent can run on this account without mixing it up with another. An Antigravity
/// CLI that isn't installed can't mix anything.
pub fn check(id: Option<&str>) -> Result<(), String> {
    let agy = id.is_some_and(|id| !is_default(id) && provider_of(id) == "agy");
    if !agy || cfg!(test) || crate::env::find_command("agy").is_none() {
        return Ok(());
    }
    agy_separates(crate::usage::agy_version().as_deref())
}

/// Where an Antigravity account keeps its sign-in as a file (the default one also in the keyring).
pub fn agy_token_file(id: &str) -> Option<PathBuf> {
    dir(id).map(|d| d.join("antigravity-cli/antigravity-oauth-token"))
}

/// An Antigravity sign-in, `{ token: { access_token, refresh_token, expiry, … }, id_token_email, … }`:
/// None when `text` isn't one that can be used.
pub fn agy_parse(text: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    v["token"]["refresh_token"].as_str().is_some_and(|t| !t.trim().is_empty()).then_some(v)
}

fn agy_file(id: &str) -> Option<Value> {
    agy_parse(&std::fs::read_to_string(agy_token_file(id)?).ok()?)
}

/// An account's Antigravity sign-in, from where agy itself reads it: the keyring first for the
/// default one, its file for the others.
pub fn agy_sign_in(id: &str) -> Option<Value> {
    if is_default(id) && !cfg!(test) {
        if let Some(v) = crate::usage::agy_keyring() {
            return Some(v);
        }
    }
    agy_file(id)
}

/// Whether the default Antigravity sign-in is there, and its email. Asking the keyring starts a
/// process, so its answer holds for a while.
fn agy_default() -> (bool, Option<String>) {
    static KEYRING: std::sync::Mutex<Option<(std::time::Instant, (bool, Option<String>))>> = std::sync::Mutex::new(None);
    if let Some(v) = agy_file(&default_id("agy")) {
        return (true, agy_email(&v));
    }
    if cfg!(test) {
        return (false, None);
    }
    let mut seen = KEYRING.lock().unwrap();
    if let Some((_, found)) = seen.as_ref().filter(|(at, _)| at.elapsed().as_secs() < 15) {
        return found.clone();
    }
    let found = crate::usage::agy_keyring().map_or((false, None), |v| (true, agy_email(&v)));
    *seen = Some((std::time::Instant::now(), found.clone()));
    found
}

fn agy_email(v: &Value) -> Option<String> {
    v["id_token_email"].as_str().and_then(non_empty_email)
}

fn marked_until(file: &File, key: &str, now: i64) -> Option<i64> {
    let until = *file.exhausted.get(key)?;
    let effective = if until > 0 { until } else { i64::MAX };
    (effective > now).then_some(until)
}

/// Until when the whole account is out: marked so, or each of its quotas is.
fn exhausted_until(file: &File, id: &str, now: i64) -> Option<i64> {
    marked_until(file, id, now).or_else(|| {
        if provider_of(id) != "agy" {
            return None;
        }
        let pools: Option<Vec<i64>> = AGY_POOLS.iter().map(|p| marked_until(file, &pool_key(id, Some(p)), now)).collect();
        pools?.into_iter().min()
    })
}

/// Until when the account is out for a model that uses `pool` (None: for any).
fn exhausted_in(file: &File, id: &str, pool: Option<&str>, now: i64) -> Option<i64> {
    exhausted_until(file, id, now).or_else(|| marked_until(file, &pool_key(id, Some(pool?)), now))
}

/// The email a sign-in belongs to: Claude Code records it in `.claude.json`'s `oauthAccount`
/// (at `~/.claude.json` for the default sign-in, inside the config dir for the others), Codex
/// in the `email` claim of the `id_token` in its `auth.json`. Display only — never verified.
fn non_empty_email(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

fn claude_email(state: &Value) -> Option<String> {
    state["oauthAccount"]["emailAddress"].as_str().and_then(non_empty_email)
}

fn codex_email(auth: &Value) -> Option<String> {
    use base64::Engine;
    let payload = auth["tokens"]["id_token"].as_str()?.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims["email"].as_str().and_then(non_empty_email)
}

pub fn email(id: &str) -> Option<String> {
    let dir = dir(id)?;
    match provider_of(id) {
        "claude" => {
            let mut files = vec![dir.join(".claude.json")];
            if !overridden(id) {
                if let Some(home) = dirs::home_dir() {
                    files.insert(0, home.join(".claude.json"));
                }
            }
            files.iter().find_map(|f| {
                let text = std::fs::read_to_string(f).ok()?;
                let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
                claude_email(&value)
            })
        }
        "codex" => {
            let text = std::fs::read_to_string(dir.join("auth.json")).ok()?;
            let auth: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
            codex_email(&auth)
        }
        "agy" if is_default(id) => agy_default().1,
        "agy" => agy_email(&agy_file(id)?),
        _ => None,
    }
}

/// Claude Code's own record of the account (`.claude.json`, with `oauthAccount`): next to the
/// config dir for the default sign-in, inside it otherwise.
pub fn claude_record(id: &str) -> Option<PathBuf> {
    if !overridden(id) {
        return dirs::home_dir().map(|h| h.join(".claude.json"));
    }
    dir(id).map(|d| d.join(".claude.json"))
}

/// Records in Claude Code's state for the account `id` that the user trusts the project in `folder`,
/// so that it doesn't ask before an agent's first start there. Never for the home folder, which would
/// go for everything cloned into it later: there it asks. Left alone when it's recorded already or
/// the file can't be read.
pub fn trust_project(id: &str, folder: &Path) -> Result<(), String> {
    let (Some(record), Some(home)) = (claude_record(id), dirs::home_dir()) else { return Ok(()) };
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // Claude Code may save its state in between: then again, with that.
    for _ in 0..5 {
        if record_trust(&record, folder, &home)? {
            return Ok(());
        }
    }
    Err(format!("{} keeps changing", record.display()))
}

/// False: `record` changed meanwhile, and stays as it is.
fn record_trust(record: &Path, folder: &Path, home: &Path) -> Result<bool, String> {
    // The file itself, where it's a link into someone's dotfiles.
    let record = &std::fs::canonicalize(record).unwrap_or_else(|_| record.to_path_buf());
    let stamp = || std::fs::metadata(record).ok().map(|m| (m.modified().ok(), m.len()));
    let before = stamp();
    let mut state: Value = match std::fs::read_to_string(record) {
        Ok(t) => serde_json::from_str(t.trim_start_matches('\u{feff}')).map_err(|e| format!("{}: {e}", record.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(format!("{}: {e}", record.display())),
    };
    let folder = std::fs::canonicalize(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    if home.starts_with(&folder) {
        return Ok(true);
    }
    // Claude Code asks about the repository, wherever in it the agent starts.
    let project = folder.ancestors().take_while(|d| !home.starts_with(d)).find(|d| d.join(".git").exists()).unwrap_or(&folder).to_string_lossy().into_owned();
    if state["projects"][&project]["hasTrustDialogAccepted"] == true {
        return Ok(true);
    }
    let odd = || format!("{} isn't as expected", record.display());
    let projects = state.as_object_mut().ok_or_else(odd)?.entry("projects").or_insert_with(|| serde_json::json!({}));
    let entry = projects.as_object_mut().ok_or_else(odd)?.entry(project).or_insert_with(|| serde_json::json!({}));
    entry.as_object_mut().ok_or_else(odd)?.insert("hasTrustDialogAccepted".into(), true.into());
    // Never half written: Claude Code may read it now.
    let tmp = record.with_extension(format!("json.winfer-{}", std::process::id()));
    let text = serde_json::to_vec_pretty(&state).map_err(|e| e.to_string())?;
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = open.open(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, &text)).and_then(|()| {
        if stamp() != before {
            return std::fs::remove_file(&tmp).map(|()| false);
        }
        std::fs::rename(&tmp, record).map(|()| true)
    });
    written.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", record.display())
    })
}

/// Whether Claude Code has a sign-in in `dir`: its credentials file (Linux, Windows, and macOS
/// without a Keychain), or on macOS, where the Keychain can't be read without a prompt, the
/// account record it writes on sign-in. `token` is a sign-in through the environment.
fn claude_signed_in(dir: &Path, record: Option<&Path>, keychain: bool, token: bool) -> bool {
    token
        || dir.join(".credentials.json").is_file()
        || keychain && record.and_then(|r| std::fs::read_to_string(r).ok()).is_some_and(|t| t.contains("\"oauthAccount\""))
}

/// A sign-in the default Claude account gets from winfer's environment (`claude setup-token`,
/// an API key); the other accounts' config dirs don't change that, so only the default counts it.
fn claude_env_token() -> bool {
    ["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY"].iter().any(|v| crate::env::env_var(v).is_some())
}

/// Whether the account has a sign-in on this machine (from its files; no Keychain prompt).
fn has_sign_in(id: &str) -> bool {
    let Some(dir) = dir(id) else { return false };
    match provider_of(id) {
        "codex" => dir.join("auth.json").is_file(),
        "agy" if is_default(id) => agy_default().0,
        "agy" => agy_file(id).is_some() && check(Some(id)).is_ok(),
        _ => claude_signed_in(&dir, claude_record(id).as_deref(), cfg!(target_os = "macos"), is_default(id) && claude_env_token()),
    }
}

/// The files a new sign-in rewrites: one changing after the agent said "not logged in" means
/// the account was signed in again.
fn sign_in_files(id: &str) -> Vec<PathBuf> {
    let Some(dir) = dir(id) else { return Vec::new() };
    match provider_of(id) {
        "codex" => vec![dir.join("auth.json")],
        "agy" => agy_token_file(id).into_iter().collect(),
        _ => vec![dir.join(".credentials.json")],
    }
}

/// An account the agent said isn't signed in is retried after this long even when its files
/// don't show a new sign-in (a Keychain sign-in leaves none).
const SIGNED_OUT_RETRY_MS: i64 = 60 * 60 * 1000;

fn modified_ms(path: &Path) -> Option<i64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// Whether the agent said the account isn't signed in, and it hasn't been signed in since.
fn marked_out(file: &File, id: &str, files: &[PathBuf], now: i64) -> bool {
    let Some(&at) = file.signed_out.get(id) else { return false };
    at + SIGNED_OUT_RETRY_MS > now && !files.iter().filter_map(|f| modified_ms(f)).any(|m| m > at)
}

fn signed_in_with(file: &File, id: &str, now: i64) -> bool {
    has_sign_in(id) && !marked_out(file, id, &sign_in_files(id), now)
}

/// The accounts to try for an agent, in order: enabled, signed in and not out of usage.
pub fn pick(provider: &str, exclude: &[&str]) -> Option<String> {
    pick_in(provider, None, exclude)
}

/// [`pick`], for a model that uses the quota `pool` ([`agy_pool`]).
pub fn pick_in(provider: &str, pool: Option<&str>, exclude: &[&str]) -> Option<String> {
    let file = load();
    let now = now_ms();
    first_usable(&file, provider, pool, exclude, now, |id| signed_in_with(&file, id, now))
}

fn first_usable(file: &File, provider: &str, pool: Option<&str>, exclude: &[&str], now: i64, signed_in: impl Fn(&str) -> bool) -> Option<String> {
    file.accounts
        .iter()
        .filter(|a| a.provider == provider && a.enabled && !exclude.contains(&a.id.as_str()))
        .find(|a| exhausted_in(file, &a.id, pool, now).is_none() && signed_in(&a.id))
        .map(|a| a.id.clone())
}

/// Whether the account is enabled, signed in and has usage left.
pub fn usable(id: &str) -> bool {
    usable_in(id, None)
}

/// [`usable`], for a model that uses the quota `pool`.
pub fn usable_in(id: &str, pool: Option<&str>) -> bool {
    let file = load();
    let now = now_ms();
    file.accounts.iter().any(|a| a.id == id && a.enabled) && exhausted_in(&file, id, pool, now).is_none() && signed_in_with(&file, id, now)
}

/// Records that the agent said the account isn't signed in ("Not logged in · Please run
/// /login"): agents skip it until it's signed in again.
pub fn mark_signed_out(id: &str) {
    let mut file = load();
    file.signed_out.insert(id.to_string(), now_ms());
    let _ = save(&file);
}

/// The account was just signed in (a pushed sign-in, a login): forget it said it wasn't.
pub fn clear_signed_out(id: &str) {
    let mut file = load();
    if file.signed_out.remove(id).is_some() {
        let _ = save(&file);
    }
}

/// Whether there's more than the default account for this agent.
pub fn has_alternatives(provider: &str) -> bool {
    load().accounts.iter().filter(|a| a.provider == provider && a.enabled).count() > 1
}

pub fn label(id: &str) -> String {
    load().accounts.into_iter().find(|a| a.id == id).map(|a| a.label).unwrap_or_else(|| id.to_string())
}

/// Whether an agent whose account runs out of usage moves to another by itself (on unless the
/// user turned it off). Kept with the accounts so the harness processes see it too.
pub fn auto_switch() -> bool {
    !load().stay_on_account
}

pub fn set_auto_switch(on: bool) -> Result<(), String> {
    let mut file = load();
    file.stay_on_account = !on;
    save(&file)
}

/// Records that an account ran out of usage (until `reset_at`, unix ms, if known). `id` may be a
/// [`pool_key`]: only that quota is out.
pub fn mark_exhausted(id: &str, reset_at: Option<i64>) {
    let mut file = load();
    let until = reset_at.filter(|&t| t > now_ms()).unwrap_or_else(|| now_ms() + UNKNOWN_RESET_MS);
    file.exhausted.insert(id.to_string(), until);
    let _ = save(&file);
}

pub fn clear_exhausted(id: &str) {
    let mut file = load();
    if forget_exhausted(&mut file, id) {
        let _ = save(&file);
    }
}

/// Drops the account's marks, its quotas' too.
fn forget_exhausted(file: &mut File, id: &str) -> bool {
    let before = file.exhausted.len();
    file.exhausted.retain(|key, _| key.split('#').next() != Some(id));
    file.exhausted.len() != before
}

pub fn list() -> Vec<Entry> {
    let file = load();
    let now = now_ms();
    file.accounts
        .iter()
        .map(|a| Entry {
            account: a.clone(),
            dir: dir(&a.id).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
            signed_in: signed_in_with(&file, &a.id, now),
            email: email(&a.id),
            exhausted_until: exhausted_until(&file, &a.id, now),
            memory: own_memory(&a.id).map(|own| memory_in(&file, &a.id, own)),
        })
        .collect()
}

fn add(provider: &str, label: &str) -> Result<Account, String> {
    if !PROVIDERS.contains(&provider) {
        return Err(format!("Accounts aren't supported for {provider}"));
    }
    // Any account but the default one will do to ask.
    check(Some(&format!("{provider}:new")))?;
    let mut file = load();
    let id = (2..).map(|n| format!("{provider}:account-{n}")).find(|id| !file.accounts.iter().any(|a| &a.id == id) && !dir(id).is_some_and(|d| d.exists())).unwrap();
    let account = Account { id: id.clone(), provider: provider.into(), label: if label.trim().is_empty() { format!("Account {}", id.rsplit('-').next().unwrap_or("2")) } else { label.trim().into() }, enabled: true };
    ensure_links(&id)?;
    if provider == "claude" {
        seed_claude_state(&dir(&id).unwrap());
    }
    let at = file.accounts.iter().rposition(|a| a.provider == provider).map_or(file.accounts.len(), |i| i + 1);
    file.accounts.insert(at, account.clone());
    save(&file)?;
    Ok(account)
}

// Commands ---------------------------------------------------------------------------------------

#[tauri::command]
pub fn accounts_list() -> Vec<Entry> {
    list()
}

#[tauri::command]
pub fn accounts_add(provider: String, label: String) -> Result<Account, String> {
    add(&provider, &label)
}

/// Forgets an account and deletes its own files (the shared ones are links, left alone).
#[tauri::command]
pub fn accounts_remove(id: String) -> Result<(), String> {
    if is_default(&id) {
        return Err("The default account can't be removed.".into());
    }
    let mut file = load();
    file.accounts.retain(|a| a.id != id);
    forget_exhausted(&mut file, &id);
    file.signed_out.remove(&id);
    file.memory.remove(&id);
    save(&file)?;
    if let Some(dir) = dir(&id) {
        remove_account_dir(&dir);
    }
    Ok(())
}

/// Deletes an account dir without following its links into the shared state.
fn remove_account_dir(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_symlink() => {
                    let _ = std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path));
                }
                Ok(t) if t.is_dir() => remove_account_dir(&path),
                _ => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

#[tauri::command]
pub fn accounts_update(id: String, label: Option<String>, enabled: Option<bool>) -> Result<(), String> {
    let mut file = load();
    let account = file.accounts.iter_mut().find(|a| a.id == id).ok_or("Unknown account")?;
    if let Some(label) = label.filter(|l| !l.trim().is_empty()) {
        account.label = label.trim().into();
    }
    if let Some(enabled) = enabled {
        account.enabled = enabled;
    }
    save(&file)
}

/// Sets the failover order of one agent's accounts.
#[tauri::command]
pub fn accounts_reorder(provider: String, ids: Vec<String>) -> Result<(), String> {
    let mut file = load();
    let (mut mine, others): (Vec<Account>, Vec<Account>) = file.accounts.into_iter().partition(|a| a.provider == provider);
    mine.sort_by_key(|a| ids.iter().position(|id| id == &a.id).unwrap_or(usize::MAX));
    file.accounts = others.into_iter().chain(mine).collect();
    save(&file)
}

#[tauri::command]
pub fn accounts_clear_exhausted(id: String) {
    clear_exhausted(&id);
}

#[tauri::command]
pub fn accounts_mark_exhausted(id: String, reset_at: Option<i64>) {
    mark_exhausted(&id, reset_at);
}

/// The next account to use for an agent, skipping `exclude`.
#[tauri::command]
pub fn accounts_pick(provider: String, exclude: Vec<String>) -> Option<String> {
    pick(&provider, &exclude.iter().map(String::as_str).collect::<Vec<_>>())
}

/// How to sign an account in: the command to run in a terminal, and its environment.
#[derive(Debug, Serialize)]
pub struct Login {
    pub command: String,
    pub env: BTreeMap<String, String>,
}

#[tauri::command]
pub fn accounts_login(id: String) -> Result<Login, String> {
    check(Some(&id))?;
    ensure_links(&id)?;
    clear_signed_out(&id);
    let command = match provider_of(&id) {
        "claude" => "claude /login".to_string(),
        "codex" => "codex login".to_string(),
        // Quoted for the shell it's typed into: the folder can have spaces in its path.
        "agy" => {
            let args = args_for(Some(&id)).iter().map(|a| format!("'{}' ", a.replace('\'', r"'\''"))).collect::<String>();
            format!("agy {args}login")
        }
        p => return Err(format!("Accounts aren't supported for {p}")),
    };
    let mut env: BTreeMap<String, String> = env_for(Some(&id)).into_iter().collect();
    if is_default(&id) {
        env.clear();
    }
    Ok(Login { command, env })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_switch_is_on_until_turned_off() {
        assert!(!serde_json::from_str::<File>("{}").unwrap().stay_on_account);
        assert!(auto_switch());
        set_auto_switch(false).unwrap();
        assert!(!auto_switch());
        // The failover entry points of the harness stay put.
        assert_eq!(crate::harness::backend::next_account("claude", None, None), None);
        assert_eq!(crate::harness::backend::resume_account("claude", None), None);
        set_auto_switch(true).unwrap();
        assert!(auto_switch());
    }

    #[test]
    fn memory_starts_as_the_agents_settings_have_it() {
        let claude = |settings: &str, var| {
            let own = claude_memory(&serde_json::from_str(settings).unwrap(), var);
            (own.on, own.fixed)
        };
        assert_eq!(claude("{}", None), (true, false));
        assert_eq!(claude(r#"{"autoMemoryEnabled":false}"#, None), (false, false));
        assert_eq!(claude(r#"{"autoMemoryEnabled":false}"#, Some("0")), (true, false));
        assert_eq!(claude("{}", Some("1")), (false, false));
        assert_eq!(claude(r#"{"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"1"}}"#, Some("0")), (false, true));
        assert_eq!(claude_memory(&Value::Null, None), OwnMemory { on: true, fixed: false });

        let codex = |config: &str| codex_memory(&config.parse().unwrap()).on;
        assert!(!codex(""));
        assert!(!codex("[features]\nmemories = false"));
        assert!(codex("[features]\nmemories = true # on"));
        assert!(codex("features.memories = true\n[memories]\nuse_memories = false"));
        assert!(!codex("features.memories = true\n[memories]\nuse_memories = false\ngenerate_memories = false"));
        assert_eq!(own_memory("agy:default"), None);
    }

    #[test]
    fn memory_is_chosen_per_account() {
        let mut file = File::default();
        let own = OwnMemory { on: true, fixed: false };
        choose_memory(&mut file, "claude:account-2", own, false).unwrap();
        assert!(!memory_in(&file, "claude:account-2", own));
        assert!(memory_in(&file, "claude:default", own));
        // Back to what the settings say: they decide again.
        choose_memory(&mut file, "claude:account-2", own, true).unwrap();
        assert!(file.memory.is_empty());
        assert!(!memory_in(&file, "claude:account-2", OwnMemory { on: false, fixed: false }));
        // Where the settings outrank winfer, the switch shows what they say and can't be moved.
        let fixed = OwnMemory { on: false, fixed: true };
        assert!(choose_memory(&mut file, "claude:default", fixed, true).is_err());
        file.memory.insert("claude:default".into(), true);
        assert!(!memory_in(&file, "claude:default", fixed));
    }

    #[test]
    fn codex_gets_its_memory_as_arguments() {
        assert_eq!(codex_memory_args(false, false), ["--disable", "memories"]);
        assert_eq!(codex_memory_args(true, false), ["--enable", "memories"]);
        assert_eq!(codex_memory_args(true, true).len(), 6);
    }

    #[test]
    fn links_shared_state_but_never_credentials() {
        let root = std::env::temp_dir().join(format!("winfer-accounts-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let primary = root.join("primary");
        std::fs::create_dir_all(primary.join("projects")).unwrap();
        std::fs::write(primary.join("settings.json"), "{}").unwrap();
        std::fs::write(primary.join(".credentials.json"), "secret").unwrap();
        let dir = root.join("acct");
        link_shared(&primary, &dir, shared("claude")).unwrap();
        // Idempotent.
        link_shared(&primary, &dir, shared("claude")).unwrap();
        assert!(dir.join("projects").symlink_metadata().unwrap().file_type().is_symlink());
        assert!(dir.join("settings.json").symlink_metadata().unwrap().file_type().is_symlink());
        assert!(dir.join("skills").exists(), "missing folders are created and shared");
        assert!(!dir.join("CLAUDE.md").exists(), "missing files aren't linked");
        assert!(!dir.join(".credentials.json").exists());
        // A shared folder deleted later is made again, so its link isn't left dangling.
        std::fs::remove_dir_all(primary.join("plans")).unwrap();
        link_shared(&primary, &dir, shared("claude")).unwrap();
        assert!(dir.join("plans").is_dir());
        remove_account_dir(&dir);
        assert!(!dir.exists());
        assert!(primary.join("projects").is_dir(), "removing an account leaves shared state");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exhaustion_expires() {
        let mut file = File::default();
        file.exhausted.insert("claude:account-2".into(), 1_000);
        assert_eq!(exhausted_until(&file, "claude:account-2", 500), Some(1_000));
        assert_eq!(exhausted_until(&file, "claude:account-2", 2_000), None);
        assert_eq!(exhausted_until(&file, "claude:other", 0), None);
    }

    #[test]
    fn emails_come_from_the_sign_in_files() {
        use base64::Engine;
        use serde_json::json;
        assert_eq!(claude_email(&json!({ "oauthAccount": { "emailAddress": " a@b.c " } })).as_deref(), Some("a@b.c"));
        assert_eq!(claude_email(&json!({ "oauthAccount": {} })), None);
        assert_eq!(claude_email(&json!({})), None);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"email":"x@y.z"}"#);
        assert_eq!(codex_email(&json!({ "tokens": { "id_token": format!("h.{payload}.s") } })).as_deref(), Some("x@y.z"));
        assert_eq!(codex_email(&json!({ "tokens": {} })), None);
        assert_eq!(codex_email(&json!({ "tokens": { "id_token": "not-a-jwt" } })), None);
    }

    #[test]
    fn claude_sign_ins_come_from_credentials_not_the_account_record() {
        let root = std::env::temp_dir().join(format!("winfer-accounts-signin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let record = root.join(".claude.json");
        // A logged-out config dir (a server's own ~/.claude): not signed in, default or not.
        assert!(!claude_signed_in(&root, Some(&record), false, false));
        assert!(!claude_signed_in(&root, Some(&record), true, false));
        // A stale account record isn't a sign-in where credentials live in a file.
        std::fs::write(&record, r#"{"oauthAccount":{"emailAddress":"a@b.c"}}"#).unwrap();
        assert!(!claude_signed_in(&root, Some(&record), false, false));
        // On macOS the record stands in for the Keychain item.
        assert!(claude_signed_in(&root, Some(&record), true, false));
        // A token in the environment.
        assert!(claude_signed_in(&root, None, false, true));
        // The credentials file (a pushed sign-in on Linux).
        std::fs::write(root.join(".credentials.json"), "{}").unwrap();
        assert!(claude_signed_in(&root, None, false, false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pick_skips_signed_out_accounts() {
        let account = |id: &str| Account { id: id.into(), provider: "claude".into(), label: id.into(), enabled: true };
        let mut file = File { accounts: vec![account("claude:default"), account("claude:account-2"), account("claude:account-3")], ..Default::default() };
        // The default account is first, but a pushed one is the one signed in.
        let pushed = |id: &str| id != "claude:default";
        assert_eq!(first_usable(&file, "claude", None, &[], 0, pushed).as_deref(), Some("claude:account-2"));
        assert_eq!(first_usable(&file, "claude", None, &[], 0, |_| true).as_deref(), Some("claude:default"));
        assert_eq!(first_usable(&file, "claude", None, &[], 0, |_| false), None);
        // Out of usage, or excluded: the next signed-in one.
        file.exhausted.insert("claude:account-2".into(), 10);
        assert_eq!(first_usable(&file, "claude", None, &[], 0, pushed).as_deref(), Some("claude:account-3"));
        assert_eq!(first_usable(&file, "claude", None, &["claude:account-3"], 0, pushed), None);
        assert_eq!(first_usable(&file, "codex", None, &[], 0, |_| true), None);
    }

    #[test]
    fn antigravitys_quotas_run_out_apart() {
        assert_eq!((agy_pool("agy/gemini-4-neon"), agy_pool("claude-opus-5-5"), agy_pool("agy/"), agy_pool("")), (Some("gemini"), Some("other"), None, None));
        let account = |id: &str| Account { id: id.into(), provider: "agy".into(), label: id.into(), enabled: true };
        let mut file = File { accounts: vec![account("agy:default"), account("agy:account-2")], ..Default::default() };
        let pick = |file: &File, pool: Option<&str>| first_usable(file, "agy", pool, &[], 5, |_| true);
        // Only its Claude quota is out: Gemini goes on there, Claude moves.
        file.exhausted.insert(pool_key("agy:default", Some("other")), 10);
        assert_eq!(pick(&file, Some("gemini")).as_deref(), Some("agy:default"));
        assert_eq!(pick(&file, None).as_deref(), Some("agy:default"));
        assert_eq!(pick(&file, Some("other")).as_deref(), Some("agy:account-2"));
        assert_eq!(exhausted_until(&file, "agy:default", 5), None);
        // Both: the account is out, until the first is back.
        file.exhausted.insert(pool_key("agy:default", Some("gemini")), 20);
        assert_eq!(exhausted_until(&file, "agy:default", 5), Some(10));
        assert_eq!(pick(&file, None).as_deref(), Some("agy:account-2"));
        assert_eq!(exhausted_until(&file, "agy:default", 15), None);
        // "Try again now" drops both, and nothing of another account's.
        file.exhausted.insert(pool_key("agy:account-2", Some("gemini")), 20);
        assert!(forget_exhausted(&mut file, "agy:default"));
        assert_eq!(file.exhausted.keys().collect::<Vec<_>>(), ["agy:account-2#gemini"]);
    }

    #[test]
    fn antigravity_accounts_keep_their_own_sign_in_and_share_the_rest() {
        // `default_dir` and the accounts are in a temp folder in tests.
        let home = default_dir("agy").unwrap();
        assert!(home.starts_with(std::env::temp_dir()));
        std::fs::create_dir_all(home.join("antigravity-cli/cache")).unwrap();
        std::fs::write(home.join("antigravity-cli/settings.json"), r#"{"a":1}"#).unwrap();
        std::fs::write(home.join("antigravity-cli/cache/onboarding.json"), r#"{"onboardingComplete":true}"#).unwrap();
        std::fs::write(home.join("antigravity-cli/antigravity-oauth-token"), r#"{"token":{"refresh_token":"made-up"},"id_token_email":"a@b.c"}"#).unwrap();
        let id = "agy:unit-test";
        let dir = dir(id).unwrap();
        ensure_links(id).unwrap();
        ensure_links(id).unwrap();
        for name in ["config", "skills", "antigravity-cli/conversations", "antigravity-cli/brain", "antigravity-cli/settings.json"] {
            assert!(dir.join(name).is_symlink(), "{name} is shared");
        }
        assert!(dir.join("antigravity-cli/cache/onboarding.json").is_file(), "set up already");
        for name in ["antigravity-cli/antigravity-oauth-token", "antigravity-cli/daemon", "antigravity-cli/plugin_data"] {
            assert!(dir.join(name).symlink_metadata().is_err(), "{name} is the sign-in's own");
        }
        // Only the default one is signed in.
        assert!(has_sign_in("agy:default") && !has_sign_in(id));
        assert_eq!((email("agy:default").as_deref(), email(id)), (Some("a@b.c"), None));
        // An empty or broken file (agy cut off while writing) isn't a sign-in.
        for text in ["", "{", r#"{"token":{"refresh_token":""}}"#, "[]"] {
            std::fs::write(agy_token_file(id).unwrap(), text).unwrap();
            assert!(!has_sign_in(id), "{text:?}");
        }
        std::fs::write(agy_token_file(id).unwrap(), r#"{"token":{"refresh_token":"other"},"id_token_email":"d@e.f"}"#).unwrap();
        assert_eq!((has_sign_in(id), email(id).as_deref()), (true, Some("d@e.f")));
        // It runs with its folder and without the keyring; the default one as it always did.
        assert_eq!(env_for(Some(id)), [("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(), "1".to_string())]);
        assert_eq!(args_for(Some(id)), [format!("--gemini_dir={}", dir.display())]);
        assert!(args_for(Some("agy:default")).is_empty() && env_for(Some("agy:default")).is_empty() && args_for(Some("claude:account-2")).is_empty());
        assert_eq!(accounts_login(id.into()).unwrap().command, format!("agy '--gemini_dir={}' login", dir.display()));
        assert_eq!(accounts_login("agy:default".into()).unwrap().command, "agy login");
        // Settings saved on the account by replacing the file reach the shared one, and stay linked.
        let settings = dir.join("antigravity-cli/settings.json");
        std::fs::remove_file(&settings).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&settings, r#"{"a":2}"#).unwrap();
        ensure_links(id).unwrap();
        assert!(settings.is_symlink());
        assert_eq!(std::fs::read_to_string(home.join("antigravity-cli/settings.json")).unwrap(), r#"{"a":2}"#);
        remove_account_dir(&dir);
        assert!(!dir.exists() && home.join("antigravity-cli/brain").is_dir() && agy_token_file("agy:default").unwrap().is_file());
    }

    #[test]
    fn an_older_antigravity_gets_no_second_account() {
        assert!(agy_separates(Some("1.6.4")).is_ok() && agy_separates(Some("1.5.25")).is_ok() && agy_separates(Some("2.0")).is_ok());
        assert!(agy_separates(Some("1.5.24")).unwrap_err().contains("agy update"));
        assert!(agy_separates(Some("1.5.10")).is_err() && agy_separates(None).is_err());
    }

    #[test]
    fn signed_out_marks_hold_until_a_new_sign_in() {
        let root = std::env::temp_dir().join(format!("winfer-accounts-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let creds = root.join(".credentials.json");
        std::fs::write(&creds, "{}").unwrap();
        let files = vec![creds.clone(), root.join("missing")];
        let written = modified_ms(&creds).unwrap();
        let mut file = File::default();
        assert!(!marked_out(&file, "claude:default", &files, written));
        // Marked after the sign-in was written: out, until the retry time passes.
        file.signed_out.insert("claude:default".into(), written + 1_000);
        assert!(marked_out(&file, "claude:default", &files, written + 2_000));
        assert!(!marked_out(&file, "claude:default", &files, written + 1_000 + SIGNED_OUT_RETRY_MS));
        assert!(!marked_out(&file, "claude:account-2", &files, written + 2_000));
        // Signed in again since (the credentials changed after the mark): usable.
        file.signed_out.insert("claude:default".into(), written - 1_000);
        assert!(!marked_out(&file, "claude:default", &files, written));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_project_is_trusted_once_and_the_rest_stays() {
        let dir = std::env::temp_dir().join(format!("winfer-trust-{}", std::process::id()));
        let sub = dir.join("repo/crates/a");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(dir.join("repo/.git")).unwrap();
        let record = dir.join(".claude.json");
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&record).unwrap()).unwrap();
        let repo = std::fs::canonicalize(dir.join("repo")).unwrap().to_string_lossy().into_owned();
        let was = serde_json::json!({ "userID": "u", "projects": { repo.as_str(): { "history": [1] }, "/other": {} } });
        std::fs::write(&record, was.to_string()).unwrap();
        let trust = |folder: &Path| record_trust(&record, folder, &dir.join("home"));
        assert_eq!(trust(&sub), Ok(true));
        let mut now = was;
        now["projects"][&repo]["hasTrustDialogAccepted"] = true.into();
        assert_eq!(read(), now);
        std::fs::remove_file(&record).unwrap();
        assert_eq!(trust(&sub), Ok(true));
        assert_eq!(read()["projects"][&repo]["hasTrustDialogAccepted"], true);
        // Something it can't read isn't replaced.
        std::fs::write(&record, "{ half").unwrap();
        assert!(trust(&sub).is_err());
        assert_eq!(std::fs::read_to_string(&record).unwrap(), "{ half");
        // Home is never trusted, also when it's a repository of its own: only the folder in it is.
        let notes = dir.join("home/notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(dir.join("home/.git")).unwrap();
        std::fs::write(&record, "{}").unwrap();
        assert_eq!((trust(&dir.join("home")), trust(&dir)), (Ok(true), Ok(true)));
        assert_eq!(read(), serde_json::json!({}));
        assert_eq!(trust(&notes), Ok(true));
        let notes = std::fs::canonicalize(&notes).unwrap().to_string_lossy().into_owned();
        assert_eq!(read()["projects"].as_object().unwrap().keys().collect::<Vec<_>>(), [&notes]);
        // A linked record stays a link.
        #[cfg(unix)]
        {
            let link = dir.join("link.json");
            std::os::unix::fs::symlink(&record, &link).unwrap();
            assert_eq!(record_trust(&link, &sub, &dir.join("home")), Ok(true));
            assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(read()["projects"][&repo]["hasTrustDialogAccepted"], true);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ids_map_to_dirs() {
        assert_eq!(provider_of("codex:account-2"), "codex");
        assert!(dir("claude:account-2").unwrap().ends_with("accounts/claude/account-2"));
        assert!(dir("claude:../x").is_none());
        assert!(env_for(Some("claude:default")).is_empty());
        assert!(env_for(None).is_empty());
    }
}
