//! Custom and local model APIs for `winfer code`: Anthropic, OpenAI, Google Gemini, OpenRouter,
//! DeepSeek, Groq, Mistral, xAI, and self-hosted/local servers (vLLM, LM Studio, Ollama,
//! llama.cpp, oMLX…). Settings → WinferCode → Custom APIs sets the endpoint and key.
//! The agent loop is the ChatGPT backend's (Responses API with winfer's own tools), with
//! transparent request + SSE translation for Anthropic Messages and OpenAI Chat Completions.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::harness::config::{ApiFormat, Config, LocalLlm, OpenRouterProvider};

/// Anthropic API version header required on every request.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Anthropic beta header value for Fast Mode (`POST /v1/messages` with `"speed": "fast"`).
pub const ANTHROPIC_FAST_MODE_BETA: &str = "fast-mode-2026-02-01";

/// Fast-mode twin suffix shared across backends (`codex/...-fast`, `cursor/...-fast`, `local/...-fast`).
pub const FAST_SUFFIX: &str = "-fast";

/// Splits a `-fast` model id into `(base_model, is_fast)`.
pub fn split_fast_model(model: &str) -> (&str, bool) {
    match model.strip_suffix(FAST_SUFFIX) {
        Some(base) if !base.is_empty() => (base, true),
        _ => (model, false),
    }
}

/// Whether an Anthropic model id supports Fast Mode (`speed: "fast"` on `/v1/messages`):
/// Anthropic frontier models from Opus 4.6+ / Opus 5.x and Fable / Mythos 5.x+.
pub fn supports_anthropic_fast_mode(model: &str) -> bool {
    let (base, already_fast) = split_fast_model(model.trim());
    if already_fast {
        return false;
    }
    let lower = base.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("claude-") else { return false };
    let mut parts = rest.split('-');
    let family = parts.next().unwrap_or("");
    let ver_part = |s: &str| (s.len() <= 3).then(|| s.parse::<u32>().ok()).flatten();
    let version = match parts.next() {
        Some(first) => {
            if let Some((maj, min)) = first.split_once('.') {
                ver_part(maj).zip(ver_part(min))
            } else {
                ver_part(first).map(|maj| (maj, parts.next().and_then(ver_part).unwrap_or(0)))
            }
        }
        None => None,
    };
    match family {
        "opus" => version.is_some_and(|v| v >= (4, 6)),
        "fable" | "mythos" => version.is_some_and(|v| v >= (5, 0)),
        _ => false,
    }
}

/// Concrete wire protocol used to talk to the configured server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Anthropic,
    OpenaiResponses,
    OpenaiChat,
    Gemini,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Anthropic => "Anthropic Messages",
            Protocol::OpenaiResponses => "OpenAI Responses",
            Protocol::OpenaiChat => "OpenAI Chat Completions",
            Protocol::Gemini => "Google Gemini",
        }
    }
}

/// Known cloud API host suffixes that default to HTTPS when no scheme is typed,
/// and should not receive local-only llama.cpp/oMLX probes or template fields.
const CLOUD_HOSTS: &[&str] = &[
    "anthropic.com",
    "openai.com",
    "googleapis.com",
    "openrouter.ai",
    "deepseek.com",
    "groq.com",
    "mistral.ai",
    "x.ai",
    "together.xyz",
    "fireworks.ai",
    "cerebras.ai",
    "perplexity.ai",
    "moonshot.cn",
    "moonshot.ai",
    "siliconflow.cn",
    "dashscope.aliyuncs.com",
    "dashscope-intl.aliyuncs.com",
    "minimax.chat",
    "minimax.io",
];

/// Cloud hosts that speak OpenAI Chat Completions (not `/v1/responses`).
const CHAT_COMPLETIONS_HOSTS: &[&str] = &[
    "openrouter.ai",
    "deepseek.com",
    "groq.com",
    "mistral.ai",
    "x.ai",
    "together.xyz",
    "fireworks.ai",
    "cerebras.ai",
    "perplexity.ai",
    "moonshot.cn",
    "moonshot.ai",
    "siliconflow.cn",
    "dashscope.aliyuncs.com",
    "dashscope-intl.aliyuncs.com",
    "minimax.chat",
    "minimax.io",
];

fn host_matches(host: &str, domain: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == domain || (h.len() > domain.len() && h.ends_with(domain) && h.as_bytes()[h.len() - domain.len() - 1] == b'.')
}

fn is_known_cloud_host(host: &str) -> bool {
    CLOUD_HOSTS.iter().any(|d| host_matches(host, d))
}

fn is_chat_completions_host(host: &str) -> bool {
    CHAT_COMPLETIONS_HOSTS.iter().any(|d| host_matches(host, d))
}

/// Strips accidental doubled schemes such as `"http:// https://api.anthropic.com"`.
fn clean_raw_host(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        let rest_len = lower
            .strip_prefix("http://")
            .or_else(|| lower.strip_prefix("https://"))
            .map(str::len);
        if let Some(rl) = rest_len {
            let after_scheme = &s[s.len() - rl..];
            let trimmed = after_scheme.trim_start();
            let trimmed_lower = trimmed.to_ascii_lowercase();
            if trimmed_lower.starts_with("http://") || trimmed_lower.starts_with("https://") {
                s = trimmed.to_string();
                continue;
            }
        }
        break;
    }
    s.trim_end_matches('/').to_string()
}

/// Splits an authority (`host`, `host:port`, `[::1]:8000`) into `(host, Option<port>)`.
fn split_authority(authority: &str) -> (&str, Option<u16>) {
    let a = authority.trim();
    if let Some(rest) = a.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = &a[..=end + 1];
            let port = rest[end + 1..].strip_prefix(':').and_then(|p| p.parse::<u16>().ok()).filter(|p| *p > 0);
            return (host, port);
        }
        return (a, None);
    }
    if let Some((h, p)) = a.rsplit_once(':')
        && !h.contains(':')
        && !p.is_empty()
        && p.bytes().all(|b| b.is_ascii_digit())
    {
        return (h, p.parse::<u16>().ok().filter(|n| *n > 0));
    }
    (a, None)
}

/// Normalized components of a [`LocalLlm`] endpoint: `(scheme, host, port, path)`.
/// `path` is either empty or starts with `'/'` with no trailing slash.
fn endpoint_parts(c: &LocalLlm) -> (String, String, Option<u16>, String) {
    let cleaned = clean_raw_host(&c.host);
    let raw = if cleaned.is_empty() { "127.0.0.1" } else { cleaned.as_str() };
    let (scheme, rest) = match raw.split_once("://") {
        Some((s, r)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) => {
            (s.to_ascii_lowercase(), r.trim_start())
        }
        _ => {
            let first = raw.split(['/', '?', '#']).next().unwrap_or(raw);
            let (host_only, embedded_port) = split_authority(first);
            if embedded_port.is_none() && c.port == 0 && is_known_cloud_host(host_only) {
                ("https".to_string(), raw)
            } else {
                ("http".to_string(), raw)
            }
        }
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, embedded_path) = match rest.split_once('/') {
        Some((a, p)) => (a.trim(), p.trim().trim_matches('/')),
        None => (rest.trim(), ""),
    };
    let (host_only, embedded_port) = split_authority(authority);
    let host_only = if host_only.is_empty() { "127.0.0.1" } else { host_only };
    let port = embedded_port.or_else(|| (c.port > 0).then_some(c.port));
    // If `host` already carries a path (e.g. `https://api.openai.com/v1`), use it directly instead
    // of appending the legacy `c.path` field and doubling `/v1/v1`.
    let path = if !embedded_path.is_empty() {
        format!("/{embedded_path}")
    } else {
        let p = c.path.trim().trim_matches('/');
        if p.is_empty() { String::new() } else { format!("/{p}") }
    };
    (scheme, host_only.to_string(), port, path)
}

/// Parses a user-entered endpoint URL (e.g. `https://api.anthropic.com`, `https://api.openai.com/v1`,
/// `http://localhost:11434/v1`, `localhost:11434`) back into `(host, port, path)` for storage in
/// [`LocalLlm`], keeping `config.json` backward-compatible.
pub fn parse_endpoint(raw: &str) -> (String, u16, String) {
    let cleaned = clean_raw_host(raw);
    if cleaned.is_empty() {
        return (String::new(), 0, String::new());
    }
    let tmp = LocalLlm { host: cleaned, port: 0, path: String::new(), ..Default::default() };
    let (scheme, host_only, port, path) = endpoint_parts(&tmp);
    let port_num = port.unwrap_or(0);
    // Keep plain `host` for http:// (matches existing defaults like `127.0.0.1` + `8000` + `/v1`),
    // and preserve explicit `https://` (or any non-http scheme) inside `host`.
    let stored_host = if scheme == "http" { host_only } else { format!("{scheme}://{host_only}") };
    (stored_host, port_num, path)
}

/// The server's normalized base URL (`http://host:port/v1`, `https://api.anthropic.com`, …).
pub fn base_url(c: &LocalLlm) -> String {
    let (scheme, host, port, path) = endpoint_parts(c);
    let port = port.map_or(String::new(), |p| format!(":{p}"));
    format!("{scheme}://{host}{port}{path}")
}

/// `scheme://host:port`, without the API path.
fn origin(c: &LocalLlm) -> String {
    let (scheme, host, port, _) = endpoint_parts(c);
    let port = port.map_or(String::new(), |p| format!(":{p}"));
    format!("{scheme}://{host}{port}")
}

/// Detects the wire protocol to speak for `c`.
pub fn detect_protocol(c: &LocalLlm) -> Protocol {
    match c.format {
        ApiFormat::Anthropic => return Protocol::Anthropic,
        ApiFormat::OpenaiResponses => return Protocol::OpenaiResponses,
        ApiFormat::OpenaiChat => return Protocol::OpenaiChat,
        ApiFormat::Gemini => return Protocol::Gemini,
        ApiFormat::Auto => {}
    }
    let (_, host, _, _) = endpoint_parts(c);
    let key = c.api_key.trim();
    if host_matches(&host, "anthropic.com") || key.starts_with("sk-ant-") {
        return Protocol::Anthropic;
    }
    if host_matches(&host, "googleapis.com") || host.to_ascii_lowercase().contains("generativelanguage") {
        return Protocol::Gemini;
    }
    if is_chat_completions_host(&host) {
        return Protocol::OpenaiChat;
    }
    Protocol::OpenaiResponses
}

/// Whether `c` points to OpenRouter (`openrouter.ai`).
pub fn is_openrouter(c: &LocalLlm) -> bool {
    let (_, host, _, _) = endpoint_parts(c);
    host_matches(&host, "openrouter.ai")
}

/// Display name for an endpoint: its custom `name` if set, else its detected provider label.
pub fn endpoint_display_name(c: &LocalLlm) -> String {
    let name = c.name.trim();
    if !name.is_empty() {
        name.to_string()
    } else {
        provider_label(c).to_string()
    }
}

/// Splits a model spec or id into `(Option<endpoint_id>, actual_model_id)`.
/// Accepts `local/@<ep>/<model>`, `@<ep>/<model>`, `local/<model>`, or `<model>`.
pub fn split_endpoint_model(model: &str) -> (Option<&str>, &str) {
    let stripped = model.strip_prefix("local/").unwrap_or(model);
    if let Some(rest) = stripped.strip_prefix('@')
        && let Some((ep, rest_model)) = rest.split_once('/')
        && !ep.is_empty()
    {
        return (Some(ep), rest_model);
    }
    (None, stripped)
}

fn window_key(c: &LocalLlm, model_id: &str) -> String {
    format!("{}#{model_id}", base_url(c))
}

/// Resolves a model spec (`local/@<ep>/<model>`, `@<ep>/<model>`, `local/<model>`, `<model>`, or `local`)
/// against `apis`, returning `(matched_endpoint, actual_model_id)`.
pub fn resolve_endpoint(model: &str, apis: &[LocalLlm]) -> Option<(LocalLlm, String)> {
    let (ep_id, raw_model) = split_endpoint_model(model);
    let actual = if raw_model == "local" { "" } else { raw_model };
    let enabled: Vec<&LocalLlm> = apis.iter().filter(|a| a.enabled).collect();
    if let Some(ep) = ep_id {
        let found = enabled
            .iter()
            .copied()
            .find(|a| a.id.eq_ignore_ascii_case(ep))
            .or_else(|| apis.iter().find(|a| a.id.eq_ignore_ascii_case(ep)))?;
        return Some((found.clone(), actual.to_string()));
    }
    if enabled.is_empty() {
        return None;
    }
    if enabled.len() == 1 || actual.is_empty() {
        return Some((enabled[0].clone(), actual.to_string()));
    }
    // Multiple enabled endpoints with an unqualified model id: prefer one that cached this model.
    if let Ok(guard) = WINDOWS.lock()
        && let Some(map) = guard.as_ref()
        && let Some(found) = enabled.iter().copied().find(|a| map.contains_key(&window_key(a, actual)))
    {
        return Some((found.clone(), actual.to_string()));
    }
    Some((enabled[0].clone(), actual.to_string()))
}

/// Whether `c` points to a known cloud API provider (not a local/LAN model server).
pub fn is_cloud_provider(c: &LocalLlm) -> bool {
    let (_, host, _, _) = endpoint_parts(c);
    is_known_cloud_host(&host) || matches!(detect_protocol(c), Protocol::Anthropic | Protocol::Gemini)
}

/// Short human-readable provider label for model badges / UI hints.
pub fn provider_label(c: &LocalLlm) -> &'static str {
    let (scheme, host, _, _) = endpoint_parts(c);
    if host_matches(&host, "anthropic.com") || matches!(detect_protocol(c), Protocol::Anthropic) {
        return "Anthropic";
    }
    if host_matches(&host, "googleapis.com") || matches!(detect_protocol(c), Protocol::Gemini) {
        return "Gemini";
    }
    if host_matches(&host, "openai.com") {
        return "OpenAI";
    }
    if host_matches(&host, "openrouter.ai") {
        return "OpenRouter";
    }
    if host_matches(&host, "deepseek.com") {
        return "DeepSeek";
    }
    if host_matches(&host, "groq.com") {
        return "Groq";
    }
    if host_matches(&host, "mistral.ai") {
        return "Mistral";
    }
    if host_matches(&host, "x.ai") {
        return "xAI";
    }
    if host_matches(&host, "together.xyz") {
        return "Together";
    }
    if host_matches(&host, "fireworks.ai") {
        return "Fireworks";
    }
    if host_matches(&host, "cerebras.ai") {
        return "Cerebras";
    }
    if host_matches(&host, "perplexity.ai") {
        return "Perplexity";
    }
    if scheme == "https" && !crate::net_lock::is_this_machine(&host) {
        return "Custom API";
    }
    "Local"
}

/// The effective API base URL (including provider default path such as `/v1`, `/api/v1`, or
/// `/v1beta/openai` when the user entered only the domain).
pub fn api_base_url(c: &LocalLlm) -> String {
    let proto = detect_protocol(c);
    let (scheme, host, port, mut path) = endpoint_parts(c);
    let port_str = port.map_or(String::new(), |p| format!(":{p}"));
    let origin = format!("{scheme}://{host}{port_str}");

    // Strip endpoint leaf paths if the user pasted a full endpoint URL.
    for suffix in ["/chat/completions", "/responses", "/messages", "/models"] {
        if let Some(stripped) = path.strip_suffix(suffix) {
            path = stripped.to_string();
            break;
        }
    }

    match proto {
        Protocol::Anthropic => {
            if path.is_empty() {
                format!("{origin}/v1")
            } else if path.ends_with("/v1") {
                format!("{origin}{path}")
            } else {
                format!("{origin}{path}/v1")
            }
        }
        Protocol::Gemini => {
            if path.is_empty() || path == "/v1beta" || path == "/v1" {
                format!("{origin}/v1beta/openai")
            } else {
                format!("{origin}{path}")
            }
        }
        Protocol::OpenaiResponses | Protocol::OpenaiChat => {
            if !path.is_empty() {
                format!("{origin}{path}")
            } else if host_matches(&host, "openrouter.ai") {
                format!("{origin}/api/v1")
            } else if host_matches(&host, "groq.com") {
                format!("{origin}/openai/v1")
            } else if host_matches(&host, "fireworks.ai") {
                format!("{origin}/inference/v1")
            } else if host_matches(&host, "perplexity.ai") {
                origin
            } else if is_known_cloud_host(&host) {
                format!("{origin}/v1")
            } else {
                origin
            }
        }
    }
}

/// One-line summary of the detected format and resolved endpoint, for Settings UI hints.
pub fn endpoint_summary(c: &LocalLlm) -> String {
    let proto = detect_protocol(c);
    let base = api_base_url(c);
    let prefix = if c.format == ApiFormat::Auto { "Auto → " } else { "" };
    format!("{prefix}{} ({base})", proto.label())
}

/// An agent for the model server. While "Alles lokal" is on: no proxy from the environment and
/// no redirects, so a request can't end up elsewhere than the checked address.
fn agent(timeout: Option<Duration>) -> ureq::Agent {
    let mut b = ureq::Agent::config_builder().timeout_global(timeout).timeout_connect(Some(Duration::from_secs(10))).http_status_as_error(false);
    if crate::net_lock::locked() {
        b = b.proxy(None).max_redirects(0).max_redirects_will_error(false);
    }
    b.build().into()
}

/// The effort levels a model's chat template takes, per server and model: `Some` once the server
/// answered (None inside: it doesn't show the template), absent until it has.
static TEMPLATE_LEVELS: Mutex<Option<HashMap<String, Option<Vec<String>>>>> = Mutex::new(None);

/// Servers where `/responses` returned 404/405/501 in `Auto` mode, so subsequent turns go
/// directly to `/chat/completions` without an extra round trip.
static CHAT_FALLBACK: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn uses_chat_fallback(api_base: &str) -> bool {
    CHAT_FALLBACK.lock().unwrap().as_ref().is_some_and(|s| s.contains(api_base))
}

fn mark_chat_fallback(api_base: &str) {
    CHAT_FALLBACK.lock().unwrap().get_or_insert_with(HashSet::new).insert(api_base.to_string());
}

/// The reasoning levels `model`'s chat template takes, "none" first when it can switch thinking
/// off, read from the template the server shows (llama.cpp's `/props`; Unsloth Studio does the
/// same). None when the server doesn't show it or the template doesn't list its levels.
pub fn template_levels(c: &LocalLlm, model: &str) -> Option<Vec<String>> {
    if is_cloud_provider(c) {
        return None;
    }
    let key = format!("{}#{model}", base_url(c));
    if let Some(known) = TEMPLATE_LEVELS.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return known.clone();
    }
    // `/props` sits at the server's root, not under the API path; `model` picks one in router mode.
    crate::net_lock::check(&origin(c), "the API server").ok()?;
    let agent = agent(Some(Duration::from_secs(2)));
    // Unreachable: ask again next time, the server may just not be up yet.
    let mut res = with_auth(agent.get(&format!("{}/props", origin(c))).query("model", model), &c.api_key).call().ok()?;
    let json: Value = if res.status().is_success() { res.body_mut().read_json().unwrap_or(Value::Null) } else { Value::Null };
    let levels = json["chat_template"].as_str().and_then(levels_in_template);
    TEMPLATE_LEVELS.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, levels.clone());
    levels
}

/// Whether each server has oMLX's web search (`POST /v1/web/search`), asked once per server.
static WEB_SEARCH: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

/// POSTs `body` to `path` under the API path and reads the JSON answer, whatever its status.
fn post_json(c: &LocalLlm, path: &str, body: &Value, timeout: Duration) -> Result<(u16, Value), String> {
    let url = format!("{}/{path}", base_url(c));
    crate::net_lock::check(&url, "the API server")?;
    let agent = agent(Some(timeout));
    let mut req = agent.post(&url);
    if !c.api_key.trim().is_empty() {
        req = req.header("Authorization", &format!("Bearer {}", c.api_key.trim()));
    }
    let mut res = req.send_json(body).map_err(|e| format!("couldn't reach {url}: {e}"))?;
    let status = res.status().as_u16();
    Ok((status, res.body_mut().read_json().unwrap_or(Value::Null)))
}

/// Whether the server searches the web for its models (oMLX: Settings → Web search there picks
/// the provider). It answers an empty query with an `{"ok": false}` payload; others with a 404.
pub fn has_web_search(c: &LocalLlm) -> bool {
    if is_cloud_provider(c) {
        return false;
    }
    let key = base_url(c);
    if let Some(&known) = WEB_SEARCH.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return known;
    }
    // Unreachable: ask again next time, the server may just not be up yet.
    let Ok((status, json)) = post_json(c, "web/search", &serde_json::json!({ "query": "" }), Duration::from_secs(3)) else { return false };
    let has = status == 200 && json.get("ok").is_some_and(Value::is_boolean);
    WEB_SEARCH.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, has);
    has
}

/// Searches the web through the server, as numbered results (title, URL, snippet or page text).
pub fn web_search(c: &LocalLlm, query: &str) -> Result<String, String> {
    let (status, json) = post_json(c, "web/search", &serde_json::json!({ "query": query }), Duration::from_secs(90))?;
    if json["ok"] != Value::Bool(true) {
        return Err(json["error"]["message"].as_str().map_or_else(|| error_message(status, &json), str::to_string));
    }
    Ok(format_results(&json))
}

fn format_results(json: &Value) -> String {
    let results = json["results"].as_array().map(Vec::as_slice).unwrap_or_default();
    if results.is_empty() {
        return "No results. Try other words, or fetch a page you know.".into();
    }
    let field = |r: &Value, k: &str| r[k].as_str().map(str::trim).unwrap_or_default().to_string();
    results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let text = Some(field(r, "content")).filter(|t| !t.is_empty()).unwrap_or_else(|| field(r, "snippet"));
            format!("{}. {}\n   {}\n   {}", i + 1, field(r, "title"), field(r, "url"), text.replace('\n', "\n   "))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Effort names from lowest to highest, to order a template's levels.
pub const EFFORT_RANK: [&str; 7] = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

/// The levels a chat template takes: those in its `reasoning_effort ... not in (...)` check (what
/// it raises an error for otherwise), lowest first, after "none" when `enable_thinking` can switch
/// thinking off. A template with only the switch gives just "none"; one with neither, no levels.
pub fn levels_in_template(t: &str) -> Option<Vec<String>> {
    let toggle = t.contains("enable_thinking");
    let mut levels: Vec<String> = Vec::new();
    if t.contains("reasoning_effort") {
        for (at, _) in t.match_indices("not in") {
            let before = &t[t[..at].rfind("{%").unwrap_or(0)..at];
            if !before.contains("reasoning_effort") {
                continue;
            }
            let rest = t[at + 6..].trim_start();
            let close = match rest.chars().next() {
                Some('(') => ')',
                Some('[') => ']',
                _ => continue,
            };
            let Some(end) = rest.find(close) else { continue };
            for part in rest[1..end].split(',') {
                let level = part.trim().trim_matches(|c| c == '\'' || c == '"').trim().to_ascii_lowercase();
                if !level.is_empty() && !levels.contains(&level) {
                    levels.push(level);
                }
            }
        }
        if levels.is_empty() {
            return None;
        }
    }
    let rank = |l: &String| EFFORT_RANK.iter().position(|r| r == l).unwrap_or(EFFORT_RANK.len());
    levels.sort_by_key(rank);
    let off = levels.iter().position(|l| l == "none");
    if let Some(i) = off {
        levels.remove(i);
    }
    if toggle || off.is_some() {
        levels.insert(0, "none".into());
    }
    Some(levels)
}

/// A model the server lists, with its context window when it says.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub context: Option<u64>,
}

/// Context windows seen in `/models`, so a session knows its model's without asking again.
static WINDOWS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

fn with_auth(req: ureq::RequestBuilder<ureq::typestate::WithoutBody>, key: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    if key.trim().is_empty() { req } else { req.header("Authorization", &format!("Bearer {}", key.trim())) }
}

/// Headers for GET/POST requests to Anthropic (`/v1/models`, `/v1/messages`).
pub fn anthropic_headers(api_key: &str) -> Vec<(&'static str, String)> {
    let mut headers = vec![("anthropic-version", ANTHROPIC_VERSION.to_string())];
    let key = api_key.trim();
    if !key.is_empty() {
        headers.push(("x-api-key", key.to_string()));
    }
    headers
}

/// Merges a beta token into `anthropic-beta` inside `headers`, comma-separated and deduplicated,
/// or appends a new `anthropic-beta` header when none is present.
pub fn merge_anthropic_beta(headers: &mut Vec<(&'static str, String)>, beta: &str) {
    let beta = beta.trim();
    if beta.is_empty() {
        return;
    }
    if let Some((_, existing)) = headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("anthropic-beta")) {
        if !existing.split(',').any(|b| b.trim() == beta) {
            let trimmed = existing.trim();
            if trimmed.is_empty() {
                *existing = beta.to_string();
            } else {
                *existing = format!("{trimmed},{beta}");
            }
        }
    } else {
        headers.push(("anthropic-beta", beta.to_string()));
    }
}

/// Headers for `POST /v1/messages` to Anthropic, adding `anthropic-beta: fast-mode-2026-02-01`
/// (merged comma-separated with any existing `anthropic-beta` values) when `fast_mode` is true.
pub fn anthropic_messages_headers(api_key: &str, fast_mode: bool) -> Vec<(&'static str, String)> {
    let mut headers = anthropic_headers(api_key);
    if fast_mode {
        merge_anthropic_beta(&mut headers, ANTHROPIC_FAST_MODE_BETA);
    }
    headers
}

fn with_anthropic_get(mut req: ureq::RequestBuilder<ureq::typestate::WithoutBody>, key: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    for (k, v) in anthropic_headers(key) {
        req = req.header(k, &v);
    }
    req
}

fn with_anthropic_post(mut req: ureq::RequestBuilder<ureq::typestate::WithBody>, key: &str, fast_mode: bool) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
    for (k, v) in anthropic_messages_headers(key, fast_mode) {
        req = req.header(k, &v);
    }
    req
}

/// Parses a `/models` JSON payload for any supported provider (Anthropic, OpenAI, Gemini, Ollama).
pub fn parse_models_response(json: &Value, proto: Protocol) -> Vec<Model> {
    let list = json["data"].as_array().or_else(|| json["models"].as_array()).cloned().unwrap_or_default();
    list.iter()
        .filter(|m| m["capability"].as_str().is_none_or(|c| c == "chat"))
        .filter_map(|m| {
            let raw_id = m["id"].as_str().or_else(|| m["name"].as_str())?;
            let id = if proto == Protocol::Gemini {
                raw_id.strip_prefix("models/").unwrap_or(raw_id).to_string()
            } else {
                raw_id.to_string()
            };
            if id.is_empty() {
                return None;
            }
            let context = [
                "context_length",
                "max_context_length",
                "max_model_len",
                "context_window",
                "loaded_context_length",
                "max_input_tokens",
                "input_token_limit",
            ]
            .iter()
            .find_map(|k| m[*k].as_u64())
            .or_else(|| m["meta"]["n_ctx_train"].as_u64());
            Some(Model { id, context })
        })
        .collect()
}

/// `GET /models` on the configured server (or `c`, to test settings before saving).
pub fn list(c: &LocalLlm) -> Result<Vec<Model>, String> {
    let proto = detect_protocol(c);
    let api_base = api_base_url(c);
    let timeout = if is_cloud_provider(c) { Duration::from_secs(10) } else { Duration::from_secs(4) };
    let models = match proto {
        Protocol::Anthropic => list_anthropic(c, &api_base, timeout)?,
        _ => list_openai_compat(c, &api_base, proto, timeout)?,
    };
    let mut w = WINDOWS.lock().unwrap();
    let map = w.get_or_insert_with(HashMap::new);
    for m in &models {
        if let Some(ctx) = m.context {
            map.insert(window_key(c, &m.id), ctx);
            map.insert(m.id.clone(), ctx);
        }
    }
    Ok(models)
}

fn list_anthropic(c: &LocalLlm, api_base: &str, timeout: Duration) -> Result<Vec<Model>, String> {
    let url = format!("{api_base}/models");
    crate::net_lock::check(&url, "the API server")?;
    let agent = agent(Some(timeout));
    let mut all = Vec::new();
    let mut after_id: Option<String> = None;
    for _ in 0..5 {
        let mut req = with_anthropic_get(agent.get(&url).query("limit", "100"), &c.api_key);
        if let Some(after) = &after_id {
            req = req.query("after_id", after);
        }
        let mut res = req.call().map_err(|e| format!("couldn't reach {url}: {e}"))?;
        let status = res.status().as_u16();
        let json: Value = res.body_mut().read_json().unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(error_message(status, &json));
        }
        all.extend(parse_models_response(&json, Protocol::Anthropic));
        if json["has_more"] == Value::Bool(true)
            && let Some(last) = json["last_id"].as_str().filter(|s| !s.is_empty())
        {
            after_id = Some(last.to_string());
        } else {
            break;
        }
    }
    Ok(all)
}

fn list_openai_compat(c: &LocalLlm, api_base: &str, proto: Protocol, timeout: Duration) -> Result<Vec<Model>, String> {
    let url = format!("{api_base}/models");
    crate::net_lock::check(&url, "the API server")?;
    let agent = agent(Some(timeout));
    let mut res = with_auth(agent.get(&url), &c.api_key).call().map_err(|e| format!("couldn't reach {url}: {e}"))?;
    let status = res.status().as_u16();
    let json: Value = res.body_mut().read_json().unwrap_or(Value::Null);
    // Bare local URLs like `http://localhost:11434` serve OpenAI endpoints under `/v1`.
    if status == 404 && !is_cloud_provider(c) && !api_base.ends_with("/v1") {
        let fallback_url = format!("{api_base}/v1/models");
        if crate::net_lock::check(&fallback_url, "the API server").is_ok()
            && let Ok(mut fb) = with_auth(agent.get(&fallback_url), &c.api_key).call()
            && (200..300).contains(&fb.status().as_u16())
        {
            let fb_json: Value = fb.body_mut().read_json().unwrap_or(Value::Null);
            return Ok(parse_models_response(&fb_json, proto));
        }
    }
    if !(200..300).contains(&status) {
        return Err(error_message(status, &json));
    }
    Ok(parse_models_response(&json, proto))
}

/// Sensible fallback context windows when a cloud API's `/models` doesn't report one.
fn default_context_window(model: &str) -> u64 {
    let m = model.to_ascii_lowercase();
    if m.starts_with("claude") || m.contains("/claude") {
        200_000
    } else if m.starts_with("gemini") || m.contains("/gemini") {
        1_000_000
    } else if m.starts_with("gpt-5") || m.starts_with("gpt-4.1") || m.starts_with("o3") || m.starts_with("o4") {
        200_000
    } else if m.starts_with("gpt-4") || m.starts_with("o1") || m.starts_with("deepseek") || m.starts_with("grok") || m.starts_with("mistral") {
        128_000
    } else {
        32_768
    }
}

/// The context window for `model_id` on endpoint `c`: the setting, else what the server lists,
/// else a known model default (or 32k).
pub fn window_for(c: &LocalLlm, model_id: &str) -> u64 {
    if c.context_window > 0 {
        return c.context_window;
    }
    let (_, model) = split_endpoint_model(model_id);
    let (base, is_fast) = split_fast_model(model);
    let lookup = if is_fast && detect_protocol(c) == Protocol::Anthropic { base } else { model };
    let k_lookup = window_key(c, lookup);
    let k_model = window_key(c, model);
    let known = WINDOWS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(&k_lookup).or_else(|| m.get(&k_model)).copied());
    known
        .or_else(|| list(c).ok()?.into_iter().find(|m| m.id == lookup || m.id == model)?.context)
        .unwrap_or_else(|| default_context_window(lookup))
}

/// The context window for `model_spec`: resolves the endpoint and delegates to [`window_for`].
pub fn window(model_spec: &str) -> u64 {
    let cfg = Config::load();
    let apis = cfg.enabled_local_apis();
    if let Some((c, actual)) = resolve_endpoint(model_spec, &apis) {
        return window_for(&c, &actual);
    }
    window_for(&cfg.local, split_endpoint_model(model_spec).1)
}

/// Whether the user turned at least one custom / local API endpoint on.
pub fn enabled() -> bool {
    !Config::load().enabled_local_apis().is_empty()
}

/// The configured server address(es), for messages.
pub fn address() -> String {
    let cfg = Config::load();
    let apis = cfg.enabled_local_apis();
    if apis.is_empty() {
        base_url(&cfg.local)
    } else {
        apis.iter().map(base_url).collect::<Vec<_>>().join(", ")
    }
}

pub(crate) fn error_message(status: u16, body: &Value) -> String {
    let m = body["error"]["message"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| body["error"].as_str().filter(|s| !s.trim().is_empty()))
        .or_else(|| body["detail"].as_str().filter(|s| !s.trim().is_empty()))
        .or_else(|| body["message"].as_str().filter(|s| !s.trim().is_empty()))
        .or_else(|| body["error"]["type"].as_str().filter(|s| !s.trim().is_empty()));
    // OpenRouter and the like say only "Provider returned error" and put who and why in `metadata`.
    let meta = &body["error"]["metadata"];
    let provider = meta["provider_name"].as_str().map(|p| one_line(p, 60)).filter(|p| !p.is_empty());
    let raw = match &meta["raw"] {
        Value::Null => None,
        Value::String(s) => Some(one_line(s, 300)),
        other => Some(one_line(&other.to_string(), 300)),
    }
    .filter(|r| !r.is_empty());
    match raw.as_deref().or(m) {
        Some(m) => {
            let from = provider.map(|p| format!(" ({p})")).unwrap_or_default();
            format!("API server {status}{from}: {m}")
        }
        None => {
            let from = provider.map(|p| format!(", {p}")).unwrap_or_default();
            format!("API server request failed ({status}{from})")
        }
    }
}

/// `text` with its whitespace runs (newlines too) as single spaces, cut to `max` characters.
fn one_line(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Times a rate-limited request is sent again before its error is reported.
const RATE_LIMIT_RETRIES: u32 = 3;

/// The longest a `Retry-After` header makes a retry wait.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(20);

/// How long to wait before sending a request again after it was answered `status`, `tries` retries
/// in: what `Retry-After` asks for in seconds (capped), else 1s, 2s, 4s plus `jitter`. `None` to
/// report the answer as it is. Only 429: the turn loop already retries 5xx.
fn retry_delay(status: u16, tries: u32, retry_after: Option<&str>, jitter: Duration) -> Option<Duration> {
    if status != 429 || tries >= RATE_LIMIT_RETRIES {
        return None;
    }
    let asked = retry_after.and_then(|v| v.trim().parse::<u64>().ok());
    Some(asked.map_or_else(|| Duration::from_secs(1 << tries) + jitter, |s| Duration::from_secs(s).min(MAX_RETRY_AFTER)))
}

/// Sends a streaming request, again after a wait while it's rate-limited (see [`retry_delay`]).
/// Only the status and headers have been read at that point, so nothing reached the agent yet.
/// When `stop` says so during a wait, the last answer is returned at once.
fn send_retrying(
    mut send: impl FnMut() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    stop: &dyn Fn() -> bool,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    let mut tries = 0;
    loop {
        let res = send()?;
        let retry_after = res.headers().get("retry-after").and_then(|v| v.to_str().ok());
        let jitter = Duration::from_millis(rand::random_range(0..500));
        let Some(wait) = retry_delay(res.status().as_u16(), tries, retry_after, jitter) else { return Ok(res) };
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if stop() {
                return Ok(res);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        tries += 1;
    }
}

fn response_error_message(status: u16, res: &mut ureq::http::Response<ureq::Body>) -> String {
    let text = res.body_mut().read_to_string().unwrap_or_default();
    if let Ok(json) = serde_json::from_str::<Value>(&text) {
        return error_message(status, &json);
    }
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let snippet: String = trimmed.chars().take(300).collect();
        return format!("API server {status}: {snippet}");
    }
    error_message(status, &Value::Null)
}

/* ── Request translation: Responses API body → Anthropic / Chat Completions ────────────────────── */

fn parse_data_uri(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media = meta.strip_suffix(";base64")?;
    Some((media, data))
}

fn push_anthropic_block(messages: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(last) = messages.last_mut()
        && last["role"].as_str() == Some(role)
        && let Some(arr) = last["content"].as_array_mut()
    {
        arr.push(block);
        return;
    }
    messages.push(json!({ "role": role, "content": [block] }));
}

fn anthropic_content_blocks_from_parts(parts: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for p in parts {
        match p["type"].as_str().unwrap_or("") {
            "input_text" | "output_text" | "text" => {
                if let Some(t) = p["text"].as_str()
                    && !t.is_empty()
                {
                    out.push(json!({ "type": "text", "text": t }));
                }
            }
            "input_image" => {
                if let Some(url) = p["image_url"].as_str() {
                    if let Some((media, data)) = parse_data_uri(url) {
                        out.push(json!({
                            "type": "image",
                            "source": { "type": "base64", "media_type": media, "data": data }
                        }));
                    } else if !url.is_empty() {
                        out.push(json!({
                            "type": "image",
                            "source": { "type": "url", "url": url }
                        }));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Filters out malformed `function_call` items with an empty/missing `name` along with their
/// paired `function_call_output` items, and ensures kept `function_call` items carry a trimmed
/// `name` and string `arguments`. Prevents `400: input[N].name is required` from poisoning a
/// conversation across Responses, Chat Completions, and Anthropic APIs.
pub(crate) fn sanitize_responses_input(items: &[Value]) -> Vec<Value> {
    let mut dropped_ids: HashSet<String> = HashSet::new();
    let mut drop_empty_id = false;
    for item in items {
        if item["type"].as_str() == Some("function_call") {
            let name = item["name"].as_str().map(str::trim).unwrap_or("");
            if name.is_empty() {
                let call_id = item["call_id"].as_str().map(str::trim).unwrap_or("");
                if call_id.is_empty() {
                    drop_empty_id = true;
                } else {
                    dropped_ids.insert(call_id.to_string());
                }
                if let Some(id) = item["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    dropped_ids.insert(id.to_string());
                }
            }
        }
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item["type"].as_str() {
            Some("function_call") => {
                let name = item["name"].as_str().map(str::trim).unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                let mut clean = item.clone();
                if let Some(o) = clean.as_object_mut() {
                    if o.get("name").and_then(Value::as_str) != Some(name) {
                        o.insert("name".into(), json!(name));
                    }
                    match o.get("arguments") {
                        Some(Value::String(_)) => {}
                        Some(Value::Null) | None => {
                            o.insert("arguments".into(), json!("{}"));
                        }
                        Some(other) => {
                            let serialized = other.to_string();
                            o.insert("arguments".into(), json!(serialized));
                        }
                    }
                }
                out.push(clean);
            }
            Some("function_call_output") => {
                let call_id = item["call_id"].as_str().map(str::trim).unwrap_or("");
                if (call_id.is_empty() && drop_empty_id) || dropped_ids.contains(call_id) {
                    continue;
                }
                out.push(item.clone());
            }
            _ => out.push(item.clone()),
        }
    }
    out
}

/// Returns a copy of a Responses API request body with its `input` sanitized via
/// [`sanitize_responses_input`] and OpenRouter-only `reasoning_details` stripped so switching
/// from OpenRouter to `/v1/responses` mid-session stays clean.
pub(crate) fn sanitize_responses_body(body: &Value) -> Value {
    let mut clean = body.clone();
    if let Some(items) = body["input"].as_array() {
        let mut sanitized = sanitize_responses_input(items);
        for item in &mut sanitized {
            if let Some(obj) = item.as_object_mut() {
                obj.remove("reasoning_details");
            }
        }
        clean["input"] = Value::Array(sanitized);
    }
    clean
}

/// Converts a Responses API request body into an Anthropic `/v1/messages` request body.
pub fn to_anthropic_body(body: &Value, is_official_anthropic: bool) -> Value {
    let mut out = Map::new();
    let (model, is_fast) = match body["model"].as_str() {
        Some(raw) => {
            let (base, fast) = split_fast_model(raw);
            (json!(base), fast)
        }
        None => (body["model"].clone(), false),
    };
    out.insert("model".into(), model);
    if is_fast {
        out.insert("speed".into(), json!("fast"));
    }
    out.insert("stream".into(), json!(true));

    if let Some(inst) = body["instructions"].as_str().filter(|s| !s.is_empty()) {
        if is_official_anthropic {
            out.insert("system".into(), json!([{ "type": "text", "text": inst, "cache_control": { "type": "ephemeral" } }]));
        } else {
            out.insert("system".into(), json!(inst));
        }
    }

    // Thinking / extended reasoning configuration.
    let effort = body["reasoning"]["effort"].as_str().map(str::to_ascii_lowercase);
    let budget_override = body["thinking_budget"].as_u64().filter(|n| *n > 0);
    let thinking_budget = match (effort.as_deref(), budget_override) {
        (Some("none"), _) => None,
        (None, None) => None,
        (_, Some(n)) => Some(n.max(1024)),
        (Some("minimal" | "low"), None) => Some(2_048),
        (Some("medium"), None) => Some(8_192),
        (Some("high"), None) => Some(16_384),
        (Some("xhigh" | "max" | "ultra"), None) => Some(32_768),
        (Some(_), None) => Some(4_096),
    };

    let mut max_tokens = body["max_output_tokens"].as_u64().unwrap_or(16_384).clamp(1_024, 64_000);
    if let Some(mut budget) = thinking_budget {
        max_tokens = max_tokens.max(budget + 4_096).min(64_000);
        if budget >= max_tokens {
            budget = max_tokens.saturating_sub(1_024).max(1_024);
        }
        if budget < max_tokens {
            out.insert("thinking".into(), json!({ "type": "enabled", "budget_tokens": budget }));
        }
    }
    out.insert("max_tokens".into(), json!(max_tokens));

    // Tools: `{ name, description, input_schema }`.
    if let Some(tools) = body["tools"].as_array().filter(|t| !t.is_empty()) {
        let mut converted: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let name = t["name"].as_str()?;
                let mut schema = t.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                if !schema.is_object() {
                    schema = json!({ "type": "object", "properties": {} });
                }
                let mut tool = Map::new();
                tool.insert("name".into(), json!(name));
                if let Some(desc) = t["description"].as_str() {
                    tool.insert("description".into(), json!(desc));
                }
                tool.insert("input_schema".into(), schema);
                Some(Value::Object(tool))
            })
            .collect();
        if is_official_anthropic && let Some(last) = converted.last_mut().and_then(Value::as_object_mut) {
            last.insert("cache_control".into(), json!({ "type": "ephemeral" }));
        }
        if !converted.is_empty() {
            out.insert("tools".into(), Value::Array(converted));
        }
    }

    // Messages: merge consecutive blocks of the same role to satisfy Anthropic's strict alternation.
    let mut messages: Vec<Value> = Vec::new();
    let mut call_seq = 0usize;
    if let Some(raw_input) = body["input"].as_array() {
        let input = sanitize_responses_input(raw_input);
        for item in &input {
            let item_type = item["type"].as_str().unwrap_or("");
            if item_type == "function_call" {
                call_seq += 1;
                let id = item["call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("toolu_{call_seq}"));
                let name = item["name"].as_str().unwrap_or("");
                let parsed = item["arguments"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({}));
                let input_obj = if parsed.is_object() { parsed } else { json!({}) };
                push_anthropic_block(&mut messages, "assistant", json!({ "type": "tool_use", "id": id, "name": name, "input": input_obj }));
            } else if item_type == "function_call_output" {
                let id = item["call_id"].as_str().unwrap_or("");
                let content = match &item["output"] {
                    Value::String(s) => json!(s),
                    Value::Array(parts) => {
                        let blocks = anthropic_content_blocks_from_parts(parts);
                        if blocks.is_empty() { json!("") } else { Value::Array(blocks) }
                    }
                    other => json!(other.to_string()),
                };
                push_anthropic_block(&mut messages, "user", json!({ "type": "tool_result", "tool_use_id": id, "content": content }));
            } else if item_type == "reasoning" {
                // Only replay signed thinking blocks; Anthropic rejects unsigned thinking blocks.
                if let (Some(thinking), Some(signature)) = (item["thinking"].as_str(), item["signature"].as_str())
                    && !thinking.is_empty()
                    && !signature.is_empty()
                {
                    push_anthropic_block(&mut messages, "assistant", json!({ "type": "thinking", "thinking": thinking, "signature": signature }));
                }
            } else if item["role"].as_str() == Some("user") {
                match &item["content"] {
                    Value::String(s) if !s.is_empty() => push_anthropic_block(&mut messages, "user", json!({ "type": "text", "text": s })),
                    Value::Array(parts) => {
                        for block in anthropic_content_blocks_from_parts(parts) {
                            push_anthropic_block(&mut messages, "user", block);
                        }
                    }
                    _ => {}
                }
            } else if item["role"].as_str() == Some("assistant") || item_type == "message" {
                match &item["content"] {
                    Value::String(s) if !s.is_empty() => push_anthropic_block(&mut messages, "assistant", json!({ "type": "text", "text": s })),
                    Value::Array(parts) => {
                        for block in anthropic_content_blocks_from_parts(parts) {
                            push_anthropic_block(&mut messages, "assistant", block);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if messages.is_empty() {
        messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": " " }] }));
    }
    if is_official_anthropic
        && let Some(last_user) = messages.iter_mut().rev().find(|m| m["role"] == "user")
        && let Some(last_block) = last_user["content"].as_array_mut().and_then(|a| a.last_mut()).and_then(Value::as_object_mut)
    {
        last_block.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    }
    out.insert("messages".into(), Value::Array(messages));
    Value::Object(out)
}

fn flatten_text_parts(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

fn attach_reasoning_details(msg: &mut Value, pending: &mut Vec<Value>) {
    if pending.is_empty() {
        return;
    }
    if let Some(existing) = msg.get_mut("reasoning_details").and_then(Value::as_array_mut) {
        existing.extend(pending.drain(..));
    } else {
        msg["reasoning_details"] = Value::Array(std::mem::take(pending));
    }
}

/// Converts a Responses API request body into an OpenAI Chat Completions (`/chat/completions`) body.
pub fn to_chat_completions_body(
    body: &Value,
    proto: Protocol,
    is_cloud: bool,
    host: &str,
    openrouter_provider: Option<&OpenRouterProvider>,
) -> Value {
    let mut out = Map::new();
    let openrouter = host_matches(host, "openrouter.ai");
    let model = body["model"].as_str().unwrap_or("");
    out.insert("model".into(), json!(model));
    out.insert("stream".into(), json!(true));
    if !host_matches(host, "mistral.ai") {
        out.insert("stream_options".into(), json!({ "include_usage": true }));
    }

    if openrouter
        && let Some(provider) = openrouter_provider.and_then(OpenRouterProvider::to_request_json)
    {
        out.insert("provider".into(), provider);
    }

    if let Some(max) = body["max_output_tokens"].as_u64().filter(|n| *n > 0) {
        let lower = model.to_ascii_lowercase();
        let use_completion_tokens = host_matches(host, "openai.com")
            && (lower.starts_with("o1") || lower.starts_with("o3") || lower.starts_with("o4") || lower.starts_with("gpt-5"));
        let key = if use_completion_tokens { "max_completion_tokens" } else { "max_tokens" };
        out.insert(key.into(), json!(max));
    }

    if let Some(effort) = body["reasoning"]["effort"].as_str().filter(|e| !e.is_empty()) {
        if openrouter {
            let reasoning_val = match effort.to_ascii_lowercase().as_str() {
                "none" | "off" => json!({ "enabled": false }),
                "enabled" | "on" | "default" => json!({ "enabled": true }),
                e => json!({ "effort": e }),
            };
            out.insert("reasoning".into(), reasoning_val);
        } else if effort != "none" || !is_cloud || proto == Protocol::Gemini {
            out.insert("reasoning_effort".into(), json!(effort));
        }
    }

    if !is_cloud {
        if let Some(kwargs) = body.get("chat_template_kwargs") {
            out.insert("chat_template_kwargs".into(), kwargs.clone());
        }
        if let Some(tb) = body.get("thinking_budget") {
            out.insert("thinking_budget".into(), tb.clone());
        }
    }

    if let Some(tools) = body["tools"].as_array().filter(|t| !t.is_empty()) {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let name = t["name"].as_str()?;
                let mut func = Map::new();
                func.insert("name".into(), json!(name));
                if let Some(desc) = t["description"].as_str() {
                    func.insert("description".into(), json!(desc));
                }
                func.insert("parameters".into(), t.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })));
                Some(json!({ "type": "function", "function": Value::Object(func) }))
            })
            .collect();
        if !converted.is_empty() {
            out.insert("tools".into(), Value::Array(converted));
            out.insert("tool_choice".into(), json!("auto"));
        }
    }

    let mut messages: Vec<Value> = Vec::new();
    if let Some(inst) = body["instructions"].as_str().filter(|s| !s.is_empty()) {
        messages.push(json!({ "role": "system", "content": inst }));
    }

    let mut call_seq = 0usize;
    let mut pending_reasoning_details: Vec<Value> = Vec::new();
    if let Some(raw_input) = body["input"].as_array() {
        let input = sanitize_responses_input(raw_input);
        for item in &input {
            let item_type = item["type"].as_str().unwrap_or("");
            if item_type == "function_call" {
                call_seq += 1;
                let id = item["call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{call_seq}"));
                let name = item["name"].as_str().unwrap_or("");
                let arguments = item["arguments"].as_str().unwrap_or("{}");
                let mut tc = json!({
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments }
                });
                if let Some(extra) = item.get("extra_content").filter(|v| !v.is_null()) {
                    tc["extra_content"] = extra.clone();
                }
                if let Some(last) = messages.last_mut()
                    && last["role"] == "assistant"
                {
                    if let Some(calls) = last["tool_calls"].as_array_mut() {
                        calls.push(tc);
                    } else {
                        last["tool_calls"] = json!([tc]);
                    }
                    if openrouter {
                        attach_reasoning_details(last, &mut pending_reasoning_details);
                    }
                } else {
                    let mut msg = json!({ "role": "assistant", "content": Value::Null, "tool_calls": [tc] });
                    if openrouter {
                        attach_reasoning_details(&mut msg, &mut pending_reasoning_details);
                    }
                    messages.push(msg);
                }
            } else if item_type == "function_call_output" {
                if openrouter && !pending_reasoning_details.is_empty() {
                    if let Some(last) = messages.last_mut()
                        && last["role"] == "assistant"
                    {
                        attach_reasoning_details(last, &mut pending_reasoning_details);
                    } else {
                        pending_reasoning_details.clear();
                    }
                }
                let id = item["call_id"].as_str().unwrap_or("");
                let text = flatten_text_parts(&item["output"]);
                messages.push(json!({ "role": "tool", "tool_call_id": id, "content": text }));
            } else if item_type == "reasoning" {
                if openrouter
                    && let Some(details) = item.get("reasoning_details").and_then(Value::as_array)
                    && !details.is_empty()
                {
                    pending_reasoning_details.extend(details.iter().cloned());
                }
            } else if item["role"].as_str() == Some("user") {
                if openrouter && !pending_reasoning_details.is_empty() {
                    if let Some(last) = messages.last_mut()
                        && last["role"] == "assistant"
                    {
                        attach_reasoning_details(last, &mut pending_reasoning_details);
                    } else {
                        pending_reasoning_details.clear();
                    }
                }
                let content = match &item["content"] {
                    Value::String(s) => json!(s),
                    Value::Array(parts) => {
                        let has_images = parts.iter().any(|p| p["type"] == "input_image");
                        if !has_images {
                            json!(flatten_text_parts(&item["content"]))
                        } else {
                            let converted: Vec<Value> = parts
                                .iter()
                                .filter_map(|p| match p["type"].as_str().unwrap_or("") {
                                    "input_text" | "text" => p["text"].as_str().map(|t| json!({ "type": "text", "text": t })),
                                    "input_image" => p["image_url"].as_str().map(|u| json!({ "type": "image_url", "image_url": { "url": u } })),
                                    _ => None,
                                })
                                .collect();
                            Value::Array(converted)
                        }
                    }
                    other => json!(other.to_string()),
                };
                messages.push(json!({ "role": "user", "content": content }));
            } else if item["role"].as_str() == Some("assistant") || item_type == "message" {
                if openrouter
                    && let Some(details) = item.get("reasoning_details").and_then(Value::as_array)
                    && !details.is_empty()
                {
                    pending_reasoning_details.extend(details.iter().cloned());
                }
                let text = flatten_text_parts(&item["content"]);
                if !text.is_empty() {
                    if let Some(last) = messages.last_mut()
                        && last["role"] == "assistant"
                        && last.get("tool_calls").is_none()
                    {
                        let prev = last["content"].as_str().unwrap_or("");
                        let joined = if prev.is_empty() { text } else { format!("{prev}\n{text}") };
                        last["content"] = json!(joined);
                        if openrouter {
                            attach_reasoning_details(last, &mut pending_reasoning_details);
                        }
                    } else {
                        let mut msg = json!({ "role": "assistant", "content": text });
                        if openrouter {
                            attach_reasoning_details(&mut msg, &mut pending_reasoning_details);
                        }
                        messages.push(msg);
                    }
                }
            }
        }
        if openrouter && !pending_reasoning_details.is_empty()
            && let Some(last) = messages.last_mut()
            && last["role"] == "assistant"
        {
            attach_reasoning_details(last, &mut pending_reasoning_details);
        }
    }

    out.insert("messages".into(), Value::Array(messages));
    Value::Object(out)
}

/* ── SSE stream translation: Anthropic / Chat Completions → OpenAI Responses API events ────────── */

trait SseTranslator: Send {
    fn on_data(&mut self, data: &str, out: &mut Vec<Value>);
    fn on_eof(&mut self, out: &mut Vec<Value>);
}

struct SseAdapter<R: Read + Send, T: SseTranslator> {
    reader: BufReader<R>,
    translator: T,
    pending: VecDeque<u8>,
    line: String,
    eof: bool,
}

impl<R: Read + Send, T: SseTranslator> SseAdapter<R, T> {
    fn new(reader: R, translator: T) -> Self {
        Self { reader: BufReader::new(reader), translator, pending: VecDeque::new(), line: String::new(), eof: false }
    }

    fn enqueue(&mut self, events: Vec<Value>) {
        for ev in events {
            if let Ok(s) = serde_json::to_string(&ev) {
                self.pending.extend(b"data: ");
                self.pending.extend(s.as_bytes());
                self.pending.extend(b"\n\n");
            }
        }
    }
}

impl<R: Read + Send, T: SseTranslator> Read for SseAdapter<R, T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.pending.is_empty() && !self.eof {
            self.line.clear();
            let n = self.reader.read_line(&mut self.line)?;
            let mut events = Vec::new();
            if n == 0 {
                self.eof = true;
                self.translator.on_eof(&mut events);
            } else if let Some(data) = self.line.strip_prefix("data:") {
                self.translator.on_data(data.trim(), &mut events);
            }
            self.enqueue(events);
        }
        if self.pending.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(self.pending.len());
        for b in &mut buf[..n] {
            *b = self.pending.pop_front().unwrap();
        }
        Ok(n)
    }
}

enum AnthropicBlock {
    Text { item_id: String, text: String },
    Thinking { item_id: String, thinking: String, signature: String },
    ToolUse { item_id: String, call_id: String, name: String, args: String, initial_input: Option<Value> },
}

/// Monotonic per-response sequence so synthesized Responses API item ids never collide across requests.
static RESPONSE_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_response_tag() -> u64 {
    RESPONSE_SEQ.fetch_add(1, Ordering::Relaxed)
}

struct AnthropicTranslator {
    tag: u64,
    blocks: HashMap<usize, AnthropicBlock>,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_creation_tokens: u64,
    output_tokens: u64,
    stop_reason: Option<String>,
    done: bool,
}

impl Default for AnthropicTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl AnthropicTranslator {
    fn new() -> Self {
        Self {
            tag: next_response_tag(),
            blocks: HashMap::new(),
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            output_tokens: 0,
            stop_reason: None,
            done: false,
        }
    }

    fn finish(&mut self, out: &mut Vec<Value>) {
        if self.done {
            return;
        }
        self.done = true;
        let total_input = self.input_tokens + self.cache_read_tokens + self.cache_creation_tokens;
        let usage = json!({
            "input_tokens": total_input,
            "output_tokens": self.output_tokens,
            "input_tokens_details": { "cached_tokens": self.cache_read_tokens },
        });
        if self.stop_reason.as_deref() == Some("max_tokens") {
            out.push(json!({
                "type": "response.incomplete",
                "response": { "usage": usage, "incomplete_details": { "reason": "max_output_tokens" } }
            }));
        } else {
            out.push(json!({
                "type": "response.completed",
                "response": { "usage": usage }
            }));
        }
    }
}

impl SseTranslator for AnthropicTranslator {
    fn on_data(&mut self, data: &str, out: &mut Vec<Value>) {
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &v["message"]["usage"];
                self.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                self.cache_read_tokens = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                self.cache_creation_tokens = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                if let Some(o) = u["output_tokens"].as_u64() {
                    self.output_tokens = o;
                }
            }
            "content_block_start" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                let block = &v["content_block"];
                match block["type"].as_str().unwrap_or("") {
                    "text" => {
                        let item_id = format!("msg_{}_{idx}", self.tag);
                        let initial = block["text"].as_str().unwrap_or("").to_string();
                        if !initial.is_empty() {
                            out.push(json!({ "type": "response.output_text.delta", "item_id": item_id, "delta": initial }));
                        }
                        self.blocks.insert(idx, AnthropicBlock::Text { item_id, text: initial });
                    }
                    "thinking" => {
                        let item_id = format!("rs_{}_{idx}", self.tag);
                        let initial = block["thinking"].as_str().unwrap_or("").to_string();
                        let signature = block["signature"].as_str().unwrap_or("").to_string();
                        if !initial.is_empty() {
                            out.push(json!({ "type": "response.reasoning_text.delta", "item_id": item_id, "delta": initial }));
                        }
                        self.blocks.insert(idx, AnthropicBlock::Thinking { item_id, thinking: initial, signature });
                    }
                    "tool_use" => {
                        let item_id = format!("fc_{}_{idx}", self.tag);
                        let call_id = block["id"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("toolu_{}_{idx}", self.tag));
                        let name = block["name"].as_str().unwrap_or("").to_string();
                        let initial_input = block.get("input").filter(|v| v.as_object().is_some_and(|o| !o.is_empty())).cloned();
                        out.push(json!({
                            "type": "response.output_item.added",
                            "item": { "type": "function_call", "id": item_id, "call_id": call_id, "name": name, "arguments": "" }
                        }));
                        self.blocks.insert(idx, AnthropicBlock::ToolUse { item_id, call_id, name, args: String::new(), initial_input });
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                let delta = &v["delta"];
                let Some(block) = self.blocks.get_mut(&idx) else { return };
                match (block, delta["type"].as_str().unwrap_or("")) {
                    (AnthropicBlock::Text { item_id, text }, "text_delta") => {
                        let d = delta["text"].as_str().unwrap_or("");
                        if !d.is_empty() {
                            text.push_str(d);
                            out.push(json!({ "type": "response.output_text.delta", "item_id": item_id, "delta": d }));
                        }
                    }
                    (AnthropicBlock::Thinking { item_id, thinking, .. }, "thinking_delta") => {
                        let d = delta["thinking"].as_str().unwrap_or("");
                        if !d.is_empty() {
                            thinking.push_str(d);
                            out.push(json!({ "type": "response.reasoning_text.delta", "item_id": item_id, "delta": d }));
                        }
                    }
                    (AnthropicBlock::Thinking { signature, .. }, "signature_delta") => {
                        if let Some(s) = delta["signature"].as_str() {
                            signature.push_str(s);
                        }
                    }
                    (AnthropicBlock::ToolUse { item_id, args, .. }, "input_json_delta") => {
                        let d = delta["partial_json"].as_str().unwrap_or("");
                        if !d.is_empty() {
                            args.push_str(d);
                            out.push(json!({ "type": "response.function_call_arguments.delta", "item_id": item_id, "delta": d }));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                let Some(block) = self.blocks.remove(&idx) else { return };
                match block {
                    AnthropicBlock::Text { item_id, text } => {
                        out.push(json!({
                            "type": "response.output_item.done",
                            "item": { "type": "message", "id": item_id, "role": "assistant", "content": [{ "type": "output_text", "text": text }] }
                        }));
                    }
                    AnthropicBlock::Thinking { item_id, thinking, signature } => {
                        let mut item = json!({ "type": "reasoning", "id": item_id, "summary": [] });
                        if !thinking.is_empty() {
                            item["thinking"] = json!(thinking);
                        }
                        if !signature.is_empty() {
                            item["signature"] = json!(signature);
                        }
                        out.push(json!({ "type": "response.output_item.done", "item": item }));
                    }
                    AnthropicBlock::ToolUse { item_id, call_id, name, args, initial_input } => {
                        let arguments = if !args.is_empty() {
                            args
                        } else if let Some(init) = initial_input {
                            serde_json::to_string(&init).unwrap_or_else(|_| "{}".into())
                        } else {
                            "{}".into()
                        };
                        out.push(json!({
                            "type": "response.output_item.done",
                            "item": { "type": "function_call", "id": item_id, "call_id": call_id, "name": name, "arguments": arguments }
                        }));
                    }
                }
            }
            "message_delta" => {
                if let Some(reason) = v["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(reason.to_string());
                }
                let u = &v["usage"];
                if let Some(o) = u["output_tokens"].as_u64() {
                    self.output_tokens = o;
                }
                if let Some(i) = u["input_tokens"].as_u64().filter(|n| *n > 0) {
                    self.input_tokens = i;
                }
                if let Some(c) = u["cache_read_input_tokens"].as_u64().filter(|n| *n > 0) {
                    self.cache_read_tokens = c;
                }
                if let Some(cw) = u["cache_creation_input_tokens"].as_u64().filter(|n| *n > 0) {
                    self.cache_creation_tokens = cw;
                }
            }
            "message_stop" => self.finish(out),
            "error" => {
                self.done = true;
                out.push(json!({ "type": "error", "error": v["error"] }));
            }
            _ => {}
        }
    }

    fn on_eof(&mut self, out: &mut Vec<Value>) {
        if !self.done && self.stop_reason.is_some() {
            self.finish(out);
        }
    }
}

struct ChatToolCall {
    item_id: String,
    call_id: String,
    name: String,
    args: String,
    added: bool,
    extra_content: Option<Value>,
}

struct ChatCompletionsTranslator {
    tag: u64,
    text: String,
    text_started: bool,
    reasoning_open: bool,
    reasoning_closed: bool,
    reasoning_details: Vec<Value>,
    tool_calls: Vec<ChatToolCall>,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    reasoning_tokens: u64,
    finish_reason: Option<String>,
    done: bool,
}

impl Default for ChatCompletionsTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatCompletionsTranslator {
    fn new() -> Self {
        Self {
            tag: next_response_tag(),
            text: String::new(),
            text_started: false,
            reasoning_open: false,
            reasoning_closed: false,
            reasoning_details: Vec::new(),
            tool_calls: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            reasoning_tokens: 0,
            finish_reason: None,
            done: false,
        }
    }

    fn msg_id(&self) -> String {
        format!("msg_{}_0", self.tag)
    }

    fn rs_id(&self, n: usize) -> String {
        format!("rs_{}_{n}", self.tag)
    }

    fn merge_reasoning_details(&mut self, incoming: &[Value], has_plain_reasoning: bool, out: &mut Vec<Value>) {
        for entry in incoming {
            let Some(entry_obj) = entry.as_object() else {
                self.reasoning_details.push(entry.clone());
                continue;
            };
            if !has_plain_reasoning {
                let stream_text = entry_obj
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| entry_obj.get("summary").and_then(Value::as_str))
                    .unwrap_or("");
                if !stream_text.is_empty() {
                    self.reasoning_open = true;
                    out.push(json!({ "type": "response.reasoning_text.delta", "item_id": self.rs_id(0), "delta": stream_text }));
                }
            }
            let ty = entry_obj.get("type").and_then(Value::as_str);
            let idx = entry_obj.get("index").filter(|v| !v.is_null());
            let id = entry_obj.get("id").and_then(Value::as_str).filter(|s| !s.is_empty());

            let matched = self.reasoning_details.iter_mut().find(|existing| {
                let Some(ex) = existing.as_object() else { return false };
                if ex.get("type").and_then(Value::as_str) != ty {
                    return false;
                }
                let ex_idx = ex.get("index").filter(|v| !v.is_null());
                let ex_id = ex.get("id").and_then(Value::as_str).filter(|s| !s.is_empty());
                match (ex_idx, idx) {
                    (Some(a), Some(b)) => a == b && (ex_id.is_none() || id.is_none() || ex_id == id),
                    (None, None) => ex_id.is_some() && ex_id == id,
                    _ => false,
                }
            });

            if let Some(existing) = matched
                && let Some(ex_obj) = existing.as_object_mut()
            {
                for (k, v) in entry_obj {
                    if matches!(k.as_str(), "text" | "summary" | "data") {
                        if let Some(new_s) = v.as_str() {
                            if let Some(old_s) = ex_obj.get(k).and_then(Value::as_str) {
                                let mut combined = old_s.to_string();
                                combined.push_str(new_s);
                                ex_obj.insert(k.clone(), json!(combined));
                            } else {
                                ex_obj.insert(k.clone(), v.clone());
                            }
                        } else if !v.is_null() {
                            ex_obj.insert(k.clone(), v.clone());
                        }
                    } else if !v.is_null() {
                        let replace = match ex_obj.get(k) {
                            None | Some(Value::Null) => true,
                            Some(Value::String(s)) if s.is_empty() => v.as_str().is_some_and(|ns| !ns.is_empty()),
                            _ => false,
                        };
                        if replace {
                            ex_obj.insert(k.clone(), v.clone());
                        }
                    }
                }
            } else {
                self.reasoning_details.push(entry.clone());
            }
        }
    }

    fn close_reasoning(&mut self, out: &mut Vec<Value>) {
        if self.reasoning_open && !self.reasoning_closed {
            self.reasoning_closed = true;
            let mut item = json!({ "type": "reasoning", "id": self.rs_id(0), "summary": [] });
            if !self.reasoning_details.is_empty() {
                item["reasoning_details"] = Value::Array(std::mem::take(&mut self.reasoning_details));
            }
            out.push(json!({ "type": "response.output_item.done", "item": item }));
        }
    }

    fn finish(&mut self, out: &mut Vec<Value>) {
        if self.done {
            return;
        }
        self.done = true;
        self.close_reasoning(out);
        if !self.reasoning_details.is_empty() {
            out.push(json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "reasoning",
                    "id": self.rs_id(1),
                    "summary": [],
                    "reasoning_details": Value::Array(std::mem::take(&mut self.reasoning_details))
                }
            }));
        }
        if self.text_started && !self.text.is_empty() {
            out.push(json!({
                "type": "response.output_item.done",
                "item": { "type": "message", "id": self.msg_id(), "role": "assistant", "content": [{ "type": "output_text", "text": self.text }] }
            }));
        }
        for (i, tc) in self.tool_calls.drain(..).enumerate() {
            let call_id = if tc.call_id.is_empty() { format!("call_{}_{i}", self.tag) } else { tc.call_id };
            if !tc.added {
                out.push(json!({
                    "type": "response.output_item.added",
                    "item": { "type": "function_call", "id": tc.item_id, "call_id": call_id, "name": tc.name, "arguments": "" }
                }));
            }
            let arguments = if tc.args.is_empty() { "{}".into() } else { tc.args };
            let mut item = json!({
                "type": "function_call",
                "id": tc.item_id,
                "call_id": call_id,
                "name": tc.name,
                "arguments": arguments
            });
            if let Some(extra) = tc.extra_content {
                item["extra_content"] = extra;
            }
            out.push(json!({ "type": "response.output_item.done", "item": item }));
        }
        let output_tokens = self.output_tokens.max(self.reasoning_tokens);
        let usage = json!({
            "input_tokens": self.input_tokens,
            "output_tokens": output_tokens,
            "input_tokens_details": { "cached_tokens": self.cached_tokens },
            "output_tokens_details": { "reasoning_tokens": self.reasoning_tokens },
        });
        if self.finish_reason.as_deref() == Some("length") {
            out.push(json!({
                "type": "response.incomplete",
                "response": { "usage": usage, "incomplete_details": { "reason": "max_output_tokens" } }
            }));
        } else {
            out.push(json!({
                "type": "response.completed",
                "response": { "usage": usage }
            }));
        }
    }
}

impl SseTranslator for ChatCompletionsTranslator {
    fn on_data(&mut self, data: &str, out: &mut Vec<Value>) {
        if data.is_empty() {
            return;
        }
        if data == "[DONE]" {
            self.finish(out);
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        if v.get("error").is_some_and(|e| !e.is_null()) {
            self.done = true;
            out.push(json!({ "type": "error", "error": v["error"] }));
            return;
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            if let Some(p) = u["prompt_tokens"].as_u64() {
                self.input_tokens = p;
            }
            if let Some(c) = u["completion_tokens"].as_u64() {
                self.output_tokens = c;
            }
            if let Some(cached) = u["prompt_tokens_details"]["cached_tokens"].as_u64() {
                self.cached_tokens = cached;
            }
            if let Some(rt) = u["completion_tokens_details"]["reasoning_tokens"].as_u64().or_else(|| u["reasoning_tokens"].as_u64()) {
                self.reasoning_tokens = rt;
            }
        }
        let Some(choice) = v["choices"].as_array().and_then(|c| c.first()) else { return };
        if let Some(reason) = choice["finish_reason"].as_str().filter(|s| !s.is_empty()) {
            self.finish_reason = Some(reason.to_string());
        }
        let delta = &choice["delta"];
        let has_plain_reasoning = delta.is_object()
            && delta["reasoning_content"]
                .as_str()
                .or_else(|| delta["reasoning"].as_str())
                .or_else(|| delta["reasoning_text"].as_str())
                .or_else(|| delta["thinking"].as_str())
                .is_some_and(|r| !r.is_empty());
        if let Some(msg_details) = choice["message"]["reasoning_details"].as_array()
            && !msg_details.is_empty()
        {
            self.merge_reasoning_details(msg_details, has_plain_reasoning, out);
        }
        if !delta.is_object() {
            return;
        }
        let reasoning = delta["reasoning_content"]
            .as_str()
            .or_else(|| delta["reasoning"].as_str())
            .or_else(|| delta["reasoning_text"].as_str())
            .or_else(|| delta["thinking"].as_str());
        if let Some(r) = reasoning
            && !r.is_empty()
        {
            self.reasoning_open = true;
            out.push(json!({ "type": "response.reasoning_text.delta", "item_id": self.rs_id(0), "delta": r }));
        }
        if let Some(details) = delta["reasoning_details"].as_array()
            && !details.is_empty()
        {
            self.merge_reasoning_details(details, has_plain_reasoning, out);
        }
        if let Some(content) = delta["content"].as_str()
            && !content.is_empty()
        {
            self.close_reasoning(out);
            self.text_started = true;
            self.text.push_str(content);
            out.push(json!({ "type": "response.output_text.delta", "item_id": self.msg_id(), "delta": content }));
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            self.close_reasoning(out);
            for tc in calls {
                let idx = tc["index"].as_u64().map(|n| n as usize).unwrap_or_else(|| {
                    if tc["id"].as_str().is_some_and(|s| !s.is_empty()) {
                        self.tool_calls.len()
                    } else {
                        self.tool_calls.len().saturating_sub(1)
                    }
                });
                while self.tool_calls.len() <= idx {
                    let n = self.tool_calls.len();
                    self.tool_calls.push(ChatToolCall {
                        item_id: format!("fc_{}_{n}", self.tag),
                        call_id: String::new(),
                        name: String::new(),
                        args: String::new(),
                        added: false,
                        extra_content: None,
                    });
                }
                let slot = &mut self.tool_calls[idx];
                if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
                    slot.call_id = id.to_string();
                }
                if let Some(name) = tc["function"]["name"].as_str().filter(|s| !s.is_empty())
                    && slot.name != name
                {
                    slot.name.push_str(name);
                }
                if let Some(extra) = tc.get("extra_content").filter(|e| !e.is_null()) {
                    slot.extra_content = Some(extra.clone());
                }
                let arg_delta = tc["function"]["arguments"].as_str().unwrap_or("");
                if !slot.added && !slot.name.is_empty() {
                    slot.added = true;
                    let call_id = if slot.call_id.is_empty() { format!("call_{}_{idx}", self.tag) } else { slot.call_id.clone() };
                    out.push(json!({
                        "type": "response.output_item.added",
                        "item": { "type": "function_call", "id": slot.item_id, "call_id": call_id, "name": slot.name, "arguments": "" }
                    }));
                    if !slot.args.is_empty() {
                        out.push(json!({ "type": "response.function_call_arguments.delta", "item_id": slot.item_id, "delta": slot.args }));
                    }
                }
                if !arg_delta.is_empty() {
                    slot.args.push_str(arg_delta);
                    if slot.added {
                        out.push(json!({ "type": "response.function_call_arguments.delta", "item_id": slot.item_id, "delta": arg_delta }));
                    }
                }
            }
        }
    }

    fn on_eof(&mut self, out: &mut Vec<Value>) {
        if !self.done && self.finish_reason.is_some() {
            self.finish(out);
        }
    }
}

/// Opens a streaming turn against the configured custom/local API, transparently speaking
/// Anthropic Messages, OpenAI Responses, OpenAI Chat Completions, or Google Gemini and returning
/// a Responses-API-shaped SSE stream (`Box<dyn Read + Send>`). A rate-limited request is retried
/// until `stop` says to give up.
pub(crate) fn open_stream(body: &Value, stop: &dyn Fn() -> bool) -> Result<Box<dyn Read + Send>, String> {
    let cfg = Config::load();
    let apis = cfg.enabled_local_apis();
    let model = body["model"].as_str().unwrap_or("");
    let c = resolve_endpoint(model, &apis).map(|(ep, _)| ep).unwrap_or(cfg.local);
    open_stream_with(&c, body, stop)
}

pub(crate) fn open_stream_with(c: &LocalLlm, body: &Value, stop: &dyn Fn() -> bool) -> Result<Box<dyn Read + Send>, String> {
    let proto = detect_protocol(c);
    let api_base = api_base_url(c);
    let (_, host, _, _) = endpoint_parts(c);
    let is_cloud = is_cloud_provider(c);

    // Strip any `@<endpoint_id>/` routing prefix before sending upstream.
    let owned_body;
    let body = if let Some(raw_model) = body["model"].as_str()
        && split_endpoint_model(raw_model).0.is_some()
    {
        let (_, actual) = split_endpoint_model(raw_model);
        let mut b = body.clone();
        b["model"] = json!(actual);
        owned_body = b;
        &owned_body
    } else {
        body
    };

    match proto {
        Protocol::Anthropic => open_anthropic_stream(c, &api_base, &host, body, stop),
        Protocol::Gemini => open_chat_stream(c, &api_base, Protocol::Gemini, true, &host, body, stop),
        Protocol::OpenaiChat => open_chat_stream(c, &api_base, Protocol::OpenaiChat, is_cloud, &host, body, stop),
        Protocol::OpenaiResponses => {
            if c.format == ApiFormat::Auto && uses_chat_fallback(&api_base) {
                return open_chat_stream(c, &api_base, Protocol::OpenaiChat, is_cloud, &host, body, stop);
            }
            match open_responses_stream(c, &api_base, body, stop) {
                Ok(reader) => Ok(reader),
                Err(ResponsesErr::UnsupportedEndpoint) if c.format == ApiFormat::Auto => {
                    mark_chat_fallback(&api_base);
                    open_chat_stream(c, &api_base, Protocol::OpenaiChat, is_cloud, &host, body, stop)
                }
                Err(ResponsesErr::UnsupportedEndpoint) => {
                    Err(format!("API server 404: {api_base}/responses isn't there; switch API format to Auto or OpenAI Chat Completions."))
                }
                Err(ResponsesErr::Other(e)) => Err(e),
            }
        }
    }
}

enum ResponsesErr {
    UnsupportedEndpoint,
    Other(String),
}

fn open_responses_stream(c: &LocalLlm, api_base: &str, body: &Value, stop: &dyn Fn() -> bool) -> Result<Box<dyn Read + Send>, ResponsesErr> {
    let url = format!("{api_base}/responses");
    crate::net_lock::check(&url, "the API server").map_err(ResponsesErr::Other)?;
    let agent = agent(None);
    let payload = sanitize_responses_body(body);
    let send = || {
        let mut req = agent.post(&url).header("Accept", "text/event-stream");
        if !c.api_key.trim().is_empty() {
            req = req.header("Authorization", &format!("Bearer {}", c.api_key.trim()));
        }
        req.send_json(&payload)
    };
    let mut res = send_retrying(send, stop).map_err(|e| ResponsesErr::Other(format!("couldn't reach the API server at {url}: {e}")))?;
    let status = res.status().as_u16();
    if matches!(status, 404 | 405 | 501) {
        return Err(ResponsesErr::UnsupportedEndpoint);
    }
    if !(200..300).contains(&status) {
        let json: Value = res.body_mut().read_json().unwrap_or(Value::Null);
        return Err(ResponsesErr::Other(error_message(status, &json)));
    }
    Ok(Box::new(res.into_body().into_reader()))
}

fn open_anthropic_stream(c: &LocalLlm, api_base: &str, host: &str, body: &Value, stop: &dyn Fn() -> bool) -> Result<Box<dyn Read + Send>, String> {
    let url = format!("{api_base}/messages");
    crate::net_lock::check(&url, "the API server")?;
    let agent = agent(None);
    let is_fast = body["model"].as_str().is_some_and(|m| split_fast_model(m).1);
    let payload = to_anthropic_body(body, host_matches(host, "anthropic.com"));
    let send = || with_anthropic_post(agent.post(&url).header("Accept", "text/event-stream"), &c.api_key, is_fast).send_json(&payload);
    let mut res = send_retrying(send, stop).map_err(|e| format!("couldn't reach the API server at {url}: {e}"))?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        let mut msg = response_error_message(status, &mut res);
        if is_fast && matches!(status, 400 | 403 | 429) {
            let lower = msg.to_ascii_lowercase();
            if lower.contains("fast") || lower.contains("speed") || lower.contains("beta") || status == 429 {
                msg.push_str(" (Disable Fast mode to use standard speed.)");
            }
        }
        return Err(msg);
    }
    Ok(Box::new(SseAdapter::new(res.into_body().into_reader(), AnthropicTranslator::default())))
}

fn open_chat_stream(c: &LocalLlm, api_base: &str, proto: Protocol, is_cloud: bool, host: &str, body: &Value, stop: &dyn Fn() -> bool) -> Result<Box<dyn Read + Send>, String> {
    let url = format!("{api_base}/chat/completions");
    crate::net_lock::check(&url, "the API server")?;
    let agent = agent(None);
    let payload = to_chat_completions_body(body, proto, is_cloud, host, Some(&c.openrouter_provider));
    let send = || {
        let mut req = agent.post(&url).header("Accept", "text/event-stream");
        if !c.api_key.trim().is_empty() {
            req = req.header("Authorization", &format!("Bearer {}", c.api_key.trim()));
        }
        req.send_json(&payload)
    };
    let mut res = send_retrying(send, stop).map_err(|e| format!("couldn't reach the API server at {url}: {e}"))?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        let json: Value = res.body_mut().read_json().unwrap_or(Value::Null);
        return Err(error_message(status, &json));
    }
    Ok(Box::new(SseAdapter::new(res.into_body().into_reader(), ChatCompletionsTranslator::default())))
}

/// Settings → WinferCode → Custom APIs → Test: lists the models at the given (unsaved) settings.
#[tauri::command]
pub async fn local_llm_test(settings: LocalLlm) -> Result<Vec<Model>, String> {
    tauri::async_runtime::spawn_blocking(move || list(&settings)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn at(host: &str, port: u16, path: &str) -> String {
        base_url(&LocalLlm { host: host.into(), port, path: path.into(), ..Default::default() })
    }

    fn cfg_url(url: &str) -> LocalLlm {
        let (host, port, path) = parse_endpoint(url);
        LocalLlm { host, port, path, ..Default::default() }
    }

    fn read_sse_events(mut reader: impl Read) -> Vec<Value> {
        let mut s = String::new();
        reader.read_to_string(&mut s).unwrap();
        s.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .collect()
    }

    #[test]
    fn error_message_names_the_provider_and_reason_from_metadata() {
        let body = json!({ "error": { "code": 429, "message": "Provider returned error", "metadata": {
            "raw": "qwen/qwen4-35b-a3b is temporarily rate-limited upstream.\nPlease retry shortly.",
            "provider_name": "Venice",
        } } });
        assert_eq!(
            error_message(429, &body),
            "API server 429 (Venice): qwen/qwen4-35b-a3b is temporarily rate-limited upstream. Please retry shortly."
        );
        let long = json!({ "error": { "metadata": { "raw": "é".repeat(400) } } });
        assert_eq!(error_message(502, &long), format!("API server 502: {}…", "é".repeat(300)));
        let object = json!({ "error": { "message": "x", "metadata": { "raw": { "detail": "busy" } } } });
        assert_eq!(error_message(429, &object), r#"API server 429: {"detail":"busy"}"#);
        let provider_only = json!({ "error": { "message": "Provider returned error", "metadata": { "provider_name": "Venice" } } });
        assert_eq!(error_message(429, &provider_only), "API server 429 (Venice): Provider returned error");
    }

    #[test]
    fn error_message_without_metadata_is_unchanged() {
        assert_eq!(error_message(429, &json!({ "error": { "message": "slow down" } })), "API server 429: slow down");
        assert_eq!(error_message(404, &json!({ "detail": "Not Found" })), "API server 404: Not Found");
        assert_eq!(error_message(502, &Value::Null), "API server request failed (502)");
    }

    #[test]
    fn retries_only_rate_limits_with_backoff_and_retry_after() {
        let jitter = Duration::from_millis(100);
        let secs = |s: u64| Some(Duration::from_secs(s));
        for (tries, base) in [(0, 1), (1, 2), (2, 4)] {
            assert_eq!(retry_delay(429, tries, None, jitter), secs(base).map(|d| d + jitter));
        }
        assert_eq!(retry_delay(429, 3, None, jitter), None);
        assert_eq!(retry_delay(429, 3, Some("1"), jitter), None);
        assert_eq!(retry_delay(429, 0, Some(" 7 "), jitter), secs(7));
        assert_eq!(retry_delay(429, 0, Some("120"), jitter), secs(20));
        // An HTTP date isn't read: back off as usual.
        assert_eq!(retry_delay(429, 0, Some("Fri, 04 Dec 2026 10:00:00 GMT"), jitter), secs(1).map(|d| d + jitter));
        for status in [200, 400, 401, 403, 404, 500, 502, 503] {
            assert_eq!(retry_delay(status, 0, Some("1"), jitter), None, "{status}");
        }
    }

    #[test]
    fn mock_http_rate_limited_stream_is_retried() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let limited = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let ok = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            // One success after two limits, then a request that stays limited: 1 try + 3 retries.
            for answer in [limited, limited, ok, limited, limited, limited, limited] {
                let (mut sock, _) = listener.accept().unwrap();
                read_http_request(&mut sock);
                sock.write_all(answer.as_bytes()).unwrap();
            }
        });
        let cfg = LocalLlm { host: "127.0.0.1".into(), port, path: String::new(), format: ApiFormat::OpenaiChat, ..Default::default() };
        let body = json!({ "model": "m", "input": [] });
        assert!(open_stream_with(&cfg, &body, &|| false).is_ok());
        let err = open_stream_with(&cfg, &body, &|| false).err().expect("still rate-limited");
        assert_eq!(err, "API server request failed (429)");
        server.join().unwrap();
    }

    #[test]
    fn builds_base_urls() {
        assert_eq!(at("127.0.0.1", 8000, "/v1"), "http://127.0.0.1:8000/v1");
        assert_eq!(at("", 8000, "v1/"), "http://127.0.0.1:8000/v1");
        assert_eq!(at("https://box.lan/", 0, "/v1"), "https://box.lan/v1");
        assert_eq!(at("localhost", 11434, ""), "http://localhost:11434");
    }

    #[test]
    fn normalizes_full_urls_without_doubling_scheme_or_path() {
        assert_eq!(at("https://api.anthropic.com", 0, "/v1"), "https://api.anthropic.com/v1");
        assert_eq!(at("https://api.openai.com/v1", 0, "/v1"), "https://api.openai.com/v1");
        assert_eq!(at("http:// https://api.anthropic.com", 0, "/v1"), "https://api.anthropic.com/v1");
        assert_eq!(at("http://https://api.openai.com/v1", 0, "/v1"), "https://api.openai.com/v1");
        assert_eq!(at("https://openrouter.ai/api/v1", 0, "/v1"), "https://openrouter.ai/api/v1");
        assert_eq!(at("https://generativelanguage.googleapis.com/v1beta/openai", 0, "/v1"), "https://generativelanguage.googleapis.com/v1beta/openai");
        assert_eq!(at("localhost:11434", 8000, "/v1"), "http://localhost:11434/v1");
        assert_eq!(at("http://192.168.1.20:1234/v1", 8000, "/v1"), "http://192.168.1.20:1234/v1");

        assert_eq!(parse_endpoint("https://api.anthropic.com"), ("https://api.anthropic.com".into(), 0, "".into()));
        assert_eq!(parse_endpoint("https://api.openai.com/v1"), ("https://api.openai.com".into(), 0, "/v1".into()));
        assert_eq!(parse_endpoint("http://localhost:11434/v1"), ("localhost".into(), 11434, "/v1".into()));
        assert_eq!(parse_endpoint("localhost:11434"), ("localhost".into(), 11434, "".into()));
        assert_eq!(parse_endpoint("http:// https://api.anthropic.com"), ("https://api.anthropic.com".into(), 0, "".into()));
        assert_eq!(parse_endpoint("api.anthropic.com"), ("https://api.anthropic.com".into(), 0, "".into()));
    }

    #[test]
    fn detects_provider_protocols_and_api_bases() {
        let anthropic = cfg_url("https://api.anthropic.com");
        assert_eq!(detect_protocol(&anthropic), Protocol::Anthropic);
        assert_eq!(api_base_url(&anthropic), "https://api.anthropic.com/v1");
        assert_eq!(api_base_url(&cfg_url("https://api.anthropic.com/v1")), "https://api.anthropic.com/v1");
        assert_eq!(api_base_url(&cfg_url("https://api.anthropic.com/v1/messages")), "https://api.anthropic.com/v1");

        let by_key = LocalLlm { host: "https://my-proxy.example.com".into(), port: 0, path: "".into(), api_key: "sk-ant-api03-xyz".into(), ..Default::default() };
        assert_eq!(detect_protocol(&by_key), Protocol::Anthropic);

        let gemini = cfg_url("https://generativelanguage.googleapis.com");
        assert_eq!(detect_protocol(&gemini), Protocol::Gemini);
        assert_eq!(api_base_url(&gemini), "https://generativelanguage.googleapis.com/v1beta/openai");
        assert_eq!(api_base_url(&cfg_url("https://generativelanguage.googleapis.com/v1beta/openai")), "https://generativelanguage.googleapis.com/v1beta/openai");

        let openrouter = cfg_url("https://openrouter.ai/api/v1");
        assert_eq!(detect_protocol(&openrouter), Protocol::OpenaiChat);
        assert_eq!(api_base_url(&openrouter), "https://openrouter.ai/api/v1");
        assert_eq!(api_base_url(&cfg_url("https://openrouter.ai")), "https://openrouter.ai/api/v1");

        for (url, expected_base) in [
            ("https://api.deepseek.com", "https://api.deepseek.com/v1"),
            ("https://api.groq.com", "https://api.groq.com/openai/v1"),
            ("https://api.mistral.ai", "https://api.mistral.ai/v1"),
            ("https://api.x.ai", "https://api.x.ai/v1"),
        ] {
            let c = cfg_url(url);
            assert_eq!(detect_protocol(&c), Protocol::OpenaiChat, "{url}");
            assert_eq!(api_base_url(&c), expected_base, "{url}");
        }

        let openai = cfg_url("https://api.openai.com");
        assert_eq!(detect_protocol(&openai), Protocol::OpenaiResponses);
        assert_eq!(api_base_url(&openai), "https://api.openai.com/v1");

        let local = cfg_url("http://127.0.0.1:8000/v1");
        assert_eq!(detect_protocol(&local), Protocol::OpenaiResponses);
        assert!(!is_cloud_provider(&local));

        let explicit = LocalLlm { format: ApiFormat::Anthropic, ..local };
        assert_eq!(detect_protocol(&explicit), Protocol::Anthropic);
    }

    #[test]
    fn anthropic_headers_and_models_parsing() {
        let headers = anthropic_headers("  sk-ant-test  ");
        assert!(headers.contains(&("anthropic-version", ANTHROPIC_VERSION.to_string())));
        assert!(headers.contains(&("x-api-key", "sk-ant-test".to_string())));

        let payload = json!({
            "data": [
                { "id": "claude-sonnet-4-5-20250929", "display_name": "Claude Sonnet 4.5", "type": "model" },
                { "id": "claude-opus-4-1-20250805", "display_name": "Claude Opus 4.1", "max_input_tokens": 200000 }
            ],
            "has_more": false,
            "last_id": "claude-opus-4-1-20250805"
        });
        let models = parse_models_response(&payload, Protocol::Anthropic);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "claude-sonnet-4-5-20250929");
        assert_eq!(models[1].context, Some(200_000));

        let gemini_payload = json!({ "data": [{ "id": "models/gemini-2.5-flash" }] });
        let gmodels = parse_models_response(&gemini_payload, Protocol::Gemini);
        assert_eq!(gmodels[0].id, "gemini-2.5-flash");
    }

    #[test]
    fn translates_request_to_anthropic_messages() {
        let body = json!({
            "model": "claude-sonnet-4-5",
            "instructions": "Be concise.",
            "max_output_tokens": 8192,
            "reasoning": { "effort": "medium" },
            "tools": [{
                "type": "function",
                "name": "read",
                "description": "Read a file",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
            }],
            "input": [
                { "role": "user", "content": [
                    { "type": "input_text", "text": "Check this" },
                    { "type": "input_image", "image_url": "data:image/png;base64,AAAA" }
                ] },
                { "type": "reasoning", "thinking": "Let me read", "signature": "sig_123" },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Reading now." }] },
                { "type": "function_call", "call_id": "toolu_1", "name": "read", "arguments": "{\"path\":\"a.rs\"}" },
                { "type": "function_call_output", "call_id": "toolu_1", "output": "fn main() {}" },
            ]
        });
        let req = to_anthropic_body(&body, true);
        assert_eq!(req["model"], "claude-sonnet-4-5");
        assert_eq!(req["stream"], true);
        assert_eq!(req["system"][0]["text"], "Be concise.");
        assert_eq!(req["thinking"], json!({ "type": "enabled", "budget_tokens": 8192 }));
        assert!(req["max_tokens"].as_u64().unwrap() > 8192);
        assert_eq!(req["tools"][0]["name"], "read");
        assert_eq!(req["tools"][0]["input_schema"]["required"], json!(["path"]));
        let msgs = req["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"][1]["source"]["media_type"], "image/png");
        // Reasoning + assistant text + tool_use merged into one assistant turn.
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"].as_array().unwrap().len(), 3);
        assert_eq!(msgs[1]["content"][0]["type"], "thinking");
        assert_eq!(msgs[1]["content"][1]["type"], "text");
        assert_eq!(msgs[1]["content"][2]["type"], "tool_use");
        assert_eq!(msgs[1]["content"][2]["input"], json!({ "path": "a.rs" }));
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], "toolu_1");
    }

    #[test]
    fn translates_anthropic_sse_with_thinking_text_and_tool_use() {
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":50,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_abc\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"world\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_9\",\"name\":\"bash\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"cmd\\\":\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"ls\\\"}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":42}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let events = read_sse_events(SseAdapter::new(Cursor::new(sse), AnthropicTranslator::default()));
        assert!(events.iter().any(|e| e["type"] == "response.reasoning_text.delta" && e["delta"] == "hmm"));
        assert!(events.iter().any(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "reasoning" && e["item"]["signature"] == "sig_abc"));
        assert!(events.iter().any(|e| e["type"] == "response.output_text.delta" && e["delta"] == "Hello "));
        assert!(events.iter().any(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "message" && e["item"]["content"][0]["text"] == "Hello world"));
        assert!(events.iter().any(|e| e["type"] == "response.output_item.added" && e["item"]["call_id"] == "toolu_9" && e["item"]["name"] == "bash"));
        assert!(events.iter().any(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "function_call" && e["item"]["arguments"] == "{\"cmd\":\"ls\"}"));
        let completed = events.iter().find(|e| e["type"] == "response.completed").unwrap();
        assert_eq!(completed["response"]["usage"]["input_tokens"], 150);
        assert_eq!(completed["response"]["usage"]["output_tokens"], 42);
        assert_eq!(completed["response"]["usage"]["input_tokens_details"]["cached_tokens"], 50);

        // `cache_creation_input_tokens` arriving in `message_delta` must also be counted in total input.
        let sse_delta_cache = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":20,\"cache_read_input_tokens\":80,\"cache_creation_input_tokens\":30}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let evs = read_sse_events(SseAdapter::new(Cursor::new(sse_delta_cache), AnthropicTranslator::default()));
        let done = evs.iter().find(|e| e["type"] == "response.completed").unwrap();
        assert_eq!(done["response"]["usage"]["input_tokens"], 120);
        assert_eq!(done["response"]["usage"]["input_tokens_details"]["cached_tokens"], 80);
        assert_eq!(done["response"]["usage"]["output_tokens"], 20);
    }

    #[test]
    fn translates_chat_completions_request_and_sse_tool_calls() {
        let body = json!({
            "model": "deepseek-chat",
            "instructions": "System prompt",
            "max_output_tokens": 4096,
            "tools": [{ "type": "function", "name": "read", "description": "Read", "parameters": { "type": "object", "properties": {} } }],
            "input": [
                { "role": "user", "content": [{ "type": "input_text", "text": "Hi" }] },
                { "type": "function_call", "call_id": "c1", "name": "read", "arguments": "{\"path\":\"x\"}", "extra_content": { "google": { "thought_signature": "ts1" } } },
                { "type": "function_call_output", "call_id": "c1", "output": "ok" },
            ]
        });
        let req = to_chat_completions_body(&body, Protocol::OpenaiChat, true, "api.deepseek.com", None);
        assert_eq!(req["messages"][0], json!({ "role": "system", "content": "System prompt" }));
        assert_eq!(req["messages"][1], json!({ "role": "user", "content": "Hi" }));
        assert_eq!(req["messages"][2]["tool_calls"][0]["function"]["name"], "read");
        assert_eq!(req["messages"][2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"], "ts1");
        assert_eq!(req["messages"][3], json!({ "role": "tool", "tool_call_id": "c1", "content": "ok" }));
        assert_eq!(req["tools"][0]["function"]["name"], "read");

        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking...\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Sure\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_abc\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"p\\\":\"},\"extra_content\":{\"google\":{\"thought_signature\":\"sig\"}}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":80,\"completion_tokens\":25,\"prompt_tokens_details\":{\"cached_tokens\":10}}}\n\n",
            "data: [DONE]\n\n",
        );
        let events = read_sse_events(SseAdapter::new(Cursor::new(sse), ChatCompletionsTranslator::default()));
        assert!(events.iter().any(|e| e["type"] == "response.reasoning_text.delta" && e["delta"] == "thinking..."));
        assert!(events.iter().any(|e| e["type"] == "response.output_text.delta" && e["delta"] == "Sure"));
        assert!(events.iter().any(|e| e["type"] == "response.output_item.added" && e["item"]["call_id"] == "call_abc"));
        assert!(events.iter().any(|e| {
            e["type"] == "response.output_item.done"
                && e["item"]["type"] == "function_call"
                && e["item"]["arguments"] == "{\"p\":\"a\"}"
                && e["item"]["extra_content"]["google"]["thought_signature"] == "sig"
        }));
        let completed = events.iter().find(|e| e["type"] == "response.completed").unwrap();
        assert_eq!(completed["response"]["usage"]["input_tokens"], 80);
        assert_eq!(completed["response"]["usage"]["output_tokens"], 25);
        assert_eq!(completed["response"]["usage"]["input_tokens_details"]["cached_tokens"], 10);
    }

    #[test]
    fn mock_http_anthropic_models_and_messages_stream() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let lower = req.to_ascii_lowercase();
                assert!(lower.contains("x-api-key: sk-ant-mock"), "missing x-api-key: {req}");
                assert!(lower.contains("anthropic-version: 2023-06-01"), "missing anthropic-version: {req}");
                if req.starts_with("GET /v1/models") {
                    let body = r#"{"data":[{"id":"claude-sonnet-4-5","display_name":"Claude Sonnet 4.5"}],"has_more":false}"#;
                    write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                } else if req.starts_with("POST /v1/messages") {
                    let sse = concat!(
                        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\n\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                        "data: {\"type\":\"message_stop\"}\n\n",
                    );
                    write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", sse.len(), sse).unwrap();
                } else {
                    panic!("unexpected request: {req}");
                }
            }
        });

        let cfg = LocalLlm {
            host: "127.0.0.1".into(),
            port,
            path: String::new(),
            api_key: "sk-ant-mock".into(),
            format: ApiFormat::Auto, // auto-detected from sk-ant- key
            ..Default::default()
        };
        let models = list(&cfg).unwrap();
        assert_eq!(models, vec![Model { id: "claude-sonnet-4-5".into(), context: None }]);

        let body = json!({
            "model": "claude-sonnet-4-5",
            "instructions": "Help",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "ping" }] }]
        });
        let events = read_sse_events(open_stream_with(&cfg, &body, &|| false).unwrap());
        assert!(events.iter().any(|e| e["type"] == "response.output_text.delta" && e["delta"] == "ok"));
        assert!(events.iter().any(|e| e["type"] == "response.completed"));
        server.join().unwrap();
    }

    #[test]
    fn mock_http_auto_falls_back_from_responses_404_to_chat_completions() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                if req.starts_with("POST /v1/responses") {
                    let body = r#"{"error":{"message":"not found"}}"#;
                    write!(sock, "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                } else if req.starts_with("POST /v1/chat/completions") {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"fallback works\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n",
                    );
                    write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", sse.len(), sse).unwrap();
                } else {
                    panic!("unexpected request: {req}");
                }
            }
        });

        let cfg = LocalLlm {
            host: "127.0.0.1".into(),
            port,
            path: "/v1".into(),
            api_key: String::new(),
            format: ApiFormat::Auto,
            ..Default::default()
        };
        let body = json!({
            "model": "llama3",
            "instructions": "Help",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]
        });
        let events = read_sse_events(open_stream_with(&cfg, &body, &|| false).unwrap());
        assert!(events.iter().any(|e| e["type"] == "response.output_text.delta" && e["delta"] == "fallback works"));
        assert!(events.iter().any(|e| e["type"] == "response.completed"));
        server.join().unwrap();
    }

    fn read_http_request(sock: &mut std::net::TcpStream) -> (String, Value) {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = sock.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                let hdrs = String::from_utf8_lossy(&raw[..pos]);
                content_len = hdrs
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                    })
                    .unwrap_or(0);
            }
            if let Some(end) = header_end
                && raw.len() >= end + content_len
            {
                break;
            }
        }
        let end = header_end.unwrap_or(raw.len());
        let headers = String::from_utf8_lossy(&raw[..end]).to_string();
        let body = serde_json::from_slice::<Value>(&raw[end..raw.len().min(end + content_len)]).unwrap_or(Value::Null);
        (headers, body)
    }

    #[test]
    fn anthropic_fast_mode_model_matching() {
        assert_eq!(split_fast_model("claude-opus-4-6-fast"), ("claude-opus-4-6", true));
        assert_eq!(split_fast_model("claude-opus-4-6"), ("claude-opus-4-6", false));
        assert_eq!(split_fast_model("-fast"), ("-fast", false));

        for supported in [
            "claude-opus-4-6",
            "claude-opus-4-6-20260205",
            "claude-opus-4.6",
            "claude-opus-4-7",
            "claude-opus-5",
            "claude-opus-5-20260601",
            "claude-opus-5-5",
            "claude-opus-5-5-20261001",
            "claude-fable-5-1",
            "claude-fable-5-2",
            "claude-mythos-5-2",
        ] {
            assert!(supports_anthropic_fast_mode(supported), "expected fast mode support for {supported}");
        }
        for unsupported in [
            "claude-opus-4-5",
            "claude-opus-4-1-20250805",
            "claude-opus-4-20250514",
            "claude-3-opus-20240229",
            "claude-sonnet-4-5",
            "claude-sonnet-4-6",
            "claude-sonnet-5-5",
            "claude-haiku-4-5",
            "claude-opus-4-6-fast",
            "gpt-5.4",
            "llama3",
        ] {
            assert!(!supports_anthropic_fast_mode(unsupported), "unexpected fast mode support for {unsupported}");
        }
    }

    #[test]
    fn anthropic_fast_mode_headers_and_body_serialization() {
        let fast_hdrs = anthropic_messages_headers("sk-ant-k", true);
        assert!(fast_hdrs.contains(&("anthropic-beta", ANTHROPIC_FAST_MODE_BETA.to_string())));

        let std_hdrs = anthropic_messages_headers("sk-ant-k", false);
        assert!(!std_hdrs.iter().any(|(k, _)| k.eq_ignore_ascii_case("anthropic-beta")));

        let mut merged = anthropic_headers("sk-ant-k");
        merged.push(("anthropic-beta", "prompt-caching-2024-07-31".to_string()));
        merge_anthropic_beta(&mut merged, ANTHROPIC_FAST_MODE_BETA);
        merge_anthropic_beta(&mut merged, ANTHROPIC_FAST_MODE_BETA); // idempotent
        assert_eq!(
            merged.iter().find(|(k, _)| *k == "anthropic-beta").map(|(_, v)| v.as_str()),
            Some("prompt-caching-2024-07-31,fast-mode-2026-02-01")
        );

        let fast_body = to_anthropic_body(
            &json!({
                "model": "claude-opus-5-5-fast",
                "instructions": "Be concise",
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]
            }),
            true,
        );
        assert_eq!(fast_body["model"], "claude-opus-5-5");
        assert_eq!(fast_body["speed"], "fast");

        let std_body = to_anthropic_body(
            &json!({
                "model": "claude-opus-5-5",
                "instructions": "Be concise",
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]
            }),
            true,
        );
        assert_eq!(std_body["model"], "claude-opus-5-5");
        assert!(std_body.get("speed").is_none());
    }

    #[test]
    fn mock_http_anthropic_fast_mode_and_standard_requests() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let ok_sse = concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            );

            // 1. Fast mode request: strips `-fast`, sets `"speed": "fast"`, sends `anthropic-beta: fast-mode-2026-02-01`.
            let (mut sock, _) = listener.accept().unwrap();
            let (headers, body) = read_http_request(&mut sock);
            assert!(headers.starts_with("POST /v1/messages"), "unexpected request: {headers}");
            let lower = headers.to_ascii_lowercase();
            assert!(lower.contains("anthropic-beta: fast-mode-2026-02-01"), "missing fast-mode beta header: {headers}");
            assert_eq!(body["model"], "claude-opus-4-6");
            assert_eq!(body["speed"], "fast");
            write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", ok_sse.len(), ok_sse).unwrap();

            // 2. Standard (non-fast) request: must NOT send `"speed"` or `fast-mode-2026-02-01`.
            let (mut sock, _) = listener.accept().unwrap();
            let (headers, body) = read_http_request(&mut sock);
            assert!(headers.starts_with("POST /v1/messages"), "unexpected request: {headers}");
            let lower = headers.to_ascii_lowercase();
            assert!(!lower.contains("fast-mode-2026-02-01"), "unexpected fast-mode beta header: {headers}");
            assert!(!lower.contains("anthropic-beta:"), "unexpected anthropic-beta header: {headers}");
            assert_eq!(body["model"], "claude-opus-4-6");
            assert!(body.get("speed").is_none(), "non-fast request must not include speed: {body}");
            write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", ok_sse.len(), ok_sse).unwrap();

            // 3. Unsupported model error from Anthropic surfaces clearly.
            let (mut sock, _) = listener.accept().unwrap();
            let (_headers, body) = read_http_request(&mut sock);
            assert_eq!(body["model"], "claude-sonnet-4-5");
            assert_eq!(body["speed"], "fast");
            let err_body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Fast mode is not supported on claude-sonnet-4-5"}}"#;
            write!(sock, "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", err_body.len(), err_body).unwrap();
        });

        let cfg = LocalLlm {
            host: "127.0.0.1".into(),
            port,
            path: String::new(),
            api_key: "sk-ant-mock".into(),
            format: ApiFormat::Anthropic,
            ..Default::default()
        };

        let fast_req = json!({
            "model": "claude-opus-4-6-fast",
            "instructions": "Help",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "ping" }] }]
        });
        let events = read_sse_events(open_stream_with(&cfg, &fast_req, &|| false).unwrap());
        assert!(events.iter().any(|e| e["type"] == "response.output_text.delta" && e["delta"] == "hi"));

        let std_req = json!({
            "model": "claude-opus-4-6",
            "instructions": "Help",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "ping" }] }]
        });
        let events = read_sse_events(open_stream_with(&cfg, &std_req, &|| false).unwrap());
        assert!(events.iter().any(|e| e["type"] == "response.completed"));

        let unsupported_req = json!({
            "model": "claude-sonnet-4-5-fast",
            "instructions": "Help",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "ping" }] }]
        });
        let err = open_stream_with(&cfg, &unsupported_req, &|| false).err().expect("expected 400 error");
        assert!(err.contains("API server 400: Fast mode is not supported on claude-sonnet-4-5"), "got: {err}");
        assert!(err.contains("Disable Fast mode"), "expected hint in error: {err}");

        server.join().unwrap();
    }

    #[test]
    fn sanitizes_empty_name_function_calls_across_all_api_payloads() {
        let body = json!({
            "model": "qwen3.8-27b",
            "instructions": "Help",
            "input": [
                { "role": "user", "content": [{ "type": "input_text", "text": "Close card" }] },
                { "type": "function_call", "call_id": "call_bad", "name": "", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "call_bad", "output": "no MCP server " },
                { "type": "function_call", "call_id": "call_missing", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "call_missing", "output": "err" },
                { "type": "function_call", "call_id": "call_ok", "name": "mcp", "arguments": { "server": "winfer", "tool": "desktop_close", "args": { "id": "c76" } } },
                { "type": "function_call_output", "call_id": "call_ok", "output": "closed" }
            ]
        });

        // 1. Responses API body sanitization drops empty/missing-name calls + paired outputs and stringifies object arguments.
        let clean = sanitize_responses_body(&body);
        let input = clean["input"].as_array().unwrap();
        assert_eq!(input.len(), 3, "{input:?}");
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(input[1]["call_id"], "call_ok");
        assert_eq!(input[1]["name"], "mcp");
        assert!(input[1]["arguments"].is_string(), "expected stringified arguments: {:?}", input[1]["arguments"]);
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], "call_ok");

        // 2. Chat Completions body drops malformed calls and paired tool results cleanly.
        let chat = to_chat_completions_body(&body, Protocol::OpenaiChat, false, "127.0.0.1", None);
        let msgs = chat["messages"].as_array().unwrap();
        let tool_calls: Vec<&Value> = msgs.iter().filter_map(|m| m["tool_calls"].as_array()).flatten().collect();
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0]["function"]["name"], "mcp");
        let tool_results: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
        assert_eq!(tool_results.len(), 1);
        assert_eq!(tool_results[0]["tool_call_id"], "call_ok");

        // 3. Anthropic body drops malformed calls and paired tool_results cleanly.
        let anth = to_anthropic_body(&body, false);
        let blocks: Vec<&Value> = anth["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_array()).flatten().collect();
        let tool_uses: Vec<&Value> = blocks.iter().copied().filter(|b| b["type"] == "tool_use").collect();
        assert_eq!(tool_uses.len(), 1);
        assert_eq!(tool_uses[0]["name"], "mcp");
        let anth_results: Vec<&Value> = blocks.iter().copied().filter(|b| b["type"] == "tool_result").collect();
        assert_eq!(anth_results.len(), 1);
        assert_eq!(anth_results[0]["tool_use_id"], "call_ok");
    }

    #[test]
    fn chat_completions_translator_does_not_duplicate_repeated_function_name() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"mcp\",\"arguments\":\"{\\\"server\\\":\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"mcp\",\"arguments\":\"\\\"winfer\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let events = read_sse_events(SseAdapter::new(Cursor::new(sse), ChatCompletionsTranslator::default()));
        let done = events.iter().find(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "function_call").unwrap();
        assert_eq!(done["item"]["name"], "mcp");
        assert_eq!(done["item"]["arguments"], r#"{"server":"winfer"}"#);
    }

    #[test]
    fn splits_and_resolves_multi_endpoint_specs() {
        assert_eq!(split_endpoint_model("local/@openrouter/qwen/qwen3.8-27b"), (Some("openrouter"), "qwen/qwen3.8-27b"));
        assert_eq!(split_endpoint_model("@openrouter/qwen/qwen3.8-27b"), (Some("openrouter"), "qwen/qwen3.8-27b"));
        assert_eq!(split_endpoint_model("local/qwen/qwen3.8-27b"), (None, "qwen/qwen3.8-27b"));
        assert_eq!(split_endpoint_model("qwen/qwen3.8-27b"), (None, "qwen/qwen3.8-27b"));

        let or = LocalLlm { id: "openrouter".into(), enabled: true, host: "https://openrouter.ai/api/v1".into(), ..Default::default() };
        let ollama = LocalLlm { id: "ollama".into(), enabled: true, host: "http://127.0.0.1:11434/v1".into(), ..Default::default() };
        let apis = vec![or.clone(), ollama.clone()];

        assert!(is_openrouter(&or));
        assert!(!is_openrouter(&ollama));

        let (ep, model) = resolve_endpoint("local/@ollama/qwen/qwen3.8-27b", &apis).unwrap();
        assert_eq!(ep.id, "ollama");
        assert_eq!(model, "qwen/qwen3.8-27b");

        let (ep, model) = resolve_endpoint("@openrouter/qwen/qwen3.8-27b", &apis).unwrap();
        assert_eq!(ep.id, "openrouter");
        assert_eq!(model, "qwen/qwen3.8-27b");

        assert!(resolve_endpoint("@missing/foo", &apis).is_none());

        let (ep, model) = resolve_endpoint("local/some-model", &apis).unwrap();
        assert_eq!(ep.id, "openrouter");
        assert_eq!(model, "some-model");

        let (ep, model) = resolve_endpoint("local", &apis).unwrap();
        assert_eq!(ep.id, "openrouter");
        assert_eq!(model, "");
    }

    #[test]
    fn openrouter_provider_and_reasoning_effort_payload() {
        let provider = OpenRouterProvider {
            only: vec!["wafer/fp8".into()],
            allow_fallbacks: Some(false),
            sort: Some("latency".into()),
            ..Default::default()
        };
        let make_body = |effort: &str| {
            json!({
                "model": "qwen/qwen3.8-27b",
                "instructions": "Help",
                "reasoning": { "effort": effort },
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]
            })
        };

        let req_high = to_chat_completions_body(&make_body("high"), Protocol::OpenaiChat, true, "openrouter.ai", Some(&provider));
        assert_eq!(req_high["provider"], json!({ "only": ["wafer/fp8"], "allow_fallbacks": false, "sort": "latency" }));
        assert_eq!(req_high["reasoning"], json!({ "effort": "high" }));
        assert!(req_high.get("reasoning_effort").is_none());

        let req_none = to_chat_completions_body(&make_body("none"), Protocol::OpenaiChat, true, "openrouter.ai", Some(&provider));
        assert_eq!(req_none["reasoning"], json!({ "enabled": false }));

        let req_on = to_chat_completions_body(&make_body("enabled"), Protocol::OpenaiChat, true, "openrouter.ai", Some(&provider));
        assert_eq!(req_on["reasoning"], json!({ "enabled": true }));

        // Non-OpenRouter hosts must NOT receive OpenRouter's `provider` object.
        let req_other = to_chat_completions_body(&make_body("high"), Protocol::OpenaiChat, true, "api.deepseek.com", Some(&provider));
        assert!(req_other.get("provider").is_none());
        assert_eq!(req_other["reasoning_effort"], "high");
    }

    #[test]
    fn openrouter_reasoning_details_round_trip_text_encrypted_and_tool_calls() {
        // Turn 1: SSE stream with merged text reasoning_details + encrypted reasoning_details + tool_call (no text content).
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.text\",\"id\":\"r1\",\"index\":0,\"format\":\"anthropic-claude-v1\",\"text\":\"Step 1. \"}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.text\",\"id\":\"r1\",\"index\":0,\"text\":\"Step 2.\",\"signature\":\"sig_r1\"}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.encrypted\",\"id\":\"r2\",\"index\":1,\"format\":\"openai-responses-v1\",\"data\":\"ENC_A\"}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.encrypted\",\"id\":\"r2\",\"index\":1,\"data\":\"_ENC_B\"}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let events = read_sse_events(SseAdapter::new(Cursor::new(sse), ChatCompletionsTranslator::default()));
        // Streamed reasoning_details text since reasoning_content was absent.
        let deltas: String = events
            .iter()
            .filter(|e| e["type"] == "response.reasoning_text.delta")
            .filter_map(|e| e["delta"].as_str())
            .collect();
        assert_eq!(deltas, "Step 1. Step 2.");

        // Collect output items as chatgpt.rs does.
        let mut history: Vec<Value> = vec![json!({ "role": "user", "content": [{ "type": "input_text", "text": "Inspect a.rs" }] })];
        for ev in &events {
            if ev["type"] == "response.output_item.done" {
                let mut item = ev["item"].clone();
                if let Some(o) = item.as_object_mut() {
                    o.remove("id");
                    o.remove("status");
                }
                history.push(item);
            }
        }
        history.push(json!({ "type": "function_call_output", "call_id": "call_1", "output": "fn main() {}" }));

        // Turn 2 to OpenRouter: reasoning_details must be preserved unmodified on the tool-call-only assistant message.
        let body = json!({ "model": "anthropic/claude-sonnet-4", "instructions": "Help", "input": history });
        let req_or = to_chat_completions_body(&body, Protocol::OpenaiChat, true, "openrouter.ai", None);
        let msgs = req_or["messages"].as_array().unwrap();
        let assistant = msgs.iter().find(|m| m["role"] == "assistant").expect("assistant msg");
        assert!(assistant["tool_calls"].is_array());
        let details = assistant["reasoning_details"].as_array().expect("reasoning_details preserved");
        assert_eq!(details.len(), 2);
        assert_eq!(details[0]["type"], "reasoning.text");
        assert_eq!(details[0]["text"], "Step 1. Step 2.");
        assert_eq!(details[0]["signature"], "sig_r1");
        assert_eq!(details[0]["format"], "anthropic-claude-v1");
        assert_eq!(details[1]["type"], "reasoning.encrypted");
        assert_eq!(details[1]["data"], "ENC_A_ENC_B");

        // Non-OpenRouter provider must NOT receive reasoning_details.
        let req_other = to_chat_completions_body(&body, Protocol::OpenaiChat, true, "api.openai.com", None);
        let other_asst = req_other["messages"].as_array().unwrap().iter().find(|m| m["role"] == "assistant").unwrap();
        assert!(other_asst.get("reasoning_details").is_none());

        // sanitize_responses_body must strip reasoning_details for /v1/responses compatibility.
        let clean_resp = sanitize_responses_body(&body);
        for item in clean_resp["input"].as_array().unwrap() {
            assert!(item.get("reasoning_details").is_none(), "reasoning_details should be stripped: {item}");
        }

        // Encrypted-only turn (no plain reasoning text at all) must still emit reasoning_details in finish().
        let sse_enc_only = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.encrypted\",\"id\":\"e1\",\"index\":0,\"data\":\"SECRET\"}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let evs = read_sse_events(SseAdapter::new(Cursor::new(sse_enc_only), ChatCompletionsTranslator::default()));
        let mut h2: Vec<Value> = vec![json!({ "role": "user", "content": [{ "type": "input_text", "text": "Hi" }] })];
        for ev in &evs {
            if ev["type"] == "response.output_item.done" {
                h2.push(ev["item"].clone());
            }
        }
        let body2 = json!({ "model": "openai/o3", "instructions": "Help", "input": h2 });
        let req2 = to_chat_completions_body(&body2, Protocol::OpenaiChat, true, "openrouter.ai", None);
        let asst2 = req2["messages"].as_array().unwrap().iter().find(|m| m["role"] == "assistant").unwrap();
        assert_eq!(asst2["content"], "Done");
        assert_eq!(asst2["reasoning_details"][0]["data"], "SECRET");
    }

    #[test]
    fn chat_completions_translator_emits_unique_item_ids_across_responses() {
        let sse1 = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think 1\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"First reply\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let sse2 = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think 2\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Second reply\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );

        let evs1 = read_sse_events(SseAdapter::new(Cursor::new(sse1), ChatCompletionsTranslator::default()));
        let evs2 = read_sse_events(SseAdapter::new(Cursor::new(sse2), ChatCompletionsTranslator::default()));

        let delta_id = |evs: &[Value]| {
            evs.iter().find(|e| e["type"] == "response.output_text.delta").unwrap()["item_id"].as_str().unwrap().to_string()
        };
        let done_id = |evs: &[Value], item_type: &str| {
            evs.iter().find(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == item_type).unwrap()["item"]["id"]
                .as_str()
                .unwrap()
                .to_string()
        };

        let msg_delta_1 = delta_id(&evs1);
        let msg_delta_2 = delta_id(&evs2);
        let msg_done_1 = done_id(&evs1, "message");
        let msg_done_2 = done_id(&evs2, "message");
        assert_eq!(msg_delta_1, msg_done_1);
        assert_eq!(msg_delta_2, msg_done_2);
        assert_ne!(msg_delta_1, msg_delta_2, "consecutive Chat Completions responses must not reuse text item_id");
        assert_ne!(done_id(&evs1, "reasoning"), done_id(&evs2, "reasoning"));
        assert_ne!(done_id(&evs1, "function_call"), done_id(&evs2, "function_call"));
    }

    #[test]
    fn anthropic_translator_emits_unique_item_ids_across_responses() {
        let make_sse = |text: &str| {
            format!(
                concat!(
                    "event: message_start\n",
                    "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_1\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":1}}}}}}\n\n",
                    "event: content_block_start\n",
                    "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n",
                    "event: content_block_delta\n",
                    "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{text}\"}}}}\n\n",
                    "event: content_block_stop\n",
                    "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                    "event: message_delta\n",
                    "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":5}}}}\n\n",
                    "event: message_stop\n",
                    "data: {{\"type\":\"message_stop\"}}\n\n",
                ),
                text = text
            )
        };

        let evs1 = read_sse_events(SseAdapter::new(Cursor::new(make_sse("First")), AnthropicTranslator::default()));
        let evs2 = read_sse_events(SseAdapter::new(Cursor::new(make_sse("Second")), AnthropicTranslator::default()));

        let msg_delta_1 = evs1.iter().find(|e| e["type"] == "response.output_text.delta").unwrap()["item_id"].as_str().unwrap().to_string();
        let msg_delta_2 = evs2.iter().find(|e| e["type"] == "response.output_text.delta").unwrap()["item_id"].as_str().unwrap().to_string();
        let msg_done_1 = evs1.iter().find(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "message").unwrap()["item"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let msg_done_2 = evs2.iter().find(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "message").unwrap()["item"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        assert_eq!(msg_delta_1, msg_done_1);
        assert_eq!(msg_delta_2, msg_done_2);
        assert_ne!(msg_delta_1, msg_delta_2, "consecutive Anthropic responses must not reuse text item_id");
    }

    #[test]
    fn chat_completions_translator_emits_reasoning_text_delta_and_reasoning_tokens() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"thinking\":\"step 1 \"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"step 2\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":0,\"reasoning_tokens\":35}}\n\n",
            "data: [DONE]\n\n",
        );
        let events = read_sse_events(SseAdapter::new(Cursor::new(sse), ChatCompletionsTranslator::default()));
        let reasoning: String = events
            .iter()
            .filter(|e| e["type"] == "response.reasoning_text.delta")
            .filter_map(|e| e["delta"].as_str())
            .collect();
        assert_eq!(reasoning, "step 1 step 2");
        let completed = events.iter().find(|e| e["type"] == "response.completed").expect("completed event");
        assert_eq!(completed["response"]["usage"]["output_tokens"], 35);
        assert_eq!(completed["response"]["usage"]["output_tokens_details"]["reasoning_tokens"], 35);
    }
}

#[cfg(test)]
mod template_tests {
    use super::{format_results, levels_in_template};

    #[test]
    fn formats_search_results() {
        let json = serde_json::json!({ "ok": true, "results": [
            { "title": "Tom Hiddleston", "url": "https://en.wikipedia.org/wiki/Tom_Hiddleston", "snippet": "born 9 February 1981" },
            { "title": "Page", "url": "https://x.dev", "snippet": "short", "content": "full\ntext" },
        ] });
        assert_eq!(
            format_results(&json),
            "1. Tom Hiddleston\n   https://en.wikipedia.org/wiki/Tom_Hiddleston\n   born 9 February 1981\n\n2. Page\n   https://x.dev\n   full\n   text"
        );
        assert!(format_results(&serde_json::json!({ "ok": true, "results": [] })).starts_with("No results"));
    }

    fn v(l: &[&str]) -> Option<Vec<String>> {
        Some(l.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn reads_qwen38_levels_and_the_off_switch() {
        let t = "{%- if enable_thinking is undefined or enable_thinking is true %}\n{%- set resolved_reasoning_effort = reasoning_effort|default('xhigh') %}\n{%- if resolved_reasoning_effort not in ('xhigh', 'medium', 'low') %}{{- raise_exception('x') }}{%- endif %}";
        assert_eq!(levels_in_template(t), v(&["none", "low", "medium", "xhigh"]));
    }

    #[test]
    fn reads_bracketed_lists_without_a_switch() {
        let t = "{%- if reasoning_effort not in [\"low\", \"medium\", \"high\"] %}{{ raise_exception('x') }}{% endif %}";
        assert_eq!(levels_in_template(t), v(&["low", "medium", "high"]));
    }

    #[test]
    fn switch_only_and_no_controls() {
        assert_eq!(levels_in_template("{% if enable_thinking is false %}<think></think>{% endif %}"), v(&["none"]));
        assert_eq!(levels_in_template("{{ messages }}"), v(&[]));
        // Takes an effort but doesn't say which: unknown.
        assert_eq!(levels_in_template("{{ reasoning_effort }}"), None);
    }
}
