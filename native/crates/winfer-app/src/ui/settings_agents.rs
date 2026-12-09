//! Settings → Agents in five tabs: Your agents (one table for every installed agent), New panes,
//! System prompt, Tools and Review & progress (mockups/settings-overhaul/agents.html).

use crate::theme::{H_BTN, ICON_SM, ICON_XS, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, T_MD, T_SM, T_XS};
use super::settings::plain_button;
use super::settings_kit::{PageTab, alpha, banner, card, card_grid, grid_cols, note, page_col, picked, rows, sect, seg_item, seg_track, srow, tab_count, tab_dot};
use crate::ui::kit::{Look, button};
use super::*;
use crate::model::{OPTIONAL_TOOLS, optional_tool_plugin};
use gpui_kit::component::input::Textarea;
use gpui_kit::component::tooltip::Tooltip;
use serde_json::json;

const PAGE: &str = "agents";

/// Which tab a search hit on the Agents page opens.
pub(super) fn tab_for_label(label: &str) -> &'static str {
    match label {
        "New panes" | "Default agent" | "Always open new agents in their own worktree" | "Auto-clean merged worktrees" => "panes",
        "System prompt" | "Instructions for every agent" => "prompt",
        "Agent tools" => "tools",
        "Review" | "Review & progress" | "Run tests when an agent finishes" | "Screenshot the dev server" | "Session progress" | "Estimate how far working agents are" | "Estimate progress" | "Check every" => "review",
        _ => "agents",
    }
}

fn optional_tool_meta(name: &'static str) -> (&'static str, &'static str, &'static str, IconName) {
    match name {
        "browser_drag" => ("Browser", "Drag", "Drag and drop between elements", IconName::MousePointer2),
        "browser_drop" => ("Browser", "Drop", "Drop files or data onto an element", IconName::Download),
        "browser_emulate_media" => ("Browser", "Emulate media", "Dark/light scheme, reduced motion or print", IconName::Sun),
        "browser_navigate_back" => ("Browser", "Navigate back", "Go back in browser history", IconName::Undo2),
        "kb_explain" => ("Knowledge", "Explain node", "Explain a knowledge graph node", IconName::Network),
        "kb_save" => ("Knowledge", "Save answer", "Save an answer to graph memory", IconName::Brain),
        _ => ("Tool", name, "", IconName::Wrench),
    }
}

/// A small text link in the accent color.
fn link(c: Colors, id: impl Into<ElementId>, text: &'static str) -> Stateful<Div> {
    div().id(id).flex().items_center().gap_0p5().text_color(c.accent).cursor_pointer().hover(|d| d.opacity(0.8)).child(text)
}

/// An agent's mark without a tile, in a box of `size`.
fn plain_mark(c: Colors, id: &str, size: f32) -> Div {
    div().size(px(size)).flex_shrink_0().flex().items_center().justify_center().child(crate::ui::code_pickers::mark(c, id, size * 0.8, 1.0))
}

/// The version, update state and auto-approve of an agent, from the version check.
struct VersionInfo {
    current: String,
    latest: Option<String>,
    outdated: bool,
    updatable: bool,
    known: bool,
}

impl Root {
    fn version_info(&self, id: &str) -> VersionInfo {
        let v = self.settings.as_ref().and_then(|s| s.versions.get(id));
        VersionInfo {
            current: v.and_then(|v| v["current"].as_str()).unwrap_or_default().to_string(),
            latest: v.and_then(|v| v["latest"].as_str()).map(str::to_string),
            outdated: v.is_some_and(|v| v["outdated"] == true),
            updatable: v.is_some_and(|v| v["updatable"] == true),
            known: v.is_some(),
        }
    }

    /// The agents the table lists: installed ones with something to set, WinferCode first.
    fn listed_agents(&self, cx: &App) -> Vec<crate::model::AgentProvider> {
        let s = self.state.read(cx);
        let mut list: Vec<_> = s.providers.iter().filter(|p| p.installed && p.id != "shell" && (p.command.is_some() || p.model_arg.is_some() || !p.auto_approve_args.is_empty())).cloned().collect();
        if let Some(pos) = list.iter().position(|p| p.id == "winfer") {
            let winfer = list.remove(pos);
            list.insert(0, winfer);
        }
        list
    }

    /// Agents with a newer version winfer can install.
    pub(super) fn agents_to_update(&self, cx: &App) -> Vec<String> {
        let updating = self.settings.as_ref().map(|s| s.updating.clone()).unwrap_or_default();
        self.listed_agents(cx).into_iter().map(|p| p.id.clone()).filter(|id| {
            let v = self.version_info(id);
            v.outdated && v.updatable && !updating.contains(id)
        }).collect()
    }

    fn optional_tools(&self, cx: &App) -> Vec<&'static str> {
        let active_plugins = self.enabled_plugins();
        let _ = cx;
        OPTIONAL_TOOLS.into_iter().filter(|n| optional_tool_plugin(n).is_none_or(|id| active_plugins.iter().any(|p| p["id"] == id))).collect()
    }

    /// The tab bar of the Agents page.
    pub(super) fn agents_tabs(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let mono = crate::fonts::mono(cx);
        let installed = self.listed_agents(cx).len();
        let updates = !self.agents_to_update(cx).is_empty();
        let tools = self.optional_tools(cx);
        let s = self.state.read(cx);
        let on = tools.iter().filter(|n| s.enabled_tools.iter().any(|t| t == *n)).count();
        let tabs = vec![
            PageTab::new("agents", "Your agents", IconName::Bot).extra(Some(div().flex().items_center().gap(px(7.0)).child(tab_count(c, &mono, installed)).when(updates, |d| d.child(tab_dot(c.accent))).into_any_element())),
            PageTab::new("panes", "New panes", IconName::LayoutGrid),
            PageTab::new("prompt", "System prompt", IconName::MessageSquareQuote),
            PageTab::new("tools", "Tools", IconName::Wrench).extra(Some(tab_count(c, &mono, format!("{on}/{}", tools.len())))),
            PageTab::new("review", "Review & progress", IconName::ListChecks),
        ];
        self.page_tab_bar(PAGE, "agents", tabs, c, cx)
    }

    pub(super) fn page_agents(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let body = match self.page_tab(PAGE, "agents") {
            "panes" => self.agents_panes(c, cx),
            "prompt" => self.agents_prompt(c, window, cx),
            "tools" => self.agents_tools(c, cx),
            "review" => self.agents_review(c, window, cx),
            _ => self.agents_list(c, cx),
        };
        body
    }

    /// Your agents: the table, the auto-approve note and the agents to install.
    fn agents_list(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx).clone();
        let mono = crate::fonts::mono(cx);
        let ui = self.settings.as_ref().unwrap();
        let (checking, updating, install_bounds) = (ui.checking, ui.updating.clone(), ui.install_bounds.clone());
        let listed = self.listed_agents(cx);
        let to_update = self.agents_to_update(cx);
        let default_id = s.default_provider_id();

        // Count and actions.
        let n_updates = to_update.len();
        let summary = if n_updates > 0 {
            format!("{} installed · {n_updates} update{}", listed.len(), if n_updates == 1 { "" } else { "s" })
        } else {
            format!("{} installed", listed.len())
        };
        let check = button(c, "agents-check", Look::Ghost)
            .on_click(cx.listener(|this, _, _, cx| this.check_versions(cx)))
            .child(Icon::new(IconName::RefreshCw).size(ICON_XS))
            .child(if checking { "Checking…" } else { "Check for updates" });
        let update_all = (n_updates > 0).then(|| {
            button(c, "agents-update-all", Look::Primary)
                .on_click(cx.listener(move |this, _, _, cx| {
                    for id in to_update.clone() {
                        this.update_provider(id, cx);
                    }
                }))
                .child(if n_updates == 1 { "Update".to_string() } else { format!("Update {n_updates}") })
        });

        // The table: the same columns for every agent.
        let (w_version, w_model, w_auto, w_star) = (92.0, 160.0, 44.0, 52.0);
        let col = |w: f32| div().w(px(w)).flex_shrink_0().flex().items_center();
        let head_cell = |text: &'static str| div().text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).whitespace_nowrap().child(text);
        let mut table = div().flex().flex_col().child(
            div().flex().items_center().gap(SP_6).px(SP_5).pb(SP_4).border_b_1().border_color(c.border)
                .child(div().flex_1().child(head_cell("Agent")))
                .child(col(w_version).child(head_cell("Version")))
                .child(col(w_model).child(head_cell("Start model")))
                .child(col(w_auto).justify_center().child(head_cell("Auto")))
                .child(col(w_star).justify_end().child(head_cell("Default"))),
        );
        let n = listed.len();
        for (i, p) in listed.iter().enumerate() {
            let v = self.version_info(&p.id);
            let busy = updating.contains(&p.id);
            let is_default = p.id == default_id;
            let is_winfer = p.id == "winfer";

            let name = div().flex_1().min_w_0().flex().items_center().gap(SP_5)
                .child(plain_mark(c, &p.id, 20.0))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().flex().items_center().gap(SP_3).child(div().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(p.name.clone()))
                        .when(is_winfer, |d| d.child(crate::ui::code_pickers::recommended_badge(c, true))))
                    .when(is_winfer, |d| d.child(
                        div().id("winfer-code-open-settings").flex().items_center().gap_0p5().text_size(T_XS).text_color(c.subtle).cursor_pointer().hover(move |d| d.text_color(c.accent))
                            .tooltip(|window, cx| Tooltip::new("Open WinferCode interface, model & context settings").build(window, cx))
                            .on_click(cx.listener(|this, _, window, cx| this.open_settings_page("winfer-code", window, cx)))
                            .child("Interface, models & context")
                            .child(Icon::new(IconName::ChevronRight).size(px(11.0))),
                    )));

            let update_id = p.id.clone();
            let status: Option<AnyElement> = if busy {
                Some(div().text_color(c.accent).child("Updating…").into_any_element())
            } else if v.outdated && v.updatable {
                let latest = v.latest.clone().unwrap_or_default();
                let tip = format!("Update {} to {latest}", p.name);
                Some(div().id(SharedString::from(format!("update-{}", p.id))).h(px(18.0)).flex().items_center().gap_1().px(SP_3).rounded(px(5.0)).bg(alpha(c.accent, 0.16)).font_family(mono.clone()).text_color(c.accent).cursor_pointer()
                    .hover(move |d| d.bg(alpha(c.accent, 0.26)))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.update_provider(update_id.clone(), cx)))
                    .max_w(px(w_version)).overflow_hidden()
                    .child(Icon::new(IconName::Download).size(px(10.0)).flex_shrink_0())
                    .child(div().min_w_0().truncate().child(latest))
                    .into_any_element())
            } else if v.outdated {
                v.latest.clone().map(|l| div().text_color(c.accent).child(format!("→ {l}")).into_any_element())
            } else if v.known && v.latest.is_some() {
                Some(div().flex().items_center().gap_1().text_color(c.success).child(Icon::new(IconName::Check).size(px(10.0))).child("Up to date").into_any_element())
            } else if v.updatable {
                let tip = format!("Check and update {}", p.name);
                Some(div().id(SharedString::from(format!("update-{}", p.id))).flex().items_center().gap_1().text_color(c.muted).cursor_pointer().hover(move |d| d.text_color(c.fg))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.update_provider(update_id.clone(), cx)))
                    .child(Icon::new(IconName::Download).size(px(10.0)))
                    .child("Update")
                    .into_any_element())
            } else if !v.known && checking {
                Some(div().text_color(c.subtle).child("Checking…").into_any_element())
            } else {
                None
            };
            let version = col(w_version).flex_col().items_start().gap(px(3.0)).text_size(T_XS)
                .when(!v.current.is_empty(), |d| d.child(div().max_w(px(w_version)).truncate().font_family(mono.clone()).text_size(T_SM).text_color(c.muted).child(v.current.clone())))
                .children(status);

            let model: AnyElement = if p.model_arg.is_some() {
                let list = self.models.get(&p.id).cloned().unwrap_or_default();
                let mut options = vec![(String::new(), "CLI default".to_string())];
                options.extend(list.iter().map(|m| (m.id.clone(), m.label.clone())));
                let chosen = s.agent_models.get(&p.id).cloned().unwrap_or_default();
                let label = options.iter().find(|(id, _)| *id == chosen).map_or_else(|| if chosen.is_empty() { "CLI default".to_string() } else { chosen.clone() }, |(_, l)| l.clone());
                let id = p.id.clone();
                self.select_button_flex(&format!("model-{}", p.id), label, options, 240.0, s.agent_models.contains_key(&p.id), c, cx, move |this, value, cx| {
                    let id = id.clone();
                    this.update_state(cx, |s| {
                        if value.is_empty() {
                            s.agent_models.remove(&id);
                        } else {
                            s.agent_models.insert(id, value);
                        }
                    });
                })
            } else {
                div().text_size(T_SM).text_color(c.subtle).child("picks its own").into_any_element()
            };

            let auto: AnyElement = if p.auto_approve_args.is_empty() {
                div().text_size(T_SM).text_color(c.subtle).child("—").into_any_element()
            } else {
                let (id, on) = (p.id.clone(), s.auto_approve.contains(&p.id));
                let tip = if on { "Auto-approve is on — runs tools and edits without asking. Click to turn off." } else { "Auto-approve — skip permission prompts on start. Only for sandboxes or work you can undo." };
                div().id(SharedString::from(format!("auto-{id}"))).size(px(26.0)).flex().items_center().justify_center().rounded(R_SM).cursor_pointer()
                    .when(on, |d| d.bg(alpha(c.warning, 0.16)).text_color(c.warning))
                    .when(!on, |d| d.text_color(c.subtle).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.update_state(cx, |s| {
                            if s.auto_approve.contains(&id) {
                                s.auto_approve.retain(|x| *x != id);
                            } else {
                                s.auto_approve.push(id);
                            }
                        });
                    }))
                    .child(Icon::new(if on { IconName::Zap } else { IconName::Shield }).size(ICON_SM))
                    .into_any_element()
            };

            let (star_id, star_name) = (p.id.clone(), p.name.clone());
            let star = div().id(SharedString::from(format!("default-star-{star_id}"))).size(px(26.0)).flex().items_center().justify_center().rounded(R_SM)
                .when(is_default, |d| d.tooltip(|window, cx| Tooltip::new("Default agent for new panes").build(window, cx)).child(crate::ui::code_pickers::star_icon(c.accent, 14.0)))
                .when(!is_default, |d| d.text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(move |window, cx| Tooltip::new(format!("Set {star_name} as default agent")).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = star_id.clone();
                        this.update_state(cx, |s| s.default_provider = if id == "winfer" { None } else { Some(id) });
                    }))
                    .child(Icon::new(IconName::Star).size(ICON_SM)));

            table = table.child(
                div().flex().items_center().gap(SP_6).px(SP_5).min_h(px(58.0)).py(SP_4)
                    .when(i + 1 < n, |d| d.border_b_1().border_color(c.border))
                    .when(is_default, |d| d.bg(alpha(c.accent, 0.04)).rounded(R_SM))
                    .child(name)
                    .child(version)
                    .child(col(w_model).child(model))
                    .child(col(w_auto).justify_center().child(auto))
                    .child(col(w_star).justify_end().child(star)),
            );
        }
        let foot = div().flex().items_center().gap(SP_3).pt(SP_5).text_size(T_XS).text_color(c.subtle)
            .child(Icon::new(IconName::Zap).size(ICON_XS))
            .child("Auto-approve skips permission prompts when the agent starts: only in sandboxes or on work you can undo. ★ sets the agent new panes start with.");
        let installed = sect(c, "Installed").hint(summary).right(div().flex().items_center().gap(SP_3).child(check).children(update_all))
            .child(div().flex().flex_col().child(table).child(foot));

        // Agents to install.
        let missing: Vec<_> = s.providers.iter().filter(|p| !p.installed && p.id != "shell" && p.command.is_some()).collect();
        let cols = grid_cols(self.settings.as_ref().map_or(816.0, |u| u.content_w), 300.0, 24.0).min(2);
        let mut grid = card_grid(cols, px(24.0));
        for p in &missing {
            let command = p.command.clone().unwrap_or_default();
            let install: Option<String> = p.update.as_ref().and_then(|u| u.npm.as_ref().map(|n| format!("npm install -g {n}")).or_else(|| u.url.as_ref().map(|url| format!("curl -fsSL {url} | bash"))));
            let (id, name, copy) = (p.id.clone(), p.name.clone(), install.clone());
            grid = grid.child(div().flex().items_center().gap(SP_5).min_h(px(52.0)).py(SP_4).border_b_1().border_color(c.border)
                .child(plain_mark(c, &p.id, 20.0))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(p.name.clone()))
                    .child(div().font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(install.unwrap_or_else(|| format!("Needs `{command}` on PATH")))))
                .when_some(copy, |d, text| d.child(
                    button(c, SharedString::from(format!("copy-install-{id}")), Look::Ghost)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            this.toast(format!("Copied install command for {name}"), cx);
                        }))
                        .child(Icon::new(IconName::Copy).size(ICON_XS))
                        .child("Copy"),
                )));
        }
        let plugins_row = div().id("agents-more-plugins").flex().items_center().gap(SP_5).h(px(44.0)).text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.accent).cursor_pointer().hover(|d| d.opacity(0.8))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings_page("plugins", window, cx)))
            .child(div().size(px(20.0)).flex().items_center().justify_center().text_color(c.muted).child(Icon::new(IconName::Puzzle).size(ICON_SM)))
            .child("More agents come from plugins ›");
        let check_link = button(c, "agents-install-check", Look::Ghost).on_click(cx.listener(|this, _, _, cx| this.check_versions(cx))).child("Check");
        let install_section = div().relative()
            .child(canvas(move |bounds, _, _| install_bounds.set(Some(bounds)), |_, _, _, _| {}).absolute().size_full())
            .child(if missing.is_empty() {
                sect(c, "Available to install").child(plugins_row).into_any_element()
            } else {
                sect(c, "Available to install").hint("Copy the command, run it in a terminal, then Check.").right(check_link)
                    .child(div().flex().flex_col().child(grid).child(plugins_row)).into_any_element()
            });

        page_col().child(installed).child(install_section)
    }

    /// New panes: the default agent, what's used when it isn't installed, and worktrees.
    fn agents_panes(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx).clone();
        let chosen = s.default_provider.clone().unwrap_or_else(|| "winfer".into());
        let resolved = s.default_provider_id();
        let cols = grid_cols(self.settings.as_ref().map_or(816.0, |u| u.content_w), 170.0, 8.0).min(4);
        let mut grid = card_grid(cols, SP_4);
        for p in &s.providers {
            let on = p.id == chosen;
            let id = p.id.clone();
            let status = match p.id.as_str() {
                "shell" => "no agent",
                _ if !p.installed => "not installed",
                "winfer" => "recommended",
                _ => "installed",
            };
            let mark = if p.id == "shell" { div().size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().text_color(c.muted).child(Icon::new(IconName::SquareTerminal).size(ICON_SM)) } else { plain_mark(c, &p.id, 20.0) };
            let tile = card(c).flex_row().items_center().gap(SP_5).h(px(52.0)).px(SP_6)
                .map(|d| if on { picked(c, d) } else { d })
                .when(!p.installed && p.id != "shell", |d| d.opacity(0.5))
                .child(mark)
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(p.name.clone()))
                    .child(div().text_size(T_XS).text_color(c.subtle).child(status)));
            grid = grid.child(tile.id(SharedString::from(format!("default-agent-{id}"))).cursor_pointer()
                .when(!on, |d| d.hover(move |d| d.bg(c.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let id = id.clone();
                    this.update_state(cx, |s| s.default_provider = if id == "winfer" { None } else { Some(id) });
                })));
        }

        // Not installed: what new panes start instead.
        let fallback_note = (chosen != resolved).then(|| {
            banner(c.warning, IconName::TriangleAlert, format!("{} isn't installed, so new panes start {} until it is.", s.provider_name(&chosen), s.provider_name(&resolved)))
        });
        let mut chain = div().flex().items_center().gap(SP_4).text_size(T_SM).text_color(c.muted);
        for (i, id) in ["winfer", "claude", "shell"].into_iter().enumerate() {
            if i > 0 {
                chain = chain.child(Icon::new(IconName::ChevronRight).size(ICON_XS).text_color(c.subtle));
            }
            let mark = if id == "shell" { div().size(px(16.0)).flex().items_center().justify_center().text_color(c.muted).child(Icon::new(IconName::SquareTerminal).size(ICON_XS)) } else { plain_mark(c, id, 16.0) };
            chain = chain.child(div().flex().items_center().gap(SP_3).child(mark).child(s.provider_name(id)));
        }
        let default = sect(c, "Default agent").hint("⌘T, splits and new windows start this agent.").mark(self.reset_mark("agents.default", c, cx))
            .child(grid)
            .children(fallback_note)
            .child(rows(c).child(srow(c, "When the default agent isn't installed").desc("New panes start the first one installed.").control(chain)));

        let workspace = s.active().map(|w| (w.name.clone(), w.use_worktrees));
        let worktree = workspace.map(|(name, on)| {
            let toggle = self.toggle("use-worktrees", on, c, cx, |this, cx| this.update_state(cx, |s| {
                if let Some(w) = s.active_mut() {
                    w.use_worktrees = !w.use_worktrees;
                }
            }));
            let tag = div().flex().items_center().gap(SP_2).h(px(20.0)).px(SP_3).rounded(px(5.0)).bg(c.hover).text_size(T_XS).text_color(c.muted)
                .child(Icon::new(IconName::FolderOpen).size(px(11.0))).child(name.clone());
            sect(c, "This workspace").hint(format!("Saved for {name} only.")).right(tag)
                .child(rows(c).child(srow(c, "Always open new agents in their own worktree").desc("Each agent gets its own git worktree, so agents can't overwrite each other's files.").control(toggle)))
        });

        let clean = super::cleanup::auto_clean(&s);
        let clean_toggle = self.toggle("auto-clean-worktrees", clean, c, cx, move |this, cx| this.set_rest("worktrees", "autoClean", json!(!clean), cx));
        let clean_mark = self.reset_mark("worktrees.autoClean", c, cx);
        let clean_hint = super::settings_harness::hint("Auto-clean merged worktrees").unwrap_or_else(|| "Removes a task's worktree once its branch is merged.".into());
        let cleanup = sect(c, "All workspaces")
            .child(rows(c).child(srow(c, "Auto-clean merged worktrees").desc(clean_hint).reset(clean_mark).control(clean_toggle)));

        page_col().child(default).children(worktree).child(cleanup)
    }

    /// System prompt: the editor, always open.
    fn agents_prompt(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx).clone();
        let mono = crate::fonts::mono(cx);
        let prompt = self.settings.as_ref().unwrap().system_prompt.clone();
        let text = prompt.read(cx).value().to_string();
        let saved = s.system_prompt_of();
        let dirty = text.trim() != saved.trim();
        let state = match s.system_prompt.as_deref() {
            None => "default",
            Some(t) if t.trim().is_empty() => "none",
            Some(_) => "custom",
        };
        let _ = window;
        // Default puts the built-in prompt back, None saves an empty one; Custom is any other text.
        let mut pick = seg_track(c);
        for (value, label, tip) in [("default", "Default", "Use winfer's built-in prompt"), ("custom", "Custom", "Edit the text below and save"), ("none", "None", "Start agents without a system prompt")] {
            pick = pick.child(seg_item(c, SharedString::from(format!("prompt-mode-{value}")), value == state)
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let (stored, text) = match value {
                        "default" => (None, crate::model::DEFAULT_SYSTEM_PROMPT.to_string()),
                        "none" => (Some(String::new()), String::new()),
                        _ => return,
                    };
                    this.update_state(cx, |s| s.system_prompt = stored);
                    if let Some(ui) = this.settings.as_ref() {
                        ui.system_prompt.update(cx, |e, cx| e.set_value(text, window, cx));
                    }
                }))
                .child(label));
        }
        let lines = if text.trim().is_empty() { 0 } else { text.lines().count() };
        let save = cx.listener(|this, _: &ClickEvent, _, cx| {
            let Some(ui) = this.settings.as_ref() else { return };
            let text = ui.system_prompt.read(cx).value().trim().to_string();
            this.update_state(cx, |s| s.system_prompt = if text == crate::model::DEFAULT_SYSTEM_PROMPT { None } else { Some(text.clone()) });
            this.toast("System prompt saved", cx);
        });
        let discard = cx.listener(|this, _: &ClickEvent, window, cx| {
            let text = this.state.read(cx).system_prompt_of();
            if let Some(ui) = this.settings.as_ref() {
                ui.system_prompt.update(cx, |e, cx| e.set_value(text, window, cx));
            }
        });
        let editor = div().flex().flex_col().gap(SP_4)
            .child(div().p(SP_5).rounded(R_SM).border_1().border_color(c.border_strong).font_family(mono.clone()).child(Textarea::new(&prompt).h(px(240.0)).appearance(false).text_size(T_SM)))
            .child(div().flex().items_center().gap(SP_3).h(H_BTN).text_size(T_XS).text_color(c.subtle)
                .child(format!("{lines} line{} · {} characters", if lines == 1 { "" } else { "s" }, text.trim().chars().count()))
                .child(div().flex_1())
                .when(dirty, |d| d
                    .child(plain_button(c, "prompt-discard", "Discard").on_click(discard))
                    .child(button(c, "prompt-save", Look::Primary).child("Save").on_click(save)))
                .when(!dirty, |d| d.child(div().flex().items_center().gap_1().child(Icon::new(IconName::Check).size(px(11.0)).text_color(c.success)).child("Saved"))));
        page_col().child(sect(c, "System prompt").hint("Given to every agent when it starts or restarts. Changes apply to agents started after saving.")
            .child(rows(c).child(srow(c, "Prompt").desc("Default uses winfer's built-in prompt; None starts agents without one.").reset(self.reset_mark("agents.prompt", c, cx)).control(pick)))
            .child(editor))
    }

    /// Tools: the optional tools, by group.
    fn agents_tools(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx).clone();
        let tools = self.optional_tools(cx);
        let on_count = tools.iter().filter(|n| s.enabled_tools.iter().any(|t| t == *n)).count();
        let total = tools.len();
        let mut out = page_col();
        let mut first = true;
        for group in ["Browser", "Knowledge"] {
            let in_group: Vec<_> = tools.iter().copied().filter(|n| optional_tool_meta(n).0 == group).collect();
            if in_group.is_empty() {
                continue;
            }
            let mut list = rows(c);
            for name in in_group {
                let on = s.enabled_tools.iter().any(|t| t == name);
                let (_, label, hint, _) = optional_tool_meta(name);
                let toggle = self.toggle(SharedString::from(format!("tool-{name}")), on, c, cx, move |this, cx| {
                    this.update_state(cx, |s| {
                        if s.enabled_tools.iter().any(|t| t == name) {
                            s.enabled_tools.retain(|t| t != name);
                        } else {
                            s.enabled_tools.push(name.to_string());
                        }
                    });
                });
                list = list.child(srow(c, label).desc(format!("{hint}.")).control(toggle));
            }
            let mut head = sect(c, group).hint(if group == "Knowledge" { "From the knowledge-base plugin." } else { "Rarely used tools stay off, so they don't spend context on every request." });
            if first {
                head = head.mark(self.reset_mark("agents.tools", c, cx)).right(div().text_size(T_SM).text_color(c.subtle).child(format!("{on_count} of {total} on")));
                first = false;
            }
            out = out.child(head.child(list));
        }
        out
    }

    /// Review & progress: checks when an agent finishes, and progress estimates.
    fn agents_review(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let _ = window;
        let s = self.state.read(cx).clone();
        let auto_tests = self.rest_bool("review", "autoTests", false, cx);
        let shots = self.rest_bool("review", "screenshots", true, cx);
        let progress_on = self.rest_bool("progress", "enabled", false, cx);
        let interval = s.rest.get("progress").and_then(|p| p["intervalSec"].as_u64()).unwrap_or(60);

        // When an agent finishes: two checks and what the review card then shows.
        let tests_toggle = self.toggle("review-tests", auto_tests, c, cx, move |this, cx| this.set_rest("review", "autoTests", Value::Bool(!auto_tests), cx));
        let shots_toggle = self.toggle("review-shots", shots, c, cx, move |this, cx| this.set_rest("review", "screenshots", Value::Bool(!shots), cx));
        let shows = [Some("the diff and a summary"), auto_tests.then_some("test results"), shots.then_some("a screenshot of the app")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let finishes = sect(c, "When an agent finishes").hint("Checks that run on their own and land on the agent's review card.")
            .child(rows(c)
                .child(srow(c, "Run tests when an agent finishes").desc("The project's tests, in the agent's folder.").reset(self.reset_mark("review.tests", c, cx)).control(tests_toggle))
                .child(srow(c, "Screenshot the dev server").desc("Shows the agent's running app on its review card.").reset(self.reset_mark("review.screenshots", c, cx)).control(shots_toggle)))
            .child(note(c, IconName::FileText, format!("The review card then shows {shows}.")));

        // Progress estimates.
        let on_toggle = self.toggle("progress-on", progress_on, c, cx, move |this, cx| this.set_rest("progress", "enabled", Value::Bool(!progress_on), cx));
        let ai_link = link(c, "progress-ai-link", "AI model").on_click(cx.listener(|this, _, window, cx| this.open_settings_page("ai", window, cx)));
        let sub = div().flex().flex_wrap().items_center().gap(SP_1).child("Asks the").child(ai_link).child("how far each working agent is.");
        let every = self.seg_control("progress-every", vec![(30u64, "30 s"), (60, "1 min"), (120, "2 min"), (300, "5 min")], interval, c, cx, |this, v, cx| this.set_rest("progress", "intervalSec", json!(v), cx));
        let progress = sect(c, "Progress").child(rows(c)
            .child(srow(c, "Estimate how far working agents are").desc_el(sub).reset(self.reset_mark("progress.enabled", c, cx)).control(on_toggle))
            .child(srow(c, "Check every").desc("Agents whose output didn't change are skipped, so idle panes cost nothing.").reset(self.reset_mark("progress.interval", c, cx)).control(every)
                .disabled(!progress_on, "Turn on progress estimates to change this")));

        page_col().child(finishes).child(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::tab_for_label;

    #[test]
    fn search_hits_open_the_right_agents_tab() {
        assert_eq!(tab_for_label("Default agent"), "panes");
        assert_eq!(tab_for_label("Instructions for every agent"), "prompt");
        assert_eq!(tab_for_label("Agent tools"), "tools");
        assert_eq!(tab_for_label("Check every"), "review");
        assert_eq!(tab_for_label("Auto-approve"), "agents");
    }
}
