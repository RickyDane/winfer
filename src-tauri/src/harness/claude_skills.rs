//! The skills on disk: what `/name` can run in each backend, read from `~/.claude/skills`, enabled
//! Claude Code plugins and Codex's skill folders.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSkill {
    /// `name` for `~/.claude/skills/<name>`, `plugin:name` for a plugin's.
    pub id: String,
    pub name: String,
    pub description: String,
    /// `user` or the plugin's name.
    pub source: String,
    pub dir: PathBuf,
}

fn skill_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<_> = entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, dir)| !name.starts_with('.') && dir.join("SKILL.md").is_file())
        .collect();
    out.sort();
    out
}

fn describe(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("SKILL.md")).map(|t| crate::skills::front_matter(&t).1).unwrap_or_default()
}

/// Install folders of the user's enabled Claude Code plugins, by plugin name.
fn enabled_plugins(home: &Path) -> Vec<(String, PathBuf)> {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let enabled = read(home.join(".claude/settings.json")).and_then(|s| s.get("enabledPlugins").cloned());
    let Some(Value::Object(enabled)) = enabled else { return Vec::new() };
    let installed = read(home.join(".claude/plugins/installed_plugins.json"));
    let mut out = Vec::new();
    for (key, on) in enabled {
        if on != Value::Bool(true) {
            continue;
        }
        let path = installed
            .as_ref()
            .and_then(|i| i.pointer(&format!("/plugins/{}", key.replace('~', "~0").replace('/', "~1"))))
            .and_then(|v| v.as_array()?.first()?.get("installPath")?.as_str().map(PathBuf::from));
        if let Some(path) = path {
            out.push((key.split('@').next().unwrap_or(&key).to_string(), path));
        }
    }
    out.sort();
    out
}

/// The skills in `~/.claude/skills` and in the user's enabled plugins.
pub fn available_in(home: &Path) -> Vec<ClaudeSkill> {
    let mut out: Vec<ClaudeSkill> = skill_dirs(&home.join(".claude/skills"))
        .into_iter()
        .map(|(name, dir)| ClaudeSkill { id: name.clone(), description: describe(&dir), name, source: "user".into(), dir })
        .collect();
    for (plugin, root) in enabled_plugins(home) {
        for (name, dir) in skill_dirs(&root.join("skills")) {
            out.push(ClaudeSkill { id: format!("{plugin}:{name}"), description: describe(&dir), name, source: plugin.clone(), dir });
        }
    }
    out
}

pub fn available() -> Vec<ClaudeSkill> {
    dirs::home_dir().map(|h| available_in(&h)).unwrap_or_default()
}

/// The skills in one folder (e.g. a project's `.claude/skills`), labelled `source`.
pub fn in_dir(root: &Path, source: &str) -> Vec<ClaudeSkill> {
    skill_dirs(root)
        .into_iter()
        .map(|(name, dir)| ClaudeSkill { id: name.clone(), description: describe(&dir), name, source: source.into(), dir })
        .collect()
}

/// The user skill folders Codex loads (its bundled `.system` skills are left out).
const CODEX_DIRS: &[&str] = &[".codex/skills", ".agents/skills"];

/// The skills Codex loads from the user's folders, id `codex:name`. A name can come twice (once per folder).
pub fn codex_in(home: &Path) -> Vec<ClaudeSkill> {
    CODEX_DIRS
        .iter()
        .flat_map(|d| skill_dirs(&home.join(d)))
        .map(|(name, dir)| ClaudeSkill { id: format!("codex:{name}"), description: describe(&dir), name, source: "codex".into(), dir })
        .collect()
}

/// The skills to pick from in Settings: Claude Code's, then the Codex ones it has no skill of that name for.
pub fn pickable_in(home: &Path) -> Vec<ClaudeSkill> {
    let mut out = available_in(home);
    for skill in codex_in(home) {
        if !out.iter().any(|o| o.name == skill.name) {
            out.push(skill);
        }
    }
    out
}

/// The skills winfer's own agent loop (ChatGPT, local and OpenAI-compatible models) offers as
/// `/name`: the user's Claude Code and Codex skills, then the project's. First name wins.
pub fn harness_in(home: &Path, cwd: &Path) -> Vec<ClaudeSkill> {
    let mut out = pickable_in(home);
    for dir in [".claude/skills", ".agents/skills"] {
        for skill in in_dir(&cwd.join(dir), "project") {
            if !out.iter().any(|o| o.name == skill.name) {
                out.push(skill);
            }
        }
    }
    out
}

/// What the model gets for `/name args` in winfer's own agent loop. Those models have no skill
/// tool, so the SKILL.md itself goes into the message (the CLIs load it themselves from `/name`).
/// `None` when no skill of that name exists.
pub fn expand_in(home: &Path, cwd: &Path, name: &str, args: &str) -> Option<String> {
    let skill = harness_in(home, cwd).into_iter().find(|s| s.name == name)?;
    let body = std::fs::read_to_string(skill.dir.join("SKILL.md")).ok()?;
    let request = if args.trim().is_empty() { "Run this skill now, following its instructions." } else { args.trim() };
    Some(format!(
        "The user invoked the skill /{name}. Its instructions (SKILL.md, from {}; resolve relative paths there):\n\n<skill name=\"{name}\">\n{}\n</skill>\n\n{request}",
        skill.dir.display(),
        body.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(dir: &Path, desc: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: x\ndescription: {desc}\n---\nbody")).unwrap();
    }

    #[test]
    fn finds_user_and_enabled_plugin_skills() {
        let home = std::env::temp_dir().join(format!("winfer-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        skill(&home.join(".claude/skills/graphify"), "Graphs");
        skill(&home.join(".claude/skills/caveman"), "User caveman");
        let plugin = home.join("cache/caveman");
        skill(&plugin.join("skills/caveman"), "Talk less");
        skill(&home.join("cache/off/skills/nope"), "Disabled");
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        std::fs::write(home.join(".claude/settings.json"), r#"{"enabledPlugins":{"caveman@caveman":true,"off@x":false}}"#).unwrap();
        std::fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            serde_json::json!({ "plugins": {
                "caveman@caveman": [{ "installPath": plugin }],
                "off@x": [{ "installPath": home.join("cache/off") }],
            }})
            .to_string(),
        )
        .unwrap();

        let all = available_in(&home);
        let ids: Vec<_> = all.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["caveman", "graphify", "caveman:caveman"]);
        assert_eq!(all[2].description, "Talk less");

        let _ = std::fs::remove_dir_all(&home);
    }
}
