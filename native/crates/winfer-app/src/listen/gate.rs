//! Acting is stricter than answering (plan 2.6): a turn Jarvis took up without his name and
//! outside the follow-up window may only answer and read. Enforced in the app on every tool call
//! of Home's conductor, and on what its own session asks to run, by `jarvis_policy`'s classifier.

use serde_json::{Value, json};
use winfer_core::jarvis_policy::{ActionClass, Effect, ProposedAction, ToolCall, ToolContext, classify};

/// Ways of answering that the classifier counts as moving around winfer.
const ANSWERS: &[&str] = &["notify_user", "end_voice_mode", "end_conversation", "visualize", "show_html", "show_image"];
/// Whether they only read depends on arguments a permission question doesn't carry.
const BY_ARGUMENT: &[&str] = &["bg", "watch", "run_in_background", "update_app", "update_machines", "install_winfer_os", "cloud_servers", "browser_tabs", "remind"];

/// What the conductor's model is told along with such a request.
pub const NOTE: &str = "[winfer] Overheard while listening continuously, without your name and not as a follow-up. Only answer it or look things up. Run nothing that changes anything; if that's what is asked, ask the user to say it again starting with your name.";

/// Whether a request that may only answer may call winfer's tool `tool`.
pub fn allows(tool: &str, args: &Value) -> bool {
    // winfer's own listing of its tools, not something the model does.
    if tool == "__plugin_tools" || ANSWERS.contains(&tool) {
        return true;
    }
    let a = classify(&ProposedAction::Tool(ToolCall { name: tool.to_string(), args: args.clone(), context: ToolContext::default() }));
    a.class == ActionClass::Safe && a.effect == Effect::Read
}

/// Why `tool` was refused, for the model.
pub fn refusal(tool: &str) -> String {
    format!("Not done: {tool} changes something, and this request was overheard without your name. Ask the user to address you (\"Jarvis, …\") if they want it done.")
}

/// A permission question of the conductor's own session (its shell, file edits, MCP tools) during
/// such a turn. Only winfer's read-only tools pass; those that reach the app are checked again
/// with their arguments by [`allows`].
pub fn approves(asked: &str) -> bool {
    match asked.split_once(" · ") {
        Some(("winfer" | "winfer-browser", tool)) => !BY_ARGUMENT.contains(&tool) && allows(tool, &json!({})),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_stays_out_of_the_transcript() {
        let sent = format!("User (via voice): zeig mir die Tasks\n\n{NOTE}");
        assert_eq!(winfer_core::code::state::without_note(sent), "User (via voice): zeig mir die Tasks");
    }

    #[test]
    fn reading_and_answering_pass() {
        for tool in ["__plugin_tools", "list_panes", "read_pane", "list_tasks", "list_workspaces", "list_models", "usage_status", "list_reviews", "memory_search", "browser_snapshot", "notify_user", "end_voice_mode", "show_html"] {
            assert!(allows(tool, &json!({})), "{tool}");
        }
        assert!(allows("update_app", &json!({ "action": "check" })));
        assert!(allows("bg", &json!({ "action": "list" })));
    }

    #[test]
    fn nothing_that_changes_anything_passes() {
        for tool in ["start_task", "task_say", "close_task", "update_task", "send_to_pane", "broadcast", "spawn_agent", "spawn_panes", "spawn_remote_agent", "close_pane", "merge_worktree", "discard_worktree", "approve_agent", "answer_agent", "interrupt_agent", "interrupt_all", "open_url", "open_file", "focus_pane", "switch_workspace", "set_theme", "create_workspace", "remind", "run_with_secrets", "fill_secret_in_browser", "push_sign_in", "push_git_login", "pair_machine", "link_machine", "update_server", "remote_pane_action", "review_action", "memory_save", "memory_forget", "browser_click", "browser_type", "browser_navigate", "ask_user", "something_new"] {
            assert!(!allows(tool, &json!({ "confirmed": true })), "{tool}");
        }
        assert!(!allows("update_app", &json!({ "action": "install" })));
        assert!(!allows("update_machines", &json!({ "action": "install" })) && allows("update_machines", &json!({ "action": "check" })));
        assert!(!allows("install_winfer_os", &json!({ "action": "install" })) && allows("install_winfer_os", &json!({ "action": "status" })));
        for action in ["create", "set_up", "delete"] {
            assert!(!allows("cloud_servers", &json!({ "action": action })), "{action}");
        }
        assert!(allows("cloud_servers", &json!({ "action": "list" })) && !approves("winfer · cloud_servers"));
        assert!(!allows("bg", &json!({ "action": "start", "cmd": "rm -rf build" })));
        assert!(!allows("watch", &json!({ "cmd": "make deploy" })));
        assert!(refusal("start_task").contains("Jarvis"));
    }

    #[test]
    fn the_session_s_own_tools_are_refused() {
        for asked in ["winfer · list_panes", "winfer-browser · browser_snapshot", "winfer · visualize"] {
            assert!(approves(asked), "{asked}");
        }
        for asked in ["Bash", "Run", "Edit", "Write", "bash", "WebFetch", "winfer · send_to_pane", "winfer · bg", "winfer · watch", "winfer · run_with_secrets", "winfer-browser · browser_click", "other · list_things", ""] {
            assert!(!approves(asked), "{asked}");
        }
    }
}
