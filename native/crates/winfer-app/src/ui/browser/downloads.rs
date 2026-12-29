//! The toolbar's downloads button and its popover (mockup `mockups/browser-downloads`): a ring with
//! the progress of what's running, a badge with how many when it's more than one, a dot for what
//! ended unseen. Ended ones are kept in the settings (`ui.browser.downloads`, by workspace).

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use super::{BrowserPanel, browser, more_menu, ops};
use crate::model::BROWSER_SETTINGS_GROUP;
use crate::theme::{Colors, H_BTN, H_BTN_SM, R_SM, SP_2, SP_3, SP_4, T_SM, T_XS};
use crate::ui::root::settings_harness::ago;
use crate::ui::root::updates_ui::paint_arc;
use winfer_core::usage::now_ms;

const KEY: &str = "downloads";
/// How many ended downloads a workspace keeps.
const KEPT: usize = 50;
const WIDTH: f32 = 320.0;
const RING: f32 = 24.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum State {
    #[default]
    Active,
    Saved,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Item {
    id: String,
    name: String,
    state: State,
    /// Bytes; a total of 0 isn't known.
    received: f64,
    total: f64,
    /// When it ended (ms).
    at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Unseen {
    Saved,
    Failed,
}

#[derive(Default)]
pub(super) struct Downloads {
    /// By workspace, the newest first.
    lists: HashMap<String, Vec<Item>>,
    /// What ended since the popover last showed it.
    unseen: HashMap<String, Unseen>,
    /// The workspace the popover is open for: another one's doesn't show in its place.
    open: Option<String>,
    /// Where the button was last painted.
    button: Rc<Cell<Bounds<Pixels>>>,
}

impl Downloads {
    fn list(&mut self, workspace: &str, rest: &Map<String, Value>) -> &mut Vec<Item> {
        self.lists.entry(workspace.to_string()).or_insert_with(|| saved(rest, workspace))
    }

    fn active(&self, workspace: &str) -> impl Iterator<Item = &Item> {
        self.lists.get(workspace).into_iter().flatten().filter(|i| i.state == State::Active)
    }

    /// Something ended: the button says so unless the popover shows it already.
    fn ended(&mut self, workspace: &str, what: Unseen) {
        if self.open.as_deref() != Some(workspace) && self.unseen.get(workspace) != Some(&Unseen::Failed) {
            self.unseen.insert(workspace.to_string(), what);
        }
    }

    /// Takes in a `browser://download` event; whether what's saved has to change. The workspace's
    /// list is loaded.
    fn event(&mut self, workspace: &str, id: &str, payload: &Value, now: f64) -> bool {
        let text = |key: &str| payload[key].as_str().filter(|t| !t.is_empty()).map(str::to_string);
        let number = |key: &str| payload[key].as_f64().unwrap_or(0.0).max(0.0);
        let list = self.lists.entry(workspace.to_string()).or_default();
        let known = list.iter().position(|i| i.id == id);
        let state = match payload["state"].as_str() {
            Some("progress") => State::Active,
            Some("saved") => State::Saved,
            Some("canceled") => {
                if let Some(at) = known {
                    list.remove(at);
                }
                return false;
            }
            _ => State::Failed,
        };
        let old = known.map(|at| list[at].clone()).unwrap_or_default();
        if state == State::Active && old.state == State::Saved {
            return false;
        }
        let received = number("received").max(if state == State::Active { 0.0 } else { old.received });
        let item = Item {
            id: id.to_string(),
            name: text("name").unwrap_or_else(|| "download".into()),
            state,
            received,
            total: if state == State::Saved { received.max(number("total")) } else { number("total") },
            at: if state == State::Active { 0.0 } else { now },
            path: text("path"),
            message: text("message"),
            url: text("url").or(old.url).filter(|_| state != State::Saved),
        };
        match known {
            // One that runs stays where it is in the list.
            Some(at) if state == State::Active => list[at] = item,
            known => {
                if let Some(at) = known {
                    list.remove(at);
                }
                list.insert(0, item);
            }
        }
        match state {
            State::Active => return old.state == State::Failed,
            State::Saved => self.ended(workspace, Unseen::Saved),
            State::Failed => self.ended(workspace, Unseen::Failed),
        }
        self.trim(workspace);
        true
    }

    /// Lets go of the oldest ended ones.
    fn trim(&mut self, workspace: &str) {
        let mut ended = 0;
        if let Some(list) = self.lists.get_mut(workspace) {
            list.retain(|i| {
                ended += usize::from(i.state != State::Active);
                i.state == State::Active || ended <= KEPT
            });
        }
    }

    /// The workspace's browser is gone, and what it was downloading with it.
    fn cut_off(&mut self, workspace: &str, why: &str, now: f64) -> bool {
        let mut any = false;
        for item in self.lists.get_mut(workspace).into_iter().flatten().filter(|i| i.state == State::Active) {
            (item.state, item.at, item.message) = (State::Failed, now, Some(why.to_string()));
            any = true;
        }
        if any {
            self.ended(workspace, Unseen::Failed);
            self.trim(workspace);
        }
        any
    }
}

/// How far all of these are together; None while no size is known.
fn share<'a>(active: impl Iterator<Item = &'a Item>) -> Option<f32> {
    let (got, total) = active.filter(|i| i.total > 0.0).fold((0.0, 0.0), |(g, t), i| (g + i.received.min(i.total), t + i.total));
    (total > 0.0).then(|| (got / total) as f32)
}

fn size_text(bytes: f64) -> String {
    let kb = bytes / 1024.0;
    if bytes < 1024.0 {
        format!("{bytes:.0} B")
    } else if kb < 1024.0 {
        format!("{kb:.0} KB")
    } else if kb < 1024.0 * 1024.0 {
        format!("{:.1} MB", kb / 1024.0)
    } else {
        format!("{:.2} GB", kb / 1024.0 / 1024.0)
    }
}

/// The line under a download's name. `server`: the machine its file is on, if not this one.
fn detail(item: &Item, server: Option<&str>, now: f64) -> String {
    match item.state {
        State::Active if item.total > 0.0 => {
            let percent = (item.received / item.total * 100.0).min(100.0).floor();
            format!("{} of {} · {percent:.0}%", size_text(item.received), size_text(item.total))
        }
        State::Active => format!("{} · size unknown", size_text(item.received)),
        State::Saved => match server {
            Some(name) => format!("{} · Saved on {name} · {}", size_text(item.total), ago(item.at, now)),
            None => format!("{} · {}", size_text(item.total), ago(item.at, now)),
        },
        State::Failed => item.message.clone().unwrap_or_else(|| "The download failed.".into()),
    }
}

/// Under the button's right end, moved right where that keeps it inside the panel.
fn popover_left(button_right: Pixels, panel: Bounds<Pixels>, width: Pixels) -> Pixels {
    let gap = px(8.0);
    (button_right - width).max(panel.left() + gap).min(panel.right() - gap - width).max(gap)
}

fn saved(rest: &Map<String, Value>, workspace: &str) -> Vec<Item> {
    let list = rest.get(BROWSER_SETTINGS_GROUP).and_then(|b| b.get(KEY)).and_then(|d| d.get(workspace)).and_then(Value::as_array);
    let items = list.into_iter().flatten().filter_map(|i| serde_json::from_value::<Item>(i.clone()).ok());
    items.filter(|i| i.state != State::Active && !i.id.is_empty()).take(KEPT).collect()
}

/// Those of workspaces that aren't `there` anymore go.
fn save(rest: &mut Map<String, Value>, workspace: &str, list: &[Item], there: impl Fn(&str) -> bool) {
    let ended: Vec<&Item> = list.iter().filter(|i| i.state != State::Active).collect();
    let group = rest.entry(BROWSER_SETTINGS_GROUP.to_string()).or_insert_with(|| json!({}));
    if !group.is_object() {
        *group = json!({});
    }
    let all = group.as_object_mut().expect("object").entry(KEY).or_insert_with(|| json!({}));
    if !all.is_object() {
        *all = json!({});
    }
    let all = all.as_object_mut().expect("object");
    if ended.is_empty() {
        all.remove(workspace);
    } else {
        all.insert(workspace.to_string(), json!(ended));
    }
    all.retain(|id, _| there(id));
}

impl BrowserPanel {
    pub(super) fn on_download(&mut self, payload: &Value, cx: &mut Context<Self>) {
        let (Some(ws), Some(id)) = (payload["workspaceId"].as_str(), payload["id"].as_str()) else { return };
        self.downloads.list(ws, &self.state.read(cx).rest);
        if self.downloads.event(ws, id, payload, now_ms()) {
            self.save_downloads(ws, cx);
        }
        cx.notify();
    }

    /// The browser of `ws` ended, or the link to its machine. What still runs there says so again.
    pub(super) fn downloads_cut_off(&mut self, ws: &str, cx: &mut Context<Self>) {
        let why = if ops::is_remote(ws) { "Lost the connection to its machine." } else { "The browser closed before it finished." };
        if self.downloads.cut_off(ws, why, now_ms()) {
            self.save_downloads(ws, cx);
            cx.notify();
        }
    }

    fn save_downloads(&mut self, ws: &str, cx: &mut Context<Self>) {
        let Some(list) = self.downloads.lists.get(ws) else { return };
        self.state.update(cx, |s, cx| {
            let open: Vec<&str> = s.workspaces.iter().map(|w| w.id.as_str()).collect();
            save(&mut s.rest, ws, list, |id| ops::is_remote(id) || open.contains(&id));
            cx.notify();
        });
    }

    pub(super) fn downloads_open(&self) -> bool {
        self.downloads.open.is_some() && self.downloads.open == self.workspace
    }

    pub(super) fn close_downloads(&mut self) {
        self.downloads.open = None;
    }

    fn toggle_downloads(&mut self, cx: &mut Context<Self>) {
        let open = !self.downloads_open();
        self.close_menus();
        if let Some(ws) = self.workspace.clone().filter(|_| open) {
            self.downloads.unseen.remove(&ws);
            self.downloads.open = Some(ws);
            // For Escape, which closes it.
            self.wants_focus = true;
        }
        cx.notify();
    }

    /// In the line below the toolbar, which the popover would cover.
    fn downloads_say(&mut self, text: String, cx: &mut Context<Self>) {
        self.close_downloads();
        self.flash(text, cx);
    }

    fn cancel_download(&mut self, ws: String, id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let done = tauri::async_runtime::spawn(ops::cancel_download(ws, id)).await;
            let error = done.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string())).err();
            if let Some(error) = error {
                let _ = this.update(cx, |this, cx| this.downloads_say(format!("Couldn't cancel the download: {error}"), cx));
            }
        })
        .detach();
    }

    /// Asks for a failed one again. It comes as a new download; this one goes, or comes back if
    /// that didn't work.
    fn retry_download(&mut self, ws: String, id: &str, cx: &mut Context<Self>) {
        let Some(list) = self.downloads.lists.get_mut(&ws) else { return };
        let Some(at) = list.iter().position(|i| i.id == id && i.state == State::Failed && i.url.is_some()) else { return };
        let item = list.remove(at);
        self.save_downloads(&ws, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = tauri::async_runtime::spawn(ops::retry_download(ws.clone(), item.url.clone().unwrap_or_default())).await;
            let done = done.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()));
            let _ = this.update(cx, |this, cx| {
                let text = match done {
                    Ok(None) => return,
                    Ok(Some(tab)) => {
                        this.active_tab.insert(ws.clone(), tab);
                        format!("A page came instead of {}", item.name)
                    }
                    Err(error) => error,
                };
                this.downloads.lists.entry(ws.clone()).or_default().insert(0, item);
                this.save_downloads(&ws, cx);
                this.downloads_say(text, cx);
            });
        })
        .detach();
    }

    fn show_download(&mut self, path: &str, name: &str, cx: &mut Context<Self>) {
        if Path::new(path).exists() {
            cx.reveal_path(Path::new(path));
        } else {
            self.downloads_say(format!("{name} was moved or deleted"), cx);
        }
    }

    fn open_downloads_folder(&mut self, cx: &mut Context<Self>) {
        let dir = browser::context::downloads_dir().and_then(|dir| std::fs::create_dir_all(&dir).map(|_| dir).map_err(|e| e.to_string()));
        match dir {
            Ok(dir) => cx.open_with_system(&dir),
            Err(error) => self.flash(error, cx),
        }
    }

    pub(super) fn render_downloads_button(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ws = self.workspace.as_deref().unwrap_or_default();
        let count = self.downloads.active(ws).count();
        let share = share(self.downloads.active(ws));
        let unseen = self.downloads.unseen.get(ws).copied();
        let open = self.downloads_open();
        let tip: SharedString = match (count, share, unseen) {
            (0, _, None) => "Downloads".into(),
            (0, _, Some(Unseen::Saved)) => "Downloads: finished".into(),
            (0, _, Some(Unseen::Failed)) => "Downloads: one failed".into(),
            (n, None, _) => format!("Downloads: {n} active").into(),
            (n, Some(share), _) => format!("Downloads: {n} active, {:.0}%", (share * 100.0).floor()).into(),
        };
        let ring = move |from: f32, to: f32| {
            canvas(|_, _, _| {}, move |bounds, _, window, _| {
                let radius = px(RING / 2.0 - 1.0);
                paint_arc(window, bounds.center(), radius, 2.0, 0.0, 1.0, c.idle);
                if to > from {
                    paint_arc(window, bounds.center(), radius, 2.0, from, to, c.accent);
                }
            })
            .size_full()
        };
        let place = self.downloads.button.clone();
        div().id("downloads").relative().size(H_BTN).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).cursor_pointer()
            .text_color(if count > 0 { c.accent } else if open { c.fg } else { c.muted })
            .when(open, |d| d.bg(c.active))
            .hover(move |d| d.bg(if open { c.active } else { c.hover }).text_color(if count > 0 { c.accent } else { c.fg }))
            .when(!open, |d| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_downloads(cx)))
            .child(canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .map(|d| match (count, share) {
                (0, _) => d.child(Icon::new(IconName::Download).size(px(15.0))),
                (_, Some(share)) => d.child(div().absolute().inset_0().child(ring(0.0, share))).child(Icon::new(IconName::ArrowDown).size(px(12.0))),
                (_, None) => d
                    .child(div().absolute().inset_0().with_animation("downloads-ring", Animation::new(Duration::from_secs(1)).repeat().with_max_fps(60.0), move |d, t| d.child(ring(t, t + 0.25))))
                    .child(Icon::new(IconName::ArrowDown).size(px(12.0))),
            })
            // Its number would say nothing for one.
            .when(count > 1, |d| {
                d.child(div().absolute().top(px(-3.0)).right(px(-4.0)).min_w(px(14.0)).h(px(14.0)).px(px(3.0)).flex().items_center().justify_center().rounded_full().bg(c.accent)
                    .text_size(px(9.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.on_accent).child(count.min(99).to_string()))
            })
            .when_some(unseen.filter(|_| count == 0), |d, what| {
                d.child(div().absolute().top(px(3.0)).right(px(3.0)).size(px(7.0)).rounded_full().bg(if what == Unseen::Failed { c.danger } else { c.accent }))
            })
    }

    /// The popover under the button, over the page; a press beside it closes it.
    pub(super) fn render_downloads(&mut self, c: Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ws = self.workspace.clone().filter(|_| self.downloads_open())?;
        let list = self.downloads.list(&ws, &self.state.read(cx).rest).clone();
        let server = ops::is_remote(&ws).then(|| self.remote_names.get(&ws).cloned().unwrap_or_else(|| "its machine".into()));
        let viewport = window.viewport_size();
        let button = self.downloads.button.get();
        let width = WIDTH.min(viewport.width.as_f32() - 16.0);
        let at = point(popover_left(button.right(), self.panel_bounds, px(width)), button.bottom() + px(4.0));
        let (active, ended): (Vec<&Item>, Vec<&Item>) = list.iter().partition(|i| i.state == State::Active);
        let line = || div().my(px(4.0)).mx(SP_4).h(px(1.0)).flex_shrink_0().bg(c.border);
        let head = |text: &'static str| div().flex().flex_shrink_0().justify_between().px(SP_4).pt(SP_3).pb(SP_2).text_size(T_XS).text_color(c.muted).child(text);
        let now = now_ms();
        let mut menu = more_menu::popup("browser-downloads", at, width, viewport, c);
        if !active.is_empty() {
            menu = menu.child(head("Active")).children(active.iter().map(|i| self.download_row(&ws, i, server.as_deref(), now, c, cx)));
        }
        if !active.is_empty() && !ended.is_empty() {
            menu = menu.child(line());
        }
        if !ended.is_empty() {
            let of = ws.clone();
            let clear = div().id("downloads-clear").cursor_pointer().hover(move |d| d.text_color(c.fg)).child("Clear").on_click(cx.listener(move |this, _, _, cx| {
                if let Some(list) = this.downloads.lists.get_mut(&of) {
                    list.retain(|i| i.state == State::Active);
                }
                this.save_downloads(&of, cx);
                cx.notify();
            }));
            menu = menu.child(head("Recent").child(clear)).children(ended.iter().map(|i| self.download_row(&ws, i, server.as_deref(), now, c, cx)));
        }
        if list.is_empty() {
            menu = menu.child(div().py(px(24.0)).text_center().text_color(c.muted).child("No downloads yet"));
        }
        // A server's folder can't be opened from here.
        if server.is_none() {
            menu = menu.child(line()).child(
                div().id("downloads-folder").flex().items_center().flex_shrink_0().h(px(30.0)).px(SP_4).rounded(R_SM).cursor_pointer().text_color(c.muted)
                    .hover(move |d| d.bg(c.active).text_color(c.fg))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_menus();
                        this.open_downloads_folder(cx);
                        cx.notify();
                    }))
                    .child("Open Downloads folder"),
            );
        }
        Some(more_menu::over_page(menu, viewport, cx))
    }

    fn download_row(&self, ws: &str, item: &Item, server: Option<&str>, now: f64, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let id = |what: &str| SharedString::from(format!("download-{what}-{}", item.id));
        let button = |what: &str, icon: IconName, tip: &'static str| {
            div().id(id(what)).size(H_BTN_SM).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).cursor_pointer().text_color(c.muted)
                .hover(move |d| d.bg(c.active).text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(Icon::new(icon).size(px(14.0)))
        };
        let (of, key, name) = (ws.to_string(), item.id.clone(), item.name.clone());
        let action = match item.state {
            State::Active => Some(button("cancel", IconName::X, "Cancel").on_click(cx.listener(move |this, _, _, cx| this.cancel_download(of.clone(), key.clone(), cx)))),
            State::Failed if item.url.is_some() => {
                Some(button("retry", IconName::RotateCcw, "Try again").on_click(cx.listener(move |this, _, _, cx| this.retry_download(of.clone(), &key, cx))))
            }
            State::Saved if server.is_none() => item.path.clone().map(|path| {
                let tip = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" };
                button("show", IconName::Folder, tip).on_click(cx.listener(move |this, _, _, cx| this.show_download(&path, &name, cx)))
            }),
            _ => None,
        };
        let bar = (item.state == State::Active).then(|| {
            let track = div().h(px(3.0)).my(px(4.0)).rounded_full().bg(c.idle).overflow_hidden();
            let fill = div().h_full().rounded_full().bg(c.accent);
            if item.total > 0.0 {
                track.child(fill.w(relative((item.received / item.total).clamp(0.0, 1.0) as f32))).into_any_element()
            } else {
                // Back and forth: there's no end to show.
                let fill = fill.w(relative(0.3)).with_animation(id("bar"), Animation::new(Duration::from_millis(2400)).repeat().with_max_fps(60.0), |d, t| {
                    d.ml(relative(0.7 * (1.0 - (2.0 * t - 1.0).abs())))
                });
                track.child(fill).into_any_element()
            }
        });
        let full = item.name.clone();
        div().id(id("row")).flex().items_center().flex_shrink_0().gap(SP_4).px(SP_4).py(SP_3).rounded(R_SM).hover(move |d| d.bg(c.hover))
            .child(Icon::new(IconName::File).size(px(16.0)).flex_shrink_0().text_color(c.muted))
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(div().id(id("name")).truncate().text_size(T_SM).font_weight(FontWeight::MEDIUM).child(item.name.clone())
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx)))
                .children(bar)
                .child(div().truncate().text_size(T_XS).text_color(if item.state == State::Failed { c.danger } else { c.muted }).child(detail(item, server, now))))
            .children(action)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BROWSER_SETTINGS_GROUP, Downloads, Item, KEPT, Map, State, Unseen, detail, json, popover_left, save, saved, share};
    use gpui_kit::{Bounds, point, px, size};

    fn event(d: &mut Downloads, id: &str, state: &str, received: f64, total: f64) -> bool {
        let payload = json!({"name": format!("{id}.zip"), "state": state, "received": received, "total": total, "url": "https://a.b/c",
            "path": (state == "saved").then_some("/tmp/x"), "message": (state == "failed").then_some("Interrupted")});
        d.event("w", id, &payload, 1000.0)
    }

    fn ids(d: &Downloads) -> Vec<(&str, State)> {
        d.lists["w"].iter().map(|i| (i.id.as_str(), i.state)).collect()
    }

    #[test]
    fn downloads_run_end_and_go() {
        let mut d = Downloads::default();
        assert!(!event(&mut d, "a", "progress", 10.0, 100.0));
        assert!(!event(&mut d, "b", "progress", 0.0, 300.0));
        assert_eq!(share(d.active("w")), Some(0.025));
        // Progress doesn't reorder; an unknown size doesn't count.
        event(&mut d, "a", "progress", 90.0, 100.0);
        event(&mut d, "c", "progress", 5.0, 0.0);
        assert_eq!(ids(&d), [("c", State::Active), ("b", State::Active), ("a", State::Active)]);
        assert_eq!(share(d.active("w")), Some(0.225));
        assert!(event(&mut d, "a", "saved", 100.0, 100.0));
        assert_eq!(ids(&d)[0], ("a", State::Saved));
        assert!(!event(&mut d, "a", "progress", 90.0, 100.0), "late progress doesn't bring it back");
        assert_eq!(ids(&d)[0], ("a", State::Saved));
        assert!(!event(&mut d, "b", "canceled", 0.0, 0.0));
        assert_eq!(ids(&d), [("a", State::Saved), ("c", State::Active)]);
        assert_eq!(share(d.active("w")), None);
        // A saved file's address isn't kept.
        assert_eq!(d.lists["w"][0].url, None);
    }

    #[test]
    fn the_dot_is_for_what_wasnt_seen() {
        let mut d = Downloads::default();
        event(&mut d, "a", "failed", 0.0, 0.0);
        event(&mut d, "b", "saved", 1.0, 1.0);
        assert_eq!(d.unseen["w"], Unseen::Failed, "a failure stays the news");
        d.unseen.clear();
        d.open = Some("w".into());
        event(&mut d, "c", "saved", 1.0, 1.0);
        assert!(d.unseen.is_empty());
        d.open = Some("other".into());
        event(&mut d, "e", "saved", 1.0, 1.0);
        assert_eq!(d.unseen["w"], Unseen::Saved);
    }

    #[test]
    fn a_lost_browser_ends_its_downloads_until_they_report_again() {
        let mut d = Downloads::default();
        event(&mut d, "a", "progress", 1.0, 4.0);
        assert!(d.cut_off("w", "gone", 1.0) && !d.cut_off("w", "gone", 1.0));
        assert_eq!((d.lists["w"][0].state, d.lists["w"][0].url.is_some()), (State::Failed, true));
        assert!(event(&mut d, "a", "progress", 2.0, 4.0), "no longer among the saved ones");
        assert_eq!(ids(&d), [("a", State::Active)]);
    }

    #[test]
    fn ended_ones_are_kept_up_to_a_limit() {
        let mut d = Downloads::default();
        event(&mut d, "run", "progress", 1.0, 4.0);
        for i in 0..KEPT + 5 {
            event(&mut d, &format!("d{i}"), "saved", 1.0, 1.0);
        }
        assert_eq!(d.lists["w"].len(), KEPT + 1, "running ones aren't dropped");
        let mut rest = Map::new();
        rest.insert(BROWSER_SETTINGS_GROUP.into(), json!({"quality": 70}));
        save(&mut rest, "removed", &d.lists["w"], |_| true);
        save(&mut rest, "w", &d.lists["w"], |id| id == "w");
        assert!(saved(&rest, "removed").is_empty());
        let back = saved(&rest, "w");
        assert_eq!((back.len(), back[0].id.as_str()), (KEPT, "d54"));
        assert!(back.iter().all(|i| i.state == State::Saved && i.path.is_some()));
        save(&mut rest, "w", &[], |_| true);
        assert!(saved(&rest, "w").is_empty());
        assert_eq!(rest[BROWSER_SETTINGS_GROUP]["quality"], 70);
    }

    #[test]
    fn the_popover_stays_in_the_panel() {
        let left = |button: f32, x: f32, w: f32| popover_left(px(button), Bounds::new(point(px(x), px(0.0)), size(px(w), px(500.0))), px(320.0)).as_f32();
        assert_eq!(left(1266.0, 971.0, 419.0), 979.0);
        assert_eq!(left(1100.0, 200.0, 1000.0), 780.0, "under the button where there's room");
        assert_eq!(left(1200.0, 1080.0, 300.0), 1052.0, "a panel too narrow: its right end counts");
        assert_eq!(left(250.0, 0.0, 300.0), 8.0);
    }

    #[test]
    fn details() {
        let mb = 1024.0 * 1024.0;
        let mut i = Item { received: 57.6 * mb, total: 96.0 * mb, ..Default::default() };
        assert_eq!(detail(&i, None, 0.0), "57.6 MB of 96.0 MB · 60%");
        i.received = 95.99 * mb;
        assert!(detail(&i, None, 0.0).ends_with("99%"), "100% is for finished ones");
        i.total = 0.0;
        assert_eq!(detail(&i, None, 0.0), "96.0 MB · size unknown");
        i = Item { state: State::Saved, total: 2048.0, ..Default::default() };
        assert_eq!(detail(&i, None, 120_000.0), "2 KB · 2 min ago");
        assert_eq!(detail(&i, Some("box"), 0.0), "2 KB · Saved on box · just now");
    }
}
