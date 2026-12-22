//! winfer's batch `edit` for Claude Code, whose own Edit makes one replacement per call: winfer's
//! MCP server offers it, and calls run here, in winfer code's process, through the same server as
//! `bg`. Claude Code's file checkpoints don't see these changes, so they're kept for /undo.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::tools::{self, Outcome};

/// Env var on winfer's MCP server telling it to offer `edit`.
pub const CODE_EDIT_ENV: &str = "WINFER_CODE_EDIT";

/// The tool's name in Claude Code.
pub const CLAUDE_NAME: &str = "mcp__winfer__edit";

/// Told to Claude Code when it has the tool (it would go on with its own Edit otherwise).
pub const PROMPT: &str = "Edit files with the `mcp__winfer__edit` tool: collect every change you're about to make, in one file or several, and send them in a single call (its `edits` list). Use the built-in Edit only when that tool is missing. After an `mcp__winfer__edit` call there's no need to read the files again.";

/// `edit` as an MCP tool. Claude Code defers MCP tools behind a tool search; this one is needed
/// all the time.
pub fn mcp_tool() -> Value {
    let mut properties = tools::edit_properties();
    // Not "absolute": agents then look the folder up with `$PWD` or loops in the shell, which
    // Claude Code asks the user about.
    properties["path"]["description"] = json!("as grep prints it: relative to the session's working folder, or absolute");
    json!({
        "name": "edit",
        "description": tools::EDIT_DESCRIPTION,
        "_meta": { "anthropic/alwaysLoad": true },
        "inputSchema": { "type": "object", "properties": properties, "required": ["path", "edits"] }
    })
}

/// A file one call changed.
struct Change {
    seq: u64,
    path: PathBuf,
    before: String,
    after: [u8; 32],
}

/// Each owner's changes, oldest first.
fn journal() -> &'static Mutex<HashMap<String, Vec<Change>>> {
    static J: OnceLock<Mutex<HashMap<String, Vec<Change>>>> = OnceLock::new();
    J.get_or_init(Mutex::default)
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Changes made from now on are at or after this mark (see [`undo`]).
pub fn mark() -> u64 {
    NEXT.load(Ordering::SeqCst)
}

fn hash(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// Runs an `edit` call for `owner`'s agent.
pub fn run(args: &Value, cwd: &Path, owner: &str) -> Outcome {
    if super::bg::read_only(owner) {
        return Outcome::err(PLAN_MODE);
    }
    // Held while editing: calls sent side by side may change the same file.
    let mut journal = journal().lock().unwrap();
    match tools::edit_files(cwd, args) {
        Ok((files, out)) => {
            let seq = NEXT.fetch_add(1, Ordering::SeqCst);
            let changes = files.into_iter().map(|f| Change { seq, after: hash(&f.new), path: f.path, before: f.old });
            journal.entry(owner.to_string()).or_default().extend(changes);
            if let Some(diff) = &out.diff {
                let mut diffs = diffs().lock().unwrap();
                // Those never fetched (the turn was stopped) don't pile up.
                if diffs.len() >= 64 {
                    diffs.remove(0);
                }
                diffs.push((owner.to_string(), args.clone(), diff.clone()));
            }
            out
        }
        Err(e) => Outcome::err(e),
    }
}

/// Diffs of finished calls (owner, arguments, diff) until their tool cards take them: Claude Code
/// only passes the call's text on.
fn diffs() -> &'static Mutex<Vec<(String, Value, String)>> {
    static D: OnceLock<Mutex<Vec<(String, Value, String)>>> = OnceLock::new();
    D.get_or_init(Mutex::default)
}

/// The diff of `owner`'s oldest finished call with these arguments, once.
pub fn take_diff(owner: &str, args: &Value) -> Option<String> {
    let mut diffs = diffs().lock().unwrap();
    let at = diffs.iter().position(|(o, a, _)| o == owner && a == args)?;
    Some(diffs.remove(at).2)
}

pub const PLAN_MODE: &str = "Plan mode is on: files can't be edited. Describe the change in the plan instead.";

/// What [`undo`] did, as paths.
#[derive(Debug, Default, PartialEq)]
pub struct Undone {
    pub restored: Vec<PathBuf>,
    /// Changed again since, by someone else: left alone.
    pub kept: Vec<PathBuf>,
}

/// Takes back `owner`'s changes since `mark`, newest first. Runs after Claude Code rewound its own
/// edits (`rewound`: the files it put back), so a change is only taken back while the file is as
/// that change left it: one Claude Code already took further back stays there.
pub fn undo(owner: &str, mark: u64, rewound: &[PathBuf]) -> Undone {
    let mut out = Undone::default();
    let journal = journal().lock().unwrap();
    for c in journal.get(owner).into_iter().flatten().rev().filter(|c| c.seq >= mark) {
        let current = std::fs::read_to_string(&c.path).ok();
        if current.as_deref() == Some(&c.before) {
            continue;
        }
        if current.is_some_and(|t| hash(&t) == c.after) && std::fs::write(&c.path, &c.before).is_ok() {
            out.kept.retain(|p| *p != c.path);
            if !out.restored.contains(&c.path) {
                out.restored.push(c.path.clone());
            }
        } else if !rewound.contains(&c.path) && !out.kept.contains(&c.path) {
            out.kept.push(c.path.clone());
        }
    }
    out
}

/// Drops `owner`'s changes since `mark`: their turn is gone.
pub fn forget(owner: &str, mark: u64) {
    let mut journal = journal().lock().unwrap();
    if let Some(changes) = journal.get_mut(owner) {
        changes.retain(|c| c.seq < mark);
        if changes.is_empty() {
            journal.remove(owner);
        }
    }
}

/// Whether an `edit` call stays within what Claude Code's accept-edits mode allows unasked: files
/// in the working folder, none of them hidden (`.git`, `.claude`, `.env`, …).
pub fn in_workspace(cwd: &Path, args: &Value) -> bool {
    let Ok(root) = cwd.canonicalize() else { return false };
    let paths = tools::edit_paths(cwd, args);
    !paths.is_empty()
        && paths.iter().all(|p| {
            let Ok(p) = p.canonicalize() else { return false };
            p.strip_prefix(&root).is_ok_and(|rel| !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')))
        })
}

/// Whether the user's Claude Code settings have rules or hooks for its own file tools. Those
/// don't apply to an MCP tool, so the batch `edit` isn't offered then.
pub fn guarded(cwd: &Path, config: Option<&Path>) -> bool {
    let project = cwd.join(".claude");
    let managed = if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else if cfg!(windows) {
        "C:\\Program Files\\ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    [config.map(|c| c.join("settings.json")), Some(project.join("settings.json")), Some(project.join("settings.local.json")), Some(Path::new(managed).join("managed-settings.json"))]
        .into_iter()
        .flatten()
        .filter_map(|p| serde_json::from_str::<Value>(&std::fs::read_to_string(p).ok()?).ok())
        .any(|settings| guards_files(&settings))
}

fn guards_files(settings: &Value) -> bool {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let rules = ["deny", "ask"].iter().flat_map(|k| list(&settings["permissions"][*k]));
    let hooks = ["PreToolUse", "PostToolUse"].iter().flat_map(|k| list(&settings["hooks"][*k]));
    rules.into_iter().any(|r| r.as_str().is_some_and(|r| ["Edit", "Write", "MultiEdit", "Read"].contains(&r.split('(').next().unwrap_or("").trim())))
        || hooks.into_iter().any(|h| h["matcher"].as_str().is_some_and(|m| m.contains("Edit") || m.contains("Write")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("winfer-edits-{name}-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn change(d: &Path, owner: &str, old: &str, new: &str) {
        let out = run(&json!({ "path": d.join("a.txt"), "edits": [{ "old": old, "new": new }] }), d, owner);
        assert!(out.ok, "{}", out.output);
    }

    #[test]
    fn undo_takes_back_a_turns_changes_around_claudes_own() {
        let d = tempdir("undo");
        let file = d.join("a.txt");
        let read = || std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, "a").unwrap();
        change(&d, "e1", "a", "b");
        let turn = mark();
        change(&d, "e1", "b", "c");
        change(&d, "e1", "c", "d");
        // Only the turn's changes, in reverse.
        assert_eq!(undo("e1", turn, &[]), Undone { restored: vec![file.clone()], kept: vec![] });
        assert_eq!(read(), "b");
        forget("e1", turn);
        // Claude Code edited first and rewound to before that: its state is the older one.
        std::fs::write(&file, "native").unwrap();
        let turn = mark();
        change(&d, "e1", "native", "batch");
        std::fs::write(&file, "b").unwrap();
        assert_eq!(undo("e1", turn, &[file.clone()]), Undone::default());
        assert_eq!(read(), "b");
        forget("e1", turn);
        // Someone else changed it since: kept.
        let turn = mark();
        change(&d, "e1", "b", "c");
        std::fs::write(&file, "mine").unwrap();
        assert_eq!(undo("e1", turn, &[]), Undone { restored: vec![], kept: vec![file.clone()] });
        assert_eq!(read(), "mine");
        forget("e1", 0);
        assert!(!journal().lock().unwrap().contains_key("e1"));
    }

    #[test]
    fn plan_modes_refuse_edits() {
        use crate::harness::event::Mode;
        let d = tempdir("plan");
        std::fs::write(d.join("a.txt"), "a").unwrap();
        crate::harness::bg::set_mode("e-plan", Mode::Plan);
        let args = json!({ "path": "a.txt", "edits": [{ "old": "a", "new": "b" }] });
        assert!(!run(&args, &d, "e-plan").ok);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "a");
        crate::harness::bg::set_mode("e-plan", Mode::Ask);
        assert!(run(&args, &d, "e-plan").ok);
    }

    #[test]
    fn only_plain_workspace_files_go_unasked() {
        let d = tempdir("inside");
        let other = tempdir("outside");
        std::fs::write(d.join("a.txt"), "").unwrap();
        std::fs::write(d.join(".env"), "").unwrap();
        std::fs::write(other.join("b.txt"), "").unwrap();
        let edits = |second: Value| json!({ "path": "a.txt", "edits": [{ "old": "a", "new": "b" }, { "path": second, "old": "a", "new": "b" }] });
        assert!(in_workspace(&d, &edits(json!(d.join("a.txt")))));
        assert!(!in_workspace(&d, &edits(json!(".env"))));
        assert!(!in_workspace(&d, &edits(json!(other.join("b.txt")))));
        assert!(!in_workspace(&d, &json!({})));
    }

    #[test]
    fn rules_and_hooks_for_claudes_file_tools_are_noticed() {
        assert!(guards_files(&json!({ "permissions": { "deny": ["Edit(.env)"] } })));
        assert!(guards_files(&json!({ "permissions": { "ask": ["Write"] } })));
        assert!(guards_files(&json!({ "hooks": { "PostToolUse": [{ "matcher": "Write|Edit", "hooks": [] }] } })));
        assert!(!guards_files(&json!({ "permissions": { "deny": ["Bash(rm *)"], "allow": ["Edit"] }, "hooks": { "PreToolUse": [{ "matcher": "Bash" }, {}] } })));
    }
}
