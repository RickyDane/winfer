//! Custom and local model APIs (Settings → WinferCode → Custom APIs, see local_llm.rs),
//! run on the ChatGPT backend's agent loop with winfer's own tools. Supports Anthropic, OpenAI,
//! Google Gemini, OpenRouter, DeepSeek, Groq, Mistral, xAI, and local servers (Ollama, LM Studio,
//! oMLX, vLLM, llama.cpp).

use std::collections::{BTreeMap, HashSet};
use std::sync::mpsc::Receiver;

use serde_json::{Map, Value, json};

use super::{In, Opts};
use crate::harness::config::LocalLlm;
use crate::harness::event::{Ev, Events, ModelInfo};
use crate::harness::tools::Outcome;
use crate::local_llm::{EFFORT_RANK, Protocol};

/// The settings a running session uses (Settings → WinferCode → Custom APIs), read when it starts.
#[derive(Clone)]
pub struct Local {
    /// Pass the effort to the chat template too.
    pub template_effort: bool,
    /// Thinking-token caps per effort level.
    pub thinking_budgets: BTreeMap<String, u64>,
    /// The server, to read each model's levels from its chat template (None in tests).
    pub server: Option<LocalLlm>,
    /// The server searches the web (oMLX), so the models get `web_search`.
    pub web_search: bool,
}

impl Local {
    /// Builds session settings for a resolved endpoint.
    pub fn from_server(server: LocalLlm) -> Self {
        let web_search = server.web_search && !crate::net_lock::locked() && crate::local_llm::has_web_search(&server);
        Self {
            template_effort: server.template_effort,
            thinking_budgets: server.thinking_budgets.clone(),
            server: Some(server),
            web_search,
        }
    }
}

/// The tool searching the web through the local server.
pub const WEB_SEARCH: &str = "web_search";

impl Local {
    /// Whether this session talks to a cloud API provider rather than a local/LAN server.
    pub(super) fn is_cloud(&self) -> bool {
        self.server.as_ref().is_some_and(crate::local_llm::is_cloud_provider)
    }

    /// Tools the local server adds to winfer's own.
    pub(super) fn tool_definitions(&self) -> Vec<Value> {
        if !self.web_search {
            return Vec::new();
        }
        vec![json!({
            "type": "function",
            "name": WEB_SEARCH,
            "description": "Search the web; returns titles, URLs and snippets. Use for current facts or finding pages, then fetch a result for detail.",
            "parameters": { "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] },
        })]
    }

    /// Runs one of [`Self::tool_definitions`]; None for any other tool.
    pub(super) fn run_tool(&self, name: &str, args: &Value) -> Option<Outcome> {
        if name != WEB_SEARCH || !self.web_search {
            return None;
        }
        let query = args["query"].as_str().unwrap_or_default().trim();
        if query.is_empty() {
            return Some(Outcome::err("query is required"));
        }
        let server = self.server.as_ref()?;
        Some(match crate::local_llm::web_search(server, query) {
            Ok(text) => Outcome::ok(text),
            Err(e) => Outcome::err(e),
        })
    }
}

impl Local {
    /// Adapts a Responses API request for the configured custom/local server: drops ChatGPT-only
    /// fields, caps the output to what the context has room for, and applies effort / thinking
    /// settings cleanly for both cloud APIs and local chat-template servers.
    pub(super) fn adapt(&self, o: &mut Map<String, Value>, instructions: &str, effort: Option<&str>, window: u64, cap: Option<u64>) {
        // Custom/local servers keep nothing between requests and many reject ChatGPT-only fields.
        o.remove("include");
        o.remove("prompt_cache_key");
        let cloud = self.is_cloud();
        let proto = self.server.as_ref().map(crate::local_llm::detect_protocol);
        if let Some(n) = effort.and_then(|e| self.thinking_budgets.get(e)).copied().filter(|n| *n > 0) {
            if !cloud {
                o.insert("instructions".into(), json!(format!("{instructions}\n\n{}", thinking_budget_note(n))));
                o.insert("thinking_budget".into(), json!(n));
            } else if proto == Some(Protocol::Anthropic) {
                // Used by `to_anthropic_body` as `thinking.budget_tokens`.
                o.insert("thinking_budget".into(), json!(n));
            }
        }
        // Without a limit, servers apply a small default that long reasoning runs into; allow
        // what the context has room for.
        let bytes = serde_json::to_string(o).map_or(0, |s| s.len());
        let budget = super::chatgpt::output_budget(window, bytes);
        o.insert("max_output_tokens".into(), json!(cap.map_or(budget, |c| c.min(budget))));
        // Strip any `@<endpoint_id>/` routing prefix before sending to the upstream API.
        let raw_model = o.get("model").and_then(Value::as_str).unwrap_or_default().to_string();
        let (_, actual_model) = crate::local_llm::split_endpoint_model(&raw_model);
        let model = actual_model.to_string();
        if model != raw_model && !model.is_empty() {
            o.insert("model".into(), json!(model));
        }
        // Only a level the model's template takes: llama.cpp fails the request on any other.
        let levels = self.server.as_ref().and_then(|c| crate::local_llm::template_levels(c, &model));
        let effort = effort.and_then(|e| fit_effort(e, levels.as_deref()));
        let effort = effort.as_deref();
        let is_openrouter = self.server.as_ref().is_some_and(crate::local_llm::is_openrouter);
        if cloud && (effort.is_none() || (effort == Some("none") && proto != Some(Protocol::Gemini) && !is_openrouter)) {
            // Cloud non-reasoning models (e.g. gpt-4o / gpt-4.1) reject an empty `reasoning` object.
            o.remove("reasoning");
        } else if let Some(reasoning) = o.get_mut("reasoning").and_then(Value::as_object_mut) {
            match effort {
                Some(e) => reasoning.insert("effort".into(), json!(e)),
                None => reasoning.remove("effort"),
            };
        }
        if !cloud && let Some(kwargs) = template_kwargs(effort, self.template_effort) {
            o.insert("chat_template_kwargs".into(), kwargs);
        }
    }
}

/// The models on all enabled custom/local APIs (Settings → WinferCode → Custom APIs),
/// as `local/<id>` (when 1 endpoint is enabled) or `local/@<endpoint_id>/<id>` (when 2+ are enabled).
pub fn models() -> Vec<ModelInfo> {
    let apis = crate::harness::config::Config::load().enabled_local_apis();
    if apis.is_empty() {
        return Vec::new();
    }
    let qualify = apis.len() > 1;
    std::thread::scope(|s| {
        let handles: Vec<_> = apis
            .iter()
            .map(|api| {
                s.spawn(move || {
                    let address = crate::local_llm::base_url(api);
                    let listed = crate::local_llm::list(api).unwrap_or_default();
                    models_from_qualified(api, &address, listed, qualify)
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// Builds `ModelInfo` entries from a server's model list, emitting `-fast` twins for
/// fast-mode-capable Anthropic models when the endpoint resolves to Anthropic Messages.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn models_from(local: &LocalLlm, address: &str, listed: Vec<crate::local_llm::Model>) -> Vec<ModelInfo> {
    models_from_qualified(local, address, listed, false)
}

/// Like [`models_from`], optionally qualifying specs as `local/@<endpoint_id>/<model_id>`
/// when multiple custom API endpoints are enabled.
pub(crate) fn models_from_qualified(local: &LocalLlm, address: &str, listed: Vec<crate::local_llm::Model>, qualify: bool) -> Vec<ModelInfo> {
    let proto = crate::local_llm::detect_protocol(local);
    let provider = crate::local_llm::endpoint_display_name(local);
    let spec_prefix = if qualify && !local.id.is_empty() {
        format!("local/@{}/", local.id)
    } else {
        "local/".to_string()
    };
    // The levels each model's chat template takes when the server shows it, else the configured ones.
    let configured: Vec<String> = local
        .efforts
        .iter()
        .map(|e| match e.trim().to_ascii_lowercase().as_str() {
            "off" => "none".to_string(),
            e => e.to_string(),
        })
        .filter(|e| !e.is_empty())
        .collect();
    let existing: HashSet<&str> = listed.iter().map(|m| m.id.as_str()).collect();
    let mut out = Vec::with_capacity(listed.len());
    for m in &listed {
        let efforts = Some(crate::local_llm::template_levels(local, &m.id).unwrap_or_else(|| configured.clone()));
        let detail = match m.context {
            Some(c) => format!("{provider} · {address} · {}k context · winfer tools", c / 1000),
            None => format!("{provider} · {address} · winfer tools"),
        };
        out.push(ModelInfo {
            spec: format!("{spec_prefix}{}", m.id),
            efforts: efforts.clone(),
            label: m.id.clone(),
            detail,
        });
        if proto == Protocol::Anthropic && crate::local_llm::supports_anthropic_fast_mode(&m.id) {
            let fast_id = format!("{}{}", m.id, crate::local_llm::FAST_SUFFIX);
            if !existing.contains(fast_id.as_str()) {
                let fast_detail = match m.context {
                    Some(c) => format!("{provider} · up to 2.5x speed, higher usage · {address} · {}k context · winfer tools", c / 1000),
                    None => format!("{provider} · up to 2.5x speed, higher usage · {address} · winfer tools"),
                };
                out.push(ModelInfo {
                    spec: format!("{spec_prefix}{fast_id}"),
                    efforts,
                    label: format!("{} (Fast)", m.id),
                    detail: fast_detail,
                });
            }
        }
    }
    out
}

/// The same agent loop on the configured custom or local API server.
pub fn run(mut opts: Opts, rx: Receiver<In>, events: Events) {
    let apis = crate::harness::config::Config::load().enabled_local_apis();
    if apis.is_empty() {
        let _ = events.send(Ev::Exited(
            "No custom or local API endpoint is enabled. Check winfer → Settings → WinferCode → Custom APIs.".into(),
        ));
        return;
    }
    let server = if opts.model.is_empty() {
        let mut last_err: Option<String> = None;
        let mut chosen: Option<(LocalLlm, String)> = None;
        for api in &apis {
            match crate::local_llm::list(api) {
                Ok(list) if !list.is_empty() => {
                    let model_spec = if apis.len() > 1 && !api.id.is_empty() {
                        format!("@{}/{}", api.id, list[0].id)
                    } else {
                        list[0].id.clone()
                    };
                    chosen = Some((api.clone(), model_spec));
                    break;
                }
                Ok(_) => {
                    last_err = Some(format!("The API server at {} lists no models.", crate::local_llm::base_url(api)));
                }
                Err(e) => {
                    last_err = Some(format!("{e}. Check its endpoint and key in winfer → Settings → WinferCode → Custom APIs."));
                }
            }
        }
        match chosen {
            Some((srv, model_spec)) => {
                opts.model = model_spec;
                srv
            }
            None => {
                let _ = events.send(Ev::Exited(last_err.unwrap_or_else(|| {
                    format!("The API server at {} lists no models.", crate::local_llm::address())
                })));
                return;
            }
        }
    } else {
        match crate::local_llm::resolve_endpoint(&opts.model, &apis) {
            Some((srv, actual)) => {
                if actual.is_empty() {
                    match crate::local_llm::list(&srv) {
                        Ok(list) if !list.is_empty() => {
                            opts.model = if apis.len() > 1 && !srv.id.is_empty() {
                                format!("@{}/{}", srv.id, list[0].id)
                            } else {
                                list[0].id.clone()
                            };
                        }
                        Ok(_) => {
                            let _ = events.send(Ev::Exited(format!("The API server at {} lists no models.", crate::local_llm::base_url(&srv))));
                            return;
                        }
                        Err(e) => {
                            let _ = events.send(Ev::Exited(format!("{e}. Check its endpoint and key in winfer → Settings → WinferCode → Custom APIs.")));
                            return;
                        }
                    }
                }
                srv
            }
            None => {
                let _ = events.send(Ev::Exited(format!(
                    "No enabled custom API endpoint matches '{}'. Check winfer → Settings → WinferCode → Custom APIs.",
                    opts.model
                )));
                return;
            }
        }
    };
    let local = Local::from_server(server);
    super::chatgpt::run_with(opts, rx, events, Some(local));
}

/// What a local model's chat template gets for `effort`: "none" switches thinking off (Qwen's
/// `enable_thinking`); another level goes in as `reasoning_effort` when `to_template` is on.
fn template_kwargs(effort: Option<&str>, to_template: bool) -> Option<Value> {
    match effort? {
        "none" => Some(json!({ "enable_thinking": false })),
        e if to_template => Some(json!({ "enable_thinking": true, "reasoning_effort": e })),
        _ => None,
    }
}

/// The level of `levels` (a model's template's, None: unknown) closest to `effort`, the way
/// Unsloth Studio fits them: "high" and "max" go to "xhigh" on Qwen3.8, "minimal" to "low"; a
/// tie goes up. None when nothing fits, e.g. "none" on a template that can't switch thinking off.
fn fit_effort(effort: &str, levels: Option<&[String]>) -> Option<String> {
    let Some(levels) = levels else { return Some(effort.to_string()) };
    if levels.iter().any(|l| l == effort) {
        return Some(effort.to_string());
    }
    let rank = |e: &str| EFFORT_RANK.iter().position(|r| *r == e).map(|r| r as i64);
    let want = rank(effort)?;
    levels
        .iter()
        .filter_map(|l| rank(l).map(|r| (r, l)))
        .min_by_key(|(r, _)| ((r - want).abs(), -r))
        .map(|(_, l)| l.clone())
}

/// Tells a local model its thinking is capped at `n` tokens (the server cuts it off there), so it
/// plans for that instead of being stopped mid-thought. Appended to the instructions, so the
/// prefix cache only misses when the effort changes.
fn thinking_budget_note(n: u64) -> String {
    format!(
        "# Thinking budget\nYour thinking is limited to about {n} tokens per response; anything past that is cut off. \
         Keep reasoning short and focused: settle the key question first, skip re-checking what is already clear, \
         and leave room to act. For a long task, think about the next step only, then call a tool or answer; \
         you can think again after each tool result."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_budget_note_names_the_budget() {
        assert!(thinking_budget_note(1024).contains("about 1024 tokens"));
    }

    #[test]
    fn effort_reaches_the_chat_template() {
        assert_eq!(template_kwargs(None, true), None);
        assert_eq!(template_kwargs(Some("none"), false), Some(json!({ "enable_thinking": false })));
        assert_eq!(template_kwargs(Some("xhigh"), true), Some(json!({ "enable_thinking": true, "reasoning_effort": "xhigh" })));
        assert_eq!(template_kwargs(Some("low"), false), None);
    }

    #[test]
    fn effort_fits_the_template() {
        let qwen: Vec<String> = ["none", "low", "medium", "xhigh"].map(String::from).into();
        let fit = |e| fit_effort(e, Some(&qwen));
        assert_eq!(fit("low").as_deref(), Some("low"));
        assert_eq!(fit("high").as_deref(), Some("xhigh"));
        assert_eq!(fit("max").as_deref(), Some("xhigh"));
        assert_eq!(fit("minimal").as_deref(), Some("low"));
        assert_eq!(fit("none").as_deref(), Some("none"));
        assert_eq!(fit_effort("none", Some(&["low".to_string()])), None);
        assert_eq!(fit_effort("high", None).as_deref(), Some("high"));
        assert_eq!(fit_effort("low", Some(&[])), None);
    }

    #[test]
    fn budget_adds_the_cap_and_the_note() {
        let local = Local { template_effort: true, thinking_budgets: [("low".to_string(), 1024)].into(), server: None, web_search: false };
        let mut o = json!({ "instructions": "base", "include": [], "prompt_cache_key": "k" }).as_object().unwrap().clone();
        local.adapt(&mut o, "base", Some("low"), 32_000, None);
        assert_eq!(o["thinking_budget"], json!(1024));
        assert!(o["instructions"].as_str().unwrap().starts_with("base\n\n# Thinking budget"));
        assert!(!o.contains_key("include") && !o.contains_key("prompt_cache_key"));
        let mut o = json!({ "instructions": "base" }).as_object().unwrap().clone();
        local.adapt(&mut o, "base", Some("xhigh"), 32_000, None);
        assert!(!o.contains_key("thinking_budget"));
        assert_eq!(o["instructions"], json!("base"));
    }

    #[test]
    fn cloud_providers_omit_local_chat_template_fields() {
        let anthropic = LocalLlm { host: "https://api.anthropic.com".into(), port: 0, path: "".into(), ..Default::default() };
        let local = Local { template_effort: true, thinking_budgets: [("low".to_string(), 2048)].into(), server: Some(anthropic), web_search: false };
        let mut o = json!({ "model": "claude-sonnet-4-5", "instructions": "base", "reasoning": { "summary": "auto" } }).as_object().unwrap().clone();
        local.adapt(&mut o, "base", Some("low"), 200_000, None);
        assert!(!o.contains_key("chat_template_kwargs"));
        assert_eq!(o["instructions"], json!("base"));
        assert_eq!(o["thinking_budget"], json!(2048));

        let openai = LocalLlm { host: "https://api.openai.com/v1".into(), port: 0, path: "".into(), ..Default::default() };
        let local = Local { template_effort: true, thinking_budgets: [("low".to_string(), 2048)].into(), server: Some(openai), web_search: false };
        let mut o = json!({ "model": "gpt-4o", "instructions": "base", "reasoning": { "summary": "auto" } }).as_object().unwrap().clone();
        local.adapt(&mut o, "base", None, 128_000, None);
        assert!(!o.contains_key("chat_template_kwargs"));
        assert!(!o.contains_key("thinking_budget"));
        assert!(!o.contains_key("reasoning"));
    }

    #[test]
    fn emits_fast_twins_only_for_supported_anthropic_models() {
        use crate::harness::config::ApiFormat;
        use crate::local_llm::Model;

        let sample = || {
            vec![
                Model { id: "claude-opus-4-6".into(), context: Some(200_000) },
                Model { id: "claude-opus-5-5-20261001".into(), context: None },
                Model { id: "claude-fable-5-2".into(), context: None },
                Model { id: "claude-sonnet-4-6".into(), context: None },
                Model { id: "claude-opus-4-5".into(), context: None },
                Model { id: "claude-haiku-4-5".into(), context: None },
            ]
        };

        // Explicit Anthropic format emits `-fast` twins only for fast-mode-capable models.
        let anthropic = LocalLlm { host: "https://api.anthropic.com".into(), format: ApiFormat::Anthropic, ..Default::default() };
        let infos = models_from(&anthropic, "https://api.anthropic.com", sample());
        let specs: Vec<&str> = infos.iter().map(|m| m.spec.as_str()).collect();
        assert_eq!(
            specs,
            [
                "local/claude-opus-4-6",
                "local/claude-opus-4-6-fast",
                "local/claude-opus-5-5-20261001",
                "local/claude-opus-5-5-20261001-fast",
                "local/claude-fable-5-2",
                "local/claude-fable-5-2-fast",
                "local/claude-sonnet-4-6",
                "local/claude-opus-4-5",
                "local/claude-haiku-4-5",
            ]
        );
        let fast = infos.iter().find(|m| m.spec == "local/claude-opus-4-6-fast").unwrap();
        assert_eq!(fast.label, "claude-opus-4-6 (Fast)");
        assert!(fast.detail.contains("2.5x speed"));
        assert!(fast.detail.contains("200k context"));

        // Auto-detected Anthropic (via host or sk-ant- key) emits the same twins.
        let auto_ant = LocalLlm { host: "https://api.anthropic.com".into(), format: ApiFormat::Auto, ..Default::default() };
        let auto_specs: Vec<String> = models_from(&auto_ant, "https://api.anthropic.com", sample()).into_iter().map(|m| m.spec).collect();
        assert!(auto_specs.iter().any(|s| s == "local/claude-opus-4-6-fast"));

        // Does not duplicate `-fast` when the endpoint already lists a `-fast` deployment.
        let already = vec![
            Model { id: "claude-opus-5-5".into(), context: None },
            Model { id: "claude-opus-5-5-fast".into(), context: None },
        ];
        let deduped: Vec<String> = models_from(&anthropic, "https://api.anthropic.com", already).into_iter().map(|m| m.spec).collect();
        assert_eq!(deduped, ["local/claude-opus-5-5", "local/claude-opus-5-5-fast"]);

        // Non-Anthropic providers must NOT emit Anthropic `-fast` twins.
        for cfg in [
            LocalLlm { host: "https://api.openai.com/v1".into(), format: ApiFormat::Auto, ..Default::default() },
            LocalLlm { host: "https://openrouter.ai/api/v1".into(), format: ApiFormat::OpenaiChat, ..Default::default() },
            LocalLlm { host: "https://generativelanguage.googleapis.com".into(), format: ApiFormat::Gemini, ..Default::default() },
        ] {
            let specs: Vec<String> = models_from(&cfg, &cfg.host, sample()).into_iter().map(|m| m.spec).collect();
            assert!(!specs.iter().any(|s| s.ends_with("-fast")), "unexpected -fast twin for {:?}: {specs:?}", cfg.host);
        }
    }

    #[test]
    fn models_from_qualified_prefixes_specs_and_includes_display_name() {
        use crate::local_llm::Model;

        let ep = LocalLlm {
            id: "openrouter".into(),
            name: "My OpenRouter".into(),
            host: "https://openrouter.ai/api/v1".into(),
            enabled: true,
            ..Default::default()
        };
        let listed = vec![Model { id: "qwen/qwen3.8-27b".into(), context: Some(128_000) }];

        let unqualified = models_from_qualified(&ep, "https://openrouter.ai/api/v1", listed.clone(), false);
        assert_eq!(unqualified[0].spec, "local/qwen/qwen3.8-27b");
        assert!(unqualified[0].detail.starts_with("My OpenRouter · "));

        let qualified = models_from_qualified(&ep, "https://openrouter.ai/api/v1", listed, true);
        assert_eq!(qualified[0].spec, "local/@openrouter/qwen/qwen3.8-27b");
        assert_eq!(qualified[0].label, "qwen/qwen3.8-27b");
        assert!(qualified[0].detail.contains("My OpenRouter"));
    }

    #[test]
    fn adapt_strips_endpoint_prefix_and_keeps_openrouter_none_effort() {
        let or = LocalLlm {
            id: "openrouter".into(),
            host: "https://openrouter.ai/api/v1".into(),
            port: 0,
            path: "".into(),
            enabled: true,
            ..Default::default()
        };
        let local = Local { template_effort: true, thinking_budgets: Default::default(), server: Some(or), web_search: false };
        let mut o = json!({
            "model": "@openrouter/qwen/qwen3.8-27b",
            "instructions": "base",
            "reasoning": { "summary": "auto" }
        })
        .as_object()
        .unwrap()
        .clone();
        local.adapt(&mut o, "base", Some("none"), 128_000, None);
        assert_eq!(o["model"], "qwen/qwen3.8-27b");
        assert_eq!(o["reasoning"]["effort"], "none");
    }
}
