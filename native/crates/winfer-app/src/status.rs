//! Agent status on the app's GPUI state: the logic is `winfer_core::status`. Also which of
//! winfer's windows has the focus, which decides what the user has seen.

use crate::model::{AgentStatus, AppState};
use gpui_kit::{App, Context, Entity, Window};
use serde_json::Value;
use winfer_core::status as core;

pub use core::window_focused;

/// The main window's label. Panes only show there, so only its focus counts for [`window_focused`].
pub const MAIN_WINDOW: &str = "main";

/// Keeps `app` told whether `window` has the focus, for as long as its view `T` lives. For the main
/// window and those of popped-out modules: with any of them focused the user is at the desktop, and
/// the phone gets no pushes. Not for the desktop companion's (Jarvis's bubble, panel and cards):
/// they float over other apps, so the user may well be in one of those.
pub fn track_focus<T: 'static>(app: &tauri::AppHandle, label: impl Into<String>, window: &mut Window, cx: &mut Context<T>) {
    let label = label.into();
    app.set_focused(&label, window.is_window_active());
    let (tracked, name) = (app.clone(), label.clone());
    cx.observe_window_activation(window, move |_, window, _| tracked.set_focused(&name, window.is_window_active())).detach();
    // A window that closes doesn't report that it lost the focus.
    let app = app.clone();
    cx.on_release(move |_, _| app.set_focused(&label, false)).detach();
}

struct Gpui<'a> {
    state: &'a Entity<AppState>,
    cx: &'a mut App,
}

impl core::Cell for Gpui<'_> {
    fn get(&self) -> &AppState {
        self.state.read(self.cx)
    }
    fn set(&mut self, f: &mut dyn FnMut(&mut AppState)) {
        self.state.update(self.cx, |s, cx| {
            f(s);
            cx.notify();
        });
    }
}

/// `true` if this report finished the agent's work (for the review inbox).
pub fn report(state: &Entity<AppState>, id: &str, status: AgentStatus, message: Option<String>, cx: &mut App) -> bool {
    core::report(&mut Gpui { state, cx }, id, status, message)
}

pub fn notice(state: &Entity<AppState>, id: &str, message: Option<String>, cx: &mut App) {
    core::notice(&mut Gpui { state, cx }, id, message)
}

pub fn submitted(state: &Entity<AppState>, id: &str, line: &str, cx: &mut App) {
    core::submitted(&mut Gpui { state, cx }, id, line)
}

pub fn set_task(state: &Entity<AppState>, id: &str, line: &str, cx: &mut App) {
    core::set_task(&mut Gpui { state, cx }, id, line)
}

pub fn output(state: &Entity<AppState>, id: &str, cx: &mut App) {
    core::output(&mut Gpui { state, cx }, id)
}

pub fn hook(state: &Entity<AppState>, payload: &Value, cx: &mut App) -> bool {
    core::hook(&mut Gpui { state, cx }, payload)
}

pub fn tick(state: &Entity<AppState>, cx: &mut App) -> Vec<String> {
    core::tick(&mut Gpui { state, cx })
}

#[cfg(test)]
mod tests {
    use super::{MAIN_WINDOW, track_focus};
    use gpui_kit::{Context, IntoElement, Render, TestAppContext, VisualTestContext, Window, WindowHandle, div};
    use tauri::{AppHandle, Manager};

    struct Tracked;

    impl Tracked {
        fn new(app: &AppHandle, label: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
            track_focus(app, label, window, cx);
            Self
        }
    }

    impl Render for Tracked {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// Whether the main window has the focus, and whether any has.
    fn focus(app: &AppHandle) -> (bool, bool) {
        let main = app.get_webview_window(MAIN_WINDOW).unwrap().is_focused().unwrap();
        (main, app.webview_windows().values().any(|w| w.is_focused().unwrap()))
    }

    #[gpui_kit::test]
    fn the_focus_follows_the_windows(cx: &mut TestAppContext) {
        let app = AppHandle::new("focus-test");
        assert_eq!(focus(&app), (false, false), "no window yet");
        let main = cx.add_window(|window, cx| Tracked::new(&app, MAIN_WINDOW, window, cx));
        let popped = cx.add_window(|window, cx| Tracked::new(&app, "panel", window, cx));
        let activate = |window: WindowHandle<Tracked>, cx: &mut TestAppContext| {
            window.update(cx, |_, window, _| window.activate_window()).unwrap();
            cx.run_until_parked();
        };

        activate(main, cx);
        assert_eq!(focus(&app), (true, true));
        activate(popped, cx);
        assert_eq!(focus(&app), (false, true), "in a module's own window");
        activate(main, cx);
        assert_eq!(focus(&app), (true, true));
        VisualTestContext::from_window(main.into(), cx).deactivate_window();
        assert_eq!(focus(&app), (false, false), "in another app");

        activate(popped, cx);
        popped.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(focus(&app), (false, false), "closed while it had the focus");
    }
}
