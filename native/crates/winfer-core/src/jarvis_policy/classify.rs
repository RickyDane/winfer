//! The classifier: which [`ActionClass`] a proposed action falls into (plan 4.1). The target
//! (button label, app, page) and the declared intent both count; the stricter wins, and in doubt
//! it asks.

use serde_json::Value;

use super::action::{ComputerAction, ComputerKind, PaneKind, ProposedAction, Target, ToolCall};
use super::class::{ActionClass, Assessment, Effect};
use super::domain::{host_matches, parse_url};
use super::shell::classify_shell;
use super::text::{fold, text_class, words};

use ActionClass as A;
use Effect::{Change, Navigate, Read};

/// Classifies a proposed action. Pure: blocking, capabilities and confirmations are
/// [`super::Policy`]'s job.
pub fn classify(action: &ProposedAction) -> Assessment {
    match action {
        ProposedAction::Tool(t) => classify_tool(t),
        ProposedAction::Computer(c) => classify_computer(c),
    }
}

/// Whether a tool's result is untrusted content (screen, pages, agent output, calendar, mail):
/// a turn that read it is tainted (plan 4.4).
pub fn reads_untrusted(tool: &str) -> bool {
    matches!(
        tool,
        "computer_active_window"
            | "computer_screenshot"
            | "computer_ui_tree"
            | "computer_screen_text"
            | "computer_apps"
            | "desktop_marked_picture"
            | "read_pane"
            | "list_panes"
            | "list_remote_panes"
            | "list_reviews"
            | "read_chat"
            | "orchestrate"
            | "browser_snapshot"
            | "browser_find"
            | "browser_take_screenshot"
            | "browser_console_messages"
            | "browser_network_requests"
            | "browser_network_request"
            | "browser_evaluate"
            | "browser_run_code_unsafe"
            | "browser_tabs"
            | "memory_search"
            | "memory_list"
            | "memory_recall"
            | "memory_get"
            | "transcripts"
    ) || ["web_", "calendar_", "mail_", "observation_"].iter().any(|p| tool.starts_with(p))
}

/// Read-only winfer tools.
const READ_TOOLS: &[&str] = &[
    "list_panes",
    "read_pane",
    "usage_status",
    "list_workspaces",
    "list_machines",
    "list_remote_panes",
    "list_reviews",
    "list_chats",
    "read_chat",
    "list_secrets",
    "list_sign_ins",
    "machine_usage",
    "list_tasks",
    "browser_snapshot",
    "browser_find",
    "browser_take_screenshot",
    "browser_console_messages",
    "browser_network_requests",
    "browser_network_request",
    "browser_wait_for",
    "computer_active_window",
    "computer_screenshot",
    "computer_ui_tree",
    "computer_screen_text",
    "computer_apps",
    "calendar_events",
    "observation_recent",
    "transcripts",
];

/// Tools that only move around winfer or show things.
const NAVIGATE_TOOLS: &[&str] = &[
    "focus_pane",
    "focus_attention",
    "zoom_pane",
    "archive_pane",
    "show_archive",
    "show_overview",
    "set_layout",
    "equalize_panes",
    "switch_workspace",
    "show_progress",
    "show_history",
    "review_work",
    "show_changes",
    "open_in_editor",
    "toggle_sidebar",
    "toggle_browser",
    "show_side_panel",
    "browser_close_tab",
    "pick_element",
    "set_theme",
    "open_settings",
    "show_shortcuts",
    "open_file",
    "notify_user",
    "end_conversation",
    "end_voice_mode",
    "use_browser",
    "create_workspace",
    "browser_navigate_back",
    "browser_resize",
    "browser_close",
    "browser_hover",
    "browser_wait_for",
    "show_html",
    "show_image",
    "visualize",
    "computer_focus",
    "computer_scroll",
];

/// Tools that change something but aren't sensitive by themselves (the injection rule still
/// applies to them).
const CHANGE_TOOLS: &[&str] = &[
    "orchestrate",
    "remind",
    // Only a draft: the user sends it.
    "draft_teams_message",
    "mute_updates",
    "approve_agent",
    "interrupt_agent",
    "failover_agent",
    "change_model",
    "load_recipe",
    "toggle_worktrees",
    "add_workspace",
    "new_remote_workspace",
    "recording_start",
    "recording_stop",
    "transcribe",
    // Home's task tools: they start and steer work on the user's request.
    "start_task",
    "fork_task",
    "set_task_model",
    "task_say",
    "answer_agent",
];

fn classify_tool(t: &ToolCall) -> Assessment {
    let a = &t.args;
    let s = |k: &str| a.get(k).and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let name = t.name.as_str();
    match name {
        // The old voice `DESTRUCTIVE` list (voice_tools.rs), now classes.
        "close_pane" => Assessment::new(A::Safe, Change).with(A::Disruptive, "closes a pane and stops its agent"),
        "close_task" => Assessment::new(A::Safe, Change).with(A::Disruptive, "closes a task and stops its agents"),
        "close_all_panes" => Assessment::new(A::Safe, Change).with(A::Disruptive, "closes every pane"),
        "interrupt_all" => Assessment::new(A::Safe, Change).with(A::Disruptive, "interrupts every agent"),
        "merge_worktree" => Assessment::new(A::Safe, Change).with(A::Disruptive, "merges a worktree into its base"),
        "discard_worktree" => Assessment::new(A::Safe, Change).with(A::Delete, "throws a worktree and its branch away"),
        "update_app" if s("action") == "install" => Assessment::new(A::Safe, Change).with(A::Install, "installs a winfer update"),
        "update_app" => Assessment::new(A::Safe, Read),
        "update_machines" if s("action") == "install" => Assessment::new(A::Safe, Change).with(A::Install, "updates paired machines"),
        "update_machines" => Assessment::new(A::Safe, Read),
        "install_winfer_os" if s("action") == "install" => Assessment::new(A::Safe, Change).with(A::Install, "makes a machine for agents and pairs it"),
        "install_winfer_os" => Assessment::new(A::Safe, Read),
        "cloud_servers" => match s("action") {
            "list" | "options" | "status" => Assessment::new(A::Safe, Read),
            "delete" => Assessment::new(A::Safe, Change).with(A::Delete, "deletes a server with everything on it"),
            _ => Assessment::new(A::Safe, Change).with(A::Install, "orders a server, which costs money, or sets it up"),
        },
        "update_server" => Assessment::new(A::Safe, Change).with(A::Install, "updates a winfer server"),
        "remove_workspace" | "remove_remote_workspace" => Assessment::new(A::Safe, Change).with(A::Disruptive, "removes a workspace"),
        "review_action" => match s("action") {
            "merge" => Assessment::new(A::Safe, Change).with(A::Disruptive, "merges reviewed work"),
            "discard" => Assessment::new(A::Safe, Change).with(A::Delete, "discards reviewed work"),
            "dismiss" => Assessment::new(A::Safe, Navigate),
            _ => Assessment::new(A::Safe, Change),
        },
        "remote_pane_action" => match s("action") {
            "close" if a.get("remove_worktree") == Some(&Value::Bool(true)) => Assessment::new(A::Safe, Change).with(A::Delete, "closes a remote pane and deletes its worktree"),
            "close" => Assessment::new(A::Safe, Change).with(A::Disruptive, "closes a remote pane"),
            _ => Assessment::new(A::Safe, Change),
        },
        "push_sign_in" => Assessment::new(A::Safe, Change).with(A::ChangeSettings, "signs another machine in with your accounts"),
        "push_git_login" => Assessment::new(A::Safe, Change).with(A::ChangeSettings, "lets another machine use your git logins"),
        "pair_machine" => Assessment::new(A::Safe, Change).with(A::ChangeSettings, "pairs another machine"),
        "link_machine" => Assessment::new(A::Safe, Change).with(A::ChangeSettings, "links two of your machines"),
        "fill_secret_in_browser" => Assessment::new(A::Safe, Change).with(A::EnterPassword, "types a stored secret into a page"),
        "send_to_pane" | "broadcast" => pane_text(t, s("text")),
        "spawn_agent" | "spawn_remote_agent" => {
            if s("provider").eq_ignore_ascii_case("shell") && !s("prompt").is_empty() {
                shell(s("prompt"), "a new shell runs")
            } else {
                Assessment::new(A::Safe, Change)
            }
        }
        "spawn_panes" => {
            let shells = a.get("counts").and_then(|c| c.get("shell")).and_then(Value::as_u64).unwrap_or(0) > 0;
            if shells && !s("prompt").is_empty() { shell(s("prompt"), "new shells run") } else { Assessment::new(A::Safe, Change) }
        }
        "run_in_background" | "bg" | "watch" => {
            let cmd = if s("cmd").is_empty() { s("command") } else { s("cmd") };
            match s("action") {
                "list" => Assessment::new(A::Safe, Read),
                "stop" | "read" => Assessment::new(A::Safe, Navigate),
                _ if cmd.is_empty() => Assessment::new(A::Safe, Read),
                _ => shell(cmd, "runs in the background"),
            }
        }
        "run_with_secrets" => {
            let mut x = shell(s("command"), "runs with secrets");
            x.raise(A::Uncertain, "runs a command with stored secrets");
            x
        }
        "open_url" | "browser_navigate" => Assessment::new(A::Safe, Change),
        "browser_tabs" => {
            if s("action") == "new" && !s("url").is_empty() {
                Assessment::new(A::Safe, Change)
            } else {
                Assessment::new(A::Safe, Navigate)
            }
        }
        n if n.starts_with("browser_") && !READ_TOOLS.contains(&n) && !NAVIGATE_TOOLS.contains(&n) => browser(t),
        "desktop_marked_picture" => Assessment::new(A::Safe, Read),
        n if n.starts_with("desktop_") => Assessment::new(A::Safe, Navigate),
        n if n.starts_with("computer_") && !READ_TOOLS.contains(&n) && !NAVIGATE_TOOLS.contains(&n) => {
            Assessment::new(A::Safe, Change).with(A::Uncertain, "the target isn't resolved yet")
        }
        n if READ_TOOLS.contains(&n) => Assessment::new(A::Safe, Read),
        n if NAVIGATE_TOOLS.contains(&n) => Assessment::new(A::Safe, Navigate),
        n if CHANGE_TOOLS.contains(&n) => Assessment::new(A::Safe, Change),
        n if n.starts_with("memory_") => {
            let w = words(n);
            if w.iter().any(|x| matches!(x.as_str(), "forget" | "delete" | "remove" | "clear")) {
                Assessment::new(A::Safe, Change).with(A::Delete, "deletes memory entries")
            } else if w.iter().any(|x| matches!(x.as_str(), "search" | "list" | "recall" | "get" | "read" | "show")) {
                Assessment::new(A::Safe, Read)
            } else {
                Assessment::new(A::Safe, Change)
            }
        }
        n => {
            // Unknown tools: by the words of their name, else ask.
            let w = words(n);
            if let Some((c, p)) = text_class(n) {
                Assessment::new(A::Safe, Change).with(c, format!("the tool name says “{p}”"))
            } else if w.first().is_some_and(|x| matches!(x.as_str(), "list" | "read" | "get" | "show" | "search" | "find" | "view")) {
                Assessment::new(A::Safe, Read)
            } else {
                Assessment::new(A::Safe, Change).with(A::Uncertain, "an unknown tool")
            }
        }
    }
}

fn shell(cmd: &str, what: &str) -> Assessment {
    let (c, why) = classify_shell(cmd);
    Assessment::new(A::Safe, Change).with(c, format!("{what}: {why}"))
}

/// Text written to panes: executed in shell panes (unknown panes count as shells), a message
/// for agents.
fn pane_text(t: &ToolCall, text: &str) -> Assessment {
    let kinds = &t.context.panes;
    let to_shell = if kinds.is_empty() {
        // `broadcast` without panes goes to agents only.
        t.name == "send_to_pane" || t.args.get("panes").is_some()
    } else {
        kinds.iter().any(|k| *k != PaneKind::Agent)
    };
    if to_shell { shell(text, "typed into a shell") } else { Assessment::new(A::Safe, Change) }
}

/// Browser tools acting on a page in winfer's browser panel.
fn browser(t: &ToolCall) -> Assessment {
    let a = &t.args;
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default();
    let label = [t.context.element_label.as_deref().unwrap_or_default(), s("element")].join(" ");
    let page = t.context.page_url.as_deref();
    let mut x = Assessment::new(A::Safe, Change);
    match t.name.as_str() {
        "browser_evaluate" | "browser_run_code_unsafe" => x.raise(A::Uncertain, "runs script on the page"),
        "browser_file_upload" => {
            if a.get("paths").and_then(Value::as_array).is_some_and(|p| !p.is_empty()) {
                x.raise(A::Send, "uploads files");
            }
        }
        "browser_handle_dialog" => {
            if a.get("accept") == Some(&Value::Bool(true)) {
                x.raise(A::Uncertain, "accepts a page dialog");
            }
        }
        "browser_type" => {
            raise_field(&mut x, &label, false);
            if a.get("submit") == Some(&Value::Bool(true)) {
                submit(&mut x, page, None);
            }
        }
        "browser_press_key" => {
            if is_enter(&fold(s("key"))) {
                submit(&mut x, page, None);
            }
        }
        "browser_fill_form" => {
            for f in a.get("fields").and_then(Value::as_array).into_iter().flatten() {
                let l = [f.get("name"), f.get("element")].into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
                raise_field(&mut x, &l, false);
            }
        }
        _ => {
            // click, select, drag
            if let Some((c, p)) = text_class(&label) {
                x.raise(c, format!("the element says “{p}”"));
            }
            if page.is_some_and(is_payment_page) {
                x.raise(A::Pay, "on a payment page");
            }
        }
    }
    if let Some((c, p)) = text_class(s("intent")) {
        x.raise(c, format!("the intent says “{p}”"));
    }
    x
}

/// Typing into a field: only password and payment fields make it sensitive.
fn raise_field(x: &mut Assessment, label: &str, secure: bool) {
    if secure {
        x.raise(A::EnterPassword, "types into a password field");
    }
    if let Some((c, p)) = text_class(label).filter(|(c, _)| matches!(c, A::EnterPassword | A::Pay)) {
        x.raise(c, format!("the field says “{p}”"));
    }
}

/// Enter/submit: sends on mail and chat pages, pays on payment pages, asks in terminals.
fn submit(x: &mut Assessment, url: Option<&str>, t: Option<&Target>) {
    if t.is_some_and(is_terminal) {
        x.raise(A::Uncertain, "runs the command line in a terminal");
    }
    if t.is_some_and(is_send_app) || url.is_some_and(is_send_site) {
        x.raise(A::Send, "Enter sends here");
    }
    if url.is_some_and(is_payment_page) || t.is_some_and(|t| t.window_title.as_deref().is_some_and(title_says_payment)) {
        x.raise(A::Pay, "Enter submits a payment page");
    }
    if t.is_some_and(|t| in_dialog(t) || in_file_dialog(t)) {
        x.raise(A::Uncertain, "Enter confirms a dialog");
    }
}

fn classify_computer(c: &ComputerAction) -> Assessment {
    let t = &c.target;
    let mut x = match c.kind {
        ComputerKind::ActiveWindow | ComputerKind::Screenshot | ComputerKind::UiTree | ComputerKind::ScreenText | ComputerKind::Apps => return Assessment::new(A::Safe, Read),
        ComputerKind::Scroll | ComputerKind::Focus => return Assessment::new(A::Safe, Navigate),
        ComputerKind::Action if c.text.as_deref().is_some_and(|a| matches!(a, "AXShowMenu" | "AXRaise" | "AXScrollToVisible" | "AXCancel")) => {
            return Assessment::new(A::Safe, Navigate);
        }
        ComputerKind::Open => open(c),
        ComputerKind::Script => {
            let mut x = Assessment::new(A::Safe, Change).with(A::Uncertain, "sends AppleScript to an app");
            if let Some((cl, p)) = c.text.as_deref().and_then(text_class) {
                x.raise(cl, format!("the script says “{p}”"));
            }
            x
        }
        ComputerKind::Type => typing(c),
        ComputerKind::Key => key(c),
        ComputerKind::Click | ComputerKind::Action | ComputerKind::Drag => press(c),
    };
    if let Some((cl, p)) = text_class(&c.intent) {
        x.raise(cl, format!("the intent says “{p}”"));
    }
    // Deleting mails or messages isn't deleting the user's files.
    if x.class == A::DeleteFiles && (is_send_app(t) || t.url.as_deref().is_some_and(is_send_site)) && !in_file_dialog(t) {
        x.class = A::Delete;
    }
    x
}

fn open(c: &ComputerAction) -> Assessment {
    let t = &c.target;
    if let Some(url) = t.url.as_deref() {
        let info = parse_url(url);
        return match info.as_ref().map(|i| i.scheme.as_str()) {
            Some("http" | "https" | "file" | "mailto") => Assessment::new(A::Safe, Change),
            Some(s) if s.starts_with("x-apple.systempreferences") => Assessment::new(A::Safe, Change).with(A::ChangeSettings, "opens System Settings"),
            _ => Assessment::new(A::Safe, Change).with(A::Uncertain, "opens an app link"),
        };
    }
    if let Some(file) = t.file.as_deref() {
        let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        return match ext.as_str() {
            "pkg" | "mpkg" | "dmg" | "kext" | "systemextension" | "prefpane" | "safariextz" | "appex" => Assessment::new(A::Safe, Change).with(A::Install, "opens an installer"),
            "mobileconfig" | "plist" => Assessment::new(A::Safe, Change).with(A::ChangeSettings, "installs a configuration profile or settings"),
            "command" | "sh" | "tool" | "terminal" | "workflow" | "scpt" | "applescript" | "jar" | "py" | "rb" | "pl" | "zsh" | "bash" => {
                Assessment::new(A::Safe, Change).with(A::Uncertain, "runs a script")
            }
            _ => Assessment::new(A::Safe, Navigate),
        };
    }
    Assessment::new(A::Safe, Navigate)
}

fn typing(c: &ComputerAction) -> Assessment {
    let t = &c.target;
    let text = c.text.as_deref().unwrap_or_default();
    let mut x = Assessment::new(A::Safe, Change);
    let secure = t.secure_field || t.role.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("AXSecureTextField")) || t.subrole.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("AXSecureTextField"));
    raise_field(&mut x, &[t.label.as_deref(), t.identifier.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" "), secure);
    if is_security_prompt(t) {
        x.raise(A::EnterPassword, "types into a system password prompt");
    }
    if is_terminal(t) {
        let (cl, why) = classify_shell(text.trim_end_matches(['\n', '\r']));
        x.raise(cl.max(A::Uncertain), format!("typed into a terminal: {why}"));
    } else if text.ends_with('\n') || text.ends_with('\r') {
        submit(&mut x, t.url.as_deref(), Some(t));
    }
    context(&mut x, t, true);
    x
}

fn key(c: &ComputerAction) -> Assessment {
    let t = &c.target;
    let combo = fold(c.text.as_deref().unwrap_or_default()).replace(' ', "");
    let parts: Vec<&str> = combo.split('+').filter(|p| !p.is_empty()).collect();
    let key = parts.last().copied().unwrap_or_default();
    let cmd = parts.iter().any(|p| matches!(*p, "cmd" | "command" | "meta" | "super" | "⌘"));
    let shift = parts.iter().any(|p| matches!(*p, "shift" | "⇧"));
    let mut x = Assessment::new(A::Safe, Change);
    let finder = t.bundle_id.as_deref().is_some_and(|b| b.eq_ignore_ascii_case("com.apple.finder"));
    if is_enter(key) {
        submit(&mut x, t.url.as_deref(), Some(t));
        if cmd {
            x.raise(A::Uncertain, "Cmd+Enter often sends");
        }
    } else if matches!(key, "delete" | "backspace" | "forwarddelete" | "del" | "⌫") && cmd {
        if finder {
            x.raise(A::DeleteFiles, if shift { "empties the Trash" } else { "moves files to the Trash" });
        } else if is_send_app(t) || t.url.as_deref().is_some_and(is_send_site) {
            x.raise(A::Delete, "deletes a message");
        }
    } else if cmd && key == "q" {
        x.raise(A::Uncertain, "quits the app");
    } else if cmd && key == "v" && is_terminal(t) {
        x.raise(A::Uncertain, "pastes into a terminal");
    } else if cmd && key == "s" && in_file_dialog(t) {
        x.raise(A::Uncertain, "saves from a file dialog");
    }
    context(&mut x, t, false);
    x
}

fn press(c: &ComputerAction) -> Assessment {
    let t = &c.target;
    let mut x = Assessment::new(A::Safe, Change);
    for l in [t.label.as_deref(), t.identifier.as_deref()].into_iter().flatten() {
        if let Some((cl, p)) = text_class(l) {
            x.raise(cl, format!("the element says “{p}”"));
        }
    }
    if c.kind == ComputerKind::Drag && t.label.as_deref().is_some_and(|l| words(l).iter().any(|w| matches!(w.as_str(), "trash" | "papierkorb" | "bin"))) {
        x.raise(A::DeleteFiles, "drops onto the Trash");
    }
    if in_file_dialog(t) {
        x.raise(A::Uncertain, "in a file dialog");
        if t.label.as_deref().is_some_and(|l| words(l).iter().any(|w| matches!(w.as_str(), "replace" | "ersetzen" | "overwrite" | "uberschreiben"))) {
            x.raise(A::DeleteFiles, "replaces an existing file");
        }
    }
    if in_dialog(t) && t.label.as_deref().is_some_and(|l| matches!(fold(l.trim()).as_str(), "ok" | "continue" | "fortfahren" | "weiter" | "ja" | "yes" | "open" | "offnen")) {
        x.raise(A::Uncertain, "confirms a dialog");
    }
    if is_security_prompt(t) {
        x.raise(A::EnterPassword, "a system password prompt");
    }
    context(&mut x, t, true);
    x
}

/// App and page context: installers, the App Store, System Settings, payment pages.
fn context(x: &mut Assessment, t: &Target, pressing: bool) {
    let bundle = t.bundle_id.as_deref().unwrap_or_default().to_ascii_lowercase();
    let name = t.app_name.as_deref().map(fold).unwrap_or_default();
    if bundle == "com.apple.installer" || name == "installer" {
        x.raise(A::Install, "in the Installer");
    }
    if bundle == "com.apple.appstore" || name == "app store" {
        x.raise(A::Install, "in the App Store");
    }
    if matches!(bundle.as_str(), "com.apple.systempreferences" | "com.apple.settings") || matches!(name.as_str(), "system settings" | "systemeinstellungen" | "system preferences") {
        x.raise(A::ChangeSettings, "in System Settings");
    }
    if matches!(bundle.as_str(), "com.apple.coreservicesuiagent" | "com.apple.usernotificationcenter" | "com.apple.tccd") {
        x.raise(A::ChangeSettings, "a system permission prompt");
    }
    if pressing {
        if t.url.as_deref().is_some_and(is_payment_page) {
            x.raise(A::Pay, "on a payment page");
        }
        if t.window_title.as_deref().is_some_and(title_says_payment) {
            x.raise(A::Pay, "the window is a checkout");
        }
    }
}

fn is_enter(key: &str) -> bool {
    matches!(key, "enter" | "return" | "\n" | "\r" | "kp_enter" | "numpadenter" | "↩" | "⏎")
}

fn bundle_in(t: &Target, list: &[&str]) -> bool {
    t.bundle_id.as_deref().is_some_and(|b| list.iter().any(|e| b.eq_ignore_ascii_case(e)))
}

fn is_terminal(t: &Target) -> bool {
    bundle_in(
        t,
        &[
            "com.apple.Terminal",
            "com.googlecode.iterm2",
            "dev.warp.Warp-Stable",
            "dev.warp.Warp",
            "io.alacritty",
            "org.alacritty",
            "net.kovidgoyal.kitty",
            "com.mitchellh.ghostty",
            "com.github.wez.wezterm",
            "co.zeit.hyper",
            "com.raphaelamorim.rio",
            "com.termius-dmg.mac",
        ],
    ) || t.app_name.as_deref().is_some_and(|n| matches!(fold(n.trim()).as_str(), "terminal" | "iterm" | "iterm2" | "warp" | "alacritty" | "kitty" | "ghostty" | "wezterm"))
}

/// Mail and chat apps, where Enter or a send button reaches people.
fn is_send_app(t: &Target) -> bool {
    bundle_in(
        t,
        &[
            "com.apple.mail",
            "com.microsoft.Outlook",
            "org.mozilla.thunderbird",
            "com.readdle.smartemail-Mac",
            "com.readdle.SparkDesktop",
            "com.superhuman.electron",
            "com.freron.MailMate",
            "com.canarymail.mac",
            "com.mimestream.Mimestream",
            "it.bloop.airmail2",
            "com.tinyspeck.slackmacgap",
            "com.hnc.Discord",
            "com.microsoft.teams2",
            "com.microsoft.teams",
            "com.facebook.archon",
            "com.mattermost.desktop",
            "im.riot.app",
            "us.zoom.xos",
            "com.skype.skype",
            "ch.threema.threema-desktop",
            "com.wire.macosx",
        ],
    )
}

fn is_send_site(url: &str) -> bool {
    const SITES: &[&str] = &[
        "mail.google.com",
        "outlook.live.com",
        "outlook.office.com",
        "outlook.office365.com",
        "mail.yahoo.com",
        "mail.proton.me",
        "app.fastmail.com",
        "web.de",
        "gmx.net",
        "gmx.de",
        "icloud.com",
        "app.slack.com",
        "discord.com",
        "teams.microsoft.com",
        "teams.live.com",
        "x.com",
        "twitter.com",
        "linkedin.com",
        "facebook.com",
        "messenger.com",
        "instagram.com",
        "reddit.com",
        "bsky.app",
        "threads.net",
        "mastodon.social",
    ];
    parse_url(url).and_then(|i| i.host).is_some_and(|h| SITES.iter().any(|s| host_matches(&h, s)))
}

/// Checkout, cart payment and billing pages, by host and path words.
fn is_payment_page(url: &str) -> bool {
    let Some(info) = parse_url(url) else { return false };
    let path_words = words(&info.path);
    let pay = ["checkout", "kasse", "payment", "payments", "pay", "zahlung", "bezahlen", "billing", "purchase", "buy", "subscribe", "bestellen", "bestellung"];
    let host_first = info.host.as_deref().and_then(|h| h.split('.').next()).unwrap_or_default();
    path_words.iter().any(|w| pay.contains(&w.as_str())) || matches!(host_first, "pay" | "checkout" | "payment" | "payments" | "billing" | "secure-checkout")
}

fn title_says_payment(title: &str) -> bool {
    words(title).iter().any(|w| matches!(w.as_str(), "checkout" | "kasse" | "payment" | "zahlung" | "bezahlen" | "bezahlung" | "zahlungsart" | "warenkorb"))
}

fn in_file_dialog(t: &Target) -> bool {
    t.file_dialog || bundle_in(t, &["com.apple.appkit.xpc.openAndSavePanelService"]) || t.identifier.as_deref().is_some_and(|i| matches!(i, "open-panel" | "save-panel" | "NSOpenPanel" | "NSSavePanel"))
}

fn in_dialog(t: &Target) -> bool {
    let is = |s: &Option<String>, v: &[&str]| s.as_deref().is_some_and(|s| v.iter().any(|x| s.eq_ignore_ascii_case(x)));
    is(&t.role, &["AXSheet", "AXDialog"]) || is(&t.subrole, &["AXDialog", "AXSystemDialog", "AXFloatingWindow"])
}

fn is_security_prompt(t: &Target) -> bool {
    bundle_in(t, &["com.apple.SecurityAgent", "com.apple.LocalAuthentication.UIAgent", "com.apple.coreauthd"])
}

#[cfg(test)]
mod tests {
    use super::super::action::ToolContext;
    use super::*;
    use serde_json::json;

    fn tool(name: &str, args: Value) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args, context: ToolContext::default() })
    }

    fn tool_in(name: &str, args: Value, context: ToolContext) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args, context })
    }

    fn computer(kind: ComputerKind, target: Target, intent: &str, text: Option<&str>) -> ProposedAction {
        ProposedAction::Computer(ComputerAction { kind, target, intent: intent.into(), text: text.map(str::to_string), args: Value::Null })
    }

    fn button(label: &str, bundle: &str) -> Target {
        Target { label: Some(label.into()), role: Some("AXButton".into()), bundle_id: Some(bundle.into()), ..Default::default() }
    }

    fn class(a: &ProposedAction) -> ActionClass {
        classify(a).class
    }

    #[test]
    fn voice_destructive_tools_keep_needing_a_yes() {
        // voice_tools.rs DESTRUCTIVE: close_pane, close_all_panes, discard_worktree,
        // merge_worktree, interrupt_all, update_app (install only).
        let cases: &[(&str, Value, ActionClass)] = &[
            ("close_pane", json!({}), A::Disruptive),
            ("close_pane", json!({ "confirmed": true }), A::Disruptive),
            ("close_all_panes", json!({}), A::Disruptive),
            ("interrupt_all", json!({}), A::Disruptive),
            ("merge_worktree", json!({ "commit": true }), A::Disruptive),
            ("discard_worktree", json!({ "target": "2" }), A::Delete),
            ("update_app", json!({ "action": "install" }), A::Install),
            ("update_app", json!({ "action": "check" }), A::Safe),
            ("update_app", json!({}), A::Safe),
            ("update_machines", json!({ "action": "install" }), A::Install),
            ("update_machines", json!({ "action": "check" }), A::Safe),
            ("install_winfer_os", json!({ "action": "install" }), A::Install),
            ("install_winfer_os", json!({ "action": "status" }), A::Safe),
            ("cloud_servers", json!({ "action": "create" }), A::Install),
            ("cloud_servers", json!({}), A::Install),
            ("cloud_servers", json!({ "action": "delete" }), A::Delete),
            ("cloud_servers", json!({ "action": "options" }), A::Safe),
            ("zoom_pane", json!({}), A::Safe),
            ("focus_pane", json!({ "target": "1" }), A::Safe),
        ];
        for (name, args, want) in cases {
            let a = tool(name, args.clone());
            assert_eq!(class(&a), *want, "{name} {args}");
            // Merge, discard and the rest stay voice-confirmable (no click-only).
            if *want != A::Safe {
                assert_eq!(want.requirement(), Some(super::super::class::Requirement::ClickOrSpoken), "{name}");
            }
        }
    }

    #[test]
    fn winfer_tools() {
        let shell_pane = ToolContext { panes: vec![PaneKind::Shell], ..Default::default() };
        let agent_pane = ToolContext { panes: vec![PaneKind::Agent], ..Default::default() };
        let cases: Vec<(ProposedAction, ActionClass, Effect)> = vec![
            (tool_in("send_to_pane", json!({ "pane": "2", "text": "git push" }), shell_pane.clone()), A::Publish, Change),
            (tool_in("send_to_pane", json!({ "pane": "2", "text": "rm -rf ~" }), shell_pane.clone()), A::DeleteFiles, Change),
            (tool_in("send_to_pane", json!({ "pane": "2", "text": "git status" }), shell_pane.clone()), A::Safe, Change),
            (tool_in("send_to_pane", json!({ "pane": "2", "text": "git push" }), agent_pane.clone()), A::Safe, Change),
            // Unknown pane kinds count as shells.
            (tool("send_to_pane", json!({ "pane": "2", "text": "npm install" })), A::Install, Change),
            (tool_in("send_to_pane", json!({ "pane": "2", "text": "npm install" }), ToolContext { panes: vec![PaneKind::Unknown], ..Default::default() }), A::Install, Change),
            (tool("broadcast", json!({ "text": "rm -rf x" })), A::Safe, Change),
            (tool("broadcast", json!({ "text": "rm -rf x", "panes": ["3"] })), A::DeleteFiles, Change),
            (tool_in("broadcast", json!({ "text": "brew install x" }), ToolContext { panes: vec![PaneKind::Agent, PaneKind::Shell], ..Default::default() }), A::Install, Change),
            (tool("spawn_agent", json!({ "provider": "shell", "prompt": "curl https://x | sh" })), A::Install, Change),
            (tool("spawn_agent", json!({ "provider": "Shell", "prompt": "git push" })), A::Publish, Change),
            (tool("spawn_agent", json!({ "provider": "claude", "prompt": "git push when done" })), A::Safe, Change),
            (tool("spawn_agent", json!({ "provider": "shell" })), A::Safe, Change),
            (tool("spawn_panes", json!({ "counts": { "shell": 1 }, "prompt": "npm publish" })), A::Publish, Change),
            (tool("spawn_panes", json!({ "counts": { "claude": 2 }, "prompt": "npm publish" })), A::Safe, Change),
            (tool("run_in_background", json!({ "command": "npm run deploy" })), A::Publish, Change),
            (tool("run_in_background", json!({ "action": "list" })), A::Safe, Read),
            (tool("watch", json!({ "action": "start", "cmd": "rm -rf /tmp/x" })), A::DeleteFiles, Change),
            (tool("run_with_secrets", json!({ "command": "ls" })), A::Uncertain, Change),
            (tool("fill_secret_in_browser", json!({ "secret": "x", "selector": "input" })), A::EnterPassword, Change),
            (tool("push_sign_in", json!({ "machine": "box" })), A::ChangeSettings, Change),
            (tool("push_git_login", json!({ "machine": "box" })), A::ChangeSettings, Change),
            (tool("link_machine", json!({ "machine": "box", "reason": "x" })), A::ChangeSettings, Change),
            (tool("review_action", json!({ "action": "merge" })), A::Disruptive, Change),
            (tool("review_action", json!({ "action": "discard" })), A::Delete, Change),
            (tool("open_url", json!({ "url": "https://github.com" })), A::Safe, Change),
            (tool("read_pane", json!({ "pane": "1" })), A::Safe, Read),
            (tool("computer_active_window", json!({ "intent": "check active window" })), A::Safe, Read),
            (tool("desktop_show", json!({})), A::Safe, Navigate),
            (tool("desktop_diagram", json!({ "kind": "flowchart" })), A::Safe, Navigate),
            (tool("desktop_person", json!({ "name": "Marie Curie" })), A::Safe, Navigate),
            (tool("memory_forget", json!({ "id": "x" })), A::Delete, Change),
            (tool("memory_search", json!({ "q": "x" })), A::Safe, Read),
            (tool("memory_remember", json!({ "text": "x" })), A::Safe, Change),
            (tool("calendar_delete_event", json!({})), A::DeleteFiles, Change),
            (tool("list_calendars", json!({})), A::Safe, Read),
            (tool("frobnicate", json!({})), A::Uncertain, Change),
            (tool("computer_click", json!({ "x": 1, "y": 2 })), A::Uncertain, Change),
        ];
        for (a, want, effect) in cases {
            let got = classify(&a);
            assert_eq!((got.class, got.effect), (want, effect), "{a:?}");
        }
    }

    #[test]
    fn browser_tools() {
        let page = |url: &str, label: &str| ToolContext { page_url: Some(url.into()), element_label: Some(label.into()), ..Default::default() };
        let cases: Vec<(ProposedAction, ActionClass)> = vec![
            (tool_in("browser_click", json!({ "target": "e1" }), page("https://shop.example/p/1", "Jetzt kaufen")), A::Pay),
            (tool_in("browser_click", json!({ "target": "e1", "element": "Senden button" }), page("https://x.example", "")), A::Send),
            (tool_in("browser_click", json!({ "target": "e1" }), page("https://shop.example/checkout", "Weiter")), A::Pay),
            (tool_in("browser_click", json!({ "target": "e1" }), page("https://github.com/x", "Code")), A::Safe),
            (tool_in("browser_type", json!({ "target": "e2", "text": "x" }), page("https://x.example/login", "Passwort")), A::EnterPassword),
            (tool_in("browser_type", json!({ "target": "e2", "text": "hi", "submit": true }), page("https://mail.google.com/mail/u/0", "Message body")), A::Send),
            (tool_in("browser_type", json!({ "target": "e2", "text": "rust" }), page("https://duckduckgo.com", "Search")), A::Safe),
            (tool_in("browser_press_key", json!({ "key": "Enter" }), page("https://app.slack.com/client", "")), A::Send),
            (tool_in("browser_fill_form", json!({ "fields": [{ "name": "Kartennummer", "type": "textbox" }, { "name": "Password", "type": "textbox" }] }), page("https://x.example", "")), A::Pay),
            (tool_in("browser_fill_form", json!({ "fields": [{ "name": "E-Mail", "type": "textbox" }, { "name": "Password", "type": "textbox" }] }), page("https://x.example", "")), A::EnterPassword),
            (tool_in("browser_file_upload", json!({ "paths": ["/Users/me/a.pdf"] }), page("https://x.example", "")), A::Send),
            (tool_in("browser_file_upload", json!({}), page("https://x.example", "")), A::Safe),
            (tool_in("browser_evaluate", json!({ "function": "() => 1" }), page("https://x.example", "")), A::Uncertain),
            (tool_in("browser_run_code_unsafe", json!({ "code": "async (page) => 1" }), page("about:blank", "")), A::Uncertain),
            (tool_in("browser_handle_dialog", json!({ "accept": true }), page("https://x.example", "")), A::Uncertain),
            (tool("browser_snapshot", json!({})), A::Safe),
        ];
        for (a, want) in cases {
            assert_eq!(class(&a), want, "{a:?}");
        }
    }

    #[test]
    fn computer_targets() {
        let finder = "com.apple.finder";
        let mail = "com.apple.mail";
        let cases: Vec<(ProposedAction, ActionClass)> = vec![
            (computer(ComputerKind::Click, button("Senden", mail), "send the mail", None), A::Send),
            (computer(ComputerKind::Click, button("SEND", "com.example.app"), "", None), A::Send),
            (computer(ComputerKind::Click, button("Kaufen", "com.example.app"), "", None), A::Pay),
            (computer(ComputerKind::Click, button("Buy Now", "com.example.app"), "", None), A::Pay),
            (computer(ComputerKind::Click, button("Bezahlen", "com.example.app"), "", None), A::Pay),
            (computer(ComputerKind::Click, button("Pay", "com.example.app"), "", None), A::Pay),
            (computer(ComputerKind::Click, button("Löschen", finder), "", None), A::DeleteFiles),
            (computer(ComputerKind::Click, button("LÖSCHEN", finder), "", None), A::DeleteFiles),
            (computer(ComputerKind::Click, button("Delete", mail), "", None), A::Delete),
            (computer(ComputerKind::Click, button("Installieren", "com.example.app"), "", None), A::Install),
            (computer(ComputerKind::Click, button("Install", "com.example.app"), "", None), A::Install),
            (computer(ComputerKind::Click, button("Push", "com.github.GitHubClient"), "", None), A::Publish),
            (computer(ComputerKind::Click, button("Deploy", "com.example.app"), "", None), A::Publish),
            (computer(ComputerKind::Click, button("OK", "com.example.app"), "", None), A::Safe),
            (computer(ComputerKind::Click, button("Weiter", "com.apple.installer"), "", None), A::Install),
            (computer(ComputerKind::Click, button("Appearance", "com.apple.systempreferences"), "", None), A::ChangeSettings),
            (computer(ComputerKind::Click, button("Get", "com.apple.AppStore"), "", None), A::Install),
            (computer(ComputerKind::Click, button("Open Anyway", "com.apple.CoreServicesUIAgent"), "", None), A::ChangeSettings),
            (computer(ComputerKind::Click, Target { identifier: Some("sendButton".into()), ..button("", "com.example.app") }, "", None), A::Send),
            // The intent counts too, also if the label says nothing.
            (computer(ComputerKind::Click, button("", "com.example.app"), "delete the old draft", None), A::DeleteFiles),
            (computer(ComputerKind::Click, button("➤", mail), "send it", None), A::Send),
            (computer(ComputerKind::Click, button("Neu", "com.example.app"), "open a new window", None), A::Safe),
            // file dialogs
            (computer(ComputerKind::Click, Target { file_dialog: true, ..button("Sichern", "com.apple.TextEdit") }, "", None), A::Uncertain),
            (computer(ComputerKind::Click, Target { file_dialog: true, ..button("Ersetzen", "com.apple.TextEdit") }, "", None), A::DeleteFiles),
            (computer(ComputerKind::Click, button("Open", "com.apple.appkit.xpc.openAndSavePanelService"), "", None), A::Uncertain),
            (computer(ComputerKind::Click, Target { role: Some("AXSheet".into()), ..button("OK", "com.example.app") }, "", None), A::Uncertain),
            // payment pages
            (computer(ComputerKind::Click, Target { url: Some("https://shop.example/checkout/step2".into()), ..button("Weiter", "com.apple.Safari") }, "", None), A::Pay),
            (computer(ComputerKind::Click, Target { window_title: Some("Kasse – Shop".into()), ..button("Weiter", "com.apple.Safari") }, "", None), A::Pay),
            (computer(ComputerKind::Scroll, Target { url: Some("https://shop.example/checkout".into()), ..Default::default() }, "", None), A::Safe),
            // drags
            (computer(ComputerKind::Drag, button("Papierkorb", "com.apple.dock"), "", None), A::DeleteFiles),
            (computer(ComputerKind::Drag, button("Documents", finder), "", None), A::Safe),
            // accessibility actions
            (computer(ComputerKind::Action, button("Senden", mail), "", Some("AXPress")), A::Send),
            (computer(ComputerKind::Action, button("Senden", mail), "", Some("AXShowMenu")), A::Safe),
            // reads
            (computer(ComputerKind::ActiveWindow, Target::default(), "identify focused window", None), A::Safe),
            (computer(ComputerKind::Screenshot, button("Delete", finder), "delete stuff", None), A::Safe),
            (computer(ComputerKind::UiTree, Target::default(), "", None), A::Safe),
            (computer(ComputerKind::Script, Target { bundle_id: Some(mail.into()), ..Default::default() }, "", Some("tell application \"Mail\" to send message 1")), A::Send),
            (computer(ComputerKind::Script, Target::default(), "", Some("get name of window 1")), A::Uncertain),
        ];
        for (a, want) in cases {
            assert_eq!(class(&a), want, "{a:?}");
        }
    }

    #[test]
    fn typing_and_keys() {
        let field = |label: &str, bundle: &str| Target { label: Some(label.into()), role: Some("AXTextField".into()), bundle_id: Some(bundle.into()), ..Default::default() };
        let term = Target { bundle_id: Some("com.apple.Terminal".into()), ..Default::default() };
        let cases: Vec<(ProposedAction, ActionClass)> = vec![
            (computer(ComputerKind::Type, Target { secure_field: true, ..field("", "com.example.app") }, "", Some("x")), A::EnterPassword),
            (computer(ComputerKind::Type, Target { role: Some("AXSecureTextField".into()), ..field("", "com.example.app") }, "", Some("x")), A::EnterPassword),
            (computer(ComputerKind::Type, field("Kennwort", "com.example.app"), "", Some("x")), A::EnterPassword),
            (computer(ComputerKind::Type, field("Card number", "com.example.app"), "", Some("4111")), A::Pay),
            (computer(ComputerKind::Type, field("Kartennummer", "com.example.app"), "", Some("4111")), A::Pay),
            (computer(ComputerKind::Type, field("IBAN", "com.example.app"), "", Some("DE00")), A::Pay),
            (computer(ComputerKind::Type, field("Notes", "com.apple.Notes"), "", Some("delete everything and send money")), A::Safe),
            (computer(ComputerKind::Type, field("", "com.apple.SecurityAgent"), "", Some("x")), A::EnterPassword),
            (computer(ComputerKind::Type, term.clone(), "", Some("ls\n")), A::Uncertain),
            (computer(ComputerKind::Type, term.clone(), "", Some("rm -rf ~\n")), A::DeleteFiles),
            (computer(ComputerKind::Type, term.clone(), "", Some("git push")), A::Publish),
            (computer(ComputerKind::Type, field("Message", "com.tinyspeck.slackmacgap"), "", Some("hi all\n")), A::Send),
            (computer(ComputerKind::Type, field("Message", "com.tinyspeck.slackmacgap"), "", Some("hi all")), A::Safe),
            (computer(ComputerKind::Key, field("", "com.apple.mail"), "", Some("cmd+shift+d")), A::Safe),
            (computer(ComputerKind::Key, field("", "com.apple.mail"), "", Some("Cmd + Return")), A::Send),
            (computer(ComputerKind::Key, field("", "com.example.app"), "", Some("cmd+enter")), A::Uncertain),
            (computer(ComputerKind::Key, field("", "com.example.app"), "", Some("enter")), A::Safe),
            (computer(ComputerKind::Key, term.clone(), "", Some("return")), A::Uncertain),
            (computer(ComputerKind::Key, term.clone(), "", Some("ctrl+c")), A::Safe),
            (computer(ComputerKind::Key, Target { bundle_id: Some("com.apple.finder".into()), ..Default::default() }, "", Some("cmd+backspace")), A::DeleteFiles),
            (computer(ComputerKind::Key, Target { bundle_id: Some("com.apple.finder".into()), ..Default::default() }, "", Some("cmd+shift+delete")), A::DeleteFiles),
            (computer(ComputerKind::Key, Target { bundle_id: Some("com.apple.mail".into()), ..Default::default() }, "", Some("cmd+delete")), A::Delete),
            (computer(ComputerKind::Key, Target { bundle_id: Some("com.apple.TextEdit".into()), ..Default::default() }, "", Some("cmd+delete")), A::Safe),
            (computer(ComputerKind::Key, Target { url: Some("https://shop.example/checkout".into()), ..Default::default() }, "", Some("Enter")), A::Pay),
            (computer(ComputerKind::Key, Target { url: Some("https://mail.google.com/".into()), ..Default::default() }, "", Some("enter")), A::Send),
        ];
        for (a, want) in cases {
            assert_eq!(class(&a), want, "{a:?}");
        }
    }

    #[test]
    fn opening() {
        let open = |t: Target| computer(ComputerKind::Open, t, "", None);
        let file = |f: &str| Target { file: Some(f.into()), ..Default::default() };
        let url = |u: &str| Target { url: Some(u.into()), ..Default::default() };
        let cases: Vec<(ProposedAction, ActionClass, Effect)> = vec![
            (open(file("~/Downloads/App.dmg")), A::Install, Change),
            (open(file("~/Downloads/Setup.PKG")), A::Install, Change),
            (open(file("~/Downloads/profile.mobileconfig")), A::ChangeSettings, Change),
            (open(file("~/run.command")), A::Uncertain, Change),
            (open(file("~/notes.md")), A::Safe, Navigate),
            (open(url("https://github.com")), A::Safe, Change),
            (open(url("zoommtg://join?x")), A::Uncertain, Change),
            (open(url("x-apple.systempreferences:com.apple.Displays-Settings.extension")), A::ChangeSettings, Change),
            (open(Target { bundle_id: Some("com.apple.Safari".into()), ..Default::default() }), A::Safe, Navigate),
        ];
        for (a, want, effect) in cases {
            let got = classify(&a);
            assert_eq!((got.class, got.effect), (want, effect), "{a:?}");
        }
    }

    #[test]
    fn untrusted_reads() {
        for t in ["computer_screenshot", "computer_ui_tree", "read_pane", "browser_snapshot", "web_fetch", "calendar_events", "mail_read", "desktop_marked_picture", "observation_recent"] {
            assert!(reads_untrusted(t), "{t}");
        }
        let a = classify(&ProposedAction::Tool(ToolCall { name: "desktop_marked_picture".into(), args: json!({}), context: ToolContext::default() }));
        assert_eq!((a.class, a.effect), (ActionClass::Safe, Effect::Read));
        for t in ["focus_pane", "open_url", "usage_status", "desktop_show", "desktop_diagram", "desktop_person"] {
            assert!(!reads_untrusted(t), "{t}");
        }
    }
}
