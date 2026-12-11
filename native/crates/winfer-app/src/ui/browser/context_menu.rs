//! Full browser context menu (navigation, links, images, clipboard & selection) replacing the
//! image-only menu.

use crate::theme::T_SM;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, ScrollHandle, Size, StatefulInteractiveElement, Styled, Window,
    anchored, deferred, div, point, px,
};
use serde::Deserialize;

use crate::theme::Colors;
use crate::ui::menu_place::{place_menu, step_row};

pub const CONTEXT_MENU_W: f32 = 216.0;
pub const CONTEXT_ROW_H: f32 = 26.0;
const SEPARATOR_H: f32 = 9.0;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextProbe {
    #[serde(default)]
    pub link_url: String,
    #[serde(default)]
    pub has_image: bool,
    #[serde(default)]
    pub image_src: String,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub has_selection: bool,
    #[serde(default)]
    pub can_go_back: bool,
    #[serde(default)]
    pub can_go_forward: bool,
}

#[derive(Clone, Debug)]
pub struct ContextMenu {
    pub workspace: String,
    pub tab: String,
    pub at: Point<Pixels>,
    pub page: (f32, f32),
    pub info: ContextProbe,
    /// The entry the keyboard (or the pointer) is on.
    pub active: Option<usize>,
    pub scroll: ScrollHandle,
}

impl ContextMenu {
    /// Up or down: the next entry that can be pressed, scrolled into view.
    pub fn step(&mut self, step: isize) {
        let entries = build_menu_entries(&self.info);
        let next = step_row(entries.len(), self.active, step, |i| matches!(entries[i], MenuItemEntry::Action { disabled: false, .. }));
        if let Some(i) = next {
            self.active = Some(i);
            self.scroll.scroll_to_item(i);
        }
    }

    pub fn active_action(&self) -> Option<ContextAction> {
        match build_menu_entries(&self.info).get(self.active?)? {
            MenuItemEntry::Action { action, .. } => Some(*action),
            MenuItemEntry::Separator => None,
        }
    }
}

/// Their numbers name them in a page's native menu ([`ContextAction::of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextAction {
    Back,
    Forward,
    Reload,
    OpenLinkNewTab,
    CopyLink,
    CopyImage,
    CopyImageAddress,
    SaveImage,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Inspect,
}

impl ContextAction {
    pub fn of(command: i32) -> Option<Self> {
        use ContextAction::*;
        [Back, Forward, Reload, OpenLinkNewTab, CopyLink, CopyImage, CopyImageAddress, SaveImage, Cut, Copy, Paste, SelectAll, Inspect].into_iter().find(|a| *a as i32 == command)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItemEntry {
    Action {
        id: &'static str,
        label: &'static str,
        disabled: bool,
        action: ContextAction,
    },
    Separator,
}

pub fn is_openable_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://")
}

/// Builds the ordered list of menu items and separators for `info`.
pub fn build_menu_entries(info: &ContextProbe) -> Vec<MenuItemEntry> {
    let mut items = Vec::with_capacity(14);
    items.push(MenuItemEntry::Action {
        id: "ctx-back",
        label: "Back",
        disabled: !info.can_go_back,
        action: ContextAction::Back,
    });
    items.push(MenuItemEntry::Action {
        id: "ctx-forward",
        label: "Forward",
        disabled: !info.can_go_forward,
        action: ContextAction::Forward,
    });
    items.push(MenuItemEntry::Action {
        id: "ctx-reload",
        label: "Reload",
        disabled: false,
        action: ContextAction::Reload,
    });

    if !info.link_url.is_empty() {
        items.push(MenuItemEntry::Separator);
        if is_openable_link(&info.link_url) {
            items.push(MenuItemEntry::Action {
                id: "ctx-open-link",
                label: "Open link in new tab",
                disabled: false,
                action: ContextAction::OpenLinkNewTab,
            });
        }
        items.push(MenuItemEntry::Action {
            id: "ctx-copy-link",
            label: "Copy link address",
            disabled: false,
            action: ContextAction::CopyLink,
        });
    }

    if info.has_image {
        items.push(MenuItemEntry::Separator);
        items.push(MenuItemEntry::Action {
            id: "ctx-copy-image",
            label: "Copy image",
            disabled: false,
            action: ContextAction::CopyImage,
        });
        items.push(MenuItemEntry::Action {
            id: "ctx-copy-image-addr",
            label: "Copy image address",
            disabled: info.image_src.is_empty() || info.image_src.starts_with("data:"),
            action: ContextAction::CopyImageAddress,
        });
        items.push(MenuItemEntry::Action {
            id: "ctx-save-image",
            label: "Save image to Downloads",
            disabled: false,
            action: ContextAction::SaveImage,
        });
    }

    items.push(MenuItemEntry::Separator);
    if info.editable {
        items.push(MenuItemEntry::Action {
            id: "ctx-cut",
            label: "Cut",
            disabled: !info.has_selection,
            action: ContextAction::Cut,
        });
        items.push(MenuItemEntry::Action {
            id: "ctx-copy",
            label: "Copy",
            disabled: !info.has_selection,
            action: ContextAction::Copy,
        });
        items.push(MenuItemEntry::Action {
            id: "ctx-paste",
            label: "Paste",
            disabled: false,
            action: ContextAction::Paste,
        });
        items.push(MenuItemEntry::Action {
            id: "ctx-select-all",
            label: "Select all",
            disabled: false,
            action: ContextAction::SelectAll,
        });
    } else {
        items.push(MenuItemEntry::Action {
            id: "ctx-copy",
            label: "Copy",
            disabled: !info.has_selection,
            action: ContextAction::Copy,
        });
        items.push(MenuItemEntry::Action {
            id: "ctx-select-all",
            label: "Select all",
            disabled: false,
            action: ContextAction::SelectAll,
        });
    }
    items
}

/// The entries of a page's native menu. In a text field Chromium's own for editing follow them.
#[cfg_attr(not(all(target_os = "macos", feature = "native-browser")), allow(dead_code))]
pub fn native_entries(info: &ContextProbe) -> Vec<MenuItemEntry> {
    let mut items = build_menu_entries(info);
    if info.editable {
        items.retain(|e| !matches!(e, MenuItemEntry::Action { action: ContextAction::Cut | ContextAction::Copy | ContextAction::Paste | ContextAction::SelectAll, .. }));
    } else {
        items.push(MenuItemEntry::Separator);
    }
    items.push(MenuItemEntry::Action { id: "ctx-inspect", label: "Inspect element", disabled: false, action: ContextAction::Inspect });
    if info.editable {
        items.push(MenuItemEntry::Separator);
    }
    items
}

/// Renders the context menu overlay with backdrop dismissal, over the whole window (`viewport`):
/// the menu may leave the browser panel, never the window.
pub fn render_context_menu<V: 'static>(
    menu: &ContextMenu,
    viewport: Size<Pixels>,
    c: Colors,
    cx: &mut Context<V>,
    on_action: impl Fn(&mut V, ContextAction, &mut Window, &mut Context<V>) + Copy + 'static,
    on_hover: impl Fn(&mut V, usize, &mut Context<V>) + Copy + 'static,
    on_dismiss: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
) -> AnyElement {
    let entries = build_menu_entries(&menu.info);
    // Padding and border, top and bottom.
    let height = entries.iter().map(|e| if matches!(e, MenuItemEntry::Separator) { SEPARATOR_H } else { CONTEXT_ROW_H }).sum::<f32>() + 10.0;
    let at = place_menu((menu.at.x / px(1.0), menu.at.y / px(1.0)), (CONTEXT_MENU_W, height), (viewport.width / px(1.0), viewport.height / px(1.0)));
    let mut list = div()
        .id("browser-context-menu")
        .absolute()
        .left(px(at.x))
        .top(px(at.y))
        .w(px(CONTEXT_MENU_W))
        .max_h(px(at.max_h))
        .overflow_y_scroll()
        .track_scroll(&menu.scroll)
        .py(px(4.0))
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(c.border_strong)
        .bg(c.raised)
        .text_size(T_SM)
        .text_color(c.fg)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    for (i, entry) in entries.into_iter().enumerate() {
        match entry {
            MenuItemEntry::Separator => {
                list = list.child(div().my(px((SEPARATOR_H - 1.0) / 2.0)).mx_2().h(px(1.0)).flex_shrink_0().bg(c.border));
            }
            MenuItemEntry::Action { id, label, disabled, action } => {
                list = list.child(
                    div()
                        .id(id)
                        .h(px(CONTEXT_ROW_H))
                        .flex_shrink_0()
                        .px_3()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .when(disabled, |d| d.opacity(0.4))
                        .when(menu.active == Some(i), |d| d.bg(c.hover))
                        .when(!disabled, |d| {
                            d.cursor_pointer().on_mouse_move(cx.listener(move |this, _, _, cx| on_hover(this, i, cx))).on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    on_action(this, action, window, cx);
                                }),
                            )
                        })
                        .child(label),
                );
            }
        }
    }

    let dismiss = move |this: &mut V, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<V>| {
        cx.stop_propagation();
        on_dismiss(this, cx);
    };
    let backdrop = div()
        .relative()
        .w(viewport.width)
        .h(viewport.height)
        .occlude()
        .on_mouse_down(MouseButton::Left, cx.listener(dismiss))
        .on_mouse_down(MouseButton::Right, cx.listener(dismiss))
        .child(list);
    deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop)).with_priority(2).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_sections_for_link_image_and_editable() {
        let probe = ContextProbe {
            link_url: "https://example.com".into(),
            has_image: true,
            image_src: "https://example.com/a.png".into(),
            editable: true,
            has_selection: true,
            can_go_back: true,
            can_go_forward: false,
        };
        let entries = build_menu_entries(&probe);
        let actions: Vec<ContextAction> = entries
            .iter()
            .filter_map(|e| match e {
                MenuItemEntry::Action { action, .. } => Some(*action),
                _ => None,
            })
            .collect();
        assert_eq!(
            actions,
            vec![
                ContextAction::Back,
                ContextAction::Forward,
                ContextAction::Reload,
                ContextAction::OpenLinkNewTab,
                ContextAction::CopyLink,
                ContextAction::CopyImage,
                ContextAction::CopyImageAddress,
                ContextAction::SaveImage,
                ContextAction::Cut,
                ContextAction::Copy,
                ContextAction::Paste,
                ContextAction::SelectAll,
            ]
        );
    }

    #[test]
    fn hides_open_link_for_javascript_urls() {
        assert!(!is_openable_link("javascript:void(0)"));
        assert!(is_openable_link("https://example.com/x"));
        assert!(is_openable_link("http://localhost:3000"));
    }
}
