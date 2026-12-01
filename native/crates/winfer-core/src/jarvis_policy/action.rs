//! Proposed actions: a winfer tool call or a `computer_*` action at a resolved target, and their
//! canonical fingerprint that grants are bound to.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Something Jarvis wants to do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProposedAction {
    Tool(ToolCall),
    Computer(ComputerAction),
}

/// A winfer tool call (voice tools, agent/MCP tools, browser tools) as the model made it, plus
/// what the app resolved about its target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub name: String,
    pub args: Value,
    #[serde(default)]
    pub context: ToolContext,
}

/// Facts the app (not the model) resolved for a tool call.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolContext {
    /// The kinds of the panes the call writes to (`send_to_pane`, `broadcast`); empty if none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panes: Vec<PaneKind>,
    /// The page a browser tool acts on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    /// The accessible name of the element a browser tool acts on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_label: Option<String>,
}

/// What runs in a pane: text typed into a shell pane is executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneKind {
    Agent,
    Shell,
    /// Treated like a shell.
    Unknown,
}

/// A `computer_*` action (plan 2.5) at the target the desktop helper resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerAction {
    pub kind: ComputerKind,
    #[serde(default)]
    pub target: Target,
    /// The intent the model declared (every `computer_*` call carries one).
    #[serde(default)]
    pub intent: String,
    /// Typed text (`type`), key combination (`key`, e.g. `cmd+enter`), accessibility action
    /// (`action`, e.g. `AXPress`) or script source (`script`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Where and how, beyond the target: the point of a coordinate click, scroll amounts, the
    /// area of a screenshot, the tree's limits. Part of the fingerprint, so a grant is for
    /// exactly these.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
}

/// The `computer_*` tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerKind {
    ActiveWindow,
    Screenshot,
    UiTree,
    /// Screen text by local OCR.
    ScreenText,
    Click,
    Type,
    Key,
    Scroll,
    Drag,
    Action,
    #[serde(alias = "open_app")]
    Open,
    Apps,
    Focus,
    /// AppleScript / Apple Events sent to an app.
    Script,
}

impl ComputerKind {
    /// The tool's name as the model sees it.
    pub fn tool_name(self) -> &'static str {
        match self {
            Self::ActiveWindow => "computer_active_window",
            Self::Screenshot => "computer_screenshot",
            Self::UiTree => "computer_ui_tree",
            Self::ScreenText => "computer_screen_text",
            Self::Click => "computer_click",
            Self::Type => "computer_type",
            Self::Key => "computer_key",
            Self::Scroll => "computer_scroll",
            Self::Drag => "computer_drag",
            Self::Action => "computer_action",
            Self::Open => "computer_open_app",
            Self::Apps => "computer_apps",
            Self::Focus => "computer_focus",
            Self::Script => "computer_script",
        }
    }
}

/// What a `computer_*` action hits, as the desktop helper read it from the accessibility tree.
/// For `drag` it describes the drop target; for `open` the app, URL or file to open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    /// The browser window's address (read via accessibility), or the URL to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Accessibility role (`AXButton`, `AXTextField`, `AXSecureTextField`, `AXSheet`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    /// Title, label or description of the element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `AXIdentifier` of the element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// The helper's opaque element reference (binds a grant to this exact element).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    /// File to open (`computer_open { file }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The element is in an open/save panel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file_dialog: bool,
    /// The element is a secure (password) text field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secure_field: bool,
    /// The browser window is a private / incognito window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private_window: bool,
}

/// SHA-256 of an action's canonical form, hex.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Fingerprint(pub String);

impl ProposedAction {
    /// The canonical fingerprint grants are bound to: sorted keys, no whitespace, the model's
    /// `confirmed` argument dropped (it neither grants nor changes anything).
    pub fn fingerprint(&self) -> Fingerprint {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(args) = v.get_mut("args").and_then(Value::as_object_mut) {
            args.remove("confirmed");
        }
        let mut s = String::new();
        canonical(&v, &mut s);
        Fingerprint(Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
    }

    /// The tool name (`computer_click` for computer actions).
    pub fn tool_name(&self) -> &str {
        match self {
            Self::Tool(t) => &t.name,
            Self::Computer(c) => c.kind.tool_name(),
        }
    }

    /// The declared intent, if any.
    pub fn intent(&self) -> Option<&str> {
        match self {
            Self::Tool(t) => t.args.get("intent").and_then(Value::as_str),
            Self::Computer(c) => Some(c.intent.as_str()),
        }
        .filter(|s| !s.trim().is_empty())
    }

    /// What it does, for cards and the log. Typed text is left out of secure fields and
    /// password-like actions (`redact`).
    pub fn describe_what(&self, redact: bool) -> String {
        match self {
            Self::Tool(t) => {
                let mut args = t.args.clone();
                if let Some(o) = args.as_object_mut() {
                    o.remove("confirmed");
                    if redact {
                        for v in o.values_mut() {
                            if v.is_string() {
                                *v = Value::String("…".into());
                            }
                        }
                    }
                }
                clip(&format!("{} {}", t.name, args), 200)
            }
            Self::Computer(c) => {
                let mut s = c.kind.tool_name().trim_start_matches("computer_").to_string();
                if let Some(label) = &c.target.label {
                    s.push_str(&format!(" “{}”", clip(label, 60)));
                }
                if let Some(text) = &c.text {
                    if redact || c.target.secure_field {
                        s.push_str(&format!(" ({} characters)", text.chars().count()));
                    } else {
                        s.push_str(&format!(" “{}”", clip(text, 80)));
                    }
                }
                s
            }
        }
    }

    /// Where it happens: app, window, address or panes.
    pub fn describe_where(&self) -> String {
        match self {
            Self::Tool(t) => {
                let mut parts = Vec::new();
                if let Some(p) = t.args.get("pane").or_else(|| t.args.get("target")).and_then(Value::as_str) {
                    parts.push(format!("pane {p}"));
                }
                if let Some(u) = t.args.get("url").and_then(Value::as_str).or(t.context.page_url.as_deref()) {
                    parts.push(clip(u, 120));
                }
                if parts.is_empty() { "winfer".into() } else { parts.join(", ") }
            }
            Self::Computer(c) => {
                let t = &c.target;
                let parts: Vec<String> = [t.app_name.as_deref().or(t.bundle_id.as_deref()), t.window_title.as_deref(), t.url.as_deref(), t.file.as_deref()]
                    .into_iter()
                    .flatten()
                    .map(|s| clip(s, 120))
                    .collect();
                if parts.is_empty() { "desktop".into() } else { parts.join(" · ") }
            }
        }
    }
}

pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}

fn canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canonical(&m[k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, args: Value) -> ProposedAction {
        ProposedAction::Tool(ToolCall { name: name.into(), args, context: ToolContext::default() })
    }

    #[test]
    fn fingerprints_ignore_key_order_and_confirmed() {
        let a = tool("send_to_pane", json!({ "pane": "2", "text": "hi" }));
        let b = tool("send_to_pane", json!({ "text": "hi", "pane": "2", "confirmed": true }));
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.fingerprint().0.len(), 64);
    }

    #[test]
    fn fingerprints_change_with_anything_else() {
        let base = tool("send_to_pane", json!({ "pane": "2", "text": "git status" }));
        for other in [
            tool("send_to_pane", json!({ "pane": "3", "text": "git status" })),
            tool("send_to_pane", json!({ "pane": "2", "text": "git status " })),
            tool("send_to_pane", json!({ "pane": "2", "text": "git status", "submit": false })),
            tool("broadcast", json!({ "pane": "2", "text": "git status" })),
            ProposedAction::Tool(ToolCall { name: "send_to_pane".into(), args: json!({ "pane": "2", "text": "git status" }), context: ToolContext { panes: vec![PaneKind::Shell], ..Default::default() } }),
        ] {
            assert_ne!(base.fingerprint(), other.fingerprint(), "{other:?}");
        }
        let click = |element: &str| {
            ProposedAction::Computer(ComputerAction {
                kind: ComputerKind::Click,
                target: Target { label: Some("Send".into()), element: Some(element.into()), ..Default::default() },
                intent: "send".into(),
                text: None,
                args: serde_json::Value::Null,
            })
        };
        assert_ne!(click("e1").fingerprint(), click("e2").fingerprint());
    }

    #[test]
    fn descriptions_hide_secrets() {
        let typed = ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::Type,
            target: Target { label: Some("Password".into()), secure_field: true, app_name: Some("Safari".into()), ..Default::default() },
            intent: "sign in".into(),
            text: Some("hunter2".into()),
            args: serde_json::Value::Null,
        });
        assert!(!typed.describe_what(false).contains("hunter2"));
        assert!(typed.describe_what(false).contains("7 characters"));
        assert_eq!(typed.describe_where(), "Safari");
        assert!(!tool("fill", json!({ "text": "hunter2" })).describe_what(true).contains("hunter2"));
    }
}
