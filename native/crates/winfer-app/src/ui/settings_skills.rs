//! Settings → Skills in two tabs (mockups/settings-overhaul/skills.html): installs agent skills
//! (SKILL.md folders) from GitHub repos into each agent's skills folder. "Install for" sits above
//! both tabs, as it drives installs and "Add to…".

use crate::theme::{H_BTN, H_BTN_SM, ICON, ICON_SM, ICON_XS, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, SP_7, T_MD, T_SM, T_XS};
use super::plugins::matches_search;
use super::settings_kit::{PageTab, Sect, alpha, badge_icon, card, card_grid, checkbox, empty_full, field, grid_cols, orow, page_col, plain_icon, rows, sect, tab_count, tab_dot};
use super::settings_plugins::{Btn, bare, busy_label, button, note, search_field};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use winfer_backend::skills;

const FEATURED: [(&str, &str, &str); 2] = [
    ("JuliusBrussee/caveman", "Caveman", "Terse output modes (caveman, ultracave, megacave) and lean coding workflows"),
    ("anthropics/skills", "Anthropic", "Anthropic's skills: documents (pdf, docx, xlsx, pptx), frontend design, MCP builder, skill creator"),
];

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// `owner/repo` from what the user typed (a URL works too), or `None`.
pub fn normalize_repo(input: &str) -> Option<String> {
    let t = input.trim();
    let lower = t.to_lowercase();
    let mut rest = t;
    for prefix in ["https://", "http://"] {
        if lower.starts_with(prefix) {
            rest = &t[prefix.len()..];
        }
    }
    if rest.to_lowercase().starts_with("www.") {
        rest = &rest[4..];
    }
    if rest.to_lowercase().starts_with("github.com/") {
        rest = &rest["github.com/".len()..];
    }
    let mut parts = rest.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || "_.-".contains(c));
    (ok(owner) && ok(repo)).then(|| format!("{owner}/{repo}"))
}

/// A copy's short label, e.g. "Cursor command · winfer".
pub fn copy_label(copy: &Value) -> String {
    let project = copy["project"].as_str().and_then(|p| p.split(['/', '\\']).rfind(|x| !x.is_empty())).map_or(String::new(), |p| format!(" · {p}"));
    format!("{}{}{project}", s(&copy["label"]), if copy["kind"] == "command" { " command" } else { "" })
}

fn origin_of(skill: &Value) -> Option<&Value> {
    skill["copies"].as_array()?.iter().find(|c| c["origin"].is_object()).map(|c| &c["origin"])
}

fn home_copies(skill: &Value) -> Vec<&Value> {
    skill["copies"].as_array().into_iter().flatten().filter(|c| c["kind"] == "skill" && c["project"].is_null()).collect()
}

/// True when a repo's listing has a changed version of an installed skill.
pub fn is_outdated(skill: &Value, listing: Option<&Value>) -> bool {
    let (Some(origin), Some(listing)) = (origin_of(skill), listing) else { return false };
    if s(&listing["repo"]).to_lowercase() != s(&origin["repo"]).to_lowercase() {
        return false;
    }
    let Some(latest) = listing["skills"].as_array().and_then(|l| l.iter().find(|x| x["path"] == origin["path"])) else { return false };
    let (a, b) = (s(&origin["hash"]), s(&latest["hash"]));
    if !a.is_empty() && !b.is_empty() { a != b } else { listing["rev"] != origin["rev"] }
}

/// The logo of an install target (an agent's skills folder); a folder for the shared one.
fn target_mark(c: Colors, id: &str, size: f32) -> Div {
    let mark = match id {
        "claude" | "codex" | "pi" | "winfer" | "opencode" | "cursor" => crate::ui::code_pickers::mark(c, id, size, 1.0),
        "gemini" => crate::ui::code_pickers::mark(c, "agy", size, 1.0),
        _ => Icon::new(IconName::FolderTree).size(px(size)).text_color(c.muted).into_any_element(),
    };
    div().size(px(size)).flex_shrink_0().flex().items_center().justify_center().child(mark)
}

#[derive(Default)]
pub(super) struct SkillsPage {
    search: Option<Entity<InputState>>,
    new_repo: Option<Entity<InputState>>,
    targets: Vec<Value>,
    installed: Option<Vec<Value>>,
    source: Option<String>,
    listings: HashMap<String, Value>,
    pending: std::collections::HashSet<String>,
    error: Option<String>,
    busy: Option<String>,
    expanded: Option<String>,
    projects: Vec<String>,
    /// What was typed under Sources isn't a GitHub repo.
    repo_error: bool,
}

impl Root {
    fn skill_list(&self, key: &str, cx: &App) -> Option<Vec<String>> {
        self.state.read(cx).rest.get("skills").and_then(|v| serde_json::from_value(v[key].clone()).ok())
    }

    fn skill_targets(&self, cx: &App) -> Vec<String> {
        self.skill_list("targets", cx).unwrap_or_else(|| vec!["claude".into(), "agents".into()])
    }

    fn reload_skills(&mut self, cx: &mut Context<Self>) {
        let mut projects: Vec<String> = self.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.root_dir.clone()).filter(|d| !d.is_empty()).collect();
        projects.dedup();
        self.skill_page.projects = projects.clone();
        cx.spawn(async move |this, cx| {
            let found = tauri::async_runtime::spawn(skills::skills_list(Some(projects))).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(list) => {
                        let list: Vec<Value> = serde_json::to_value(list).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
                        // The repos installed skills came from, for their updates.
                        for repo in list.iter().filter_map(origin_of).map(|o| s(&o["repo"]).to_string()).collect::<Vec<_>>() {
                            this.load_listing(repo, false, cx);
                        }
                        this.skill_page.installed = Some(list);
                    }
                    Err(e) => this.toast(e, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_listing(&mut self, repo: String, fresh: bool, cx: &mut Context<Self>) {
        if (!fresh && self.skill_page.listings.contains_key(&repo)) || !self.skill_page.pending.insert(repo.clone()) {
            return;
        }
        if fresh {
            self.skill_page.listings.remove(&repo);
            self.skill_page.error = None;
        }
        cx.spawn(async move |this, cx| {
            let found = tauri::async_runtime::spawn(skills::skills_repo(repo.clone(), Some(fresh))).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.skill_page.pending.remove(&repo);
                match found {
                    Ok(l) => {
                        this.skill_page.listings.insert(repo, serde_json::to_value(l).unwrap_or_default());
                    }
                    Err(e) if this.skill_page.source.as_ref() == Some(&repo) || (this.skill_page.source.is_none() && repo == FEATURED[0].0) => this.skill_page.error = Some(e),
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn skill_work(&mut self, key: String, done: Option<String>, work: impl FnOnce() -> Result<(), String> + Send + 'static, cx: &mut Context<Self>) {
        self.skill_page.busy = Some(key);
        cx.spawn(async move |this, cx| {
            let result = backend::background(work).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.skill_page.busy = None;
                match result {
                    Ok(()) => {
                        if let Some(t) = done {
                            this.toast(t, cx);
                        }
                    }
                    Err(e) => this.toast(e, cx),
                }
                this.reload_skills(cx);
            });
        })
        .detach();
    }

    fn target_names(&self, ids: &[String]) -> String {
        ids.iter().map(|id| self.skill_page.targets.iter().find(|t| t["id"] == id.as_str()).map_or(id.clone(), |t| s(&t["label"]).to_string())).collect::<Vec<_>>().join(", ")
    }

    fn install_skill(&mut self, repo: String, skill: Value, update: bool, into: Vec<String>, cx: &mut Context<Self>) {
        let name = s(&skill["name"]).to_string();
        if into.is_empty() {
            return self.toast("Pick at least one agent under “Install for”.", cx);
        }
        let done = if update { format!("Updated {name}") } else { format!("Installed {name} for {}", self.target_names(&into)) };
        let path = s(&skill["path"]).to_string();
        self.skill_work(name, Some(done), move || tauri::async_runtime::block_on(skills::skills_install(repo, path, into)).map(|_| ()), cx);
    }

    fn update_skill(&mut self, skill: &Value, cx: &mut Context<Self>) {
        let Some(origin) = origin_of(skill) else { return };
        let repo = s(&origin["repo"]).to_string();
        let latest = self.skill_page.listings.get(&repo).and_then(|l| l["skills"].as_array()?.iter().find(|x| x["path"] == origin["path"]).cloned());
        let into: Vec<String> = home_copies(skill).iter().filter(|c| c["origin"].is_object()).map(|c| s(&c["target"]).to_string()).collect();
        if let Some(latest) = latest {
            self.install_skill(repo, latest, true, into, cx);
        }
    }

    fn add_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.skill_page.new_repo.clone() else { return };
        let Some(repo) = normalize_repo(&input.read(cx).value()) else {
            self.skill_page.repo_error = true;
            return cx.notify();
        };
        let mut sources = self.skill_list("sources", cx).unwrap_or_default();
        if !FEATURED.iter().any(|f| f.0.eq_ignore_ascii_case(&repo)) && !sources.contains(&repo) {
            sources.push(repo.clone());
            self.set_rest("skills", "sources", json!(sources), cx);
        }
        input.update(cx, |i, cx| i.set_value("", window, cx));
        self.skill_page.source = Some(repo);
        self.skill_page.error = None;
        self.skill_page.repo_error = false;
        cx.notify();
    }

    /// Opens the page's inputs and reads the targets and installed skills, once.
    fn init_skills_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.skill_page.search.is_some() {
            return;
        }
        let search = cx.new(|cx| InputState::new(window, cx));
        let new_repo = cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo or URL"));
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        cx.subscribe_in(&new_repo, window, |this, _, e: &InputEvent, window, cx| match e {
            InputEvent::PressEnter { .. } => this.add_source(window, cx),
            _ => {
                this.skill_page.repo_error = false;
                cx.notify();
            }
        })
        .detach();
        self.skill_page.search = Some(search);
        self.skill_page.new_repo = Some(new_repo);
        match skills::skills_targets().map(|t| serde_json::to_value(t).unwrap_or_default()) {
            Ok(v) => self.skill_page.targets = v.as_array().cloned().unwrap_or_default(),
            Err(e) => self.toast(e, cx),
        }
        self.reload_skills(cx);
    }

    fn current_source(&self) -> String {
        self.skill_page.source.clone().unwrap_or_else(|| FEATURED[0].0.to_string())
    }

    /// Installed skills with a newer version in their repo.
    pub(super) fn outdated_skills(&self) -> Vec<Value> {
        self.skill_page.installed.iter().flatten().filter(|sk| origin_of(sk).is_some_and(|o| is_outdated(sk, self.skill_page.listings.get(s(&o["repo"]))))).cloned().collect()
    }

    /// The tab bar: Installed (a dot for updates) and Discover, with their counts.
    pub(super) fn skills_tabs(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let mono = crate::fonts::mono(cx);
        let has_updates = !self.outdated_skills().is_empty();
        let installed = div().flex().items_center().gap_1p5()
            .children(self.skill_page.installed.as_ref().map(|l| tab_count(c, &mono, l.len())))
            .when(has_updates, |d| d.child(tab_dot(c.accent)));
        let discover = self.skill_page.listings.get(&self.current_source()).map(|l| tab_count(c, &mono, l["skills"].as_array().map_or(0, Vec::len)));
        let tabs = vec![
            PageTab::new("installed", "Installed", IconName::PackageCheck).extra(Some(installed.into_any_element())),
            PageTab::new("discover", "Discover", IconName::Compass).extra(discover),
        ];
        self.page_tab_bar("skills", "installed", tabs, c, cx)
    }

    pub(super) fn page_skills(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.init_skills_page(window, cx);
        let source = self.current_source();
        self.load_listing(source.clone(), false, cx);
        let tab = self.page_tab("skills", "installed");
        let search = self.skill_page.search.clone().unwrap();
        let featured = FEATURED.iter().find(|f| f.0 == source);
        let placeholder = if tab == "discover" { format!("Search {}", featured.map_or(source.as_str(), |f| f.1)) } else { "Search installed skills".to_string() };
        search.update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
        let query = search.read(cx).value().to_string();
        let selected = self.skill_targets(cx);
        if tab == "discover" {
            page_col().child(self.skills_discover(source, &search, &query, selected, c, cx))
        } else {
            page_col().child(self.install_for(&selected, c, cx)).child(self.skills_installed(&search, &query, selected, c, cx))
        }
    }

    /// "Install for": the agents new installs and "Add to…" copy skills into.
    fn install_for(&mut self, selected: &[String], c: Colors, cx: &mut Context<Self>) -> Sect {
        let mut chips = div().flex().flex_wrap().gap(SP_3);
        for t in self.skill_page.targets.clone() {
            let id = s(&t["id"]).to_string();
            let on = selected.contains(&id);
            let found = t["detected"] == true;
            let current = selected.to_vec();
            let mark = target_mark(c, &id, 14.0);
            chips = chips.child(div().id(SharedString::from(format!("target-{id}"))).flex().items_center().gap(SP_3).h(H_BTN).pl(SP_4).pr(SP_5).rounded_full().border_1().text_size(T_SM).cursor_pointer()
                .when(on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg))
                .when(!on, |d| d.border_color(c.border).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .when(!found, |d| d.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut next = current.clone();
                    if let Some(i) = next.iter().position(|x| *x == id) {
                        next.remove(i);
                    } else {
                        next.push(id.clone());
                    }
                    this.set_rest("skills", "targets", json!(next), cx);
                }))
                .child(checkbox(c, on))
                .child(mark)
                .child(s(&t["label"]).to_string())
                .when(!found, |d| d.child(div().text_color(c.subtle).child("· not found"))));
        }
        let foot = if selected.is_empty() {
            div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.danger).child(Icon::new(IconName::CircleAlert).size(ICON_XS)).child("Pick at least one agent.")
        } else {
            note(c, IconName::Info, "Codex, OpenCode, Cursor and other agents also read the shared .agents folder.")
        };
        sect(c, "Install for").hint("New installs and “Add to…” go to these agents.").child(chips).child(foot)
    }

    fn skills_discover(&mut self, source: String, search: &Entity<InputState>, query: &str, selected: Vec<String>, c: Colors, cx: &mut Context<Self>) -> Div {
        let listing = self.skill_page.listings.get(&source).cloned();
        // Where installs go; picked under Installed.
        let names = if selected.is_empty() { "no agent yet".to_string() } else { self.target_names(&selected) };
        let targets = div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.subtle)
            .child(Icon::new(IconName::Download).size(ICON_XS))
            .child(format!("Installs go to {names}."))
            .child(div().id("skills-change-targets").text_color(c.accent).cursor_pointer().hover(|d| d.underline())
                .on_click(cx.listener(|this, _, _, cx| this.set_page_tab("skills", "installed", cx)))
                .child("Change"));
        let out = bare(SP_6)
            .child(div().flex().flex_col().gap(SP_3)
                .child(note(c, IconName::Info, "Every folder with a SKILL.md in a GitHub repo is a skill. Skills are instructions and scripts your agents follow, so install them from repos you trust."))
                .child(targets))
            .child(self.skill_sources(&source, c, cx));
        let refresh = source.clone();
        let all = listing.as_ref().and_then(|l| l["skills"].as_array().cloned());
        let shown: Vec<Value> = all.iter().flatten().filter(|x| matches_search(query, &[s(&x["name"]), s(&x["description"]), s(&x["path"])])).cloned().collect();
        let count = all.as_ref().map(|a| if query.is_empty() { format!("{} skills", a.len()) } else { format!("{} of {}", shown.len(), a.len()) });
        let bar = search_field(c, search, count).child(div().flex_1())
            .child(button(c, "skills-refresh", Some(IconName::RefreshCw), "Refresh", Btn::Ghost, true, false)
                .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Read the repo again").build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.load_listing(refresh.clone(), true, cx))));
        let body: Div = if let Some(e) = self.skill_page.error.clone() {
            empty_full(c, IconName::CloudOff, Some(format!("Couldn't load {source}").into()), e, None)
        } else if let (Some(listing), Some(all)) = (listing.as_ref(), all.as_ref()) {
            if all.is_empty() {
                empty_full(c, IconName::FolderX, Some("No skills here".into()), format!("No folder in {source} has a SKILL.md."), None)
            } else if shown.is_empty() {
                empty_full(c, IconName::SearchX, Some("Nothing matches".into()), format!("No skill in {source} matches “{query}”."), None)
            } else {
                self.skill_grid(listing, shown, &selected, c, cx)
            }
        } else {
            empty_full(c, IconName::LoaderCircle, None, "Reading the repo…", None)
        };
        out.child(bar).child(body)
    }

    /// The repos to browse: the built-in ones, yours (removable) and a field to add one.
    fn skill_sources(&mut self, source: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let sources = self.skill_list("sources", cx).unwrap_or_default();
        let new_repo = self.skill_page.new_repo.clone().unwrap();
        let mut list = div().flex_1().min_w_0().flex().flex_wrap().items_center().gap(SP_2);
        let entries: Vec<(String, String, Option<&'static str>)> = FEATURED.iter().map(|f| (f.0.to_string(), f.1.to_string(), Some(f.2))).chain(sources.iter().map(|r| (r.clone(), r.clone(), None))).collect();
        for (repo, name, about) in entries {
            let on = repo == source;
            let count = self.skill_page.listings.get(&repo).and_then(|l| l["skills"].as_array().map(Vec::len));
            let letter = name.chars().next().map(|ch| if about.is_some() { ch.to_uppercase().to_string() } else { ch.to_string() }).unwrap_or_default();
            let pick = repo.clone();
            let (remove, rest) = (repo.clone(), sources.clone());
            let tip = about.map_or_else(|| format!("{repo} · added by you"), |a| format!("{repo} · {a}"));
            list = list.child(div().id(SharedString::from(format!("source-{repo}"))).flex_shrink_0().flex().items_center().gap(SP_3).h(H_BTN).px(SP_4).rounded(R_SM).text_size(T_SM).cursor_pointer()
                .when(on, |d| d.bg(c.active).text_color(c.fg))
                .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.skill_page.source = Some(pick.clone());
                    this.skill_page.error = None;
                    this.skill_page.expanded = None;
                    this.set_page_tab("skills", "discover", cx);
                }))
                .child(div().w(ICON_SM).flex_shrink_0().text_center().text_size(T_XS).font_weight(FontWeight::BOLD).text_color(if on { c.fg } else { c.subtle }).child(letter))
                .child(div().max_w(px(180.0)).truncate().child(name))
                .when_some(count, |d, n| d.child(div().text_size(T_XS).text_color(c.subtle).child(n.to_string())))
                .when(about.is_none(), |d| d.child(div().id(SharedString::from(format!("source-x-{repo}"))).size(ICON + SP_1).flex().items_center().justify_center().rounded(R_SM).text_color(c.subtle).cursor_pointer()
                    .hover(move |d| d.bg(c.active).text_color(c.fg))
                    .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Remove source").build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let next: Vec<&String> = rest.iter().filter(|r| **r != remove).collect();
                        this.set_rest("skills", "sources", json!(next), cx);
                        if this.skill_page.source.as_ref() == Some(&remove) {
                            this.skill_page.source = None;
                        }
                    }))
                    .child(Icon::new(IconName::X).size(ICON_XS)))));
        }
        let error = self.skill_page.repo_error;
        let add = field(c, 200.0).gap(SP_2).when(error, |d| d.border_color(alpha(c.danger, 0.6)))
            .child(div().id("skills-add-source").size(H_BTN_SM).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).text_color(c.subtle).cursor_pointer()
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Add source").build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.add_source(window, cx)))
                .child(Icon::new(IconName::Plus).size(ICON_XS)))
            .child(div().flex_1().min_w_0().child(Input::new(&new_repo).appearance(false).text_size(T_SM)));
        div().flex().flex_col().gap(SP_2)
            .child(div().flex().items_start().gap(SP_6).child(list).child(add))
            .when(error, |d| d.child(div().flex().justify_end().text_size(T_XS).text_color(c.danger).child("Enter a GitHub repo as owner/repo or its URL")))
    }

    fn skill_grid(&mut self, listing: &Value, shown: Vec<Value>, selected: &[String], c: Colors, cx: &mut Context<Self>) -> Div {
        let busy = self.skill_page.busy.clone();
        let mono = crate::fonts::mono(cx);
        let cols = grid_cols(self.settings.as_ref().map_or(816.0, |u| u.content_w), 240.0, 10.0).min(3);
        let mut grid = card_grid(cols, SP_5);
        for skill in shown {
            let name = s(&skill["name"]).to_string();
            let path = s(&skill["path"]).to_string();
            let have = self.skill_page.installed.iter().flatten().find(|i| i["name"] == name.as_str()).cloned();
            let origin = have.as_ref().and_then(origin_of);
            let same = origin.is_some_and(|o| s(&o["repo"]).eq_ignore_ascii_case(s(&listing["repo"])) && o["path"] == skill["path"]);
            let outdated = same && have.as_ref().is_some_and(|h| is_outdated(h, Some(listing)));
            let copies: Vec<String> = have.as_ref().map_or(Vec::new(), |h| home_copies(h).iter().map(|c| s(&c["target"]).to_string()).collect());
            let everywhere = have.is_some() && selected.iter().all(|t| copies.contains(t));
            let open = self.skill_page.expanded.as_ref() == Some(&path);
            let toggle = path.clone();
            let files = skill["files"].as_u64().unwrap_or(0);
            let can = busy.is_none() && !selected.is_empty();
            let mut into = selected.to_vec();
            if outdated {
                into.extend(copies.iter().filter(|c| !selected.contains(c)).cloned());
            }
            let (repo, entry) = (s(&listing["repo"]).to_string(), skill.clone());
            let status = (have.is_some() && same && !outdated).then(|| if everywhere { "Installed".to_string() } else { format!("For {}", self.target_names(&copies)) });
            let action: Option<AnyElement> = if busy.as_ref() == Some(&name) {
                Some(busy_label(c, if outdated { "Updating…" } else { "Installing…" }).into_any_element())
            } else if have.is_some() && same && everywhere && !outdated {
                None
            } else {
                let (label, style) = if outdated { ("Update", Btn::Primary) } else if have.is_some() && same { ("Install for more", Btn::Ghost) } else { ("Install", Btn::Plain) };
                Some(button(c, SharedString::from(format!("skill-install-{path}")), None, label, style, can, false).on_click(cx.listener(move |this, _, _, cx| {
                    if can {
                        this.install_skill(repo.clone(), entry.clone(), outdated, into.clone(), cx);
                    }
                })).into_any_element())
            };
            let description = skill["description"].as_str().filter(|d| !d.is_empty()).map(str::to_string);
            grid = grid.child(card(c).p(SP_7).gap(SP_5)
                .child(div().flex().items_center().gap(SP_5).min_w_0()
                    .child(plain_icon(c.muted, IconName::WandSparkles))
                    .child(div().flex_1().min_w_0().flex().flex_col()
                        .child(div().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(name.clone()))
                        .child(div().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(format!("{path} · {files} file{}", if files == 1 { "" } else { "s" })))))
                .child(div().id(SharedString::from(format!("skill-desc-{path}"))).text_size(T_SM).text_color(if description.is_some() { c.muted } else { c.subtle }).cursor_pointer().when(!open, |d| d.line_clamp(3).text_ellipsis())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.skill_page.expanded = if open { None } else { Some(toggle.clone()) };
                        cx.notify();
                    }))
                    .child(description.unwrap_or_else(|| "No description.".into())))
                .when(have.is_some() && !same, |d| d.child(div().flex().items_start().gap(SP_3).text_size(T_XS).text_color(c.warning)
                    .child(div().flex_shrink_0().mt(SP_1).child(Icon::new(IconName::TriangleAlert).size(ICON_XS)))
                    .child(div().flex_1().min_w_0().child(format!("A different “{name}” is installed; installing replaces it.")))))
                .child(div().flex_1())
                .child(div().min_h(H_BTN).flex().items_center().gap(SP_4)
                    .when_some(status, |d, t| d.child(div().min_w_0().flex().items_center().gap(SP_2).text_size(T_XS).text_color(c.success).child(Icon::new(IconName::Check).size(ICON_XS).flex_shrink_0()).child(div().truncate().child(t))))
                    .child(div().flex_1())
                    .children(action)));
        }
        grid
    }

    fn skills_installed(&mut self, search: &Entity<InputState>, query: &str, selected: Vec<String>, c: Colors, cx: &mut Context<Self>) -> Sect {
        let busy = self.skill_page.busy.clone();
        let free = busy.is_none();
        let outdated = self.outdated_skills();
        let total = self.skill_page.installed.as_ref().map(Vec::len);
        let mut out = sect(c, "Installed");
        if let Some(n) = total.filter(|n| *n > 0) {
            out = out.right(format!("{n} skill{}", if n == 1 { "" } else { "s" }));
        }
        let mut bar = search_field(c, search, None);
        if let Some(n) = total.filter(|_| !query.is_empty()) {
            bar = bar.child(div().text_size(T_SM).text_color(c.muted).child(format!("{} of {n}", self.skill_page.installed.iter().flatten().filter(|x| matches_search(query, &[s(&x["name"]), s(&x["description"]), origin_of(x).map_or("", |o| s(&o["repo"]))])).count())));
        }
        bar = bar.child(div().flex_1());
        if !outdated.is_empty() {
            let list = outdated.clone();
            let label = if outdated.len() == 1 { "Update" } else { "Update all" };
            bar = bar.child(button(c, "skills-update-all", None, label, Btn::Plain, free, false).on_click(cx.listener(move |this, _, _, cx| {
                if free {
                    for skill in &list {
                        this.update_skill(skill, cx);
                    }
                }
            })));
        }
        out = out.child(bar);
        let Some(all) = self.skill_page.installed.clone() else {
            return out.child(empty_full(c, IconName::LoaderCircle, None, "Reading skills…", None));
        };
        let shown: Vec<&Value> = all.iter().filter(|x| matches_search(query, &[s(&x["name"]), s(&x["description"]), origin_of(x).map_or("", |o| s(&o["repo"]))])).collect();
        if shown.is_empty() {
            if all.is_empty() {
                let discover = button(c, "skills-go-discover", Some(IconName::Compass), "Discover skills", Btn::Plain, true, false).on_click(cx.listener(|this, _, _, cx| this.set_page_tab("skills", "discover", cx)));
                return out.child(empty_full(c, IconName::WandSparkles, Some("No skills yet".into()), "Skills are folders with a SKILL.md that agents load from their skills folder.", Some(discover.into_any_element())));
            }
            return out.child(empty_full(c, IconName::SearchX, Some("Nothing matches".into()), format!("No installed skill matches “{query}”."), None));
        }
        let projects = self.skill_page.projects.clone();
        let mut list = rows(c);
        for skill in shown {
            let name = s(&skill["name"]).to_string();
            let origin = origin_of(skill);
            let is_old = origin.is_some_and(|o| is_outdated(skill, self.skill_page.listings.get(s(&o["repo"]))));
            let copies = skill["copies"].as_array().cloned().unwrap_or_default();
            let can_copy = copies.iter().any(|c| c["kind"] == "skill");
            let home: Vec<String> = home_copies(skill).iter().map(|c| s(&c["target"]).to_string()).collect();
            let missing: Vec<String> = if can_copy { selected.iter().filter(|t| !home.contains(t)).cloned().collect() } else { Vec::new() };
            let source = match origin {
                Some(o) => format!("from {}", s(&o["repo"])),
                None if copies.iter().all(|c| c["project"].is_string()) => "in the project".to_string(),
                None => "added by hand".to_string(),
            };
            let mut pills = div().flex().flex_wrap().items_center().gap(SP_2);
            for copy in &copies {
                pills = pills.child(div().flex().items_center().gap(SP_2).h(H_BTN_SM - SP_2).px(SP_3).rounded(R_SM).bg(c.hover).text_size(T_XS).text_color(c.muted)
                    .child(target_mark(c, s(&copy["target"]), 12.0))
                    .child(copy_label(copy))
                    .when(copy["link"] == true, |d| d.child(Icon::new(IconName::Link).size(ICON_XS).text_color(c.subtle))));
            }
            // An agent picked under Install for that lacks it: click to add it there.
            for t in &missing {
                let label = self.target_names(std::slice::from_ref(t));
                let (add, target, project_list) = (skill.clone(), t.clone(), projects.clone());
                pills = pills.child(div().id(SharedString::from(format!("skill-add-{name}-{t}"))).flex().items_center().h(H_BTN_SM - SP_2).px(SP_3).rounded(R_SM).border_1().border_color(c.border_strong).text_size(T_XS).text_color(c.subtle)
                    .when(free, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(format!("Add to {label}")).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.skill_page.busy.is_some() {
                            return;
                        }
                        let from = home_copies(&add).first().copied().or_else(|| add["copies"].as_array()?.iter().find(|c| c["kind"] == "skill")).map(|c| s(&c["dir"]).to_string());
                        let Some(from) = from else { return };
                        let (sname, targets, projects) = (s(&add["name"]).to_string(), vec![target.clone()], project_list.clone());
                        let done = format!("Added {sname} to {}", this.target_names(&targets));
                        let key = sname.clone();
                        this.skill_work(key, Some(done), move || tauri::async_runtime::block_on(skills::skills_copy(sname, from, targets, Some(projects))), cx);
                    }))
                    .child(format!("+ {}", self.target_names(std::slice::from_ref(t)))));
            }
            pills = pills.child(div().ml(SP_2).text_size(T_XS).text_color(c.subtle).child(source));
            let (up, rm) = (skill.clone(), skill.clone());
            let actions: AnyElement = if busy.as_ref() == Some(&name) {
                busy_label(c, "Working…").into_any_element()
            } else {
                div().flex().items_center().gap(SP_3)
                    .when(is_old, |d| d.child(button(c, SharedString::from(format!("skill-up-{name}")), None, "Update", Btn::Ghost, free, false).on_click(cx.listener(move |this, _, _, cx| if free { this.update_skill(&up, cx) }))))
                    .child(div().id(SharedString::from(format!("skill-rm-{name}"))).size(H_BTN).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).text_color(c.muted).cursor_pointer()
                        .hover(move |d| d.bg(c.hover).text_color(c.danger))
                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Remove skill").build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !free {
                                return;
                            }
                            let copies = rm["copies"].as_array().cloned().unwrap_or_default();
                            let labels = copies.iter().map(copy_label).collect::<Vec<_>>().join(", ");
                            let dirs: Vec<String> = copies.iter().map(|c| s(&c["dir"]).to_string()).collect();
                            let sname = s(&rm["name"]).to_string();
                            let projects = this.skill_page.projects.clone();
                            this.confirm("Remove skill", format!("Remove “{sname}” from {labels}?"), "Remove", window, cx, move |this, cx| {
                                let key = sname.clone();
                                let (n, d, p) = (sname.clone(), dirs.clone(), projects.clone());
                                this.skill_work(key, None, move || tauri::async_runtime::block_on(skills::skills_uninstall(n, d, Some(p))), cx);
                            });
                        }))
                        .child(Icon::new(IconName::Trash).size(ICON_SM)))
                    .into_any_element()
            };
            let description = skill["description"].as_str().filter(|d| !d.is_empty()).map(|d| SharedString::from(d.to_string()));
            let mut row = orow(c, Some(plain_icon(c.muted, IconName::WandSparkles).into_any_element()), name.clone(), description);
            if is_old {
                row = row.badge(badge_icon(c.accent, IconName::CircleArrowUp, "update available"));
            }
            list = list.child(row.extra(pills).right(actions));
        }
        out.child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{copy_label, is_outdated, normalize_repo};
    use serde_json::json;

    #[test]
    fn repos_normalize() {
        assert_eq!(normalize_repo("anthropics/skills").as_deref(), Some("anthropics/skills"));
        assert_eq!(normalize_repo(" https://github.com/a/b.git/tree/main ").as_deref(), Some("a/b"));
        assert_eq!(normalize_repo("nope"), None);
    }

    #[test]
    fn labels_and_updates() {
        assert_eq!(copy_label(&json!({ "label": "Cursor", "kind": "command", "project": "/x/winfer" })), "Cursor command · winfer");
        let skill = json!({ "copies": [{ "origin": { "repo": "a/b", "path": "p", "rev": "1", "hash": "x" } }] });
        let listing = |hash: &str| json!({ "repo": "A/B", "rev": "2", "skills": [{ "path": "p", "hash": hash }] });
        assert!(is_outdated(&skill, Some(&listing("y"))));
        assert!(!is_outdated(&skill, Some(&listing("x"))));
        assert!(!is_outdated(&skill, None));
    }
}
