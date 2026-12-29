//! Pinned tabs: first in the strip, as icons only. This machine's are kept in the settings
//! (`ui.browser.pinnedTabs`, by workspace) and opened again when the workspace's browser starts.

use gpui_kit::Context;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

use super::{BrowserPanel, Tab, ops, order_tabs, parse_tab_url};
use crate::model::BROWSER_SETTINGS_GROUP;

const KEY: &str = "pinnedTabs";

pub(super) struct Pin {
    tab: String,
    workspace: String,
    /// The last page it showed: a tab that is still opening has none.
    url: String,
}

#[derive(Default)]
pub(super) struct Pins {
    /// In the order they were pinned.
    list: Vec<Pin>,
    /// Workspaces whose saved pins were opened again since their browser started, and those
    /// where that is still going on (nothing is saved meanwhile: it would be half of them).
    restored: HashSet<String>,
    restoring: HashSet<String>,
    /// Pinned tabs the user is closing. Others that go (the browser ended) stay saved.
    closing: HashSet<String>,
}

impl Pins {
    pub fn contains(&self, tab: &str) -> bool {
        self.list.iter().any(|p| p.tab == tab)
    }

    pub fn ids(&self) -> Vec<String> {
        self.list.iter().map(|p| p.tab.clone()).collect()
    }

    pub fn closing(&mut self, tab: &str) {
        if self.contains(tab) {
            self.closing.insert(tab.to_string());
        }
    }

    fn add(&mut self, workspace: &str, tab: &str, url: &str) {
        if !self.contains(tab) {
            self.list.push(Pin { tab: tab.into(), workspace: workspace.into(), url: page(url).unwrap_or_default() });
        }
    }

    /// Takes in what tabs the workspace has now; whether what's saved has to change.
    fn update(&mut self, workspace: &str, tabs: &[Tab]) -> bool {
        let mut changed = false;
        let closing = &mut self.closing;
        self.list.retain_mut(|p| {
            if p.workspace != workspace {
                return true;
            }
            let Some(tab) = tabs.iter().find(|t| t.id == p.tab) else {
                changed |= closing.remove(&p.tab);
                return false;
            };
            if let Some(url) = page(&tab.url).filter(|u| *u != p.url) {
                p.url = url;
                changed = true;
            }
            true
        });
        if tabs.is_empty() {
            // Its browser ended: they're opened again with the next one.
            self.restored.remove(workspace);
        }
        changed
    }

    fn urls(&self, workspace: &str) -> Vec<&str> {
        self.list.iter().filter(|p| p.workspace == workspace && !p.url.is_empty()).map(|p| p.url.as_str()).collect()
    }
}

/// A URL that can be opened again.
fn page(url: &str) -> Option<String> {
    parse_tab_url(url).map(|_| url.to_string())
}

fn saved(rest: &Map<String, Value>, workspace: &str) -> Vec<String> {
    let list = rest.get(BROWSER_SETTINGS_GROUP).and_then(|b| b.get(KEY)).and_then(|p| p.get(workspace)).and_then(Value::as_array);
    list.into_iter().flatten().filter_map(|u| page(u.as_str()?)).collect()
}

fn save(rest: &mut Map<String, Value>, workspace: &str, urls: &[&str]) {
    let group = rest.entry(BROWSER_SETTINGS_GROUP.to_string()).or_insert_with(|| json!({}));
    if !group.is_object() {
        *group = json!({});
    }
    let all = group.as_object_mut().expect("object").entry(KEY).or_insert_with(|| json!({}));
    if !all.is_object() {
        *all = json!({});
    }
    let all = all.as_object_mut().expect("object");
    if urls.is_empty() {
        all.remove(workspace);
    } else {
        all.insert(workspace.to_string(), json!(urls));
    }
}

impl BrowserPanel {
    pub(super) fn pin_tab(&mut self, workspace: &str, tab: &str, pinned: bool, cx: &mut Context<Self>) {
        if pinned {
            let url = self.tabs.get(workspace).and_then(|tabs| tabs.iter().find(|t| t.id == tab)).map(|t| t.url.clone()).unwrap_or_default();
            self.pins.add(workspace, tab, &url);
        } else {
            self.pins.list.retain(|p| p.tab != tab);
        }
        self.reorder_tabs(workspace);
        self.save_pins(workspace, cx);
        cx.notify();
    }

    fn reorder_tabs(&mut self, workspace: &str) {
        if let Some(tabs) = self.tabs.get_mut(workspace) {
            order_tabs(tabs, &self.pins.ids(), self.listed_tabs.get(workspace).map_or(&[], Vec::as_slice));
        }
    }

    /// Another machine's tabs aren't this one's to open again.
    fn save_pins(&mut self, workspace: &str, cx: &mut Context<Self>) {
        if ops::is_remote(workspace) || self.pins.restoring.contains(workspace) {
            return;
        }
        let urls = self.pins.urls(workspace);
        self.state.update(cx, |s, cx| {
            save(&mut s.rest, workspace, &urls);
            cx.notify();
        });
    }

    /// The workspace's browser listed `tabs`: keeps the pins up to date, and opens the saved ones
    /// when it just started.
    pub(super) fn pins_seen(&mut self, workspace: &str, tabs: &[Tab], cx: &mut Context<Self>) {
        if self.pins.update(workspace, tabs) {
            self.save_pins(workspace, cx);
        }
        if tabs.is_empty() || ops::is_remote(workspace) || !self.pins.restored.insert(workspace.to_string()) {
            return;
        }
        let urls = saved(&self.state.read(cx).rest, workspace);
        if urls.is_empty() || !self.pins.restoring.insert(workspace.to_string()) {
            return;
        }
        let workspace = workspace.to_string();
        cx.spawn(async move |this, cx| {
            let mut all = true;
            for url in urls {
                let (ws, u) = (workspace.clone(), url.clone());
                let opened = tauri::async_runtime::spawn(async move { ops::new_tab(ws, u).await }).await.ok().and_then(Result::ok);
                let Some(tab) = opened else {
                    all = false;
                    continue;
                };
                let added = this.update(cx, |this, cx| {
                    this.pins.add(&workspace, &tab, &url);
                    this.reorder_tabs(&workspace);
                    cx.notify();
                });
                if added.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.pins.restoring.remove(&workspace);
                // One that didn't open stays saved for the next start.
                if all {
                    this.save_pins(&workspace, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: see `bookmarks`.
    use super::{Map, Pins, Tab, save, saved};

    fn tab(id: &str, url: &str) -> Tab {
        Tab { id: id.into(), url: url.into(), ..Default::default() }
    }

    #[test]
    fn pins_follow_their_page_and_leave_only_when_closed() {
        let mut pins = Pins::default();
        pins.add("w", "a", "https://a.com/");
        pins.add("w", "b", "about:blank");
        pins.add("other", "c", "https://c.com/");
        assert_eq!(pins.urls("w"), ["https://a.com/"], "nothing to open again for a blank tab");

        assert!(pins.update("w", &[tab("a", "https://a.com/x"), tab("b", "https://b.com/")]));
        assert_eq!(pins.urls("w"), ["https://a.com/x", "https://b.com/"]);
        assert!(!pins.update("w", &[tab("a", "about:blank"), tab("b", "https://b.com/")]), "keeps the last page");

        pins.closing("a");
        assert!(pins.update("w", &[tab("b", "https://b.com/")]));
        assert_eq!(pins.ids(), ["b", "c"]);

        // The browser ended: not a change to what's saved, and opened again with the next one.
        pins.restored.insert("w".into());
        assert!(!pins.update("w", &[]));
        assert!(!pins.restored.contains("w") && pins.ids() == ["c"]);
    }

    #[test]
    fn pins_are_saved_by_workspace() {
        let mut rest = Map::new();
        save(&mut rest, "w", &["https://a.com/", "http://localhost:3000/"]);
        save(&mut rest, "v", &["https://b.com/"]);
        assert_eq!(saved(&rest, "w"), ["https://a.com/", "http://localhost:3000/"]);
        save(&mut rest, "w", &[]);
        assert!(saved(&rest, "w").is_empty());
        assert_eq!(saved(&rest, "v"), ["https://b.com/"]);
    }
}
