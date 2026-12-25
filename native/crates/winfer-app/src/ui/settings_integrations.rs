//! Settings → Integrations: the services winfer connects to, each with a page of its own.
//! A new one is an entry in [`INTEGRATIONS`] and its page.

use crate::theme::{SP_3, SP_4, T_SM};
use super::settings_kit::{page_col, rows, sect, srow};
use super::settings_system::{Look, button};
use super::*;

pub(super) const PAGE: &str = "integrations";
/// The page's "tab" (see `Root::page_tab`) that lists them all; the others are the ids.
const LIST: &str = "list";

/// How an integration is doing, for the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Health {
    /// Not set up yet.
    New,
    Off,
    Connecting,
    Connected,
    /// It needs the user, or keeps failing.
    Problem,
}

impl Health {
    fn words(self) -> &'static str {
        match self {
            Health::New => "Not connected",
            Health::Off => "Off",
            Health::Connecting => "Connecting…",
            Health::Connected => "Connected",
            Health::Problem => "Needs attention",
        }
    }
}

pub(super) struct Integration {
    id: &'static str,
    label: &'static str,
    icon: IconName,
    about: &'static str,
    /// For the settings search: its settings, and words that lead to them.
    settings: &'static [(&'static str, &'static str)],
    health: fn() -> Health,
    page: fn(&mut Root, Colors, &mut Context<Root>) -> AnyElement,
}

static INTEGRATIONS: &[Integration] = &[Integration {
    id: "teams",
    label: "Microsoft Teams",
    icon: IconName::MessageSquare,
    about: "Hear about messages and mentions in your Teams chats, and have replies drafted.",
    settings: &[
        ("Microsoft Teams", "chat messages mentions microsoft account sign in"),
        ("Draft replies", "teams answer agent automatic send"),
        ("Projects agents may read", "teams"),
        ("Group and meeting chats", "teams mentions"),
        ("People outside your organization", "teams guests external"),
    ],
    health: super::settings_teams::health,
    page: |root, c, cx| root.page_teams(c, cx).into_any_element(),
}];

/// What the settings search finds here: (label, words).
pub(super) fn search_entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    INTEGRATIONS.iter().flat_map(|i| i.settings.iter().copied())
}

/// The tab that holds the search hit `label`.
pub(super) fn tab_for_label(label: &str) -> &'static str {
    INTEGRATIONS.iter().find(|i| i.settings.iter().any(|s| s.0 == label)).map_or(LIST, |i| i.id)
}

impl Root {
    pub(super) fn page_integrations(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let open = self.page_tab(PAGE, LIST);
        if let Some(i) = INTEGRATIONS.iter().find(|i| i.id == open) {
            let back = button(c, "integrations-back", Some(IconName::ArrowLeft), "All integrations", Look::Ghost, true)
                .on_click(cx.listener(|this, _, _, cx| this.set_page_tab(PAGE, LIST, cx)));
            let head = div().mt(SP_3).flex().items_center().gap(SP_3)
                .child(back)
                .child(div().text_color(c.subtle).child("/"))
                .child(Icon::new(i.icon.clone()).size(px(15.0)).text_color(c.muted))
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(i.label));
            return div().child(head).child((i.page)(self, c, cx));
        }
        let mut list = rows(c);
        for i in INTEGRATIONS {
            let health = (i.health)();
            let color = match health {
                Health::Connected => c.success,
                Health::Problem => c.warning,
                Health::New | Health::Off | Health::Connecting => c.subtle,
            };
            let id = i.id;
            let state = div().flex().items_center().gap(SP_3).text_size(T_SM).text_color(c.muted)
                .child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(color))
                .child(health.words());
            let (label, look) = if health == Health::New { ("Set up", Look::Primary) } else { ("Open", Look::Plain) };
            let go = button(c, SharedString::from(format!("integration-{id}")), None, label, look, true)
                .on_click(cx.listener(move |this, _, _, cx| this.set_page_tab(PAGE, id, cx)));
            list = list.child(srow(c, i.label).icon(i.icon.clone()).desc(i.about).control(div().flex().items_center().gap(SP_4).child(state).child(go)));
        }
        page_col().child(sect(c, "Available").child(list))
    }
}

#[cfg(test)]
mod tests {
    use super::{INTEGRATIONS, LIST, tab_for_label};

    #[test]
    fn a_search_hit_opens_its_integration() {
        assert_eq!(tab_for_label("Draft replies"), "teams");
        assert_eq!(tab_for_label("Integrations"), LIST);
        // Labels lead to one integration only, and it's found by its name.
        for i in INTEGRATIONS {
            assert_ne!(i.id, LIST);
            assert_eq!(tab_for_label(i.label), i.id);
            assert!(i.settings.iter().all(|s| tab_for_label(s.0) == i.id));
        }
    }
}
