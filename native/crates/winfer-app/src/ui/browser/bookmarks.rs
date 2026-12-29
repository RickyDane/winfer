//! Saved pages, kept in the settings (`ui.browser.bookmarks`) and shared by every workspace. The
//! star in the address field saves the shown page, the list under the toolbar holds them all, and
//! the pinned ones stay in a bar of their own.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{Map, Value, json};

use super::shortcuts::{MAC, primary_mod};
use super::{BrowserPanel, favicon_image, page_key, parse_tab_url, tab_label};
use crate::model::BROWSER_SETTINGS_GROUP;
use crate::theme::{Colors, R_SM, SP_2, SP_4, T_SM, T_XS};

const KEY: &str = "bookmarks";
/// Larger page icons aren't kept: the settings are read and written as a whole.
const MAX_ICON: usize = 16 * 1024;

/// A bookmark as the panel paints it.
pub(super) struct Row {
    url: String,
    title: String,
    pinned: bool,
    icon: Option<Arc<Image>>,
}

fn list(rest: &Map<String, Value>) -> &[Value] {
    rest.get(BROWSER_SETTINGS_GROUP).and_then(|b| b.get(KEY)).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn list_mut(rest: &mut Map<String, Value>) -> &mut Vec<Value> {
    let group = rest.entry(BROWSER_SETTINGS_GROUP.to_string()).or_insert_with(|| json!({}));
    if !group.is_object() {
        *group = json!({});
    }
    let list = group.as_object_mut().expect("object").entry(KEY).or_insert_with(|| json!([]));
    if !list.is_array() {
        *list = json!([]);
    }
    list.as_array_mut().expect("array")
}

/// What tells pages apart: unlike for tabs, the fragment counts (apps route with it).
fn key(url: &str) -> Option<String> {
    let u = parse_tab_url(url)?;
    let page = page_key(&u);
    Some(match u.fragment().filter(|f| !f.is_empty()) {
        Some(fragment) => format!("{page}#{fragment}"),
        None => page,
    })
}

fn position(list: &[Value], url: &str) -> Option<usize> {
    let wanted = key(url)?;
    list.iter().position(|b| b["url"].as_str().and_then(key).as_ref() == Some(&wanted))
}

pub(super) fn is_saved(rest: &Map<String, Value>, url: &str) -> bool {
    position(list(rest), url).is_some()
}

/// Saves the page; one that can't be opened again (a blank tab) or is saved already stays out.
fn add(rest: &mut Map<String, Value>, url: &str, title: &str, favicon: &str) {
    if key(url).is_none() || is_saved(rest, url) {
        return;
    }
    let favicon = if favicon.len() <= MAX_ICON { favicon } else { "" };
    list_mut(rest).push(json!({"url": url, "title": title, "favicon": favicon, "pinned": false}));
}

fn remove(rest: &mut Map<String, Value>, url: &str) {
    if let Some(i) = position(list(rest), url) {
        list_mut(rest).remove(i);
    }
}

fn set_pinned(rest: &mut Map<String, Value>, url: &str, pinned: bool) {
    if let Some(i) = position(list(rest), url) {
        list_mut(rest)[i]["pinned"] = json!(pinned);
    }
}

impl BrowserPanel {
    /// Whether the shown page is saved; None for one that can't be (a blank tab).
    pub(super) fn bookmarked(&self, cx: &App) -> Option<bool> {
        let (_, tab) = self.active()?;
        key(&tab.url)?;
        Some(is_saved(&self.state.read(cx).rest, &tab.url))
    }

    /// The star and ⌘D / Ctrl+D: saves the shown page, or removes it again.
    pub(super) fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = self.bookmarked(cx) else { return };
        let Some((url, title, favicon)) = self.active().map(|(_, t)| (t.url.clone(), tab_label(t), t.favicon.clone())) else { return };
        self.edit_bookmarks(cx, |rest| if saved { remove(rest, &url) } else { add(rest, &url, &title, &favicon) });
    }

    fn edit_bookmarks(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Map<String, Value>)) {
        self.state.update(cx, |s, cx| {
            edit(&mut s.rest);
            cx.notify();
        });
        cx.notify();
    }

    /// Opens a bookmark in the shown tab, or in a new one.
    fn open_bookmark(&mut self, url: String, new_tab: bool, cx: &mut Context<Self>) {
        if !new_tab && self.active().is_some() {
            self.navigate(url, cx);
        } else if let Some(workspace) = self.workspace.clone() {
            self.open_url_in_new_tab(workspace, url, true, cx);
        }
    }

    /// The bookmarks in the order they were saved, the pinned ones first.
    pub(super) fn bookmark_rows(&mut self, dark: bool, cx: &App) -> Vec<Row> {
        let state = self.state.clone();
        let mut rows: Vec<Row> = list(&state.read(cx).rest)
            .iter()
            .filter_map(|b| {
                let url = b["url"].as_str().filter(|u| key(u).is_some())?;
                let title = b["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(url);
                let favicon = b["favicon"].as_str().unwrap_or_default();
                let icon = if favicon.is_empty() {
                    None
                } else {
                    self.favicons.entry((format!("bookmark:{url}"), favicon.len(), dark)).or_insert_with(|| favicon_image(favicon, dark)).clone()
                };
                Some(Row { url: url.to_string(), title: title.to_string(), pinned: b["pinned"].as_bool().unwrap_or(false), icon })
            })
            .collect();
        rows.sort_by_key(|r| !r.pinned);
        rows
    }

    /// The pinned bookmarks in a bar under the toolbar; none without any.
    pub(super) fn render_bookmark_bar(&self, rows: &[Row], c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        rows.iter().any(|r| r.pinned).then(|| {
            div()
                .id("bookmark-bar")
                .flex()
                .items_center()
                .gap(px(2.0))
                .h(px(32.0))
                .px(SP_4)
                .flex_shrink_0()
                .overflow_x_scroll()
                .bg(c.raised)
                .border_b_1()
                .border_color(c.edge)
                .children(rows.iter().filter(|r| r.pinned).enumerate().map(|(i, row)| {
                    let tip = SharedString::from(format!("{} · {}", row.title, row.url));
                    let (click, middle) = (row.url.clone(), row.url.clone());
                    div()
                        .id(("bookmark-pin", i))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(24.0))
                        .px(px(7.0))
                        .max_w(px(150.0))
                        .flex_shrink_0()
                        .rounded(R_SM)
                        .cursor_pointer()
                        .text_size(T_XS)
                        .text_color(c.muted)
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.open_bookmark(click.clone(), primary_mod(&e.modifiers(), MAC), cx)))
                        .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| this.open_bookmark(middle.clone(), true, cx)))
                        .child(row_icon(row, c))
                        .child(div().min_w_0().truncate().child(row.title.clone()))
                }))
                .into_any_element()
        })
    }

    /// Every bookmark, to open, pin or remove. It takes room above the page, as the console does:
    /// a native page would cover anything laid over it.
    pub(super) fn render_bookmark_list(&self, rows: &[Row], c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let button = move |id: (&'static str, usize), icon: IconName, on: bool, tip: &'static str| {
            div()
                .id(id)
                .size(px(22.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(R_SM)
                .cursor_pointer()
                .text_color(if on { c.accent } else { c.subtle })
                .hover(move |d| d.bg(c.active).text_color(if on { c.accent } else { c.fg }))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(Icon::new(icon).size(px(12.0)))
        };
        div()
            .id("bookmark-list")
            .max_h(px(240.0))
            .flex_shrink_0()
            .overflow_y_scroll()
            .p(SP_2)
            .bg(c.panel)
            .border_b_1()
            .border_color(c.edge)
            .when(rows.is_empty(), |d| {
                d.child(div().px(SP_4).py(SP_4).text_size(T_SM).text_color(c.subtle).child("No bookmarks yet. The star in the address field saves the page you're on."))
            })
            .children(rows.iter().enumerate().map(|(i, row)| {
                let (click, middle, pin, gone) = (row.url.clone(), row.url.clone(), row.url.clone(), row.url.clone());
                let pinned = row.pinned;
                div()
                    .id(("bookmark", i))
                    .flex()
                    .items_center()
                    .gap(SP_4)
                    .h(px(30.0))
                    .pl(SP_4)
                    .pr(SP_2)
                    .rounded(R_SM)
                    .cursor_pointer()
                    .text_size(T_SM)
                    .hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        this.bookmarks_open = false;
                        this.open_bookmark(click.clone(), primary_mod(&e.modifiers(), MAC), cx);
                        cx.notify();
                    }))
                    .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| this.open_bookmark(middle.clone(), true, cx)))
                    .child(row_icon(row, c))
                    .child(div().flex_shrink_0().max_w(relative(0.55)).truncate().text_color(c.fg).child(row.title.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_size(T_XS).text_color(c.subtle).child(row.url.clone()))
                    .child(button(("bookmark-toggle-pin", i), IconName::Pin, pinned, if pinned { "Unpin from the bar" } else { "Pin to the bar" }).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.edit_bookmarks(cx, |rest| set_pinned(rest, &pin, !pinned));
                        },
                    )))
                    .child(button(("bookmark-remove", i), IconName::X, false, "Remove bookmark").on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.edit_bookmarks(cx, |rest| remove(rest, &gone));
                    })))
            }))
            .into_any_element()
    }
}

fn row_icon(row: &Row, c: Colors) -> AnyElement {
    match &row.icon {
        Some(image) => img(image.clone()).size(px(14.0)).flex_shrink_0().rounded(px(3.0)).into_any_element(),
        None => Icon::new(IconName::Globe).size(px(13.0)).flex_shrink_0().text_color(c.subtle).into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's own `test` attribute would come with it.
    use super::{BROWSER_SETTINGS_GROUP, MAX_ICON, Map, add, is_saved, json, list, remove, set_pinned};

    #[test]
    fn pages_are_saved_once_pinned_and_removed() {
        let mut rest = Map::new();
        add(&mut rest, "https://example.com/docs/", "Docs", "data:,x");
        add(&mut rest, "https://example.com/docs", "Docs again", "");
        assert_eq!(list(&rest).len(), 1, "a trailing slash is the same page");
        assert_eq!(list(&rest)[0]["title"], "Docs");
        assert_eq!(list(&rest)[0]["pinned"], false);

        set_pinned(&mut rest, "https://example.com/docs", true);
        assert_eq!(list(&rest)[0]["pinned"], true);

        remove(&mut rest, "https://example.com/other");
        assert!(is_saved(&rest, "https://example.com/docs"));
        remove(&mut rest, "https://example.com/docs");
        assert!(!is_saved(&rest, "https://example.com/docs") && list(&rest).is_empty());
    }

    #[test]
    fn routes_in_the_fragment_are_pages_of_their_own() {
        let mut rest = Map::new();
        add(&mut rest, "http://localhost:5173/#/a", "A", "");
        assert!(!is_saved(&rest, "http://localhost:5173/#/b"));
        add(&mut rest, "http://localhost:5173/#/b", "B", "");
        assert_eq!(list(&rest).len(), 2);
    }

    #[test]
    fn blank_tabs_and_large_icons_stay_out_and_other_settings_stay() {
        let mut rest = Map::new();
        rest.insert(BROWSER_SETTINGS_GROUP.into(), json!({"quality": 70, "bookmarks": "broken"}));
        add(&mut rest, "about:blank", "New tab", "");
        assert!(list(&rest).is_empty());
        add(&mut rest, "https://example.com", "Example", &"x".repeat(MAX_ICON + 1));
        assert_eq!(list(&rest)[0]["favicon"], "");
        assert_eq!(rest[BROWSER_SETTINGS_GROUP]["quality"], 70);
    }
}
