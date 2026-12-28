//! Servers being ordered and set up, as cards in the chat that asked for them: the question, how far
//! it is, and what came of it. The setups themselves are `winfer_core::cloud::setup`; the clicks go to
//! `settings_cloud.rs`. Mockup: mockups/server-setup.

use super::settings_integrations::{HETZNER, INSTABOX, VULTR, WINFEROS, logo};
use crate::code::state::Item;
use crate::theme::{Colors, R_LG, R_MD, SP_3, SP_4, SP_5, SP_6, T_MD, T_SM};
use crate::ui::code_view::{CodeView, Env, enter};
use crate::assets::AppIcon;
use crate::ui::code_pickers;
use crate::ui::kit::{Look, Size as BtnSize, btn, labeled};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use winfer_core::cloud::api::Provider;
use winfer_core::cloud::setup::{PARTS, Setup, Setups, State, Trouble, total};

/// A click on a card (the setup's id), handled by `Root::server_card_clicked`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ServerCardEvent {
    Answer(String, bool),
    Again(String),
    SendLogins(String),
    Delete(String),
    Open(String),
    CopySsh(String),
}

thread_local! {
    static SETUPS: RefCell<Option<Setups>> = const { RefCell::new(None) };
    /// Bumped with every change, so that rows showing one are measured again.
    static REVISION: Cell<u64> = const { Cell::new(0) };
    /// What chats on paired machines ask now, by machine and pane there: the machine that runs the
    /// chat orders, but the user may be at this one.
    static ELSEWHERE: RefCell<HashMap<(String, String), Setup>> = RefCell::new(HashMap::new());
}

/// `pane` on `peer` asks about `setup` now (None: about nothing). True if that's new.
pub(super) fn asks_there(peer: &str, pane: &str, setup: Option<&Setup>) -> bool {
    let key = (peer.to_string(), pane.to_string());
    ELSEWHERE.with(|e| {
        let mut e = e.borrow_mut();
        if e.get(&key) == setup {
            return false;
        }
        match setup {
            Some(s) => e.insert(key, s.clone()),
            None => e.remove(&key),
        };
        true
    })
}

/// `peer`'s panes are these now: what closed ones asked is gone.
pub(super) fn panes_there(peer: &str, panes: &[&str]) {
    ELSEWHERE.with(|e| e.borrow_mut().retain(|(p, pane), _| p != peer || panes.contains(&pane.as_str())));
}

/// The machine and the pane there that ask about the setup `id`.
pub(super) fn asked_by(id: &str) -> Option<(String, String)> {
    ELSEWHERE.with(|e| e.borrow().iter().find(|(_, s)| s.id == id).map(|(at, _)| at.clone()))
}

/// The card of what `pane` on `peer` asks, for its chat shown here.
pub(crate) fn there(env: &Env, peer: &str, pane: &str) -> Option<AnyElement> {
    let setup = ELSEWHERE.with(|e| e.borrow().get(&(peer.to_string(), pane.to_string())).cloned())?;
    let key = format!("there-{}", setup.id);
    Some(row(env, &key, vec![setup]))
}

fn file() -> PathBuf {
    winfer_core::backend::data_dir().join("server-setups.json")
}

pub(super) fn read<T>(f: impl FnOnce(&Setups) -> T) -> T {
    SETUPS.with(|s| f(s.borrow_mut().get_or_insert_with(|| if cfg!(test) { Setups::default() } else { Setups::load(&file(), |p, name| winfer_core::cloud::get().knows(p, name)) })))
}

pub(super) fn change<T>(f: impl FnOnce(&mut Setups) -> T) -> T {
    read(|_| ());
    REVISION.set(REVISION.get() + 1);
    SETUPS.with(|s| f(s.borrow_mut().as_mut().expect("just read")))
}

/// After what has to outlive winfer; a lost file only costs the cards.
pub(super) fn save() {
    if !cfg!(test) {
        let _ = read(|s| s.save(&file()));
    }
}

pub(crate) fn revision() -> u64 {
    REVISION.get()
}

pub(crate) fn is_cloud(name: &str) -> bool {
    name.strip_suffix(super::settings_cloud::TOOL).is_some_and(|before| before.is_empty() || before.ends_with(" · ") || before.ends_with("__"))
}

/// The setup a tool row stands for.
pub(crate) fn of(item: &Item) -> Option<Setup> {
    let Item::Tool { name, input, output, started, ended, .. } = item else { return None };
    if !is_cloud(name) || (ended.is_some() && output.is_empty()) {
        return None;
    }
    let text = |key: &str| input[key].as_str().unwrap_or_default();
    read(|s| s.of_call(text("action"), text("name"), started.saturating_sub(5000), output).cloned())
}

/// "1:07"
pub(super) fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
}

pub(super) fn provider_logo(p: Provider, size: f32) -> AnyElement {
    logo(match p { Provider::Hetzner => &HETZNER, Provider::Vultr => &VULTR, Provider::Instabox => &INSTABOX }, size)
}

/// Whether a monthly price is none.
pub(super) fn free(price: &str) -> bool {
    matches!(price, "$0" | "$0.00" | "free")
}

/// "$40/month", or "Free".
pub(super) fn a_month(price: &str) -> String {
    if free(price) { "Free".into() } else { format!("{price}/month") }
}

/// When a server at instabox pauses; its `free` plan also ends long runs.
pub(super) fn pausing(free: bool) -> &'static str {
    if free {
        "After 30 idle minutes, and after 2 to 8 hours of running. It's offline then until you wake it."
    } else {
        "After 30 idle minutes. It costs next to nothing then, and is offline until you wake it."
    }
}

/// Some text of the facts, with a logo before its first line.
fn marked(mark: Option<AnyElement>, text: impl IntoElement) -> AnyElement {
    div().flex().items_start().gap(px(7.0)).children(mark.map(|m| div().h(px(FACT_LINE)).flex_shrink_0().flex().items_center().child(m)))
        .child(div().flex_1().min_w_0().child(text)).into_any_element()
}

/// The height of a line of the facts, and how large the logos in it are.
const FACT_LINE: f32 = 19.0;
const FACT_MARK: f32 = 14.0;

/// The WinferOS a server gets, and what it's made from there: "WinferOS 2.1-5 · full custom image".
fn gets(p: Option<Provider>, os: Option<&str>) -> AnyElement {
    let made = p.map(|p| format!(" · {}", made_from(p))).unwrap_or_default();
    marked(Some(logo(&WINFEROS, FACT_MARK)), format!("{}{made}", os_name(os)))
}

/// What WinferOS is put on there.
pub(super) fn made_from(p: Provider) -> &'static str {
    match p {
        Provider::Vultr | Provider::Instabox => "full custom image",
        Provider::Hetzner => "modified Debian 13",
    }
}

pub(super) fn os_logo(size: f32) -> AnyElement {
    logo(&WINFEROS, size)
}

fn os_name(version: Option<&str>) -> String {
    version.map_or("WinferOS".into(), |v| format!("WinferOS {v}"))
}

fn billing(p: Option<Provider>, free: bool) -> AnyElement {
    marked(p.map(|p| provider_logo(p, FACT_MARK)), bill_text(p, free))
}

pub(super) fn bill_text(p: Option<Provider>, free: bool) -> String {
    match p {
        Some(Provider::Instabox) if free => "Free on your instabox plan".to_string(),
        Some(Provider::Instabox) => "To your instabox account while it runs, out of your plan's credits first".into(),
        p => format!("To your {} account, from the order until you delete it", p.map_or("cloud", |p| p.name())),
    }
}

/// The agent or git host of a sign-in ("Codex: Work"), and what it's called there.
fn login_of(name: &str) -> (&str, &str) {
    match name.split_once(": ") {
        Some(("Claude", label)) => ("claude", label),
        Some(("Codex", label)) => ("codex", label),
        Some(("Antigravity", label)) => ("agy", label),
        Some(("Git", label)) if label.starts_with("github.com ") => ("github", label),
        Some(("Git", label)) => ("git", label),
        _ => ("", name),
    }
}

/// The sign-ins by service, in the order the services come first.
fn by_service(names: &[String]) -> Vec<(&str, String)> {
    let mut all: Vec<(&str, String)> = Vec::new();
    for (of, label) in names.iter().map(|n| login_of(n)) {
        match all.iter_mut().find(|a| a.0 == of) {
            Some((_, labels)) => *labels = format!("{labels}, {label}"),
            None => all.push((of, label.to_string())),
        }
    }
    all
}

/// The sign-ins a server gets, after each service's logo; `kept`: also says for how long.
pub(super) fn sign_ins(c: Colors, names: &[String], kept: bool) -> AnyElement {
    if names.is_empty() {
        return "None: there are no Claude, Codex, Antigravity or git logins here".into_any_element();
    }
    let list = div().flex().flex_wrap().gap_x(px(14.0)).children(by_service(names).into_iter().map(|(of, labels)| {
        let icon = |i: IconName| Icon::new(i).size(px(FACT_MARK)).flex_shrink_0().text_color(c.fg).into_any_element();
        let mark = match of {
            "" => None,
            "github" => Some(icon(IconName::Github)),
            "git" => Some(icon(IconName::GitBranch)),
            agent => Some(code_pickers::mark(c, agent, FACT_MARK, 1.0)),
        };
        // Many accounts go on in further lines.
        div().min_w_0().max_w_full().flex().items_start().gap(px(6.0)).children(mark.map(|m| div().h(px(FACT_LINE)).flex_shrink_0().flex().items_center().child(m))).child(div().min_w_0().child(labels))
    }));
    div().child(list).when(kept, |d| d.child(div().text_color(c.muted).child("Kept in step with this machine until it's deleted or unpaired"))).into_any_element()
}

/// The button that orders a server.
pub(super) fn order_button(c: Colors, id: impl Into<ElementId>, label: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    btn(c, id, Look::Primary, BtnSize::Md, enabled).child(Icon::new(AppIcon::Cart).size(BtnSize::Md.icon())).child(label.into())
}

fn mark(p: Option<Provider>, c: Colors, size: f32) -> Div {
    div().size(px(size)).flex_shrink_0().flex().items_center().justify_center().rounded(R_MD).bg(Hsla { a: 0.06, ..c.fg }).children(p.map(|p| provider_logo(p, (size * 0.53).round())))
}

/// How far along it is: a segment for each part, about as wide as it's long. With `now`, also their
/// names, how long each took so far, and the total.
pub(super) fn rail(c: Colors, s: &Setup, width: f32, now_ms: Option<u64>) -> Div {
    const TOTAL: f32 = 44.0;
    let names = now_ms.is_some();
    const SHARE: [f32; PARTS.len()] = [0.8, 1.0, 1.7, 0.7, 1.0];
    let gap = if names { 6.0 } else { 4.0 };
    let unit = (width - gap * (PARTS.len() - 1) as f32 - if names { gap + TOTAL } else { 0.0 }).max(0.0) / SHARE.iter().sum::<f32>();
    let (at, over, failed) = (s.part(), matches!(s.state, State::Ready { .. }), matches!(s.state, State::Failed { .. }));
    div().w(px(width)).flex().gap(px(gap)).children(PARTS.iter().enumerate().map(|(i, name)| {
        let w = unit * SHARE[i];
        let now = i == at && !over;
        let bar = div().relative().w_full().h(px(4.0)).rounded(px(2.0)).overflow_hidden();
        let bar = match (now, failed) {
            _ if i < at || over => bar.bg(c.accent),
            (true, true) => bar.bg(c.danger),
            (true, false) => bar.bg(Hsla { a: 0.25, ..c.accent }).child(
                div().absolute().top_0().h_full().w(px(w * 0.45)).rounded(px(2.0)).bg(c.accent)
                    .with_animation(SharedString::from(format!("{}-{i}-{names}", s.id)), Animation::new(Duration::from_millis(3000)).repeat().with_max_fps(30.0), move |d, t| {
                        // There and back, slowing down at the ends.
                        let there = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
                        d.left(px(w * 0.55 * there))
                    }),
            ),
            _ => bar.bg(Hsla { a: 0.1, ..c.fg }),
        };
        let color = if now && failed { c.danger } else if now { c.fg } else { c.muted };
        div().w(px(w)).flex_shrink_0().flex().flex_col().gap(SP_3).child(bar)
            .when_some(now_ms, |d, ms| d.child(div().text_size(T_SM).text_color(color).when(now, |d| d.font_weight(FontWeight::MEDIUM))
                .child(div().truncate().child(*name))
                // (Its line is there from the start, so the card doesn't grow.)
                .child(div().truncate().child(s.part_took(i, ms).map_or("\u{2013}".into(), clock)))))
    })).when_some(now_ms, |d, ms| d.child(div().w(px(TOTAL)).flex_shrink_0().flex().flex_col().items_end().gap(SP_3).child(div().h(px(4.0)))
        .child(div().flex().flex_col().items_end().text_size(T_SM).text_color(c.fg).font_weight(FontWeight::MEDIUM).child("Total").child(clock(s.took(ms))))))
}

struct Draw<'a> {
    c: Colors,
    env: &'a Env,
    s: &'a Setup,
}

impl Draw<'_> {
    fn button(&self, id: &str, label: impl Into<SharedString>, look: Look, event: ServerCardEvent) -> AnyElement {
        self.sends(labeled(self.c, SharedString::from(format!("{id}-{}", self.s.id)), None, label, look, BtnSize::Md, true), event)
    }

    fn sends(&self, button: Stateful<Div>, event: ServerCardEvent) -> AnyElement {
        let view: WeakEntity<CodeView> = self.env.view.clone();
        button
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |_, cx| cx.emit(event.clone()));
            })
            .into_any_element()
    }

    fn steps_key(&self) -> String {
        format!("steps-{}", self.s.id)
    }

    fn steps_open(&self) -> bool {
        self.env.open(&self.steps_key(), false)
    }

    fn steps_button(&self) -> AnyElement {
        let (view, key, open) = (self.env.view.clone(), self.steps_key(), self.steps_open());
        labeled(self.c, SharedString::from(key.clone()), None, if open { "Hide steps" } else { "Show steps" }, Look::Ghost, BtnSize::Md, true)
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.toggle(&key, open, cx));
            })
            .into_any_element()
    }

    fn head(&self) -> Div {
        let (c, s) = (self.c, self.s);
        let month = a_month(&s.price);
        let (top, color, below) = match &s.state {
            State::Asking if s.again => (if s.update { "Update?" } else { "Set up again?" }.to_string(), c.fg, String::new()),
            State::Running if s.price.is_empty() => (if s.update { "Updating" } else { "Setting up" }.to_string(), c.fg, String::new()),
            State::Asking | State::Running => (month, c.fg, if free(&s.price) { "" } else if s.taxed { "with tax" } else { "plus tax" }.to_string()),
            State::Ready { .. } => ("Ready".to_string(), c.success, String::new()),
            State::Failed { there: false, .. } if !s.again => ("Not ordered".to_string(), c.danger, String::new()),
            State::Failed { .. } => ("Not ready".to_string(), c.danger, String::new()),
            State::Declined => (if s.again { "Not changed" } else { "Not ordered" }.to_string(), c.muted, String::new()),
            State::Deleted => ("Deleted".to_string(), c.muted, String::new()),
        };
        let facts = [s.place.as_str(), s.size.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        div().flex().items_center().gap(SP_6).px(px(16.0)).py(px(14.0))
            .child(mark(s.provider(), c, 34.0))
            .child(div().flex_1().min_w_0()
                .child(div().truncate().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(s.name.clone()))
                .child(div().truncate().text_size(T_SM).text_color(c.muted).child(facts)))
            .child(div().flex_shrink_0().flex().flex_col().items_end().text_size(T_MD)
                .child(div().text_color(color).child(top))
                .when(!below.is_empty(), |d| d.child(div().text_size(T_SM).text_color(c.muted).child(below))))
    }

    /// Lines under the server's name.
    fn facts(&self, lines: Vec<(&'static str, AnyElement)>) -> Div {
        let c = self.c;
        div().flex().flex_col().gap(px(5.0)).pl(px(62.0)).pr(px(16.0)).text_size(T_SM).children(lines.into_iter().map(|(what, text)| {
            div().flex().gap(SP_6).child(div().w(px(56.0)).flex_shrink_0().text_color(c.muted).child(what)).child(div().flex_1().min_w_0().text_color(c.fg).child(text))
        }))
    }

    fn foot(&self, text: Div, buttons: Vec<AnyElement>) -> Div {
        div().flex().flex_wrap().items_center().gap(SP_4).min_h(px(46.0)).px(px(16.0)).py(SP_4).mt(SP_6).border_t_1().border_color(self.c.border)
            .child(text.flex_1().min_w(px(160.0)).text_size(T_SM).text_color(self.c.muted))
            // Together on a line of their own when there's no room beside the text.
            .when(!buttons.is_empty(), |d| d.child(div().ml_auto().flex().flex_wrap().justify_end().gap(SP_4).children(buttons)))
    }

    fn steps(&self) -> Div {
        let (c, s) = (self.c, self.s);
        const SAID: [&str; PARTS.len()] = ["Ordering the server", "Waiting for the server to start", "Putting WinferOS on it", "Pairing it with winfer", "Sending your sign-ins"];
        let over = matches!(s.state, State::Ready { .. });
        div().border_t_1().border_color(c.border).px(px(16.0)).py(SP_5).flex().flex_col().gap(SP_3).text_size(T_SM).children(SAID.iter().enumerate().map(|(i, said)| {
            let (done, now) = (i < s.part() || over, i == s.part() && !over);
            let (sign, color) = if done { ("✓", c.success) } else if now { ("›", c.fg) } else { ("·", c.subtle) };
            let took = s.part_took(i, self.env.now).map(clock);
            div().flex().gap(SP_5).text_color(if now { c.fg } else { c.muted })
                .child(div().w(px(14.0)).flex_shrink_0().text_center().text_color(color).child(sign))
                .child(div().flex_1().min_w_0().child(*said))
                .children(took)
        })).child(div().flex().gap(SP_5).pt(SP_3).border_t_1().border_color(c.border).text_color(c.fg).font_weight(FontWeight::MEDIUM)
            .child(div().w(px(14.0)).flex_shrink_0()).child(div().flex_1().child("Total")).child(clock(s.took(self.env.now))))
    }

    fn card(&self) -> Div {
        use ServerCardEvent::*;
        let (c, s) = (self.c, self.s);
        let id = || s.id.clone();
        let bold = |text: String| div().text_color(c.fg).font_weight(FontWeight::MEDIUM).child(text);
        let card = frame(c).child(self.head());
        let rail = || div().px(px(16.0)).child(rail(c, s, (self.env.width - 34.0).max(120.0), Some(self.env.now)));
        let costs = || div().child(match s.provider() {
            // Another winfer ordered it.
            _ if s.price.is_empty() => String::new(),
            _ if free(&s.price) => "Free on your plan. It pauses when idle.".to_string(),
            Some(Provider::Instabox) if s.pauses => format!("{}/month while it runs. It pauses when idle.", s.price),
            Some(Provider::Instabox) => format!("{}/month while it runs", s.price),
            _ => format!("{}/month until you delete it", s.price),
        });
        match &s.state {
            State::Asking => {
                let what = if s.again { marked(Some(logo(&WINFEROS, FACT_MARK)), format!("{} · work there stays", os_name(s.os.as_deref()))) } else { gets(s.provider(), s.os.as_deref()) };
                let mut lines = vec![("Gets", what), ("Sign-ins", sign_ins(c, &s.logins, true))];
                if !s.again {
                    if s.pauses {
                        lines.push(("Pauses", pausing(free(&s.price)).into_any_element()));
                    }
                    lines.push(("Billing", billing(s.provider(), free(&s.price))));
                }
                let yes = if s.again {
                    self.button("yes", if s.update { "Update" } else { "Set up" }, Look::Primary, Answer(id(), true))
                } else {
                    self.sends(order_button(c, SharedString::from(format!("yes-{}", s.id)), if free(&s.price) { "Create for free".to_string() } else { format!("Order for {}/month", s.price) }, true), Answer(id(), true))
                };
                card.child(self.facts(lines)).child(self.foot(div(), vec![self.button("no", "Cancel", Look::Line, Answer(id(), false)), yes]))
            }
            State::Running => {
                let usual = if s.step == winfer_core::cloud::FETCHING {
                    "only before the first server, usually a minute or two; nothing is ordered yet"
                } else if s.again { "usually done after a minute" } else { "usually ready after 3 minutes" };
                let text = div().flex().flex_wrap().child(bold(s.step.clone())).child(format!(" · {usual}"));
                card.child(rail()).child(self.foot(text, vec![self.steps_button()])).when(self.steps_open(), |d| d.child(self.steps()))
            }
            State::Ready { trouble } => {
                let mut buttons = Vec::new();
                let card = match trouble {
                    None => {
                        buttons.push(self.steps_button());
                        card.child(self.facts(vec![("Paired", "with this winfer".into_any_element()), ("Signed in", sign_ins(c, &s.logins, false))]))
                    }
                    Some(t) => {
                        let (what, why, fix, event) = match t {
                            Trouble::Unpaired(why) => ("It isn't paired with this winfer.", why, "Set up again", Again(id())),
                            Trouble::Logins(why) => ("Not all sign-ins arrived.", why, "Send again", SendLogins(id())),
                        };
                        buttons.push(self.button("fix", fix, Look::Line, event));
                        card.child(div().pl(px(62.0)).pr(px(16.0)).text_size(T_SM).child(div().text_color(c.warning).child(what)).child(div().text_color(c.muted).child(why.clone())))
                    }
                };
                if s.ssh.is_some() {
                    buttons.push(self.button("ssh", "Copy SSH command", Look::Line, CopySsh(id())));
                }
                if !matches!(trouble, Some(Trouble::Unpaired(_))) {
                    buttons.push(self.button("open", "Open workspace", Look::Primary, Open(id())));
                }
                card.child(rail().pt(SP_6)).child(self.foot(costs(), buttons)).when(trouble.is_none() && self.steps_open(), |d| d.child(self.steps()))
            }
            State::Failed { why, there } => {
                let text = div().child(bold(why.clone())).child(if *there && (free(&s.price) || s.price.is_empty()) { "The server is there.".to_string() } else if *there { format!("The server is there and costs {}/month.", s.price) } else { "Nothing was ordered.".to_string() });
                let buttons = if *there {
                    vec![self.button("delete", "Delete server", Look::Danger, Delete(id())), self.button("again", "Set up again", Look::Primary, Again(id()))]
                } else {
                    Vec::new()
                };
                card.child(rail()).child(self.foot(text, buttons))
            }
            State::Declined | State::Deleted => card,
        }
    }

    /// One of several.
    fn line(&self, first: bool) -> Div {
        let (c, s) = (self.c, self.s);
        let named = (self.env.width * 0.28).clamp(70.0, 170.0);
        let wide = (self.env.width - 34.0 - 28.0 - named - 84.0 - 36.0).max(40.0);
        let (right, color, text) = match &s.state {
            State::Ready { .. } => ("Ready".to_string(), c.success, format!("Paired and signed in after {}", clock(s.took(self.env.now)))),
            State::Declined => ("Not ordered".into(), c.muted, String::new()),
            State::Deleted => ("Deleted".into(), c.muted, String::new()),
            _ => (clock(s.took(self.env.now)), c.fg, s.step.clone()),
        };
        div().flex().items_center().gap(SP_6).px(px(16.0)).py(SP_6).when(!first, |d| d.border_t_1().border_color(c.border))
            .child(mark(s.provider(), c, 28.0))
            .child(div().w(px(named)).flex_shrink_0()
                .child(div().truncate().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(s.name.clone()))
                .child(div().truncate().text_size(T_SM).text_color(c.muted).child(s.place.clone())))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(SP_3)
                .when(s.costs() || s.state == State::Running, |d| d.child(rail(c, s, wide, None)))
                .child(div().truncate().text_size(T_SM).text_color(c.muted).child(text)))
            .child(div().w(px(84.0)).flex_shrink_0().flex().justify_end().child(if s.state == (State::Ready { trouble: None }) {
                self.button("open", "Open", Look::Line, ServerCardEvent::Open(s.id.clone()))
            } else {
                div().text_size(T_MD).text_color(color).child(right).into_any_element()
            }))
    }
}

fn frame(c: Colors) -> Div {
    div().w_full().border_1().border_color(c.edge).rounded(R_LG).bg(c.raised).overflow_hidden()
}

/// The setups of calls made in a row: one has its card; several share one, below which those that need
/// the user have their own.
pub(crate) fn row(env: &Env, key: &str, setups: Vec<Setup>) -> AnyElement {
    let c = env.c;
    let draw = |s| Draw { c, env, s };
    let own = |s: &Setup| matches!(s.state, State::Asking | State::Failed { .. } | State::Ready { trouble: Some(_) });
    let (alone, shared): (Vec<&Setup>, Vec<&Setup>) = if setups.len() == 1 { (setups.iter().collect(), Vec::new()) } else { setups.iter().partition(|s| own(s)) };
    // One left over needs no list.
    let (alone, shared) = if shared.len() == 1 { (setups.iter().collect(), Vec::new()) } else { (alone, shared) };
    let list = (!shared.is_empty()).then(|| {
        let sum = total(shared.iter().copied()).map(|t| div().text_color(c.muted).child(a_month(&t)));
        frame(c)
            .child(div().flex().justify_between().px(px(16.0)).py(SP_5).border_b_1().border_color(c.border).text_size(T_MD)
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(format!("{} servers", shared.len()))).children(sum))
            .children(shared.iter().enumerate().map(|(i, s)| draw(s).line(i == 0)))
    });
    enter(env, key, div().w_full().py(SP_4).flex().flex_col().gap(SP_5).children(list).children(alone.into_iter().map(|s| draw(s).card())))
}

/// The setups of the `servers` demos (`code/demo.rs`): each server's name and its call's answer.
#[cfg(debug_assertions)]
pub(crate) fn demo(mode: &str) -> Vec<(String, String)> {
    use winfer_core::cloud::{Facts, setup::mark};
    let now = super::machines::now_ms();
    let logins = || vec!["Codex: Default".to_string(), "Claude: Personal".into(), "Claude: Work".into(), "Git: github.com as ann".into()];
    let steps = ["Starting", "Waiting for the server to start", "Putting WinferOS on it", "Pairing it with winfer", "Sending your sign-ins"];
    change(|all| {
        let mut add = |p: Provider, name: &str, place: &str, price: &str, part: Option<usize>| {
            let facts = Facts { place: place.into(), size: "4 cores · 8 GB · 160 GB disk".into(), price: price.into(), os: Some("2.1-5".into()), pauses: p == Provider::Instabox, ..Facts::default() };
            let id = all.add(p, name, facts, logins(), false, None, now);
            if let Some(part) = part {
                let began = now - 94_000;
                all.start(&id, began);
                (0..=part).for_each(|i| all.step(&id, steps[i], began + [0, 6_000, 54_000, 85_000, 90_000][i]));
            }
            id
        };
        use Provider::{Hetzner, Instabox, Vultr};
        let ids = match mode {
            "servers-instabox" => vec![add(Instabox, "agents", "", "$0.00", None), add(Instabox, "builds", "", "$24.82", None)],
            "servers" => vec![add(Vultr, "vultr-fra", "Frankfurt", "$40.00", None), add(Vultr, "vultr-ams", "Amsterdam", "$40.00", Some(2))],
            "servers-many" => vec![add(Vultr, "vultr-fra", "Frankfurt", "$40.00", Some(4)), add(Hetzner, "hetzner-nbg", "Nuremberg", "$11.50", Some(2)), add(Vultr, "vultr-ams", "Amsterdam", "$20.00", Some(1))],
            _ => vec![add(Vultr, "vultr-fra", "Frankfurt", "$40.00", Some(4)), add(Hetzner, "hetzner-nbg", "Nuremberg", "€7.13", Some(4)), add(Vultr, "vultr-ams", "Amsterdam", "$40.00", Some(1))],
        };
        if !matches!(mode, "servers" | "servers-instabox") {
            all.ready(&ids[0], "ssh agent@box".into(), None, now);
        }
        if mode == "servers-over" {
            all.ready(&ids[1], "ssh agent@box".into(), Some(Trouble::Logins("Codex: Work didn't arrive.".into())), now);
            all.failed(&ids[2], "The server doesn't take a login: connection refused.", now);
        }
        ids.iter().map(|id| (all.get(id).map(|s| s.name.clone()).unwrap_or_default(), format!("The user agreed.{}", mark(id)))).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::{by_service, clock, is_cloud, login_of, of};
    use crate::code::state::Item;
    use serde_json::json;
    use winfer_core::cloud::api::Provider;
    use winfer_core::cloud::{Facts, setup};

    #[test]
    fn a_sign_in_gets_the_logo_of_its_service() {
        assert_eq!(login_of("Claude: Personal"), ("claude", "Personal"));
        assert_eq!(login_of("Codex: Work: EU"), ("codex", "Work: EU"));
        assert_eq!(login_of("Antigravity: Default"), ("agy", "Default"));
        assert_eq!(login_of("Git: github.com as ann"), ("github", "github.com as ann"));
        assert_eq!(login_of("Git: github.com.evil.org as ann").0, "git");
        // What it doesn't know is shown as it is.
        assert_eq!(login_of("Other: x"), ("", "Other: x"));
    }

    #[test]
    fn an_order_asked_elsewhere_is_found_until_its_answered() {
        use super::{Provider, Setups, asked_by, asks_there, panes_there};
        let mut all = Setups::default();
        let id = all.add(Provider::Vultr, "box", Default::default(), vec![], false, Some("p1".into()), 1);
        // As the other machine sends it.
        let sent = serde_json::json!({"id": "p1", "status": "needs-input", "request": {"kind": "approval", "text": "Order?", "order": all.get(&id)}});
        let pane = super::super::connect_ui::RemotePane::parse(&sent).unwrap();
        assert!(asks_there("mac", "p1", pane.order.as_ref()) && !asks_there("mac", "p1", pane.order.as_ref()));
        assert_eq!(asked_by(&id), Some(("mac".into(), "p1".into())));
        panes_there("other", &[]);
        assert!(asked_by(&id).is_some());
        assert!(asks_there("mac", "p1", None) && asked_by(&id).is_none());
        asks_there("mac", "p1", pane.order.as_ref());
        panes_there("mac", &["p2"]);
        assert!(asked_by(&id).is_none(), "its pane closed");
    }

    #[test]
    fn accounts_of_one_service_share_its_logo() {
        let names = ["Codex: Default", "Claude: Google", "Git: github.com as ann", "Claude: Apple"].map(String::from);
        assert_eq!(by_service(&names), [("codex", "Default".to_string()), ("claude", "Google, Apple".into()), ("github", "github.com as ann".into())]);
    }

    #[test]
    fn only_a_call_with_a_setup_is_a_card() {
        assert!(is_cloud("winfer · cloud_servers") && is_cloud("mcp__winfer__cloud_servers") && is_cloud("cloud_servers") && !is_cloud("my_cloud_servers"));
        assert_eq!((clock(7_900), clock(198_000)), ("0:07".into(), "3:18".into()));
        let call = |action: &str, output: &str, ended: Option<u64>| Item::Tool { key: "k".into(), name: "winfer · cloud_servers".into(), title: String::new(), input: json!({ "action": action, "name": "box" }), output: output.into(), ok: ended.map(|_| true), diff: None, started: 1000, ended };
        assert!(of(&call("create", "", None)).is_none());
        let id = super::change(|s| s.add(Provider::Vultr, "box", Facts::default(), vec![], false, None, 1500));
        assert_eq!(of(&call("create", "", None)).map(|s| s.id), Some(id.clone()));
        assert!(of(&call("list", "", None)).is_none());
        // Stopped before the user said anything.
        assert!(of(&call("create", "", Some(2000))).is_none());
        assert!(of(&call("create", &format!("Yes.{}", setup::mark(&id)), Some(2000))).is_some());
    }
}
