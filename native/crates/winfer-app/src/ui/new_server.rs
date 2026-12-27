//! "New server" on the cloud providers' pages in Settings: the user picks a name, a location and a
//! size, sees what it costs and which sign-ins it gets, and orders it. The order button is the
//! agreement that agents have to ask for, so nothing else asks again.

use super::*;
use crate::theme::{SP_5, SP_6, T_MD};
use crate::ui::kit::{self, Look, Size as BtnSize};
use super::super::settings_integrations::PAGE;
use super::super::settings_kit::switch;
use winfer_core::cloud::api::{Place, Price, Size};

const PLACE_MENU: &str = "new-server-place";

/// What the provider has, and what of it is chosen.
struct Choice {
    offers: Offers,
    size: String,
    place: String,
    /// The WinferOS it would get.
    os: Option<String>,
}

pub(super) struct NewServer {
    p: Provider,
    /// Tells answers for this dialog from those for one that was closed.
    serial: u64,
    name: Entity<InputState>,
    /// None: still asking.
    choice: Option<Result<Choice, String>>,
    /// The size and location chosen when it was last asked.
    before: Option<(String, String)>,
    /// Pause it when it's idle, where that can be chosen.
    pause: bool,
    logins: Option<Logins>,
    /// Why it can't be ordered (like this).
    problem: Option<String>,
    /// The provider is asked once more before the order.
    ordering: bool,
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
fn look_up(p: Provider, before: Option<(String, String)>) -> Result<(Choice, String, Option<String>), String> {
    let offers = cloud::get().offers(p)?;
    let mut taken: Vec<String> = cloud::get().all_servers()?.into_iter().map(|s| s.name).collect();
    taken.extend(winfer_core::connect::get().into_iter().flat_map(|c| c.peers()).map(|m| m.name));
    let name = free_name(&taken);
    let (size, place) = choice(&offers, before.as_ref().map(|b| b.0.as_str()), before.as_ref().map(|b| b.1.as_str())).ok_or(format!("{} has no servers to offer right now.", p.name()))?;
    let (os, problem) = match cloud::get().quote_facts(p, &name, Some(&size), Some(&place), false) {
        Ok((_, _, facts)) => (facts.os, None),
        Err(e) => (cloud::get().newest_os()(), Some(e)),
    };
    Ok((Choice { offers, size, place, os }, name, problem))
}

impl Root {
    /// Settings → Integrations → the provider, with the dialog open.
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
        self.cloud.new = Some(NewServer { p, serial: self.cloud.opened, name, choice: None, before: None, pause: false, logins: None, problem: None, ordering: false });
        cx.notify();
    }

    /// The dialog, if it's still the one of that number.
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

    /// Escape, "Cancel" or a click beside it; first the open menu. True if there was something to close.
    pub(in crate::ui) fn close_new_server(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cloud.new.is_none() {
            return false;
        }
        cx.notify();
        if !self.close_select(PLACE_MENU) {
            self.cloud.new = None;
        }
        true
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
    /// the dialog may have been open for long.
    fn order_new_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.cloud.new.as_mut() else { return };
        let Some(Ok(at)) = d.choice.as_ref().filter(|_| d.logins.is_some() && !d.ordering) else { return };
        let Ok((_, _, seen)) = at.offers.find(&at.size, &at.place) else { return };
        let (p, serial, size, place, seen, pause) = (d.p, d.serial, at.size.clone(), at.place.clone(), seen.monthly, d.pause);
        let name = d.name.read(cx).value().to_string();
        d.ordering = true;
        d.problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let quote = crate::backend::background(move || cloud::get().quote_facts(p, &name, Some(&size), Some(&place), pause))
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
                if let Err(e) = this.make_server(Job::Create(order), logins, None, id.clone(), cx) {
                    server_card::change(|s| s.failed(&id, &e, now_ms()));
                    this.toast_err("Can't order that server now", e, cx);
                }
            });
        })
        .detach();
    }

    pub(in crate::ui) fn render_new_server(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        // It belongs to its page, which something else may have closed.
        if !self.state.read(cx).settings_open {
            self.cloud.new = None;
        }
        let d = self.cloud.new.as_ref()?;
        let c = *c;
        let line = |what: &'static str, el: AnyElement| {
            div().flex().items_start().gap(SP_6).child(div().w(px(64.0)).flex_shrink_0().min_h(px(28.0)).flex().items_center().text_size(T_SM).text_color(c.muted).child(what)).child(div().flex_1().min_w_0().child(el))
        };
        let fact = |what: &'static str, text: AnyElement| {
            div().flex().gap(SP_6).text_size(T_SM).child(div().w(px(64.0)).flex_shrink_0().text_color(c.muted).child(what)).child(div().flex_1().min_w_0().text_color(c.fg).child(text))
        };
        let body = div().flex().flex_col().gap(SP_5).p(px(16.0));
        let mut order = "Order".to_string();
        let (mut per_hour, mut free) = (String::new(), false);
        let mut ready = !d.ordering && !d.name.read(cx).value().trim().is_empty();
        let body = match &d.choice {
            None => {
                ready = false;
                // Without its own space above, it's as far from the top as from the left.
                body.min_h(px(300.0)).child(loading(c, format!("Asking {} for sizes and prices…", d.p.name())).py_0())
            }
            Some(Err(e)) => {
                ready = false;
                body.child(banner(c.danger, IconName::CircleX, e.clone())).child(
                    div().flex().child(kit::btn(c, "new-server-retry", Look::Line, BtnSize::Md, true).child("Try again").on_click(cx.listener(|this, _, window, cx| this.load_new_server(window, cx)))))
            }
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
                // Not a whole number of rows, so that a longer list shows there's more.
                let mut sizes = div().id("new-server-sizes").max_h(px(190.0)).overflow_y_scroll().rounded(R_MD).border_1().border_color(c.border_strong).p(px(3.0)).flex().flex_col();
                for (s, price) in o.sizes.iter().filter_map(|s| Some((s, s.price(&at.place)?))) {
                    let (id, on) = (s.id.clone(), s.id == at.size);
                    let month = o.money(price.monthly, 2);
                    if on && server_card::free(&month) {
                        (free, order) = (true, "Create for free".into());
                    } else if on {
                        let running = if o.pauses == Pauses::Never { "" } else { " while it runs" };
                        per_hour = format!("{} an hour{running}, {}", o.money(price.hourly, 4), if o.taxed { "with tax" } else { "plus tax" });
                        order = format!("Order for {}/month", month.trim_end_matches(".00"));
                    }
                    sizes = sizes.child(
                        div().id(SharedString::from(format!("new-server-size-{id}"))).h(px(28.0)).flex_shrink_0().px(SP_4).flex().items_center().gap(SP_4).rounded(px(5.0)).text_size(T_SM).cursor_pointer()
                            .text_color(if on { c.fg } else { c.muted })
                            .when(on, |d| d.bg(c.active))
                            .when(!on, |d| d.hover(move |d| d.bg(c.hover).text_color(c.fg)))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_server(Some(&id), None, cx)))
                            .child(div().size(px(12.0)).flex_shrink_0().when(on, |d| d.child(Icon::new(IconName::Check).size(px(12.0)).text_color(c.accent))))
                            .child(div().flex_1().min_w_0().truncate().child(s.label()))
                            .child(div().flex_shrink_0().text_color(c.subtle).child(s.id.clone()))
                            .child(div().w(px(76.0)).flex_shrink_0().flex().justify_end().child(if server_card::free(&month) { "Free".into() } else { month })),
                    );
                }
                let connect_on = winfer_core::connect::get().is_some_and(|c| c.status().enabled);
                let gets = div().child(server_card::gets(Some(d.p), at.os.as_deref()))
                    .when(!connect_on, |d| d.child(div().text_color(c.muted).child("Setting it up turns on Winfer Connect")));
                let sign_ins = match &d.logins {
                    None => "Looking for them…".into_any_element(),
                    Some(l) => server_card::sign_ins(c, &l.names(), true),
                };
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
                        .child(div().flex_1().min_w_0().text_color(if pause { c.fg } else { c.muted }).child(if pause { server_card::pausing(false) } else { "Off: it's always on" }))
                        .into_any_element()
                });
                let always = (o.pauses == Pauses::Always).then(|| fact("Pauses", server_card::pausing(free).into_any_element()));
                body.child(line("Name", field(c, 300.0).w_full().child(Input::new(&d.name).appearance(false).text_size(T_SM)).into_any_element()))
                    .child(line("Location", place))
                    .child(line("Size", sizes.into_any_element()))
                    .children(pausing.map(|p| line("Pause", p)))
                    .child(div().flex().flex_col().gap(px(5.0)).pt(SP_3)
                        .child(fact("Gets", gets.into_any_element()))
                        .child(fact("Sign-ins", sign_ins))
                        .children(always)
                        .child(fact("Billing", server_card::billing(Some(d.p), free))))
            }
        };
        let body = body.children(d.problem.clone().map(|e| banner(c.danger, IconName::CircleX, e)));
        ready &= d.logins.is_some();
        let label = if d.ordering { "Checking…".to_string() } else { order };
        let close = |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.cloud.new = None;
            cx.notify();
        };
        let foot = kit::modal_foot()
            .child(div().flex_1().min_w_0().truncate().pl(px(10.0)).text_size(T_SM).text_color(c.muted).child(per_hour))
            .child(kit::btn(c, "new-server-cancel", Look::Line, BtnSize::Md, true).on_click(cx.listener(close)).child("Cancel"))
            .child(server_card::order_button(c, "new-server-order", label, ready).when(ready, |d| d.on_click(cx.listener(|this, _, window, cx| this.order_new_server(window, cx)))));
        let head = div().h(px(34.0)).mb(px(6.0)).flex_shrink_0().flex().items_center().gap(SP_4).pl(px(10.0)).pr(px(2.0))
            .child(server_card::provider_logo(d.p, 16.0))
            .child(div().flex_1().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(format!("New server at {}", d.p.name())))
            .child(kit::kbd_key(c, "esc"))
            .child(kit::modal_close(c, "new-server-x").on_click(cx.listener(close)));
        Some(
            kit::modal_backdrop(c, "new-server-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.close_new_server(cx);
                }))
                .child(kit::modal_frame(c, "new-server").w(px(540.0)).child(head).child(kit::modal_inset(c).child(body)).child(foot))
                .into_any_element(),
        )
    }

    /// Development aid (`WINFER_NATIVE_LAYER=new-server:vultr`): the dialog with made-up offers, those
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
        d.choice = Some(Ok(Choice { offers, size, place, os: Some("2.1-5".into()) }));
        d.name.update(cx, |i, cx| i.set_value("agents", window, cx));
        d.problem = problem;
    }
}

#[cfg(test)]
mod tests {
    use super::{choice, free_name};
    use super::super::tests::offers;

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
