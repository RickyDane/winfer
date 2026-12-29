//! "New server" on the cloud providers' pages in Settings: the user picks a name, a location, a size
//! and which WinferOS, sees what it costs and which sign-ins it gets, and orders it. The order button is the
//! agreement that agents have to ask for, so nothing else asks again. The server's own page
//! (`server_page.rs`) follows.

use super::*;
use super::server_page::{below_price, billed, channel_name, columns, gets, label, label_icon, marked, price as large_price, title};
use crate::theme::{SP_5, T_MD};
use crate::ui::kit;
use super::super::settings_integrations::PAGE;
use super::super::settings_kit::{radio, seg_item, seg_track, switch};
use winfer_core::cloud::api::{Place, Price, Size};
use winfer_core::cloud::{System, usual_system};
use winfer_core::version::Channel;

pub(super) const PLACE_MENU: &str = "new-server-place";
/// So many sizes are shown at first.
const FEW: usize = 3;

/// What the provider has, and what of it is chosen.
pub(super) struct Choice {
    pub(super) offers: Offers,
    pub(super) size: String,
    pub(super) place: String,
    /// Each channel's WinferOS.
    pub(super) systems: [System; 2],
}

pub(super) struct NewServer {
    p: Provider,
    /// Tells answers for this page from those for one that was closed.
    serial: u64,
    name: Entity<InputState>,
    /// None: still asking.
    choice: Option<Result<Choice, String>>,
    /// The size and location chosen when it was last asked.
    before: Option<(String, String)>,
    /// Pause it when it's idle, where that can be chosen.
    pause: bool,
    /// The channel that was picked.
    channel: Option<Channel>,
    /// All sizes are shown.
    all: bool,
    logins: Option<Logins>,
    /// Why it can't be ordered (like this).
    problem: Option<String>,
    /// The provider is asked once more before the order.
    ordering: bool,
}

impl NewServer {
    pub(super) fn provider(&self) -> Provider {
        self.p
    }
}

/// The WinferOS it gets: from the channel that was picked, else the usual one.
fn system(all: &[System], picked: Option<Channel>) -> Option<&System> {
    all.iter().find(|s| Some(s.channel) == picked && !s.no_image).or_else(|| usual_system(all))
}

/// The sizes to begin with: the cheapest with room for agents, and the chosen one.
fn few<'a>(there: &[(&'a Size, &'a Price)], chosen: &str) -> Vec<(&'a Size, &'a Price)> {
    let mut out: Vec<_> = there.iter().filter(|(s, _)| s.memory_gb >= 4).take(FEW).copied().collect();
    if out.is_empty() {
        out = there.iter().take(FEW).copied().collect();
    }
    if let Some(at) = there.iter().find(|(s, _)| s.id == chosen)
        && !out.iter().any(|(s, _)| s.id == chosen)
    {
        out.push(*at);
    }
    out
}

/// What's chosen, or the nearest there is: a size that can't be had at the place gives way to the
/// cheapest one there with room for agents.
fn choice(o: &Offers, size: Option<&str>, place: Option<&str>) -> Option<(String, String)> {
    let any = || o.sizes.iter().flat_map(|s| &s.prices).min_by(|a, b| a.monthly.total_cmp(&b.monthly));
    let place = match place.filter(|l| o.places.iter().any(|x| x.id == *l)) {
        Some(l) => l.to_string(),
        None => o.usual().map(|u| u.1).or_else(any)?.place.clone(),
    };
    let there: Vec<(&Size, &Price)> = o.sizes.iter().filter_map(|s| Some((s, s.price(&place)?))).collect();
    let picked = size.and_then(|id| there.iter().find(|(s, _)| s.id == id));
    let cheapest = |least: u64| there.iter().filter(|(s, _)| s.memory_gb >= least).min_by(|a, b| a.1.monthly.total_cmp(&b.1.monthly));
    let (size, _) = picked.or_else(|| cheapest(4)).or_else(|| cheapest(0))?;
    Some((size.id.clone(), place))
}

/// "agents", or with the first number that's free.
fn free_name(taken: &[String]) -> String {
    let free = |n: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    std::iter::once("agents".to_string()).chain((2..).map(|i| format!("agents-{i}"))).find(free).unwrap_or_default()
}

/// Slow: asks the provider. The offers, a name that's free, and what's in the way of any order.
pub(super) fn look_up(p: Provider, before: Option<(String, String)>) -> Result<(Choice, String, Option<String>), String> {
    // Meanwhile, as it's asked elsewhere.
    let systems = std::thread::spawn(cloud::get().systems(p));
    let offers = cloud::get().offers(p)?;
    let mut taken: Vec<String> = cloud::get().all_servers()?.into_iter().map(|s| s.name).collect();
    taken.extend(winfer_core::connect::get().into_iter().flat_map(|c| c.peers()).map(|m| m.name));
    let name = free_name(&taken);
    let (size, place) = choice(&offers, before.as_ref().map(|b| b.0.as_str()), before.as_ref().map(|b| b.1.as_str())).ok_or(format!("{} has no servers to offer right now.", p.name()))?;
    let problem = cloud::get().quote_facts(p, &name, Wish { size: Some(&size), place: Some(&place), ..Wish::default() }).err();
    let systems = systems.join().map_err(|_| "winfer couldn't look WinferOS up.")?;
    Ok((Choice { offers, size, place, systems }, name, problem))
}

impl Root {
    /// Settings → Integrations → the provider → New server.
    pub(in crate::ui) fn new_server_from_anywhere(&mut self, p: Provider, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_page(PAGE, window, cx);
        self.settings_ui(window, cx);
        self.set_page_tab(PAGE, p.id(), cx);
        if cloud::get().connected(p) {
            self.open_new_server(p, window, cx);
        }
    }

    pub(super) fn open_new_server(&mut self, p: Provider, window: &mut Window, cx: &mut Context<Self>) {
        self.show_new_server(p, window, cx);
        self.load_new_server(window, cx);
    }

    fn show_new_server(&mut self, p: Provider, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        cx.subscribe(&name, |this, _, event: &InputEvent, cx| {
            if let (InputEvent::Change, Some(d)) = (event, this.cloud.new.as_mut()) {
                d.problem = None;
            }
            cx.notify();
        })
        .detach();
        name.read(cx).focus_handle(cx).focus(window, cx);
        self.cloud.opened += 1;
        self.cloud.shown = None;
        self.scroll_settings_top();
        self.cloud.new = Some(NewServer { p, serial: self.cloud.opened, name, choice: None, before: None, pause: false, channel: None, all: false, logins: None, problem: None, ordering: false });
        cx.notify();
    }

    /// The page, if it's still the one of that number.
    fn new_server(&mut self, serial: u64) -> Option<&mut NewServer> {
        self.cloud.new.as_mut().filter(|d| d.serial == serial)
    }

    fn load_new_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repos = self.git_repos(cx);
        let Some(d) = self.cloud.new.as_mut() else { return };
        d.problem = None;
        if let Some(Ok(at)) = d.choice.take() {
            d.before = Some((at.size, at.place));
        }
        let (p, serial, before) = (d.p, d.serial, d.before.clone());
        let need_logins = d.logins.is_none();
        cx.notify();
        if need_logins {
            cx.spawn(async move |this, cx| {
                let logins = crate::backend::background(move || Logins::find(&repos)).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(d) = this.new_server(serial) {
                        d.logins = Some(logins.unwrap_or_default());
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.spawn_in(window, async move |this, cx| {
            let got = crate::backend::background(move || look_up(p, before)).await.unwrap_or_else(|_| Err("winfer couldn't look that up.".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(d) = this.new_server(serial) else { return };
                cx.notify();
                match got {
                    Ok((choice, name, problem)) => {
                        // What the user typed meanwhile stays.
                        if d.name.read(cx).value().is_empty() {
                            d.name.update(cx, |i, cx| i.set_value(name, window, cx));
                        }
                        d.problem = problem.or(d.problem.take());
                        d.choice = Some(Ok(choice));
                    }
                    Err(e) => d.choice = Some(Err(e)),
                }
            });
        })
        .detach();
    }

    fn pick_server(&mut self, size: Option<&str>, place: Option<&str>, cx: &mut Context<Self>) {
        let Some(NewServer { choice: Some(Ok(at)), problem, ordering: false, .. }) = self.cloud.new.as_mut() else { return };
        let (size, place) = (size.unwrap_or(&at.size).to_string(), place.unwrap_or(&at.place).to_string());
        if let Some(found) = choice(&at.offers, Some(&size), Some(&place)) {
            (at.size, at.place) = found;
            *problem = None;
        }
        cx.notify();
    }

    /// The user has seen the price and the sign-ins, and clicked. The provider is asked once more, as
    /// the page may have been open for long.
    fn order_new_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.cloud.new.as_mut() else { return };
        let Some(Ok(at)) = d.choice.as_ref().filter(|_| d.logins.is_some() && !d.ordering) else { return };
        let Ok((_, _, seen)) = at.offers.find(&at.size, &at.place) else { return };
        let (p, serial, size, place, seen, pause) = (d.p, d.serial, at.size.clone(), at.place.clone(), seen.monthly, d.pause);
        let channel = system(&at.systems, d.channel).map(|s| s.channel);
        let name = d.name.read(cx).value().to_string();
        d.ordering = true;
        d.problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let quote = crate::backend::background(move || cloud::get().quote_facts(p, &name, Wish { size: Some(&size), place: Some(&place), pause, channel }))
                .await
                .unwrap_or_else(|_| Err("winfer couldn't look that up.".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                // Closed meanwhile: nothing is ordered.
                let Some(d) = this.new_server(serial) else { return };
                d.ordering = false;
                cx.notify();
                let (order, _, facts) = match quote {
                    Ok(q) => q,
                    Err(e) => return d.problem = Some(e),
                };
                if order.monthly > seen + 0.004 {
                    let text = format!("The price went up to {} a month. Nothing was ordered.", facts.price);
                    this.load_new_server(window, cx);
                    if let Some(d) = this.new_server(serial) {
                        d.problem = Some(text);
                    }
                    return;
                }
                if this.cloud.making(&order.name) {
                    if let Some(d) = this.new_server(serial) {
                        d.problem = Some(format!("{} is being set up already.", order.name));
                    }
                    return;
                }
                let Some(logins) = this.cloud.new.take().and_then(|d| d.logins) else { return };
                let id = server_card::change(|s| s.add(p, &order.name, facts, logins.names(), false, None, now_ms()));
                // From here on, its own page shows how it goes.
                this.show_server(p, &order.name, cx);
                if let Err(e) = this.make_server(Job::Create(order), logins, None, id.clone(), cx) {
                    server_card::change(|s| s.failed(&id, &e, now_ms()));
                    this.toast_err("Can't order that server now", e, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn new_server_page(&mut self, page: Div, c: Colors, cx: &mut Context<Self>) -> Div {
        let Some(d) = self.cloud.new.as_ref() else { return page };
        let line = |icon: IconName, what: &'static str, el: AnyElement| div().child(label(c, label_icon(c, icon), what)).child(el);
        let page = page.pt(px(34.0)).child(div().mb(px(24.0)).flex().items_center().gap(SP_5).child(server_card::provider_logo(d.p, 20.0)).child(title(c, format!("New server at {}", d.p.name()))));
        match &d.choice {
            None => page.child(loading(c, format!("Asking {} for sizes and prices…", d.p.name())).py_0()),
            Some(Err(e)) => page.child(banner(c.danger, IconName::CircleX, e.clone())).child(
                div().mt(SP_5).flex().child(button(c, "new-server-retry", Some(IconName::RotateCw), "Try again", Look::Plain, true).on_click(cx.listener(|this, _, window, cx| this.load_new_server(window, cx))))),
            Some(Ok(at)) => {
                let o = &at.offers;
                let places: Vec<&Place> = o.places.iter().filter(|l| o.sizes.iter().any(|s| s.price(&l.id).is_some())).collect();
                let here = places.iter().find(|l| l.id == at.place).map_or(at.place.clone(), |l| l.label.clone());
                let options = places.iter().map(|l| (l.id.clone(), l.label.clone())).collect();
                let place = if places.len() == 1 {
                    div().h(px(28.0)).flex().items_center().text_size(T_SM).text_color(c.fg).child(here).into_any_element()
                } else {
                    self.select_button_flex(PLACE_MENU, here, options, 300.0, false, c, cx, |this, id, cx| this.pick_server(None, Some(&id), cx))
                };
                let there: Vec<(&Size, &Price)> = o.sizes.iter().filter_map(|s| Some((s, s.price(&at.place)?))).collect();
                let listed = if d.all { there.clone() } else { few(&there, &at.size) };
                let more = (listed.len() < there.len()).then(|| {
                    div().flex().mt(SP_2).ml(px(-10.0)).child(button(c, "new-server-all", Some(IconName::ChevronDown), format!("Show all {} sizes", there.len()), Look::Ghost, true).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(d) = this.cloud.new.as_mut() {
                            d.all = true;
                        }
                        cx.notify();
                    })))
                });
                let sizes = listed.iter().fold(rows(c).border_t_1().border_b_1().border_color(c.border), |list, (s, price)| {
                    let (id, on) = (s.id.clone(), s.id == at.size);
                    let cell = |w: f32, icon: IconName, text: String| marked(c, icon, text).w(px(w));
                    list.child(
                        div().id(SharedString::from(format!("new-server-size-{id}"))).h(px(40.0)).flex().items_center().gap(SP_5).text_size(T_MD).text_color(c.fg).cursor_pointer()
                            .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                            .when(!on, |d| d.hover(move |d| d.bg(c.hover)))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_server(Some(&id), None, cx)))
                            .child(radio(c, on))
                            .child(cell(80.0, IconName::Cpu, format!("{} cores", s.cores)))
                            .child(cell(72.0, IconName::MemoryStick, format!("{} GB", s.memory_gb)))
                            .child(marked(c, IconName::HardDrive, format!("{} GB disk{}", s.disk_gb, if s.arm { " · ARM" } else { "" })).flex_1().min_w_0().font_weight(FontWeight::NORMAL).text_color(c.muted))
                            .child(div().flex_shrink_0().child(server_card::a_month(o.money(price.monthly, 2).trim_end_matches(".00")))),
                    )
                });
                let now = o.find(&at.size, &at.place).map(|f| f.2).ok();
                let month = now.map(|p| o.money(p.monthly, 2)).unwrap_or_default();
                let free = server_card::free(&month);
                let os = system(&at.systems, d.channel);
                let channel = os.map(|s| s.channel);
                let choices = at.systems.iter().fold(seg_track(c).w_full(), |track, s| {
                    let (on, to) = (Some(s.channel) == channel, s.channel);
                    track.child(seg_item(c, SharedString::from(format!("new-server-{}", to.id())), on).flex_1()
                        .child(Icon::new(if to == Channel::Stable { IconName::ShieldCheck } else { IconName::Orbit }).size(px(13.0)))
                        .child(channel_name(to)).children(s.version.clone().map(|v| div().font_weight(FontWeight::NORMAL).text_color(c.muted).child(v)))
                        .when(s.no_image, |d| d.opacity(0.5).cursor_default())
                        .when(!s.no_image, |d| d.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(d) = this.cloud.new.as_mut().filter(|d| !d.ordering) {
                                (d.channel, d.problem) = (Some(to), None);
                            }
                            cx.notify();
                        }))))
                });
                let about = match (at.systems.iter().find(|s| s.no_image), channel) {
                    (Some(s), _) => format!("{} {} has no disk image, which servers at {} start from.", channel_name(s.channel), s.version.as_deref().unwrap_or_default(), d.p.name()),
                    (None, Some(Channel::Nebula)) => "The newest pre-release. The server stays on this channel when it's updated.".into(),
                    (None, _) => "The last release. The server stays on this channel when it's updated.".into(),
                };
                let system = div().child(choices).child(div().mt(SP_3).text_size(T_SM).text_color(c.muted).child(about));
                let connect_on = winfer_core::connect::get().is_some_and(|c| c.status().enabled);
                let pause = d.pause;
                let pausing = (o.pauses == Pauses::Choice).then(|| {
                    div().id("new-server-pause").min_h(px(28.0)).flex().items_center().gap(SP_4).text_size(T_SM).cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(d) = this.cloud.new.as_mut().filter(|d| !d.ordering) {
                                d.pause = !d.pause;
                                cx.notify();
                            }
                        }))
                        .child(switch(c, pause))
                        .child(div().flex_1().min_w_0().text_color(c.muted).child(if pause { server_card::pausing(false) } else { "It's always on" }))
                        .into_any_element()
                });
                // With one size and place there's nothing to choose, only to know.
                let fixed = (d.p == Provider::Instabox).then(|| div().text_size(T_SM).text_color(c.muted).child(if free { "Your free plan allows one server. instabox picks the location." } else { "instabox picks the location." }));
                let main = div().flex().flex_col().gap(px(20.0))
                    .child(line(IconName::Tag, "Name", kit::field_box(c, false).px(SP_1).child(Input::new(&d.name).appearance(false).text_size(T_SM)).into_any_element()))
                    .when(places.len() > 1, |d| d.child(line(IconName::MapPin, "Location", place)))
                    .child(line(IconName::Server, "Size", div().child(sizes).children(more).into_any_element()))
                    .child(div().child(label(c, server_card::os_logo(14.0), "WinferOS")).child(system))
                    .children(pausing.map(|p| line(IconName::Moon, "Pause when idle", p)))
                    .children(fixed);
                let ready = !d.ordering && d.logins.is_some() && !d.name.read(cx).value().trim().is_empty();
                let label = if d.ordering { "Checking…" } else if free { "Create server" } else { "Order server" };
                let hourly = now.filter(|_| !free).map(|p| format!("{} an hour{}, {}.", o.money(p.hourly, 4), if o.pauses == Pauses::Never { "" } else { " while it runs" }, if o.taxed { "with tax" } else { "plus tax" }));
                let names = d.logins.as_ref().map(|l| l.names());
                let os_name = os.and_then(|s| s.version.as_ref()).map_or("WinferOS".into(), |v| format!("WinferOS {v}"));
                let side = div().child(large_price(c, &month))
                    .children(hourly.map(|h| below_price(c, IconName::Clock, h)))
                    .child(below_price(c, IconName::CreditCard, billed(d.p, free)))
                    .child(server_card::order_button(c, "new-server-order", label, ready).mt(px(16.0)).w_full().h(px(34.0)).when(ready, |d| d.on_click(cx.listener(|this, _, window, cx| this.order_new_server(window, cx)))))
                    .children(d.problem.clone().map(|e| div().mt(SP_5).child(banner(c.danger, IconName::CircleX, e))))
                    .child(gets(c, d.p, os_name, "", names.as_deref(), (o.pauses == Pauses::Always).then(|| server_card::pausing(free))).mt(px(24.0)))
                    .when(!connect_on, |d| d.child(div().mt(SP_6).text_size(T_SM).text_color(c.muted).child("Setting it up turns on Winfer Connect.")));
                let width = self.settings_width();
                page.child(columns(c, width, main, side))
            }
        }
    }

    /// Development aid (`WINFER_NATIVE_LAYER=new-server:vultr`): the page with made-up offers, those
    /// of a `free` plan (`new-server-free:instabox`), or `asking` for them (`new-server-asking:vultr`).
    #[cfg(debug_assertions)]
    pub(in crate::ui) fn new_server_demo(&mut self, p: Provider, asking: bool, free: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.new_server_from_anywhere(p, window, cx);
        self.show_new_server(p, window, cx);
        if asking {
            return;
        }
        let places = [("fsn1", "Falkenstein"), ("nbg1", "Nuremberg"), ("hel1", "Helsinki"), ("ash", "Ashburn, VA"), ("sin", "Singapore")];
        let sizes = [("cx23", 2, 4, 40, 4.15), ("cx33", 4, 8, 80, 6.53), ("cpx22", 2, 4, 80, 9.51), ("cx43", 8, 16, 160, 11.29), ("cpx32", 4, 8, 160, 16.65), ("cx53", 16, 32, 320, 20.81), ("cpx42", 8, 16, 320, 29.74), ("ccx23", 4, 16, 160, 37.0), ("cpx62", 16, 32, 640, 59.49)];
        let mut offers = Offers {
            places: places.map(|(id, label)| Place { id: id.into(), label: label.into() }).into(),
            sizes: sizes.map(|(id, cores, memory_gb, disk_gb, monthly)| Size { id: id.into(), cores, memory_gb, disk_gb, arm: false, prices: places.iter().map(|l| Price { place: l.0.into(), monthly, hourly: monthly / 730.0 }).collect() }).into(),
            currency: if p == Provider::Hetzner { "EUR" } else { "USD" }.into(),
            taxed: p == Provider::Hetzner,
            pauses: Pauses::Never,
        };
        if p == Provider::Instabox {
            offers.places = vec![Place { id: "auto".into(), label: "Chosen by instabox".into() }];
            offers.pauses = if free { Pauses::Always } else { Pauses::Choice };
            offers.sizes = [(2, 4, 12.41), (4, 8, 24.82), (8, 16, 49.64)].into_iter().skip(free as usize).take(if free { 1 } else { 3 })
                .map(|(cores, memory_gb, monthly)| (cores, memory_gb, if free { 0.0 } else { monthly }))
                .map(|(cores, memory_gb, monthly)| Size { id: format!("{cores}x{memory_gb}"), cores, memory_gb, disk_gb: 20, arm: false, prices: vec![Price { place: "auto".into(), monthly, hourly: monthly / 730.0 }] }).collect();
        }
        let Some((size, place)) = choice(&offers, None, None) else { return };
        let problem = (p == Provider::Vultr).then(|| "There's a machine named agents already.".to_string());
        let Some(d) = self.cloud.new.as_mut() else { return };
        d.logins = Some(Logins { accounts: [("Default", "codex"), ("Personal", "claude"), ("Work", "claude"), ("Side project", "claude")].map(|(label, agent)| (label.into(), label.into(), agent.into())).into(), git: vec![Login { url: "https://github.com".into(), user: "ann".into(), secret: String::new(), gh: true }] });
        let system = |channel, version: &str, no_image| System { channel, version: Some(version.into()), no_image };
        d.choice = Some(Ok(Choice { offers, size, place, systems: [system(Channel::Stable, "2.0", p != Provider::Hetzner), system(Channel::Nebula, "2.1-5", false)] }));
        d.name.update(cx, |i, cx| i.set_value("agents", window, cx));
        d.problem = problem;
    }
}

#[cfg(test)]
mod tests {
    use super::{System, choice, few, free_name, system};
    use super::super::tests::offers;
    use winfer_core::version::Channel;

    #[test]
    fn the_channel_picked_counts_where_it_can_be_had() {
        let all = |no_image| [System { channel: Channel::Stable, version: None, no_image }, System { channel: Channel::Nebula, version: None, no_image: false }];
        let gets = |no_image, picked| system(&all(no_image), picked).map(|s| s.channel);
        assert_eq!(gets(false, Some(Channel::Stable)), Some(Channel::Stable));
        assert_eq!(gets(true, Some(Channel::Stable)), Some(Channel::Nebula));
        // A development build's own.
        assert_eq!(gets(false, None), Some(Channel::Nebula));
    }

    #[test]
    fn the_short_list_of_sizes_has_the_chosen_one() {
        let o = offers();
        let there: Vec<_> = o.sizes.iter().filter_map(|s| Some((s, s.price("a")?))).collect();
        let ids = |chosen| few(&there, chosen).iter().map(|(s, _)| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("m"), ["m", "l"]);
        assert_eq!(ids("s"), ["m", "l", "s"]);
        // Nothing with room for agents: what there is.
        assert_eq!(few(&there[..1], "s").len(), 1);
    }

    #[test]
    fn the_choice_always_is_something_there_is() {
        let o = offers();
        let pick = |size, place| choice(&o, size, place).unwrap();
        assert_eq!(pick(None, None), ("m".into(), "a".into()));
        assert_eq!(pick(Some("l"), Some("b")), ("l".into(), "b".into()));
        // Not to be had there: the cheapest with room for agents, or whatever there is.
        assert_eq!(pick(Some("s"), Some("b")), ("m".into(), "b".into()));
        assert_eq!(pick(Some("m"), Some("z")), ("s".into(), "z".into()));
        assert_eq!(pick(Some("gone"), Some("gone")), ("m".into(), "a".into()));
        // Nothing with room for agents anywhere.
        let mut small = offers();
        small.sizes.truncate(1);
        assert_eq!(choice(&small, None, None), Some(("s".into(), "a".into())));
        small.sizes.clear();
        assert_eq!(choice(&small, None, None), None);
    }

    #[test]
    fn the_name_offered_is_free() {
        let taken = |names: &[&str]| free_name(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(taken(&[]), "agents");
        assert_eq!(taken(&["Agents", "box"]), "agents-2");
        assert_eq!(taken(&["agents", "agents-2", "agents-4"]), "agents-3");
    }
}
