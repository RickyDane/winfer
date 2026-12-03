//! Full browser context menu (navigation, links, images, clipboard & selection) replacing the
//! image-only menu.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Bounds, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, StatefulInteractiveElement, Styled, Window, deferred, div, px,
};
use serde::Deserialize;

use crate::theme::Colors;

pub const CONTEXT_MENU_W: f32 = 216.0;
pub const CONTEXT_ROW_H: f32 = 26.0;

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
}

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

/// Computes clamped `(left, top)` relative to `panel_bounds` so the menu stays inside the panel.
pub fn clamp_menu_origin(at: Point<Pixels>, panel: Bounds<Pixels>, entries: &[MenuItemEntry]) -> (Pixels, Pixels) {
    let est_h: f32 = entries
        .iter()
        .map(|e| match e {
            MenuItemEntry::Action { .. } => CONTEXT_ROW_H,
            MenuItemEntry::Separator => 9.0,
        })
        .sum::<f32>()
        + 10.0;
    let rel = at - panel.origin;
    let pw = (panel.size.width / px(1.0)).max(CONTEXT_MENU_W + 8.0);
    let ph = (panel.size.height / px(1.0)).max(est_h + 8.0);
    let x = (rel.x / px(1.0)).clamp(4.0, (pw - CONTEXT_MENU_W - 4.0).max(4.0));
    let y = (rel.y / px(1.0)).clamp(4.0, (ph - est_h - 4.0).max(4.0));
    (px(x), px(y))
}

/// Renders the context menu overlay with backdrop dismissal.
pub fn render_context_menu<V: 'static>(
    menu: &ContextMenu,
    panel_bounds: Bounds<Pixels>,
    c: Colors,
    cx: &mut Context<V>,
    on_action: impl Fn(&mut V, ContextAction, &mut Window, &mut Context<V>) + Copy + 'static,
    on_dismiss: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
) -> AnyElement {
    let entries = build_menu_entries(&menu.info);
    let (left, top) = clamp_menu_origin(menu.at, panel_bounds, &entries);
    let mut list = div()
        .id("browser-context-menu")
        .absolute()
        .left(left)
        .top(top)
        .w(px(CONTEXT_MENU_W))
        .py_1()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(c.border_strong)
        .bg(c.raised)
        .text_size(px(12.0))
        .text_color(c.fg)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    for entry in entries {
        match entry {
            MenuItemEntry::Separator => {
                list = list.child(div().my_1().mx_2().h(px(1.0)).bg(c.border));
            }
            MenuItemEntry::Action { id, label, disabled, action } => {
                list = list.child(
                    div()
                        .id(id)
                        .h(px(CONTEXT_ROW_H))
                        .px_3()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .when(disabled, |d| d.opacity(0.4))
                        .when(!disabled, |d| {
                            d.cursor_pointer().hover(move |s| s.bg(c.hover)).on_mouse_down(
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
        .absolute()
        .size_full()
        .occlude()
        .on_mouse_down(MouseButton::Left, cx.listener(dismiss))
        .on_mouse_down(MouseButton::Right, cx.listener(dismiss))
        .child(list);
    deferred(backdrop).with_priority(2).into_any_element()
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

    #[test]
    fn clamps_menu_inside_panel() {
        use gpui_kit::{point, size};
        let probe = ContextProbe::default();
        let entries = build_menu_entries(&probe);
        let panel = Bounds::new(point(px(100.0), px(50.0)), size(px(400.0), px(300.0)));
        let (x, y) = clamp_menu_origin(point(px(490.0), px(340.0)), panel, &entries);
        assert!(x <= px(400.0 - CONTEXT_MENU_W));
        assert!(y < px(300.0));
    }
}
