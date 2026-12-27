//! Settings → Integrations: the services winfer connects to, each with a page of its own.
//! A new one is an entry in [`INTEGRATIONS`], its logo in `assets/integrations` and its page.

use std::sync::{Arc, LazyLock};

use crate::theme::{ICON_SM, SP_3, SP_4, T_MD, T_SM};
use super::settings_kit::{orow, page_col, rows, sect};
use super::settings_system::{Look, button};
use super::*;
use winfer_core::cloud::api::Provider;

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

    /// Its icon in the list; None if there's nothing to tell yet.
    fn mark(self, c: Colors) -> Option<(IconName, Hsla)> {
        match self {
            Health::New => None,
            Health::Off => Some((IconName::Power, c.subtle)),
            Health::Connecting => Some((IconName::LoaderCircle, c.muted)),
            Health::Connected => Some((IconName::CircleCheck, c.success)),
            Health::Problem => Some((IconName::TriangleAlert, c.warning)),
        }
    }
}

/// A service's own logo in its colours, drawn as an image since `svg()` only tints in one.
pub(super) type Logo = LazyLock<Arc<Image>>;

pub(super) static TEAMS: Logo = LazyLock::new(|| logo_image(include_bytes!("../../assets/integrations/teams.svg")));

pub(super) static HETZNER: Logo = LazyLock::new(|| logo_image(include_bytes!("../../assets/integrations/hetzner.svg")));
pub(super) static VULTR: Logo = LazyLock::new(|| logo_image(include_bytes!("../../assets/integrations/vultr.svg")));
pub(super) static INSTABOX: Logo = LazyLock::new(|| logo_image(include_bytes!("../../assets/integrations/instabox.svg")));
pub(super) static WINFEROS: Logo = LazyLock::new(|| logo_image(include_bytes!("../../assets/integrations/winferos.svg")));

fn logo_image(svg: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.to_vec()))
}

pub(super) fn logo(of: &Logo, size: f32) -> AnyElement {
    img((**of).clone()).size(px(size)).flex_shrink_0().into_any_element()
}

/// "Open in Teams" with the service's logo: opens `link` there.
pub(super) fn open_in(c: Colors, id: impl Into<ElementId>, of: &Logo, service: &str, link: String) -> Stateful<Div> {
    crate::ui::kit::button(c, id, crate::ui::kit::Look::Ghost)
        .child(logo(of, 14.0))
        .child(SharedString::from(format!("Open in {service}")))
        .on_click(move |_, _, cx| cx.open_url(&link))
}

/// The sections of the list, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    CloudAgents,
    Messaging,
}

impl Kind {
    const ALL: [Self; 2] = [Self::CloudAgents, Self::Messaging];

    fn title(self) -> (&'static str, IconName) {
        match self {
            Kind::CloudAgents => ("Cloud agents", IconName::Cloud),
            Kind::Messaging => ("Messaging", IconName::MessagesSquare),
        }
    }
}

pub(super) struct Integration {
    id: &'static str,
    kind: Kind,
    label: &'static str,
    logo: &'static Logo,
    about: &'static str,
    /// For the settings search: its settings, and words that lead to them.
    settings: &'static [(&'static str, &'static str)],
    health: fn() -> Health,
    page: fn(&mut Root, Colors, &mut Context<Root>) -> AnyElement,
}

static INTEGRATIONS: &[Integration] = &[Integration {
    id: "teams",
    kind: Kind::Messaging,
    label: "Microsoft Teams",
    logo: &TEAMS,
    about: "Hear about messages and mentions in your Teams chats, and have replies drafted.",
    settings: &[
        ("Microsoft Teams", "chat messages mentions microsoft account sign in"),
        ("Draft replies", "teams answer agent automatic send"),
        ("Projects agents may read", "teams"),
        ("Let agents run commands", "teams shell terminal web permission security autopilot"),
        ("Agents per hour", "teams limit usage"),
        ("Agents per day", "teams limit usage"),
        ("What gets an answer", "teams instructions system prompt decision model rules"),
        ("Group and meeting chats", "teams mentions"),
        ("People outside your organization", "teams guests external"),
    ],
    health: super::settings_teams::health,
    page: |root, c, cx| root.page_teams(c, cx).into_any_element(),
}, Integration {
    id: "hetzner",
    kind: Kind::CloudAgents,
    label: "Hetzner",
    logo: &HETZNER,
    about: "Servers for agents, ordered by you or by them: with WinferOS, paired and signed in.",
    settings: &[
        ("Hetzner", "cloud server vps vm hosting winferos api key token"),
        ("Hetzner servers", "cloud vps vm new create order delete ssh allowed limit cost money"),
    ],
    health: || super::settings_cloud::health(Provider::Hetzner),
    page: |root, c, cx| root.page_cloud(Provider::Hetzner, c, cx).into_any_element(),
}, Integration {
    id: "vultr",
    kind: Kind::CloudAgents,
    label: "Vultr",
    logo: &VULTR,
    about: "Servers for agents, ordered by you or by them: with WinferOS, paired and signed in.",
    settings: &[
        ("Vultr", "cloud server vps vm hosting winferos api key token"),
        ("Vultr servers", "cloud vps vm new create order delete ssh allowed limit cost money"),
    ],
    health: || super::settings_cloud::health(Provider::Vultr),
    page: |root, c, cx| root.page_cloud(Provider::Vultr, c, cx).into_any_element(),
}, Integration {
    id: "instabox",
    kind: Kind::CloudAgents,
    label: "instabox",
    logo: &INSTABOX,
    about: "Servers for agents, ordered by you or by them: with WinferOS, paired and signed in.",
    settings: &[
        ("instabox", "cloud server vm sandbox hosting winferos api key token free"),
        ("instabox servers", "cloud vm sandbox new create order delete pause wake ssh allowed limit"),
    ],
    health: || super::settings_cloud::health(Provider::Instabox),
    page: |root, c, cx| root.page_cloud(Provider::Instabox, c, cx).into_any_element(),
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
            // A page of its own below the integration's: a server.
            let below = self.cloud_page_name(i.id);
            let deeper = below.is_some();
            let back = button(c, "integrations-back", Some(IconName::ArrowLeft), if deeper { i.label } else { "All integrations" }, Look::Ghost, true)
                .on_click(cx.listener(move |this, _, _, cx| if deeper { this.leave_cloud_page(cx); } else { this.set_page_tab(PAGE, LIST, cx) }));
            // The button's own padding would push its text off the page's left edge.
            let account = Provider::from_id(i.id).filter(|_| !deeper).and_then(|p| self.cloud_account(p, c, cx));
            let path = div().ml(px(-10.0)).min_w_0().flex().items_center().gap(SP_3).text_size(T_MD)
                .child(back)
                .child(div().text_color(c.subtle).child("/"))
                .when(!deeper, |d| d.child(logo(i.logo, 18.0)))
                .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(below.unwrap_or_else(|| i.label.into())));
            let head = div().mt(SP_3).flex().flex_wrap().items_center().justify_between().gap(SP_4).child(path).children(account);
            return div().child(head).child((i.page)(self, c, cx));
        }
        Kind::ALL.into_iter().fold(page_col(), |page, kind| {
            let (title, icon) = kind.title();
            page.child(sect(c, title).lead(Icon::new(icon).size(ICON_SM).text_color(c.muted)).child(self.integration_rows(kind, c, cx)))
        })
    }

    fn integration_rows(&self, kind: Kind, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut list = rows(c);
        for i in INTEGRATIONS.iter().filter(|i| i.kind == kind) {
            let health = (i.health)();
            let id = i.id;
            let open = cx.listener(move |this, _: &ClickEvent, _, cx| this.set_page_tab(PAGE, id, cx));
            let busy = Provider::from_id(id).and_then(|p| super::server_card::read(|all| all.under_way(p, super::machines::now_ms())));
            let ends = |mark: AnyElement, words: Div| div().flex().items_center().gap(SP_4)
                .child(div().flex().items_center().gap(SP_3).text_size(T_SM).text_color(c.muted).child(mark).child(words))
                .child(Icon::new(IconName::ChevronRight).size(ICON_SM).text_color(c.subtle))
                .into_any_element();
            // One thing at the end: what's to be done, what's being done, or how it's doing.
            let right = match health.mark(c) {
                _ if let Some((what, took)) = busy => {
                    // (As wide with every second, so the rest stays where it is.)
                    let time = div().min_w(px(28.0)).flex().justify_end().text_color(c.fg).child(super::server_card::clock(took));
                    ends(crate::ui::code_view::spinner(c.accent, 14.0, SharedString::from(format!("integration-busy-{id}"))).into_any_element(), div().flex().items_center().gap(SP_3).child(what).child(time))
                }
                None => button(c, SharedString::from(format!("integration-setup-{id}")), Some(IconName::Plug), "Connect", Look::Plain, true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // (The row opens it, too.)
                        cx.stop_propagation();
                        this.set_page_tab(PAGE, id, cx);
                    }))
                    .into_any_element(),
                Some((icon, color)) => {
                    let mark = match health {
                        Health::Connecting => crate::ui::code_view::spinner(color, 14.0, SharedString::from(format!("integration-connecting-{id}"))).into_any_element(),
                        _ => Icon::new(icon).size(px(14.0)).text_color(color).into_any_element(),
                    };
                    ends(mark, div().child(health.words()))
                }
            };
            // The whole row opens it; its highlight reaches a little past the text on both sides.
            list = list.child(div().id(SharedString::from(format!("integration-{id}"))).mx(px(-10.0)).px(px(10.0)).rounded(px(9.0)).cursor_pointer()
                .hover(move |d| d.bg(c.hover))
                .on_click(open)
                .child(orow(c, Some(logo(i.logo, 20.0)), i.label, Some(i.about.into())).right(right)));
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::{INTEGRATIONS, Kind, LIST, tab_for_label};

    #[test]
    fn every_integration_is_in_a_section_and_none_is_empty() {
        assert!(INTEGRATIONS.iter().all(|i| Kind::ALL.contains(&i.kind)));
        assert!(Kind::ALL.iter().all(|k| INTEGRATIONS.iter().any(|i| i.kind == *k)));
    }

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
