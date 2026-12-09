//! One folder, one workspace: a folder added several times (before adding checked for that)
//! comes back as one workspace on load. The others' panes, layout tiles and every saved
//! reference to their ids move onto the one kept, so no thread or chat is lost.

use super::Workspace;
use super::layout::{insert_dwindle, leaves};
use serde_json::{Map, Value};

/// A workspace that was merged into another: `(removed id, kept id)`.
pub type Merged = (String, String);

/// Merges this machine's workspaces that share a root folder (another machine's mirrors and the
/// hidden "No project" one are left alone). Kept: the active one, else the one with the most
/// panes, else the first in the list; it takes the place of the first of them. `ui` is the
/// saved `ui` object, rewritten to name the kept ids. Returns what was merged into what.
pub fn merge_duplicate_workspaces(workspaces: &mut Vec<Workspace>, ui: &mut Map<String, Value>, same: impl Fn(&str, &str) -> bool) -> Vec<Merged> {
    let active = ui.get("activeWorkspaceId").and_then(Value::as_str).map(str::to_string);
    // Groups of indices sharing a folder, in list order.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, w) in workspaces.iter().enumerate() {
        if !w.is_user_workspace() || w.root_dir.trim().is_empty() {
            continue;
        }
        match groups.iter_mut().find(|g| same(&workspaces[g[0]].root_dir, &w.root_dir)) {
            Some(g) => g.push(i),
            None => groups.push(vec![i]),
        }
    }
    let mut merged: Vec<Merged> = Vec::new();
    // Each slot of the list: the workspace that ends up there (None: it's merged away).
    let mut slots: Vec<Option<usize>> = (0..workspaces.len()).map(Some).collect();
    for g in groups.iter().filter(|g| g.len() > 1) {
        let kept = g
            .iter()
            .copied()
            .find(|&i| active.as_deref() == Some(workspaces[i].id.as_str()))
            .unwrap_or_else(|| *g.iter().max_by_key(|&&i| (workspaces[i].panes.len(), std::cmp::Reverse(i))).unwrap());
        for &i in g.iter().filter(|&&i| i != kept) {
            let gone = std::mem::take(&mut workspaces[i]);
            let into = &mut workspaces[kept];
            for id in gone.layout.as_ref().map(leaves).unwrap_or_default() {
                into.layout = Some(insert_dwindle(into.layout.as_ref(), &id, None));
            }
            for mut p in gone.panes {
                p.workspace_id = into.id.clone();
                into.panes.push(p);
            }
            merged.push((gone.id, into.id.clone()));
        }
        // The kept one takes the first one's place.
        for &i in g {
            slots[i] = None;
        }
        slots[g[0]] = Some(kept);
    }
    if merged.is_empty() {
        return merged;
    }
    let mut all: Vec<Option<Workspace>> = std::mem::take(workspaces).into_iter().map(Some).collect();
    *workspaces = slots.into_iter().flatten().filter_map(|i| all[i].take()).collect();
    let names: Vec<(String, String)> = workspaces.iter().map(|w| (w.id.clone(), w.name.clone())).collect();
    rewrite_ui(ui, &merged, &names);
    merged
}

/// Points every saved workspace id in `ui` at the kept workspace.
fn rewrite_ui(ui: &mut Map<String, Value>, merged: &[Merged], names: &[(String, String)]) {
    let kept_of = |id: &str| merged.iter().find(|(r, _)| r == id).map(|(_, k)| k.clone());
    if let Some(Value::String(id)) = ui.get_mut("activeWorkspaceId")
        && let Some(k) = kept_of(id)
    {
        *id = k;
    }
    let ids = |v: Option<&mut Value>, map: &dyn Fn(&str) -> Option<String>| {
        if let Some(Value::Array(list)) = v {
            let mut seen: Vec<Value> = Vec::new();
            for item in list.drain(..) {
                let item = match item.as_str().and_then(map) {
                    Some(k) => Value::String(k),
                    None => item,
                };
                if !seen.contains(&item) {
                    seen.push(item);
                }
            }
            *list = seen;
        }
    };
    ids(ui.get_mut("expandedWorkspaces"), &kept_of);
    // Objects keyed by workspace id: the kept one's own entry wins.
    let rekey = |v: Option<&mut Value>| {
        if let Some(Value::Object(map)) = v {
            for (removed, kept) in merged {
                if let Some(val) = map.remove(removed) {
                    map.entry(kept.clone()).or_insert(val);
                }
            }
        }
    };
    rekey(ui.get_mut("viewer").and_then(|v| v.get_mut("activeByProject")));
    rekey(ui.get_mut("worktrees").and_then(|v| v.get_mut("setupScripts")));
    if let Some(sidebar) = ui.get_mut(super::SIDEBAR_GROUP) {
        ids(sidebar.get_mut("expandedWorktrees"), &kept_of);
        // Section keys: "ws:<id>", "ws:ext:<id>".
        let section = |key: &str| -> Option<String> {
            let (prefix, id) = key.strip_prefix("ws:ext:").map(|id| ("ws:ext:", id)).or_else(|| key.strip_prefix("ws:").map(|id| ("ws:", id)))?;
            kept_of(id).map(|k| format!("{prefix}{k}"))
        };
        for key in ["collapsedSections", "expandedSections"] {
            ids(sidebar.get_mut(key), &section);
        }
    }
    ids(ui.get_mut(super::RECENT_WHERE_KEY), &kept_of);
    // Home's tasks: the workspace they run in, by id and by name.
    if let Some(Value::Array(tasks)) = ui.get_mut("home").and_then(|h| h.get_mut("tasks")) {
        for t in tasks {
            if let Some(k) = t.get("workspaceId").and_then(Value::as_str).and_then(kept_of) {
                if let Some((_, name)) = names.iter().find(|(id, _)| *id == k) {
                    t["workspace"] = Value::String(name.clone());
                }
                t["workspaceId"] = Value::String(k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppState, Pane};
    use serde_json::json;

    fn ws(id: &str, root: &str, panes: &[&str]) -> Workspace {
        let mut w = Workspace { id: id.into(), name: root.rsplit('/').next().unwrap_or(root).into(), root_dir: root.into(), use_worktrees: true, ..Default::default() };
        for p in panes {
            w.panes.push(Pane { id: (*p).into(), provider: "winfer".into(), cwd: root.into(), ..Default::default() });
            w.layout = Some(insert_dwindle(w.layout.as_ref(), p, None));
        }
        w
    }

    fn hydrated(workspaces: Vec<Workspace>, ui: Value) -> AppState {
        let mut s = AppState::default();
        s.hydrate(json!({ "workspaces": workspaces, "ui": ui }));
        s
    }

    #[test]
    fn two_duplicates_merge_into_one_keeping_panes_and_tasks() {
        let s = hydrated(
            vec![ws("ws-a", "/tmp/winfer-dedupe/quizzy", &["p1"]), ws("ws-home", "/tmp/winfer-dedupe/home", &["p0"]), ws("ws-b", "/tmp/winfer-dedupe/quizzy/", &["p2", "p3"])],
            json!({
                "activeWorkspaceId": "ws-a",
                "expandedWorkspaces": ["ws-a", "ws-b", "ws-home"],
                "viewer": { "activeByProject": { "ws-b": "README.md" } },
                "worktrees": { "setupScripts": { "ws-b": "pnpm i" } },
                "sidebar": { "collapsedSections": ["ws:ws-b", "ws:ws-a", "ready"], "expandedWorktrees": ["ws-b"] },
                "home": { "tasks": [{ "id": "t1", "workspace": "quizzy", "workspaceId": "ws-b", "panes": ["p2"] }, { "id": "t2", "workspaceId": "ws-home" }] },
                "recentWhere": ["ws-b", "ws-home", "ws-a"],
            }),
        );
        let user: Vec<&Workspace> = s.workspaces.iter().filter(|w| w.is_user_workspace()).collect();
        assert_eq!(user.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["ws-a", "ws-home"], "the kept one stays in the first one's place");
        let kept = user[0];
        assert_eq!(kept.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p1", "p2", "p3"]);
        assert!(kept.panes.iter().all(|p| p.workspace_id == "ws-a"));
        assert_eq!(leaves(kept.layout.as_ref().unwrap()), ["p1", "p2", "p3"], "every pane keeps a tile");
        assert_eq!(s.active_workspace_id, "ws-a");
        assert_eq!(s.expanded_workspaces, ["ws-a", "ws-home"]);
        assert_eq!(s.viewer.active_by_project.get("ws-a").map(String::as_str), Some("README.md"));
        assert_eq!(s.workspace_setup_script("ws-a").as_deref(), Some("pnpm i"));
        assert_eq!(s.rest["sidebar"]["collapsedSections"], json!(["ws:ws-a", "ready"]));
        assert_eq!(s.rest["sidebar"]["expandedWorktrees"], json!(["ws-a"]));
        assert_eq!(s.rest["home"]["tasks"][0]["workspaceId"], "ws-a");
        assert_eq!(s.rest["home"]["tasks"][1]["workspaceId"], "ws-home");
        assert_eq!(s.recent_where(), ["ws-a", "ws-home"]);

        // Saved and loaded again: the same, and a pane added later lands in the kept one.
        let mut again = AppState::default();
        again.hydrate(s.snapshot());
        assert_eq!(again.workspaces.iter().filter(|w| w.is_user_workspace()).count(), 2);
        assert_eq!(again.pane("p3").map(|p| p.workspace_id.as_str()), Some("ws-a"));
        let id = again.add_pane("winfer", crate::model::AddPane { workspace_id: Some("ws-a".into()), ..Default::default() });
        assert_eq!(again.pane(&id).map(|p| p.workspace_id.as_str()), Some("ws-a"));
    }

    #[test]
    fn keeps_the_active_one_else_the_one_with_most_panes() {
        let s = hydrated(vec![ws("ws-a", "/tmp/winfer-dedupe/x", &["p1"]), ws("ws-b", "/tmp/winfer-dedupe/x", &["p2", "p3"])], json!({ "activeWorkspaceId": "ws-b" }));
        assert_eq!(s.workspaces.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["ws-b"]);
        assert_eq!(s.workspaces[0].panes.len(), 3);

        let s = hydrated(vec![ws("ws-home", "/tmp/winfer-dedupe/home", &[]), ws("ws-a", "/tmp/winfer-dedupe/x", &[]), ws("ws-b", "/tmp/winfer-dedupe/x", &["p2"])], json!({ "activeWorkspaceId": "ws-home" }));
        assert_eq!(s.workspaces.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["ws-home", "ws-b"]);
    }

    #[test]
    fn nothing_changes_without_duplicates_or_for_other_machines() {
        let mut workspaces = vec![ws("ws-a", "/tmp/winfer-dedupe/a", &["p1"]), ws("ws-b", "/tmp/winfer-dedupe/b", &["p2"])];
        let mut ui = json!({ "activeWorkspaceId": "ws-b", "expandedWorkspaces": ["ws-a"] }).as_object().unwrap().clone();
        let before = (serde_json::to_value(&workspaces).unwrap(), ui.clone());
        assert!(merge_duplicate_workspaces(&mut workspaces, &mut ui, crate::folders::same_folder).is_empty());
        assert_eq!((serde_json::to_value(&workspaces).unwrap(), ui), before);

        // Two machines' workspaces of the same path, and "No project", stay apart.
        let s = hydrated(
            vec![ws("ws-a", "/tmp/winfer-dedupe/a", &["p1"]), ws("ws-m1", "/tmp/winfer-dedupe/a", &["p2"]), ws("ws-m2", "/tmp/winfer-dedupe/a", &["p3"]), ws(crate::model::NO_PROJECT_WORKSPACE_ID, "~", &[])],
            json!({ "remoteWorkspaces": { "ws-m1": { "peer": "mac-1", "workspace": "r1" }, "ws-m2": { "peer": "mac-2", "workspace": "r2" } } }),
        );
        assert_eq!(s.workspaces.len(), 4);
    }
}
