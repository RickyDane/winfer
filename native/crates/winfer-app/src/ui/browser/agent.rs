//! An agent at work in a tab, shown over its page: the page's edge glows, a pill names what the
//! agent does, its cursor glides to where it clicks and the element there gets an outline. All of
//! it is painted over the page, so the page keeps its place and size, and nothing of it takes the
//! mouse.

use crate::theme::{Colors, ICON_XS, SP_2, SP_3, T_XS, alpha};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use winfer_backend::browser::AgentTarget;

/// How often what shows is looked at while an agent is in a tab.
pub const TICK: Duration = Duration::from_millis(250);
/// Without a command for this long, the agent is between steps.
const QUIET: Duration = Duration::from_millis(2500);
/// And for this long, it's done with the tab. Models take a few seconds from one step to the next:
/// what shows shouldn't come and go with each.
const LINGER: Duration = Duration::from_millis(7000);
const FADE: Duration = Duration::from_millis(260);
/// A step stays named at least this long.
const MIN_STEP: Duration = Duration::from_millis(700);
const GLIDE: Duration = Duration::from_millis(420);
const RIPPLE: Duration = Duration::from_millis(650);
const WHEEL: Duration = Duration::from_millis(900);
const FLASH: Duration = Duration::from_millis(500);
/// How long an element keeps its outline.
const OUTLINE: Duration = Duration::from_millis(1600);
/// The outline is this far around its element.
const OUTLINE_GAP: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Click,
    Type,
    Scroll,
    Navigate,
    Screenshot,
    Read,
}

impl Step {
    /// As `browser://agent` says it.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "click" => Self::Click,
            "type" => Self::Type,
            "scroll" => Self::Scroll,
            "navigate" => Self::Navigate,
            "screenshot" => Self::Screenshot,
            "read" => Self::Read,
            _ => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Self::Click => "Clicking",
            Self::Type => "Typing",
            Self::Scroll => "Scrolling",
            Self::Navigate => "Opening a page",
            Self::Screenshot => "Taking a screenshot",
            Self::Read => "Reading the page",
        }
    }

    /// For where the label has no room.
    fn short(self) -> &'static str {
        match self {
            Self::Click => "Clicking",
            Self::Type => "Typing",
            Self::Scroll => "Scrolling",
            Self::Navigate => "Opening",
            Self::Screenshot => "Screenshot",
            Self::Read => "Reading",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Click => IconName::MousePointerClick,
            Self::Type => IconName::Keyboard,
            Self::Scroll => IconName::MoveVertical,
            Self::Navigate => IconName::Globe,
            Self::Screenshot => IconName::Camera,
            Self::Read => IconName::Eye,
        }
    }
}

/// Where the address field has an agent's chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    /// Beside the address: the step shows over the page.
    Beside,
    /// Beside the address, which alone names the step: the page covers what is painted over it.
    Naming,
    /// In the address's place, as a narrow panel has no room for both.
    Instead,
}

impl Spot {
    /// In a panel `room` wide. `covers`: its page covers what is painted over it; `editing`: its
    /// address is being typed in.
    pub fn of(room: Pixels, covers: bool, editing: bool) -> Self {
        match covers {
            false => Self::Beside,
            true if room < px(560.0) && !editing => Self::Instead,
            true => Self::Naming,
        }
    }

    /// The chip's text for `step` in a panel `room` wide: "" is just its icon. `None` where a
    /// narrow panel keeps the room for the address, as the tab has its badge.
    fn text(self, step: Option<Step>, room: Pixels) -> Option<&'static str> {
        match self {
            Self::Beside if room < px(560.0) => None,
            Self::Beside if room < px(640.0) => Some(""),
            Self::Beside => Some("Agent"),
            Self::Naming if room < px(560.0) => None,
            Self::Naming if room >= px(720.0) => Some(step.map_or("Agent", Step::label)),
            Self::Instead if room < px(400.0) => Some(""),
            Self::Naming | Self::Instead => Some(step.map_or("Agent", Step::short)),
        }
    }
}

/// An agent's mouse event, in page pixels.
#[derive(Debug, Clone, Copy)]
pub struct Mouse<'a> {
    pub at: (f32, f32),
    /// CDP's event type.
    pub kind: &'a str,
    /// How far a wheel event scrolls: right and down.
    pub delta: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Working,
    /// Between steps.
    Quiet,
    Leaving,
}

/// Where the cursor goes, from where it was when it was told to.
#[derive(Debug, Clone, Copy)]
struct Cursor {
    id: u64,
    from: (f32, f32),
    to: (f32, f32),
    since: Instant,
}

impl Cursor {
    fn at(&self, now: Instant) -> (f32, f32) {
        let t = glide(now.duration_since(self.since).as_secs_f32() / GLIDE.as_secs_f32());
        (lerp(self.from.0, self.to.0, t), lerp(self.from.1, self.to.1, t))
    }
}

#[derive(Debug, Clone, Copy)]
struct Press {
    id: u64,
    at: (f32, f32),
    since: Instant,
    /// Until the cursor has arrived.
    delay: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy)]
struct Wheel {
    id: u64,
    way: Way,
    since: Instant,
}

#[derive(Debug, Clone, Copy)]
struct Outline {
    id: u64,
    rect: AgentTarget,
    until: Instant,
    leaving: bool,
}

struct Presence {
    /// Its way in or out: a new one for each.
    id: u64,
    /// How much of it showed when it last came in.
    from: f32,
    phase: Phase,
    /// The last command.
    last: Instant,
    /// When it started to leave.
    left: Instant,
    step: Option<Step>,
    step_id: u64,
    step_since: Instant,
    next: Option<Step>,
    cursor: Option<Cursor>,
    press: Option<Press>,
    wheel: Option<Wheel>,
    flash: Option<(u64, Instant)>,
    outline: Option<Outline>,
    /// The point last looked for an element, and when.
    probed: Option<((f32, f32), Instant)>,
    /// The page moved or changed: what was found before isn't there any more.
    moved: Option<Instant>,
}

/// The agents in the browser's tabs, by tab id.
#[derive(Default)]
pub struct Agents {
    tabs: HashMap<String, Presence>,
    ids: u64,
    /// The panel looks at them every [`TICK`].
    pub ticking: bool,
}

impl Agents {
    /// An agent uses the tab.
    pub fn using(&self, tab: &str) -> bool {
        self.tabs.get(tab).is_some_and(|p| p.phase != Phase::Leaving)
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    /// It sent a command now.
    fn active(&mut self, tab: &str, now: Instant) -> &mut Presence {
        let id = self.id();
        let p = self.tabs.entry(tab.to_string()).or_insert_with(|| Presence {
            id,
            from: 0.0,
            phase: Phase::Working,
            last: now,
            left: now,
            step: None,
            step_id: id,
            step_since: now,
            next: None,
            cursor: None,
            press: None,
            wheel: None,
            flash: None,
            outline: None,
            probed: None,
            moved: None,
        });
        if p.phase == Phase::Leaving {
            p.from = 1.0 - part(p.left, FADE, now);
            p.id = id;
        }
        p.phase = Phase::Working;
        p.last = now;
        p
    }

    /// It acted on the tab; `step` is what it did, if known.
    pub fn acted(&mut self, tab: &str, step: Option<Step>, now: Instant) {
        let id = self.id();
        let p = self.active(tab, now);
        let Some(step) = step else { return };
        match step {
            Step::Screenshot => p.flash = Some((id, now)),
            Step::Navigate | Step::Scroll => p.page_moved(now),
            Step::Type => {
                if let Some(o) = p.outline.as_mut().filter(|o| !o.leaving) {
                    o.until = now + OUTLINE;
                }
            }
            Step::Click | Step::Read => {}
        }
        if p.step.is_none() || p.step == Some(step) || now.duration_since(p.step_since) >= MIN_STEP {
            p.name(Some(step), id, now);
        } else if step != Step::Read || p.next.is_none() {
            // Agents read the page after each step: that doesn't push out what they did.
            p.next = Some(step);
        }
    }

    /// Its mouse did something. Whether to look for the element there ([`Self::found`]).
    pub fn mouse(&mut self, tab: &str, mouse: Mouse, now: Instant) -> bool {
        let id = self.id();
        let p = self.active(tab, now);
        let was = p.cursor.map_or(mouse.at, |c| c.at(now));
        if p.cursor.is_none_or(|c| c.to != mouse.at) {
            p.cursor = Some(Cursor { id, from: was, to: mouse.at, since: now });
        }
        match mouse.kind {
            "mousePressed" => {
                let delay = p.cursor.map_or(Duration::ZERO, |c| if c.from == c.to { Duration::ZERO } else { GLIDE.saturating_sub(now.duration_since(c.since)) });
                p.press = Some(Press { id, at: mouse.at, since: now, delay });
            }
            "mouseWheel" => {
                let (x, y) = mouse.delta;
                let way = match (x.abs() > y.abs(), x, y) {
                    (true, x, _) if x < 0.0 => Way::Left,
                    (true, ..) => Way::Right,
                    (_, _, y) if y < 0.0 => Way::Up,
                    _ => Way::Down,
                };
                // One for a run of them.
                if p.wheel.is_none_or(|w| w.way != way || now.duration_since(w.since) >= WHEEL) {
                    p.wheel = Some(Wheel { id, way, since: now });
                }
                p.page_moved(now);
            }
            _ => {}
        }
        // The press comes right after the move there: one look is for both.
        let looks = matches!(mouse.kind, "mouseMoved" | "mousePressed")
            && p.probed.is_none_or(|(at, since)| at != mouse.at || now.duration_since(since) > OUTLINE || p.moved.is_some_and(|m| m >= since));
        if looks {
            p.probed = Some((mouse.at, now));
        }
        looks
    }

    /// What was looked for at `asked`: the element the agent is at. Whether that got an outline just
    /// now: it is to be looked for every [`TICK`] then, for [`Self::still`].
    pub fn found(&mut self, tab: &str, rect: Option<AgentTarget>, asked: Instant, now: Instant) -> bool {
        let id = self.id();
        let Some(p) = self.tabs.get_mut(tab).filter(|p| p.phase != Phase::Leaving && p.moved.is_none_or(|m| m < asked)) else { return false };
        match (rect, p.outline.as_mut()) {
            (Some(rect), Some(o)) if o.rect == rect && !o.leaving => o.until = now + OUTLINE,
            (Some(rect), _) => {
                p.outline = Some(Outline { id, rect, until: now + OUTLINE, leaving: false });
                return true;
            }
            (None, Some(o)) => o.until = now,
            (None, None) => {}
        }
        false
    }

    /// Where the outlined element was, at `was`, there is `rect` now: its outline goes with it.
    /// Whether to look again.
    pub fn still(&mut self, tab: &str, was: AgentTarget, rect: Option<AgentTarget>, now: Instant) -> bool {
        let id = self.id();
        // Another one may have the outline by now, or none.
        let Some(o) = self.tabs.get_mut(tab).and_then(|p| p.outline.as_mut()).filter(|o| o.rect == was && !o.leaving) else { return false };
        let there = rect.is_some_and(|r| near(&r, &was));
        if !there {
            (o.leaving, o.until, o.id) = (true, now, id);
        }
        there
    }

    /// The tab shows another page.
    pub fn left_page(&mut self, tab: &str, now: Instant) {
        if let Some(p) = self.tabs.get_mut(tab) {
            p.page_moved(now);
        }
    }

    /// Moves on what time changes. Whether something shows differently.
    pub fn tick(&mut self, now: Instant) -> bool {
        let before = self.tabs.len();
        self.tabs.retain(|_, p| p.phase != Phase::Leaving || now.duration_since(p.left) < FADE);
        let mut changed = self.tabs.len() != before;
        for p in self.tabs.values_mut() {
            self.ids += 1;
            let idle = now.duration_since(p.last);
            if idle >= LINGER && p.phase != Phase::Leaving {
                (p.phase, p.left, p.id) = (Phase::Leaving, now, self.ids);
                changed = true;
            } else if idle >= QUIET && p.phase == Phase::Working {
                p.phase = Phase::Quiet;
                p.next = None;
                p.name(None, self.ids, now);
                changed = true;
            } else if p.next.is_some() && now.duration_since(p.step_since) >= MIN_STEP {
                let next = p.next.take();
                p.name(next, self.ids, now);
                changed = true;
            }
            if let Some(o) = p.outline.as_mut() {
                if !o.leaving && now >= o.until {
                    (o.leaving, o.until, o.id) = (true, now, self.ids);
                    changed = true;
                } else if o.leaving && now.duration_since(o.until) >= FADE {
                    p.outline = None;
                    changed = true;
                }
            }
        }
        changed
    }

    /// For the address field of a panel `room` wide: an agent uses the tab.
    pub fn chip(&self, tab: &str, room: Pixels, spot: Spot, c: Colors) -> Option<AnyElement> {
        let p = self.tabs.get(tab).filter(|p| p.phase != Phase::Leaving)?;
        let step = p.step.filter(|_| spot != Spot::Beside);
        let text = spot.text(step, room)?;
        let chip = div()
            .id("agent-chip")
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(SP_2)
            .h(px(20.0))
            .px(SP_3)
            .rounded_full()
            .when(spot != Spot::Instead, |d| d.bg(alpha(c.accent, 0.16)))
            .text_size(T_XS)
            .text_color(c.accent)
            .whitespace_nowrap()
            .tooltip(|window, cx| component::tooltip::Tooltip::new("An agent is using this tab").build(window, cx))
            .child(Icon::new(step.map_or(IconName::Bot, Step::icon)).size(ICON_XS))
            .when(!text.is_empty(), |d| d.child(text));
        Some(chip.into_any_element())
    }

    /// Over the page, which is at `page` in the panel and `size` large in its own pixels; `radius`
    /// is of its bottom corners.
    pub fn render(&self, tab: &str, page: Bounds<Pixels>, size: (f32, f32), radius: Pixels, c: Colors) -> Option<AnyElement> {
        let p = self.tabs.get(tab)?;
        if page.size.width < px(80.0) || page.size.height < px(80.0) || size.0 <= 0.0 || size.1 <= 0.0 {
            return None;
        }
        let now = Instant::now();
        let view = View { width: page.size.width.as_f32(), height: page.size.height.as_f32(), sx: page.size.width.as_f32() / size.0, sy: page.size.height.as_f32() / size.1 };
        let flash = p.flash.filter(|(_, since)| now.duration_since(*since) < FLASH).map(|(id, _)| {
            div().absolute().size_full().rounded_bl(radius).rounded_br(radius).bg(c.accent).with_animation(("agent-flash", id), Animation::new(FLASH), |d, t| d.opacity(0.3 * (1.0 - t).powi(2)))
        });
        let (leaving, from) = (p.phase == Phase::Leaving, p.from);
        Some(
            div()
                .absolute()
                .left(page.origin.x)
                .top(page.origin.y)
                .w(page.size.width)
                .h(page.size.height)
                .overflow_hidden()
                .child(p.glow(radius, c))
                .children(flash)
                .children(p.outline.map(|o| outline(o, &view, c)))
                .children(p.ripple(&view, now, c))
                .children(p.pointer(&view, now, c))
                .child(p.pill(c))
                .with_animation(("agent-over", p.id), Animation::new(FADE), move |d, t| d.opacity(if leaving { 1.0 - t } else { lerp(from, 1.0, t) }))
                .into_any_element(),
        )
    }
}

/// The page as painted: its size, and how large one of its pixels is.
struct View {
    width: f32,
    height: f32,
    sx: f32,
    sy: f32,
}

impl Presence {
    fn name(&mut self, step: Option<Step>, id: u64, now: Instant) {
        if self.step != step {
            self.step_id = id;
        }
        (self.step, self.step_since, self.next) = (step, now, None);
    }

    fn page_moved(&mut self, now: Instant) {
        self.outline = None;
        self.moved = Some(now);
    }

    /// The page's edge: breathing while the agent works, still between its steps.
    fn glow(&self, radius: Pixels, c: Colors) -> AnyElement {
        let edge = move |d: Div, strength: f32| {
            d.border_color(alpha(c.accent, 0.35 + 0.45 * strength)).shadow(vec![BoxShadow::new(px(0.0), px(0.0), alpha(c.accent, 0.5 * strength)).blur_radius(px(30.0)).inset()])
        };
        let frame = div().absolute().size_full().rounded_bl(radius).rounded_br(radius).border(px(1.5));
        if self.phase == Phase::Working {
            let breath = Animation::new(Duration::from_millis(2400)).repeat_synced().with_max_fps(30.0);
            return frame.with_animation("agent-glow", breath, move |d, t| edge(d, 0.8 + 0.2 * (t * std::f32::consts::TAU).cos())).into_any_element();
        }
        frame.with_animation("agent-glow-still", Animation::new(Duration::from_millis(500)), move |d, t| edge(d, lerp(0.8, 0.4, t))).into_any_element()
    }

    fn pill(&self, c: Colors) -> impl IntoElement + use<> {
        let (icon, label) = self.step.map_or((IconName::Bot, "An agent is using this tab"), |s| (s.icon(), s.label()));
        let what = div()
            .flex()
            .items_center()
            .gap(SP_3)
            .min_w_0()
            .child(Icon::new(icon).size(px(14.0)).flex_shrink_0().text_color(c.accent))
            .child(div().min_w_0().truncate().child(label))
            .with_animation(("agent-step", self.step_id), Animation::new(Duration::from_millis(200)).with_easing(glide), |d, t| d.opacity(t).relative().top(px(5.0 * (1.0 - t))));
        div().absolute().bottom(px(14.0)).left_0().w_full().px(px(12.0)).flex().justify_center().child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .h(px(30.0))
                .px(px(12.0))
                .rounded_full()
                .bg(c.float)
                .border_1()
                .border_color(alpha(c.accent, 0.35))
                .shadow(vec![BoxShadow::new(px(0.0), px(6.0), c.shadow).blur_radius(px(18.0))])
                .text_size(crate::theme::T_SM)
                .text_color(c.fg)
                .child(what),
        )
    }

    /// Around the point that was clicked, once the cursor is there.
    fn ripple(&self, view: &View, now: Instant, c: Colors) -> Option<AnyElement> {
        let press = self.press.filter(|p| now.duration_since(p.since) < p.delay + RIPPLE)?;
        let (x, y) = (press.at.0 * view.sx, press.at.1 * view.sy);
        let (total, start) = (press.delay + RIPPLE, press.delay.as_secs_f32() / (press.delay + RIPPLE).as_secs_f32());
        let ring = div().absolute().rounded_full().border_2().border_color(c.accent).bg(alpha(c.accent, 0.22));
        Some(
            ring.with_animation(("agent-ripple", press.id), Animation::new(total), move |d, t| {
                let t = (t - start) / (1.0 - start);
                if t < 0.0 {
                    return d.opacity(0.0);
                }
                let size = lerp(8.0, 46.0, glide(t));
                d.left(px(x - size / 2.0)).top(px(y - size / 2.0)).size(px(size)).opacity(1.0 - t)
            })
            .into_any_element(),
        )
    }

    /// The cursor, and what it does beside it: scroll, or type.
    fn pointer(&self, view: &View, now: Instant, c: Colors) -> Vec<AnyElement> {
        let typing = self.phase == Phase::Working && self.step == Some(Step::Type);
        let mut out = Vec::new();
        // An agent may type into a field its mouse isn't at: the badge is at the field then.
        let field = self.outline.map(|o| o.rect).filter(|r| !self.cursor.is_some_and(|c| inside(r, c.to)));
        if typing && let Some(r) = field {
            let x = ((r.x + r.width) as f32 * view.sx - 20.0).clamp(0.0, (view.width - 40.0).max(0.0));
            let y = ((r.y + r.height) as f32 * view.sy - 8.0).clamp(0.0, (view.height - 24.0).max(0.0));
            out.push(div().absolute().left(px(x)).top(px(y)).child(keyboard(c)).into_any_element());
        }
        let Some(cursor) = self.cursor else { return out };
        let (from, to) = (cursor.from, cursor.to);
        let (sx, sy) = (view.sx, view.sy);
        let wheel = self.wheel.filter(|w| now.duration_since(w.since) < WHEEL);
        out.push(
            div()
                .absolute()
                .child(arrow(c))
                .when(typing && field.is_none(), |d| d.child(div().absolute().left(px(17.0)).top(px(17.0)).child(keyboard(c))))
                .children(wheel.map(|w| chevrons(w, c)))
                .with_animation(("agent-cursor", cursor.id), Animation::new(GLIDE).with_easing(glide), move |d, t| {
                    d.left(px(lerp(from.0, to.0, t) * sx)).top(px(lerp(from.1, to.1, t) * sy))
                })
                .into_any_element(),
        );
        out
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Fast off, slow in.
fn glide(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(4)
}

/// How far through `length` the time is, from `since`.
fn part(since: Instant, length: Duration, now: Instant) -> f32 {
    (now.duration_since(since).as_secs_f32() / length.as_secs_f32()).min(1.0)
}

fn inside(r: &AgentTarget, (x, y): (f32, f32)) -> bool {
    let (x, y) = (f64::from(x), f64::from(y));
    (r.x..=r.x + r.width).contains(&x) && (r.y..=r.y + r.height).contains(&y)
}

/// The same element, if it maybe gave way a little as it was pressed.
fn near(a: &AgentTarget, b: &AgentTarget) -> bool {
    [a.x - b.x, a.y - b.y, a.x + a.width - b.x - b.width, a.y + a.height - b.y - b.height].iter().all(|d| d.abs() <= 4.0)
}

/// Closes in on its element, and fades once it's over.
fn outline(o: Outline, view: &View, c: Colors) -> AnyElement {
    let (x, y) = (o.rect.x as f32 * view.sx, o.rect.y as f32 * view.sy);
    let (w, h) = (o.rect.width as f32 * view.sx, o.rect.height as f32 * view.sy);
    let radius = o.rect.radius as f32 * view.sx.min(view.sy);
    let leaving = o.leaving;
    div()
        .absolute()
        .border(px(1.5))
        .border_color(c.accent)
        .bg(alpha(c.accent, 0.1))
        .with_animation(("agent-outline", o.id), Animation::new(FADE).with_easing(glide), move |d, t| {
            let gap = if leaving { OUTLINE_GAP } else { lerp(10.0, OUTLINE_GAP, t) };
            d.left(px(x - gap)).top(px(y - gap)).w(px(w + gap * 2.0)).h(px(h + gap * 2.0)).rounded(px(radius + gap)).opacity(if leaving { 1.0 - t } else { t })
        })
        .into_any_element()
}

/// A mouse pointer whose tip is at its element's origin: the accent with a white edge, to show on
/// any page.
fn arrow(c: Colors) -> impl IntoElement {
    const SHAPE: [(f32, f32); 4] = [(0.0, 0.0), (6.4, 17.0), (9.1, 9.7), (16.2, 7.0)];
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mut draw = |mut path: PathBuilder, down: f32, color: Hsla| {
                for (i, (x, y)) in SHAPE.into_iter().enumerate() {
                    let p = bounds.origin + point(px(x), px(y + down));
                    if i == 0 { path.move_to(p) } else { path.line_to(p) }
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            draw(PathBuilder::stroke(px(4.0)), 1.5, black().opacity(0.18));
            draw(PathBuilder::stroke(px(3.0)), 0.0, white());
            draw(PathBuilder::fill(), 0.0, c.accent);
        },
    )
    .size(px(20.0))
}

/// A small label beside the cursor.
fn badge(c: Colors) -> Div {
    div().flex().items_center().justify_center().gap(px(3.0)).rounded_full().bg(c.accent).text_color(c.on_accent).border_1().border_color(white())
}

/// A keyboard and a blinking caret.
fn keyboard(c: Colors) -> impl IntoElement {
    let caret = div().w(px(1.5)).h(px(10.0)).rounded_full().bg(c.on_accent);
    badge(c)
        .h(px(20.0))
        .px(px(6.0))
        .child(Icon::new(IconName::Keyboard).size(px(12.0)).text_color(c.on_accent))
        .child(caret.with_animation("agent-caret", Animation::new(Duration::from_millis(900)).repeat().with_max_fps(12.0), |d, t| d.opacity(if t < 0.55 { 1.0 } else { 0.0 })))
}

/// Two arrows running the way the page is scrolled.
fn chevrons(wheel: Wheel, c: Colors) -> impl IntoElement {
    let (icon, across) = match wheel.way {
        Way::Up => (IconName::ChevronsUp, false),
        Way::Down => (IconName::ChevronsDown, false),
        Way::Left => (IconName::ChevronsLeft, true),
        Way::Right => (IconName::ChevronsRight, true),
    };
    let back = if matches!(wheel.way, Way::Up | Way::Left) { 1.0 } else { -1.0 };
    let arrows = div().relative().child(Icon::new(icon).size(px(14.0)).text_color(c.on_accent)).with_animation(("agent-wheel", wheel.id), Animation::new(WHEEL), move |d, t| {
        // Runs twice.
        let run = (t * 2.0).fract();
        let off = px(back * 5.0 * (1.0 - 2.0 * run));
        let d = d.opacity((run * std::f32::consts::PI).sin());
        if across { d.left(off) } else { d.top(off) }
    });
    div().absolute().left(px(17.0)).top(px(17.0)).child(badge(c).size(px(24.0)).overflow_hidden().child(arrows))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would stand in for the plain one.
    use super::{AgentTarget, Agents, FADE, GLIDE, LINGER, MIN_STEP, Mouse, OUTLINE, Phase, QUIET, Spot, Step, Way};
    use std::time::{Duration, Instant};

    const MS: Duration = Duration::from_millis(1);

    fn mouse(kind: &'static str, x: f32, y: f32) -> Mouse<'static> {
        Mouse { at: (x, y), kind, delta: (0.0, 0.0) }
    }

    #[test]
    fn stays_between_steps_and_leaves_after_the_last() {
        let (mut a, start) = (Agents::default(), Instant::now());
        a.acted("t", Some(Step::Click), start);
        assert!(a.using("t") && !a.using("other"));
        assert!(!a.tick(start + MS * 100));
        // Quiet: there, with nothing to name.
        assert!(a.tick(start + QUIET));
        assert!(a.using("t"));
        assert_eq!(a.tabs["t"].step, None);
        assert!(!a.tick(start + QUIET + MS * 250));
        let end = start + LINGER;
        assert!(a.tick(end));
        assert!(!a.using("t"));
        // Back halfway out: it comes in from there.
        a.acted("t", None, end + FADE / 2);
        assert!(a.using("t"));
        assert!((a.tabs["t"].from - 0.5).abs() < 0.01);
        let end = end + FADE / 2 + LINGER;
        assert!(a.tick(end) && a.tick(end + FADE));
        assert!(a.is_empty());
    }

    #[test]
    fn the_address_field_has_the_chip_where_there_is_room() {
        let text = |room: f32, covers, editing| {
            let room = gpui_kit::px(room);
            Spot::of(room, covers, editing).text(Some(Step::Read), room)
        };
        assert_eq!([500.0, 600.0, 700.0].map(|w| text(w, false, false)), [None, Some(""), Some("Agent")]);
        // Nothing else names the step there: in words from the default width up, but while the
        // address is typed in.
        assert_eq!([280.0, 420.0, 600.0, 800.0].map(|w| text(w, true, false)), [Some(""), Some("Reading"), Some("Reading"), Some("Reading the page")]);
        assert_eq!(Spot::of(gpui_kit::px(420.0), true, false), Spot::Instead);
        assert_eq!((Spot::of(gpui_kit::px(420.0), true, true), text(420.0, true, true)), (Spot::Naming, None));
    }

    #[test]
    fn names_a_step_long_enough_to_read() {
        let (mut a, start) = (Agents::default(), Instant::now());
        a.acted("t", Some(Step::Click), start);
        a.acted("t", Some(Step::Type), start + MS * 50);
        // Reading after it doesn't push it out; unknown commands change nothing.
        a.acted("t", Some(Step::Read), start + MS * 90);
        a.acted("t", None, start + MS * 100);
        assert_eq!(a.tabs["t"].step, Some(Step::Click));
        assert!(a.tick(start + MIN_STEP));
        assert_eq!(a.tabs["t"].step, Some(Step::Type));
        a.acted("t", Some(Step::Read), start + MIN_STEP * 2);
        assert_eq!(a.tabs["t"].step, Some(Step::Read));
    }

    #[test]
    fn the_cursor_glides_and_the_click_waits_for_it() {
        let (mut a, start) = (Agents::default(), Instant::now());
        assert!(a.mouse("t", mouse("mouseMoved", 10.0, 10.0), start));
        // The first time it's just there.
        assert_eq!(a.tabs["t"].cursor.unwrap().at(start), (10.0, 10.0));
        let then = start + MS * 2000;
        assert!(a.mouse("t", mouse("mouseMoved", 110.0, 10.0), then));
        // The press at the same point needs no other look.
        assert!(!a.mouse("t", mouse("mousePressed", 110.0, 10.0), then + MS * 20));
        let p = &a.tabs["t"];
        let cursor = p.cursor.unwrap();
        assert_eq!(cursor.at(then), (10.0, 10.0));
        let (halfway, _) = cursor.at(then + GLIDE / 2);
        assert!(halfway > 60.0 && halfway < 110.0);
        assert_eq!(cursor.at(then + GLIDE), (110.0, 10.0));
        assert_eq!(p.press.unwrap().delay, GLIDE - MS * 20);
        // Sent elsewhere on the way, it goes from where it is.
        a.mouse("t", mouse("mouseMoved", 0.0, 0.0), then + GLIDE / 2);
        assert_eq!(a.tabs["t"].cursor.unwrap().from, (halfway, 10.0));
    }

    #[test]
    fn outlines_an_element_until_the_page_moves() {
        let (mut a, start) = (Agents::default(), Instant::now());
        let rect = AgentTarget { x: 1.0, y: 2.0, width: 30.0, height: 10.0, radius: 4.0 };
        a.mouse("t", mouse("mouseMoved", 5.0, 5.0), start);
        assert!(a.found("t", Some(rect), start, start + MS * 10));
        assert!(a.tabs["t"].outline.is_some_and(|o| !o.leaving));
        let over = start + MS * 10 + OUTLINE;
        a.tick(over);
        assert!(a.tabs["t"].outline.is_some_and(|o| o.leaving));
        a.tick(over + FADE);
        assert!(a.tabs["t"].outline.is_none());
        // Looked for before the page was scrolled: it isn't there any more.
        let wheel = Mouse { delta: (0.0, -120.0), ..mouse("mouseWheel", 5.0, 5.0) };
        assert!(!a.mouse("t", wheel, over + MS * 300));
        assert_eq!(a.tabs["t"].wheel.unwrap().way, Way::Up);
        assert!(!a.found("t", Some(rect), over + MS * 290, over + MS * 310));
        assert!(a.tabs["t"].outline.is_none());
        // And the same point is worth another look.
        assert!(a.mouse("t", mouse("mouseMoved", 5.0, 5.0), over + MS * 400));
        assert_eq!(a.tabs["t"].phase, Phase::Working);
    }

    #[test]
    fn an_outline_goes_with_its_element() {
        let (mut a, start) = (Agents::default(), Instant::now());
        let button = AgentTarget { x: 10.0, y: 10.0, width: 80.0, height: 30.0, radius: 4.0 };
        let shown = |a: &Agents| a.tabs["t"].outline.is_some_and(|o| !o.leaving);
        a.mouse("t", mouse("mousePressed", 20.0, 20.0), start);
        assert!(a.found("t", Some(button), start, start + MS));
        // Found again, by the press after the move there: the first look goes on alone.
        assert!(!a.found("t", Some(button), start + MS, start + MS * 2));
        // It gives way as it's pressed.
        let pressed = AgentTarget { x: 11.0, y: 11.0, width: 78.0, height: 28.0, radius: 4.0 };
        assert!(a.still("t", button, Some(pressed), start + MS * 250) && shown(&a));
        // Something else is there now, or nothing.
        let link = AgentTarget { x: 10.0, y: 12.0, width: 120.0, height: 18.0, radius: 0.0 };
        assert!(!a.still("t", button, Some(link), start + MS * 500) && !shown(&a));
        assert!(a.found("t", Some(link), start + MS * 600, start + MS * 610));
        assert!(!a.still("t", button, None, start + MS * 700) && shown(&a));
        assert!(!a.still("t", link, None, start + MS * 800) && !shown(&a));
        // Another page: at once, whatever was found on the one before.
        assert!(a.found("t", Some(link), start + MS * 900, start + MS * 910));
        a.left_page("t", start + MS * 950);
        assert!(a.tabs["t"].outline.is_none());
        assert!(!a.found("t", Some(link), start + MS * 940, start + MS * 960));
    }
}
