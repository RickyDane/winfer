//! Jarvis's "Local only" tier (docs/plans/jarvis-desktop.md 2.10, 2.11): the setting
//! `voice.allesLokal`, the conductor's local model, its tools and its own chat history. The
//! state itself is the network lock (`winfer_backend::net_lock`), so the two can't disagree.

use serde_json::{Map, Value, json};
use winfer_backend::harness::config::{Config, LocalLlm};
use winfer_backend::net_lock;
use winfer_core::jarvis_policy::{CapabilityProfile, PaneKind, ToolCall, ToolContext};

/// How to get a local model running; shown where the conductor can't start.
pub const SETUP: &str = "“Local only” needs a local model server (LM Studio, oMLX, Ollama, vLLM, llama.cpp, …), on this computer or one you reach over your network or Tailscale, with a model that can call tools. Turn on Settings → WinferCode → Custom APIs, enter its address there and press Test. Nothing is sent to a cloud model meanwhile.";

/// Added to the conductor's instructions.
pub const CONDUCTOR_NOTE: &str = "Everything runs locally (“Local only”): you are a local model, offline. Only the tools you are offered exist; there is no shell, no web and no cloud agent. Agents you start must be WinferCode (provider winfer) on a local/ model. If something needs more, say so plainly.";

pub fn on() -> bool {
    net_lock::locked()
}

/// Locks or unlocks from the settings' `voice` group, and tells the network lock what it needs.
pub fn apply(voice: Option<&Value>) {
    net_lock::set_conductor_tools(CapabilityProfile::local(false).allow_list());
    net_lock::set_locked(setting(voice));
}

pub fn setting(voice: Option<&Value>) -> bool {
    voice.is_some_and(|v| v["allesLokal"] == true)
}

/// The `local/…` spec the conductor runs on, or why it can't start. `chosen`: the setting
/// `voice.localModel` (empty: the server's first model).
#[cfg_attr(not(test), allow(dead_code))]
pub fn conductor_model(chosen: &str, server: &LocalLlm) -> Result<String, String> {
    if !server.enabled {
        return Err(SETUP.into());
    }
    let chosen = chosen.trim();
    match chosen.strip_prefix("local/") {
        _ if chosen.is_empty() || chosen == "default" => Ok("local".into()),
        Some(id) if !id.is_empty() => Ok(chosen.into()),
        // A bare model id of the server's; a cloud spec would name no model there.
        _ => Ok(format!("local/{chosen}")),
    }
}

/// Enabled non-cloud (local/LAN) API endpoints that "Local only" may talk to.
pub fn local_only_servers() -> Vec<LocalLlm> {
    Config::load()
        .enabled_local_apis()
        .into_iter()
        .filter(|a| !winfer_backend::local_llm::is_cloud_provider(a))
        .collect()
}

/// The `local/…` spec the conductor runs on across multiple configured endpoints.
pub fn conductor_model_for_apis(chosen: &str, apis: &[LocalLlm]) -> Result<String, String> {
    let local_apis: Vec<&LocalLlm> = apis
        .iter()
        .filter(|a| a.enabled && !winfer_backend::local_llm::is_cloud_provider(a))
        .collect();
    let Some(first) = local_apis.first() else {
        return Err(SETUP.into());
    };
    let chosen = chosen.trim();
    let total_enabled = apis.iter().filter(|a| a.enabled).count();
    if chosen.is_empty() || chosen == "default" {
        if total_enabled > 1 && !first.id.is_empty() {
            return Ok(format!("local/@{}/", first.id));
        }
        return Ok("local".into());
    }
    if let Some(rest) = chosen.strip_prefix("local/") {
        if rest.is_empty() {
            return Ok("local".into());
        }
        if let (Some(ep), _) = winfer_backend::local_llm::split_endpoint_model(chosen) {
            if !local_apis.iter().any(|a| a.id.eq_ignore_ascii_case(ep)) {
                return Err(format!("Endpoint “{ep}” is a cloud API or disabled; “Local only” only uses local/LAN servers."));
            }
        }
        return Ok(chosen.into());
    }
    Ok(format!("local/{chosen}"))
}

/// Whether the "Local only" conductor may switch to `spec`: a model on the user's own servers.
pub fn conductor_may_use(spec: &str, apis: &[LocalLlm]) -> bool {
    conductor_model_for_apis(spec, apis).is_ok_and(|m| m == spec)
}

pub fn conductor_model_now(chosen: &str) -> Result<String, String> {
    conductor_model_for_apis(chosen, &Config::load().enabled_local_apis())
}

/// Where Home keeps the conductor's chat to resume: the local one apart from the cloud one, so
/// nothing said locally is ever sent to a cloud model.
pub fn session_key(local: bool) -> &'static str {
    if local { "conductorSessionLocal" } else { "conductorSession" }
}

pub fn saved_session(rest: &Map<String, Value>, local: bool) -> Option<String> {
    rest.get("home").and_then(|h| h[session_key(local)].as_str()).filter(|v| !v.is_empty()).map(str::to_string)
}

pub fn set_session(rest: &mut Map<String, Value>, local: bool, session: Option<&str>) {
    let entry = rest.entry("home".to_string()).or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    let Some(home) = entry.as_object_mut() else { return };
    match session {
        Some(s) => home.insert(session_key(local).into(), json!(s)),
        None => home.remove(session_key(local)),
    };
}

/// Whether the local conductor may make this call. `panes`: for each pane it writes to, whether
/// it runs an agent on a local model.
pub fn admits(tool: &str, args: &Value, panes: &[bool]) -> Result<(), String> {
    let profile = CapabilityProfile::local(false);
    // The app's own plumbing, not tools of the model's.
    if tool.starts_with("__") {
        return Ok(());
    }
    if tool == "send_to_pane" && (panes.is_empty() || panes.contains(&false)) {
        return Err("everything runs locally: messages only to agents on a local model".into());
    }
    let context = ToolContext { panes: panes.iter().map(|_| PaneKind::Agent).collect(), ..Default::default() };
    profile.admits(&ToolCall { name: tool.into(), args: args.clone(), context })?;
    let text = |k: &str| args[k].as_str().unwrap_or_default().trim().to_ascii_lowercase();
    if matches!(tool, "spawn_agent" | "spawn_panes") && text("workspace").contains(['/', ':']) {
        return Err("everything runs locally: agents only on this computer".into());
    }
    // Opening a program is fine, opening a web page isn't.
    let is_http = |s: &str| {
        let s = s.trim().to_ascii_lowercase();
        s.starts_with("http://") || s.starts_with("https://")
    };
    let spec_has_http = args["spec"].as_str().is_some_and(is_http)
        || ["url", "path"].iter().any(|k| args["spec"][k].as_str().is_some_and(is_http));
    if (tool.starts_with("computer_") || tool.starts_with("desktop_") || tool == "open_file")
        && (text("kind") == "web"
            || ["url", "path", "target"].iter().map(|k| text(k)).any(|v| is_http(&v))
            || spec_has_http)
    {
        return Err("everything runs locally: no web pages".into());
    }
    Ok(())
}

pub const HIDDEN_PANE: &str = "That pane belongs to “Local only”: what's in it stays on local models. The user can open it.";

/// Whether a caller may use `tool` on a pane. `caller_local`: the local conductor or a
/// local-only agent; `target_local`: the pane's `local_only`.
pub fn pane_visible(tool: &str, caller_local: bool, target_local: bool) -> Result<(), String> {
    // What reads a pane, or leads to hearing from it.
    let reads = matches!(tool, "read_pane" | "send_to_pane" | "answer_agent" | "pane_action" | "show_changes");
    if reads && target_local && !caller_local { Err(HIDDEN_PANE.into()) } else { Ok(()) }
}

/// What a local-only agent may not do: hand what it knows to a cloud model. `target_local`:
/// the pane it writes to, `None` when there is none here.
pub fn local_agent_admits(tool: &str, args: &Value, target_local: Option<bool>) -> Result<(), String> {
    match tool {
        "spawn_agent" | "spawn_panes" => admits(tool, args, &[]),
        "send_to_pane" | "answer_agent" if target_local != Some(true) => Err("This is a local-only agent: messages only to other local-only panes.".into()),
        "broadcast" | "spawn_remote_agent" | "review_action" => Err(format!("This is a local-only agent: {tool} could pass its work to a cloud model.")),
        _ => Ok(()),
    }
}

/// A spoken command switching the tier, if that's all `text` says.
pub fn command(text: &str) -> Option<bool> {
    const ON: &[&str] = &["alles lokal", "alles lokal an", "alles lokal einschalten", "schalte alles lokal ein", "bleib lokal", "ab jetzt alles lokal", "go local", "go fully local", "local only", "local only on", "turn on local only", "everything local", "turn on everything local", "switch to everything local"];
    const OFF: &[&str] = &["alles lokal aus", "alles lokal ausschalten", "schalte alles lokal aus", "lokal aus", "wieder in die cloud", "leave local mode", "local only off", "turn off local only", "turn off everything local", "everything local off", "go back to the cloud"];
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !["bitte", "please", "hey", "okay", "ok", "jarvis"].contains(w))
        .map(str::to_string)
        .collect();
    let said = words.join(" ");
    [(ON, true), (OFF, false)].into_iter().find(|(list, _)| list.contains(&said.as_str())).map(|(_, on)| on)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_switches_the_tier() {
        assert!(setting(Some(&json!({ "allesLokal": true }))));
        assert!(!setting(Some(&json!({ "allesLokal": "yes" }))));
        assert!(!setting(None));
    }

    #[test]
    fn spoken_switches_are_whole_utterances() {
        assert_eq!(command("Hey Jarvis, alles lokal bitte."), Some(true));
        assert_eq!(command("Go local"), Some(true));
        assert_eq!(command("Local only"), Some(true));
        assert_eq!(command("turn off local only"), Some(false));
        assert_eq!(command("Alles lokal aus"), Some(false));
        assert_eq!(command("go back to the cloud"), Some(false));
        assert_eq!(command("ist alles lokal gespeichert?"), None);
        assert_eq!(command("run the local tests"), None);
    }

    #[test]
    fn the_conductor_needs_a_local_server_and_model() {
        let mut server = LocalLlm { enabled: false, ..Default::default() };
        assert!(conductor_model("", &server).is_err());
        server.enabled = true;
        assert_eq!(conductor_model("", &server).unwrap(), "local");
        assert_eq!(conductor_model("local/qwen3:8b", &server).unwrap(), "local/qwen3:8b");
        // Never a cloud backend, whatever was typed.
        assert_eq!(conductor_model("claude/opus", &server).unwrap(), "local/claude/opus");
        // Wherever the configured server is.
        server.host = "100.101.1.2".into();
        assert!(conductor_model("", &server).is_ok());

        // Multi-endpoint: ignores cloud endpoints and picks local/LAN server.
        let cloud = LocalLlm { id: "openrouter".into(), enabled: true, host: "https://openrouter.ai/api/v1".into(), port: 0, path: "".into(), ..Default::default() };
        let lan = LocalLlm { id: "studio".into(), enabled: true, host: "100.101.1.2".into(), port: 8000, path: "/v1".into(), ..Default::default() };
        assert!(conductor_model_for_apis("", &[cloud.clone()]).is_err());
        assert_eq!(conductor_model_for_apis("", &[cloud.clone(), lan.clone()]).unwrap(), "local/@studio/");
        assert!(conductor_model_for_apis("local/@openrouter/qwen", &[cloud.clone(), lan.clone()]).is_err());
        let apis = [cloud, lan];
        assert_eq!(conductor_model_for_apis("local/@studio/qwen", &apis).unwrap(), "local/@studio/qwen");
        let may = ["local/@studio/qwen", "local/@openrouter/qwen", "claude/opus"].map(|m| conductor_may_use(m, &apis));
        assert_eq!(may, [true, false, false]);
    }

    #[test]
    fn local_and_cloud_history_are_apart() {
        let mut rest = Map::new();
        set_session(&mut rest, false, Some("cloud-1"));
        assert_eq!(saved_session(&rest, true), None);
        set_session(&mut rest, true, Some("local-1"));
        assert_eq!(saved_session(&rest, false).as_deref(), Some("cloud-1"));
        assert_eq!(saved_session(&rest, true).as_deref(), Some("local-1"));
        set_session(&mut rest, false, None);
        assert_eq!(saved_session(&rest, false), None);
        assert_eq!(saved_session(&rest, true).as_deref(), Some("local-1"));
    }

    #[test]
    fn cloud_callers_dont_reach_local_only_panes() {
        for tool in ["read_pane", "send_to_pane", "answer_agent", "pane_action"] {
            assert!(pane_visible(tool, false, true).is_err(), "{tool}");
            assert!(pane_visible(tool, true, true).is_ok(), "{tool}");
            assert!(pane_visible(tool, false, false).is_ok(), "{tool}");
        }
        assert!(pane_visible("focus_pane", false, true).is_ok());
    }

    #[test]
    fn a_local_only_agent_stays_among_local_ones() {
        let local = json!({ "provider": "winfer", "model": "local/x" });
        assert!(local_agent_admits("spawn_agent", &local, None).is_ok());
        assert!(local_agent_admits("spawn_agent", &json!({ "provider": "claude" }), None).is_err());
        assert!(local_agent_admits("send_to_pane", &json!({}), Some(true)).is_ok());
        for target in [Some(false), None] {
            assert!(local_agent_admits("send_to_pane", &json!({}), target).is_err());
        }
        for tool in ["broadcast", "spawn_remote_agent", "review_action"] {
            assert!(local_agent_admits(tool, &json!({}), None).is_err(), "{tool}");
        }
        assert!(local_agent_admits("list_panes", &json!({}), None).is_ok());
    }

    #[test]
    fn the_local_conductor_gets_only_local_tools() {
        assert!(admits("list_panes", &json!({}), &[]).is_ok());
        assert!(admits("__browser_gate", &json!({}), &[]).is_ok());
        for tool in ["open_url", "run_with_secrets", "bg", "watch", "start_task", "computer_click", "merge_worktree"] {
            assert!(admits(tool, &json!({}), &[]).is_err(), "{tool}");
        }
        let agent = json!({ "provider": "winfer", "model": "local/qwen3:8b" });
        assert!(admits("spawn_agent", &agent, &[]).is_ok());
        assert!(admits("spawn_agent", &json!({ "provider": "winfer", "model": "ollama/x" }), &[]).is_err());
        // Another tool's own local models aren't the configured server.
        assert!(admits("spawn_agent", &json!({ "provider": "opencode", "model": "ollama/x" }), &[]).is_err());
        assert!(admits("spawn_agent", &json!({ "provider": "winfer", "model": "local/x", "workspace": "box/api" }), &[]).is_err());
        assert!(admits("send_to_pane", &json!({}), &[true]).is_ok());
        assert!(admits("send_to_pane", &json!({}), &[false]).is_err());
        assert!(admits("send_to_pane", &json!({}), &[]).is_err());
        assert!(admits("open_file", &json!({ "path": "https://example.com" }), &[]).is_err());
        assert!(admits("desktop_show", &json!({ "kind": "web", "spec": { "url": "https://fast.com" } }), &[]).is_err());
        assert!(admits("desktop_show", &json!({ "kind": "image", "spec": { "url": "https://example.com/a.png" } }), &[]).is_err());
        assert!(admits("desktop_show", &json!({ "kind": "text", "spec": { "text": "local note" } }), &[]).is_ok());
        assert!(admits("desktop_diagram", &json!({ "kind": "flowchart", "spec": { "nodes": [{ "id": "a" }] } }), &[]).is_ok());
        // A person explainer works offline too: it only skips the portrait.
        assert!(admits("desktop_person", &json!({ "name": "Marie Curie", "timeline": { "events": [{ "date": "1867", "title": "Born" }] } }), &[]).is_ok());
        assert!(admits("desktop_close", &json!({ "stale": true }), &[]).is_ok());
        let listed = CapabilityProfile::local(false).allow_list().join(",");
        for (tool, offered) in [("ask_user", true), ("memory_search", true), ("calendar_events", true), ("calendar_create_event", false), ("bg", false), ("run_with_secrets", false)] {
            assert_eq!(net_lock::listed(&listed, tool), offered, "{tool}");
        }
    }
}
