//! Jarvis's "Alles lokal" tier (docs/plans/jarvis-desktop.md 2.10, 2.11): the setting
//! `voice.allesLokal`, the conductor's local model, its tools and its own chat history. The
//! state itself is the network lock (`winfer_backend::net_lock`), so the two can't disagree.

use serde_json::{Map, Value, json};
use winfer_backend::harness::config::{Config, LocalLlm};
use winfer_backend::net_lock;
use winfer_core::jarvis_policy::{CapabilityProfile, PaneKind, ToolCall, ToolContext};

/// How to get a local model running; shown where the conductor can't start.
pub const SETUP: &str = "“Alles lokal” needs a model server on this computer or your network, with a model that can call tools:\n\
• Ollama: install from ollama.com, run “ollama pull qwen3:8b”, then set port 11434 in Settings → winfer code → Local models.\n\
• LM Studio: load a tool-calling model, start its local server (Developer tab), set port 1234 there.\n\
Turn “Local models” on there and press Test. Nothing is sent to a cloud model meanwhile.";

/// Added to the conductor's instructions.
pub const CONDUCTOR_NOTE: &str = "Everything runs locally (“Alles lokal”): you are a local model, offline. Only the tools you are offered exist; there is no shell, no web and no cloud agent. Agents you start must be WinferCode (provider winfer) on a local/ model. If something needs more, say so plainly.";

pub fn on() -> bool {
    net_lock::locked()
}

/// Locks or unlocks from the settings' `voice` group, and tells the network lock what it needs.
pub fn apply(voice: Option<&Value>) {
    net_lock::set_conductor_tools(CapabilityProfile::local(false).allow_list());
    if let Some(c) = winfer_core::connect::get() {
        net_lock::allow_peers(c.peers().into_iter().filter_map(|p| p.last_addr).collect());
    }
    net_lock::set_locked(setting(voice));
}

pub fn setting(voice: Option<&Value>) -> bool {
    voice.is_some_and(|v| v["allesLokal"] == true)
}

/// The `local/…` spec the conductor runs on, or why it can't start. `chosen`: the setting
/// `voice.localModel` (empty: the server's first model).
pub fn conductor_model(chosen: &str, server: &LocalLlm) -> Result<String, String> {
    if !server.enabled {
        return Err(SETUP.into());
    }
    let url = winfer_backend::local_llm::base_url(server);
    if !net_lock::allowed(&url) {
        return Err(format!("The model server at {url} isn't on this computer, your network or a paired machine, so “Alles lokal” doesn't use it.\n\n{SETUP}"));
    }
    let chosen = chosen.trim();
    match chosen.strip_prefix("local/") {
        _ if chosen.is_empty() || chosen == "default" => Ok("local".into()),
        Some(id) if !id.is_empty() => Ok(chosen.into()),
        // A bare model id of the server's; a cloud spec would name no model there.
        _ => Ok(format!("local/{chosen}")),
    }
}

pub fn conductor_model_now(chosen: &str) -> Result<String, String> {
    conductor_model(chosen, &Config::load().local)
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
    if (tool.starts_with("computer_") || tool.starts_with("desktop_") || tool == "open_file")
        && ["url", "path", "target"].iter().map(|k| text(k)).any(|v| v.starts_with("http://") || v.starts_with("https://"))
    {
        return Err("everything runs locally: no web pages".into());
    }
    Ok(())
}

pub const HIDDEN_PANE: &str = "That pane belongs to “Alles lokal”: what's in it stays on local models. The user can open it.";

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
    const ON: &[&str] = &["alles lokal", "alles lokal an", "alles lokal einschalten", "schalte alles lokal ein", "bleib lokal", "ab jetzt alles lokal", "go local", "go fully local", "everything local", "turn on everything local", "switch to everything local"];
    const OFF: &[&str] = &["alles lokal aus", "alles lokal ausschalten", "schalte alles lokal aus", "lokal aus", "wieder in die cloud", "leave local mode", "turn off everything local", "everything local off", "go back to the cloud"];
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
        server.host = "api.openai.com".into();
        assert!(conductor_model("", &server).is_err());
        server.host = "192.168.1.20".into();
        assert!(conductor_model("", &server).is_ok());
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
        assert!(admits("spawn_agent", &json!({ "provider": "winfer", "model": "local/x", "workspace": "box/api" }), &[]).is_err());
        assert!(admits("send_to_pane", &json!({}), &[true]).is_ok());
        assert!(admits("send_to_pane", &json!({}), &[false]).is_err());
        assert!(admits("send_to_pane", &json!({}), &[]).is_err());
        assert!(admits("open_file", &json!({ "path": "https://example.com" }), &[]).is_err());
        let listed = CapabilityProfile::local(false).allow_list().join(",");
        for (tool, offered) in [("ask_user", true), ("memory_search", true), ("calendar_events", true), ("calendar_create_event", false), ("bg", false), ("run_with_secrets", false)] {
            assert_eq!(net_lock::listed(&listed, tool), offered, "{tool}");
        }
    }
}
