//! Settings → WinferConnect: pair with other winfer instances (desktops and servers), see their links,
//! unpair, and this instance's name and relay (docs/plans/winfer-connect.md).

use crate::theme::{H_BTN_SM, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, SP_7, T_LG, T_MD, T_SM, T_XL, T_XS};
use gpui_kit::component::tooltip::Tooltip;
use super::settings_harness::ago;
use super::machines::{self as mx, MachineView, Reach, Stats};
use super::settings_kit::{alpha, badge, banner, card, empty_state, field, page_col, rows, sect, srow};
use super::settings_system::{Look, button, result_banner};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use winfer_connect::pairing::Kind;
use winfer_connect::{LinkAsk, Linkable, PairStatus, PeerView, Status};

#[derive(Default)]
pub(super) struct ConnectPage {
    paste: Option<Entity<InputState>>,
    name: Option<Entity<InputState>>,
    relay: Option<Entity<InputState>>,
    result: Option<Result<String, String>>,
    /// A once-a-second repaint runs while a pair link counts down.
    ticking: bool,
    /// The incoming pair request last brought to the front (its code).
    prompted: Option<String>,
    /// The link being shown is for a server: show the install commands (`Some(docker)`).
    server: Option<bool>,
    /// The machine shown on the right: a peer id, `ME` or `PAIR`; None picks one.
    pub selected: Option<String>,
    /// "Link all": the machines (id, name) still to be linked, one after another.
    link_queue: Vec<(String, String)>,
    /// The question about linking last shown (its id).
    asked: Option<String>,
}

/// The relay's installer and the published image (native/crates/winferd).
const INSTALL_URL: &str = "https://winfer.danehub.com/install.sh";
const IMAGE: &str = "ghcr.io/rickydane/winferd";

/// The command that installs winferd and pairs it with this link.
/// How wide this machine's name and relay fields are.
const NAME_W: f32 = 200.0;
/// What the page's right side shows besides a paired machine: this one, or pairing another.
const ME: &str = "@me";
const PAIR: &str = "@pair";
const RELAY_W: f32 = 240.0;

pub(super) fn server_command(link: &str, docker: bool) -> String {
    if docker {
        // Named after the host (the container's own name is its id).
        format!("docker run -d --name winferd --restart unless-stopped -v winferd:/data -e WINFERD_NAME=\"$(hostname)\" -e WINFERD_PAIR='{link}' {IMAGE}")
    } else {
        format!("curl -fsSL {INSTALL_URL} | sh -s -- --pair '{link}'")
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// "LAN · 4 ms", "Relay · 80 ms", "Connecting…", "Offline · last seen 5 min ago".
pub(super) fn link_label(peer: &PeerView, now: u64) -> (String, bool) {
    match peer.link.via {
        Some(via) => {
            let via = super::machines::via_name(via);
            (peer.link.rtt_ms.map_or(via.to_string(), |ms| format!("{via} · {ms} ms")), true)
        }
        None if peer.link.relay_connected => ("Waiting for it to come online".into(), false),
        None => {
            let seen = peer.last_seen.map(|t| format!(" · last seen {}", ago(t as f64, now as f64))).unwrap_or_default();
            (format!("Offline{seen}"), false)
        }
    }
}

impl Root {
    /// `connect://changed`: repaint the page if it's open; bring an incoming pair request forward.
    pub(super) fn on_connect_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let incoming = crate::connect::get().and_then(|c| match c.status().pairing {
            Some(PairStatus::Code { code, peer_name, incoming: true, confirmed: false, .. }) => Some((code, peer_name)),
            _ => None,
        });
        if let Some((code, name)) = incoming
            && self.connect_page.prompted.as_deref() != Some(code.as_str())
        {
            self.connect_page.prompted = Some(code.clone());
            self.connect_page.selected = Some(PAIR.into());
            self.execute(Command::Settings(Some("connect".into())), window, cx);
            if !status::window_focused() {
                let notification = serde_json::json!({ "paneId": "connect:pair", "title": format!("{name} wants to pair"), "body": format!("Check that both screens show {code}."), "kind": "info" });
                backend::background(move || {
                    if let Ok(n) = serde_json::from_value(notification) {
                        let _ = winfer_backend::notify::notify_action(backend::app().clone(), n);
                    }
                });
            }
        }
        if let Some(connect) = crate::connect::get() {
            let status = connect.status();
            self.linking_changed(connect, &status, cx);
            self.ask_link(status.link_ask, window, cx);
            self.link_requests_changed(status.link_requests, cx);
            if connect.unread().is_none() {
                self.drop_unpaired_servers(&status.peers, cx);
            }
        }
        let s = self.state.read(cx);
        if s.settings_open && s.settings_page == "connect" {
            cx.notify();
        }
    }

    /// Says why a link failed, and goes on with the next one of "Link all".
    fn linking_changed(&mut self, connect: &winfer_connect::Connect, status: &Status, #[cfg_attr(not(debug_assertions), allow(unused_variables))] cx: &mut Context<Self>) {
        if let Some(l) = &status.linking {
            if let Some(e) = &l.error {
                self.link_failed(&l.name, e, cx);
                // Comes back here once it's cleared.
                connect.link_cancel();
            }
            return;
        }
        // While another machine links with this one, the next `connect://changed` goes on.
        while !self.connect_page.link_queue.is_empty() && !connect.link_busy() {
            let (id, name) = self.connect_page.link_queue.remove(0);
            if let Err(e) = connect.link_machine(&id) {
                self.link_failed(&name, &e, cx);
            }
        }
        // Development aid: open this page once there are machines to link, and link with all of them
        // eight seconds later (`WINFER_NATIVE_CONNECT_LINK=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_LINK").is_some() && self.connect_page.asked.is_none() && status.linkable.iter().any(|l| l.up && l.ready) {
            self.connect_page.asked = Some(String::new());
            self.update_state(cx, |s| (s.settings_open, s.settings_page) = (true, "connect".into()));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(8)).await;
                let all = crate::connect::get().map(|c| c.linkable()).unwrap_or_default().into_iter().filter(|l| l.up && l.ready).collect();
                let _ = this.update(cx, |this, cx| this.link_machines(all, cx));
            })
            .detach();
        }
    }

    /// On the page, with what failed before; elsewhere in the app as a toast, too.
    fn link_failed(&mut self, name: &str, why: &str, cx: &mut Context<Self>) {
        let failed = format!("Couldn't link with {name}: {why}");
        self.connect_page.result = Some(Err(match self.connect_page.result.take() {
            Some(Err(before)) => format!("{before}\n{failed}"),
            _ => failed,
        }));
        let s = self.state.read(cx);
        if !(s.settings_open && s.settings_page == "connect") {
            self.toast_err(format!("Couldn't link with {name}"), why, cx);
        }
    }

    /// Another machine wants to be linked with this one, through one both are paired with.
    fn ask_link(&mut self, ask: Option<LinkAsk>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = ask.filter(|a| self.connect_page.asked.as_ref() != Some(&a.id)) else { return };
        self.connect_page.asked = Some(ask.id.clone());
        let title = format!("Link this machine with {}?", ask.name);
        if !status::window_focused() {
            let notification = serde_json::json!({ "paneId": "connect:pair", "title": format!("{} wants to link with this machine", ask.name), "body": format!("Asked through {}. Answer in winfer.", ask.via_name), "kind": "info" });
            backend::background(move || {
                if let Ok(n) = serde_json::from_value(notification) {
                    let _ = winfer_backend::notify::notify_action(backend::app().clone(), n);
                }
            });
        }
        let detail = format!("{} asks for it through {}, which is paired with both. Linked machines have full control of each other: files, terminals and agents.", ask.name, ask.via_name);
        let answer = window.prompt(PromptLevel::Info, &title, Some(&detail), &[PromptButton::Ok("Link".into()), PromptButton::Cancel("Don't link".into())], cx);
        cx.spawn(async move |this, cx| {
            let yes = answer.await == Ok(0);
            let result = crate::connect::get().map_or(Ok(()), |c| c.answer_link(&ask.id, yes));
            if yes && let Err(e) = result {
                let _ = this.update(cx, |this, cx| this.toast_err(format!("Couldn't link with {}", ask.name), e, cx));
            }
        })
        .detach();
    }

    /// Links with `machines`, one after another: those that don't have to be asked first.
    fn link_machines(&mut self, mut machines: Vec<Linkable>, cx: &mut Context<Self>) {
        let Some(connect) = crate::connect::get() else { return };
        machines.sort_by_key(|l| l.kind != Kind::Server);
        self.connect_page.result = None;
        self.connect_page.link_queue = machines.iter().skip(1).map(|l| (l.id.clone(), l.name.clone())).collect();
        if let Some(first) = machines.first()
            && let Err(e) = connect.link_machine(&first.id)
        {
            self.link_failed(&first.name, &e, cx);
        }
        cx.notify();
    }

    /// A click on a Connect notification; false when it isn't one.
    pub(super) fn on_connect_notification(&mut self, payload: &serde_json::Value, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let id = payload["paneId"].as_str().unwrap_or_default();
        if id == "connect:pair" {
            self.execute(Command::Settings(Some("connect".into())), window, cx);
            return true;
        }
        // Its dialog is open already.
        id == super::link_ui::NOTIFICATION
    }

    fn connect_tick(&mut self, cx: &mut Context<Self>) {
        if self.connect_page.ticking {
            return;
        }
        self.connect_page.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let go = this.update(cx, |this, cx| {
                    let waiting = crate::connect::get().is_some_and(|c| matches!(c.status().pairing, Some(PairStatus::Waiting { .. })));
                    if !waiting {
                        this.connect_page.ticking = false;
                        return false;
                    }
                    cx.notify();
                    true
                });
                if !matches!(go, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn connect_inputs(&mut self, status: &Status, window: &mut Window, cx: &mut Context<Self>) {
        if self.connect_page.paste.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Pair link or host:port"));
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().to_string();
                    this.connect_join(&text, cx);
                }
                cx.notify();
            })
            .detach();
            self.connect_page.paste = Some(input);
        }
        if self.connect_page.name.is_none() {
            let name = status.name.clone();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. })
                    && let Some(connect) = crate::connect::get()
                {
                    let name = input.read(cx).value().trim().to_string();
                    if !name.is_empty() && name != connect.status().name {
                        connect.rename(&name);
                        this.connect_page.result = Some(Ok(format!("Paired machines now see this one as {name}.")));
                    }
                }
            })
            .detach();
            self.connect_page.name = Some(input);
        }
        if self.connect_page.relay.is_none() {
            let url = status.relay_url.clone();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(url));
            cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify()).detach();
            self.connect_page.relay = Some(input);
        }
    }

    fn connect_join(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(connect) = crate::connect::get() else { return };
        if text.trim().is_empty() {
            return;
        }
        let text = text.trim();
        // A link, or the address of a machine mDNS can't see (`host:port`).
        let looks_like_address = !text.contains("p=") && text.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
        let result = if looks_like_address { connect.pair_address(text) } else { connect.pair_join_link(text, false) };
        match result {
            Ok(()) => self.connect_page.result = None,
            Err(e) => self.connect_page.result = Some(Err(e)),
        }
        cx.notify();
    }

    /// The Connect page header's action: open the pairing panel on the right.
    pub(super) fn connect_header_action(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let on = self.connect_page.selected.as_deref() == Some(PAIR);
        button(c, "connect-head-pair", Some(IconName::Plus), "Pair a machine", Look::Primary, !on)
            .on_click(cx.listener(|this, _, _, cx| {
                this.connect_page.selected = Some(PAIR.into());
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn page_connect(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(connect) = crate::connect::get() else {
            return div().child(empty_state(c, IconName::Network, "Winfer Connect didn't start. See Diagnostics for the log."));
        };
        // Development aid: open on the "Add a server" panel.
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_ADD_SERVER").is_some() && self.connect_page.server.is_none() && connect.status().pairing.is_none() {
            connect.pair_create_link();
            self.connect_page.server = Some(std::env::var("WINFER_NATIVE_CONNECT_ADD_SERVER").is_ok_and(|v| v == "docker"));
        }
        let status = connect.status();
        self.connect_inputs(&status, window, cx);
        self.watch_machines(cx);
        let views = self.machine_views();
        // Development aid: open on a machine (`first`, its name, `@me` or `@pair`).
        #[cfg(debug_assertions)]
        if self.connect_page.selected.is_none()
            && let Ok(pick) = std::env::var("WINFER_NATIVE_CONNECT_SELECT")
            && let Some(peer) = if pick == "first" { views.first().map(|m| m.peer.clone()) } else { Some(views.iter().find(|m| m.name == pick).map_or(pick, |m| m.peer.clone())) }
        {
            self.connect_page.selected = Some(peer);
        }
        // What the right side shows: the machine picked, else a pairing under way, else the first.
        let sel = match self.connect_page.selected.clone() {
            Some(s) if s == ME || s == PAIR || views.iter().any(|m| m.peer == s) => s,
            _ if status.pairing.is_some() => PAIR.to_string(),
            _ => views.first().map_or(PAIR.to_string(), |m| m.peer.clone()),
        };
        let list = self.connect_list(&status, &views, &sel, c, cx);
        let detail = match sel.as_str() {
            ME => self.connect_me(&status, c, cx),
            PAIR => self.connect_pair(&status, &views, c, window, cx),
            peer => match views.iter().find(|m| m.peer == peer) {
                Some(m) => self.connect_machine(m, c, cx),
                None => div(),
            },
        };
        let result = self.connect_page.result.as_ref().map(|r| result_banner(c, r, None));
        let unread = status.unread.as_ref().map(|why| banner(c.warning, IconName::TriangleAlert, winfer_core::winfer_os::unread(why)).items_center()
            .child(button(c, "connect-read-again", Some(IconName::RotateCw), "Try again", Look::Plain, true).on_click(|_, _, _| {
                // Waits for the user's answer; the page hears of the result.
                std::thread::spawn(|| crate::connect::get().map(|c| c.read_again()));
            })));
        let conflicts = self.memory_conflicts(c, cx);
        let encrypted = div().flex().items_center().gap(SP_2).child(Icon::new(IconName::Lock).size(ICON_XS)).child("End-to-end encrypted");
        let count = views.len();
        let online = views.iter().filter(|m| m.up()).count();
        page_col()
            .child(sect(c, "Machines").hint(if count == 0 { "Pair a machine to open its sessions here, and yours there.".to_string() } else { format!("{online} of {count} online. Open their sessions here, and yours there.") }).right(encrypted)
                .when(!status.enabled, |d| d.child(banner(c.warning, IconName::TriangleAlert, "Connect is off: paired machines can't reach this one.")))
                .children(unread)
                .children(result)
                .child(div().flex().items_start().gap(px(22.0)).min_w_0()
                    .child(list)
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(14.0)).child(detail))))
            .children(conflicts.map(|list| sect(c, "Memory").hint("Jarvis's memory differs between machines.").child(list)))
    }

    /// The left column: this machine, the paired ones, those nearby, and pairing another.
    fn connect_list(&mut self, status: &Status, views: &[MachineView], sel: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let group = |text: String| div().px(SP_4).pt(px(14.0)).pb(SP_3).text_size(px(10.5)).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child(text);
        let item = |id: SharedString, on: bool, tile: Div, name: String, sub: AnyElement, right: Option<AnyElement>, cx: &mut Context<Self>| {
            let pick = id.to_string();
            div().id(id).flex().items_center().gap(SP_5).px(SP_4).py(px(7.0)).rounded(R_MD).cursor_pointer()
                .when(on, |d| d.bg(c.active)).when(!on, |d| d.hover(move |d| d.bg(c.hover)))
                .child(tile)
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.0))
                    .child(div().truncate().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(name))
                    .child(div().min_w_0().truncate().text_size(T_XS).text_color(c.subtle).child(sub)))
                .children(right)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.connect_page.selected = Some(pick.clone());
                    cx.notify();
                }))
        };
        let me_icon = mx::machine_icon(Some(winfer_core::machine::form()), &status.name, false);
        let me_sub = match (status.enabled, status.discoverable) {
            (false, _) => "Connect off".to_string(),
            (true, true) => "Connect on · discoverable".to_string(),
            (true, false) => "Connect on".to_string(),
        };
        let mut col = div().w(px(232.0)).flex_shrink_0().flex().flex_col()
            .child(group("THIS MACHINE".into()).pt(SP_1))
            .child(item(ME.into(), sel == ME, mx::device_tile(c, me_icon, Some(if status.enabled { Reach::Up } else { Reach::Offline }), 32.0), status.name.clone(), me_sub.into_any_element(), None, cx));
        col = col.child(group(format!("PAIRED · {}", views.len())));
        let outdated: Vec<String> = self.machines_to_update().into_iter().map(|(m, _)| m.peer).collect();
        for m in views {
            let (_, input, _, live) = self.machine_sessions(&m.peer);
            let sub = div().flex().items_center().gap(SP_2).min_w_0()
                .child(div().truncate().text_color(if m.error.is_some() && !m.up() { c.danger } else { c.subtle }).child(if m.up() { m.link_text(0) } else { m.link_short() }))
                .when(outdated.contains(&m.peer), |d| d.child(Icon::new(IconName::CircleArrowUp).size(px(11.0)).text_color(c.accent)));
            let right = (live > 0).then(|| div().flex_shrink_0().min_w(px(18.0)).h(px(18.0)).px(SP_2).flex().items_center().justify_center().rounded_full()
                .text_size(px(10.5)).font_weight(FontWeight::MEDIUM)
                .bg(if input > 0 { alpha(c.warning, 0.16) } else { c.hover }).text_color(if input > 0 { c.warning } else { c.muted })
                .child(live.to_string()).into_any_element());
            col = col.child(item(SharedString::from(m.peer.clone()), sel == m.peer, mx::tile(c, m, 32.0), m.name.clone(), sub.into_any_element(), right, cx));
        }
        if views.is_empty() {
            col = col.child(div().px(SP_4).py(SP_3).text_size(T_XS).text_color(c.subtle).child(if status.unread.is_some() { "Not read yet." } else { "None yet." }));
        }
        let busy = status.pairing.as_ref().is_some_and(|p| !matches!(p, PairStatus::Done { .. } | PairStatus::Failed { .. }));
        // Those another machine can introduce are in its list, without a code to compare.
        let nearby: Vec<_> = status.nearby.iter().filter(|n| !status.linkable.iter().any(|l| l.id == n.id && l.up && l.ready)).collect();
        if !nearby.is_empty() {
            col = col.child(group("ON THIS NETWORK".into()));
            for n in nearby {
                let id = n.id.clone();
                let icon = mx::machine_icon(None, &n.name, n.kind == Kind::Server);
                col = col.child(div().flex().items_center().gap(SP_5).px(SP_4).py(px(7.0))
                    .child(mx::device_tile(c, icon, None, 32.0).border_dashed())
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.0))
                        .child(div().truncate().text_size(T_SM).text_color(c.fg).child(n.name.clone()))
                        .child(div().text_size(T_XS).text_color(c.subtle).child(if n.kind == Kind::Server { "Server · not paired" } else { "Not paired" })))
                    .child(button(c, SharedString::from(format!("connect-nearby-{id}")), None, "Pair", Look::Plain, !busy).h(H_BTN_SM).on_click(cx.listener(move |this, _, _, cx| {
                        if busy {
                            return;
                        }
                        if let Some(connect) = crate::connect::get() {
                            this.connect_page.result = connect.pair_nearby(&id).err().map(Err);
                            this.connect_page.selected = Some(PAIR.into());
                        }
                        cx.notify();
                    }))));
            }
        }
        col = col.children(self.linkable_list(status, c, cx));
        let on = sel == PAIR;
        col.child(div().id("connect-pair-item").mt(SP_5).flex().items_center().gap(SP_4).h(px(36.0)).px(SP_5).rounded(R_MD).border_1().border_dashed().cursor_pointer()
            .border_color(if on { alpha(c.accent, 0.6) } else { c.border_strong }).text_size(T_SM).text_color(if on { c.fg } else { c.muted })
            .when(on, |d| d.bg(c.active)).hover(move |d| d.bg(c.hover).text_color(c.fg))
            .child(Icon::new(IconName::Plus).size(ICON_SM))
            .child("Pair a machine or server")
            .on_click(cx.listener(|this, _, _, cx| {
                this.connect_page.selected = Some(PAIR.into());
                cx.notify();
            })))
    }

    /// The machines that paired ones know and this one doesn't, each to be linked with a click.
    fn linkable_list(&self, status: &Status, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        let linking = status.linking.as_ref().filter(|l| l.error.is_none());
        let mut all = status.linkable.clone();
        // The machine between them went away: it may still work, and can be cancelled.
        if let Some(l) = linking.filter(|l| !all.iter().any(|a| a.id == l.id)) {
            all.push(Linkable { id: l.id.clone(), name: l.name.clone(), kind: l.kind, via: String::new(), via_name: "The other machine".into(), up: true, ready: true, asks: false });
        }
        if all.is_empty() {
            return None;
        }
        let ready: Vec<Linkable> = status.linkable.iter().filter(|l| l.up && l.ready).cloned().collect();
        let link_all = (ready.len() > 1 && linking.is_none()).then(|| {
            div().id("connect-link-all").flex_shrink_0().cursor_pointer().text_size(T_XS).text_color(c.muted).hover(move |d| d.text_color(c.fg)).child("Link all")
                .on_click(cx.listener(move |this, _, _, cx| this.link_machines(ready.clone(), cx)))
        });
        let mut list = div().flex().flex_col()
            .child(div().flex().items_center().justify_between().px(SP_4).pt(px(14.0)).pb(SP_3)
                .child(div().text_size(px(10.5)).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child("ON YOUR OTHER MACHINES"))
                .children(link_all));
        for l in &all {
            let now = linking.is_some_and(|n| n.id == l.id);
            let (sub, tip) = match (now, l.up, l.ready) {
                (true, ..) if l.kind == Kind::Desktop => ("Waiting for an answer there".to_string(), format!("{} asks whether to link with this machine.", l.name)),
                (true, ..) => ("Linking…".into(), format!("{} introduces the two machines.", l.via_name)),
                (_, false, _) => (format!("Offline · via {}", l.via_name), format!("{} can be linked once it's online.", l.name)),
                (_, _, false) => ("Needs a newer winfer".into(), format!("Update winfer on {} to link it. Until then, pair it with a link.", l.name)),
                _ => (format!("Via {}", l.via_name), format!("Connected to {}, which introduces the two machines.", l.via_name)),
            };
            let icon = mx::machine_icon(None, &l.name, l.kind == Kind::Server);
            let can = l.up && l.ready && linking.is_none();
            let (id, machine) = (SharedString::from(format!("connect-link-{}", l.id)), l.clone());
            let action = if now {
                button(c, id, None, "Cancel", Look::Plain, true).on_click(cx.listener(|this, _, _, cx| {
                    this.connect_page.link_queue.clear();
                    if let Some(connect) = crate::connect::get() {
                        connect.link_cancel();
                    }
                    cx.notify();
                }))
            } else {
                button(c, id, None, "Link", Look::Plain, can).on_click(cx.listener(move |this, _, _, cx| {
                    if can {
                        this.link_machines(vec![machine.clone()], cx);
                    }
                }))
            };
            list = list.child(div().id(SharedString::from(format!("connect-linkable-{}", l.id))).flex().items_center().gap(SP_5).px(SP_4).py(px(7.0))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(mx::device_tile(c, icon, None, 32.0).border_dashed())
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.0))
                    .child(div().truncate().text_size(T_SM).text_color(c.fg).child(l.name.clone()))
                    .child(div().flex().items_center().gap(SP_2).min_w_0().text_size(T_XS).text_color(c.subtle)
                        .when(now, |d| d.child(super::updates_ui::spinning_icon(IconName::LoaderCircle, 11.0, Some(c.warning), "connect-link-spin")))
                        .child(div().truncate().child(sub))))
                .child(action.h(H_BTN_SM)));
        }
        Some(list)
    }

    /// A paired machine: what it is, how it's doing, its sessions, its link and its settings.
    fn connect_machine(&mut self, m: &MachineView, c: Colors, cx: &mut Context<Self>) -> Div {
        let now = now_ms();
        let mirror = self.connect.mirrors.get(&m.peer).cloned();
        let ready = m.up() && mirror.as_ref().is_some_and(|mi| mi.loaded);
        let live = self.connect.machines.peers.get(&m.peer);
        let rtt: Vec<f32> = live.map(|l| l.rtt.iter().cloned().collect()).unwrap_or_default();
        let cpu: Vec<f32> = live.map(|l| l.cpu.iter().cloned().collect()).unwrap_or_default();
        let silent = live.is_some_and(|l| l.silent);
        let peer = m.peer.clone();

        // Header: its tile, name, link, system, and what can be done with it.
        let mut sub = vec![m.info.as_ref().map(|i| i.system()).filter(|s| !s.is_empty()).unwrap_or_else(|| if m.server { "Server".into() } else { "Desktop".into() })];
        if m.docker {
            sub.push("Docker".into());
        }
        if let Some(v) = m.info.as_ref().map(|i| i.version.clone()).filter(|v| !v.is_empty()) {
            sub.push(format!("{} {v}", if m.server { "winferd" } else { "winfer" }));
        }
        let first_ws = mirror.as_ref().and_then(|mi| mi.workspaces.iter().find(|w| w.0 != crate::model::NO_PROJECT_WORKSPACE_ID).map(|w| w.0.clone()));
        let notify = m.notify;
        let notify_id = peer.clone();
        let menu_peer = peer.clone();
        let header = div().flex().items_center().gap(px(14.0))
            .child(mx::tile(c, m, 52.0))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(SP_2)
                .child(div().flex().items_center().gap(SP_4).min_w_0()
                    .child(div().truncate().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(m.name.clone()))
                    .when(m.server, |d| d.child(badge(c.muted, "Server")))
                    .child(mx::link_pill(c, m, now)))
                .child(div().truncate().text_size(T_SM).text_color(c.muted).child(sub.join(" · "))))
            .child(div().flex().items_center().gap(SP_2).flex_shrink_0()
                .child(button(c, "connect-m-thread", Some(IconName::Plus), "New thread", Look::Plain, ready).on_click(cx.listener(move |this, _, window, cx| {
                    if !ready {
                        return;
                    }
                    this.update_state(cx, |s| s.settings_open = false);
                    this.open_new_thread(first_ws.clone(), window, cx);
                })))
                .child(div().id("connect-m-notify").size(px(28.0)).flex().items_center().justify_center().rounded(R_SM).cursor_pointer().text_color(if notify { c.muted } else { c.subtle }).hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(move |window, cx| Tooltip::new(if notify { "Notifying: click to mute" } else { "Muted: click to get its notifications" }).build(window, cx))
                    .child(Icon::new(if notify { IconName::Bell } else { IconName::BellOff }).size(ICON_SM))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(connect) = crate::connect::get() {
                            connect.set_notify(&notify_id, !notify);
                        }
                        cx.notify();
                    })))
                .child(div().id("connect-m-menu").size(px(28.0)).flex().items_center().justify_center().rounded(R_SM).cursor_pointer().text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .child(Icon::new(IconName::Ellipsis).size(ICON_SM))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        let items = super::menu::with_icons(this.machine_menu(&menu_peer, None));
                        if items.is_empty() {
                            this.toast("Its menu shows once it's online.", cx);
                        } else {
                            this.open_menu(e.position(), None, items, cx);
                        }
                    }))));

        let mut out = div().flex().flex_col().gap(px(14.0)).child(header);
        // Development aid: its hover card, in place (`WINFER_NATIVE_CONNECT_CARD=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_CARD").is_some() {
            let card = self.machine_card_view(m, c, cx);
            out = out.child(cx.new(|_| card).into_any_element());
        }

        // Why it can't be reached, or what's newer for it.
        if !m.up() {
            let text = match (&m.error, m.reach) {
                (Some(e), _) => format!("Can't reach {}: {e}", m.name),
                (None, Reach::Waiting) => format!("The relay is up, {} isn't. Its sessions show again once it's back.", m.name),
                (None, _) => format!("{} is offline. Its sessions show again once it's back.", m.name),
            };
            out = out.child(banner(if m.error.is_some() { c.danger } else { c.muted }, if m.error.is_some() { IconName::TriangleAlert } else { IconName::CloudOff }, text));
        }
        out = out.children(self.updates_banner(m, c, cx));

        // How it's doing.
        match m.stats().filter(|_| m.up()) {
            Some(s) => out = out.child(stat_tiles(c, s, cpu)),
            None if m.up() => {
                out = out.child(card(c).flex_row().items_center().gap(SP_5).px(SP_7).py(SP_6).text_size(T_SM).text_color(c.muted)
                    .child(Icon::new(IconName::Gauge).size(ICON_SM).text_color(c.subtle))
                    .child(if silent { "It doesn't report its load: update winfer there to see CPU, memory and disk." } else { "Reading how it's doing…" }))
            }
            None => {}
        }

        // Its link over the last minutes.
        if m.up() {
            out = out.child(latency_card(c, m, rtt));
        }

        // Its sessions.
        if let Some(mirror) = mirror.as_ref().filter(|_| m.up()) {
            out = out.child(self.connect_sessions(m, mirror, c, cx));
        }

        // Its link in words, and what's on it.
        let kv = |k: &str, v: AnyElement| div().flex().items_start().gap(SP_5).py(px(5.0)).text_size(T_SM)
            .child(div().w(px(84.0)).flex_shrink_0().text_color(c.subtle).child(k.to_string()))
            .child(div().flex_1().min_w_0().text_color(c.fg).child(v));
        let text = |s: String| div().truncate().child(s).into_any_element();
        let mut link = card(c).flex_1().px(SP_7).py(SP_5)
            .child(div().pb(SP_3).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child("CONNECTION"))
            .child(kv("Path", text(match m.via { Some("LAN") => "Direct, on this network".into(), Some("Direct") => "Direct, over a VPN or the internet".into(), Some(_) => "Through the relay".into(), None => "—".into() })))
            .child(kv("Round trip", text(m.rtt.filter(|_| m.up()).map_or("—".into(), |ms| format!("{ms} ms")))))
            .child(kv("Relay", text(if m.relay_connected { "Connected".into() } else { "Not connected".into() })))
            .child(kv("Encryption", text("End-to-end".into())))
            .child(kv("Paired", text(ago(m.created_at as f64, now as f64))));
        link = match (m.up(), m.up_since, m.last_seen) {
            (true, Some(t), _) => link.child(kv("Online for", text(ago(t as f64, now as f64).trim_end_matches(" ago").to_string()))),
            (false, _, Some(t)) => link.child(kv("Last seen", text(ago(t as f64, now as f64)))),
            _ => link,
        };
        let mut on_it = card(c).flex_1().px(SP_7).py(SP_5)
            .child(div().pb(SP_3).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child("ON IT"));
        if let Some(mirror) = mirror.as_ref() {
            let ws: Vec<&String> = mirror.workspaces.iter().filter(|w| w.0 != crate::model::NO_PROJECT_WORKSPACE_ID).map(|w| &w.1).collect();
            let more = ws.len().saturating_sub(5);
            on_it = on_it.child(kv("Workspaces", if ws.is_empty() { text("None".into()) } else {
                div().flex().flex_wrap().gap(SP_2)
                    .children(ws.iter().take(5).map(|w| div().px(SP_3).h(px(20.0)).flex().items_center().rounded(px(5.0)).border_1().border_color(c.border).text_size(T_XS).text_color(c.muted).child((*w).clone())))
                    .when(more > 0, |d| d.child(div().h(px(20.0)).flex().items_center().text_size(T_XS).text_color(c.subtle).child(format!("+{more}"))))
                    .into_any_element()
            }));
            let agents: Vec<&(String, String)> = mirror.providers.iter().filter(|p| p.0 != "shell").collect();
            on_it = on_it.child(kv("Agents", if agents.is_empty() { text("—".into()) } else {
                div().flex().flex_wrap().items_center().gap(SP_3)
                    .children(agents.iter().map(|(id, name)| {
                        let tip = name.clone();
                        div().id(SharedString::from(format!("connect-agent-{id}"))).child(settings_more_mark(c, id)).tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    }))
                    .into_any_element()
            }));
            if let Some(sv) = mirror.server.as_ref().filter(|sv| !sv.phones.is_empty()) {
                on_it = on_it.child(kv("Phones", text(sv.phones.iter().map(|p| p.1.clone()).collect::<Vec<_>>().join(", "))));
            }
        } else {
            on_it = on_it.child(div().py(px(5.0)).text_size(T_SM).text_color(c.subtle).child("Shows once it's online."));
        }
        if let Some(up) = m.stats().and_then(|s| s.uptime).filter(|_| m.up()) {
            on_it = on_it.child(kv("Uptime", text(mx::uptime(up))));
        }
        out = out.child(div().flex().gap(px(14.0)).items_start().child(link).child(on_it));

        // Its settings.
        let memory = m.memory;
        let memory_id = peer.clone();
        let notify_id = peer.clone();
        let (name, target) = (m.name.clone(), peer.clone());
        let mut prefs = rows(c)
            .child(srow(c, "Notifications").desc("When its agents finish or need you, this machine tells you.").control(self.toggle(SharedString::from(format!("connect-notify-{peer}")), notify, c, cx, move |_, cx| {
                if let Some(connect) = crate::connect::get() {
                    connect.set_notify(&notify_id, !notify);
                }
                cx.notify();
            })));
        // Jarvis's memory syncs between desktops only.
        if !m.server {
            prefs = prefs.child(srow(c, "Sync Jarvis's memory").desc("What Jarvis remembers stays the same on both machines.").control(self.toggle(SharedString::from(format!("connect-memory-{peer}")), memory, c, cx, move |this, cx| this.memory_switch(&memory_id, !memory, cx))));
        }
        // Neither do secrets; the Secrets page says more.
        if !m.server && winfer_backend::plugins::is_enabled("secrets") {
            let (secrets, secrets_id) = (m.secrets, peer.clone());
            prefs = prefs.child(srow(c, "Sync secrets").desc("The Secrets plugin's keys and logins stay the same on both. Switch it on there, too.").control(self.toggle(SharedString::from(format!("connect-secrets-{peer}")), secrets, c, cx, move |this, cx| {
                if let Err(e) = winfer_core::vault_sync::set("secrets", &secrets_id, !secrets) {
                    this.toast(e, cx);
                }
                cx.notify();
            })));
        }
        prefs = prefs.child(srow(c, "Unpair").desc("Neither machine reaches the other's sessions anymore. Pair again to reconnect.").control(button(c, SharedString::from(format!("connect-unpair-{peer}")), Some(IconName::Unlink), "Unpair…", Look::Danger, true).on_click(cx.listener(move |this, _, window, cx| {
            let target = target.clone();
            this.confirm(&format!("Unpair {name}"), format!("{name} and this machine will no longer reach each other's sessions. Pair again to reconnect."), "Unpair", window, cx, move |this, cx| {
                if let Some(connect) = crate::connect::get() {
                    connect.revoke(&target);
                }
                this.connect_page.result = None;
                this.connect_page.selected = None;
                cx.notify();
            });
        }))));
        out.child(div().pt(SP_4).flex().flex_col().gap(SP_4).child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Preferences")).child(prefs))
    }

    /// A machine's sessions: what each agent there is doing, newest first.
    fn connect_sessions(&mut self, m: &MachineView, mirror: &super::connect_ui::Mirror, c: Colors, cx: &mut Context<Self>) -> Div {
        use crate::model::AgentStatus as S;
        let mut panes: Vec<&super::connect_ui::RemotePane> = mirror.panes.iter().filter(|p| !p.archived && !p.orchestrator).collect();
        panes.sort_by_key(|p| match p.status {
            S::NeedsInput => 0,
            S::Working => 1,
            S::Error => 2,
            S::Done => 3,
            _ => 4,
        });
        let total = panes.len();
        let sessions = self.machine_sessions(&m.peer);
        let head = div().flex().items_center().gap(SP_5)
            .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Sessions"))
            .child(mx::sessions_line(c, sessions, T_XS).flex_1());
        if total == 0 {
            return div().flex().flex_col().gap(SP_4).child(head).child(card(c).px(SP_7).py(SP_6).text_size(T_SM).text_color(c.subtle).child("Nothing running there. Start a thread on it with New thread."));
        }
        let mut list = rows(c);
        for p in panes.iter().take(6) {
            let (color, word) = match p.status {
                S::Working => (c.accent, "Working"),
                S::NeedsInput => (c.warning, "Needs you"),
                S::Done => (c.success, "Done"),
                S::Error => (c.danger, "Failed"),
                _ => (c.subtle, "Idle"),
            };
            let place = [Some(p.workspace.clone()), p.branch.clone().or(p.head.clone())].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let (peer, pane) = (m.peer.clone(), p.id.clone());
            list = list.child(div().id(SharedString::from(format!("connect-s-{}", p.id))).flex().items_center().gap(SP_5).px(SP_5).h(px(38.0)).cursor_pointer().hover(move |d| d.bg(c.hover))
                .child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(color))
                .child(div().w(px(16.0)).flex_shrink_0().flex().justify_center().child(if p.provider == "shell" { Icon::new(IconName::SquareTerminal).size(ICON_XS).text_color(c.muted).into_any_element() } else { crate::ui::code_pickers::mark(c, &p.provider, 13.0, 1.0) }))
                .child(div().flex_1().min_w_0().truncate().text_size(T_SM).text_color(c.fg).child(if p.title.is_empty() { p.provider.clone() } else { p.title.clone() }))
                .child(div().max_w(px(200.0)).truncate().text_size(T_XS).text_color(c.subtle).child(place))
                .child(div().w(px(68.0)).flex_shrink_0().text_right().text_size(T_XS).text_color(if p.status == S::NeedsInput { c.warning } else { c.subtle }).child(word))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.update_state(cx, |s| s.settings_open = false);
                    this.open_remote_pane(&peer, &pane, window, cx);
                })));
        }
        let name = m.name.clone();
        div().flex().flex_col().gap(SP_4).child(head).child(list.border_b_1())
            .child(div().id("connect-s-all").flex().items_center().gap(SP_2).text_size(T_XS).text_color(c.accent).cursor_pointer().hover(|d| d.opacity(0.8))
                .child(if total > 6 { format!("All {total} in the sidebar") } else { "Show in the sidebar".to_string() })
                .child(Icon::new(IconName::ArrowRight).size(px(11.0)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sidebar.filter_workspace = Some(super::threads::machine_key(&name));
                    this.update_state(cx, |s| s.settings_open = false);
                })))
    }

    /// This machine: how it's doing and how paired machines reach it.
    fn connect_me(&mut self, status: &Status, c: Colors, cx: &mut Context<Self>) -> Div {
        let me = self.connect.machines.me.clone();
        let cpu: Vec<f32> = self.connect.machines.me_cpu.iter().cloned().collect();
        let form = me.as_ref().and_then(|m| m.form.clone()).unwrap_or_else(|| winfer_core::machine::form().to_string());
        let icon = mx::machine_icon(Some(&form), &status.name, false);
        let sub = me.as_ref().map(|m| format!("{} · winfer {}", m.system(), env!("CARGO_PKG_VERSION"))).unwrap_or_else(|| format!("winfer {}", env!("CARGO_PKG_VERSION")));
        let (pill_bg, pill_dot, pill_text) = if status.enabled { (alpha(c.success, 0.13), c.success, "Reachable") } else { (c.active, c.subtle, "Connect off") };
        let header = div().flex().items_center().gap(px(14.0))
            .child(mx::device_tile(c, icon, Some(if status.enabled { Reach::Up } else { Reach::Offline }), 52.0))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(SP_2)
                .child(div().flex().items_center().gap(SP_4).min_w_0()
                    .child(div().truncate().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(status.name.clone()))
                    .child(badge(c.muted, "This machine"))
                    .child(div().flex_shrink_0().flex().items_center().gap(SP_3).h(px(22.0)).px(SP_5).rounded_full().bg(pill_bg).text_size(T_XS).text_color(c.fg)
                        .child(div().size(px(7.0)).rounded_full().bg(pill_dot)).child(pill_text)))
                .child(div().truncate().text_size(T_SM).text_color(c.muted).child(sub)));

        let name_input = self.connect_page.name.clone().unwrap();
        let relay = self.connect_page.relay.clone().unwrap();
        let typed = relay.read(cx).value().trim().trim_end_matches('/').to_string();
        let can_save = !typed.is_empty() && typed != status.relay_url;
        let save_from = relay.clone();
        let enabled = status.enabled;
        let discoverable = status.discoverable;
        let mono = crate::fonts::mono(cx);
        let settings = rows(c)
            .child(srow(c, "Connect").desc("Keeps this machine reachable by the machines it's paired with.").control(self.toggle("connect-enabled", enabled, c, cx, move |_, cx| {
                if let Some(connect) = crate::connect::get() {
                    connect.set_enabled(!enabled);
                }
                cx.notify();
            })))
            .child(srow(c, "Name").desc("How paired machines see this one.").control(field(c, NAME_W).child(Input::new(&name_input).appearance(false).text_size(T_SM))))
            .child(srow(c, "Discoverable on this network").desc(match (status.lan_port, &status.lan_error) {
                (_, Some(e)) => format!("Machines nearby can ask to pair; you still confirm a code. ({e})"),
                (Some(port), None) => format!("Machines nearby can ask to pair; you still confirm a code. Port {port}."),
                (None, None) => "Machines nearby can ask to pair; you still confirm a code.".to_string(),
            }).control(self.toggle("connect-discoverable", discoverable, c, cx, move |_, cx| {
                if let Some(connect) = crate::connect::get() {
                    connect.set_discoverable(!discoverable);
                }
                cx.notify();
            })))
            .child(srow(c, "Relay URL").desc("Where pairings meet off the same network. Traffic is end-to-end encrypted.").control(div().flex().items_center().gap(SP_3)
                .child(field(c, RELAY_W).font_family(mono).child(Input::new(&relay).appearance(false).text_size(T_SM)))
                .child(button(c, "connect-relay-save", None, "Save", Look::Plain, can_save).on_click(cx.listener(move |this, _, _, cx| {
                    if !can_save {
                        return;
                    }
                    let value = save_from.read(cx).value().to_string();
                    if let Some(connect) = crate::connect::get() {
                        this.connect_page.result = Some(connect.set_relay_url(&value).map(|_| "Relay saved. New pairings meet there; existing ones stay where they met.".into()));
                    }
                    cx.notify();
                })))));
        div().flex().flex_col().gap(px(14.0))
            .child(header)
            .children(me.as_ref().and_then(|m| m.stats.as_ref()).map(|s| stat_tiles(c, s, cpu)))
            .child(div().pt(SP_4).flex().flex_col().gap(SP_4).child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Settings")).child(settings))
    }

    /// Pairing: how to start one, or the one under way.
    fn connect_pair(&mut self, status: &Status, views: &[MachineView], c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mono = crate::fonts::mono(cx);
        let now = now_ms();
        let step = match &status.pairing {
            None | Some(PairStatus::Failed { .. }) => None,
            Some(PairStatus::Waiting { .. }) => Some(0),
            Some(PairStatus::Code { .. }) => Some(1),
            Some(PairStatus::Done { .. }) => Some(2),
        };
        let title = div().flex().flex_col().gap(SP_2)
            .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("Pair a machine"))
            .child(div().text_size(T_SM).text_color(c.muted).child("Open its sessions here, and yours there. Both sides get full control, so pair only your own machines."));
        let body = match status.pairing.clone() {
            None => {
                let paste = self.connect_page.paste.clone().unwrap();
                let typed = paste.read(cx).value().trim().to_string();
                let join_from = paste.clone();
                let focus = paste.clone();
                let enabled = status.enabled;
                let method = |id: &'static str, icon: IconName, name: &'static str, text: &'static str, cx: &mut Context<Self>| {
                    super::settings_kit::card_hover(c, id).p(SP_7).gap(SP_4).when(!enabled, |d| d.opacity(0.5))
                        .child(div().size(px(34.0)).rounded(R_MD).border_1().border_color(c.border_strong).flex().items_center().justify_center().child(Icon::new(icon).size(ICON_SM).text_color(c.muted)))
                        .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(name))
                        .child(div().text_size(T_SM).text_color(c.subtle).child(text))
                        .on_click(cx.listener({
                            let focus = focus.clone();
                            move |this, _, window, cx| {
                            if !enabled {
                                return;
                            }
                            if id == "connect-m-paste" {
                                focus.update(cx, |i, cx| i.focus(window, cx));
                                return;
                            }
                            if let Some(connect) = crate::connect::get() {
                                connect.pair_create_link();
                                this.connect_page.result = None;
                                this.connect_page.server = (id == "connect-m-server").then_some(false);
                                this.connect_tick(cx);
                            }
                            cx.notify();
                        }}))
                };
                div().flex().flex_col().gap(px(14.0))
                    .child(super::settings_kit::card_grid(3, SP_5)
                        .child(method("connect-m-link", IconName::Link, "Create a pair link", "Paste it into Settings → WinferConnect on the other machine.", cx))
                        .child(method("connect-m-paste", IconName::ClipboardPaste, "Use a link or address", "Got a link from another machine, or its host:port?", cx))
                        .child(method("connect-m-server", IconName::Server, "Add a server", "One command installs winferd over SSH or in Docker and pairs it.", cx)))
                    .child(div().flex().flex_col().gap(SP_3)
                        .child(div().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Got a link?"))
                        .child(div().flex().items_center().gap(SP_3)
                            .child(field(c, 0.0).flex_1().w_auto().min_w_0().font_family(mono.clone()).child(Input::new(&paste).appearance(false).text_size(T_SM)))
                            .child(button(c, "connect-join", None, "Pair", Look::Primary, enabled && !typed.is_empty()).on_click(cx.listener(move |this, _, _, cx| {
                                let text = join_from.read(cx).value().to_string();
                                this.connect_join(&text, cx);
                            })))))
                    .when(!status.nearby.is_empty(), |d| d.child(div().text_size(T_XS).text_color(c.subtle).child(format!("{} nearby on this network: pair {} from the list.", status.nearby.len(), if status.nearby.len() == 1 { "it" } else { "them" }))))
            }
            Some(PairStatus::Waiting { side, link, expires_at }) => {
                let left = expires_at.map(|x| x.saturating_sub(now) / 1000).unwrap_or(0);
                let countdown = div().flex_shrink_0().font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(format!("expires in {}:{:02}", left / 60, left % 60));
                let cancel = button(c, "connect-cancel", None, "Cancel", Look::Plain, true).on_click(cx.listener(|_, _, _, cx| {
                    if let Some(connect) = crate::connect::get() {
                        connect.pair_cancel();
                    }
                    cx.notify();
                }));
                self.connect_tick(cx);
                let waiting = |text: &'static str| div().flex().items_center().gap(SP_4).text_size(T_SM).text_color(c.muted)
                    .child(super::updates_ui::spinning_icon(IconName::LoaderCircle, 13.0, Some(c.warning), "connect-wait-spin"))
                    .child(div().flex_1().child(text));
                let copy_box = |text: String, id: &'static str, toast: &'static str, cx: &mut Context<Self>| {
                    let copy = text.clone();
                    div().flex().items_center().gap(SP_4).pl(SP_6).pr(SP_2).py(SP_2).rounded(R_SM).border_1().border_color(c.border_strong)
                        .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.muted).child(text))
                        .child(button(c, id, Some(IconName::Copy), "Copy", Look::Ghost, true).on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            this.toast(toast, cx);
                        })))
                };
                if side == "host" && let Some(docker) = self.connect_page.server {
                    // Add a server: the command that installs winferd there and pairs it.
                    let command = server_command(&link.unwrap_or_default(), docker);
                    let tab = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
                        div().id(id).px(SP_5).h(H_BTN_SM).flex().items_center().rounded(R_SM).cursor_pointer().text_size(T_SM)
                            .when(on, |d| d.bg(c.active).text_color(c.fg)).when(!on, |d| d.text_color(c.muted))
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.connect_page.server = Some(id == "server-docker");
                                cx.notify();
                            }))
                    };
                    let check = |text: &'static str, done: bool| div().flex().items_center().gap(SP_4).text_size(T_SM).text_color(if done { c.fg } else { c.muted })
                        .child(div().size(px(16.0)).flex_shrink_0().rounded_full().border_1().border_color(if done { c.success } else { c.border_strong }).flex().items_center().justify_center()
                            .when(done, |d| d.bg(alpha(c.success, 0.15)).child(Icon::new(IconName::Check).size(px(10.0)).text_color(c.success))))
                        .child(text);
                    card(c).gap(px(14.0)).p(SP_7)
                        .child(div().flex().items_center().gap_2()
                            .child(Icon::new(IconName::Server).size(ICON_SM).text_color(c.muted))
                            .child(div().flex_1().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Add a server"))
                            .child(div().flex().gap(SP_1).p(SP_1).rounded(R_MD).border_1().border_color(c.border)
                                .child(tab("server-script", "Linux / macOS", !docker, cx))
                                .child(tab("server-docker", "Docker", docker, cx))))
                        .child(div().text_size(T_SM).text_color(c.subtle).child(if docker {
                            "Run this on the server. It pairs by itself; `docker logs winferd` shows the code. Add -e WINFERD_AGENTS=claude,codex to install agents."
                        } else {
                            "Run this on the server (over SSH). It installs winferd to ~/.local/bin, runs it as your user's service and prints the same code as here."
                        }))
                        .child(copy_box(command, "connect-copy-server", "Command copied", cx))
                        .child(div().flex().flex_col().gap(SP_3)
                            .child(check("Pair link made", true))
                            .child(check("winferd installed and started on the server", false))
                            .child(check("Codes compared on both sides", false)))
                        .child(div().flex().items_center().gap_2().child(waiting("Waiting for the server…")).child(countdown).child(cancel))
                        .child(div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.warning).child(Icon::new(IconName::TriangleAlert).size(ICON_XS)).child("The command holds a one-time link with full control: only run it on your own servers."))
                } else if side == "host" {
                    card(c).gap(px(14.0)).p(SP_7)
                        .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Paste this link on the other machine"))
                        .child(div().text_size(T_SM).text_color(c.subtle).child("Settings → WinferConnect → Pair a machine → Use a link, or on a server: winferd pair '<link>'. Both screens then show a code to compare."))
                        .child(copy_box(link.unwrap_or_default(), "connect-copy", "Pair link copied", cx))
                        .child(div().flex().items_center().gap_2().child(waiting("Waiting for the other machine…")).child(countdown).child(cancel))
                        .child(div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.warning).child(Icon::new(IconName::TriangleAlert).size(ICON_XS)).child("Whoever has this link can pair with full control: only paste it on your own machines."))
                } else {
                    card(c).flex_row().items_center().gap(SP_6).px(SP_7).py(SP_6)
                        .child(waiting("Reaching the other machine…"))
                        .child(countdown)
                        .child(cancel)
                }
            }
            Some(PairStatus::Code { code, peer_name, peer_kind, confirmed, incoming }) => {
                let what = if peer_kind == Kind::Server { "server" } else { "machine" };
                let heading = if incoming { format!("The {what} {peer_name} wants to pair") } else { format!("Pair with the {what} {peer_name}?") };
                let digits = div().flex().items_center().gap(SP_2).children(code.chars().map(|ch| {
                    if ch == ' ' {
                        div().w(SP_5)
                    } else {
                        div().w(px(36.0)).h(px(46.0)).flex().items_center().justify_center().rounded(R_MD).border_1().border_color(c.border_strong)
                            .font_family(mono.clone()).text_size(px(24.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(ch.to_string())
                    }
                }));
                card(c).gap(px(16.0)).p(SP_7)
                    .child(div().flex().items_center().gap(SP_5)
                        .child(mx::device_tile(c, mx::machine_icon(None, &peer_name, peer_kind == Kind::Server), None, 36.0))
                        .child(div().flex_1().min_w_0().flex().flex_col().gap_1()
                            .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(heading))
                            .child(div().text_size(T_SM).text_color(c.subtle).child(if peer_kind == Kind::Server {
                                "Check that the server printed the same code."
                            } else {
                                "Check that the other screen shows the same code, then confirm on both."
                            }))))
                    .child(div().flex().justify_center().py(SP_4).child(digits))
                    .child(div().flex().items_center().justify_end().gap_2()
                        .child(button(c, "connect-cancel", None, "They don't match", Look::Plain, true).on_click(cx.listener(|_, _, _, cx| {
                            if let Some(connect) = crate::connect::get() {
                                connect.pair_cancel();
                            }
                            cx.notify();
                        })))
                        .child(button(c, "connect-confirm", Some(IconName::Check), if confirmed { "Waiting for the other side…" } else { "Codes match" }, Look::Primary, !confirmed).on_click(cx.listener(move |_, _, _, cx| {
                            if !confirmed && let Some(connect) = crate::connect::get() {
                                connect.pair_confirm();
                            }
                            cx.notify();
                        }))))
            }
            Some(PairStatus::Done { peer_name }) => {
                let found = views.iter().find(|m| m.name == peer_name).map(|m| m.peer.clone());
                card(c).items_center().gap(SP_5).px(SP_7).py(px(26.0))
                    .child(div().size(px(44.0)).rounded_full().bg(alpha(c.success, 0.14)).flex().items_center().justify_center().child(Icon::new(IconName::Check).size(px(20.0)).text_color(c.success)))
                    .child(div().text_size(T_LG).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(format!("Paired with {peer_name}")))
                    .child(div().text_size(T_SM).text_color(c.subtle).child("Its sessions show in the sidebar as threads. Start one there from New thread."))
                    .child(div().flex().gap_2().mt(SP_3)
                        .child(button(c, "connect-dismiss", None, "Pair another", Look::Plain, true).on_click(cx.listener(|_, _, _, cx| {
                            if let Some(connect) = crate::connect::get() {
                                connect.pair_dismiss();
                            }
                            cx.notify();
                        })))
                        .child(button(c, "connect-open-paired", None, format!("Open {peer_name}"), Look::Primary, found.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(connect) = crate::connect::get() {
                                connect.pair_dismiss();
                            }
                            this.connect_page.selected = found.clone();
                            cx.notify();
                        }))))
            }
            Some(PairStatus::Failed { error }) => result_banner(c, &Err(error), Some(
                button(c, "connect-dismiss", None, "Try again", Look::Plain, true).on_click(cx.listener(|_, _, _, cx| {
                    if let Some(connect) = crate::connect::get() {
                        connect.pair_dismiss();
                    }
                    cx.notify();
                })).into_any_element(),
            )),
        };
        let _ = window;
        div().flex().flex_col().gap(px(16.0))
            .child(title)
            .children(step.map(|s| stepper(c, s)))
            .child(body)
    }
}

/// An agent's mark, as the Agents page shows it.
fn settings_more_mark(c: Colors, provider: &str) -> Div {
    super::settings_more::agent_mark(c, provider, 20.0)
}

/// One of a machine's numbers: its label, the value, a meter or sparkline, a line under it.
fn stat_tile(c: Colors, icon: Icon, label: &str, value: String, unit: Option<String>, viz: Option<AnyElement>, foot: String) -> Div {
    card(c).px(SP_6).pt(SP_6).pb(SP_5).gap(SP_3).min_w_0()
        .child(div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.subtle).child(icon.size(ICON_XS)).child(label.to_string()))
        .child(div().flex().items_baseline().gap(SP_2).min_w_0()
            .child(div().text_size(T_XL).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).whitespace_nowrap().child(value))
            .children(unit.map(|u| div().truncate().text_size(T_SM).text_color(c.muted).child(u))))
        .child(div().h(px(24.0)).flex().flex_col().justify_end().children(viz))
        .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(foot))
}

/// A machine's CPU, memory, disk, and battery (or uptime), side by side.
fn stat_tiles(c: Colors, s: &Stats, cpu: Vec<f32>) -> Div {
    let mut tiles = Vec::new();
    let pct = s.cpu_pct();
    let cpu_viz = if cpu.len() > 1 {
        div().size_full().child(mx::sparkline(cpu, Some(100.0), c.accent, true)).into_any_element()
    } else {
        mx::meter(c, pct.unwrap_or(0.0), mx::level_color(pct.unwrap_or(0.0), c), 4.0).into_any_element()
    };
    tiles.push(stat_tile(c, Icon::new(IconName::Cpu), "CPU", pct.map_or("—".into(), |p| format!("{p:.0}")), pct.map(|_| "%".into()), Some(cpu_viz), match s.load {
        Some(l) => format!("load {l:.2} · {} cores", s.cpus),
        None => format!("{} cores", s.cpus),
    }));
    if let Some((used, total)) = s.mem {
        let p = (used / total * 100.0) as f32;
        tiles.push(stat_tile(c, Icon::new(IconName::MemoryStick), "Memory", format!("{:.1}", used / 1e9), Some(format!("/ {:.0} GB", total / 1e9)), Some(mx::meter(c, p, mx::level_color(p, c), 4.0).into_any_element()), format!("{p:.0}% used")));
    }
    if let Some((used, total)) = s.disk {
        let p = (used / total * 100.0) as f32;
        tiles.push(stat_tile(c, Icon::new(IconName::HardDrive), "Disk", format!("{p:.0}"), Some("%".into()), Some(mx::meter(c, p, mx::level_color(p, c), 4.0).into_any_element()), format!("{} free of {}", mx::gb(total - used).trim_end_matches(" GB"), mx::gb(total))));
    }
    if let Some(b) = &s.battery {
        let p = b.percent as f32;
        let icon = match (b.charging, b.percent) {
            (true, _) => IconName::BatteryCharging,
            (_, 80..) => IconName::BatteryFull,
            (_, 40..) => IconName::BatteryMedium,
            (_, 16..) => IconName::BatteryLow,
            _ => IconName::BatteryWarning,
        };
        let color = if b.charging || b.plugged { c.success } else if b.percent <= 15 { c.danger } else if b.percent <= 30 { c.warning } else { c.accent };
        tiles.push(stat_tile(c, Icon::new(icon), "Battery", b.percent.to_string(), Some("%".into()), Some(mx::meter(c, p, color, 4.0).into_any_element()), mx::battery_text(b)));
    } else if let Some(up) = s.uptime {
        tiles.push(stat_tile(c, Icon::new(IconName::Clock), "Uptime", mx::uptime(up), None, None, "since it started".into()));
    }
    super::settings_kit::card_grid(tiles.len().clamp(1, 4), SP_5).children(tiles)
}

/// A link's round trips over the last minutes, with its median and 95th percentile.
fn latency_card(c: Colors, m: &MachineView, rtt: Vec<f32>) -> Div {
    let mut sorted = rtt.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let pick = |q: f32| sorted.get(((sorted.len() as f32 - 1.0) * q).round() as usize).cloned();
    let (p50, p95) = (pick(0.5), pick(0.95));
    let top = sorted.last().cloned().unwrap_or(1.0).max(4.0) * 1.25;
    let span = (rtt.len().saturating_sub(1) as f32 * 2.5) as u64;
    let start = if span >= 90 { format!("{} min ago", (span + 30) / 60) } else { format!("{span} s ago") };
    let color = if matches!(m.via, Some("LAN" | "Direct")) { c.success } else { c.accent };
    let legend = |label: &str, value: String| div().flex().items_center().gap(SP_2).child(div().text_color(c.subtle).child(label.to_string())).child(div().text_color(c.fg).child(value));
    let chart = if rtt.len() > 1 {
        let grid = |top_pct: f32| div().absolute().left_0().right_0().top(relative(top_pct)).h(px(1.0)).bg(c.border);
        div().relative().h(px(84.0)).w_full()
            .child(grid(0.0)).child(grid(0.5)).child(grid(1.0))
            .child(div().absolute().top(px(2.0)).right_0().text_size(px(10.0)).text_color(c.subtle).child(format!("{top:.0} ms")))
            .child(div().absolute().inset_0().child(mx::sparkline(rtt, Some(top), color, true)))
            .into_any_element()
    } else {
        div().h(px(84.0)).flex().items_center().justify_center().text_size(T_SM).text_color(c.subtle).child("Measuring…").into_any_element()
    };
    card(c).px(SP_7).pt(SP_6).pb(SP_5).gap(SP_4)
        .child(div().flex().items_center().gap(SP_6).text_size(T_XS)
            .child(div().flex_1().flex().items_center().gap(SP_3)
                .child(div().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Round trip"))
                .child(div().flex().items_center().gap(SP_2).text_color(c.subtle).child(div().size(px(7.0)).rounded_full().bg(color)).child(m.via.unwrap_or("LAN"))))
            .children(p50.map(|v| legend("median", format!("{v:.0} ms"))))
            .children(p95.map(|v| legend("p95", format!("{v:.0} ms")))))
        .child(chart)
        .child(div().flex().justify_between().text_size(px(10.0)).text_color(c.subtle).child(start).child("now"))
}

/// Pairing's three steps, the current one lit.
fn stepper(c: Colors, at: usize) -> Div {
    let steps = ["Link", "Compare codes", "Paired"];
    let mut row = div().flex().items_center().gap(SP_4);
    for (i, name) in steps.iter().enumerate() {
        let (done, on) = (i < at || at == 2, i == at);
        if i > 0 {
            row = row.child(div().flex_1().h(px(1.0)).bg(if i <= at { alpha(c.accent, 0.6) } else { c.border }));
        }
        row = row.child(div().flex().items_center().gap(SP_3).flex_shrink_0()
            .child(div().size(px(20.0)).rounded_full().flex().items_center().justify_center().text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD)
                .when(done, |d| d.bg(c.accent).text_color(c.on_accent).child(Icon::new(IconName::Check).size(px(11.0))))
                .when(!done && on, |d| d.border_1().border_color(c.accent).text_color(c.accent).child((i + 1).to_string()))
                .when(!done && !on, |d| d.border_1().border_color(c.border_strong).text_color(c.subtle).child((i + 1).to_string())))
            .child(div().text_size(T_SM).text_color(if done || on { c.fg } else { c.subtle }).child(name.to_string())));
    }
    row
}

#[cfg(test)]
mod tests {
    #[test]
    fn server_commands_carry_the_link() {
        let link = "winfer-connect:#p=abc";
        assert_eq!(super::server_command(link, false), "curl -fsSL https://winfer.danehub.com/install.sh | sh -s -- --pair 'winfer-connect:#p=abc'");
        assert!(super::server_command(link, true).contains("-e WINFERD_PAIR='winfer-connect:#p=abc' ghcr.io/rickydane/winferd"));
    }
}
