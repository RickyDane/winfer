//! Settings → Plugins in three tabs (mockups/settings-overhaul/plugins.html): Installed (with
//! updates), Discover (the store) and Options (title-bar names, your own plugins).

use crate::theme::{H_BTN, H_BTN_SM, ICON, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, SP_7, T_MD, T_SM, T_XS};
use super::plugins::matches_search;
use super::settings_kit::{PageTab, SECTION_GAP, alpha, badge, card, card_grid, empty_full, field, grid_cols, orow, page_col, plain_icon, rows, sect, srow, tab_count, tab_dot};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::Value;
use std::collections::HashMap as Map;
use std::time::Instant;
use winfer_backend::plugins as backend_plugins;

fn trust_warning(name: &str) -> String {
    format!("“{name}” runs its own code with full access to your files, terminals and network. Only turn on plugins you trust.")
}

/// What a plugin adds, each with its icon: tools, agents, recipes and code of its own.
fn adds_of(plugin: &Value) -> Vec<(IconName, String)> {
    let m = &plugin["manifest"];
    if !m.is_object() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    for (key, one, icon) in [("tools", "tool", IconName::Wrench), ("providers", "agent", IconName::Bot), ("recipes", "recipe", IconName::BookOpen)] {
        let n = m[key].as_array().map_or(0, Vec::len);
        if n > 0 {
            parts.push((icon, format!("{n} {one}{}", if n == 1 { "" } else { "s" })));
        }
    }
    if m["main"].is_string() {
        parts.push((IconName::Code, "code".to_string()));
    }
    parts
}

/// The most used tags among plugins left to install, as filters.
pub fn top_tags(entries: &[Value]) -> Vec<String> {
    let mut counts: Map<String, usize> = Map::new();
    for t in entries.iter().flat_map(|e| e["tags"].as_array().into_iter().flatten()).filter_map(Value::as_str) {
        *counts.entry(t.to_string()).or_default() += 1;
    }
    let mut tags: Vec<(String, usize)> = counts.into_iter().filter(|(_, n)| *n > 1).collect();
    tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    tags.into_iter().take(8).map(|t| t.0).collect()
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// A steady color for a plugin or skill, from its id (they have no icons of their own).
pub(super) fn tint_of(id: &str) -> Hsla {
    const TINTS: [&str; 8] = ["#7c8cff", "#4f8cff", "#25a28f", "#f5b544", "#fb7185", "#a78bfa", "#38bdf8", "#7ee787"];
    let h = id.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    crate::theme::hex(TINTS[h as usize % TINTS.len()])
}

/// A plugin's icon, from the main thing it adds.
fn plugin_icon(plugin: &Value) -> IconName {
    let m = &plugin["manifest"];
    let has = |k: &str| m[k].as_array().is_some_and(|a| !a.is_empty());
    if has("providers") {
        IconName::Bot
    } else if has("tools") {
        IconName::Wrench
    } else if has("recipes") {
        IconName::BookOpen
    } else if m["main"].is_string() {
        IconName::Code
    } else {
        IconName::Puzzle
    }
}

/// "just now", "4 min ago", "2 h ago".
fn ago(at: Instant) -> String {
    match at.elapsed().as_secs() {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Btn {
    /// Accent fill.
    Primary,
    /// Hairline outline.
    Plain,
    /// Text only, fills on hover.
    Ghost,
}

/// A button in the settings look (28px; 24px with `small`): accent, hairline or quiet.
pub(super) fn button(c: Colors, id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>, style: Btn, enabled: bool, small: bool) -> Stateful<Div> {
    let d = div().id(id).flex_shrink_0().flex().items_center().justify_center().gap(SP_3).h(if small { H_BTN_SM } else { H_BTN }).px(if small { SP_4 } else { SP_5 }).rounded(R_SM).text_size(T_SM).whitespace_nowrap();
    let d = match style {
        Btn::Primary => d.bg(c.accent).text_color(c.on_accent).font_weight(FontWeight::MEDIUM),
        Btn::Plain => d.border_1().border_color(c.border_strong).text_color(c.fg),
        Btn::Ghost => d.text_color(c.muted),
    };
    d.when(enabled, |d| d.cursor_pointer().hover(move |d| match style {
        Btn::Primary => d.opacity(0.9),
        Btn::Plain => d.bg(c.hover),
        Btn::Ghost => d.bg(c.hover).text_color(c.fg),
    }))
    .when(!enabled, |d| d.opacity(0.45))
    .when_some(icon, |d, i| d.child(Icon::new(i).size(ICON_XS)))
    .child(label.into())
}

/// How wide a list's search field is (the mockup's `lbar`).
pub(super) const SEARCH_W: f32 = 260.0;

/// A list's bar: its search field and an optional count after it; add filters or actions.
pub(super) fn search_field(c: Colors, input: &Entity<InputState>, right: Option<String>) -> Div {
    div().flex().items_center().gap(SP_6).min_w_0()
        .child(field(c, SEARCH_W).pl(SP_4).text_color(c.subtle)
            .child(Icon::new(IconName::Search).size(ICON_XS))
            .child(div().flex_1().min_w_0().child(Input::new(input).appearance(false).text_size(T_SM))))
        .when_some(right, |d, t| d.child(div().flex_shrink_0().text_size(T_SM).text_color(c.muted).whitespace_nowrap().child(t)))
}

/// A quiet line under or over a list (the mockup's `foot`): small icon and text.
pub(super) fn note(c: Colors, icon: IconName, text: impl Into<SharedString>) -> Div {
    div().flex().items_start().gap(SP_3).text_size(T_XS).text_color(c.subtle)
        .child(div().flex_shrink_0().mt(SP_1).child(Icon::new(icon).size(ICON_XS)))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// An update banner: a faint accent strip with text and one button.
pub(super) fn update_banner(c: Colors, text: String, action: impl IntoElement) -> Div {
    div().flex().items_center().gap(SP_5).pl(SP_6).pr(SP_4).py(SP_4).rounded(R_MD).bg(alpha(c.accent, 0.08)).text_size(T_SM).text_color(c.fg)
        .child(Icon::new(IconName::Download).size(ICON_SM).flex_shrink_0().text_color(c.accent))
        .child(div().flex_1().min_w_0().child(text))
        .child(action)
}

/// A pill that filters a list (tags): a quiet fill when on.
fn filter_chip(c: Colors, id: SharedString, label: String, on: bool) -> Stateful<Div> {
    div().id(id).flex().flex_shrink_0().h(H_BTN_SM).items_center().rounded_full().px(SP_5).border_1().text_size(T_SM).cursor_pointer().whitespace_nowrap()
        .when(on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg))
        .when(!on, |d| d.border_color(c.border).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
        .child(label)
}

/// A section without a title (the mockup's bare sections): spaced like one.
pub(super) fn bare(gap: Pixels) -> Div {
    div().mt(SECTION_GAP).flex().flex_col().gap(gap).min_w_0()
}

#[derive(Default)]
pub(super) struct PluginsPage {
    search: Option<Entity<InputState>>,
    catalog: Option<Vec<Value>>,
    catalog_loading: bool,
    catalog_error: Option<String>,
    /// When the store was last read.
    catalog_at: Option<Instant>,
    tag: Option<String>,
    expanded: Option<String>,
    busy: Option<String>,
}

impl Root {
    fn load_catalog(&mut self, cx: &mut Context<Self>) {
        self.plugin_page.catalog_loading = true;
        self.plugin_page.catalog_error = None;
        cx.spawn(async move |this, cx| {
            let found = tauri::async_runtime::spawn(backend_plugins::plugins_catalog()).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.plugin_page.catalog_loading = false;
                match found {
                    Ok(list) => {
                        this.plugin_page.catalog = serde_json::to_value(list).ok().and_then(|v| v.as_array().cloned());
                        this.plugin_page.catalog_at = Some(Instant::now());
                    }
                    Err(e) => this.plugin_page.catalog_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn plugin_work(&mut self, id: String, done: Option<String>, work: impl FnOnce() -> Result<(), String> + Send + 'static, cx: &mut Context<Self>) {
        self.plugin_page.busy = Some(id);
        cx.spawn(async move |this, cx| {
            let result = backend::background(work).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.plugin_page.busy = None;
                match result {
                    Ok(()) => {
                        if let Some(text) = done {
                            this.toast(text, cx);
                        }
                    }
                    Err(e) => this.toast(e, cx),
                }
                this.reload_plugins(cx);
            });
        })
        .detach();
    }

    fn install_plugin(&mut self, entry: Value, update: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (id, name, version) = (str_of(&entry["id"]).to_string(), str_of(&entry["name"]).to_string(), str_of(&entry["version"]).to_string());
        let done = if update { format!("Updated {name} to {version}") } else { format!("Installed {name}") };
        let run = move |this: &mut Root, cx: &mut Context<Root>| {
            let target = id.clone();
            this.plugin_work(id.clone(), Some(done.clone()), move || tauri::async_runtime::block_on(backend_plugins::plugins_install(target)), cx);
        };
        if update {
            run(self, cx);
        } else {
            self.confirm(&format!("Install {name}"), trust_warning(&name), "Install", window, cx, run);
        }
    }

    fn update_plugins(&mut self, list: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) {
        if list.len() == 1 {
            return self.install_plugin(list[0].clone(), true, window, cx);
        }
        let ids: Vec<String> = list.iter().map(|e| str_of(&e["id"]).to_string()).collect();
        let done = format!("Updated {} plugins", ids.len());
        self.plugin_work("*".into(), Some(done), move || {
            for id in ids {
                tauri::async_runtime::block_on(backend_plugins::plugins_install(id))?;
            }
            Ok(())
        }, cx);
    }

    fn uninstall_plugin(&mut self, plugin: Value, window: &mut Window, cx: &mut Context<Self>) {
        let id = str_of(&plugin["id"]).to_string();
        let name = plugin["manifest"]["name"].as_str().unwrap_or(&id).to_string();
        self.confirm("Uninstall plugin", format!("Remove “{name}” and its files? Data it stored (like saved secrets) is kept for a reinstall."), "Uninstall", window, cx, move |this, cx| {
            let target = id.clone();
            this.plugin_work(id.clone(), None, move || backend_plugins::plugins_uninstall(target), cx);
        });
    }

    fn toggle_plugin(&mut self, plugin: Value, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = str_of(&plugin["id"]).to_string();
        let m = &plugin["manifest"];
        // Store plugins are public, so by id; others only as "local".
        let reported = if plugin["fromStore"] == true { id.as_str() } else { "local" };
        crate::telemetry::track("plugin_toggled", serde_json::json!({ "plugin": reported, "enabled": enabled }));
        // Plugin code and agent commands run with winfer's access to files, terminals and the network.
        let risky = enabled && plugin["fromStore"] != true && (m["main"].is_string() || m["providers"].as_array().is_some_and(|p| !p.is_empty()));
        let run = move |this: &mut Root, cx: &mut Context<Root>| {
            let target = id.clone();
            this.plugin_work(id.clone(), None, move || backend_plugins::plugins_set_enabled(target, enabled), cx);
        };
        if risky {
            self.confirm("Turn on plugin", trust_warning(str_of(&m["name"])), "Turn on", window, cx, run);
        } else {
            run(self, cx);
        }
    }

    /// Store entries newer than the installed store plugins.
    pub(super) fn plugin_updates(&self) -> Vec<Value> {
        let Some(catalog) = self.plugin_page.catalog.as_ref() else { return Vec::new() };
        self.plugins.infos.iter().filter(|p| p["fromStore"] == true).filter_map(|p| {
            let current = p["storeVersion"].as_str().or(p["manifest"]["version"].as_str());
            catalog.iter().find(|e| e["id"] == p["id"] && e["version"].as_str() != current).cloned()
        }).collect()
    }

    /// Store entries that aren't installed.
    fn store_left(&self) -> Vec<Value> {
        let plugins = &self.plugins.infos;
        self.plugin_page.catalog.iter().flatten().filter(|e| !plugins.iter().any(|p| p["id"] == e["id"])).cloned().collect()
    }

    fn plugins_default_tab(&self) -> &'static str {
        if self.plugins.infos.iter().any(|p| p["manifest"].is_object()) { "installed" } else { "discover" }
    }

    /// The tab bar: Installed (with a dot for updates), Discover and Options, and when the store
    /// was read on the right.
    pub(super) fn plugins_tabs(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let mono = crate::fonts::mono(cx);
        let has_updates = !self.plugin_updates().is_empty();
        let installed = div().flex().items_center().gap_1p5().child(tab_count(c, &mono, self.plugins.infos.len())).when(has_updates, |d| d.child(tab_dot(c.accent)));
        let discover = self.plugin_page.catalog.is_some().then(|| tab_count(c, &mono, self.store_left().len()));
        let default = self.plugins_default_tab();
        let tabs = vec![
            PageTab::new("installed", "Installed", IconName::PackageCheck).extra(Some(installed.into_any_element())),
            PageTab::new("discover", "Discover", IconName::Compass).extra(discover),
            PageTab::new("options", "Options", IconName::Settings2),
        ];
        let p = &self.plugin_page;
        let status = if p.catalog_loading {
            "Reading the store…".to_string()
        } else if p.catalog_error.is_some() {
            "Couldn't reach the store".to_string()
        } else {
            p.catalog_at.map_or(String::new(), |at| format!("Store checked {}", ago(at)))
        };
        // The page's meta (the mockup's acts): when the store was read; click to read it again.
        let loading = p.catalog_loading;
        let right = div().id("plugins-store-refresh").flex().items_center().gap(SP_3).h(H_BTN_SM).px(SP_3).rounded(R_SM).text_size(T_XS).text_color(c.subtle).cursor_pointer()
            .hover(move |d| d.bg(c.hover).text_color(c.fg))
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Check the store again").build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.plugin_page.catalog_loading {
                    this.load_catalog(cx);
                }
            }))
            .child(if loading { crate::ui::code_view::spinner(c.subtle, 12.0, "store").into_any_element() } else { Icon::new(IconName::RefreshCw).size(ICON_XS).into_any_element() })
            .child(status);
        self.page_tab_bar("plugins", default, tabs, c, cx).child(div().flex_1()).child(right)
    }

    pub(super) fn page_plugins(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.plugin_page.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify()).detach();
            self.plugin_page.search = Some(input);
        }
        if self.plugin_page.catalog.is_none() && !self.plugin_page.catalog_loading && self.plugin_page.catalog_error.is_none() {
            self.load_catalog(cx);
        }
        let tab = self.page_tab("plugins", self.plugins_default_tab());
        let search = self.plugin_page.search.clone().unwrap();
        let placeholder = if tab == "discover" { "Search the store" } else { "Search installed plugins" };
        search.update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
        let query = search.read(cx).value().to_string();
        let body = match tab {
            "discover" => self.plugins_discover(&search, &query, c, cx),
            "options" => self.plugins_options(c, cx),
            _ => self.plugins_installed(&search, &query, c, cx),
        };
        page_col().child(body)
    }

    fn plugins_discover(&mut self, search: &Entity<InputState>, query: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let out = bare(SP_6).child(note(c, IconName::Shield, "Plugins run their own code with full access to your files, terminals and network. Install only plugins you trust; winfer asks once more before installing."));
        if let Some(e) = self.plugin_page.catalog_error.clone() {
            let retry = button(c, "catalog-retry", Some(IconName::RefreshCw), "Retry", Btn::Plain, true, false).on_click(cx.listener(|this, _, _, cx| this.load_catalog(cx)));
            return out.child(empty_full(c, IconName::CloudOff, Some("Couldn't load the plugin store".into()), e, Some(retry.into_any_element())));
        }
        if self.plugin_page.catalog.is_none() {
            return out.child(empty_full(c, IconName::LoaderCircle, None, "Loading the store…", None));
        }
        let not_installed = self.store_left();
        let tag = self.plugin_page.tag.clone();
        let mut tags = top_tags(&not_installed);
        if let Some(t) = tag.clone().filter(|t| !tags.contains(t)) {
            tags.push(t);
        }
        let shown: Vec<Value> = not_installed.iter().filter(|e| {
            let tag_list: Vec<&str> = e["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let mut fields = vec![str_of(&e["id"]), str_of(&e["name"]), str_of(&e["description"]), str_of(&e["author"])];
            fields.extend(tag_list.iter());
            tag.as_ref().is_none_or(|t| tag_list.contains(&t.as_str())) && matches_search(query, &fields)
        }).cloned().collect();
        // The bar: search, the tag filters, and how many show on the right.
        let mut chips = div().flex_1().min_w_0().flex().flex_wrap().items_center().gap(SP_2);
        if !tags.is_empty() {
            chips = chips.child(filter_chip(c, "tag-all".into(), "All".into(), tag.is_none()).on_click(cx.listener(|this, _, _, cx| {
                this.plugin_page.tag = None;
                cx.notify();
            })));
            for t in tags {
                let (on, pick) = (tag.as_ref() == Some(&t), t.clone());
                chips = chips.child(filter_chip(c, format!("tag-{t}").into(), t, on).on_click(cx.listener(move |this, _, _, cx| {
                    this.plugin_page.tag = if on { None } else { Some(pick.clone()) };
                    cx.notify();
                })));
            }
        }
        let bar = search_field(c, search, None).child(chips)
            .child(div().flex_shrink_0().text_size(T_SM).text_color(c.muted).whitespace_nowrap().child(format!("{} of {}", shown.len(), not_installed.len())));
        let out = out.child(bar);
        if shown.is_empty() {
            let (icon, title, text) = if not_installed.is_empty() {
                (IconName::PackageCheck, "You have every plugin", "Everything in the store is installed. New plugins show up here.")
            } else {
                (IconName::SearchX, "Nothing matches", "No plugin in the store matches the search or the tag.")
            };
            return out.child(empty_full(c, icon, Some(title.into()), text, None));
        }
        let busy = self.plugin_page.busy.clone();
        let mono = crate::fonts::mono(cx);
        let cols = grid_cols(self.settings.as_ref().map_or(816.0, |u| u.content_w), 240.0, 10.0).min(3);
        let mut grid = card_grid(cols, SP_5);
        for e in shown {
            let id = str_of(&e["id"]).to_string();
            let open = self.plugin_page.expanded.as_ref() == Some(&id);
            let toggle = id.clone();
            let author = e["author"].as_str().filter(|a| !a.is_empty()).map_or("Unknown author".to_string(), |a| format!("by {a}"));
            let version = e["version"].as_str().filter(|v| !v.is_empty()).map_or(String::new(), |v| format!(" · {v}"));
            let description = e["description"].as_str().filter(|d| !d.is_empty()).map(str::to_string);
            let tags: Vec<String> = e["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            let installing = busy.as_ref() == Some(&id);
            let entry = e.clone();
            let enabled = busy.is_none();
            let action: AnyElement = if installing {
                busy_label(c, "Installing…").into_any_element()
            } else {
                button(c, SharedString::from(format!("install-{id}")), None, "Install", Btn::Plain, enabled, false).on_click(cx.listener(move |this, _, window, cx| {
                    if enabled {
                        this.install_plugin(entry.clone(), false, window, cx);
                    }
                })).into_any_element()
            };
            grid = grid.child(card(c).p(SP_7).gap(SP_5)
                .child(div().flex().items_center().gap(SP_5).min_w_0()
                    .child(plain_icon(tint_of(&id), IconName::Puzzle))
                    .child(div().flex_1().min_w_0().flex().flex_col()
                        .child(div().line_clamp(2).text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(str_of(&e["name"]).to_string()))
                        .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(format!("{author}{version}")))))
                .child(div().id(SharedString::from(format!("desc-{id}"))).text_size(T_SM).text_color(if description.is_some() { c.muted } else { c.subtle }).cursor_pointer().when(!open, |d| d.line_clamp(3).text_ellipsis())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.plugin_page.expanded = if open { None } else { Some(toggle.clone()) };
                        cx.notify();
                    }))
                    .child(description.unwrap_or_else(|| "No description.".into())))
                .child(div().flex_1())
                .child(div().flex().items_center().gap(SP_4)
                    .child(div().flex_1().min_w_0().when(!open, |d| d.truncate()).font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(tags.join(" · ")))
                    .child(action)));
        }
        out.child(grid)
    }

    fn plugins_installed(&mut self, search: &Entity<InputState>, query: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let plugins = self.plugins.infos.clone();
        let updates = self.plugin_updates();
        let busy = self.plugin_page.busy.clone();
        let free = busy.is_none();
        let enabled_count = plugins.iter().filter(|p| p["enabled"] == true && p["error"].is_null()).count();
        let mut out = bare(SP_6);
        if !updates.is_empty() && query.is_empty() {
            let names = updates.iter().map(|u| str_of(&u["name"])).collect::<Vec<_>>().join(", ");
            let text = if updates.len() == 1 { format!("An update for {names} is available.") } else { format!("{} plugin updates are available: {names}.", updates.len()) };
            let list = updates.clone();
            let action: AnyElement = if busy.as_deref() == Some("*") {
                busy_label(c, "Updating…").into_any_element()
            } else {
                button(c, "plugins-update-all", None, if updates.len() == 1 { "Update" } else { "Update all" }, Btn::Primary, free, true).on_click(cx.listener(move |this, _, window, cx| {
                    if free {
                        this.update_plugins(list.clone(), window, cx);
                    }
                })).into_any_element()
            };
            out = out.child(update_banner(c, text, action));
        }
        let count = (!plugins.is_empty()).then(|| format!("{enabled_count} of {} on", plugins.len()));
        out = out.child(search_field(c, search, count));
        let shown: Vec<&Value> = plugins.iter().filter(|p| matches_search(query, &[str_of(&p["id"]), str_of(&p["manifest"]["name"]), str_of(&p["manifest"]["description"])])).collect();
        if shown.is_empty() {
            if plugins.is_empty() {
                let discover = button(c, "plugins-go-discover", Some(IconName::Compass), "Browse the store", Btn::Plain, true, false).on_click(cx.listener(|this, _, _, cx| this.set_page_tab("plugins", "discover", cx)));
                return out.child(empty_full(c, IconName::Puzzle, Some("No plugins yet".into()), "Plugins add pages, agents, recipes, commands, voice actions and tools for your agents.", Some(discover.into_any_element())));
            }
            return out.child(empty_full(c, IconName::SearchX, Some("Nothing matches".into()), format!("No installed plugin matches “{query}”."), None));
        }
        let mono = crate::fonts::mono(cx);
        let mut list = rows(c);
        for p in shown {
            let id = str_of(&p["id"]).to_string();
            let name = p["manifest"]["name"].as_str().unwrap_or(&id).to_string();
            let enabled = p["enabled"] == true;
            let error = p["error"].as_str().map(str::to_string).or_else(|| enabled.then(|| self.plugins.runtime_errors.get(&id).cloned()).flatten());
            let current = p["storeVersion"].as_str().or(p["manifest"]["version"].as_str()).map(str::to_string);
            let latest = updates.iter().find(|e| e["id"] == p["id"]).cloned();
            let local = p["fromStore"] != true;
            let has_error = !p["error"].is_null();
            let description = p["manifest"]["description"].as_str().filter(|d| !d.is_empty()).map(|d| SharedString::from(d.to_string()));
            let dim = !enabled && error.is_none();
            let adds = adds_of(p);
            let side: AnyElement = if busy.as_ref() == Some(&id) {
                busy_label(c, "Working…").into_any_element()
            } else {
                let flip = p.clone();
                let toggle = (!has_error).then(|| {
                    let t = self.toggle(SharedString::from(format!("plugin-on-{id}")), enabled, c, cx, |_, _| {});
                    div().id(SharedString::from(format!("plugin-area-{id}"))).on_click(cx.listener(move |this, _, window, cx| if this.plugin_page.busy.is_none() { this.toggle_plugin(flip.clone(), !enabled, window, cx) })).child(t)
                });
                let update = latest.clone().map(|l| button(c, SharedString::from(format!("plugin-update-{id}")), None, "Update", Btn::Ghost, free, false).on_click(cx.listener(move |this, _, window, cx| if free { this.install_plugin(l.clone(), true, window, cx) })));
                div().flex().items_center().gap(SP_3)
                    .children(update)
                    .when(has_error, |d| d.child(badge(c.danger, "Error")))
                    .child(self.plugin_menu(p, latest.clone(), local, free, c, cx))
                    .children(toggle)
                    .into_any_element()
            };
            let mut row = orow(c, Some(plain_icon(tint_of(&id), plugin_icon(p)).into_any_element()), name, description).dim(dim);
            if let Some(v) = current {
                row = row.badge(div().font_family(mono.clone()).font_weight(FontWeight::NORMAL).text_size(T_XS).text_color(c.subtle).child(v));
            }
            if local {
                row = row.badge(badge(c.subtle, "local"));
            }
            if let Some(l) = latest {
                row = row.badge(badge(c.accent, format!("↑ {}", str_of(&l["version"]))));
            }
            if !adds.is_empty() {
                row = row.extra(div().flex().flex_wrap().gap(SP_2).children(adds.into_iter().map(|(_, label)| {
                    let code = label == "code";
                    div().flex().items_center().h(H_BTN_SM - SP_2).px(SP_3).rounded(R_SM).bg(c.hover).text_size(T_XS)
                        .text_color(if code { c.warning } else { c.muted })
                        .child(if code { "runs code".to_string() } else { label })
                })));
            }
            if let Some(e) = error {
                row = row.extra(div().flex().items_start().gap(SP_3).text_size(T_XS).text_color(c.danger)
                    .child(div().flex_shrink_0().mt(SP_1).child(Icon::new(IconName::TriangleAlert).size(ICON_XS)))
                    .child(div().flex_1().min_w_0().child(e)));
            }
            list = list.child(row.right(side));
        }
        out.child(list)
    }

    /// The ⋯ button of an installed plugin: its menu updates, shows its files or uninstalls it.
    fn plugin_menu(&mut self, plugin: &Value, latest: Option<Value>, local: bool, free: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let id = str_of(&plugin["id"]).to_string();
        let name = plugin["manifest"]["name"].as_str().unwrap_or(&id).to_string();
        let dir = str_of(&plugin["dir"]).to_string();
        let remove = plugin.clone();
        crate::ui::kit::icon_button(c, SharedString::from(format!("plugin-menu-{id}")), false)
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("More").build(window, cx))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                use super::menu::MenuItem;
                let mut items = Vec::new();
                if let Some(l) = latest.clone() {
                    let label = format!("Update to {}", str_of(&l["version"]));
                    items.push(MenuItem::run(label, move |this: &mut Self, window, cx| this.install_plugin(l.clone(), true, window, cx)).disabled(!free));
                }
                if !dir.is_empty() {
                    let d = dir.clone();
                    items.push(MenuItem::run(if local { "Show in folder" } else { "Show files" }, move |_: &mut Self, _, _| sidebar::reveal_path(&d)));
                }
                items.push(MenuItem::Separator);
                let r = remove.clone();
                items.push(MenuItem::run("Uninstall…", move |this: &mut Self, window, cx| this.uninstall_plugin(r.clone(), window, cx)).danger().disabled(!free));
                this.open_menu(e.position, Some(name.clone()), items, cx);
            }))
            .child(Icon::new(IconName::Ellipsis).size(ICON_SM))
            .into_any_element()
    }

    fn plugins_options(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let icons_only = self.state.read(cx).page_tab_icons_only;
        let names = self.toggle("plugin-icons", icons_only, c, cx, |this, cx| this.update_state(cx, |s| s.page_tab_icons_only = !s.page_tab_icons_only));
        let mark = self.reset_mark("plugins.icons", c, cx);
        let mono = crate::fonts::mono(cx);
        // How the title bar's plugin tabs look: the installed plugins that are on, by name.
        let mut pages: Vec<String> = self.plugins.infos.iter().filter(|p| p["enabled"] == true && p["error"].is_null()).filter_map(|p| p["manifest"]["name"].as_str().map(str::to_string)).take(3).collect();
        if pages.is_empty() {
            pages.push("Plugin".into());
        }
        let tab = |on: bool| div().flex().items_center().gap(SP_3).h(H_BTN_SM).px(SP_4).rounded(R_SM).text_size(T_XS).when(on, |d| d.bg(c.active).text_color(c.fg)).when(!on, |d| d.text_color(c.muted));
        let mut bar = div().flex().items_center().gap(SP_2).p(SP_2).rounded(R_MD).border_1().border_color(c.border).bg(c.app)
            .child(tab(true).child("Panes"));
        for name in pages {
            bar = bar.child(tab(false).child(Icon::new(IconName::Puzzle).size(ICON_XS)).when(!icons_only, |d| d.child(name)));
        }
        bar = bar.child(div().flex_1()).child(div().pr(SP_4).text_size(T_XS).text_color(c.subtle).child("title bar preview"));
        let dir = backend_plugins::plugins_dir().unwrap_or_default();
        let shown_dir = std::env::var("HOME").ok().filter(|h| !h.is_empty() && dir.starts_with(h.as_str())).map_or(dir.clone(), |h| format!("~{}", &dir[h.len()..]));
        let local = self.plugins.infos.iter().filter(|p| p["fromStore"] != true).count();
        let buttons = div().flex().items_center().gap(SP_3)
            .child(button(c, "plugins-folder", None, "Open folder", Btn::Plain, true, false).on_click(cx.listener(|_, _, _, _| {
                if let Ok(dir) = backend_plugins::plugins_dir() {
                    sidebar::reveal_path(&dir);
                }
            })))
            .child(button(c, "plugins-reload", Some(IconName::RotateCw), "Reload", Btn::Ghost, true, false).on_click(cx.listener(|this, _, _, cx| {
                this.reload_plugins(cx);
                this.toast("Plugins reloaded", cx);
            })));
        let step = |n: &str, text: &str| {
            div().flex().items_center().gap(SP_6).text_size(T_SM).text_color(c.muted)
                .child(div().size(ICON + SP_1).flex_shrink_0().flex().items_center().justify_center().rounded_full().border_1().border_color(c.border_strong).text_size(T_XS).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(n.to_string()))
                .child(div().flex_1().min_w_0().child(text.to_string()))
        };
        let folder = srow(c, "Plugins folder")
            .desc_el(div().min_w_0().truncate().font_family(mono).text_size(T_XS).child(shown_dir))
            .control(buttons);
        let folder = if local > 0 { folder.badge(badge(c.subtle, format!("{local} local"))) } else { folder };
        div().flex().flex_col()
            .child(sect(c, "Title bar")
                .child(rows(c).child(srow(c, "Hide names on plugin tabs").desc("Plugin pages in the title bar show just their icon. Hover a tab to see its name.").control(names).reset(mark)))
                .child(bar))
            .child(sect(c, "Your own plugins").hint("Build one, or try a plugin that isn’t in the store.")
                .child(rows(c).child(folder))
                .child(div().flex().flex_col().gap(SP_5).pt(SP_2)
                    .child(step("1", "Add a folder with a plugin.json to the plugins folder."))
                    .child(step("2", "It shows up under Installed with a “local” badge, off."))
                    .child(step("3", "Turn it on. After editing it, press Reload."))))
    }
}

/// A spinning busy label ("Installing…") in place of a button.
pub(super) fn busy_label(c: Colors, text: &'static str) -> Div {
    div().flex().flex_shrink_0().items_center().gap(SP_3).h(H_BTN).text_size(T_SM).text_color(c.accent).child(crate::ui::code_view::spinner(c.accent, 12.0, text)).child(text)
}

#[cfg(test)]
mod tests {
    use super::{adds_of, top_tags};
    use serde_json::{Value, json};

    fn contributions(p: &Value) -> String {
        adds_of(p).into_iter().map(|(_, label)| label).collect::<Vec<_>>().join(" · ")
    }

    #[test]
    fn contributions_list_what_a_plugin_adds() {
        let p = json!({ "manifest": { "tools": [1, 2], "providers": [1], "recipes": [], "main": "index.js" } });
        assert_eq!(contributions(&p), "2 tools · 1 agent · code");
        assert_eq!(contributions(&json!({ "manifest": null })), "");
    }

    #[test]
    fn top_tags_need_two_uses() {
        let e = vec![json!({ "tags": ["a", "b"] }), json!({ "tags": ["a"] })];
        assert_eq!(top_tags(&e), vec!["a"]);
    }
}
