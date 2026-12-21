//! The desktop companion (Settings → Voice, or ⌃⌥⌘J): the bubble, its panel, the menu bar item
//! and the desktop cards (see `deck`, there in either mode), another surface of the same `Root` as the main window. In desktop mode the main window
//! is only hidden, never dropped, so everything keeps running in it; closing it hides it again.
//! The platform work is in `crate::desktop`, what's shown is decided in `model`.

#[path = "bubble.rs"]
mod bubble;
#[path = "card.rs"]
mod card;
#[path = "computer.rs"]
mod computer;
#[path = "deck.rs"]
mod deck;
#[path = "model.rs"]
mod model;
#[path = "panel.rs"]
mod panel;
#[path = "sketch.rs"]
mod sketch;

use super::*;
use crate::desktop::{self, Event, NativeWindow, Point as At, Rect, Screen, place, prefs, prefs::Prefs};
use crate::voice::{CONDUCTOR, mic};
use bubble::{BubbleModel, BubbleView};
pub(super) use model::{Pick, shortcut};
use model::{Facts, PanelFacts, Speech};
use panel::{PanelModel, PanelView};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// The conductor's desktop tools: cards, drawing on the screen, and computer control.
pub(super) fn agent_tools() -> Vec<Value> {
    let mut tools = deck::agent_tools();
    tools.extend(sketch::agent_tools());
    tools.extend(computer::agent_tools());
    tools
}

/// The `computer_*` tools (they run with the window: cards and permission dialogs).
pub(super) fn is_computer_tool(name: &str) -> bool {
    computer::is_tool(name)
}

pub(super) fn is_desktop_tool(name: &str) -> bool {
    deck::is_desktop_tool(name) || sketch::is_tool(name)
}

/// The bubble's window; the round part is a little smaller, leaving room for the mic ring.
const BUBBLE: f64 = 80.0;
const PANEL_WIDTH: f64 = 340.0;
/// A new panel's height until its content is measured.
const PANEL_HEIGHT: f64 = 100.0;
/// A press that moves less is a click.
const CLICK: f64 = 4.0;
const HISTORY: usize = 6;
const PULSE: Duration = Duration::from_secs(8);
const TICK: Duration = Duration::from_millis(200);

/// What the bubble and the panel ask of the app.
#[derive(Clone, Debug)]
pub(super) enum Act {
    Press,
    Drag,
    Release,
    Menu,
    Pick(Pick),
    Say(String),
    CloseInput,
    Dismiss,
    PanelHeight(f32),
    Card(u32, card::CardAct),
    /// "Should I remember …?": keep (`Some(true)`), discard, or later (`None`).
    Remember(String, Option<bool>),
    /// Allow (`true`) or Don't on one of Jarvis's questions.
    Approve(winfer_core::jarvis_policy::RequestId, bool),
    /// The permission card: open System Settings (true) or not now.
    Permission(bool),
    Sketch(sketch::SketchAct),
}

/// The way from a companion window back to `Root`, which lives in the main window.
#[derive(Clone)]
pub(super) struct Link {
    main: AnyWindowHandle,
    root: WeakEntity<Root>,
}

impl Link {
    /// Deferred: what it does may close the window that asks.
    pub(super) fn send(&self, act: Act, cx: &mut App) {
        let Link { main, root } = self.clone();
        cx.defer(move |cx| {
            let _ = main.update(cx, |_, window, cx| root.update(cx, |this, cx| this.desktop_act(act, window, cx)));
        });
    }
}

struct Companion<V> {
    handle: AnyWindowHandle,
    view: Entity<V>,
    native: Option<NativeWindow>,
    /// Where it was last put.
    frame: Rect,
}

struct Dragging {
    from: At,
    start: Rect,
    moved: bool,
}

#[derive(Default)]
pub(super) struct Desktop {
    link: Option<Link>,
    /// The companion is up (desktop mode took effect).
    active: bool,
    /// The main window is hidden (or about to be, once it left fullscreen).
    main_hidden: bool,
    hidden_at: Option<Instant>,
    hide_after: Option<Instant>,
    bubble: Option<Companion<BubbleView>>,
    panel: Option<(Companion<PanelView>, bool)>,
    panel_height: f64,
    screens: Vec<Screen>,
    drag: Option<Dragging>,
    typing: bool,
    expanded: bool,
    dismissed: bool,
    speech: Speech,
    changed: Option<Instant>,
    notice: Option<String>,
    /// The bubble pulses until then (a proactive message).
    pulse_until: Option<Instant>,
    tray: Option<Vec<desktop::MenuLine>>,
    /// Which mode's global shortcuts are held.
    hotkeys: Option<bool>,
    /// Panes seen so far: one added while the main window is hidden is started in the background
    /// (no tile draws it).
    seen: Option<HashSet<String>>,
    ticks: u32,
    deck: deck::Deck,
    /// Jarvis's open questions and grants (`jarvis_ui`).
    pub(super) jarvis: super::jarvis_ui::Approvals,
    /// Settings → Jarvis (`settings_jarvis`).
    pub(super) jarvis_page: super::settings_jarvis::JarvisPage,
    overlays: sketch::Overlays,
    /// Computer control (`computer`).
    computer: computer::Computer,
}

/// Whether winfer starts without its window: desktop mode was chosen, and this system can.
/// Reads the saved state, before the app is up.
pub fn starts_hidden() -> bool {
    desktop::platform().supported()
        && store::state_load(backend::app().state()).ok().and_then(|s| serde_json::to_value(s).ok()).is_some_and(|s| Prefs::of_snapshot(&s).on)
}

impl Root {
    pub(super) fn desktop_prefs(&self, cx: &App) -> Prefs {
        Prefs::read(self.state.read(cx).rest.get(prefs::GROUP))
    }

    fn save_desktop_prefs(&mut self, prefs: Prefs, cx: &mut Context<Self>) {
        self.update_state(cx, |s| {
            s.rest.insert(prefs::GROUP.into(), prefs.write());
        });
    }

    /// Desktop mode on or off (the setting; the next tick follows it).
    pub(super) fn set_desktop_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && !desktop::platform().supported() {
            return self.toast("The desktop companion isn't available on this system.", cx);
        }
        let mut prefs = self.desktop_prefs(cx);
        prefs.on = on;
        self.save_desktop_prefs(prefs, cx);
    }

    /// The mute switch: closes whatever holds the microphone, at once.
    pub(super) fn set_mic_muted(&mut self, muted: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.mute_from_settings(muted, cx);
        // Stops (or starts) the wake listener before any of its late events are handled.
        self.sync_wake(window, cx);
    }

    /// [`Self::set_mic_muted`] where there's no window at hand (Settings' switch): applied now,
    /// the wake listener follows at the next frame.
    pub(super) fn mute_from_settings(&mut self, muted: bool, cx: &mut Context<Self>) {
        let mut prefs = self.desktop_prefs(cx);
        prefs.muted = muted;
        self.save_desktop_prefs(prefs, cx);
        mic::set_muted(muted);
        if muted {
            self.voice_mute(cx);
        }
        cx.notify();
    }

    /// Hooks the main window up: platform events, the companion's clock and what closing the
    /// window means. `hidden`: winfer started without showing it.
    pub(super) fn start_desktop(&mut self, hidden: bool, window: &mut Window, cx: &mut Context<Self>) {
        let platform = desktop::platform();
        if !platform.supported() {
            return;
        }
        self.desktop.link = Some(Link { main: window.window_handle(), root: cx.entity().downgrade() });
        self.desktop.deck.since = deck::now();
        // Pictures of marked areas used to be saved there; they live in memory now (plan 4.3).
        sketch::remove_old_marks();
        if hidden {
            self.desktop.main_hidden = true;
            self.desktop.hidden_at = Some(Instant::now());
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
        let root = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            root.update(cx, |this, cx| {
                if !this.desktop_prefs(cx).on {
                    // The modules' own windows go with it; they're still popped out on the next launch.
                    this.close_panel_windows(cx);
                    return true;
                }
                this.hide_main(window, cx);
                false
            })
            .unwrap_or(true)
        });
        // Shown by other ways (a notification's action, an agent bringing winfer forward).
        cx.observe_window_activation(window, |this, window, cx| {
            let settled = this.desktop.hidden_at.is_none_or(|t| t.elapsed() > Duration::from_secs(1));
            if window.is_window_active() && this.desktop.main_hidden && settled {
                this.main_is_shown(cx);
            }
        })
        .detach();
        let (tx, rx) = async_channel::unbounded::<Event>();
        platform.listen(tx);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let done = this.update_in(cx, |this, window, cx| match event {
                    Event::Menu(id) | Event::Hotkey(id) => {
                        if let Some(pick) = Pick::of(id) {
                            this.desktop_pick(pick, window, cx);
                        }
                    }
                    Event::CardPin(id) => this.card_act(id, card::CardAct::Pin, window, cx),
                    Event::CardClose(id) => this.card_act(id, card::CardAct::Close, window, cx),
                    Event::CardOpen(id) => {
                        if let Some(target) = this.card_open_target(id) {
                            this.card_act(id, card::CardAct::Open(target), window, cx);
                        }
                    }
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let tick = this.update_in(cx, |this, window, cx| {
                    this.desktop_tick(window, cx);
                    #[cfg(debug_assertions)]
                    this.desktop_dev_pick(window, cx);
                });
                if tick.is_err() {
                    break;
                }
            }
        })
        .detach();
        // The main window closed outside desktop mode: nothing is left to act on a shortcut.
        cx.on_release(|this, cx| {
            let platform = desktop::platform();
            platform.set_hotkeys(&[]);
            platform.set_tray(None, desktop::TrayMark::None);
            this.close_companions(cx);
            this.close_card_windows(cx);
            crate::desktop::helper::stop();
            this.close_overlay_windows(cx);
        })
        .detach();
    }

    fn desktop_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // First: nothing below may keep an input-catching mode from ending.
        self.drawing_tick(cx);
        if !self.state.read(cx).hydrated {
            return;
        }
        let platform = desktop::platform();
        let prefs = self.desktop_prefs(cx);
        self.desktop.ticks = self.desktop.ticks.wrapping_add(1);
        let second = self.desktop.ticks.is_multiple_of((1000 / TICK.as_millis()) as u32);
        if self.desktop.hotkeys != Some(prefs.on) {
            self.desktop.hotkeys = Some(prefs.on);
            let refused = platform.set_hotkeys(&model::hotkeys(prefs.on));
            let taken: Vec<&str> = refused.iter().filter_map(|id| Pick::of(*id)).map(model::shortcut).collect();
            if !taken.is_empty() {
                self.toast(format!("These global shortcuts are taken by another app: {}", taken.join(", ")), cx);
            }
        }
        let just_enabled = prefs.on && !self.desktop.active;
        if prefs.on != self.desktop.active {
            self.desktop.active = prefs.on;
            if prefs.on {
                self.hide_main(window, cx);
            } else {
                self.close_companions(cx);
                self.show_main(window, cx);
            }
        }
        // The setting was off after all (the state changed since winfer started hidden).
        if !prefs.on && self.desktop.main_hidden {
            self.show_main(window, cx);
        }
        if self.desktop.hide_after.is_some_and(|t| t <= Instant::now()) && !window.is_fullscreen() {
            self.desktop.hide_after = None;
            if let Some(native) = NativeWindow::of(window) {
                platform.hide(native);
            }
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
        if self.desktop.main_hidden {
            // What the main window's frames otherwise do.
            if second || self.desktop.seen.is_none() {
                self.background_frame(window, cx);
            }
            self.start_unseen_panes(cx);
        } else {
            self.desktop.seen = Some(self.state.read(cx).all_panes().map(|p| p.id.clone()).collect());
        }
        self.cards_tick(second, cx);
        if second {
            self.jarvis_tick(prefs.on, window, cx);
        }
        // A desktop helper that crashed comes back (if it ran before), and syncs list + status immediately on entry.
        if prefs.on && (just_enabled || self.desktop.ticks == 1 || self.desktop.ticks.is_multiple_of(5 * (1000 / TICK.as_millis()) as u32)) {
            static CHECKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !CHECKING.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::thread::spawn(|| {
                    crate::desktop::helper::keep_alive();
                    CHECKING.store(false, std::sync::atomic::Ordering::SeqCst);
                });
            }
        }
        self.overlays_tick(cx);
        if (self.desktop.active || self.has_cards() || self.desktop.overlays.busy()) && (second || self.desktop.screens.is_empty()) {
            self.refresh_screens(cx);
        }
        self.sync_tray(cx);
        if !self.desktop.active {
            return;
        }
        if self.desktop.bubble.is_none() {
            self.open_bubble(&prefs, cx);
        }
        self.refresh_companions(cx);
    }

    /// The menu bar item: there in desktop mode, and in any mode while the user draws or Jarvis
    /// controls the computer.
    fn sync_tray(&mut self, cx: &mut Context<Self>) {
        let watching = self.menu_watching(cx);
        let settings = self.observe_settings(cx);
        // Watched, or paused at a level that watches: the menu bar says so and can change it.
        let eye = settings.level >= winfer_core::observe::Level::Apps;
        let prefs = self.desktop_prefs(cx);
        let marking = self.desktop.overlays.drawing();
        let controlling = self.desktop.computer.active();
        let menu = (self.desktop.active || marking || controlling || eye).then(|| {
            let mut menu = model::tray_menu(prefs.on, prefs.muted, self.menu_listening(cx), watching);
            if marking {
                menu = model::marking_menu(menu);
            }
            if controlling { model::control_menu(menu) } else { menu }
        });
        let seeing = eye && watching.is_some_and(|w| !w.paused);
        let mark = if controlling { desktop::TrayMark::Control } else if marking { desktop::TrayMark::Drawing } else if seeing { desktop::TrayMark::Watching } else { desktop::TrayMark::None };
        // The mark goes with the menu's lines, so this catches the icon too.
        if self.desktop.tray != menu {
            desktop::platform().set_tray(menu.as_deref(), mark);
            self.desktop.tray = menu;
        }
    }

    /// Looks at the screens again: when one came, went or changed, the windows go back to their
    /// saved places.
    fn refresh_screens(&mut self, cx: &mut Context<Self>) {
        let platform = desktop::platform();
        let screens = platform.screens();
        if screens == self.desktop.screens {
            return;
        }
        self.desktop.screens = screens;
        let prefs = self.desktop_prefs(cx);
        if let (Some(frame), Some(bubble)) = (prefs.bubble(&self.desktop.screens, BUBBLE), self.desktop.bubble.as_mut()) {
            bubble.frame = frame;
            if let Some(native) = bubble.native {
                platform.set_frame(native, frame);
            }
        }
        self.place_panel();
        self.sync_cards(cx);
        self.sync_overlays(cx);
    }

    /// Development aid: `WINFER_NATIVE_DESKTOP=history,type,mute,mode,main,tidy,sketch` does these
    /// from the bubble's menu, one every two seconds (without a mouse or the permission to drive
    /// one); `sketch` starts drawing, which takes the mouse and ends by itself after
    /// `guard::DEBUG_MAX`. Agents: never use it on the user's screens, and never leave an
    /// input-catching mode on in a smoke test (see `desktop::guard`). `cards` shows sample cards, `list` prints them; `draw` draws sample shapes, `point`
    /// moves the agent cursor to a sample target, `clear` clears the drawing.
    #[cfg(debug_assertions)]
    fn desktop_dev_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let every = (2000 / TICK.as_millis()) as u32;
        if !self.desktop.ticks.is_multiple_of(every) {
            return;
        }
        let Ok(list) = std::env::var("WINFER_NATIVE_DESKTOP") else { return };
        let name = list.split(',').nth((self.desktop.ticks / every) as usize - 1);
        match name {
            Some("cards") => return self.desktop_demo_cards(cx),
            Some("list") => return eprintln!("[desktop] {:?}", self.desktop_tool("demo", "desktop_list", &Value::Null, cx)),
            Some("draw" | "point" | "clear") => return self.desktop_demo_sketch(name.unwrap_or_default(), cx),
            Some("sketch") => return self.start_drawing(desktop::guard::Starter::Debug, cx),
            _ => {}
        }
        let pick = name.and_then(|name| match name {
            "history" => Some(Pick::History),
            "type" => Some(Pick::Type),
            "mute" => Some(Pick::ToggleMute),
            "mode" => Some(Pick::ToggleMode),
            "main" => Some(Pick::MainWindow),
            "tidy" => Some(Pick::Tidy),
            _ => None,
        });
        if let Some(pick) = pick {
            eprintln!("[desktop] {pick:?}");
            self.desktop_pick(pick, window, cx);
        }
    }

    /// Agents added while no tile draws them (Home's tasks): their processes start anyway. At a
    /// start without the window, those the window would have shown start too.
    fn start_unseen_panes(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        if s.providers.is_empty() {
            return;
        }
        let all: Vec<(String, bool)> = s.all_panes().map(|p| (p.id.clone(), p.remote.is_none() && !p.archived)).collect();
        let seen = self.desktop.seen.take().unwrap_or_else(|| {
            let shown: HashSet<String> = (s.view() == View::Workspace).then(|| s.active().and_then(|w| w.layout.as_ref()).map(leaves)).flatten().unwrap_or_default().into_iter().collect();
            all.iter().map(|(id, _)| id.clone()).filter(|id| !shown.contains(id)).collect()
        });
        for (id, local) in &all {
            if *local && !seen.contains(id) {
                self.start_detached(id, cx);
            }
        }
        self.desktop.seen = Some(all.into_iter().map(|(id, _)| id).collect());
    }

    /// Hides the main window; winfer leaves the Dock and the app switcher.
    fn hide_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.desktop.main_hidden = true;
        self.desktop.hidden_at = Some(Instant::now());
        // A fullscreen window leaves its Space first, or it stays behind as a black one.
        let wait = if window.is_fullscreen() {
            window.toggle_fullscreen();
            Duration::from_millis(1200)
        } else {
            Duration::ZERO
        };
        self.desktop.hide_after = Some(Instant::now() + wait);
        cx.notify();
    }

    fn main_is_shown(&mut self, cx: &mut Context<Self>) {
        self.desktop.main_hidden = false;
        self.desktop.hide_after = None;
        cx.set_activation_policy(ActivationPolicy::Regular);
        cx.notify();
    }

    /// Brings the main window up (in either mode).
    pub(super) fn show_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_hidden = self.desktop.main_hidden;
        self.main_is_shown(cx);
        match NativeWindow::of(window).filter(|_| was_hidden) {
            Some(native) => desktop::platform().focus(native),
            None => window.activate_window(),
        }
        cx.activate(true);
    }

    fn desktop_pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        match pick {
            Pick::MainWindow => self.show_main(window, cx),
            Pick::ToggleMode => {
                let on = !self.desktop_prefs(cx).on;
                self.set_desktop_mode(on, cx);
                // At once, not at the next tick.
                self.desktop_tick(window, cx);
            }
            Pick::ToggleMute => {
                let muted = !self.desktop_prefs(cx).muted;
                self.set_mic_muted(muted, window, cx);
            }
            Pick::Settings => {
                self.show_main(window, cx);
                self.execute(Command::Settings(Some("voice".into())), window, cx);
            }
            Pick::Quit => cx.quit(),
            Pick::Type => {
                if self.desktop.active {
                    self.desktop.typing = true;
                    self.refresh_companions(cx);
                }
            }
            Pick::History => {
                self.desktop.expanded = !self.desktop.expanded;
                // Home's last conversation, if it isn't running yet.
                if self.desktop.expanded
                    && self.has_saved_conductor(cx)
                    && let Err(e) = self.conductor(cx)
                {
                    self.toast(e, cx);
                }
                self.refresh_companions(cx);
            }
            Pick::Stop => {
                self.stop_voice(cx);
                // Stop also takes back what Jarvis asked to do.
                self.jarvis_decline_all();
            }
            Pick::Listen(mode) => {
                self.set_listen_mode(mode, cx);
                self.sync_wake(window, cx);
            }
            Pick::NextMode => {
                let next = self.listen_mode(cx).next();
                self.set_listen_mode(next, cx);
                self.sync_wake(window, cx);
            }
            Pick::NotYou => self.listen_not_you(cx),
            Pick::EndShadow => self.end_shadow(cx),
            Pick::SendOffer => self.listen_send_offer(cx),
            Pick::DismissOffer => self.listen_dismiss_offer(cx),
            Pick::Tidy => {
                self.tidy_cards(cx);
            }
            Pick::Draw => self.toggle_drawing(cx),
            Pick::AllLocal => self.set_all_local(!crate::local_tier::on(), cx),
            Pick::StopDrawing => self.stop_drawing(cx),
            Pick::StopControl => self.computer_stop(cx),
            Pick::ShowWatching => {
                if self.desktop.active {
                    self.observing.listing = !self.observing.listing;
                    self.desktop.dismissed = false;
                    self.refresh_companions(cx);
                } else {
                    self.show_main(window, cx);
                    self.execute(Command::Settings(Some("jarvis".into())), window, cx);
                }
            }
            Pick::PauseWatching(how) => self.pause_watching(how, cx),
            Pick::ResumeWatching => self.resume_watching(cx),
            Pick::Privacy => self.toggle_privacy(cx),
            Pick::Transcript => {
                let mut prefs = self.desktop_prefs(cx);
                prefs.hide_transcript = !prefs.hide_transcript;
                let shown = !prefs.hide_transcript;
                self.save_desktop_prefs(prefs, cx);
                // Shown again: what's there now appears; hidden: the panel goes at once.
                self.desktop.dismissed = !shown;
                self.desktop.expanded = false;
                self.refresh_companions(cx);
            }
        }
    }

    fn desktop_act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        let platform = desktop::platform();
        match act {
            Act::Press => {
                let bubble = self.desktop.bubble.as_ref().and_then(|b| b.native);
                if let (Some(from), Some(start)) = (platform.pointer(), bubble.and_then(|n| platform.frame(n))) {
                    self.desktop.drag = Some(Dragging { from, start, moved: false });
                }
            }
            Act::Drag => {
                let Some(now) = platform.pointer() else { return };
                let Some(drag) = self.desktop.drag.as_mut() else { return };
                drag.moved |= (now.x - drag.from.x).hypot(now.y - drag.from.y) > CLICK;
                if !drag.moved {
                    return;
                }
                let frame = place::dragged(drag.start, drag.from, now);
                self.move_bubble(frame);
            }
            Act::Release => {
                let Some(drag) = self.desktop.drag.take() else { return };
                if !drag.moved {
                    // Push-to-talk, as the title bar's wave button.
                    return self.toggle_voice(window, cx);
                }
                let Some(now) = platform.pointer() else { return };
                let mut prefs = self.desktop_prefs(cx);
                if let Some(frame) = prefs.dropped(&self.desktop.screens, place::dragged(drag.start, drag.from, now)) {
                    self.save_desktop_prefs(prefs, cx);
                    self.move_bubble(frame);
                }
            }
            Act::Menu => {
                let prefs = self.desktop_prefs(cx);
                platform.popup_menu(&model::bubble_menu(prefs.on, prefs.muted, self.desktop.expanded, self.voice_on(), self.listen_correctable(), self.desktop.overlays.drawing(), self.menu_listening(cx), self.menu_watching(cx), !prefs.hide_transcript));
            }
            Act::Pick(pick) => self.desktop_pick(pick, window, cx),
            Act::Say(text) => {
                if text.trim().is_empty() {
                    return;
                }
                self.desktop.notice = None;
                match self.voice_typed(&text, cx) {
                    Ok(()) => self.desktop.typing = false,
                    // The field stays, with what was typed.
                    Err(e) => self.toast(format!("Couldn't hand that to Home: {e}"), cx),
                }
                self.refresh_companions(cx);
            }
            Act::CloseInput => {
                self.desktop.typing = false;
                self.refresh_companions(cx);
            }
            Act::Dismiss => {
                self.desktop.dismissed = true;
                self.desktop.expanded = false;
                self.desktop.typing = false;
                self.desktop.notice = None;
                self.observing.listing = false;
                if let Some((id, _)) = self.remember_question() {
                    self.postpone_suggestion(&id, cx);
                }
                self.refresh_companions(cx);
            }
            Act::Remember(id, answer) => {
                match answer {
                    Some(keep) => self.answer_suggestion(&id, keep, cx),
                    None => self.postpone_suggestion(&id, cx),
                }
                self.refresh_companions(cx);
            }
            Act::Card(id, act) => self.card_act(id, act, window, cx),
            Act::Permission(open) => self.computer_permission(open, cx),
            Act::Approve(id, yes) => {
                self.jarvis_answer_card(&id, yes, cx);
                self.refresh_companions(cx);
            }
            Act::Sketch(act) => self.sketch_act(act, cx),
            Act::PanelHeight(h) => {
                self.desktop.panel_height = f64::from(h).ceil();
                self.place_panel();
            }
        }
    }

    fn move_bubble(&mut self, frame: Rect) {
        let Some(bubble) = self.desktop.bubble.as_mut() else { return };
        bubble.frame = frame;
        if let Some(native) = bubble.native {
            desktop::platform().set_frame(native, frame);
        }
        self.place_panel();
    }

    fn panel_frame(&self, bubble: Rect) -> Rect {
        let height = if self.desktop.panel_height > 0.0 { self.desktop.panel_height } else { PANEL_HEIGHT };
        match place::screen_of(&self.desktop.screens, bubble) {
            Some(screen) => place::beside(bubble, (PANEL_WIDTH, height), screen),
            None => Rect { x: bubble.right() - PANEL_WIDTH, y: bubble.y - height, w: PANEL_WIDTH, h: height },
        }
    }

    fn place_panel(&mut self) {
        let Some(bubble) = self.desktop.bubble.as_ref().map(|b| b.frame) else { return };
        let frame = self.panel_frame(bubble);
        let Some((panel, _)) = self.desktop.panel.as_mut().filter(|(p, _)| p.frame != frame) else { return };
        panel.frame = frame;
        if let Some(native) = panel.native {
            desktop::platform().set_frame(native, frame);
        }
    }

    fn open_bubble(&mut self, prefs: &Prefs, cx: &mut Context<Self>) {
        let Some(link) = self.desktop.link.clone() else { return };
        let Some(frame) = prefs.bubble(&self.desktop.screens, BUBBLE) else { return };
        let model = self.bubble_model(cx);
        self.desktop.bubble = open_companion(frame, desktop::Float::Companion, cx, move |_, cx| cx.new(|_| BubbleView::new(link, model)), false);
    }

    fn close_companions(&mut self, cx: &mut App) {
        let handles = [self.desktop.bubble.take().map(|b| b.handle), self.desktop.panel.take().map(|p| p.0.handle)];
        self.desktop.typing = false;
        self.desktop.expanded = false;
        self.desktop.drag = None;
        for handle in handles.into_iter().flatten() {
            close_window(handle, cx);
        }
    }

    fn menu_listening(&self, cx: &App) -> Option<model::Listening> {
        let shadow = self.listen_prefs(cx).shadowing(super::home::now_secs());
        crate::wake::supported().then(|| model::Listening { mode: self.listen_mode(cx), shadow })
    }

    fn menu_watching(&self, cx: &App) -> Option<model::Watching> {
        let s = self.observe_settings(cx);
        let now = winfer_core::memory::types::now_ms();
        (s.level > winfer_core::observe::Level::Off).then(|| model::Watching { level: s.level, paused: s.pause.active(now) })
    }

    /// The bubble's eye: shown while something outside winfer is observed, or paused at such a
    /// level.
    fn eye(&self, cx: &App) -> Option<model::Watching> {
        self.menu_watching(cx).filter(|w| w.level >= winfer_core::observe::Level::Apps)
    }

    fn desktop_facts(&self, cx: &App) -> Facts {
        let voice = self.voice_facts();
        Facts {
            muted: mic::muted(),
            listening: voice.listening || self.wake_hearing(),
            transcribing: voice.transcribing,
            speaking: crate::spoken::live_active() || crate::playback::is_playing(),
            thinking: voice.waiting || self.orchestrator_step(cx).is_some(),
            needs_you: self.waiting_for_user(cx).is_some(),
        }
    }

    /// Who waits for the user: a question on screen, or an agent that needs input.
    fn waiting_for_user(&self, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        if let Some(q) = self.questions.front() {
            return Some(match q.questions.get(q.answers.len()) {
                Some(ask) => ask.question.clone(),
                None => "A question waits in winfer.".into(),
            });
        }
        let pane = s.all_panes().find(|p| p.status == AgentStatus::NeedsInput)?;
        let workspace = s.workspaces.iter().find(|w| w.id == pane.workspace_id).map(|w| w.name.clone()).unwrap_or_default();
        Some(format!("{} in {workspace} needs you.", s.provider_name(&pane.provider)))
    }

    fn bubble_model(&self, cx: &App) -> BubbleModel {
        let pulse = self.desktop.pulse_until.is_some_and(|until| Instant::now() < until);
        BubbleModel { eye: self.eye(cx), pulse, local: crate::local_tier::on(), drawing: self.desktop.overlays.drawing(), controlling: self.desktop.computer.active(), look: model::look(self.desktop_facts(cx)), mic_open: mic::is_open(), muted: mic::muted(), correctable: self.listen_correctable(), theme: self.state.read(cx).theme.clone() }
    }

    /// What the panel says now.
    fn speech(&self, cx: &App) -> Speech {
        let voice = self.voice_facts();
        let items = self.home_model(CONDUCTOR).map(|m| &m.read(cx).state.items);
        let partial = || voice.waiting.then(|| items.and_then(|i| super::home::answer_of(i))).flatten();
        let you = Some(voice.heard).filter(|h| !h.is_empty()).or(voice.asked);
        Speech { you, jarvis: partial().or(voice.answered), notice: self.desktop.notice.clone(), question: self.waiting_for_user(cx), offer: self.listen_offer() }
    }

    /// Brings the bubble and the panel up to date.
    fn refresh_companions(&mut self, cx: &mut Context<Self>) {
        if !self.desktop.active {
            return;
        }
        let bubble = self.bubble_model(cx);
        if let Some(b) = &self.desktop.bubble {
            b.view.update(cx, |v, cx| v.set(bubble, cx));
        }
        let speech = self.speech(cx);
        if model::news(&self.desktop.speech, &speech) {
            self.desktop.changed = Some(Instant::now());
            self.desktop.dismissed = false;
        }
        self.desktop.speech = speech.clone();
        let talking = self.voice_on() || self.voice_facts().waiting;
        let confirms: Vec<panel::Confirm> = self.jarvis_cards().into_iter().map(|c| {
            let r = c.request;
            let mut detail = r.class.describe().to_string();
            if !r.place.is_empty() {
                detail.push_str(&format!(" · {}", r.place));
            }
            if let Some(intent) = r.intent.filter(|i| !i.is_empty()) {
                detail.push_str(&format!(" · why: {intent}"));
            }
            panel::Confirm { id: r.id, what: r.what, detail, click_only: r.requirement == winfer_core::jarvis_policy::Requirement::ClickOnly }
        }).collect();
        if !confirms.is_empty() {
            // A question stays up until it is answered or runs out.
            self.desktop.dismissed = false;
        }
        let control = self.computer_status();
        let permission = self.desktop.computer.missing.map(|p| p.label().to_string());
        let remember = self.remember_question();
        // The list is only read while it's open.
        let watching = self.watching_list(cx);
        let extra = control.is_some() || permission.is_some() || remember.is_some() || watching.is_some();
        // Hidden conversation: only questions, cards and what the user opens show the panel.
        let said = !self.desktop_prefs(cx).hide_transcript;
        let open = model::panel_open(PanelFacts {
            typing: self.desktop.typing,
            expanded: self.desktop.expanded,
            content: (said && !speech.is_empty()) || speech.offer.is_some() || speech.question.is_some() || !confirms.is_empty() || extra,
            active: (said && talking) || speech.question.is_some() || speech.offer.is_some() || !confirms.is_empty() || extra,
            dismissed: self.desktop.dismissed,
            since_change: self.desktop.changed.map_or(model::LINGER, |t| t.elapsed()),
        });
        // A report that has been shown long enough goes.
        if !open {
            self.desktop.notice = None;
        }
        let typing = self.desktop.typing;
        // A window that had the keyboard gives it back to the app in front only by closing.
        let give_back = self.desktop.panel.as_ref().is_some_and(|(_, keyboard)| *keyboard && !typing);
        if !open || give_back {
            if let Some((panel, _)) = self.desktop.panel.take() {
                close_window(panel.handle, cx);
            }
            if !open {
                return;
            }
        }
        let turns = if self.desktop.expanded {
            self.home_model(CONDUCTOR).map(|m| model::turns(&m.read(cx).state.items, HISTORY, super::home::answer_of)).unwrap_or_default()
        } else {
            Vec::new()
        };
        let model = PanelModel { speech, turns, expanded: self.desktop.expanded, typing, talking: self.voice_on(), theme: self.state.read(cx).theme.clone(), confirms, control, permission, remember, watching };
        match self.desktop.panel.as_mut() {
            Some((panel, keyboard)) => {
                if typing && !*keyboard {
                    *keyboard = true;
                    if let Some(native) = panel.native {
                        desktop::platform().focus(native);
                    }
                }
                panel.view.update(cx, |v, cx| v.set(model, cx));
            }
            None => {
                let (Some(link), Some(bubble)) = (self.desktop.link.clone(), self.desktop.bubble.as_ref().map(|b| b.frame)) else { return };
                let frame = self.panel_frame(bubble);
                self.desktop.panel = open_companion(frame, desktop::Float::Companion, cx, move |window, cx| cx.new(|cx| PanelView::new(link, model, window, cx)), typing).map(|p| (p, typing));
            }
        }
    }

    /// An error or a report, said next to the bubble while the main window can't show it.
    pub(super) fn desktop_notice(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.desktop.active {
            self.desktop.notice = Some(text.chars().take(400).collect());
            cx.notify();
        }
    }

    /// Draws the eye to the bubble for a moment.
    pub(super) fn desktop_pulse(&mut self, cx: &mut Context<Self>) {
        if self.desktop.active {
            self.desktop.pulse_until = Some(Instant::now() + PULSE);
            cx.notify();
        }
    }

    pub(super) fn main_window_hidden(&self) -> bool {
        self.desktop.main_hidden
    }

    /// Whether Jarvis desktop/bubble mode is active and the main winfer UI window is hidden or not
    /// focused, so web pages, visuals, and visual files should route to the desktop instead of the
    /// hidden browser panel, file viewer, or chat-only preview.
    pub(super) fn bubble_routes_to_desktop(&self) -> bool {
        crate::desktop::cards::bubble_routes_to_desktop(
            desktop::platform().supported(),
            self.desktop.active,
            self.desktop.main_hidden,
            crate::status::window_focused(),
        )
    }

    /// The conductor takes the user somewhere (they asked to see it): in desktop mode the main
    /// window comes up for it.
    pub(super) fn reveal_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.desktop.main_hidden {
            self.show_main(window, cx);
        }
    }
}

/// Removes a companion's window; deferred, as this may run from an event of that very window.
fn close_window(handle: AnyWindowHandle, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    });
}

/// A borderless window of the companion's at `frame`, floating over other apps; `keyboard`: it
/// takes it.
fn open_companion<V: Render>(frame: Rect, float: desktop::Float, cx: &mut App, view: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static, keyboard: bool) -> Option<Companion<V>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(0.0), px(0.0)), size(px(frame.w as f32), px(frame.h as f32))))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let mut made = None;
    let mut native = None;
    let handle = cx.open_window(options, |window, cx| {
        let view = view(window, cx);
        made = Some(view.clone());
        native = NativeWindow::of(window);
        // The component root (inputs need it), without its background.
        cx.new(|cx| gpui_kit::component::Root::new(view, window, cx).bg(transparent_black()))
    });
    let handle: AnyWindowHandle = handle.ok()?.into();
    if let Some(native) = native {
        let platform = desktop::platform();
        platform.float(native, float);
        platform.set_frame(native, frame);
        if keyboard {
            platform.focus(native);
        } else {
            platform.show(native);
        }
    }
    Some(Companion { handle, view: made?, native, frame })
}
