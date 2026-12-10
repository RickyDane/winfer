//! Settings → WinferCode in six tabs: Interface, Models, Permissions, Efficiency, Custom APIs and
//! MCP servers (the "Visual + tabs" design in mockups/winfer-code-settings/d-visual-tabs.html).
//! The settings themselves load and save in `settings_harness.rs`.

use crate::theme::{H_BTN, ICON, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, T_MD, T_SM, T_XS};
use crate::ui::code_view::ViewWidth;
use super::settings::{plain_button, row};
use super::settings_kit::{SECTION_GAP, add_row, empty_full, orow, plain_icon, alpha, badge, banner, card, card_grid, kbd_key, page_col, picked, radio, rows, sect, srow};
use super::settings_harness::{BACKENDS, WINFER_PROVIDER, effort_label, hint, parse_efforts, parse_servers};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea};
use serde_json::{Value, json};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use winfer_backend::harness;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) enum CodeTab {
    #[default]
    Interface,
    Models,
    Permissions,
    Efficiency,
    Local,
    Mcp,
}

const TABS: [(CodeTab, &str, IconName); 6] = [
    (CodeTab::Interface, "Interface", IconName::LayoutPanelLeft),
    (CodeTab::Models, "Models", IconName::Cpu),
    (CodeTab::Permissions, "Permissions", IconName::ShieldCheck),
    (CodeTab::Efficiency, "Efficiency", IconName::Feather),
    (CodeTab::Local, "Custom APIs", IconName::Server),
    (CodeTab::Mcp, "MCP servers", IconName::Plug),
];

/// The tab a setting found by the settings search is on.
pub(super) fn tab_for_label(label: &str) -> CodeTab {
    match label {
        "Model" | "Reasoning effort" | "Main model" | "Sub-agents" => CodeTab::Models,
        l if l.starts_with("Sub-agent model") => CodeTab::Models,
        "Permission mode" | "Auto-approve in panes" | "Always-allowed commands" | "Resume after usage limits" => CodeTab::Permissions,
        "Micro-compact at" | "Full compact at" | "Context compaction" => CodeTab::Efficiency,
        "Custom APIs" | "Custom & local APIs" | "Use custom / local API" | "Endpoint URL" | "API format"
        | "OpenRouter provider routing" | "Only providers" | "Allow fallbacks" | "Provider order" | "Ignore providers" | "Sort by" | "Quantizations" | "Data collection" | "Require parameters" | "Zero Data Retention (ZDR)"
        | "Local models" | "Use local models" | "Host / Port" | "API path" | "API key" | "Context window" | "Thinking levels" | "Send level to chat template" | "Web search" | "Connection" => CodeTab::Local,
        l if l.starts_with("Thinking budget") => CodeTab::Local,
        "MCP servers" | "Tools" => CodeTab::Mcp,
        _ => CodeTab::Interface,
    }
}

/// A tab by its name in lower case without spaces ("custom", "local", "mcp", …), for the dev layer.
#[cfg(debug_assertions)]
pub(super) fn tab_named(name: &str) -> CodeTab {
    let lower = name.to_lowercase().replace(' ', "");
    if lower.starts_with("local") {
        return CodeTab::Local;
    }
    TABS.iter().find(|(_, label, _)| label.to_lowercase().replace(' ', "").starts_with(&lower)).map_or(CodeTab::Interface, |t| t.0)
}

/// The page's own state: its tab and what its controls are doing.
#[derive(Default)]
pub(super) struct CodeUi {
    pub(super) tab: CodeTab,
    pub(super) local_scroll: ScrollHandle,
    local_query: Option<Entity<InputState>>,
    logos: super::model_logos::ModelLogos,
    /// Where the context bar was last laid out, to turn a pointer into a percentage.
    ctx_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The compaction marker being dragged and where it is (saved on release).
    drag: Option<(&'static str, u64)>,
    mcp_json: bool,
    new_server: Option<(Entity<InputState>, Entity<InputState>)>,
    new_level: Option<Entity<InputState>>,
}

/// The web interface's display options: key, label, line under it, default, icon and group.
const WEB_OPTS: [(&str, &str, &str, bool, IconName, &str); 10] = [
    ("showContext", "Context meter", "Click it for the breakdown", true, IconName::Gauge, "Status line"),
    ("showCost", "Session cost", "When the backend reports one", true, IconName::Coins, "Status line"),
    ("showRate", "Tokens per second", "Next to the working indicator", true, IconName::Zap, "Status line"),
    ("showPlan", "Plan above the composer", "Todos and running sub-agents", true, IconName::ListChecks, "Transcript"),
    ("expandThinking", "Show thinking", "Expanded, not collapsed", false, IconName::Brain, "Transcript"),
    ("expandShell", "Live shell output", "Open while a command runs", false, IconName::SquareTerminal, "Transcript"),
    ("compactTools", "Compact tool calls", "One live row, click to expand", true, IconName::Rows3, "Transcript"),
    ("showBgNotes", "Background task results", "One row per finished task; off hides them", true, IconName::Info, "Transcript"),
    ("compact", "Compact layout", "Tighter spacing", false, IconName::FoldVertical, "Transcript"),
    ("sendAnimation", "Animated send button", "Its nebula drifts while working", true, IconName::Sparkles, "Transcript"),
];

#[derive(Clone, Copy, PartialEq)]
enum Cap {
    Allow,
    Asks,
    Block,
}

/// Permission modes from safest to freest: id, label, line under it, what it does, and whether
/// reading files, editing files and running commands are allowed, ask first or are blocked.
const MODES: [(&str, &str, &str, &str, [Cap; 3]); 5] = [
    ("plan", "Plan", "read-only", "Plans without changing anything; read-only commands run, others ask.", [Cap::Allow, Cap::Block, Cap::Asks]),
    ("yolo-plan", "Autopilot plan", "read-only, no asking", "Plans without changing anything; its tools run without approval.", [Cap::Allow, Cap::Block, Cap::Allow]),
    ("ask", "Ask", "asks first", "Asks before edits, commands and network access.", [Cap::Allow, Cap::Asks, Cap::Asks]),
    ("auto-edit", "Auto-edit", "commands ask", "File edits go through; commands still ask.", [Cap::Allow, Cap::Allow, Cap::Asks]),
    ("yolo", "Autopilot", "nothing asks", "Nothing asks before editing files or running commands. Use it where mistakes are cheap.", [Cap::Allow, Cap::Allow, Cap::Allow]),
];

const EFFORTS: [(&str, &str); 7] = [("", "Default"), ("minimal", "Min"), ("low", "Low"), ("medium", "Med"), ("high", "High"), ("xhigh", "XHigh"), ("max", "Max")];

/// How risky a permission mode is, as a color.
fn mode_color(c: Colors, mode: &str, auto_approve: bool) -> Hsla {
    match mode {
        _ if auto_approve => c.danger,
        "auto-edit" => c.warning,
        "yolo" => c.danger,
        _ => c.success,
    }
}

/// The backend a model spec runs on (`chatgpt`, `claude`, `codex`, `local`, …).
fn backend_of(spec: &str) -> String {
    match spec.split_once('/') {
        Some((b, _)) if BACKENDS.iter().any(|(id, _)| *id == b) => b.to_string(),
        _ => harness::backend::parse_spec(spec).0.id().to_string(),
    }
}

/// The context window from a model's detail line ("Local · http://… · 100k context · winfer tools").
fn context_of(detail: &str) -> Option<String> {
    detail.split(" · ").find(|p| p.contains("context")).map(|p| p.trim().to_string())
}

fn backend_label(id: &str) -> &str {
    BACKENDS.iter().find(|(b, _)| *b == id).map_or(id, |(_, l)| *l)
}

/// The web interface as it will look: updates with every display option and the text size.
struct Preview {
    scale: f32,
    context: bool,
    cost: bool,
    rate: bool,
    plan: bool,
    thinking: bool,
    shell: bool,
    compact_tools: bool,
    compact: bool,
    width: ViewWidth,
    model: String,
    mode: String,
}

fn web_preview(c: Colors, mono: SharedString, p: Preview) -> Div {
    let fs = 11.0 * p.scale;
    // A typical pane is ~1100px wide: the column's share of it.
    let frac = p.width.max_width().map_or(1.0, |m| m / 1100.0);
    let gap = if p.compact { fs * 0.35 } else { fs * 0.7 };
    let tool = |text: &str, diff: bool, running: bool, more: bool| {
        div().flex().items_center().gap(px(fs * 0.5)).px(px(fs * 0.6)).py(px(fs * 0.32)).rounded(px(fs * 0.5)).bg(c.raised).border_1().border_color(c.edge).overflow_hidden().whitespace_nowrap()
            .font_family(mono.clone()).text_size(px(fs * 0.88)).text_color(c.muted)
            .child(div().size(px(fs * 0.5)).flex_shrink_0().rounded_full().bg(if running { c.warning } else { c.success }))
            .child(text.to_string())
            .when(diff, |d| d.child(div().text_color(c.success).child("+4")).child(div().text_color(c.danger).child("−2")))
            .when(more, |d| d.child(div().flex_1()).child(div().text_color(c.subtle).child("›")))
    };
    let mut items: Vec<Div> = vec![div().flex().justify_end().child(div().max_w(relative(0.8)).px(px(fs * 0.7)).py(px(fs * 0.4)).rounded(px(fs * 0.8)).bg(alpha(c.accent, 0.18)).text_color(c.fg).child("fix the flaky upload test"))];
    items.push(if p.thinking {
        div().pl(px(fs * 0.7)).py(px(fs * 0.3)).border_l_2().border_color(c.border_strong).italic().text_color(c.subtle).child("The retry resolves before the mock server answers, so the second attempt races the first…")
    } else {
        div().italic().text_color(c.subtle).child("Thought for 4s ›")
    });
    if p.compact_tools {
        items.push(tool("3 tool calls · Edit src/upload.ts", true, false, true));
    } else {
        items.push(tool("Read src/upload.ts", false, false, false));
        items.push(tool("Grep \"retry\" src/", false, false, false));
        items.push(tool("Edit src/upload.ts", true, false, false));
    }
    items.push(if p.shell {
        div().flex().flex_col().px(px(fs * 0.7)).py(px(fs * 0.45)).rounded(px(fs * 0.5)).bg(if c.light { hsla(0.0, 0.0, 0.0, 0.04) } else { hsla(0.0, 0.0, 0.0, 0.35) }).font_family(mono.clone()).text_size(px(fs * 0.86)).text_color(c.muted)
            .child("$ pnpm test upload").child(div().text_color(c.success).child("✓ retries after timeout (212 ms)")).child(div().text_color(c.success).child("✓ 12 passed"))
    } else {
        tool("$ pnpm test upload", false, true, true)
    });
    if p.plan {
        items.push(div().flex().flex_col().gap(px(fs * 0.15)).px(px(fs * 0.7)).py(px(fs * 0.4)).rounded(px(fs * 0.5)).bg(c.raised).border_1().border_color(c.edge).text_size(px(fs * 0.92)).text_color(c.subtle)
            .child(div().line_through().child("☑ Find the race")).child(div().line_through().child("☑ Await the mock server")).child(div().text_color(c.fg).child("◐ Run the upload tests")));
    }
    items.push(div().flex().gap_1().text_size(px(fs * 0.9)).text_color(c.accent).child("✻ Working…").child(div().text_color(c.subtle).child(if p.rate { "14s · 86 tok/s" } else { "14s" })));
    let status = div().flex().items_center().gap(px(fs)).px(px(fs * 0.9)).pt(px(fs * 0.4)).pb(px(fs * 0.55)).font_family(mono.clone()).text_size(px(fs * 0.85)).text_color(c.subtle).whitespace_nowrap()
        .child(format!("{} · {}", p.model, p.mode))
        .child(div().flex_1())
        .when(p.context, |d| d.child(div().flex().items_center().gap(px(fs * 0.4))
            .child(div().w(px(fs * 3.5)).h(px(fs * 0.45)).rounded_full().bg(c.active).child(div().h_full().w(relative(0.42)).rounded_full().bg(c.accent)))
            .child("42%")))
        .when(p.cost, |d| d.child("$0.18"));
    // The screen's content is positioned absolutely, so it never makes the preview taller than the
    // option list beside it: what doesn't fit scrolls off the top, like a real transcript.
    div().relative().flex_1().min_h_0().rounded(px(7.0)).bg(c.app).overflow_hidden().child(
        div().absolute().top_0().left_0().size_full().flex().flex_col().items_center()
            .child(div().w(relative(frac)).flex_1().min_h_0().overflow_hidden().flex().flex_col().justify_end().gap(px(gap)).px(px(fs * 0.9)).pt(px(fs * 0.9)).pb(px(fs * 0.4)).text_size(px(fs)).children(items))
            .child(div().w(relative(frac)).px(px(fs * 0.9)).mb(px(fs * 0.5)).child(div().px(px(fs * 0.7)).py(px(fs * 0.55)).rounded(px(fs * 0.6)).bg(c.raised).border_1().border_color(c.edge).text_size(px(fs)).text_color(c.subtle).child("Ask WinferCode…")))
            .child(status.w_full()),
    )
}

impl Root {
    /// The tab bar under the page header.
    pub(super) fn code_tabs(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let tab = self.harness_page.ui.tab;
        let st = self.harness_page.settings.clone().unwrap_or(Value::Null);
        let approve_on = self.state.read(cx).auto_approve.iter().any(|p| p == WINFER_PROVIDER);
        let mode_dot = mode_color(c, st["mode"].as_str().unwrap_or("ask"), approve_on);
        let local_on = st["localApis"].as_array().is_some_and(|a| a.iter().any(|e| e["enabled"] == true))
            || st["local"]["enabled"] == true;
        let servers = st["mcpServers"].as_object().map_or(0, |m| m.len());
        let mut bar = super::settings_kit::utab_bar(c);
        for (t, label, _) in TABS {
            let extra: Option<AnyElement> = match t {
                CodeTab::Permissions => Some(div().size(px(5.0)).rounded_full().bg(mode_dot).into_any_element()),
                CodeTab::Local if local_on => Some(div().size(px(5.0)).rounded_full().bg(c.success).into_any_element()),
                CodeTab::Mcp if servers > 0 => Some(div().text_size(crate::theme::T_XS).font_weight(FontWeight::NORMAL).text_color(c.subtle).child(servers.to_string()).into_any_element()),
                _ => None,
            };
            bar = bar.child(super::settings_kit::utab(c, SharedString::from(format!("code-tab-{label}")), label, t == tab, extra).on_click(cx.listener(move |this, _, _, cx| this.open_code_tab(t, cx))));
        }
        bar
    }

    pub(super) fn open_code_tab(&mut self, tab: CodeTab, cx: &mut Context<Self>) {
        self.harness_page.ui.tab = tab;
        self.scroll_settings_top();
        cx.notify();
    }

    pub(super) fn page_harness(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.load_harness(window, cx);
        let body = match self.harness_page.ui.tab {
            CodeTab::Interface => self.code_interface(c, window, cx),
            CodeTab::Models => self.code_models(c, cx),
            CodeTab::Permissions => self.code_permissions(c, cx),
            CodeTab::Efficiency => self.code_efficiency(c, cx),
            CodeTab::Local => self.code_local(c, window, cx),
            CodeTab::Mcp => self.code_mcp(c, window, cx),
        };
        let error = self.harness_page.result.as_ref().and_then(|r| r.as_ref().err()).map(|e| div().pt(SP_6).text_size(T_SM).text_color(c.danger).child(e.clone()));
        body.children(error)
    }

    /* Interface */

    fn code_interface(&mut self, c: Colors, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let web = self.code_web("web", true, cx);
        let mono = crate::fonts::mono(cx);
        // The two styles as picks with a thumbnail: the native timeline and the terminal UI.
        let thumb = |tui: bool| {
            let (bg, line, lit) = if tui { (c.ink, alpha(c.on_accent, 0.22), alpha(c.success, 0.6)) } else { (c.app, c.border_strong, alpha(c.accent, 0.5)) };
            let bar = |top: f32, w: f32, col: Hsla| div().absolute().left(px(8.0)).top(px(top)).w(px(w)).h(px(4.0)).rounded(px(if tui { 0.0 } else { 2.0 })).bg(col);
            div().relative().w(px(84.0)).h(px(56.0)).flex_shrink_0().rounded(px(7.0)).overflow_hidden().bg(bg).border_1().border_color(c.border)
                .child(bar(9.0, 44.0, line)).child(bar(18.0, 60.0, line)).child(bar(27.0, 30.0, lit))
                .child(div().absolute().left(px(6.0)).right(px(6.0)).bottom(px(6.0)).h(px(10.0)).rounded(px(if tui { 0.0 } else { 4.0 })).border_1().border_color(line))
        };
        let style = |id: &'static str, title: &'static str, sub: &'static str, tui: bool, on: bool, cx: &mut Context<Self>| {
            let d = card(c).flex_row().items_center().gap(px(12.0)).p(px(10.0)).min_h(px(52.0)).cursor_pointer();
            let d = if on { picked(c, d) } else { d.hover(move |d| d.bg(c.hover)) };
            d.id(id)
                .on_click(cx.listener(move |this, _, _, cx| this.set_rest("codeWeb", "web", json!(id == "style-web"), cx)))
                .child(thumb(tui))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title))
                    .child(div().text_size(T_XS).text_color(c.subtle).child(sub)))
                .child(radio(c, on))
        };
        let styles = card_grid(2, px(10.0))
            .child(style("style-web", "Native", "Timeline, inline diffs, approvals", false, web, cx))
            .child(style("style-tui", "Terminal (TUI)", "The classic terminal UI", true, !web, cx));

        // The display options in their groups, with a preview beside them that follows every change.
        let mut on_of: HashMap<&str, bool> = HashMap::new();
        let mut groups: Vec<(&str, super::settings_kit::Panel)> = Vec::new();
        for (key, label, sub, default, _, g) in WEB_OPTS {
            let on = self.code_web(key, default, cx);
            on_of.insert(key, on);
            if groups.last().is_none_or(|l| l.0 != g) {
                groups.push((g, rows(c)));
            }
            let toggle = self.toggle(SharedString::from(format!("web-opt-{key}")), on, c, cx, move |this, cx| this.set_rest("codeWeb", key, json!(!on), cx));
            let row = srow(c, label).desc(format!("{sub}.")).control(toggle).disabled(!web, "Only for panes that use the native interface");
            if let Some(last) = groups.last_mut() {
                last.1 = std::mem::replace(&mut last.1, rows(c)).child(row);
            }
        }
        let scale = self.state.read(cx).rest.get("codeWeb").and_then(|v| v["textScale"].as_f64()).unwrap_or(1.0);
        let st = self.harness_page.settings.clone().unwrap_or(Value::Null);
        let model = st["model"].as_str().filter(|m| !m.is_empty()).map_or("automatic".to_string(), |m| m.rsplit('/').next().unwrap_or(m).to_string());
        let opt = |k: &str| on_of.get(k).copied().unwrap_or(false);
        let view_width = ViewWidth::from_settings(&self.state.read(cx).rest);
        let preview = Preview {
            scale: scale as f32,
            context: opt("showContext"),
            cost: opt("showCost"),
            rate: opt("showRate"),
            plan: opt("showPlan"),
            thinking: opt("expandThinking"),
            shell: opt("expandShell"),
            compact_tools: opt("compactTools"),
            compact: opt("compact"),
            width: view_width,
            model,
            mode: st["mode"].as_str().unwrap_or("ask").to_string(),
        };
        let live = card(c).w(px(272.0)).flex_shrink_0().p(SP_4).when(!web, |d| d.opacity(0.45))
            .child(div().flex().items_center().px(SP_1).pb(px(7.0)).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle)
                .child("Preview").child(div().flex_1()).child(div().font_weight(FontWeight::NORMAL).child(format!("{}%", (scale * 100.0).round()))))
            .child(web_preview(c, mono.clone(), preview));
        let mut left = div().flex_1().min_w_0().flex().flex_col();
        for (g, list) in groups {
            left = left.child(sect(c, g).child(list));
        }
        // The preview runs as tall as the option rows beside it.
        let options = div().flex().gap(px(20.0)).child(left).child(div().flex().flex_col().pt(SECTION_GAP + px(32.0)).child(live.flex_1().min_h(px(260.0)).max_h(px(440.0))));

        let width_seg = self.seg_control("view-width", ViewWidth::ALL.map(|w| (w, w.label())).to_vec(), view_width, c, cx, |this, w, cx| this.set_rest("codeWeb", "viewWidth", json!(w.key()), cx));
        let text_size = self.stepper(
            "code-text",
            format!("{}%", (scale * 100.0).round()),
            c,
            cx,
            (scale > 0.8 + 0.001).then_some(move |this: &mut Self, cx: &mut Context<Self>| this.set_rest("codeWeb", "textScale", json!(((scale - 0.05) * 20.0).round() / 20.0), cx)),
            (scale < 1.5 - 0.001).then_some(move |this: &mut Self, cx: &mut Context<Self>| this.set_rest("codeWeb", "textScale", json!(((scale + 0.05) * 20.0).round() / 20.0), cx)),
        );
        let text_reset = (scale != 1.0).then(|| super::settings_kit::reset_chip(c, "text-reset").on_click(cx.listener(|this, _, _, cx| this.set_rest("codeWeb", "textScale", json!(1.0), cx))).into_any_element());
        let sidebar = self.harness_toggle("planSidebar", st["planSidebar"] == true, c, cx);
        let zoom = if cfg!(target_os = "macos") { "Also ⌘+ / ⌘− in a WinferCode pane." } else { "Also Ctrl + / Ctrl − in a WinferCode pane." };
        page_col()
            .child(sect(c, "Style").hint("How new WinferCode panes look. Open panes keep the style they started with.").child(styles))
            .child(options)
            .child(sect(c, "Layout").child(
                rows(c)
                    .child(srow(c, "View width").desc("How wide the transcript and composer are. Narrow panes always fill themselves.").hint(ViewWidth::ALL.iter().filter(|w| w.label() != w.sub()).map(|w| format!("{}: {}", w.label(), w.sub())).collect::<Vec<_>>().join(" · ")).control(width_seg).disabled(!web, "Only for panes that use the native interface"))
                    .child(srow(c, "Text size").desc(zoom).reset(text_reset).control(text_size).disabled(!web, "Only for panes that use the native interface"))
                    .child(srow(c, "Plan sidebar").desc("Both styles: the plan sits on the right when the pane is wide enough. /sidebar toggles it in a session.").control(sidebar)),
            ))
    }

    /* Models */

    fn code_models(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let st = self.harness_page.settings.clone().unwrap_or(Value::Null);
        let loading = self.harness_page.models.is_none();
        let list = self.harness_page.models.clone().unwrap_or_default();
        let model = st["model"].as_str().unwrap_or_default().to_string();
        let mut options = vec![(String::new(), "Automatic".to_string())];
        for (id, label) in BACKENDS {
            options.extend(list.iter().filter(|m| m["spec"].as_str().is_some_and(|s| s.starts_with(&format!("{id}/")))).map(|m| (m["spec"].as_str().unwrap_or_default().to_string(), format!("{label} · {}", m["label"].as_str().unwrap_or_default()))));
        }
        if !model.is_empty() && !options.iter().any(|o| o.0 == model) {
            options.push((model.clone(), model.clone()));
        }
        let current = options.iter().find(|o| o.0 == model).map_or(model.clone(), |o| o.1.clone());
        let current = if loading && !model.is_empty() { model.clone() } else { current };
        let select = div().w(px(260.0)).child(self.select_button_flex("harness-model", current, options, 320.0, false, c, cx, |this, v, cx| this.save_harness("model", json!(v), cx)));
        let effort = EFFORTS.iter().map(|e| e.0).find(|e| Some(*e) == st["effort"].as_str()).unwrap_or("");
        let efforts = self.seg_control("effort", EFFORTS.to_vec(), effort, c, cx, |this, value, cx| this.save_harness("effort", if value.is_empty() { Value::Null } else { json!(value) }, cx));
        let now = if model.is_empty() { self.harness_page.auto_backend.clone().unwrap_or_else(|| "chatgpt".into()) } else { backend_of(&model) };
        let resolved = if model.is_empty() { format!("Automatic → {}", backend_label(&now)) } else { format!("Runs on {}", backend_label(&now)) };

        // One row per backend: what its sub-agents run on. The backend the main model runs on is tagged.
        let levels = |all: &[&str], empty: &str| std::iter::once((String::new(), empty.to_string())).chain(all.iter().map(|e| (e.to_string(), e.to_string()))).collect::<Vec<_>>();
        let mut subs = rows(c);
        for (id, label) in BACKENDS {
            let cur = st["subagents"][id].clone();
            let prefix = format!("{id}/");
            let mut opts = vec![(String::new(), "Same as main model".to_string())];
            opts.extend(list.iter().filter_map(|m| {
                let spec = m["spec"].as_str()?;
                (spec.starts_with(&prefix) && !spec.ends_with("-fast")).then(|| (spec[prefix.len()..].to_string(), m["label"].as_str().unwrap_or_default().to_string()))
            }));
            let sub_model = cur["model"].as_str().unwrap_or_default().to_string();
            if !sub_model.is_empty() && !opts.iter().any(|o| o.0 == sub_model) {
                opts.push((sub_model.clone(), sub_model.clone()));
            }
            let shown = opts.iter().find(|o| o.0 == sub_model).map_or(sub_model.clone(), |o| o.1.clone());
            let keep = cur["effort"].clone();
            let model_select = self.select_button_flex(&format!("sub-{id}"), shown, opts, 240.0, false, c, cx, move |this, v, cx| {
                let Some(st) = this.harness_page.settings.as_ref() else { return };
                let mut next = st["subagents"].as_object().cloned().unwrap_or_default();
                if v.is_empty() { next.remove(id); } else { next.insert(id.to_string(), json!({ "model": v, "effort": keep })); }
                this.save_harness("subagents", Value::Object(next), cx);
            });
            let effort_select = (!sub_model.is_empty() && id != "claude").then(|| {
                let (m, e) = (sub_model.clone(), cur["effort"].as_str().unwrap_or_default().to_string());
                self.select_button_flex(&format!("sub-effort-{id}"), if e.is_empty() { "Default effort".into() } else { e }, levels(&["minimal", "low", "medium", "high", "xhigh"], "Default effort"), 160.0, false, c, cx, move |this, v, cx| {
                    let Some(st) = this.harness_page.settings.as_ref() else { return };
                    let mut next = st["subagents"].as_object().cloned().unwrap_or_default();
                    next.insert(id.to_string(), json!({ "model": m, "effort": if v.is_empty() { Value::Null } else { json!(v) } }));
                    this.save_harness("subagents", Value::Object(next), cx);
                })
            });
            let desc = match id {
                "chatgpt" => "Sub-agents on your ChatGPT plan.",
                "claude" => "Sub-agents through your Claude login.",
                "codex" => "Sub-agents through your Codex login.",
                _ => "Sub-agents on an endpoint from Custom APIs.",
            };
            subs = subs.child(
                srow(c, label.replace(" account", ""))
                    .when(id == now, |r| r.badge(badge(c.accent, "active backend")))
                    .desc(desc)
                    .control(div().flex().items_center().gap(SP_4).child(div().w(px(170.0)).child(model_select)).children(effort_select.map(|e| div().w(px(130.0)).child(e)))),
            );
        }
        let keys = |k: &[&str]| div().flex().items_center().gap(SP_2).children(k.iter().map(|k| kbd_key(c, k)));
        page_col()
            .child(sect(c, "Main model").hint("Plans the work, writes the important changes and checks what sub-agents bring back.").right(keys(&["/model", "/effort"])).child(
                rows(c)
                    .child(srow(c, "Model").desc("New sessions start with this.").hint(resolved).control(select))
                    .child(srow(c, "Reasoning effort").desc("How long the model thinks before it answers.").control(efforts)),
            ))
            .child(sect(c, "Sub-agents").hint("Explore the code, look things up and make small fixes on a cheaper model. One per backend.").right(keys(&["/subagent-model"])).child(subs))
    }

    /* Permissions */

    fn code_permissions(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let st = self.harness_page.settings.clone().unwrap_or(Value::Null);
        let mono = crate::fonts::mono(cx);
        let mode = st["mode"].as_str().unwrap_or("ask").to_string();
        let approve_on = self.state.read(cx).auto_approve.iter().any(|p| p == WINFER_PROVIDER);
        let (_, _, _, what, caps) = MODES.iter().find(|m| m.0 == mode).copied().unwrap_or(MODES[2]);
        // The modes from safest to freest, each with a bar in its risk colour.
        let risk = [c.success, c.success, c.warning, c.warning, c.danger];
        let mut modes = card_grid(MODES.len(), SP_2).p(px(3.0)).rounded(px(10.0)).border_1().border_color(c.border).when(approve_on, |d| d.opacity(0.4));
        for (i, (id, label, sub, _, _)) in MODES.into_iter().enumerate() {
            let on = id == mode;
            modes = modes.child(
                div().id(SharedString::from(format!("mode-{id}"))).min_w_0().flex().flex_col().gap(px(1.0)).px(SP_5).py(SP_4).rounded(px(7.0)).cursor_pointer()
                    .map(|d| match (on, c.light) {
                        (true, true) => d.bg(c.panel).border_1().border_color(c.border).shadow_xs(),
                        (true, false) => d.bg(c.active).border_1().border_color(gpui_kit::transparent_black()),
                        _ => d.border_1().border_color(gpui_kit::transparent_black()).hover(move |d| d.bg(c.hover)),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.save_harness("mode", json!(id), cx)))
                    .child(div().mb(SP_3).w(px(18.0)).h(px(3.0)).rounded_full().bg(risk[i]))
                    .child(div().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(label))
                    .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(sub)),
            );
        }
        let cap = |title: &'static str, cap: Cap| {
            let (icon, text, col) = match cap {
                Cap::Allow => (IconName::Check, "Allowed", c.success),
                Cap::Asks => (IconName::TriangleAlert, "Asks first", c.warning),
                Cap::Block => (IconName::Lock, "Blocked", c.subtle),
            };
            div().flex().items_center().gap(px(5.0)).child(Icon::new(icon).size(ICON_XS)).child(title).child(div().text_color(col).child(text))
        };
        let caps_line = div().flex().flex_wrap().items_center().gap_x(px(18.0)).gap_y(SP_4).mt(SP_6).text_size(T_XS).text_color(c.muted).when(approve_on, |d| d.opacity(0.4))
            .child(cap("Read files", caps[0])).child(cap("Edit files", caps[1])).child(cap("Run commands", caps[2]))
            .child(div().flex_1()).child(div().text_color(c.muted).child(what));

        let approve = self.toggle("harness-approve", approve_on, c, cx, move |this, cx| this.update_state(cx, |s| {
            if approve_on { s.auto_approve.retain(|p| p != WINFER_PROVIDER); } else { s.auto_approve.push(WINFER_PROVIDER.into()); }
        }));
        // Missing from older configs: on by default.
        let resume = self.harness_toggle("autoResume", st["autoResume"] != false, c, cx);
        let commands = self.harness_page.commands.clone().expect("loaded");
        let mut tags = div().max_w(px(320.0)).min_h(H_BTN).flex().flex_wrap().items_center().gap(SP_2).p(px(3.0)).rounded(R_SM).border_1().border_color(c.border_strong);
        for (i, t) in self.allowed_commands().into_iter().enumerate() {
            tags = tags.child(
                div().h(px(20.0)).flex().items_center().gap(px(5.0)).pl(px(7.0)).pr(SP_2).rounded(px(4.0)).bg(c.active).font_family(mono.clone()).text_size(T_XS).text_color(c.fg).child(t)
                    .child(div().id(SharedString::from(format!("cmd-x-{i}"))).size(px(14.0)).flex().items_center().justify_center().rounded_sm().cursor_pointer().text_color(c.subtle)
                        .hover(move |d| d.text_color(c.fg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut list = this.allowed_commands();
                            if i < list.len() {
                                list.remove(i);
                            }
                            this.save_harness("allowedCommands", json!(list), cx);
                        }))
                        .child(Icon::new(IconName::X).size(px(10.0)))),
            );
        }
        tags = tags.child(div().flex_1().min_w(px(70.0)).px(SP_3).child(Input::new(&commands).appearance(false).text_size(T_SM)));
        let warn = approve_on.then(|| banner(c.warning, IconName::TriangleAlert, "Auto-approve is on: WinferCode panes start with --yolo and ignore the mode below. A resumed chat keeps its own mode."));
        page_col()
            .child(sect(c, "Default mode").hint("What new sessions may do without asking.").right(div().flex().items_center().gap(SP_2).child(kbd_key(c, "⇧")).child(kbd_key(c, "Tab")).child("cycles it")).children(warn).child(div().child(modes).child(caps_line)))
            .child(sect(c, "Rules").child(
                rows(c)
                    .child(srow(c, "Auto-approve in panes").desc("Start WinferCode panes with --yolo, whatever the mode above. A resumed chat keeps its own mode. Applies to panes started after the change.").control(approve))
                    .child(srow(c, "Always-allowed commands").desc("Commands starting with these never ask. ChatGPT account only; Claude Code and Codex use their own rules.").control(tags))
                    .child(srow(c, "Resume after usage limits").desc("When every account is out of usage (e.g. the 5-hour limit), a Claude Code or Codex session waits for the reset, then continues and sends the messages queued meanwhile. Esc stops waiting.").control(resume)),
            ))
    }

    /* Efficiency */

    fn code_efficiency(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let st = self.harness_page.settings.clone().unwrap_or(Value::Null);
        let card = self.compaction_card(c, &st, cx);
        page_col().child(sect(c, "Context compaction").hint("How full the context window gets before WinferCode makes room.").right(div().flex().items_center().gap(SP_2).child("Drag the markers ·").child(kbd_key(c, "/compaction"))).child(card))
    }

    /// The context window as a bar, with the two compaction levels as markers to drag.
    fn compaction_card(&mut self, c: Colors, st: &Value, cx: &mut Context<Self>) -> Div {
        let mono = crate::fonts::mono(cx);
        let (mut trim, mut compact) = (st["trimAt"].as_u64().unwrap_or(0), st["compactAt"].as_u64().unwrap_or(0));
        match self.harness_page.ui.drag {
            Some(("trimAt", v)) => trim = v,
            Some((_, v)) => compact = v,
            None => {}
        }
        let overlap = trim > 0 && compact > 0 && trim >= compact;
        let pct = |v: u64| relative(v as f32 / 100.0);
        let segment = |from: u64, to: u64, bg: Option<Hsla>, label: &str, color: Hsla| {
            div().absolute().top_0().bottom_0().left(pct(from)).w(pct(to.saturating_sub(from))).flex().items_center().justify_center().overflow_hidden().whitespace_nowrap().text_size(T_XS).text_color(color)
                .when_some(bg, |d, bg| d.bg(bg)).child(label.to_string())
        };
        let first = [trim, compact].into_iter().filter(|v| *v > 0).min().unwrap_or(100);
        let bounds = self.harness_page.ui.ctx_bounds.clone();
        let mut inner = div().relative().h(px(30.0)).rounded(R_MD).bg(c.active).overflow_hidden()
            .child(canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
            .child(segment(0, first, None, "conversation", c.subtle));
        if trim > 0 && (compact == 0 || trim < compact) {
            inner = inner.child(segment(trim, if compact > 0 { compact } else { 100 }, Some(alpha(c.warning, 0.2)), "trims", c.warning));
        }
        if compact > 0 {
            inner = inner.child(segment(compact, 100, Some(alpha(c.accent, 0.26)), "summarizes", c.accent));
        }
        let marker = |v: u64, color: Hsla| {
            div().absolute().left(pct(v)).top(px(-26.0)).bottom(px(-4.0)).w(px(0.0))
                .child(div().absolute().left(px(-1.5)).top(px(20.0)).bottom_0().w(px(3.0)).rounded_full().bg(color))
                .child(div().absolute().top_0().left(px(-22.0)).w(px(44.0)).h(px(18.0)).flex().items_center().justify_center().rounded_full().bg(color).font_family(mono.clone()).text_size(px(10.5)).font_weight(FontWeight::MEDIUM).text_color(c.app).child(format!("{v}%")))
        };
        let bar = div().relative().child(inner).when(trim > 0, |d| d.child(marker(trim, c.warning))).when(compact > 0, |d| d.child(marker(compact, c.accent)));
        let drag_area = div().id("ctx-drag").pt(px(26.0)).cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| {
                let Some(v) = this.ctx_percent(e.position) else { return };
                let st = this.harness_page.settings.clone().unwrap_or(Value::Null);
                let (t, k) = (st["trimAt"].as_u64().unwrap_or(0), st["compactAt"].as_u64().unwrap_or(0));
                // The nearest marker that's on follows the pointer.
                let key = match (t > 0, k > 0) {
                    (true, true) => if t.abs_diff(v) <= k.abs_diff(v) { "trimAt" } else { "compactAt" },
                    (true, false) => "trimAt",
                    (false, true) => "compactAt",
                    (false, false) => return,
                };
                this.harness_page.ui.drag = Some((key, v));
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                let Some((key, _)) = this.harness_page.ui.drag else { return };
                if e.pressed_button != Some(MouseButton::Left) {
                    return this.finish_ctx_drag(cx);
                }
                if let Some(v) = this.ctx_percent(e.position) {
                    this.harness_page.ui.drag = Some((key, v));
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.finish_ctx_drag(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.finish_ctx_drag(cx)))
            .child(bar);
        let tick = |v: u64| {
            let label = div().absolute().w(px(40.0)).flex().font_family(mono.clone()).text_size(px(10.0)).text_color(c.subtle).child(format!("{v}%"));
            let label = match v {
                0 => label.left_0(),
                100 => label.left(px(-40.0)).justify_end(),
                _ => label.left(px(-20.0)).justify_center(),
            };
            div().absolute().left(pct(v)).top(px(5.0)).w(px(0.0)).child(label)
        };
        let ticks = div().relative().h(px(20.0)).children([0, 25, 50, 75, 100].map(tick));
        let level = |id: &'static str, label: &str, sub: &str, color: Hsla, at: u64, default: u64, this: &Self, cx: &mut Context<Self>| {
            let on = at > 0;
            let toggle = this.toggle(id, on, c, cx, move |this, cx| {
                let key = if id == "ctx-trim" { "trimAt" } else { "compactAt" };
                this.save_harness(key, json!(if on { 0 } else { default }), cx);
            });
            srow(c, label.to_string()).desc(sub.to_string())
                .control(div().flex().items_center().gap(SP_4)
                    .when(on, |d| d.child(div().min_w(px(34.0)).flex().justify_end().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(color).child(format!("{at}%"))))
                    .child(toggle))
        };
        let l1 = level("ctx-trim", "Micro-compact", "Trims old tool output and file contents.", c.warning, trim, 60, self, cx);
        let l2 = level("ctx-full", "Full compact", "Summarizes the conversation.", c.accent, compact, 85, self, cx);
        div().flex().flex_col()
            .child(drag_area)
            .child(ticks)
            .child(div().flex().justify_center().pb(SP_6).text_size(T_XS).text_color(c.subtle).child("How full the context window is"))
            .when(overlap, |d| d.child(div().pb(SP_4).text_size(T_XS).text_color(c.warning).child(hint("overlap").unwrap_or_default())))
            .child(rows(c).child(l1).child(l2))
    }

    /// Where on the context bar a pointer is, in 5% steps between 5 and 95.
    fn ctx_percent(&self, at: Point<Pixels>) -> Option<u64> {
        let b = self.harness_page.ui.ctx_bounds.get()?;
        let frac = ((at.x - b.left()) / b.size.width).clamp(0.0, 1.0);
        Some(((frac * 20.0).round() as u64 * 5).clamp(5, 95))
    }

    fn finish_ctx_drag(&mut self, cx: &mut Context<Self>) {
        if let Some((key, v)) = self.harness_page.ui.drag.take() {
            self.save_harness(key, json!(v), cx);
        }
        cx.notify();
    }

    /* Custom & local APIs */

    fn models_for_endpoint(models: &[Value], ep: &harness::config::LocalLlm, enabled_count: usize) -> Vec<(String, String)> {
        let ep_id = ep.id.as_str();
        let addr = winfer_backend::local_llm::base_url(ep);
        let qualified_prefix = format!("local/@{ep_id}/");
        models
            .iter()
            .filter_map(|m| {
                let spec = m["spec"].as_str()?;
                if !spec.starts_with("local/") {
                    return None;
                }
                let detail = m["detail"].as_str().unwrap_or_default().to_string();
                let matches = if !ep_id.is_empty() && (m["endpointId"].as_str() == Some(ep_id) || spec.starts_with(&qualified_prefix)) {
                    true
                } else if !spec.starts_with("local/@") {
                    (enabled_count <= 1 && ep.enabled) || detail.contains(&addr)
                } else {
                    false
                };
                matches.then(|| (spec.to_string(), detail))
            })
            .collect()
    }

    fn code_local(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.local_fields(window, cx);
        let apis = self.local_apis();
        let mono = crate::fonts::mono(cx);
        let all_models = self.harness_page.models.clone().unwrap_or_default();
        let typed_apis: Vec<harness::config::LocalLlm> = apis
            .iter()
            .map(|v| serde_json::from_value(v.clone()).unwrap_or_default())
            .collect();
        let enabled_count = typed_apis.iter().filter(|a| a.enabled).count();
        let total_local_models = all_models.iter().filter(|m| m["spec"].as_str().is_some_and(|s| s.starts_with("local/"))).count();

        let add_btn = crate::ui::kit::button(c, "local-add-api", crate::ui::kit::Look::Line)
            .on_click(cx.listener(|this, _, window, cx| this.add_local_api(window, cx)))
            .child(Icon::new(IconName::Plus).size(ICON_XS))
            .child("Add API");
        let active = (enabled_count > 0).then(|| {
            let label = if total_local_models > 0 {
                format!("{enabled_count} active · {total_local_models} model{}", if total_local_models == 1 { "" } else { "s" })
            } else {
                format!("{enabled_count} active")
            };
            badge(c.muted, label)
        });
        let endpoints = sect(c, "Endpoints")
            .hint("Cloud providers (Anthropic, OpenAI, Gemini, OpenRouter, DeepSeek, Groq, Mistral, xAI) or local servers (Ollama, LM Studio, oMLX, vLLM, llama.cpp).")
            .right(div().flex().items_center().gap(SP_4).children(active).child(add_btn));

        let Some(sel_idx) = self.selected_local_index() else {
            let add = crate::ui::kit::button(c, "local-add-first", crate::ui::kit::Look::Primary).on_click(cx.listener(|this, _, window, cx| this.add_local_api(window, cx))).child("Add API");
            return page_col().child(endpoints.child(card(c).child(empty_full(c, IconName::Server, Some("No custom or local APIs yet".into()), "Add a cloud provider or a server on this machine or your network. Its models show up in the model picker.", Some(add.into_any_element())))));
        };

        // The endpoints: pick one to edit it below.
        let mut ep_list = div().flex().flex_col().gap(SP_1);
        for (i, ep) in typed_apis.iter().enumerate() {
            let selected = i == sel_idx;
            let title = winfer_backend::local_llm::endpoint_display_name(ep);
            let addr = winfer_backend::local_llm::base_url(ep);
            let count = Self::models_for_endpoint(&all_models, ep, enabled_count).len();
            let local = addr.contains("127.0.0.1") || addr.contains("localhost") || addr.contains(".local");
            ep_list = ep_list.child(
                div().id(("local-ep-row", i)).flex().items_center().gap(SP_6).min_h(px(50.0)).px(SP_5).mx(px(-10.0)).py(px(9.0)).rounded(px(9.0)).cursor_pointer()
                    .when(selected, |d| d.bg(c.active))
                    .when(!selected, |d| d.hover(move |d| d.bg(c.hover)))
                    .when(!ep.enabled, |d| d.opacity(0.6))
                    .on_click(cx.listener(move |this, _, window, cx| this.select_local_api(i, window, cx)))
                    .child(div().size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().text_color(c.muted).child(Icon::new(if local { IconName::Server } else { IconName::Cloud }).size(ICON)))
                    .child(div().flex_1().min_w_0().flex().flex_col()
                        .child(div().flex().items_center().gap(SP_3).min_w_0()
                            .child(div().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title))
                            .when(count > 0, |d| d.child(badge(c.muted, format!("{count} model{}", if count == 1 { "" } else { "s" }))))
                            .child(badge(if ep.enabled { c.success } else { c.muted }, if ep.enabled { "Enabled" } else { "Off" })))
                        .child(div().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(addr)))
                    .child(Icon::new(IconName::ChevronRight).size(ICON_SM).text_color(c.subtle)),
            );
        }
        let mut page = page_col().child(endpoints.child(ep_list));

        let draft = self.local_draft(None, cx);
        let ep_id = draft["id"].as_str().unwrap_or_default().to_string();
        let ep_enabled = draft["enabled"] == true;
        let efforts: Vec<String> = draft["efforts"].as_array().map_or(Vec::new(), |a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
        for level in efforts.iter().filter(|e| *e != "none") {
            if !self.harness_page.local.as_ref().is_some_and(|i| i.budgets.contains_key(level)) {
                let value = draft["thinkingBudgets"][level].as_u64().map_or(String::new(), |n| n.to_string());
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("No cap").default_value(value));
                cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        this.commit_local(None, Some(window), cx);
                    }
                })
                .detach();
                if let Some(i) = self.harness_page.local.as_mut() {
                    i.budgets.insert(level.clone(), input);
                }
            }
        }
        let new_level = match self.harness_page.ui.new_level.clone() {
            Some(i) => i,
            None => {
                let i = cx.new(|cx| InputState::new(window, cx).placeholder("+ level"));
                cx.subscribe_in(&i, window, |this, input, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::PressEnter { .. }) {
                        let typed = parse_efforts(&input.read(cx).value());
                        if typed.is_empty() {
                            return;
                        }
                        input.update(cx, |s, cx| s.set_value("", window, cx));
                        this.set_local_efforts(|list| list.extend(typed), window, cx);
                    }
                })
                .detach();
                self.harness_page.ui.new_level = Some(i.clone());
                i
            }
        };
        let inp = self.harness_page.local.as_ref().expect("local fields");
        let (name_inp, endpoint, key, context) = (inp.name.clone(), inp.endpoint.clone(), inp.key.clone(), inp.context.clone());
        let (or_only, or_order, or_ignore, or_quantizations) = (inp.or_only.clone(), inp.or_order.clone(), inp.or_ignore.clone(), inp.or_quantizations.clone());
        let budgets: HashMap<String, Entity<InputState>> = inp.budgets.clone();

        let draft_cfg: harness::config::LocalLlm = serde_json::from_value(draft.clone()).unwrap_or_default();
        let summary = winfer_backend::local_llm::endpoint_summary(&draft_cfg);
        let is_or = winfer_backend::local_llm::is_openrouter(&draft_cfg);
        let current_format = draft["format"].as_str().unwrap_or("auto").to_string();
        let format_picker = self.seg_control(
            "local-format",
            vec![
                ("auto".to_string(), "Auto"),
                ("anthropic".to_string(), "Anthropic"),
                ("openai-responses".to_string(), "Responses"),
                ("openai-chat".to_string(), "Chat"),
                ("gemini".to_string(), "Gemini"),
            ],
            current_format,
            c,
            cx,
            |this, v, cx| this.commit_local(Some(("format", json!(v))), None, cx),
        );

        let ep_toggle = self.toggle("local-ep-enabled", ep_enabled, c, cx, move |this, cx| {
            this.commit_local(Some(("enabled", json!(!ep_enabled))), None, cx);
        });
        let remove_btn = plain_button(c, "local-ep-remove", "Remove")
            .on_click(cx.listener(move |this, _, window, cx| this.remove_local_api(sel_idx, window, cx)));

        let testing = self.harness_page.local_testing.contains(&ep_id);
        let result = self.harness_page.local_tests.get(&ep_id).cloned();
        let field = |w: f32, mono_font: bool, input: &Entity<InputState>| {
            div().w(px(w)).h(H_BTN).flex().items_center().px(SP_5).rounded(R_SM).border_1().border_color(c.border_strong).text_size(T_SM)
                .when(mono_font, |d| d.font_family(mono.clone()))
                .child(div().flex_1().min_w_0().child(Input::new(input).appearance(false).text_size(T_SM)))
        };
        let test = plain_button(c, "local-test", if testing { "Testing…" } else { "Test" }).on_click(cx.listener(move |this, _, _, cx| if !testing { this.test_local(cx) }));
        let test_hint = result.as_ref().map(|r| match r { Ok(t) => format!("✓ {t}"), Err(t) => format!("✕ {t}") });
        let test_ok = result.as_ref().is_some_and(|r| r.is_ok());
        let ep_title = draft["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| winfer_backend::local_llm::endpoint_display_name(&typed_apis[sel_idx]), str::to_string);
        let mut server = rows(c)
            .child(srow(c, "Name").control(div().flex().items_center().gap(SP_4).child(field(240.0, false, &name_inp)).child(remove_btn)))
            .child(srow(c, "Enabled").desc("Its models show up in the model picker.").control(ep_toggle))
            .child(srow(c, "Endpoint URL").control(field(280.0, true, &endpoint)))
            .child(srow(c, "API key").desc("Saved in the keychain.").control(div().flex().items_center().gap(SP_4).child(field(180.0, true, &key)).child(test))
                .when_some(test_hint, |r, h| r.desc_el(div().flex().flex_col().child("Saved in the keychain.").child(div().font_family(mono.clone()).text_size(T_XS).text_color(if test_ok { c.success } else { c.danger }).child(h)))))
            .child(srow(c, "API format").desc(summary).control(format_picker));

        // Models filtered to this endpoint.
        let local_models = Self::models_for_endpoint(&all_models, &draft_cfg, enabled_count);
        let query = match self.harness_page.ui.local_query.clone() {
            Some(q) => q,
            None => {
                let q = cx.new(|cx| InputState::new(window, cx).placeholder("Search models…"));
                cx.subscribe(&q, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.harness_page.ui.local_scroll.set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    }
                })
                .detach();
                self.harness_page.ui.local_query = Some(q.clone());
                q
            }
        };
        let q_text = query.read(cx).value().trim().to_lowercase();
        let total = local_models.len();
        let local_models: Vec<(String, String)> = local_models.into_iter().filter(|(spec, _)| q_text.is_empty() || spec.to_lowercase().contains(&q_text)).collect();
        if total > 0 {
            server = server.child(div().flex().items_center().gap(SP_4).h(px(40.0)).text_color(c.subtle)
                .child(Icon::new(IconName::Search).size(ICON_SM))
                .child(div().flex_1().min_w_0().text_color(c.fg).child(Input::new(&query).appearance(false).text_size(T_SM)))
                .child(div().flex_shrink_0().font_family(mono.clone()).text_size(T_XS).child(if q_text.is_empty() { format!("{total} models") } else { format!("{} of {total}", local_models.len()) })));
            if local_models.is_empty() {
                server = server.child(div().h(px(44.0)).flex().items_center().justify_center().text_size(T_SM).text_color(c.subtle).child(format!("No model matches “{q_text}”.")));
            }
        }
        // The found models: up to four rows, then the list scrolls.
        const ROW_H: f32 = 44.0;
        let scroll = self.harness_page.ui.local_scroll.clone();
        let mut found = div().id("local-models-list").max_h(px(ROW_H * 4.0)).overflow_y_scroll().track_scroll(&scroll).flex().flex_col()
            .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation());
        for (i, (spec, detail)) in local_models.iter().enumerate() {
            let s = spec.clone();
            let mark = match super::model_logos::maker_of(spec).and_then(|slug| self.model_logo(slug, c.fg, cx)) {
                Some(image) => div().size(px(16.0)).flex_shrink_0().child(img(image).size_full()).into_any_element(),
                None => div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().child(div().size(px(7.0)).rounded_full().bg(c.success)).into_any_element(),
            };
            found = found.child(div().h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_2p5().when(i > 0, |d| d.border_t_1().border_color(c.border)).text_size(T_SM)
                .child(mark)
                .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_color(c.fg).child(spec.clone()))
                .children(context_of(detail).map(|ctx| badge(c.muted, ctx)))
                .child(div().id(("use-local", i)).px_2().py_1().rounded_md().text_xs().text_color(c.muted).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save_harness("model", json!(s), cx);
                        this.open_code_tab(CodeTab::Models, cx);
                    }))
                    .child("Use as main")));
        }
        if !local_models.is_empty() {
            let fade = canvas(|_, _, _| {}, move |bounds, _, window, _| crate::ui::code_view::paint_scroll_edge_fades_with(bounds, &scroll, c.panel, crate::ui::code_view::EdgeFade { height: 64.0, max_share: 0.4, alphas: [1.0, 0.94, 0.74, 0.38, 0.0] }, window)).absolute().inset_0();
            server = server.child(div().relative().child(found).child(fade));
        }

        let template = draft["templateEffort"] == true;
        let context_row = srow(c, "Context window").desc("For the context meter and compaction. Empty: what the server reports (else 32k).").control(field(120.0, false, &context));
        let web = draft["webSearch"] == true;
        let web_toggle = self.toggle("local-web", web, c, cx, move |this, cx| this.commit_local(Some(("webSearch", json!(!web))), None, cx));
        server = server.child(context_row).child(srow(c, "Web search").desc("Gives the models a web_search tool when the server searches the web (oMLX).").control(web_toggle));
        page = page.child(sect(c, &ep_title).hint("The selected endpoint.").child(server));

        // OpenRouter provider routing section (only shown when endpoint is openrouter.ai).
        if is_or {
            let orp = &draft["openrouterProvider"];
            let tri_val = |k: &str| match orp[k].as_bool() {
                Some(true) => "on".to_string(),
                Some(false) => "off".to_string(),
                None => String::new(),
            };
            let to_opt_bool = |v: String| match v.as_str() {
                "on" => json!(true),
                "off" => json!(false),
                _ => Value::Null,
            };
            let allow_fallbacks = self.seg_control(
                "or-allow-fallbacks",
                vec![(String::new(), "Default"), ("on".into(), "On"), ("off".into(), "Off")],
                tri_val("allowFallbacks"),
                c,
                cx,
                move |this, v, cx| this.commit_local(Some(("openrouterProvider.allowFallbacks", to_opt_bool(v))), None, cx),
            );
            let sort_by = self.seg_control(
                "or-sort",
                vec![(String::new(), "Default"), ("price".into(), "Price"), ("throughput".into(), "Throughput"), ("latency".into(), "Latency")],
                orp["sort"].as_str().unwrap_or_default().to_string(),
                c,
                cx,
                |this, v, cx| this.commit_local(Some(("openrouterProvider.sort", if v.is_empty() { Value::Null } else { json!(v) })), None, cx),
            );
            let data_collection = self.seg_control(
                "or-data-collection",
                vec![(String::new(), "Default"), ("allow".into(), "Allow"), ("deny".into(), "Deny")],
                orp["dataCollection"].as_str().unwrap_or_default().to_string(),
                c,
                cx,
                |this, v, cx| this.commit_local(Some(("openrouterProvider.dataCollection", if v.is_empty() { Value::Null } else { json!(v) })), None, cx),
            );
            let require_params = self.seg_control(
                "or-require-params",
                vec![(String::new(), "Default"), ("on".into(), "On"), ("off".into(), "Off")],
                tri_val("requireParameters"),
                c,
                cx,
                move |this, v, cx| this.commit_local(Some(("openrouterProvider.requireParameters", to_opt_bool(v))), None, cx),
            );
            let zdr = self.seg_control(
                "or-zdr",
                vec![(String::new(), "Default"), ("on".into(), "On"), ("off".into(), "Off")],
                tri_val("zdr"),
                c,
                cx,
                move |this, v, cx| this.commit_local(Some(("openrouterProvider.zdr", to_opt_bool(v))), None, cx),
            );
            let or_panel = rows(c)
                .child(row(c, "Only providers", Some("Comma-separated provider slugs to restrict routing to (e.g. wafer/fp8).".into()), field(260.0, true, &or_only)))
                .child(row(c, "Allow fallbacks", Some("Whether OpenRouter may fall back to other providers if preferred ones fail.".into()), allow_fallbacks))
                .child(row(c, "Provider order", Some("Comma-separated provider preference order.".into()), field(260.0, true, &or_order)))
                .child(row(c, "Ignore providers", Some("Comma-separated providers to exclude.".into()), field(260.0, true, &or_ignore)))
                .child(row(c, "Sort by", Some("Optimize provider selection for price, throughput, or latency.".into()), sort_by))
                .child(row(c, "Quantizations", Some("Comma-separated quantization filters (e.g. fp8, bf16).".into()), field(260.0, true, &or_quantizations)))
                .child(row(c, "Data collection", Some("Restrict providers by data collection policy.".into()), data_collection))
                .child(row(c, "Require parameters", Some("Only route to providers supporting every request parameter.".into()), require_params))
                .child(row(c, "Zero Data Retention (ZDR)", Some("Only route to endpoints enforcing Zero Data Retention.".into()), zdr));
            page = page.child(sect(c, "OpenRouter provider routing").hint("Sent as the provider object on every OpenRouter request.").child(or_panel));
        }

        // Thinking levels as chips: the level's name, its budget and ×.
        let mut levels = div().flex().flex_wrap().gap(SP_4);
        for (n, level) in efforts.iter().enumerate() {
            let lv = level.clone();
            let remove = div().id(("level-x", n)).size(px(18.0)).flex().items_center().justify_center().rounded(px(4.0)).text_color(c.subtle).cursor_pointer()
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let lv = lv.clone();
                    this.set_local_efforts(move |list| list.retain(|l| *l != lv), window, cx);
                }))
                .child(Icon::new(IconName::X).size(px(11.0)));
            let chip = div().h(px(30.0)).flex().items_center().gap(SP_4).pl(SP_5).pr(SP_2).rounded(R_SM).border_1().border_color(c.border_strong).text_size(T_SM)
                .child(div().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(effort_label(level)));
            let chip = match budgets.get(level) {
                Some(input) if level != "none" => chip.child(div().w(px(76.0)).h(px(22.0)).flex().items_center().px(SP_3).rounded(px(4.0)).bg(c.hover).font_family(mono.clone()).child(Input::new(input).appearance(false).text_size(T_XS))),
                _ => chip.child(div().text_size(T_XS).text_color(c.subtle).child("thinking off")),
            };
            levels = levels.child(chip.child(remove));
        }
        levels = levels.child(div().w(px(96.0)).h(px(30.0)).flex().items_center().px(SP_5).rounded(R_SM).border_1().border_color(c.border_strong).text_color(c.subtle).child(Input::new(&new_level).appearance(false).text_size(T_SM)));
        let template_toggle = self.toggle("local-template", template, c, cx, move |this, cx| this.commit_local(Some(("templateEffort", json!(!template))), None, cx));
        page.child(sect(c, "Thinking levels").hint("As the chat template names them; llama.cpp templates override these. Budget: the most thinking tokens, empty for no cap.")
            .child(levels)
            .child(rows(c).child(srow(c, "Send level to chat template").desc("As chat_template_kwargs.reasoning_effort (llama.cpp, oMLX, MLX). Turn off if the server rejects it. Budgets go as thinking_budget (oMLX).").control(template_toggle))))
    }

    /// A model maker's logo; starts fetching it the first time (None until it's there).
    fn model_logo(&mut self, slug: &'static str, color: Hsla, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let (image, fetch) = self.harness_page.ui.logos.get(slug, color);
        if fetch {
            cx.spawn(async move |this, cx| {
                let svg = backend::background(move || super::model_logos::fetch(slug)).await.unwrap_or_else(|e| Err(e.to_string()));
                let _ = this.update(cx, |this, cx| {
                    // A network error shows the dot until the next launch, which tries again.
                    this.harness_page.ui.logos.loaded(slug, svg.ok().flatten());
                    cx.notify();
                });
            })
            .detach();
        }
        image
    }

    /// Changes the thinking levels (through their field, which the saved settings read).
    fn set_local_efforts(&mut self, change: impl FnOnce(&mut Vec<String>), window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.harness_page.local.as_ref().map(|i| i.efforts.clone()) else { return };
        let mut list = parse_efforts(&field.read(cx).value());
        change(&mut list);
        let mut seen = Vec::new();
        list.retain(|l| if seen.contains(l) { false } else { seen.push(l.clone()); true });
        field.update(cx, |s, cx| s.set_value(list.join(", "), window, cx));
        self.commit_local(None, Some(window), cx);
    }

    /* MCP servers */

    fn code_mcp(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let st = self.harness_page.settings.clone().unwrap_or(Value::Null);
        let servers = st["mcpServers"].as_object().cloned().unwrap_or_default();
        let json_view = self.harness_page.ui.mcp_json;
        let mono = crate::fonts::mono(cx);
        let view = self.seg_control("mcp-view", vec![(false, "List"), (true, "JSON")], json_view, c, cx, |this, v, cx| {
            this.harness_page.ui.mcp_json = v;
            cx.notify();
        });
        let servers_sect = sect(c, "Servers").hint("Extra MCP servers for every backend.").right(view);
        if json_view {
            let mcp = self.harness_page.mcp.clone().expect("loaded");
            let n = parse_servers(&mcp.read(cx).value()).map(|v| v.as_object().map_or(0, |m| m.len()));
            let check = match n {
                Ok(n) => div().text_color(c.success).child(format!("✓ Valid · {n} server{}", if n == 1 { "" } else { "s" })),
                Err(e) => div().text_color(c.danger).child(e),
            };
            return page_col().child(servers_sect.child(card(c).p(SP_6).flex().flex_col().gap(SP_3)
                .child(Textarea::new(&mcp).font_family(mono.clone()).text_size(T_SM))
                .child(div().flex().items_center().gap(SP_4).text_size(T_XS).child(check).child(div().flex_1()).child(div().text_color(c.subtle).child("Saved when you leave the field.")))));
        }
        let icon_btn = |id: (&'static str, usize), icon: IconName| div().id(id).size(px(24.0)).flex().items_center().justify_center().rounded(R_SM).text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg)).child(Icon::new(icon).size(ICON_SM));
        let mut list = rows(c).child(orow(c, Some(plain_icon(c.muted, IconName::Lock).into_any_element()), "winfer", Some("Panes, the browser, secrets and notifications. Added automatically in panes.".into()))
            .badge(badge(c.muted, "built in")));
        for (i, (name, cfg)) in servers.iter().enumerate() {
            let line = match cfg["url"].as_str() {
                Some(url) => url.to_string(),
                None => std::iter::once(cfg["command"].as_str().unwrap_or_default().to_string()).chain(cfg["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string))).collect::<Vec<_>>().join(" "),
            };
            let env = cfg["env"].as_object().map_or(0, |e| e.len());
            let lower = name.to_lowercase();
            let icon = if lower.contains("github") { IconName::Github } else if ["sql", "postgres", "db", "mongo", "redis"].iter().any(|k| lower.contains(k)) { IconName::Database } else { IconName::Plug };
            let n = name.clone();
            list = list.child(orow(c, Some(plain_icon(c.muted, icon).into_any_element()), name.clone(), None)
                .when(env > 0, |r| r.badge(badge(c.muted, format!("{env} env var{}", if env == 1 { "" } else { "s" }))))
                .sub_el(div().font_family(mono.clone()).text_size(T_XS).child(line))
                .right(icon_btn(("mcp-edit", i), IconName::Pencil).tooltip(crate::ui::kit::tip("Edit as JSON")).on_click(cx.listener(|this, _, _, cx| {
                    this.harness_page.ui.mcp_json = true;
                    cx.notify();
                })))
                .right(icon_btn(("mcp-remove", i), IconName::Trash).tooltip(crate::ui::kit::tip("Remove")).on_click(cx.listener(move |this, _, window, cx| {
                    let Some(st) = this.harness_page.settings.as_ref() else { return };
                    let mut next = st["mcpServers"].as_object().cloned().unwrap_or_default();
                    next.remove(&n);
                    this.save_mcp_servers(Value::Object(next), window, cx);
                }))));
        }
        let form = self.harness_page.ui.new_server.clone();
        let field = |w: Option<f32>, input: &Entity<InputState>, mono_font: bool| div().h(H_BTN).flex().items_center().px(SP_5).rounded(R_SM).border_1().border_color(c.border_strong)
            .map(|d| match w { Some(w) => d.w(px(w)).flex_shrink_0(), None => d.flex_1().min_w_0() })
            .when(mono_font, |d| d.font_family(mono.clone()))
            .child(div().flex_1().min_w_0().child(Input::new(input).appearance(false).text_size(T_SM)));
        list = list.child(match form {
            Some((name, command)) => div().flex().items_center().gap(SP_4).min_h(px(50.0)).py(px(9.0))
                .child(plain_icon(c.muted, IconName::Plus))
                .child(field(Some(140.0), &name, false))
                .child(field(None, &command, true))
                .child(crate::ui::kit::button(c, "mcp-add", crate::ui::kit::Look::Primary).child("Add").on_click(cx.listener(|this, _, window, cx| this.add_mcp_server(window, cx))))
                .child(plain_button(c, "mcp-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                    this.harness_page.ui.new_server = None;
                    cx.notify();
                })))
                .into_any_element(),
            None => add_row(c, "mcp-new", "Add server", "A name and the command that starts it")
                .on_click(cx.listener(|this, _, window, cx| {
                    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
                    let command = cx.new(|cx| InputState::new(window, cx).placeholder("Command, e.g. npx -y @modelcontextprotocol/server-github"));
                    name.update(cx, |s, cx| s.focus(window, cx));
                    this.harness_page.ui.new_server = Some((name, command));
                    cx.notify();
                }))
                .into_any_element(),
        });
        let _ = window;
        page_col().child(servers_sect.child(list))
    }

    fn add_mcp_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, command)) = self.harness_page.ui.new_server.clone() else { return };
        let (n, line) = (name.read(cx).value().trim().to_string(), command.read(cx).value().trim().to_string());
        let mut parts = line.split_whitespace().map(str::to_string);
        let (Some(program), false) = (parts.next(), n.is_empty()) else {
            self.harness_page.result = Some(Err("MCP servers: give the server a name and a command.".into()));
            return cx.notify();
        };
        let args: Vec<String> = parts.collect();
        let mut next = self.harness_page.settings.as_ref().and_then(|s| s["mcpServers"].as_object().cloned()).unwrap_or_default();
        next.insert(n, json!({ "command": program, "args": args }));
        self.harness_page.ui.new_server = None;
        self.save_mcp_servers(Value::Object(next), window, cx);
    }

    /// Saves the servers and shows them in the JSON field too.
    fn save_mcp_servers(&mut self, servers: Value, window: &mut Window, cx: &mut Context<Self>) {
        let text = if servers.as_object().is_some_and(|m| !m.is_empty()) { serde_json::to_string_pretty(&servers).unwrap_or_default() } else { String::new() };
        if let Some(mcp) = self.harness_page.mcp.clone() {
            mcp.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        self.save_harness("mcpServers", servers, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{CodeTab, MODES, backend_of, tab_for_label};

    #[test]
    fn settings_mode_names_match_the_composer_and_never_say_yolo() {
        for (id, label, line, desc, _) in MODES {
            let mode = crate::code::protocol::Mode::parse(id).expect(id);
            assert_eq!(label, mode.label(), "{id}");
            assert!(![label, line, desc].iter().any(|t| t.to_lowercase().contains("yolo")), "{id}");
        }
    }

    #[test]
    fn search_hits_open_the_right_tab() {
        assert_eq!(tab_for_label("Use TUI style"), CodeTab::Interface);
        assert_eq!(tab_for_label("Sub-agent model · Codex"), CodeTab::Models);
        assert_eq!(tab_for_label("Always-allowed commands"), CodeTab::Permissions);
        assert_eq!(tab_for_label("Resume after usage limits"), CodeTab::Permissions);
        assert_eq!(tab_for_label("Full compact at"), CodeTab::Efficiency);
        assert_eq!(tab_for_label("Thinking budget · Low"), CodeTab::Local);
        assert_eq!(tab_for_label("Host / Port"), CodeTab::Local);
        assert_eq!(tab_for_label("Custom APIs"), CodeTab::Local);
        assert_eq!(tab_for_label("Custom & local APIs"), CodeTab::Local);
        assert_eq!(tab_for_label("Endpoint URL"), CodeTab::Local);
        assert_eq!(tab_for_label("API format"), CodeTab::Local);
        assert_eq!(tab_for_label("MCP servers"), CodeTab::Mcp);
    }

    #[test]
    fn local_model_pill_shows_the_context() {
        assert_eq!(super::context_of("Local · http://127.0.0.1:8000/v1 · 100k context · winfer tools").as_deref(), Some("100k context"));
        assert_eq!(super::context_of("Local · winfer tools"), None);
    }

    #[test]
    fn backends_of_model_specs() {
        assert_eq!(backend_of("local/devstral"), "local");
        assert_eq!(backend_of("claude/claude-opus-5-5"), "claude");
        assert_eq!(backend_of("claude-sonnet-5"), "claude");
    }
}
