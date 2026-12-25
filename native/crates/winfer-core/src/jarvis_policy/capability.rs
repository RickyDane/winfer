//! Which tools Jarvis is offered at all, per tier (plan 2.11): on "Local only" the conductor is
//! a weaker local model, so input control, shell, web, cloud agents and the destructive winfer
//! tools aren't offered. Enforced in code: tools not offered are left out of the tool list and
//! refused if called anyway.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::action::{ComputerAction, ComputerKind, PaneKind, ToolCall};

/// The conductor's tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Cloud,
    /// "Local only".
    Local,
}

/// The tier plus what the local model can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityProfile {
    pub tier: Tier,
    /// The local model understands images (then `computer_screenshot` stays).
    #[serde(default)]
    pub local_vision: bool,
}

impl Default for CapabilityProfile {
    fn default() -> Self {
        Self::cloud()
    }
}

/// What stays on "Local only" (2.11, left column).
const LOCAL_TOOLS: &[&str] = &[
    // asking the user
    "ask_user",
    // answering, speaking, ending
    "end_voice_mode",
    "end_conversation",
    "speak",
    // status
    "list_workspaces",
    "list_panes",
    "read_pane",
    "list_tasks",
    "list_reviews",
    "list_machines",
    "list_remote_panes",
    "usage_status",
    "machine_usage",
    "show_progress",
    "show_history",
    "review_work",
    "show_changes",
    // winfer navigation, showing files
    "focus_pane",
    "focus_attention",
    "zoom_pane",
    "archive_pane",
    "show_archive",
    "show_overview",
    "set_layout",
    "equalize_panes",
    "switch_workspace",
    "toggle_sidebar",
    "toggle_browser",
    "show_side_panel",
    "open_settings",
    "show_shortcuts",
    "set_theme",
    "open_file",
    "open_in_editor",
    "notify_user",
    // desktop
    "desktop_show",
    "desktop_diagram",
    "desktop_person",
    "desktop_list",
    "desktop_close",
    "desktop_move",
    "desktop_draw",
    "computer_active_window",
    "computer_apps",
    "computer_open_app",
    "computer_focus",
    "computer_ui_tree",
    "computer_screen_text",
    // what the user worked on, as observed on this computer
    "observation_recent",
    // what was transcribed on this computer, and starting or stopping it
    "transcripts",
    "transcribe",
    // reminders
    "remind",
    // agents with a local model only; answering their questions with the user's words
    "spawn_agent",
    "spawn_panes",
    "send_to_pane",
];

/// Calendar verbs that only read.
const CALENDAR_READS: &[&str] = &["list", "read", "get", "search", "events", "today", "next", "show"];

/// The providers that run on the model server configured in winfer (Settings → winfer code →
/// Local models): WinferCode only. Other agents' own local models aren't that server, and their
/// network isn't winfer's to hold.
const LOCAL_PROVIDERS: &[&str] = &["winfer", "winfercode"];

/// A WinferCode spec on the configured server: `local` (its first model) or `local/<id>`.
fn is_local_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m == "local" || m.strip_prefix("local/").is_some_and(|id| !id.is_empty())
}

impl CapabilityProfile {
    pub fn cloud() -> Self {
        Self { tier: Tier::Cloud, local_vision: false }
    }

    pub fn local(vision: bool) -> Self {
        Self { tier: Tier::Local, local_vision: vision }
    }

    /// Whether the tool is offered at all.
    pub fn offers(&self, tool: &str) -> bool {
        match self.tier {
            Tier::Cloud => true,
            Tier::Local => {
                LOCAL_TOOLS.contains(&tool)
                    || tool == "computer_screenshot" && self.local_vision
                    || tool.starts_with("memory_")
                    || tool.strip_prefix("calendar_").is_some_and(|rest| {
                        let verb = rest.split('_').next().unwrap_or_default();
                        CALENDAR_READS.contains(&verb)
                    })
            }
        }
    }

    /// The local tier's tools as names and `prefix*` entries, for processes that filter their
    /// own tool lists (winfer's MCP server).
    pub fn allow_list(&self) -> Vec<String> {
        let mut list: Vec<String> = LOCAL_TOOLS.iter().map(|t| t.to_string()).collect();
        list.push("memory_*".into());
        list.extend(CALENDAR_READS.iter().flat_map(|v| [format!("calendar_{v}"), format!("calendar_{v}_*")]));
        if self.local_vision {
            list.push("computer_screenshot".into());
        }
        list
    }

    /// Keeps the offered tools of a tool list (`{"name": …}` objects, as voice and MCP use).
    pub fn retain_offered(&self, tools: &mut Vec<Value>) {
        tools.retain(|t| t.get("name").and_then(Value::as_str).is_some_and(|n| self.offers(n)));
    }

    /// Checks a call's arguments against the tier: on "Local only" agents only with a local
    /// model, no shells, messages only to agent panes.
    pub fn admits(&self, call: &ToolCall) -> Result<(), String> {
        if !self.offers(&call.name) {
            return Err(format!("{} isn't available when everything runs locally", call.name));
        }
        if self.tier == Tier::Cloud {
            return Ok(());
        }
        let s = |k: &str| call.args.get(k).and_then(Value::as_str).unwrap_or_default();
        match call.name.as_str() {
            "spawn_agent" => {
                let provider = s("provider").to_ascii_lowercase();
                if !LOCAL_PROVIDERS.contains(&provider.as_str()) || !is_local_model(s("model")) {
                    return Err("everything runs locally: agents only as winfer with a local/ model".into());
                }
            }
            "spawn_panes" => {
                let counts = call.args.get("counts").and_then(Value::as_object);
                let total = call.args.get("total").and_then(Value::as_u64).unwrap_or(0);
                let providers_ok = counts.is_some_and(|c| c.iter().all(|(p, n)| n.as_u64() == Some(0) || LOCAL_PROVIDERS.contains(&p.to_ascii_lowercase().as_str())));
                if (counts.is_none() && total > 0) || !providers_ok || !is_local_model(s("model")) {
                    return Err("everything runs locally: agents only with a local model".into());
                }
            }
            "send_to_pane" if call.context.panes.is_empty() || call.context.panes.iter().any(|k| *k != PaneKind::Agent) => {
                return Err("everything runs locally: no typing into shells".into());
            }
            _ => {}
        }
        Ok(())
    }

    /// The same for `computer_*` actions: on "Local only" no input and no opening web pages.
    pub fn admits_computer(&self, action: &ComputerAction) -> Result<(), String> {
        let name = action.kind.tool_name();
        if !self.offers(name) {
            return Err(format!("{name} isn't available when everything runs locally"));
        }
        if self.tier == Tier::Local
            && action.kind == ComputerKind::Open
            && let Some(url) = action.target.url.as_deref()
            && !url.trim_start().to_ascii_lowercase().starts_with("file:")
        {
            return Err("everything runs locally: no opening web pages".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::action::{Target, ToolContext};
    use super::*;
    use serde_json::json;

    #[test]
    fn local_tier_offers_only_the_left_column() {
        let local = CapabilityProfile::local(false);
        let offered = [
            "end_voice_mode",
            "list_panes",
            "read_pane",
            "usage_status",
            "focus_pane",
            "open_file",
            "desktop_show",
            "desktop_diagram",
            "desktop_person",
            "desktop_draw",
            "computer_active_window",
            "computer_apps",
            "computer_open_app",
            "computer_focus",
            "computer_ui_tree",
            "computer_screen_text",
            "observation_recent",
            "memory_search",
            "memory_remember",
            "remind",
            "calendar_list_events",
            "calendar_events",
            "spawn_agent",
            "send_to_pane",
        ];
        let not_offered = [
            "computer_click",
            "computer_type",
            "computer_key",
            "computer_scroll",
            "computer_drag",
            "computer_action",
            "computer_screenshot",
            "run_in_background",
            "bg",
            "run_with_secrets",
            "watch",
            "write_file",
            "web_search",
            "open_url",
            "use_browser",
            "browser_click",
            "spawn_remote_agent",
            "orchestrate",
            "change_model",
            "merge_worktree",
            "discard_worktree",
            "close_all_panes",
            "interrupt_all",
            "update_app",
            "calendar_create_event",
            "calendar_delete",
            "frobnicate",
        ];
        for t in offered {
            assert!(local.offers(t), "{t}");
            assert!(CapabilityProfile::cloud().offers(t));
        }
        for t in not_offered {
            assert!(!local.offers(t), "{t}");
            assert!(CapabilityProfile::cloud().offers(t));
        }
        assert!(CapabilityProfile::local(true).offers("computer_screenshot"));
        let mut tools = vec![json!({ "name": "focus_pane" }), json!({ "name": "open_url" }), json!({})];
        local.retain_offered(&mut tools);
        assert_eq!(tools, [json!({ "name": "focus_pane" })]);
    }

    #[test]
    fn local_tier_restricts_arguments() {
        let local = CapabilityProfile::local(false);
        let call = |name: &str, args: Value, panes: Vec<PaneKind>| ToolCall { name: name.into(), args, context: ToolContext { panes, ..Default::default() } };
        let cases = [
            (call("spawn_agent", json!({ "provider": "winfer", "model": "local/qwen3:14b" }), vec![]), true),
            (call("spawn_agent", json!({ "provider": "winfer", "model": "claude/opus" }), vec![]), false),
            (call("spawn_agent", json!({ "provider": "winfer" }), vec![]), false),
            // WinferCode only knows `local/`.
            (call("spawn_agent", json!({ "provider": "winfer", "model": "ollama/qwen3:14b" }), vec![]), false),
            (call("spawn_agent", json!({ "provider": "opencode", "model": "ollama/qwen3:14b" }), vec![]), false),
            (call("spawn_agent", json!({ "provider": "claude", "model": "ollama/x" }), vec![]), false),
            (call("spawn_agent", json!({ "provider": "shell" }), vec![]), false),
            (call("spawn_panes", json!({ "counts": { "winfer": 2 }, "model": "local/x" }), vec![]), true),
            (call("spawn_panes", json!({ "counts": { "winfer": 1, "codex": 1 }, "model": "local/x" }), vec![]), false),
            (call("spawn_panes", json!({ "total": 2, "model": "local/x" }), vec![]), false),
            (call("send_to_pane", json!({ "pane": "2", "text": "yes, use option 2" }), vec![PaneKind::Agent]), true),
            (call("send_to_pane", json!({ "pane": "2", "text": "ls" }), vec![PaneKind::Shell]), false),
            (call("send_to_pane", json!({ "pane": "2", "text": "ls" }), vec![]), false),
            (call("open_url", json!({ "url": "https://x" }), vec![]), false),
        ];
        for (c, ok) in cases {
            assert_eq!(local.admits(&c).is_ok(), ok, "{c:?}");
            assert!(CapabilityProfile::cloud().admits(&c).is_ok());
        }
        let open = |url: &str| ComputerAction { kind: ComputerKind::Open, target: Target { url: Some(url.into()), ..Default::default() }, intent: String::new(), text: None, args: serde_json::Value::Null };
        assert!(local.admits_computer(&open("https://example.com")).is_err());
        assert!(local.admits_computer(&open("file:///Users/me/a.html")).is_ok());
        let click = ComputerAction { kind: ComputerKind::Click, target: Target::default(), intent: String::new(), text: None, args: serde_json::Value::Null };
        assert!(local.admits_computer(&click).is_err());
        assert!(CapabilityProfile::cloud().admits_computer(&click).is_ok());
    }
}
