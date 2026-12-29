//! A cloud provider's servers in Settings: the list, and each server's own page, which shows how its
//! setup goes and what can be done with it afterwards. Ordering (`new_server.rs`) shares the layout:
//! what's to be done on the left, what it costs and brings on the right. Mockup: mockups/cloud-servers.

use super::*;
use crate::theme::{R_SM, SP_5, SP_7, T_MD};
use crate::ui::code_view::spinner;
use crate::ui::kit;
use gpui_kit::component::tooltip::Tooltip;
use super::super::settings_integrations::PAGE;
use super::super::settings_kit::{alpha, empty_with, link_row, row_chevron};
use winfer_core::cloud::setup::Setup;
use winfer_core::version::Channel;

/// The right column, and from which width on there is one.
const SIDE: f32 = 256.0;
const WIDE: f32 = 620.0;
/// Room for how far a setup is, in the list.
const RAIL: f32 = 210.0;
/// Each part of a setup: when it's done, while it's at work, and its icon before that.
pub(super) const STEPS: [(&str, &str, IconName); 5] = [
    ("Order placed", "Ordering the server", IconName::CreditCard),
    ("Server started", "Waiting for the server to start", IconName::Power),
    ("WinferOS put on it", "Putting WinferOS on it", IconName::Download),
    ("Paired with this winfer", "Pairing it with winfer", IconName::Link),
    ("Sign-ins sent", "Sending your sign-ins", IconName::KeyRound),
];

pub(super) fn channel_name(c: Channel) -> &'static str {
    match c {
        Channel::Stable => "Stable",
        Channel::Nebula => "Nebula",
    }
}

/// The page's own title.
pub(super) fn title(c: Colors, text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().text_size(px(19.0)).line_height(px(25.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(text.into())
}

/// A fact after its icon.
pub(super) fn marked(c: Colors, icon: IconName, text: impl Into<SharedString>) -> Div {
    div().flex_shrink_0().flex().items_center().gap(px(5.0)).child(Icon::new(icon).size(px(13.0)).text_color(c.subtle)).child(text.into())
}

/// The name of a field or block, after its icon.
pub(super) fn label(c: Colors, icon: AnyElement, text: impl Into<SharedString>) -> Div {
    div().mb(SP_3).flex().items_center().gap(SP_3).text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg)
        .child(div().size(px(14.0)).flex_shrink_0().flex().items_center().justify_center().child(icon)).child(text.into())
}

pub(super) fn label_icon(c: Colors, icon: IconName) -> AnyElement {
    Icon::new(icon).size(px(14.0)).text_color(c.muted).into_any_element()
}

/// The icon of a part of a server's description ("8 GB").
fn spec_icon(part: &str) -> IconName {
    match part {
        p if p.ends_with("cores") || p == "ARM" => IconName::Cpu,
        p if p.ends_with("disk") => IconName::HardDrive,
        p if p.ends_with("GB") => IconName::MemoryStick,
        // The provider's own name for a size.
        _ => IconName::Server,
    }
}

/// What's to be done, and beside it (or below, when it's narrow) what it costs and brings.
pub(super) fn columns(c: Colors, width: f32, main: Div, side: Div) -> Div {
    if width < WIDE {
        return div().flex().flex_col().gap(px(24.0)).child(main).child(side.pt(px(20.0)).border_t_1().border_color(c.border));
    }
    div().flex().gap(px(36.0)).child(main.flex_1().min_w_0()).child(side.w(px(SIDE)).flex_shrink_0().border_l_1().border_color(c.border).pl(px(28.0)))
}

/// The number the right column starts with, and what goes on small after it.
pub(super) fn large(c: Colors, text: impl Into<SharedString>, after: impl Into<SharedString>) -> Div {
    div().flex().items_baseline().gap(SP_3)
        .child(div().text_size(px(25.0)).line_height(px(30.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(text.into()))
        .child(div().text_size(T_MD).text_color(c.muted).child(after.into()))
}

/// "$40" as the large number.
pub(super) fn price(c: Colors, month: &str) -> Div {
    if server_card::free(month) { large(c, "Free", "") } else { large(c, month.trim_end_matches(".00").to_string(), "a month") }
}

/// A line below the price, its icon above those of [`gets`].
pub(super) fn below_price(c: Colors, icon: IconName, text: impl Into<SharedString>) -> Div {
    div().mt(SP_3).flex().gap(SP_5).text_size(T_SM).text_color(c.muted)
        .child(div().w(px(16.0)).h(px(19.0)).flex_shrink_0().flex().items_center().justify_center().child(label_icon(c, icon))).child(div().flex_1().min_w_0().child(text.into()))
}

/// Who bills it, below the price.
pub(super) fn billed(p: Provider, free: bool) -> String {
    format!("{}.", server_card::bill_text(Some(p), free).replacen("To your", "Billed to your", 1).replacen("Free on", "On", 1))
}

fn gain(c: Colors, icon: AnyElement, what: impl Into<SharedString>, more: impl IntoElement) -> Div {
    div().flex().gap(SP_5).text_size(T_SM)
        .child(div().h(px(19.0)).w(px(16.0)).flex_shrink_0().flex().items_center().justify_center().child(icon))
        .child(div().flex_1().min_w_0().child(div().text_color(c.fg).child(what.into())).child(div().text_color(c.muted).child(more)))
}

/// What a server brings: its system, the sign-ins (None: nobody knows anymore) and when it pauses.
pub(super) fn gets(c: Colors, p: Provider, os: String, from: &str, logins: Option<&[String]>, pauses: Option<&'static str>) -> Div {
    let icon = |i: IconName| Icon::new(i).size(px(15.0)).text_color(c.muted).into_any_element();
    div().flex().flex_col().gap(SP_6)
        .child(gain(c, server_card::os_logo(16.0), os, format!("{from}{}", server_card::made_from(p))))
        .children(logins.map(|names| gain(c, icon(IconName::KeyRound), "Your sign-ins", server_card::sign_ins(c, names, true))))
        // When it does is for those who ask.
        .children(pauses.map(|text| div().flex().items_center().gap(SP_5).text_size(T_SM)
            .child(div().w(px(16.0)).flex_shrink_0().flex().justify_center().child(icon(IconName::Moon)))
            .child(div().flex().items_center().gap(SP_3).text_color(c.fg).child("Pauses by itself")
                .child(div().id("server-pauses").p(px(2.0)).child(Icon::new(IconName::Info).size(px(14.0)).text_color(c.subtle))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text).w(px(270.0)).py(px(5.0)).build(window, cx))))))
}

/// The setup's parts below each other, with what each took.
fn steps(c: Colors, s: &Setup, now: u64) -> Div {
    let failed = match &s.state {
        Stage::Failed { why, .. } => Some(why.clone()),
        _ => None,
    };
    let over = matches!(s.state, Stage::Ready { .. });
    // A server that's there isn't ordered once more.
    let first = s.again as usize;
    let at = s.part().max(first);
    const BULLET: f32 = 24.0;
    div().flex().flex_col().children((first..STEPS.len()).map(|i| {
        let (done, now_at) = (i < at || over, i == at && !over);
        let bullet = div().size(px(BULLET)).flex_shrink_0().rounded_full().flex().items_center().justify_center();
        let bullet = match (done, now_at, &failed) {
            (true, ..) => bullet.bg(c.accent).child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.on_accent)),
            (_, true, Some(_)) => bullet.bg(c.danger).child(Icon::new(IconName::X).size(px(13.0)).text_color(gpui_kit::white())),
            (_, true, None) => bullet.bg(alpha(c.accent, 0.12)).child(spinner(c.accent, 14.0, "server-step")),
            _ => bullet.border_1().border_color(c.border_strong).child(Icon::new(STEPS[i].2).size(px(12.0)).text_color(c.subtle)),
        };
        let line = (i + 1 < STEPS.len()).then(|| div().w(px(1.5)).flex_1().my(SP_1).bg(if done { c.accent } else { c.border_strong }));
        let more = match &failed {
            Some(why) if now_at => Some(why.clone()),
            // What it's doing there, where that says more.
            None if now_at && !s.step.is_empty() && s.step != STEPS[i].1 && s.step != "Starting" => Some(s.step.clone()),
            _ => None,
        };
        div().flex().gap(SP_7).text_size(T_MD)
            .child(div().w(px(BULLET)).flex_shrink_0().flex().flex_col().items_center().child(bullet).children(line))
            .child(div().flex_1().min_w_0().pt(px(2.0)).pb(px(16.0))
                .child(div().font_weight(if now_at { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }).text_color(if done || now_at { c.fg } else { c.subtle }).child(if done { STEPS[i].0 } else { STEPS[i].1 }))
                .children(more.map(|t| div().text_size(T_SM).text_color(c.muted).child(t))))
            .children(s.part_took(i, now).filter(|_| done || now_at).map(|t| div().pt(px(2.0)).text_color(c.muted).child(server_card::clock(t))))
    }))
}

/// How a server is doing, for its page and its row.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum How {
    Making,
    /// Why, and whether there's a server at all.
    Failed(String, bool),
    Paused,
    Off,
    Ready,
    Waking,
    Deleting,
}

impl How {
    fn words(&self) -> &'static str {
        match self {
            How::Making => "Being set up",
            How::Failed(..) => "Not ready",
            How::Paused => "Paused",
            How::Off => "Off",
            How::Ready => "Ready",
            How::Waking => "Waking up…",
            How::Deleting => "Deleting…",
        }
    }

    fn color(&self, c: Colors) -> Hsla {
        match self {
            How::Failed(..) => c.danger,
            How::Ready => c.success,
            _ => c.muted,
        }
    }

    fn icon(&self, c: Colors, size: f32, id: SharedString) -> AnyElement {
        let icon = match self {
            How::Making | How::Waking | How::Deleting => return spinner(if *self == How::Deleting { c.muted } else { c.accent }, size, id).into_any_element(),
            How::Failed(..) => IconName::CircleX,
            How::Ready => IconName::CircleCheck,
            How::Paused => IconName::CirclePause,
            How::Off => IconName::Power,
        };
        Icon::new(icon).size(px(size)).text_color(self.color(c)).into_any_element()
    }
}

/// A server as it's shown, from what the provider and its setup say: one of them may know nothing yet.
pub(super) struct Shown {
    p: Provider,
    name: String,
    pub(super) server: Option<Server>,
    pub(super) setup: Option<Setup>,
    pub(super) how: How,
}

/// Whether a setup, of the paired machine `of` or one this winfer made, is about the server of that name
/// there is now: once a linked one is unpaired or gone, what was done to it says nothing anymore.
fn is_about(of: Option<&str>, server: Option<&Server>, linked: Option<&str>) -> bool {
    of == server.map_or(linked, |s| s.linked.as_deref())
}

impl Shown {
    pub(super) fn words(&self) -> &'static str {
        match self.how {
            How::Making if self.setup.as_ref().is_some_and(|s| s.update) => "Being updated",
            _ => self.how.words(),
        }
    }

    /// Where it is, if that says anything, and its "4 cores · 8 GB · 160 GB disk".
    pub(super) fn place_and_size(&self) -> (Option<String>, String) {
        let setup = self.setup.as_ref();
        let size = self.server.as_ref().map(|s| s.size.clone()).filter(|s| s.contains(' ')).or(setup.map(|s| s.size.clone()).filter(|s| !s.is_empty())).or(self.server.as_ref().map(|s| s.size.clone()));
        let place = self.server.as_ref().map(|s| s.place.clone()).or(setup.map(|s| s.place.clone())).filter(|_| self.p != Provider::Instabox);
        (place.filter(|p| !p.is_empty()), size.unwrap_or_default())
    }

    /// The same, each after its icon.
    fn spec(&self, c: Colors) -> Div {
        let (place, size) = self.place_and_size();
        div().flex().flex_wrap().items_center().gap_x(SP_7)
            .children(place.map(|p| marked(c, IconName::MapPin, p)))
            .children(size.split(" · ").filter(|p| !p.is_empty()).map(|p| marked(c, spec_icon(p), p.to_string())))
    }

    /// "$40.00", "free" or nothing.
    pub(super) fn price(&self) -> String {
        let listed = self.server.as_ref().and_then(|s| s.price.split(" a month").next()).filter(|p| !p.is_empty());
        listed.map(str::to_string).or(self.setup.as_ref().map(|s| s.price.clone())).unwrap_or_default()
    }

    pub(super) fn ready(&self) -> bool {
        !matches!(self.how, How::Making | How::Failed(..))
    }

    pub(super) fn linked(&self) -> bool {
        self.server.as_ref().is_some_and(|s| s.linked.is_some())
    }

    /// Something about its last setup that needs the user, and the setup whose sign-ins can be sent again.
    pub(super) fn trouble(&self) -> Option<(String, Option<String>)> {
        let setup = self.setup.as_ref()?;
        match &setup.state {
            Stage::Ready { trouble: Some(Trouble::Unpaired(why)) } => Some((format!("It isn't paired with this winfer. {why} “Update” tries again."), None)),
            Stage::Ready { trouble: Some(Trouble::Logins(why)) } => Some((format!("Not all sign-ins arrived. {why}"), Some(setup.id.clone()))),
            Stage::Failed { why, .. } => Some((format!("The update failed. {why}"), None)),
            _ => None,
        }
    }

    /// Only the winfer that made it can log in there.
    pub(super) fn ssh(&self) -> Option<String> {
        let made = self.server.as_ref().filter(|s| s.linked.is_none()).and_then(|s| s.ip.as_deref()).map(|ip| cloud::get().ssh_command(ip));
        made.or(self.setup.as_ref().and_then(|s| s.ssh.clone())).filter(|s| !s.is_empty())
    }

    /// What a setup that failed left behind.
    pub(super) fn left(&self) -> &'static str {
        match &self.how {
            How::Failed(_, false) => "Nothing was ordered.",
            _ if server_card::free(&self.price()) => "The server is there. Setting it up again goes on where it stopped.",
            _ => "The server is there and costs money until you delete it. Setting it up again goes on where it stopped.",
        }
    }

    pub(super) fn pauses(&self) -> bool {
        self.setup.as_ref().is_some_and(|s| s.pauses) || self.p == Provider::Instabox && server_card::free(&self.price())
    }
}

/// How long a setup usually takes.
pub(super) fn usually(p: Provider) -> &'static str {
    if p == Provider::Instabox { "a minute and a half" } else { "3 minutes" }
}

/// Which servers a provider's page lists, and when they cost money.
pub(super) fn list_hint(p: Provider) -> &'static str {
    match p {
        Provider::Instabox => "The ones winfer made, and paired machines from this account. A paused one costs next to nothing, and is offline until you wake it.",
        _ => "The ones winfer made, and paired machines from this account. They cost money until you delete them, also when they're off.",
    }
}

/// Why a server that this winfer didn't make is listed.
pub(super) fn linked_text(p: Provider) -> String {
    format!("It's here because it's paired with this winfer and in your {} account. This winfer didn't make it. Unpaired, it leaves this list.", p.name())
}

pub(super) fn update_text(linked: bool) -> &'static str {
    if linked { "Brings the newest winfer, WinferOS and agents, and sends your sign-ins. Work there stays." } else { "Brings the newest WinferOS and sends your sign-ins again. Work there stays." }
}

impl Root {
    pub(super) fn settings_width(&self) -> f32 {
        self.settings.as_ref().map_or(816.0, |u| u.content_w)
    }

    /// How much of a settings page is on screen.
    fn settings_height(&self) -> f32 {
        self.settings.as_ref().map_or(0.0, |u| u.page_scroll.bounds().size.height.as_f32())
    }

    pub(super) fn show_server(&mut self, p: Provider, name: &str, cx: &mut Context<Self>) {
        self.cloud.new = None;
        self.cloud.shown = Some((p, name.to_string()));
        self.scroll_settings_top();
        cx.notify();
    }

    /// The page open below that of the integration `id`, for the path above it.
    pub(in crate::ui) fn cloud_page_name(&self, id: &str) -> Option<String> {
        if self.cloud.new.as_ref().is_some_and(|d| d.provider().id() == id) {
            return Some("New server".into());
        }
        self.cloud.shown.as_ref().filter(|s| s.0.id() == id).map(|s| s.1.clone())
    }

    /// Back to the list: the path's button, "Cancel", or Escape, which closes an open menu first. True if
    /// there was something to close.
    pub(in crate::ui) fn leave_cloud_page(&mut self, cx: &mut Context<Self>) -> bool {
        let open = {
            let s = self.state.read(cx);
            s.settings_open && s.settings_page == PAGE
        };
        if !open || self.cloud_page_name(self.page_tab(PAGE, "")).is_none() {
            return false;
        }
        if !self.close_select(new_server::PLACE_MENU) {
            (self.cloud.new, self.cloud.shown) = (None, None);
            self.scroll_settings_top();
        }
        cx.notify();
        true
    }

    /// Its page is what the user sees.
    pub(super) fn server_on_screen(&self, name: &str, cx: &App) -> bool {
        let s = self.state.read(cx);
        self.cloud.shown.as_ref().is_some_and(|(p, n)| n == name && s.settings_open && s.settings_page == PAGE && self.page_tab(PAGE, "") == p.id())
    }

    pub(super) fn open_on_server(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.server_peer(name) {
            Some(peer) => self.open_remote_folder(&peer, FolderFor::Workspace, window, cx),
            None => self.toast_err("Can't open a workspace there", format!("{name} isn't connected right now."), cx),
        }
    }

    /// The paired machine that server is, if it's connected now.
    pub(super) fn server_peer(&self, name: &str) -> Option<String> {
        let linked = cloud::get().linked_peer(name);
        winfer_core::connect::get().and_then(|c| c.peers().into_iter().find(|p| linked.as_ref().map_or(p.name == name, |l| p.peer_id == *l) && c.is_up(&p.peer_id))).map(|p| p.peer_id)
    }

    /// Names on a provider's page: the servers there, then those ordered just now, which it doesn't list yet.
    pub(super) fn listed(&mut self, p: Provider) -> Vec<String> {
        let mut names: Vec<String> = self.cloud.shop(p).servers.iter().flatten().flatten().map(|s| s.name.clone()).collect();
        let coming: Vec<String> = self.cloud.now.iter().map(|n| n.0.clone()).filter(|n| !names.contains(n) && server_card::read(|all| all.of_server(n).is_some_and(|s| s.provider() == Some(p)))).collect();
        names.extend(coming);
        names
    }

    /// Whether the provider can be disconnected now. (A key that no longer works can always go.)
    pub(super) fn can_leave(&mut self, p: Provider) -> bool {
        let busy = !self.cloud.now.is_empty() || self.cloud.asking || !self.cloud.deleting.is_empty();
        !busy && !matches!(&self.cloud.shop(p).servers, Some(Ok(all)) if all.iter().any(|s| s.linked.is_none()))
    }

    pub(super) fn shown_server(&mut self, p: Provider, name: &str) -> Shown {
        let server = self.cloud.shop(p).servers.iter().flatten().flatten().find(|s| s.name == name).cloned();
        let setup = server_card::read(|all| all.of_server(name).cloned()).filter(|s| is_about(s.peer.as_deref(), server.as_ref(), cloud::get().linked_peer(name).as_deref())).filter(|s| s.provider() == Some(p) && matches!(s.state, Stage::Running | Stage::Ready { .. } | Stage::Failed { .. }));
        let how = match (&server, setup.as_ref().map(|s| &s.state)) {
            _ if self.cloud.making(name) => How::Making,
            _ if self.cloud.deleting.iter().any(|d| d == name) => How::Deleting,
            _ if self.cloud.waking.iter().any(|w| w == name) => How::Waking,
            (Some(s), _) if s.ready && !s.running => if p == Provider::Instabox { How::Paused } else { How::Off },
            (Some(s), _) if s.ready => How::Ready,
            (_, Some(Stage::Failed { why, there })) => How::Failed(why.clone(), *there || server.is_some()),
            (Some(_), _) => How::Failed("Its setup didn't finish.".into(), true),
            (None, _) => How::Ready,
        };
        Shown { p, name: name.to_string(), server, setup, how }
    }

    // ---- the list ----

    /// The provider's account, at the right of the page's head: how many servers it may have, a look for
    /// news, and the way out. None until it's connected.
    pub(in crate::ui) fn cloud_account(&mut self, p: Provider, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        if !cloud::get().connected(p) && !self.cloud.is_demo() {
            return None;
        }
        let limit = cloud::get().limit(p);
        let set = |n: u32| move |this: &mut Self, cx: &mut Context<Self>| {
            if let Err(e) = cloud::get().set_limit(p, n) {
                this.toast_err("Couldn't save that", e, cx);
            }
        };
        let stepper = self.stepper("cloud-limit", limit.to_string(), c, cx, (limit > 1).then(|| set(limit - 1)), (limit < MOST).then(|| set(limit + 1)));
        let allowed = div().id("cloud-allowed").flex().items_center().gap(SP_4).text_size(T_SM).text_color(c.muted)
            .tooltip(move |window, cx| Tooltip::new(format!("How many servers there may be at {}, for you and your agents", p.name())).build(window, cx))
            .child(marked(c, IconName::Server, "Servers allowed")).child(stepper);
        let refreshing = self.cloud.shop(p).loading;
        let refresh = kit::icon_button(c, "cloud-refresh", false).child(Icon::new(IconName::RefreshCw).size(px(14.0))).when(refreshing, |d| d.opacity(0.4))
            .tooltip(|window, cx| Tooltip::new("Refresh").build(window, cx))
            .when(!refreshing, |d| d.on_click(cx.listener(move |this, _, _, cx| this.load_cloud(p, cx))));
        let free = self.can_leave(p);
        let leave = button(c, "cloud-disconnect", Some(IconName::Unplug), "Disconnect", Look::Ghost, free)
            .tooltip(move |window, cx| Tooltip::new(if free { "Removes the API key from this machine's keychain" } else { "You can disconnect once the servers winfer made are gone" }).build(window, cx))
            .when(free, |d| d.on_click(cx.listener(move |this, _, _, cx| this.disconnect_cloud(p, |_| {}, cx))));
        Some(div().flex_shrink_0().flex().items_center().gap(SP_3).child(allowed).child(div().ml(SP_3).w(px(1.0)).h(px(16.0)).bg(c.border_strong)).child(refresh).child(leave))
    }

    pub(super) fn cloud_shop(&mut self, page: Div, p: Provider, c: Colors, cx: &mut Context<Self>) -> Div {
        let new = |id: &'static str, cx: &mut Context<Self>| button(c, id, Some(IconName::Plus), "New server", Look::Primary, true).on_click(cx.listener(move |this, _, window, cx| this.open_new_server(p, window, cx)));
        let got = self.cloud.shop(p).servers.clone();
        let names = self.listed(p);
        let empty = names.is_empty() && matches!(got, Some(Ok(_)));
        let servers = match got {
            Some(Err(e)) => banner(c.danger, IconName::CircleX, e).into_any_element(),
            None if names.is_empty() => loading(c, "Asking for your servers…").into_any_element(),
            // In the middle of what the page has left below its heads.
            _ if names.is_empty() => empty_with(c, server_card::provider_logo(p, 36.0), Some("No servers yet".into()), format!("Order one here, or ask an agent: “Order a server at {}”. You see the price first either way.", p.name()), Some(new("cloud-new-first", cx).into_any_element()))
                .min_h(px((self.settings_height() - 290.0).max(240.0))).into_any_element(),
            _ => {
                let wide = self.settings_width() >= WIDE;
                names.iter().fold(rows(c), |list, name| {
                    let s = self.shown_server(p, name);
                    list.child(self.server_row(&s, wide, c, cx))
                }).into_any_element()
            }
        };
        // An empty page has the button in its middle.
        let actions = div().when(!empty, |d| d.child(new("cloud-new", cx)));
        // The image that new servers start from, at Vultr.
        let image = self.cloud.shop(p).image.clone().map(|state| div().mt(SP_7).flex().gap(SP_4).text_size(T_SM).text_color(c.muted)
            .child(div().h(px(19.0)).flex().items_center().child(label_icon(c, IconName::HardDrive)))
            .child(div().flex_1().min_w_0().child(format!("WinferOS image: {state} New servers start from it. It's a snapshot in your account, for about a cent a month."))));
        page.child(sect(c, &format!("{} servers", p.name())).hint(list_hint(p)).right(actions).child(servers)).children(image)
    }

    fn server_row(&self, s: &Shown, wide: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let state = match (&s.how, &s.setup) {
            (How::Making, Some(setup)) => div()
                .when(wide, |d| d.child(server_card::rail(c, setup, RAIL, None)).child(div().mt(SP_3).truncate().text_size(T_SM).text_color(c.muted).child(setup.step.clone())))
                .when(!wide, |d| d.text_size(T_SM).text_color(c.muted).child(s.words())),
            (how, _) => div().text_size(T_SM).text_color(if matches!(how, How::Failed(..)) { c.danger } else { c.muted }).child(how.words()),
        };
        let right = match (&s.how, &s.setup) {
            (How::Making, Some(setup)) => server_card::clock(setup.took(now_ms())),
            // Nobody told what a linked one costs.
            _ if s.price().is_empty() => String::new(),
            _ => server_card::a_month(s.price().trim_end_matches(".00")),
        };
        let (p, name) = (s.p, s.name.clone());
        let row = orow(c, Some(s.how.icon(c, 16.0, format!("server-how-{name}").into())), s.name.clone(), None)
            .sub_el(s.spec(c))
            .right(state.when(wide, |d| d.w(px(RAIL))))
            .right(div().w(px(92.0)).flex().justify_end().text_size(T_SM).text_color(c.fg).child(right))
            .right(row_chevron(c));
        link_row(c, SharedString::from(format!("cloud-server-{name}")), row).on_click(cx.listener(move |this, _, _, cx| this.show_server(p, &name, cx))).into_any_element()
    }

    // ---- one server ----

    pub(super) fn server_page(&mut self, page: Div, p: Provider, name: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.shown_server(p, name);
        if s.server.is_none() && s.setup.is_none() {
            let text = format!("There's no server named {name} at {} anymore.", p.name());
            return page.pt(px(28.0)).child(if self.cloud.shop(p).loading { loading(c, "Asking for your servers…").into_any_element() } else { empty_with(c, server_card::provider_logo(p, 30.0), None, text, None).into_any_element() });
        }
        let now = now_ms();
        let idle = !matches!(s.how, How::Making | How::Waking | How::Deleting);
        let again = |id: &'static str, label: &'static str, look: Look, cx: &mut Context<Self>| {
            let name = name.to_string();
            button(c, id, Some(IconName::RotateCw), label, look, idle).when(idle, |d| d.on_click(cx.listener(move |this, _, window, cx| this.ask_server(p, Want::Again(name.clone()), By::User, window, cx))))
        };
        let delete = |cx: &mut Context<Self>| {
            let name = name.to_string();
            button(c, "server-delete", Some(IconName::Trash), "Delete server", Look::Danger, idle).when(idle, |d| d.on_click(cx.listener(move |this, _, window, cx| this.ask_delete_server(p, name.clone(), By::User, window, cx))))
        };
        let linked = s.linked();
        let act = match &s.how {
            How::Ready => {
                let name = name.to_string();
                Some(button(c, "server-open", Some(IconName::FolderOpen), "Open workspace", Look::Primary, true).on_click(cx.listener(move |this, _, window, cx| this.open_on_server(&name, window, cx))))
            }
            How::Paused => {
                let name = name.to_string();
                Some(button(c, "server-wake", Some(IconName::Sun), "Wake up", Look::Primary, true).on_click(cx.listener(move |this, _, _, cx| this.wake_server(p, name.clone(), By::User, cx))))
            }
            How::Failed(_, true) => Some(again("server-again", "Set up again", Look::Primary, cx)),
            How::Failed(_, false) => Some(button(c, "server-reorder", Some(IconName::RotateCw), "Try again", Look::Primary, true).on_click(cx.listener(move |this, _, window, cx| this.open_new_server(p, window, cx)))),
            _ => None,
        };
        let head = div().flex().items_center().gap(px(16.0)).mb(px(24.0))
            .child(div().flex_1().min_w_0().child(div().flex().items_center().gap(SP_5).child(server_card::provider_logo(p, 20.0)).child(title(c, name.to_string())))
                .child(div().mt(SP_3).flex().flex_wrap().items_center().gap_x(SP_7).text_size(T_SM).text_color(c.muted)
                    .child(div().flex_shrink_0().flex().items_center().gap(px(5.0)).text_color(s.how.color(c)).child(s.how.icon(c, 14.0, "server-how".into())).child(s.words()))
                    .child(s.spec(c))))
            .children(act);
        let main = if s.ready() { self.server_settings(&s, again("server-again", "Update", Look::Plain, cx).into_any_element(), delete(cx).into_any_element(), c, cx) } else {
            let there = matches!(s.how, How::Failed(_, true));
            let note = match &s.how {
                How::Making => format!("Usually ready after {}. You can leave this page, winfer tells you when it's done.", usually(p)),
                _ => s.left().into(),
            };
            let note = div().text_size(T_SM).text_color(c.muted).child(note);
            match &s.setup {
                Some(setup) => div().child(steps(c, setup, now)).child(div().pl(px(38.0)).child(note).when(there, |d| d.child(div().flex().mt(SP_5).ml(px(-10.0)).child(delete(cx))))),
                None => div().child(div().text_size(T_MD).text_color(c.fg).child("Its setup didn't finish.")).child(note.mt(SP_1)).when(there, |d| d.child(div().flex().mt(SP_5).ml(px(-10.0)).child(delete(cx)))),
            }
        };
        let (price_text, free) = (s.price(), server_card::free(&s.price()));
        let small = |icon: IconName, text: String| below_price(c, icon, text);
        let cost = match &s.setup {
            Some(setup) if !s.ready() => div().child(large(c, server_card::clock(setup.took(now)), "")).child(small(IconName::CreditCard, match (&s.how, free) {
                (How::Failed(_, false), _) => "until it stopped".into(),
                (_, true) => server_card::bill_text(Some(p), true),
                _ if price_text.is_empty() => format!("billed by {}", p.name()),
                _ => server_card::a_month(price_text.trim_end_matches(".00")),
            })),
            // Older ones have no price written down.
            _ if price_text.is_empty() => div(),
            setup => {
                let took = setup.as_ref().filter(|s| matches!(s.state, Stage::Ready { .. })).map(|s| small(IconName::Timer, format!("Set up in {}", server_card::clock(s.took(now)))));
                div().child(price(c, &price_text)).child(small(IconName::CreditCard, billed(p, free))).children(took)
            }
        };
        let channel = s.server.as_ref().map(|s| s.channel);
        let os = match (&s.setup, s.ready()) {
            (Some(Setup { os: Some(v), .. }), false) => format!("WinferOS {v}"),
            _ => "WinferOS".into(),
        };
        let from = channel.map(|c| format!("{} channel, ", channel_name(c))).unwrap_or_default();
        let pauses = s.pauses();
        if linked {
            // What another winfer put on it and what it costs, nobody told this one.
            let side = div().child(cost.mb(px(20.0))).child(note(c, IconName::Link, linked_text(p)));
            return page.pt(px(34.0)).child(head).child(columns(c, self.settings_width(), main, side));
        }
        let side = div().child(cost.mb(px(20.0))).child(gets(c, p, os, &from, s.setup.as_ref().map(|s| s.logins.as_slice()), pauses.then(|| server_card::pausing(free))));
        page.pt(px(34.0)).child(head).child(columns(c, self.settings_width(), main, side))
    }

    /// The left side for a server that's ready.
    fn server_settings(&mut self, s: &Shown, again: AnyElement, delete: AnyElement, c: Colors, cx: &mut Context<Self>) -> Div {
        let trouble = s.trouble().map(|(text, resend)| {
            let resend = resend.map(|id| button(c, "server-logins", Some(IconName::Send), "Send again", Look::Plain, true).on_click(cx.listener(move |this, _, _, cx| this.send_logins_again(id.clone(), cx))));
            div().mb(px(20.0)).child(banner(c.warning, IconName::TriangleAlert, text).items_center().children(resend))
        });
        let ssh = s.ssh().map(|command| {
            let copied = command.clone();
            div().mb(px(22.0)).child(label(c, label_icon(c, IconName::SquareTerminal), "Connect in a terminal"))
                .child(div().h(px(36.0)).flex().items_center().gap(SP_4).pl(SP_5).pr(SP_2).rounded(R_SM).border_1().border_color(c.border).bg(alpha(c.fg, 0.02))
                    .child(div().flex_1().min_w_0().truncate().font_family(crate::fonts::mono(cx)).text_size(T_SM).text_color(c.fg).child(command))
                    .child(button(c, "server-ssh", Some(IconName::Copy), "Copy", Look::Ghost, true).on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        this.toast("SSH command copied", cx);
                    }))))
        });
        div().children(trouble).children(ssh).child(rows(c)
            .child(srow(c, "Update").icon(IconName::RefreshCw).desc(update_text(s.linked())).control(again))
            .child(srow(c, "Delete").icon(IconName::Trash).desc("With everything on it. Work that wasn't pushed is lost.").control(delete)))
    }

    /// Development aid (`WINFER_NATIVE_LAYER=cloud:instabox:setup`; also `list`, `empty`, `failed`, `ready`,
    /// `paused`, `linked`, `linked-off`): made-up servers on the provider's page.
    #[cfg(debug_assertions)]
    pub(in crate::ui) fn cloud_demo(&mut self, p: Provider, how: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.new_server_from_anywhere(p, window, cx);
        self.cloud.demo = true;
        let free = p == Provider::Instabox;
        let price = match p {
            Provider::Hetzner => "€6.53 a month (€0.0089 an hour)",
            Provider::Vultr => "$40.00 a month ($0.0550 an hour, plus tax)",
            Provider::Instabox => "free",
        };
        let place = if free { "" } else { "Frankfurt" };
        let server = |name: &str, running: bool, ready: bool| Server { provider: p, id: name.into(), name: name.into(), ip: Some("203.0.113.7".into()), running, size: "4 cores · 8 GB · 160 GB disk".into(), place: place.into(), price: price.into(), ready, channel: Channel::Nebula, linked: None };
        let shop = self.cloud.shop(p);
        (shop.asked, shop.loading) = (Some(Instant::now()), false);
        shop.servers = Some(Ok(match how {
            "empty" => Vec::new(),
            "linked" | "linked-off" => vec![Server { linked: Some("made-up".into()), price: String::new(), size: "cx22".into(), place: "fsn1".into(), ..server("agents", how == "linked", true) }],
            "ready" | "paused" => vec![server("agents", how == "ready", true)],
            _ => vec![server("agents", true, false), server("nightly", !free, true)],
        }));
        if how.starts_with("linked") {
            self.cloud.shown = Some((p, "agents".into()));
        } else if how != "empty" {
            let now = now_ms();
            let facts = Facts { place: place.into(), size: "4 cores · 8 GB · 160 GB disk".into(), price: if free { "$0.00".into() } else { price.split(' ').next().unwrap_or_default().into() }, taxed: false, os: Some("2.1-5".into()), pauses: free };
            let logins = vec!["Codex: Default".to_string(), "Claude: Personal".into(), "Claude: Work".into(), "Git: github.com as ann".into()];
            server_card::change(|all| {
                let id = all.add(p, "agents", facts, logins, false, None, now);
                all.start(&id, now - 31_000);
                all.step(&id, "Waiting for the server to start", now - 28_000);
                all.step(&id, "Downloading WinferOS", now - 18_000);
                match how {
                    "failed" => all.failed(&id, "The download of WinferOS stopped: connection reset.", now),
                    "ready" | "paused" => all.ready(&id, String::new(), None, now),
                    _ => {}
                }
            });
            if matches!(how, "setup" | "list" | "busy") {
                self.cloud.now.push(("agents".into(), "Downloading WinferOS".into(), Instant::now()));
                self.keep_time(cx);
            }
            if how == "busy" {
                // All integrations, with this one at work.
                self.set_page_tab(super::super::settings_integrations::PAGE, "list", cx);
            } else if how != "list" {
                self.cloud.shown = Some((p, "agents".into()));
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Channel, Provider, Server, is_about};

    #[test]
    fn a_setup_goes_with_its_server() {
        let server = |linked: Option<&str>| Server { provider: Provider::Hetzner, id: "1".into(), name: "a".into(), ip: None, running: true, size: String::new(), place: String::new(), price: String::new(), ready: true, channel: Channel::Nebula, linked: linked.map(str::to_string) };
        // One of ours, also while the provider doesn't list it yet.
        assert!(is_about(None, Some(&server(None)), None) && is_about(None, None, None));
        // A linked one, until it's unpaired.
        assert!(is_about(Some("p"), Some(&server(Some("p"))), Some("p")) && is_about(Some("p"), None, Some("p")));
        assert!(!is_about(Some("p"), None, None));
        // Another server has the name now.
        assert!(!is_about(None, Some(&server(Some("p"))), Some("p")) && !is_about(Some("p"), Some(&server(None)), None));
    }
}
