//! The main window (port of `src/app/AppShell.tsx`): title bar, sidebar, tiled panes, side panel.

use crate::theme::T_XS;
use crate::backend;
use crate::code::session::{CodeEvent, CodeModel};
use crate::ui::code_view::{CodeView, OpenLink};
use crate::model::layout::{self, DropSide, LayoutNode, SplitDir, leaves};
use crate::model::{AddPane, AgentStatus, AppState, Pane, SidePanel, View};
use crate::status;
use crate::terminal::{self, Event as SessionEvent, Events, SESSIONS};
use crate::theme::{self, Colors};
use crate::ui::browser::{BrowserPanel, ToggleWindow};
use crate::ui::viewer::ViewerPanel;
use crate::ui::android::AndroidPanel;
use crate::ui::terminal_view::{self, TerminalView};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Theme as ComponentTheme, ThemeMode};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::Manager;
use winfer_backend::{providers, store};

#[path = "commands.rs"]
pub mod commands;
#[path = "answer.rs"]
mod answer;
#[path = "agent_api.rs"]
mod agent_api;
#[path = "schedule.rs"]
mod schedule;
#[path = "overlays.rs"]
mod overlays;
#[path = "welcome.rs"]
mod welcome;
#[path = "pull_requests.rs"]
mod pull_requests;
#[path = "workspace_tab.rs"]
mod workspace_tab;
#[path = "dialogs.rs"]
mod dialogs;
#[path = "settle_ui.rs"]
mod settle_ui;
#[path = "standby_ui.rs"]
mod standby_ui;
#[path = "convert_ui.rs"]
mod convert_ui;
#[path = "closing.rs"]
mod closing;
#[path = "thread_sync.rs"]
pub(crate) mod thread_sync;
#[path = "setup_ui.rs"]
mod setup_ui;
#[path = "settings.rs"]
mod settings;
#[path = "review.rs"]
mod review;
#[path = "usage.rs"]
pub(crate) mod usage;
#[path = "usage_shared.rs"]
mod usage_shared;
#[path = "new_menu.rs"]
mod new_menu;
#[path = "new_thread.rs"]
mod new_thread;
#[path = "thread_first.rs"]
mod thread_first;
#[path = "where_picker.rs"]
mod where_picker;
#[path = "pane_note.rs"]
mod pane_note;
#[path = "orchestration.rs"]
mod orchestration;
#[path = "progress.rs"]
mod progress;
#[path = "plugins.rs"]
mod plugins;
#[path = "menu.rs"]
mod menu;
#[path = "title_swap.rs"]
mod title_swap;
#[path = "model_badge.rs"]
pub(super) mod model_badge;
#[path = "sidebar.rs"]
mod sidebar;
#[path = "thread_groups.rs"]
mod thread_groups;
#[path = "pane_header.rs"]
pub(super) mod pane_header;
#[path = "worktrees.rs"]
mod worktrees;
#[path = "branches_page.rs"]
mod branches_page;
#[path = "pipelines.rs"]
mod pipelines;
#[path = "cleanup.rs"]
mod cleanup;
#[path = "landing.rs"]
mod landing;
#[path = "accounts.rs"]
mod accounts;
#[path = "failover.rs"]
mod failover;
#[path = "usage_page.rs"]
mod usage_page;
#[path = "usage_rings.rs"]
mod usage_rings;
#[path = "settings_more.rs"]
mod settings_more;
#[path = "local_tier_ui.rs"]
mod local_tier_ui;
#[path = "local_voice_ui.rs"]
mod local_voice_ui;
#[path = "settings_resets.rs"]
pub mod settings_resets;
#[path = "settings_plugins.rs"]
mod settings_plugins;
#[path = "settings_skills.rs"]
mod settings_skills;
#[path = "settings_harness.rs"]
mod settings_harness;
#[path = "settings_connect.rs"]
mod settings_connect;
#[path = "settings_integrations.rs"]
mod settings_integrations;
#[path = "settings_cloud.rs"]
mod settings_cloud;
#[path = "settings_teams.rs"]
mod settings_teams;
#[path = "teams_replies.rs"]
mod teams_replies;
#[path = "teams_facts.rs"]
mod teams_facts;
#[path = "teams_home.rs"]
mod teams_home;
#[path = "connect_ui.rs"]
mod connect_ui;
#[path = "git_logins.rs"]
mod git_logins;
#[path = "machines.rs"]
pub(crate) mod machines;
#[path = "machine_updates.rs"]
mod machine_updates;
#[path = "os_install.rs"]
mod os_install;
#[path = "connect_folder.rs"]
mod connect_folder;
#[path = "memory_ui.rs"]
mod memory_ui;
#[path = "observe_ui.rs"]
mod observe_ui;
#[path = "transcripts_ui.rs"]
mod transcripts_ui;
#[path = "settings_code.rs"]
mod settings_code;
#[path = "settings_kit.rs"]
mod settings_kit;
#[cfg(debug_assertions)]
#[path = "kit_gallery.rs"]
mod kit_gallery;
#[path = "settings_agents.rs"]
mod settings_agents;
#[path = "settings_system.rs"]
mod settings_system;
#[path = "model_logos.rs"]
mod model_logos;
#[path = "mobile.rs"]
mod mobile;
#[path = "mobile_panel.rs"]
mod mobile_panel;
#[path = "updates_ui.rs"]
mod updates_ui;
// Home's tools (Task 1 audits the file on its own branch): what voice used of it alone is unused.
#[allow(dead_code)]
#[path = "voice_tools.rs"]
pub mod voice_tools;
#[path = "voice_strip.rs"]
pub(super) mod voice_strip;
#[path = "voice_ui.rs"]
mod voice_ui;
#[path = "wake_ui.rs"]
mod wake_ui;
#[path = "listen_ui.rs"]
mod listen_ui;
#[path = "home.rs"]
mod home;
#[path = "split_threads.rs"]
mod split_threads;
pub(crate) use home::limit_reply;
#[path = "spoken_ui.rs"]
mod spoken_ui;
#[path = "proactive_ui.rs"]
mod proactive_ui;
#[path = "home_follow.rs"]
mod home_follow;
#[path = "home_nav.rs"]
pub(super) mod home_nav;
#[path = "home_view.rs"]
mod home_view;
// Threads-first model & API consumed by sidebar (Phase 2) and focused thread / overview (Phase 3).
#[path = "threads.rs"]
pub mod threads;
#[path = "server_card.rs"]
pub(crate) mod server_card;
#[path = "thread_view.rs"]
pub(super) mod thread_view;
#[path = "thread_overview.rs"]
pub(super) mod thread_overview;
#[path = "desktop/mod.rs"]
mod desktop_ui;
#[path = "jarvis_ui.rs"]
mod jarvis_ui;
#[path = "settings_jarvis.rs"]
mod settings_jarvis;
pub use desktop_ui::starts_hidden;

use agent_api::PendingQuestions;
use commands::Command;
use overlays::Entry;

actions!(winfer, [ToggleSidePanel, Quit, Hide, HideOthers, Minimize, Zoom]);

const GAP: f32 = 8.0;
const MIN_SIDEBAR: f32 = 180.0;
const MAX_SIDEBAR: f32 = 520.0;
const MIN_SIDE_PANEL: f32 = 280.0;
/// The panes keep at least this width next to the side panel (the panel gives way first); a tile
/// arrangement that would make one narrower shows stacked there.
const MIN_PANE_COLUMN: f32 = 340.0;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-c", terminal_view::Copy, Some("Terminal")),
        KeyBinding::new("cmd-v", terminal_view::Paste, Some("Terminal")),
        KeyBinding::new("tab", crate::ui::android::StageTab, Some("DeviceStage")),
        KeyBinding::new("shift-tab", crate::ui::android::StageBackTab, Some("DeviceStage")),
        KeyBinding::new("tab", terminal_view::SendTab, Some("Terminal")),
        KeyBinding::new("shift-tab", terminal_view::SendBackTab, Some("Terminal")),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &Minimize, cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        }
    });
    cx.on_action(|_: &Zoom, cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| window.zoom_window());
        }
    });
    // The macOS menu bar: the standard app and window items (Hide, Minimize, Quit) and their keys.
    cx.set_menus(vec![
        Menu::new("winfer").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide winfer", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::separator(),
            MenuItem::action("Quit winfer", Quit),
        ]),
        // Without an Edit menu, macOS never sends cut:/copy:/paste:/selectAll: to a focused WKWebView
        // (the plugin pages), so Cmd+V etc. do nothing there. GPUI inputs get the same items as actions.
        Menu::new("Edit").items({
            use gpui_kit::component::input;
            [
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
                MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            ]
        }),
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]);
}

/// `hidden`: desktop mode starts with only the bubble and the menu bar item.
pub fn open_main_window(hidden: bool, cx: &mut App) {
    #[allow(unused_mut)]
    let mut bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
    #[allow(unused_mut)]
    let mut kind = WindowKind::Normal;
    // Development aid: `WINFER_NATIVE_ON_TOP=1` keeps the window above the others, so it keeps
    // drawing for screenshots while another app covers the screen (macOS stops drawing covered
    // windows); `=park` also moves it off the screen's right edge but a sliver, out of the way.
    #[cfg(debug_assertions)]
    if let Ok(on_top) = std::env::var("WINFER_NATIVE_ON_TOP") {
        kind = WindowKind::PopUp;
        if on_top == "park"
            && let Some(display) = cx.primary_display()
        {
            let screen = display.bounds();
            bounds.origin = point(screen.origin.x + screen.size.width - px(8.0), screen.origin.y + px(60.0));
        }
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        kind,
        titlebar: Some(TitlebarOptions {
            title: Some("winfer".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.0), px(12.0))),
        }),
        focus: !hidden,
        show: !hidden,
        window_background: super::hole::window_background(),
        ..Default::default()
    };
    #[allow(unused_variables)]
    let handle = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| Root::new(window, cx));
        view.update(cx, |root, cx| {
            if !hidden {
                window.activate_window();
            }
            root.start_desktop(hidden, window, cx);
        });
        cx.new(|cx| gpui_kit::component::Root::new(view, window, cx).bg(transparent_black()))
    })
    .expect("failed to open window");
    if !hidden {
        cx.activate(true);
    }
    #[cfg(all(debug_assertions, feature = "snapshot"))]
    snapshot_loop(handle.into(), cx);
}

/// Development aid (a debug build with `--features snapshot`): `WINFER_NATIVE_SNAPSHOT=<file.png>`
/// draws the main window off screen every 2s (`WINFER_NATIVE_SNAPSHOT_EVERY=<ms>`) and saves it,
/// so the UI can be checked while the screen is locked or the window covered (macOS draws
/// neither).
#[cfg(all(debug_assertions, feature = "snapshot"))]
fn snapshot_loop(window: AnyWindowHandle, cx: &mut App) {
    let Ok(path) = std::env::var("WINFER_NATIVE_SNAPSHOT") else { return };
    let every = std::env::var("WINFER_NATIVE_SNAPSHOT_EVERY").ok().and_then(|v| v.parse().ok()).unwrap_or(2000u64);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(every)).await;
            let shot = cx.update(|cx| {
                cx.update_window(window, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                })
            });
            match shot {
                Ok(Ok(image)) => {
                    let tmp = format!("{path}.tmp.png");
                    match image.save(&tmp) {
                        Ok(()) => drop(std::fs::rename(&tmp, &path)),
                        Err(e) => eprintln!("snapshot: {e}"),
                    }
                }
                Ok(Err(e)) => eprintln!("snapshot: {e}"),
                Err(e) => {
                    eprintln!("snapshot: {e}");
                    break;
                }
            }
        }
    })
    .detach();
}

/// A side panel module (browser, devices, terminal, files) as the content of its own window.
struct PoppedPanel {
    panel: SidePanel,
    root: WeakEntity<Root>,
    /// The main window, where app shortcuts pressed here are run.
    main: AnyWindowHandle,
    /// Redraws with the root view: the side terminal's tabs and the panel's state live there.
    _root_changed: Option<Subscription>,
}

impl Render for PoppedPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel;
        let body = self.root.update(cx, |r, cx| r.render_popped_panel(panel, window, cx)).unwrap_or_else(|_| div().into_any_element());
        div()
            .size_full()
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                let _ = this.root.update(cx, |r, cx| {
                    r.note_user_activity();
                    // A click that reaches GPUI is outside the HTML webviews: keys belong to GPUI again.
                    r.viewer.read(cx).reclaim_keyboard();
                });
            }))
            // App shortcuts (⌘K, ⌘⇧U, ⌘⇧C, …) work from this window too, unless the browser owns the key.
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let _ = this.root.update(cx, |r, _| r.note_user_activity());
                if panel == SidePanel::Browser && crate::ui::browser::shortcuts::browser_owns_keystroke(&event.keystroke, crate::ui::browser::shortcuts::MAC) {
                    return;
                }
                let root = this.root.clone();
                let handled = this.main.update(cx, |_, window, cx| root.update(cx, |r, cx| r.handle_shortcut(event, window, cx)).unwrap_or(false));
                if handled.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }))
            .child(body)
    }
}

/// A side panel module's name, as its tab shows it.
fn panel_title(panel: SidePanel) -> &'static str {
    match panel {
        SidePanel::Browser => "Browser",
        SidePanel::Device => "Devices",
        SidePanel::Terminal => "Terminal",
        SidePanel::Viewer => "Files",
    }
}

fn panel_icon(panel: SidePanel) -> IconName {
    match panel {
        SidePanel::Browser => IconName::Globe,
        SidePanel::Device => IconName::Smartphone,
        SidePanel::Terminal => IconName::SquareTerminal,
        SidePanel::Viewer => IconName::FileText,
    }
}

/// Where each popped-out module's window was last, kept across launches (like the Tauri app's).
mod panel_bounds {
    use crate::model::SidePanel;
    use gpui_kit::*;
    use serde::{Deserialize, Serialize};
    use tauri::Manager;

    /// Logical (point) coordinates.
    #[derive(Serialize, Deserialize)]
    struct Saved {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    }

    fn path(panel: SidePanel) -> Option<std::path::PathBuf> {
        // The browser keeps the file it always had.
        let name = match panel {
            SidePanel::Browser => "browser-window.json".to_string(),
            p => format!("{}-window.json", p.name()),
        };
        crate::backend::app().path().app_data_dir().ok().map(|d| d.join(name))
    }

    /// The saved place, if it's still on a connected screen.
    pub fn load(panel: SidePanel, cx: &App) -> Option<Bounds<Pixels>> {
        let b: Saved = serde_json::from_slice(&std::fs::read(path(panel)?).ok()?).ok()?;
        if !(b.width >= 100.0 && b.height >= 100.0 && b.x.is_finite() && b.y.is_finite()) {
            return None;
        }
        let bounds = Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height)));
        cx.displays().iter().any(|d| d.bounds().intersects(&bounds)).then_some(bounds)
    }

    pub fn save(panel: SidePanel, window: &Window) {
        let mut b = window.window_bounds().get_bounds();
        // A window opens with its content this size; on macOS the bounds also count the title
        // bar, so saving them would make the window that much taller on every launch.
        if let WindowBounds::Windowed(_) = window.window_bounds() {
            b.size = window.viewport_size();
        }
        let saved = Saved { x: f32::from(b.origin.x), y: f32::from(b.origin.y), width: f32::from(b.size.width), height: f32::from(b.size.height) };
        if saved.width < 100.0 || saved.height < 100.0 {
            return;
        }
        if let (Some(path), Ok(json)) = (path(panel), serde_json::to_vec(&saved)) {
            let _ = std::fs::write(path, json);
        }
    }
}

struct Rect {
    id: String,
    bounds: Bounds<Pixels>,
}

struct Gutter {
    path: Vec<usize>,
    index: usize,
    dir: SplitDir,
    bounds: Bounds<Pixels>,
    span: f32,
}

struct GutterDrag {
    path: Vec<usize>,
    index: usize,
    dir: SplitDir,
    span: f32,
    start: Point<Pixels>,
    sizes: Vec<f64>,
}

const PANE_DRAG_THRESHOLD: f32 = 6.0;

enum Drag {
    Sidebar,
    SidePanel,
    Gutter(GutterDrag),
    Pane { id: String, start: Point<Pixels>, at: Point<Pixels>, active: bool },
}

/// What's kept outside the state for workspaces merged on load (same folder) moves to the kept
/// one: its merge history and its browser panel's saved cookies (unless the kept one has some).
fn rehome_merged_workspaces(merged: &[(String, String)]) {
    use tauri::Manager as _;
    let store: tauri::State<'_, store::Store> = backend::app().state();
    for (removed, kept) in merged {
        for mut m in store.search_merges("", Some(removed), i64::MAX).unwrap_or_default() {
            m.workspace_id = Some(kept.clone());
            let _ = store.add_merge(&m);
        }
    }
    let Ok(dir) = backend::app().path().app_data_dir().map(|d| d.join("browser-cookies")) else { return };
    // Workspace ids are file-name safe ("ws-1a2b3c4d"), as the browser names them.
    for (removed, kept) in merged {
        let (from, to) = (dir.join(format!("{removed}.cookies")), dir.join(format!("{kept}.cookies")));
        if from.exists() && !to.exists() {
            let _ = std::fs::rename(&from, &to);
        }
    }
}

fn place(node: &LayoutNode, bounds: Bounds<Pixels>, path: &mut Vec<usize>, rects: &mut Vec<Rect>, gutters: &mut Vec<Gutter>) {
    match node {
        LayoutNode::Leaf { pane_id } => rects.push(Rect { id: pane_id.clone(), bounds }),
        LayoutNode::Split { dir, sizes, children } => {
            let gaps = GAP * (children.len() as f32 - 1.0);
            let span = if *dir == SplitDir::Row { bounds.size.width } else { bounds.size.height } / px(1.0) - gaps;
            let mut offset = 0.0;
            for (i, child) in children.iter().enumerate() {
                let len = span * sizes[i] as f32;
                let child_bounds = if *dir == SplitDir::Row {
                    Bounds::new(point(bounds.origin.x + px(offset), bounds.origin.y), size(px(len), bounds.size.height))
                } else {
                    Bounds::new(point(bounds.origin.x, bounds.origin.y + px(offset)), size(bounds.size.width, px(len)))
                };
                path.push(i);
                place(child, child_bounds, path, rects, gutters);
                path.pop();
                if i + 1 < children.len() {
                    let gutter = if *dir == SplitDir::Row {
                        Bounds::new(point(child_bounds.right(), bounds.origin.y), size(px(GAP), bounds.size.height))
                    } else {
                        Bounds::new(point(bounds.origin.x, child_bounds.bottom()), size(bounds.size.width, px(GAP)))
                    };
                    gutters.push(Gutter { path: path.clone(), index: i, dir: *dir, bounds: gutter, span });
                }
                offset += len + GAP;
            }
        }
    }
}

/// The drop zone for a pane dragged over `bounds`: its nearest edge (panes in one column: top
/// or bottom).
fn drop_side(bounds: Bounds<Pixels>, at: Point<Pixels>, stacked: bool) -> DropSide {
    let x = (at.x - bounds.left()) / bounds.size.width;
    let y = (at.y - bounds.top()) / bounds.size.height;
    layout::nearest_side(x as f64, y as f64, stacked)
}

/// The arrangement the Overview shows and edits: the open group's (its own, or the default one
/// for a fresh group), else the Overview's.
fn arrangement(s: &AppState, narrow: bool) -> Option<LayoutNode> {
    match s.group_view() {
        Some(g) => g.layout(narrow),
        None => s.overview.layout.clone(),
    }
}

/// Changes the shown arrangement (a drop or a resize) and keeps it: in the open group's own
/// layout, else in the Overview's. The full Overview layout is edited even while the project
/// filter hides some tiles, so they keep their places.
fn edit_arrangement(s: &mut AppState, narrow: bool, f: impl FnOnce(&LayoutNode) -> LayoutNode) {
    if s.view() == View::Workspace {
        // The project tab: the project's own pane layout.
        if let Some(w) = s.active_mut()
            && let Some(tree) = w.layout.as_ref()
        {
            w.layout = Some(f(tree));
        }
    } else if let Some(g) = s.group_view() {
        let Some(tree) = g.layout(narrow) else { return };
        let id = g.id.clone();
        s.thread_groups.set_layout(&id, f(&tree));
    } else if let Some(tree) = s.overview.layout.as_ref() {
        s.overview.layout = Some(f(tree));
    }
}

/// How many columns of a usable width fit side by side in `bounds` (at least one).
fn columns_that_fit(bounds: Bounds<Pixels>) -> usize {
    let width = bounds.size.width / px(1.0);
    (((width + GAP) / (MIN_PANE_COLUMN + GAP)).floor() as usize).max(1)
}

/// Whether `tree` placed in `bounds` would leave some tile narrower than a usable column.
fn too_narrow_for_columns(tree: &LayoutNode, bounds: Bounds<Pixels>) -> bool {
    let mut rects = Vec::new();
    place(tree, bounds, &mut Vec::new(), &mut rects, &mut Vec::new());
    rects.iter().any(|r| r.bounds.size.width < px(MIN_PANE_COLUMN))
}

fn status_color(status: AgentStatus, c: &Colors) -> Hsla {
    match status {
        AgentStatus::Idle => c.subtle,
        AgentStatus::Working => c.success,
        AgentStatus::NeedsInput => c.warning,
        AgentStatus::Done => c.accent,
        AgentStatus::Error => c.danger,
    }
}

pub struct Root {
    state: Entity<AppState>,
    events: Events,
    terminals: HashMap<String, Entity<TerminalView>>,
    /// winfer code panes shown as a chat: the process side and the view, and which panes chose it.
    code_models: HashMap<String, Entity<CodeModel>>,
    code_views: HashMap<String, Entity<CodeView>>,
    code_choice: HashMap<String, bool>,
    /// The windows of the side panel modules popped out of it (`AppState::popped_panels`).
    panel_windows: HashMap<SidePanel, AnyWindowHandle>,
    /// The popped-out modules' windows were opened again after launch.
    panels_restored: bool,
    /// The main window, whose root view this is.
    main_window: Option<AnyWindowHandle>,
    /// Modules whose window is about to open (`pop_out_panel` opens it deferred).
    panels_opening: std::collections::HashSet<SidePanel>,
    updates: updates_ui::UpdatesUi,
    /// Settings → Diagnostics: the list of usage data sent (telemetry.rs).
    pub(super) usage_info_open: bool,
    voice: voice_ui::VoiceUi,
    wake: wake_ui::WakeUi,
    listen: listen_ui::ListenUi,
    /// Live voice's orchestrators, one per workspace that has used one.
    home: home::Home,
    spoken: spoken_ui::SpokenUi,
    proactive: proactive_ui::ProactiveUi,
    desktop: desktop_ui::Desktop,
    /// The tile area's bounds as of the last frame.
    tile_bounds: Bounds<Pixels>,
    drag: Option<Drag>,
    save_task: Option<Task<()>>,
    last_saved: String,
    /// Numbers the snapshots taken, and the newest one written.
    save_seq: u64,
    saved_seq: Arc<Mutex<u64>>,
    focused_view: Option<String>,
    /// Holds the keyboard when no pane or field does, so app shortcuts always reach `handle_shortcut`.
    focus: FocusHandle,
    /// Tracks the main workspace area so modals can pull focus out of panes behind them.
    workspace_focus: FocusHandle,
    focus_outside: u8,
    /// The pane header under the pointer, whose hidden actions show; kept here, not as a hover
    /// style, so that a frame lays them out and paints them alike.
    hovered_header: Option<String>,
    browser: Entity<BrowserPanel>,
    viewer: Entity<ViewerPanel>,
    android: Entity<AndroidPanel>,
    side_open: Vec<String>,
    side_shown: Option<String>,
    applied_theme: Option<String>,
    toasts: commands::Toasts,
    questions: std::collections::VecDeque<PendingQuestions>,
    question_serial: u64,
    question_input: Option<Entity<gpui_kit::component::input::InputState>>,
    question_picked: Vec<usize>,
    palette_input: Option<Entity<gpui_kit::component::input::InputState>>,
    palette_entries: Vec<Entry>,
    palette_selected: usize,
    bg_notes: HashMap<String, Vec<String>>,
    bg_tasks: HashMap<String, Vec<pane_header::BgTask>>,
    /// When the thread auto-settle check last ran (ms).
    settle_checked: Option<u64>,
    standby: standby_ui::StandbyUi,
    bg_popover: Option<(String, Point<Pixels>)>,
    bg_ticking: bool,
    /// Background items (by id) whose output shows inline in the popover.
    bg_expanded: std::collections::HashSet<String>,
    #[cfg(debug_assertions)]
    dev_layer_opened: bool,
    usage: usage::UsageStore,
    wakes_loaded: bool,
    schedule: schedule::Schedule,
    memory: memory_ui::Memory,
    observing: observe_ui::Observing,
    transcripts: transcripts_ui::TranscriptsUi,
    review: review::ReviewStore,
    review_opened: bool,
    history: Option<review::HistoryUi>,
    settings: Option<settings::SettingsUi>,
    recording: Option<String>,
    suspend_saving: bool,
    orchestration: orchestration::Orchestration,
    progress_ui: progress::ProgressUi,
    plugins: plugins::PluginHost,
    menu: Option<menu::OpenMenu>,
    sidebar: sidebar::SidebarUi,
    meters: pane_header::PaneMeters,
    search: Option<pane_header::SearchBox>,
    worktrees: worktrees::WorktreesUi,
    branches_page: branches_page::BranchesPage,
    failover: accounts::Failover,
    usage_page: usage_page::UsagePage,
    more: settings_more::MoreSettings,
    plugin_page: settings_plugins::PluginsPage,
    skill_page: settings_skills::SkillsPage,
    harness_page: settings_harness::HarnessPage,
    connect_page: settings_connect::ConnectPage,
    teams_edit: teams_replies::Editing,
    teams_home: teams_home::TeamsHome,
    teams_projects: settings_teams::ProjectPicker,
    cloud: settings_cloud::CloudUi,
    connect: connect_ui::ConnectClient,
    mobile: mobile::MobileBridge,
    new_pane: Option<dialogs::NewPaneDialog>,
    model_dialog: Option<dialogs::ModelDialog>,
    diff_dialog: Option<dialogs::DiffDialog>,
    models: HashMap<String, Vec<dialogs::ModelInfo>>,
    new_menu: new_menu::NewMenu,
    pane_note: Option<pane_note::NoteUi>,
    welcome: welcome::WelcomeUi,
    thread_ui: thread_overview::ThreadUi,
}

/// Writes state snapshot number `seq` unless a newer one was already written: a save still on its
/// way in the background mustn't overwrite the one flushed on quit.
fn write_in_order(written: &Mutex<u64>, seq: u64, write: impl FnOnce()) {
    let mut last = written.lock().unwrap_or_else(|e| e.into_inner());
    if seq > *last {
        *last = seq;
        write();
    }
}

/// Closes modules' windows, remembering where each was; deferred, out of any update of theirs.
fn close_windows(windows: impl IntoIterator<Item = (SidePanel, AnyWindowHandle)>, cx: &mut App) {
    for (panel, handle) in windows {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| {
                panel_bounds::save(panel, window);
                window.remove_window();
            });
        });
    }
}

fn store_snapshot(snapshot: serde_json::Value) {
    if let Ok(snapshot) = serde_json::from_value(snapshot) {
        let _ = store::state_save(backend::app().state(), snapshot);
    }
}

impl Root {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The debounced save would be lost on quit and on any restart (they all quit through here),
        // or when the window closes first.
        cx.on_app_quit(|this, cx| {
            this.flush_save(cx);
            // The popped-out modules' windows open again where they are now.
            this.save_panel_bounds(cx);
            async {}
        })
        .detach();
        cx.on_release(|this, cx| {
            this.flush_save(cx);
            // The main window closed without anyone closing the modules' windows first (no desktop
            // mode on this platform): they'd stay open and blank. They open again on the next launch.
            close_windows(this.panel_windows.drain(), cx);
        })
        .detach();
        machines::set_root(cx.entity().downgrade(), cx);
        // The system switching between light and dark re-renders, which re-checks the theme.
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        let (tx, rx) = async_channel::unbounded::<SessionEvent>();
        let state = cx.new(|_| AppState::new());
        status::track_focus(backend::app(), status::MAIN_WINDOW, window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.sync_tile_pane(cx);
                this.state.update(cx, |s, cx| {
                    if s.see_focused_pane() {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        // Paired desktops show this machine's browser tabs (not what it shows of other machines).
        let shared_workspaces = Arc::new(parking_lot::Mutex::new(Vec::<(String, String)>::new()));
        let lookup = shared_workspaces.clone();
        winfer_core::browser_host::start(true, move || lookup.lock().clone());
        cx.observe(&state, move |this, _, cx| {
            *shared_workspaces.lock() = this.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| (w.id.clone(), w.name.clone())).collect();
            winfer_backend::browser::chrome::set_hardware_acceleration(this.state.read(cx).browser_settings().hardware_acceleration);
            // Here, not in a render: the main window may be hidden while a module's window is shown.
            this.restore_panel_windows(cx);
            this.raise_requested_panel(cx);
            this.schedule_save(cx);
            cx.notify();
        })
        .detach();

        let forward = tx.clone();
        backend::app().listen_any(move |event, payload| {
            if matches!(event, "pty://exit" | "agent://status" | "notification://action" | "mobile://request" | "mobile://changed" | "connect://changed" | "connect://peer" | "connect://message" | "connect://notice" | "teams://changed" | "teams://message" | "teams://missed" | "mcp://call" | "bg://note" | "bg://task" | "usage://report") || event.starts_with("browser://") {
                let _ = forward.try_send(SessionEvent::Backend(event.to_string(), payload.clone()));
            }
        });

        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_session_event(event, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Winfer Connect's once-a-second chores (with a window, to open tiles).
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let tick = this.update_in(cx, |this, window, cx| {
                    this.tick_connect(window, cx);
                    #[cfg(debug_assertions)]
                    this.dev_order(window, cx);
                    this.tick_voice(cx);
                });
                if tick.is_err() {
                    break;
                }
            }
        })
        .detach();

        let ticker = state.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let finished = cx.update(|cx| status::tick(&ticker, cx));
                if this.update(cx, |this, cx| {
                    for id in &finished {
                        this.agent_finished(id, cx);
                    }
                    this.tick_progress(cx);
                    this.tick_meters(cx);
                    this.tick_worktrees(cx);
                    this.tick_cleanup(cx);
                    this.tick_failover(cx);
                    this.deliver_bg_notes(cx);
                    this.tick_home(cx);
                    this.tick_standby(cx);
                    this.tick_thread_diffs(cx);
                    this.tick_heads(cx);
                    this.tick_prs(cx);
                    this.tick_pipelines(cx);
                    this.tick_memory(cx);
                    this.tick_observe(cx);
                    this.tick_transcripts(cx);
                    this.mark_local_chats(cx);
                    this.tick_proactive(cx);
                    this.tick_spoken(cx);
                    this.expire_questions(cx);
                    this.expire_orders(cx);
                    this.tick_phone_panel(cx);
                }).is_err() {
                    break;
                }
            }
        })
        .detach();

        let loading = state.clone();
        cx.spawn(async move |_, cx| {
            let snapshot = backend::background(|| store::state_load(backend::app().state()).map(|s| serde_json::to_value(s).unwrap_or(Value::Null))).await;
            let snapshot = snapshot.ok().and_then(Result::ok).unwrap_or(Value::Null);
            let _ = loading.update(cx, |s, cx| {
                s.hydrate(snapshot);
                let merged = std::mem::take(&mut s.merged_workspaces);
                if !merged.is_empty() {
                    std::thread::spawn(move || rehome_merged_workspaces(&merged));
                }
                theme::set_palette(&s.theme);
                // Development aid: open panes running these providers at launch.
                // Development aid: open (and switch to) a workspace for this folder.
                #[cfg(debug_assertions)]
                if let Ok(dir) = std::env::var("WINFER_NATIVE_WORKSPACE") {
                    let name = dir.rsplit('/').find(|p| !p.is_empty()).unwrap_or("workspace").to_string();
                    let id = s.create_workspace(&name, &dir);
                    s.set_active_workspace(&id);
                    if !s.expanded_workspaces.contains(&id) {
                        s.expanded_workspaces.push(id);
                    }
                }
                #[cfg(debug_assertions)]
                if let Ok(list) = std::env::var("WINFER_NATIVE_SPAWN") {
                    for provider in list.split(',').filter(|p| !p.is_empty()) {
                        s.add_pane(provider, AddPane { prompt: std::env::var("WINFER_NATIVE_PROMPT").ok(), model: std::env::var("WINFER_NATIVE_MODEL").ok(), ..AddPane::default() });
                    }
                }
                // Development aid: start on this view ("start", "workspace", "home", "overview", "branches[:remote|prs|pipelines]").
                #[cfg(debug_assertions)]
                if let Ok(view) = std::env::var("WINFER_NATIVE_VIEW") {
                    s.set_view(match view.as_str() { "home" => View::Home, "overview" => View::Overview, "workspace" => View::Workspace, "start" => View::Start, v if v.starts_with("branches") => View::Branches, v if v.starts_with("transcripts") => View::Transcripts, _ => View::Overview });
                }
                // Development aid: give the spawned panes these statuses (working:64:Writing tests,
                // needs::Run prisma migrate?, done:100, …) to check how the UI shows them.
                #[cfg(debug_assertions)]
                if let Ok(list) = std::env::var("WINFER_NATIVE_DEMO_STATUS") {
                    let ids: Vec<String> = s.workspaces.iter().find(|w| w.id == s.active_workspace_id).map(|w| w.panes.iter().map(|p| p.id.clone()).collect()).unwrap_or_default();
                    for (id, spec) in ids.iter().zip(list.split(',')) {
                        let mut parts = spec.splitn(3, ':');
                        let status = match parts.next() { Some("working") => AgentStatus::Working, Some("needs") => AgentStatus::NeedsInput, Some("done") => AgentStatus::Done, Some("error") => AgentStatus::Error, _ => AgentStatus::Idle };
                        let percent = parts.next().and_then(|p| p.parse().ok());
                        let step = parts.next().map(str::to_string);
                        if let Some(p) = s.workspaces.iter_mut().flat_map(|w| w.panes.iter_mut()).find(|p| p.id == *id) {
                            p.status = status;
                        }
                        let e = s.progress.entry(id.clone()).or_default();
                        e.percent = percent;
                        e.step = step;
                    }
                }
                cx.notify();
            });
            crate::telemetry::app_ready();
            let _ = loading.read_with(cx, |s, _| {
                crate::telemetry::settings_drift(&s.snapshot()["ui"], &crate::model::AppState::default_ui());
                crate::telemetry::workspace_size(crate::telemetry::WorkspaceSize {
                    workspaces: s.workspaces.len(),
                    panes: s.all_panes().count(),
                    max_panes: s.workspaces.iter().map(|w| w.panes.len()).max().unwrap_or(0),
                });
            });
            let found = tauri::async_runtime::spawn(providers::providers_list()).await;
            if let Ok(found) = found {
                let found = found.into_iter().map(|p| crate::model::AgentProvider { info: p.provider, installed: p.installed }).collect();
                let _ = loading.update(cx, |s, cx| {
                    s.set_providers(found);
                    cx.notify();
                });
            }
        })
        .detach();

        cx.defer_in(window, |this, _, cx| {
            this.start_usage(cx);
            this.start_updates(cx);
            if crate::telemetry::take_first_run_notice() {
                this.toast_action("winfer sends anonymous usage data (no prompts, code or paths) to improve the app", "Settings", Command::Settings(Some("diagnostics".into())), cx);
            }
            this.reload_plugins(cx);
        });
        let panel_state = state.clone();
        let browser = cx.new(|cx| BrowserPanel::new(panel_state, window, cx));
        #[cfg(windows)]
        {
            let app = cx.weak_entity();
            browser.update(cx, |b, _| b.app = Some(app));
        }
        cx.subscribe_in(&browser, window, |this, _, _: &ToggleWindow, window, cx| this.toggle_browser_window(window, cx)).detach();
        let viewer_state = state.clone();
        let viewer = cx.new(|cx| ViewerPanel::new(viewer_state, cx));
        cx.subscribe(&viewer, |this, _, _: &crate::ui::viewer::DockViewer, cx| this.dock_panel(SidePanel::Viewer, cx)).detach();
        let android_state = state.clone();
        let android = cx.new(|cx| AndroidPanel::new(android_state, cx));
        Self { android, orchestration: Default::default(), progress_ui: Default::default(), plugins: Default::default(), menu: None, sidebar: Default::default(), meters: Default::default(), search: None, worktrees: Default::default(), branches_page: Default::default(), failover: Default::default(), usage_page: Default::default(), more: Default::default(), plugin_page: Default::default(), skill_page: Default::default(), harness_page: Default::default(), connect_page: Default::default(), teams_edit: None, teams_home: Default::default(), teams_projects: Default::default(), cloud: Default::default(), connect: Default::default(), mobile: Default::default(), wakes_loaded: false, schedule: None, memory: Default::default(), observing: Default::default(), transcripts: Default::default(), usage: Default::default(), review: review::ReviewStore { queue_tests: true, ..Default::default() }, review_opened: false, history: None, settings: None, recording: None, suspend_saving: false, viewer, side_open: Vec::new(), side_shown: None, #[cfg(debug_assertions)] dev_layer_opened: false, new_pane: None, model_dialog: None, diff_dialog: None, models: HashMap::new(), new_menu: Default::default(), pane_note: None, welcome: Default::default(), thread_ui: Default::default(), toasts: Default::default(), questions: Default::default(), question_serial: 0, question_input: None, question_picked: Vec::new(), palette_input: None, palette_entries: Vec::new(), palette_selected: 0, bg_notes: HashMap::new(), bg_tasks: HashMap::new(), settle_checked: None, standby: Default::default(), bg_popover: None, bg_ticking: false, bg_expanded: Default::default(), applied_theme: None, browser, state, events: tx, terminals: HashMap::new(), code_models: HashMap::new(), code_views: HashMap::new(), code_choice: HashMap::new(), panel_windows: HashMap::new(), panels_restored: false, main_window: Some(window.window_handle()), panels_opening: Default::default(), hovered_header: None, updates: Default::default(), usage_info_open: false, voice: Default::default(), wake: Default::default(), listen: Default::default(), home: Default::default(), spoken: Default::default(), proactive: Default::default(), desktop: Default::default(), tile_bounds: Bounds::default(), drag: None, save_task: None, last_saved: String::new(), save_seq: 0, saved_seq: Default::default(), focused_view: None, focus: cx.focus_handle(), workspace_focus: cx.focus_handle(), focus_outside: 0 }
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if !self.state.read(cx).hydrated || self.suspend_saving {
            return;
        }
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let _ = this.update(cx, |this, cx| {
                let state = this.state.read(cx);
                let snapshot = state.snapshot();
                crate::telemetry::workspace_size(crate::telemetry::WorkspaceSize {
                    workspaces: state.workspaces.len(),
                    panes: state.all_panes().count(),
                    max_panes: state.workspaces.iter().map(|w| w.panes.len()).max().unwrap_or(0),
                });
                let json = snapshot.to_string();
                if json == this.last_saved {
                    return;
                }
                this.last_saved = json;
                this.save_seq += 1;
                let (written, seq) = (this.saved_seq.clone(), this.save_seq);
                backend::background(move || write_in_order(&written, seq, || store_snapshot(snapshot)));
            });
        }));
    }

    /// Saves the state now, on this thread: the app is going away.
    fn flush_save(&mut self, cx: &App) {
        let state = self.state.read(cx);
        // `suspend_saving`: an import staged for the next start mustn't be overwritten.
        if !state.hydrated || self.suspend_saving {
            return;
        }
        let snapshot = state.snapshot();
        self.save_task = None;
        self.save_seq += 1;
        write_in_order(&self.saved_seq, self.save_seq, || store_snapshot(snapshot));
    }

    fn on_session_event(&mut self, event: SessionEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SessionEvent::Dirty(id) => {
                if let Some(view) = self.terminals.get(&id) {
                    view.update(cx, |_, cx| cx.notify());
                } else if let Some(session) = SESSIONS.get(&id) {
                    session.painted();
                }
            }
            SessionEvent::Title(id, raw) => {
                self.state.update(cx, |s, cx| {
                    let Some(pane) = s.pane(&id) else { return };
                    let provider = s.providers.iter().find(|p| p.id == pane.provider);
                    let name = provider.map_or(String::new(), |p| p.name.clone());
                    let command = provider.and_then(|p| p.command.clone()).unwrap_or_default();
                    let title = crate::model::clean_agent_title(&raw, &[&name, &command, &pane.provider]);
                    if let Some(title) = title {
                        if let Some(pane) = s.pane_mut(&id).filter(|p| p.agent_title.as_ref() != Some(&title)) {
                            pane.agent_title = Some(title);
                            cx.notify();
                        }
                    }
                });
            }
            SessionEvent::Notice(id, message) => status::notice(&self.state, &id, message, cx),
            SessionEvent::Output(id) => {
                self.note_pane_output(&id, cx);
                status::output(&self.state, &id, cx);
                self.check_limit_output(&id, cx);
            }
            SessionEvent::DevUrl(id, url) => self.state.update(cx, |s, cx| {
                if let Some(p) = s.pane_mut(&id).filter(|p| p.dev_url.as_ref() != Some(&url)) {
                    p.dev_url = Some(url);
                    cx.notify();
                }
            }),
            SessionEvent::OpenLink { pane_id, link, editor } => self.open_link(pane_id, link, editor, window, cx),
            SessionEvent::Clipboard(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            SessionEvent::FirstOutput(id) => self.state.update(cx, |s, cx| {
                s.starting.remove(&id);
                cx.notify();
            }),
            SessionEvent::Standby(id) => self.state.update(cx, |s, cx| {
                s.starting.remove(&id);
                cx.notify();
            }),
            SessionEvent::Wake(id) => self.on_standby_input(&id, cx),
            SessionEvent::StartingProcess(id) => self.state.update(cx, |s, cx| {
                s.starting.insert(id, "process");
                cx.notify();
            }),
            SessionEvent::Worktree { pane_id, info } => self.state.update(cx, |s, cx| {
                if let Some(p) = s.pane_mut(&pane_id) {
                    p.wants_worktree = false;
                    if let Some(info) = info {
                        p.cwd = info.path.clone();
                        p.worktree = Some(info);
                    }
                }
                cx.notify();
            }),
            SessionEvent::Setup { pane_id, setup } => self.on_setup_event(pane_id, setup, cx),
            SessionEvent::SetupClearedWorktree { pane_id, cwd } => self.on_setup_cleared_worktree(pane_id, cwd, cx),
            SessionEvent::Spawned { pane_id, busy, task } => {
                if busy {
                    winfer_core::status::starts_with_prompt(&pane_id);
                }
                let status = if busy { AgentStatus::Working } else { AgentStatus::Idle };
                if self.state.read(cx).pane(&pane_id).is_some_and(|p| p.status == AgentStatus::Idle) {
                    self.state.update(cx, |s, cx| {
                        s.set_pane_status(&pane_id, status, true);
                        cx.notify();
                    });
                }
                if let Some(task) = task {
                    status::set_task(&self.state, &pane_id, &task, cx);
                }
            }
            SessionEvent::SpawnFailed(id) => {
                // An orchestrator that couldn't start: the next request tries again.
                self.orchestrator_exited(&id, 1, cx);
                self.state.update(cx, |s, cx| {
                    s.starting.remove(&id);
                    s.set_pane_status(&id, AgentStatus::Error, status::window_focused());
                    cx.notify();
                })
            }
            SessionEvent::Backend(event, payload) if event.starts_with("browser://") => {
                self.browser.update(cx, |b, cx| b.on_event(&event, &payload, cx));
            }
            SessionEvent::Backend(event, payload) => match event.as_str() {
                "agent://status" => {
                    if status::hook(&self.state, &payload, cx) {
                        if let Some(id) = payload["paneId"].as_str() {
                            self.agent_finished(id, cx);
                        }
                    }
                    if let Some(id) = payload["paneId"].as_str() {
                        self.on_meter_status(id, cx);
                    }
                }
                "mcp://call" => self.on_mcp_call(payload, window, cx),
                "notification://action" => self.on_notification_action(&payload, window, cx),
                "mobile://request" => self.on_mobile_request(&payload, window, cx),
                "mobile://changed" => self.on_mobile_changed(cx),
                "connect://changed" => self.on_connect_changed(window, cx),
                "connect://peer" => self.on_connect_peer(&payload, cx),
                "connect://notice" => {
                    use commands::{Toast, ToastKind};
                    let kind = if payload["ok"] == true { ToastKind::Success } else { ToastKind::Error };
                    self.push_toast(Toast::new(kind, payload["text"].as_str().unwrap_or_default().to_string()), cx);
                }
                "connect://message" => self.on_connect_message(&payload, window, cx),
                "teams://changed" => self.on_teams_changed(cx),
                "teams://message" => self.on_teams_message(&payload, cx),
                "teams://missed" => self.on_teams_missed(&payload, cx),
                "usage://report" => {
                    self.note_pane_report(&payload);
                    self.on_usage_report(&payload, cx);
                }
                "bg://note" => {
                    let (id, text) = (payload["paneId"].as_str().unwrap_or_default().to_string(), payload["text"].as_str().unwrap_or_default().to_string());
                    self.agent_told(id, text, cx);
                }
                "bg://task" => {
                    self.on_bg_task(&payload, cx);
                }
                "pty://exit" => {
                    let id = payload["paneId"].as_str().unwrap_or_default().to_string();
                    let code = payload["code"].as_u64().unwrap_or(0) as u32;
                    let pid = payload["pid"].as_u64().map(|p| p as u32);
                    // Put on standby: not over, and the machines showing it keep following it.
                    if terminal::stood_down(&id, pid) {
                        return;
                    }
                    crate::connect_term::exited(&id, code);
                    if terminal::on_exit(&id, code, pid) && !self.orchestrator_exited(&id, code, cx) {
                        if let Some(model) = self.code_models.get(&id) {
                            model.update(cx, |m, cx| m.on_exit(code, cx));
                        }
                        let next = if code == 0 { AgentStatus::Done } else { AgentStatus::Error };
                        status::report(&self.state, &id, next, Some(format!("exited with code {code}")), cx);
                        if code == 0 {
                            self.agent_finished(&id, cx);
                        }
                    }
                    self.state.update(cx, |s, cx| {
                        s.starting.remove(&id);
                        cx.notify();
                    });
                }
                _ => {}
            },
        }
    }

    fn terminal(&mut self, id: &str, cx: &mut Context<Self>) -> Entity<TerminalView> {
        if let Some(view) = self.terminals.get(id) {
            return view.clone();
        }
        let session = SESSIONS.get_or_create(id, &self.events);
        self.keep_settled_down(id, &session, cx);
        let (state, events) = (self.state.clone(), self.events.clone());
        let account = self.state.read(cx).pane(id).and_then(|p| self.account_for_pane(p));
        let view = cx.new(|cx| {
            let mut v = TerminalView::new(session, state, events, cx);
            v.start_account = account;
            v
        });
        cx.subscribe(&view, |this, _, ev: &crate::ui::setup_view::SetupActionEvent, cx| {
            this.handle_setup_action_deferred(ev.clone(), cx);
        })
        .detach();
        self.terminals.insert(id.to_string(), view.clone());
        view
    }

    /// Whether a winfer pane shows the chat instead of the TUI; decided once per pane so flipping
    /// the setting doesn't swap a running session's process.
    pub(super) fn uses_code(&mut self, provider: &str, id: &str, cx: &App) -> bool {
        if provider != "winfer" {
            return false;
        }
        if let Some(v) = self.code_choice.get(id) {
            return *v;
        }
        let on = self.state.read(cx).rest.get("codeWeb").and_then(|g| g["web"].as_bool()).unwrap_or(true) || (cfg!(debug_assertions) && std::env::var_os("WINFER_NATIVE_CODE_WEB").is_some());
        self.code_choice.insert(id.to_string(), on);
        on
    }

    /// The chat's process side, started on first use.
    pub(super) fn code_model(&mut self, id: &str, cx: &mut Context<Self>) -> Option<Entity<CodeModel>> {
        if let Some(m) = self.code_models.get(id) {
            return Some(m.clone());
        }
        let s = self.state.read(cx);
        let mut pane = s.pane(id)?.clone();
        let mut settings = terminal::SpawnSettings::of(s, &pane);
        if let Some(split) = self.split_prompt(id, cx) {
            settings.system_prompt = format!("{}\n\n{split}", settings.system_prompt.trim());
        }
        if pane.account_id.is_none() {
            pane.account_id = self.account_for_pane(&pane);
        }
        let session = SESSIONS.get_or_create(id, &self.events);
        session.resize(200, 50);
        self.keep_settled_down(id, &session, cx);
        let (events, app) = (self.events.clone(), self.state.clone());
        let phase = if pane.wants_worktree && pane.worktree.is_none() { "worktree" } else { "process" };
        self.state.update(cx, |s, cx| {
            s.starting.insert(pane.id.clone(), phase);
            cx.notify();
        });
        let model = cx.new(|cx| CodeModel::new(pane, settings, session, events, app, cx));
        self.code_models.insert(id.to_string(), model.clone());
        let pane_id = id.to_string();
        cx.observe(&model, move |this, _, cx| this.on_code_changed(&pane_id, cx)).detach();
        let pane_id = id.to_string();
        cx.subscribe(&model, move |this, chat, event: &CodeEvent, cx| match event {
            CodeEvent::InstallOs(machine) => this.install_os_from_chat(machine.clone(), &chat, cx),
            CodeEvent::Switched { from, to } => this.on_code_switched(&pane_id, from, to, cx),
            CodeEvent::Sent => this.bring_back_on_message(&pane_id, cx),
            CodeEvent::TurnDone => this.on_code_turn_done(&pane_id, cx),
        })
        .detach();
        Some(model)
    }

    /// Constructs a `CodeView` wired with pane link and sub-thread event subscriptions.
    pub(super) fn new_pane_code_view(
        &mut self,
        id: &str,
        model: Entity<CodeModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CodeView> {
        let app = self.state.clone();
        let view = cx.new(|cx| CodeView::new(model, app, window, cx));
        let pane = id.to_string();
        cx.subscribe_in(&view, window, move |this, _, OpenLink(href), window, cx| {
            if let Some(task) = href.strip_prefix("winfer://thread/") {
                return this.open_split_thread(task, cx);
            }
            let link = if href.starts_with("http://") || href.starts_with("https://") {
                terminal::Link::Web(href.clone())
            } else {
                let (name, line) = crate::code::links::split_line(href);
                // Agents write spaces in link targets as %20: look up the real path.
                let path = crate::ui::viewer::percent_decode(name.trim_start_matches("file://"));
                let path = winfer_core::folders::strip_drive_slash(&path).into_owned();
                let is_remote = this.state.read(cx).pane(&pane).is_some_and(|p| p.remote.is_some());
                // A local file the chat named: straight into the viewer.
                if !is_remote && std::path::Path::new(&path).is_absolute() && std::path::Path::new(&path).is_file() {
                    this.viewer.update(cx, |v, cx| v.open(path, line, false, cx));
                    return;
                }
                terminal::Link::File { path, line }
            };
            this.open_link(pane.clone(), link, false, window, cx);
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _, ev: &thread_view::SubThreadEvent, window, cx| {
            this.handle_sub_thread_event(ev.clone(), window, cx);
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _, ev: &crate::ui::setup_view::SetupActionEvent, window, cx| {
            this.handle_setup_action(ev.clone(), window, cx);
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _, ev: &server_card::ServerCardEvent, window, cx| this.server_card_clicked(ev.clone(), window, cx)).detach();
        view
    }

    fn code_view(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<CodeView>> {
        if let Some(v) = self.code_views.get(id) {
            return Some(v.clone());
        }
        let model = self.code_model(id, cx)?;
        let view = self.new_pane_code_view(id, model, window, cx);
        self.code_views.insert(id.to_string(), view.clone());
        Some(view)
    }

    /// The browser's own window, while it's popped out.
    pub(super) fn browser_window(&self) -> Option<AnyWindowHandle> {
        self.panel_windows.get(&SidePanel::Browser).copied()
    }

    /// Moves the browser panel into a window of its own, or back into the side panel.
    /// `window` is the main window (shortcuts pressed in the browser's window are run there).
    pub(super) fn toggle_browser_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel_window(SidePanel::Browser, window.window_handle(), cx);
    }

    /// Moves a side panel module into a window of its own, or back into the side panel.
    /// `main` is the main window (shortcuts pressed in the module's window are run there).
    pub(super) fn toggle_panel_window(&mut self, panel: SidePanel, main: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.panel_windows.contains_key(&panel) {
            self.dock_panel(panel, cx);
        } else {
            self.pop_out_panel(panel, main, cx);
        }
    }

    /// Puts a popped-out module back into the side panel, which shows it.
    pub(super) fn dock_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        let Some(handle) = self.panel_windows.remove(&panel) else { return };
        self.panel_docked(panel, cx);
        // Deferred: this may run from a key press in that very window, which is busy until it returns.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| {
                panel_bounds::save(panel, window);
                window.remove_window();
            });
        });
        self.update_state(cx, |s| {
            s.popped_panels.retain(|p| *p != panel);
            s.side_panel = Some(panel);
            s.browser_open = true;
        });
        cx.notify();
    }

    /// What a module needs once it's out of its window again (the window itself may still be there).
    fn panel_docked(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        match panel {
            SidePanel::Browser => self.browser.update(cx, |b, cx| {
                b.undocked = false;
                cx.notify();
            }),
            // Its HTML page is a native view inside that window: it goes with it, and the side panel builds its own.
            SidePanel::Viewer => self.viewer.update(cx, |v, cx| v.release_html(cx)),
            SidePanel::Device | SidePanel::Terminal => {}
        }
    }

    /// Opens a module's own window; `main` is the main window. The side panel stays as it is.
    fn pop_out_panel(&mut self, panel: SidePanel, main: AnyWindowHandle, cx: &mut Context<Self>) {
        if !self.panels_opening.insert(panel) {
            return;
        }
        let root = cx.entity().downgrade();
        let state = self.state.clone();
        let bounds = panel_bounds::load(panel, cx).unwrap_or_else(|| {
            let (w, h) = match panel {
                SidePanel::Browser | SidePanel::Viewer => (1100.0, 800.0),
                SidePanel::Terminal => (820.0, 520.0),
                SidePanel::Device => (460.0, 860.0),
            };
            // Leave room around it: on Windows the bounds are the client area, so a window as tall
            // as the screen's free area would put its title bar above the top edge.
            let mut wanted = size(px(w), px(h));
            if let Some(free) = cx.primary_display().map(|d| d.visible_bounds().size) {
                wanted = wanted.min(&size(free.width * 0.9, free.height * 0.9));
            }
            Bounds::centered(None, wanted, cx)
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(360.0), px(300.0))),
            titlebar: Some(TitlebarOptions { title: Some(format!("winfer {}", panel_title(panel).to_lowercase()).into()), ..Default::default() }),
            window_background: super::hole::window_background(),
            ..Default::default()
        };
        // Deferred: the window draws its first frame as it opens, and that reads this root view,
        // which is busy until this returns.
        let this = root.clone();
        cx.defer(move |cx| {
            let opened = cx.open_window(options, move |window, cx| {
                window.on_window_should_close(cx, {
                    let root = root.clone();
                    move |window, cx| {
                        // Closed by its own close button: the module goes back into the side panel (shown or not, as it was).
                        panel_bounds::save(panel, window);
                        let _ = root.update(cx, |this, cx| {
                            if this.panel_windows.remove(&panel).is_some() {
                                this.panel_docked(panel, cx);
                                this.update_state(cx, |s| s.popped_panels.retain(|p| *p != panel));
                            }
                            cx.notify();
                        });
                        true
                    }
                });
                let view = cx.new(|cx| {
                    status::track_focus(backend::app(), format!("panel-{panel:?}"), window, cx);
                    // The browser redraws itself and only takes the theme from the state; the others'
                    // windows also show what the root view keeps (the side terminal's tabs, plugins' buttons).
                    let changed = match (panel, root.upgrade()) {
                        (SidePanel::Browser, _) | (_, None) => cx.observe(&state, |_, _, cx| cx.notify()),
                        (_, Some(root)) => cx.observe(&root, |_, _, cx| cx.notify()),
                    };
                    PoppedPanel { panel, root: root.clone(), main, _root_changed: Some(changed) }
                });
                cx.new(|cx| gpui_kit::component::Root::new(view, window, cx).bg(transparent_black()))
            });
            let _ = this.update(cx, |this, cx| this.panel_window_opened(panel, opened.ok().map(Into::into), cx));
        });
    }

    /// Records a module's window once it's open (`None`: it couldn't be).
    fn panel_window_opened(&mut self, panel: SidePanel, handle: Option<AnyWindowHandle>, cx: &mut Context<Self>) {
        self.panels_opening.remove(&panel);
        let Some(handle) = handle else {
            // It stays in the side panel (also when it was to open again after a launch).
            self.update_state(cx, |s| s.popped_panels.retain(|p| *p != panel));
            return;
        };
        self.panel_windows.insert(panel, handle);
        if panel == SidePanel::Browser {
            self.browser.update(cx, |b, cx| {
                b.undocked = true;
                cx.notify();
            });
        }
        self.update_state(cx, |s| {
            if !s.popped_panels.contains(&panel) {
                s.popped_panels.push(panel);
            }
        });
        cx.notify();
    }

    /// Opens the windows of the modules that were popped out when winfer last quit, once the
    /// state is loaded. Not from a render: the main window may start hidden (desktop mode).
    fn restore_panel_windows(&mut self, cx: &mut Context<Self>) {
        if self.panels_restored || !self.state.read(cx).hydrated {
            return;
        }
        let Some(main) = self.main_window else { return };
        self.panels_restored = true;
        let panels = self.state.read(cx).popped_panels.clone();
        if panels.is_empty() {
            return;
        }
        // Deferred: windows aren't opened from inside a render.
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| {
                for panel in panels {
                    if !this.panel_windows.contains_key(&panel) {
                        this.pop_out_panel(panel, main, cx);
                    }
                }
            });
        });
    }

    /// Closes the popped-out modules' windows as the main window closes, leaving them popped out
    /// (`AppState::popped_panels`), so they open again with it on the next launch.
    pub(super) fn close_panel_windows(&mut self, cx: &mut Context<Self>) {
        close_windows(self.panel_windows.drain(), cx);
    }

    /// Remembers where each popped-out module's window is.
    fn save_panel_bounds(&self, cx: &mut Context<Self>) {
        for (panel, handle) in &self.panel_windows {
            let panel = *panel;
            let _ = handle.update(cx, |_, window, _| panel_bounds::save(panel, window));
        }
    }

    /// Shows a popped-out module asked for by `AppState::show_side_panel`.
    fn raise_requested_panel(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.state.read(cx).raise_panel else { return };
        self.state.update(cx, |s, _| s.raise_panel = None);
        if self.panel_windows.contains_key(&panel) {
            self.raise_panel_window(panel, cx);
        } else {
            // Its window is gone (or not open yet): show it in the side panel.
            self.update_state(cx, |s| {
                s.side_panel = Some(panel);
                s.browser_open = true;
            });
        }
    }

    /// Shows the browser for a page about to open in it: its own window while it's popped out
    /// (the side panel stays as it is), else the side panel's Browser tab.
    pub(super) fn reveal_browser(&mut self, cx: &mut Context<Self>) {
        self.reveal_panel(SidePanel::Browser, cx);
    }

    /// Shows a module: its own window while it's popped out, else the side panel on its tab.
    pub(super) fn reveal_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        if self.panel_windows.contains_key(&panel) {
            self.raise_panel_window(panel, cx);
            return;
        }
        self.update_state(cx, |s| {
            s.side_panel = Some(panel);
            s.browser_open = true;
        });
    }

    /// Brings a popped-out module's window to the front.
    pub(super) fn raise_panel_window(&self, panel: SidePanel, cx: &mut Context<Self>) {
        let Some(handle) = self.panel_windows.get(&panel).copied() else { return };
        // Deferred: this may run from a key press in that very window.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
    }

    /// A popped-out module's window content: the module, under a header with its name and a
    /// button that docks it back (the browser has that button in its own toolbar).
    fn render_popped_panel(&mut self, panel: SidePanel, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = theme::colors(&self.state.read(cx).theme);
        let sans = crate::fonts::sans(cx);
        if panel == SidePanel::Browser {
            return div().size_full().child(super::hole::root_background(c.panel)).text_color(c.fg).font_family(sans).child(super::hole::cutter(&self.browser, cx)).into_any_element();
        }
        let body: AnyElement = match panel {
            SidePanel::Viewer => {
                // This window has nothing drawn over the viewer: its HTML pages may show (here).
                self.viewer.update(cx, |v, cx| {
                    v.popped = true;
                    v.set_html_allowed(true, window, cx);
                });
                self.viewer.clone().into_any_element()
            }
            SidePanel::Terminal => self.render_side_terminal(&c, cx),
            SidePanel::Device | SidePanel::Browser => self.android.clone().into_any_element(),
        };
        // The files have a header of their own, with the dock button in it; the window's title names them.
        let header = (panel != SidePanel::Viewer).then(|| div().flex().items_center().gap(theme::SP_1).h(theme::H_HEADER).flex_shrink_0().px(theme::SP_4).border_b_1().border_color(c.edge)
            .child(Icon::new(panel_icon(panel)).size(theme::ICON_SM).text_color(c.muted))
            .child(div().pl(theme::SP_1).text_size(theme::T_SM).text_color(c.fg).child(panel_title(panel)))
            .child(div().flex_1())
            .children(if panel == SidePanel::Device { self.render_panel_actions("android", c, cx) } else { Vec::new() })
            .child(
                crate::ui::kit::icon_button(c, "dock-panel", false)
                    .tooltip(crate::ui::code_view::tip("Dock back into the side panel"))
                    .on_click(cx.listener(move |this, _, _, cx| this.dock_panel(panel, cx)))
                    .child(Icon::new(IconName::PanelRight).size(theme::ICON_SM)),
            ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(super::hole::root_background(c.panel))
            .text_color(c.fg)
            .font_family(sans)
            .children(header)
            .child(div().relative().flex_1().min_h_0().overflow_hidden().child(super::hole::background(c.app, Corners::default())).child(body))
            .into_any_element()
    }

    fn forget_code(&mut self, id: &str) {
        self.code_models.remove(id);
        self.code_views.remove(id);
        self.thread_ui.tile_code_views.remove(id);
    }

    /// A new session of `provider` (default: the default agent): a thread for a chat, a pane for a terminal.
    fn add_pane(&mut self, provider: Option<String>, opts: AddPane, window: &mut Window, cx: &mut Context<Self>) {
        let provider = provider.unwrap_or_else(|| self.state.read(cx).default_provider_id());
        self.open_session(&provider, opts, None, window, cx);
    }

    /// Runs what the user chose in an actionable notification.
    fn on_notification_action(&mut self, payload: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_connect_notification(payload, window, cx) || self.on_teams_draft_notification(payload, window, cx) || self.on_teams_notification(payload, cx) || self.on_remote_notification(payload, cx) {
            return;
        }
        let id = payload["paneId"].as_str().unwrap_or_default().to_string();
        let Some(pane) = self.state.read(cx).pane(&id).cloned() else { return };
        let name = self.state.read(cx).provider_name(&pane.provider);
        let target = commands::PaneRef::Id(id.clone());
        let text = payload["text"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
        let log = match (payload["action"].as_str().unwrap_or_default(), text) {
            ("approve", _) => {
                self.execute(Command::Approve(target), window, cx);
                Some(format!("Approved {name} from a notification"))
            }
            ("decline", _) => {
                // Esc cancels the pending request in Claude Code and Codex.
                self.execute(Command::Interrupt(target), window, cx);
                Some(format!("Declined {name} from a notification"))
            }
            ("reply", Some(text)) => {
                let short: String = text.chars().take(80).collect();
                self.execute(Command::SendText { target, text, submit: true }, window, cx);
                Some(format!("Answered {name}: {short}"))
            }
            _ => {
                self.show_main(window, cx);
                self.open_waiting_pane(&id, window, cx);
                None
            }
        };
        if let Some(text) = log {
            self.update_state(cx, |s| s.log_activity(&pane.workspace_id, text, Some(pane.provider.clone())));
        }
    }

    fn close_pane(&mut self, id: &str, cx: &mut Context<Self>) {
        // Home notes its worktree while the pane is still there.
        self.settle_home_tasks(cx);
        let was_remote_task_orch = self.state.read(cx).pane(id).is_some_and(|p| {
            p.provider != "shell"
                && (p.custom_title.as_deref().is_some_and(crate::model::is_task_title)
                    || p.orchestrator_title.as_deref().is_some_and(crate::model::is_task_title))
        });
        // A session on another machine closed here stays closed (it runs on there).
        if let Some(r) = self.state.read(cx).pane(id).and_then(|p| p.remote.as_ref()) {
            self.connect.dismissed.insert((r.peer.clone(), r.pane.clone()), std::time::Instant::now());
        }
        terminal::close(id);
        self.terminals.remove(id);
        self.forget_code(id);
        self.code_choice.remove(id);
        let id = id.to_string();
        self.state.update(cx, |s, cx| {
            s.remove_pane(&id);
            cx.notify();
        });
        self.settle_home_tasks(cx);
        if was_remote_task_orch {
            self.reconcile_orphan_headless(cx);
        }
    }

    /// Opens a link of a pane in the browser of the machine the pane runs on, whichever machine's
    /// tab the panel shows.
    pub(super) fn browse_from_pane(&mut self, pane_id: &str, url: String, mode: crate::ui::browser::OpenMode, window: &mut Window, cx: &mut Context<Self>) {
        let remote = {
            let s = self.state.read(cx);
            s.pane(pane_id).and_then(|p| {
                let r = p.remote.clone()?;
                let workspace = s.workspaces.iter().find(|w| w.id == p.workspace_id).and_then(|w| w.remote.as_ref()).filter(|w| w.peer == r.peer).map(|w| w.workspace.clone());
                Some((r.peer, Some(r.pane), workspace))
            })
        };
        match remote {
            Some((peer, pane, workspace)) => self.browse_on(&peer, pane.as_deref(), workspace.as_deref(), url, mode, cx),
            None => self.execute(Command::BrowserOpen { url, mode }, window, cx),
        }
    }

    /// `browse_from_pane` for a thread's row in the sidebar, which may have no pane open here.
    pub(super) fn browse_from_thread(&mut self, thread: &threads::ThreadKind, url: String, mode: crate::ui::browser::OpenMode, window: &mut Window, cx: &mut Context<Self>) {
        match thread {
            threads::ThreadKind::Pane { pane_id, .. } => self.browse_from_pane(pane_id, url, mode, window, cx),
            threads::ThreadKind::Task { task_id, .. } => {
                let remote = self.task(task_id).and_then(|t| Some((t.machine.clone()?, t.remote_pane.clone())));
                match remote {
                    Some((peer, pane)) => self.browse_on(&peer, pane.as_deref(), None, url, mode, cx),
                    None => self.execute(Command::BrowserOpen { url, mode }, window, cx),
                }
            }
        }
    }

    /// Opens `url` in a paired machine's browser, saying so when that fails: it must not land on
    /// this machine instead, where a `localhost` is another one.
    fn browse_on(&mut self, peer: &str, pane: Option<&str>, workspace: Option<&str>, url: String, mode: crate::ui::browser::OpenMode, cx: &mut Context<Self>) {
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        let there = match self.connect.mirrors.get(peer) {
            Some(m) => m.link_workspace(pane, workspace),
            None => workspace.map(str::to_string),
        };
        let Some(there) = there else {
            self.toast(format!("Couldn't open the link: {machine} isn't connected"), cx);
            return;
        };
        self.reveal_browser(cx);
        let id = winfer_core::connect_browser::remote_id(peer, &there);
        let opened = self.browser.update(cx, |b, cx| b.open_url(url, mode, Some(id), cx));
        cx.spawn(async move |this, cx| {
            if let Err(e) = opened.await {
                let _ = this.update(cx, |this, cx| this.toast(format!("Couldn't open the link on {machine}: {e}"), cx));
            }
        })
        .detach();
    }

    fn open_link(&mut self, pane_id: String, link: terminal::Link, editor: bool, window: &mut Window, cx: &mut Context<Self>) {
        match link {
            terminal::Link::Web(url) => self.browse_from_pane(&pane_id, url, crate::ui::browser::OpenMode::ReuseExact, window, cx),
            terminal::Link::File { path, line } => {
                let (remote, cwd, roots) = {
                    let s = self.state.read(cx);
                    match s.pane(&pane_id) {
                        Some(p) if p.remote.is_some() => {
                            let r = p.remote.clone().unwrap();
                            let mirror = self.connect.mirrors.get(&r.peer);
                            let rpane = mirror.and_then(|m| m.panes.iter().find(|rp| rp.id == r.pane));
                            let ws_root = rpane
                                .and_then(|rp| mirror?.workspace_roots.get(&rp.workspace_id).cloned())
                                .or_else(|| {
                                    s.workspaces
                                        .iter()
                                        .find(|w| w.id == p.workspace_id)
                                        .and_then(|w| w.remote.as_ref())
                                        .and_then(|rw| mirror?.workspace_roots.get(&rw.workspace).cloned())
                                });
                            let cwd = self
                                .code_models
                                .get(&pane_id)
                                .and_then(|m| m.read(cx).state.cwd.clone())
                                .filter(|c| !c.is_empty())
                                .or_else(|| rpane.map(|rp| rp.cwd.clone()).filter(|c| !c.is_empty()))
                                .or_else(|| ws_root.clone())
                                .unwrap_or_else(|| "~".to_string());
                            let roots = ws_root.map(|root| vec![root]);
                            (Some(r), cwd, roots)
                        }
                        Some(p) => (None, p.cwd.clone(), s.workspaces.iter().find(|w| w.id == p.workspace_id).map(|w| vec![w.root_dir.clone()])),
                        None => (None, self.side_terminal_pane(&pane_id, cx).map_or_else(|| "~".to_string(), |p| p.cwd), None),
                    }
                };
                let path = winfer_core::folders::strip_drive_slash(&path).into_owned();
                let is_absolute = winfer_core::folders::is_absolute_anywhere(&path);
                if let Some(remote) = remote {
                    cx.spawn(async move |this, cx| {
                        let query = path.clone();
                        let res = winfer_core::connect_files::call(
                            &remote.peer,
                            "resolve",
                            serde_json::json!({ "cwd": cwd, "path": query, "roots": roots }),
                        )
                        .await;
                        let _ = this.update(cx, |this, cx| match res {
                            Ok(v) => match v["path"].as_str() {
                                Some(found) => this.viewer.update(cx, |v, cx| v.open_remote(&remote.peer, found.to_string(), line, false, cx)),
                                None if is_absolute => this.toast(format!("Couldn't find {path} on {}", remote.machine), cx),
                                None => {}
                            },
                            Err(e) => this.toast(e, cx),
                        });
                    })
                    .detach();
                    return;
                }
                cx.spawn(async move |this, cx| {
                    let query = path.clone();
                    let found = tauri::async_runtime::spawn(async move { winfer_backend::files::files_resolve(cwd, vec![query], roots).await }).await.ok().and_then(|r| r.into_iter().next().flatten());
                    let _ = this.update(cx, |this, cx| {
                        let Some(found) = found else {
                            if is_absolute {
                                this.toast(format!("Couldn't find {path}"), cx);
                            }
                            return;
                        };
                        if editor {
                            let chosen = this.state.read(cx).editor.clone();
                            this.open_in_editor(found, chosen, cx);
                        } else if found.ends_with(".html") || found.ends_with(".htm") || found.ends_with(".svg") {
                            this.reveal_browser(cx);
                            this.browser.update(cx, |b, cx| b.open_url(format!("file://{found}"), crate::ui::browser::OpenMode::ReuseExact, None, cx)).detach();
                        } else {
                            this.viewer.update(cx, |v, cx| v.open(found, line, false, cx));
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn side_terminal_pane(&self, pane_id: &str, cx: &App) -> Option<Pane> {
        let workspace = pane_id.strip_prefix("side-terminal-")?;
        let w = self.state.read(cx).workspaces.iter().find(|w| w.id == workspace)?;
        Some(Pane { id: pane_id.to_string(), workspace_id: w.id.clone(), provider: "shell".to_string(), title: "Terminal".to_string(), cwd: w.root_dir.clone(), ..Default::default() })
    }

    fn side_terminal(&mut self, workspace: &str, cx: &mut Context<Self>) -> Option<Entity<TerminalView>> {
        let id = format!("side-terminal-{workspace}");
        let pane = self.side_terminal_pane(&id, cx)?;
        let view = self.terminal(&id, cx);
        view.update(cx, |v, _| v.own_pane = Some(pane));
        Some(view)
    }

    pub(super) fn close_side_terminal(&mut self, workspace: &str, cx: &mut Context<Self>) {
        let id = format!("side-terminal-{workspace}");
        terminal::close(&id);
        self.terminals.remove(&id);
        self.side_open.retain(|w| w != workspace);
        if self.side_shown.as_deref() == Some(workspace) {
            self.side_shown = self.side_open.last().cloned();
        }
        cx.notify();
    }

    fn render_side_terminal(&mut self, c: &Colors, cx: &mut Context<Self>) -> AnyElement {
        let c = *c;
        let active = self.state.read(cx).active_workspace_id.clone();
        self.side_open.retain(|id| self.state.read(cx).workspaces.iter().any(|w| w.id == *id));
        if self.side_open.is_empty() && !active.is_empty() {
            self.side_open.push(active.clone());
            self.side_shown = Some(active.clone());
        }
        let shown = self.side_shown.clone().filter(|w| self.side_open.contains(w)).or_else(|| self.side_open.last().cloned());
        let Some(workspace) = shown else { return div().into_any_element() };
        let Some(view) = self.side_terminal(&workspace, cx) else { return div().into_any_element() };
        let s = self.state.read(cx);
        let cwd = s.workspaces.iter().find(|w| w.id == workspace).map_or(String::new(), |w| w.root_dir.clone());
        let tabs: Vec<(String, String)> = self.side_open.iter().filter_map(|id| s.workspaces.iter().find(|w| w.id == *id).map(|w| (id.clone(), w.name.clone()))).collect();
        let show_tabs = tabs.len() > 1 || active != workspace;
        let offer_active = !self.side_open.contains(&active);
        let mut strip = div().flex().items_center().gap_1().h(px(32.0)).px_1p5();
        for (id, name) in tabs {
            let selected = id == workspace;
            let (show, close) = (id.clone(), id.clone());
            strip = strip.child(
                div().id(SharedString::from(format!("side-tab-{id}"))).flex().items_center().gap_1p5().max_w(px(160.0)).rounded_md().px_2().h(px(24.0)).text_xs().cursor_pointer()
                    .text_color(if selected { c.fg } else { c.muted }).when(selected, |d| d.bg(c.active))
                    .on_click(cx.listener(move |this, _, _, cx| { this.side_shown = Some(show.clone()); cx.notify(); }))
                    .child(div().truncate().child(name))
                    .child(
                        div().id(SharedString::from(format!("side-tab-x-{id}"))).cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.close_side_terminal(&close, cx); }))
                            .child(Icon::new(IconName::X).size(px(11.0)).text_color(c.subtle)),
                    ),
            );
        }
        let add_active = active.clone();
        let strip = strip.when(offer_active, |d| {
            d.child(
                div().id("side-add").rounded_sm().p_1().cursor_pointer().hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.side_open.push(add_active.clone());
                        this.side_shown = Some(add_active.clone());
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::Plus).size(px(14.0)).text_color(c.subtle)),
            )
        });
        let restart_id = workspace.clone();
        let mono = crate::fonts::mono(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(show_tabs, |d| d.child(strip))
            .child(
                div().flex().items_center().gap_2().px_3().py_1p5().text_xs().text_color(c.subtle)
                    .child(Icon::new(IconName::FolderOpen).size(px(12.0)))
                    .child(div().flex_1().min_w_0().truncate().font_family(mono).text_size(T_XS).child(cwd))
                    .child(
                        div().id("side-restart").rounded_sm().p_1().cursor_pointer().hover(move |d| d.bg(c.hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let id = format!("side-terminal-{restart_id}");
                                this.restart_pane(&id, cx);
                            }))
                            .child(Icon::new(IconName::RotateCw).size(px(12.0))),
                    ),
            )
            .child(div().flex_1().min_h_0().rounded_b(px(15.0)).overflow_hidden().py_1p5().pr_1().pl_2p5().child(view))
            .into_any_element()
    }

    fn render_side_panel(&mut self, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = *c;
        let panel = self.state.read(cx).side_panel();
        let popped = self.panel_windows.contains_key(&panel);
        let tab = |this: &Self, cx: &mut Context<Self>, id: &'static str, target: SidePanel| {
            let active = panel == target;
            crate::ui::kit::chip(c, id, active)
                // A tab always switches the side panel, also to a module in its own window (it then
                // offers to show or dock that window).
                .on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| {
                    s.side_panel = Some(target);
                    s.browser_open = true;
                })))
                .child(Icon::new(panel_icon(target)).size(theme::ICON_SM))
                .child(panel_title(target))
                .when(this.panel_windows.contains_key(&target), |d| d.child(Icon::new(IconName::AppWindow).size(theme::ICON_XS).text_color(c.subtle)))
        };
        let main = window.window_handle();
        let header = div().flex().items_center().gap(theme::SP_1).h(theme::H_HEADER).flex_shrink_0().px(theme::SP_4).border_b_1().border_color(c.edge)
            .child(tab(self, cx, "side-browser", SidePanel::Browser))
            .child(tab(self, cx, "side-device", SidePanel::Device))
            .child(tab(self, cx, "side-terminal", SidePanel::Terminal))
            .child(tab(self, cx, "side-viewer", SidePanel::Viewer))
            .child(div().flex_1())
            .children(match panel {
                _ if popped => Vec::new(),
                SidePanel::Browser => self.render_panel_actions("browser", c, cx),
                SidePanel::Device => self.render_panel_actions("android", c, cx),
                _ => Vec::new(),
            })
            // The browser has this button in its own toolbar.
            .when(!popped && panel != SidePanel::Browser, |d| {
                d.child(
                    crate::ui::kit::icon_button(c, "pop-out-panel", true)
                        .tooltip(crate::ui::code_view::tip(match panel {
                            SidePanel::Device => "Pop the devices out into their own window",
                            SidePanel::Terminal => "Pop the terminal out into its own window",
                            _ => "Pop the files out into their own window",
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_panel_window(panel, main, cx)))
                        .child(Icon::new(IconName::AppWindow).size(theme::ICON_SM)),
                )
            });
        let body: AnyElement = match panel {
            _ if popped => div().size_full().flex().flex_col().items_center().justify_center().gap_2().text_xs().text_color(c.muted)
                .child(Icon::new(IconName::AppWindow).size(px(20.0)))
                .child(format!("{} {} in {} own window.", match panel {
                    SidePanel::Browser => "The browser",
                    SidePanel::Device => "The devices",
                    SidePanel::Terminal => "The terminal",
                    SidePanel::Viewer => "The files",
                }, if matches!(panel, SidePanel::Device | SidePanel::Viewer) { "are" } else { "is" }, if matches!(panel, SidePanel::Device | SidePanel::Viewer) { "their" } else { "its" }))
                .child(div().flex().gap_2()
                    .child(div().id("show-panel-window").rounded_md().border_1().border_color(c.edge).px_3().py_1().cursor_pointer().text_color(c.fg).hover(move |d| d.bg(c.hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.raise_panel_window(panel, cx))).child("Show window"))
                    .child(div().id("dock-panel-back").rounded_md().border_1().border_color(c.edge).px_3().py_1().cursor_pointer().text_color(c.fg).hover(move |d| d.bg(c.hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.dock_panel(panel, cx))).child("Dock it back")))
                .into_any_element(),
            SidePanel::Browser => super::hole::cutter(&self.browser, cx).into_any_element(),
            SidePanel::Viewer => self.viewer.clone().into_any_element(),
            SidePanel::Terminal => self.render_side_terminal(&c, cx),
            SidePanel::Device => self.android.clone().into_any_element(),
        };
        div().size_full().flex().flex_col().child(header).child(
            div().relative().flex_1().min_h_0().rounded_b(px(11.0)).overflow_hidden()
                .child(super::hole::background(c.app, Corners { bottom_left: px(11.0), bottom_right: px(11.0), ..Default::default() }))
                .child(body),
        ).into_any_element()
    }

    /// Restarts a pane's process in place (a different model), resuming its session.
    fn restart_pane(&mut self, id: &str, cx: &mut Context<Self>) {
        terminal::close(id);
        self.terminals.remove(id);
        self.forget_code(id);
        self.focused_view = None;
        cx.notify();
    }

    fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_layer_open(cx) {
            if self.workspace_focus.contains_focused(window, cx) {
                self.focus.focus(window, cx);
                self.focused_view = None;
            }
            return;
        }
        if self.search.is_some() || self.sidebar.renaming.is_some() {
            return;
        }
        // The Archived view's list shows no pane: only one open full size there takes the keys.
        // Nor the Branches and Transcripts pages, which show none.
        let view = self.state.read(cx).view();
        let focused = self.state.read(cx).focused_pane_id.clone().filter(|id| match view {
            View::Archive => self.thread_ui.archive_open.as_ref() == Some(id),
            View::Branches | View::Transcripts => false,
            _ => true,
        });
        if focused == self.focused_view {
            return;
        }
        self.focused_view = focused.clone();
        if matches!(view, View::Archive | View::Branches | View::Transcripts) && focused.is_none() {
            self.focus.focus(window, cx);
        }
        // Not a pane: Home's chats focus their own composer; thread tiles in Overview focus
        // their active CodeView composer or TerminalView.
        if let Some(id) = focused.filter(|id| !crate::voice::is_orchestrator(id)) {
            if let Some(task_id) = self.focused_thread_tile(&id, cx) {
                self.focus_overview_thread_tile(&task_id, window, cx);
                return;
            }
            let provider = self.state.read(cx).pane(&id).map(|p| p.provider.clone()).unwrap_or_default();
            if self.uses_code(&provider, &id, cx) {
                if let Some(view) = self.code_view(&id, window, cx) {
                    view.update(cx, |v, cx| v.focus_composer(window, cx));
                }
            } else {
                let view = self.terminal(&id, cx);
                view.read(cx).focus.clone().focus(window, cx);
            }
        }
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() && event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            cx.notify();
            return;
        }
        match self.drag.as_mut() {
            Some(Drag::Sidebar) => {
                let width = (event.position.x / px(1.0)).clamp(MIN_SIDEBAR, MAX_SIDEBAR) as f64;
                self.state.update(cx, |s, cx| {
                    s.sidebar_width = width.round();
                    cx.notify();
                });
            }
            Some(Drag::SidePanel) => {
                let right = window.viewport_size().width / px(1.0) - 8.0;
                let width = ((right - event.position.x / px(1.0)) as f64).max(MIN_SIDE_PANEL as f64);
                self.state.update(cx, |s, cx| {
                    s.browser_width = width.round();
                    cx.notify();
                });
            }
            Some(Drag::Gutter(drag)) => {
                let moved = if drag.dir == SplitDir::Row { event.position.x - drag.start.x } else { event.position.y - drag.start.y };
                let delta = ((moved / px(1.0)) / drag.span) as f64;
                let mut sizes = drag.sizes.clone();
                let (a, b) = (drag.index, drag.index + 1);
                let d = delta.clamp(0.08 - sizes[a], sizes[b] - 0.08);
                sizes[a] += d;
                sizes[b] -= d;
                let path = drag.path.clone();
                let narrow = self.narrow_tiles();
                self.state.update(cx, |s, cx| {
                    edit_arrangement(s, narrow, |l| layout::set_sizes_at(l, &path, &sizes));
                    cx.notify();
                });
            }
            Some(Drag::Pane { start, at, active, .. }) => {
                *at = event.position;
                if !*active {
                    let dx = (event.position.x - start.x) / px(1.0);
                    let dy = (event.position.y - start.y) / px(1.0);
                    if dx.hypot(dy) >= PANE_DRAG_THRESHOLD {
                        *active = true;
                        gpui_kit::base::TextSelection::clear(window, cx);
                    }
                }
                cx.notify();
            }
            None => {}
        }
    }

    /// The layout the tiles show for the current view (a group's, the Overview's narrowed to the
    /// sidebar's project filter, or the active project's panes).
    pub(super) fn shown_layout(&self, cx: &App) -> Option<LayoutNode> {
        let width = self.tile_bounds.size.width / px(1.0);
        let s = self.state.read(cx);
        let tree = s.shown_layout(width > 0.0 && width < winfer_core::groups::NARROW_WIDTH)?;
        match &self.thread_ui.overview_only {
            Some(keep) if s.view() == View::Overview && s.group_view().is_none() => thread_first::prune_tiles(&tree, keep),
            _ if s.view() == View::Workspace && s.group_view().is_none() && self.project_pruned(&tree) => {
                let hidden = &self.thread_ui.project_hidden;
                hidden.iter().fold(Some(tree), |t, id| layout::remove_leaf(t.as_ref(), id))
            }
            _ => Some(tree),
        }
    }

    /// The project tab's focus never stays on a pane it hides (its thread was settled): the
    /// first pane that shows takes it, so keys and commands can't reach the settled thread.
    fn leave_settled_panes(&mut self, cx: &mut Context<Self>) {
        let next = {
            let s = self.state.read(cx);
            let hidden = s.view() == View::Workspace && s.focused_pane_id.as_ref().is_some_and(|f| self.thread_ui.project_hidden.contains(f));
            if !hidden {
                return;
            }
            self.shown_layout(cx).as_ref().map(leaves).and_then(|l| l.into_iter().next())
        };
        self.focused_view = None;
        self.state.update(cx, |s, _| match next {
            Some(id) => s.focus_pane(&id),
            None => s.focused_pane_id = None,
        });
    }

    /// Whether the project tab hides some of `tree`'s panes (their threads are settled).
    fn project_pruned(&self, tree: &LayoutNode) -> bool {
        !self.thread_ui.project_hidden.is_empty() && leaves(tree).iter().any(|l| self.thread_ui.project_hidden.contains(l))
    }

    /// Whether the tile area is narrow enough for a group of four to show as 2×2.
    fn narrow_tiles(&self) -> bool {
        let width = self.tile_bounds.size.width / px(1.0);
        width > 0.0 && width < winfer_core::groups::NARROW_WIDTH
    }

    /// The layout the tiles show instead of `tree` while the side panel is open and `tree` would
    /// leave a tile narrower than a usable column: a grid of the columns that fit (one column when
    /// only one does). Display only; the saved layout is untouched until the user arranges the
    /// reflowed tiles (see [`Self::edit_shown_arrangement`]).
    fn reflowed_tiles(&self, tree: &LayoutNode, cx: &App) -> Option<LayoutNode> {
        if !self.state.read(cx).browser_open || leaves(tree).len() < 2 || self.tile_bounds.size.width <= px(0.0) {
            return None;
        }
        too_narrow_for_columns(tree, self.tile_bounds).then(|| layout::reflowed(tree, columns_that_fit(self.tile_bounds)))
    }

    /// Applies a drop to the arrangement the tiles show. While they show reflowed, the edit
    /// starts from what shows, and that becomes the saved arrangement: a pane dropped beside
    /// another stays beside it instead of the reflow undoing it. Tiles the project filter hides
    /// keep a place at the end.
    fn edit_shown_arrangement(&mut self, f: impl FnOnce(&LayoutNode) -> LayoutNode, cx: &mut Context<Self>) {
        let narrow = self.narrow_tiles();
        let reflowed = self.tile_layout(cx).filter(|(_, _, reflowed)| *reflowed).map(|(_, shown, _)| shown);
        self.state.update(cx, |s, cx| {
            match reflowed {
                Some(shown) => {
                    let mut next = f(&shown);
                    edit_arrangement(s, narrow, |full| {
                        for id in leaves(full) {
                            if !leaves(&next).contains(&id) {
                                next = layout::add_tile(Some(&next), &id);
                            }
                        }
                        next
                    });
                }
                None => edit_arrangement(s, narrow, f),
            }
            cx.notify();
        });
    }

    /// Development aid steps for `WINFER_NATIVE_LAYER=keys:…`, by tile number in reading order:
    /// `move:2-1-bottom` drops tile 2 on tile 1's bottom edge (left, right, top, bottom), the same
    /// as a drag; `group:3` groups the first three tiles and opens the group.
    #[cfg(debug_assertions)]
    fn dev_arrange(&mut self, key: &str, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.shown_layout(cx).map(|t| leaves(&t)).unwrap_or_default();
        let tile = |n: &str| n.parse::<usize>().ok().and_then(|n| order.get(n.wrapping_sub(1)).cloned());
        if key.starts_with("group:") {
            let n = spec.parse::<usize>().unwrap_or(2).min(order.len());
            let mut group = None;
            self.update_state(cx, |s| {
                for id in order.iter().take(n).skip(1) {
                    group = s.thread_groups.join(id, &order[0]).ok().or(group.take());
                }
            });
            if let Some(group) = group {
                self.open_group(&group, None, window, cx);
            }
            return;
        }
        let parts: Vec<&str> = spec.split('-').collect();
        let side = match parts.get(2).copied() {
            Some("left") => DropSide::Left,
            Some("right") => DropSide::Right,
            Some("top") => DropSide::Top,
            _ => DropSide::Bottom,
        };
        let (Some(id), Some(target)) = (parts.first().and_then(|n| tile(n)), parts.get(1).and_then(|n| tile(n))) else {
            eprintln!("WINFER_NATIVE_LAYER keys: no tiles for “{key}”");
            return;
        };
        self.edit_shown_arrangement(|l| layout::move_pane(l, &id, &target, side), cx);
    }

    /// The saved layout of the current view, the layout the tiles show for it, and whether that
    /// is a reflowed one (beside the side panel).
    pub(super) fn tile_layout(&self, cx: &App) -> Option<(LayoutNode, LayoutNode, bool)> {
        let tree = self.shown_layout(cx)?;
        Some(match self.reflowed_tiles(&tree, cx) {
            Some(shown) => (tree, shown, true),
            None => (tree.clone(), tree, false),
        })
    }

    fn mouse_released(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let drag = self.drag.take();
        if let Some(Drag::Pane { id, active: true, .. }) = drag {
            if let Some((_, shown, _)) = self.tile_layout(cx) {
                let mut rects = Vec::new();
                place(&shown, self.tile_bounds, &mut Vec::new(), &mut rects, &mut Vec::new());
                if let Some(target) = rects.iter().find(|r| r.id != id && r.bounds.contains(&event.position)) {
                    // Any edge of any tile, in the Overview and in a group alike; tiles in one
                    // column (no room for two beside the side panel) take top and bottom only.
                    let side = drop_side(target.bounds, event.position, layout::is_one_column(&shown));
                    let target = target.id.clone();
                    self.edit_shown_arrangement(|l| layout::move_pane(l, &id, &target, side), cx);
                }
            }
        }
        cx.notify();
    }

    /// Minimize, maximize/restore and close, drawn where the OS doesn't (the title bar is ours):
    /// Windows, and Linux windows with client-side decorations. macOS keeps its traffic lights.
    /// On Windows the buttons are only hit-test areas (the OS handles the clicks); on Linux they act.
    fn render_window_controls(&self, c: &Colors, window: &Window) -> Option<AnyElement> {
        let windows = cfg!(target_os = "windows");
        let linux = cfg!(target_os = "linux");
        if !windows && !(linux && matches!(window.window_decorations(), Decorations::Client { .. })) {
            return None;
        }
        let c = *c;
        let supported = window.window_controls();
        let button = move |id: &'static str, icon: IconName, area: WindowControlArea| {
            let close = area == WindowControlArea::Close;
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.0))
                .h_full()
                .flex_shrink_0()
                .text_color(c.muted)
                .hover(move |d| if close { d.bg(c.danger).text_color(white()) } else { d.bg(c.hover).text_color(c.fg) })
                .when(windows, |d| d.window_control_area(area))
                .when(!windows, |d| {
                    d.on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        match area {
                            WindowControlArea::Min => window.minimize_window(),
                            WindowControlArea::Max => window.zoom_window(),
                            _ => window.remove_window(),
                        }
                    })
                })
                .child(Icon::new(icon).size(px(12.0)))
        };
        Some(
            div()
                .id("window-controls")
                .flex()
                .items_center()
                .h_full()
                .flex_shrink_0()
                .when(supported.minimize, |d| d.child(button("window-minimize", IconName::WindowMinimize, WindowControlArea::Min)))
                .when(supported.maximize, |d| {
                    d.child(if window.is_maximized() {
                        button("window-restore", IconName::WindowRestore, WindowControlArea::Max)
                    } else {
                        button("window-maximize", IconName::WindowMaximize, WindowControlArea::Max)
                    })
                })
                .child(button("window-close", IconName::WindowClose, WindowControlArea::Close))
                .into_any_element(),
        )
    }

    /// The project tab: its main part shows the project's panes, the chevron picks a project.
    fn render_workspace_tab(&self, name: SharedString, active: bool, no_workspace: bool, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use crate::theme::{H_BTN_SM, ICON_SM, ICON_XS, R_SM, SP_1, SP_3, SP_4, SP_5, T_SM};
        let keys = commands::keys_for(&Command::WorkspaceTab, self.state.read(cx));
        let main_tip = "The threads of this project as panes";
        let main_tip = keys.map_or(main_tip.to_string(), |k| format!("{main_tip} ({k})"));
        let part = move |d: Stateful<Div>| d.h_full().flex().items_center().cursor_pointer().when(!active, |d| d.hover(move |d| d.text_color(c.fg)));
        // A title bar segment (mockup `.seg`) in two parts: the name toggles, the chevron picks.
        div()
            .id("workspace-tab")
            .h(H_BTN_SM)
            .flex()
            .items_center()
            .min_w_0()
            .rounded(R_SM)
            .text_size(T_SM)
            .text_color(if active { c.fg } else { c.muted })
            .when(active, |d| d.bg(c.active))
            .child(
                part(div().id("tab-workspace"))
                    .gap(SP_3)
                    .min_w_0()
                    .pl(SP_5)
                    .pr(SP_1)
                    .tooltip(crate::ui::code_view::tip(main_tip))
                    .on_click(cx.listener(|this, _, _, cx| this.workspace_tab(cx)))
                    .child(Icon::new(IconName::LayoutGrid).size(ICON_SM).flex_shrink_0())
                    .child(div().min_w_0().max_w(px(220.0)).truncate().child(name)),
            )
            .child(
                part(div().id("tab-workspace-menu"))
                    .flex_shrink_0()
                    .pl(SP_1)
                    .pr(SP_4)
                    .text_color(c.subtle)
                    .when(no_workspace, |d| d.opacity(0.5))
                    .tooltip(crate::ui::code_view::tip("Switch project"))
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                        let at = e.position();
                        this.open_workspace_tab_menu(point(at.x - px(12.0), at.y + px(18.0)), cx);
                    }))
                    .child(Icon::new(IconName::ChevronDown).size(ICON_XS)),
            )
    }

    fn render_title_bar(&mut self, live_count: usize, c: &Colors, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::theme::{H_TITLEBAR, ICON, ICON_SM, R_MD, R_SM, SP_1, SP_3, SP_5, SP_7};
        // Room for macOS's traffic lights; elsewhere the window controls sit at the right edge.
        let mac = cfg!(target_os = "macos");
        let controls = self.render_window_controls(c, window);
        // Moves the window on Windows (the OS drags and snaps it, and a double click maximizes it).
        // Only on gaps between controls: over a button it would take the click for a title bar drag.
        let drag = || div().flex_1().h_full().when(cfg!(target_os = "windows"), |d| d.window_control_area(WindowControlArea::Drag));
        let s = self.state.read(cx);
        // With no workspace open the tab is just the welcome screen.
        let name: SharedString = workspace_tab::tab_label(s).into();
        let no_workspace = workspace_tab::workspace_tab_entries(s).is_empty();
        let view = s.view();
        let group_size = s.group_view().map(|g| g.members.len());
        let in_group = group_size.is_some();
        let live_on = self.voice_on();
        // Away from Home's chat, voice mode shows here instead of the button.
        let voice_pill = (self.voice_place(cx) == voice_strip::Place::Pill).then(|| self.voice_strip(cx)).flatten().map(|strip| {
            let root = cx.weak_entity();
            let on: voice_strip::OnAction = std::rc::Rc::new(move |action, window, cx| {
                let _ = root.update(cx, |this, cx| this.voice_strip_action(action, window, cx));
            });
            voice_strip::render_pill(*c, &strip, cx.listener(|this, _, window, cx| this.open_home_chat(window, cx)), on).into_any_element()
        });
        let all: Vec<&Pane> = s.all_panes().collect();
        let sessions = if self.home.loaded { live_count } else { all.iter().filter(|p| !p.archived).count() };
        // The sidebar's project filter narrows the Overview too: its tab names the project.
        let filtered = self.thread_ui.overview_only.as_ref().map(|keep| {
            let key = threads::active_filter(&self.sidebar.filters, self.sidebar.filter_workspace.as_deref());
            let label = self.sidebar.filters.iter().find(|f| f.key == key).map_or_else(String::new, |f| f.label.clone());
            (label, keep.len())
        });
        let (overview_label, sessions) = match filtered {
            Some((label, n)) if !label.is_empty() => (SharedString::from(format!("Overview · {label}")), n),
            _ => ("Overview".into(), sessions),
        };
        let archived = self.thread_ui.archived_count;
        let waiting = all.iter().any(|p| !p.archived && p.status == AgentStatus::NeedsInput);
        let c = *c;
        let workspace_tab = self.render_workspace_tab(name, workspace_tab::tab_active(&view), no_workspace, c, cx);
        let tab = move |id: &'static str, icon: IconName, label: SharedString, active: bool| {
            crate::ui::kit::segment(c, id, active).rounded(R_SM).child(Icon::new(icon).size(ICON_SM)).child(label)
        };
        // Mockup `.seg .c`: a quiet count after the label.
        let count = move |n: usize| div().text_size(T_XS).text_color(c.subtle).child(n.to_string());
        // Mockup `.btn.i`: the title bar's icon buttons.
        let icon_btn = move |id: &'static str, icon: IconName| crate::ui::kit::icon_button(c, id, false).child(Icon::new(icon).size(ICON));
        let set = |v: View| cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| this.state.update(cx, |s, cx| { s.set_view(v.clone()); cx.notify(); }));
        div()
            .id("title-bar")
            .h(H_TITLEBAR)
            .flex_shrink_0()
            .flex()
            .items_center()
            .pl(SP_7)
            .when(controls.is_none(), |d| d.pr(SP_5))
            .gap(SP_3)
            .text_color(c.muted)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                div().flex_1().h_full().flex().items_center().pl(px(if mac { 68.0 } else { 0.0 }))
                    .child(
                        icon_btn("toggle-sidebar", IconName::PanelLeft)
                            .tooltip(crate::ui::code_view::tip("Toggle sidebar"))
                            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::ToggleSidebar, window, cx))),
                    )
                    .child(drag()),
            )
            .child(
                div().flex().items_center().min_w_0().gap(SP_1).rounded(R_MD).bg(c.hover).p(SP_1)
                    // The start page: "What should agents do in …?" and a composer to start a thread.
                    .child(
                        tab("tab-start", IconName::MessageSquarePlus, "Start".into(), workspace_tab::lit_tab(&view, in_group) == Some(workspace_tab::TitleTab::Start))
                            .tooltip(crate::ui::code_view::tip("Start a thread"))
                            .on_click(cx.listener(|this, _, _, cx| this.show_start_page(cx))),
                    )
                    .child(workspace_tab)
                    .child(
                        tab("tab-overview", IconName::Layers, overview_label, workspace_tab::lit_tab(&view, in_group) == Some(workspace_tab::TitleTab::Overview))
                            .child(count(sessions))
                            .when(waiting, |d| d.child(div().size_1p5().rounded_full().bg(c.warning)))
                            .tooltip(crate::ui::code_view::tip(if view == View::Overview && !in_group {
                                "Exit Overview (⇧⌘O)"
                            } else {
                                "Overview of all threads & panes (⇧⌘O)"
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute(Command::View(commands::ViewTarget::Toggle), window, cx);
                            })),
                    )
                    // A group's threads side by side: the overview narrowed to them.
                    .when_some(group_size, |d, n| {
                        d.child(
                            tab("tab-group", IconName::Columns2, "Group".into(), true)
                                .child(count(n))
                                .tooltip(crate::ui::code_view::tip("Threads grouped side by side; drag one out in the sidebar to ungroup it")),
                        )
                    })
                    .when(archived > 0 || view == View::Archive, |d| {
                        d.child(
                            tab("tab-archive", IconName::Archive, "Archived".into(), workspace_tab::lit_tab(&view, in_group) == Some(workspace_tab::TitleTab::Archive))
                                .child(count(archived))
                                .on_click(set(View::Archive)),
                        )
                    })
                    // The Git page: every project's branches, worktrees and pull requests.
                    .child(
                        tab("tab-branches", IconName::GitBranch, "Git".into(), workspace_tab::lit_tab(&view, in_group) == Some(workspace_tab::TitleTab::Branches))
                            .tooltip(crate::ui::code_view::tip("Branches, worktrees & pull requests (⇧⌘G)"))
                            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::View(commands::ViewTarget::Set(View::Branches)), window, cx))),
                    )
                    // What was transcribed in the background; only where that works.
                    .when(crate::wake::can_record(), |d| {
                        d.child(
                            tab("tab-transcripts", IconName::Captions, "Transcripts".into(), workspace_tab::lit_tab(&view, in_group) == Some(workspace_tab::TitleTab::Transcripts))
                                .tooltip(crate::ui::code_view::tip("Transcribe in the background, then summarize it or ask about it"))
                                .on_click(cx.listener(|this, _, window, cx| this.execute(Command::View(commands::ViewTarget::Set(View::Transcripts)), window, cx))),
                        )
                    })
                    .children(self.render_page_tabs(c, cx)),
            )
            .child(
                div().flex_1().h_full().flex().items_center().justify_end().gap(SP_3)
                    .child(drag())
                    // Persistent watchers whose pane is gone.
                    .children(self.render_bg_chip(schedule::ORPHANS, c, cx))
                    .child(self.with_shared_usage(|this| this.render_usage_meter(c, cx)))
                    .children(self.render_transcribing_badge(c, cx))
                    .children(self.render_wake_badge(c, cx))
                    .child(voice_pill.unwrap_or_else(|| {
                        icon_btn("live-voice", IconName::AudioLines)
                            .when(live_on, |d| d.text_color(c.accent).bg(c.active))
                            .tooltip(crate::ui::code_view::tip(if self.voice_facts().listening { "Send voice request" } else if live_on { "Talk to Jarvis (steer)" } else { "Start live voice conversation" }))
                            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::LiveVoice, window, cx)))
                            .into_any_element()
                    }))
                    .child(
                        crate::ui::kit::button(c, "new-pane", crate::ui::kit::Look::Primary)
                            .tooltip(crate::ui::code_view::tip("New thread or terminal"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_new_menu(cx)))
                            .child(Icon::new(IconName::Plus).size(ICON_SM))
                            .child("New"),
                    )
                    .child(
                        icon_btn("toggle-side", IconName::PanelRight)
                            .tooltip(crate::ui::code_view::tip("Toggle side panel"))
                            .on_click(cx.listener(|_, _, window, cx| window.dispatch_action(Box::new(ToggleSidePanel), cx))),
                    ),
            )
            // `.children` of an Option: nothing on macOS.
            .children(controls.map(|controls| div().ml_2().h_full().child(controls)))
    }



    fn render_pane(&mut self, pane: &Pane, _index: usize, zoomed: bool, bounds: Bounds<Pixels>, origin: Point<Pixels>, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let code = if self.uses_code(&pane.provider, &pane.id, cx) { self.code_view(&pane.id, window, cx) } else { None };
        let is_code = code.is_some();
        let body: AnyElement = match code {
            Some(view) => {
                view.update(cx, |v, cx| {
                    v.set_host_tile(None);
                    v.set_sub_threads(None, cx);
                    v.reset_placeholder(window, cx);
                });
                view.into_any_element()
            }
            None => {
                let term = self.terminal(&pane.id, cx);
                term.update(cx, |t, _| t.host_tile_id = None);
                term.into_any_element()
            }
        };
        let header = self.render_header(pane, bounds.size.width / px(1.0), zoomed, c, cx);
        let search = if is_code { None } else { self.render_search(&pane.id, *c, cx) };
        let s = self.state.read(cx);
        // A chat whose setup row says what's going on needs no box over it.
        let setup_row = is_code && s.pane_setups.get(&pane.id).is_some_and(|st| st.should_display());
        let starting = s.starting.get(&pane.id).filter(|_| !setup_row).map(|p| if *p == "worktree" { "Creating worktree…".to_string() } else { format!("Starting {}…", s.provider_name(&pane.provider)) });
        let dragged = matches!(&self.drag, Some(Drag::Pane { id, active: true, .. }) if *id == pane.id);
        let focused = s.focused_pane_id.as_deref() == Some(&pane.id);
        let c = *c;
        let pane_id = pane.id.clone();
        let pane_ws_id = pane.workspace_id.clone();
        let body_pane_id = pane.id.clone();
        let body_ws_id = pane.workspace_id.clone();
        let body_wrap = if is_code {
            div().flex_1().min_h_0().rounded_b(theme::R_LG).overflow_hidden().child(body)
        } else {
            div().flex_1().min_h_0().rounded_b(theme::R_LG).overflow_hidden().pt_1p5().pb_1p5().pl_2p5().pr_1().child(body)
        }
        .capture_any_mouse_down(cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            if e.button == MouseButton::Left {
                let s = this.state.read(cx);
                let switch_ws = body_ws_id != crate::model::NO_PROJECT_WORKSPACE_ID && s.active_workspace_id != body_ws_id;
                if s.focused_pane_id.as_deref() != Some(body_pane_id.as_str()) || switch_ws {
                    this.update_state(cx, |s| s.focus_pane(&body_pane_id));
                }
            }
        }));
        div()
            .absolute()
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                let s = this.state.read(cx);
                let switch_ws = pane_ws_id != crate::model::NO_PROJECT_WORKSPACE_ID && s.active_workspace_id != pane_ws_id;
                if s.focused_pane_id.as_deref() != Some(pane_id.as_str()) || switch_ws {
                    this.update_state(cx, |s| s.focus_pane(&pane_id));
                }
            }))
            .left(bounds.origin.x - origin.x)
            .top(bounds.origin.y - origin.y)
            .w(bounds.size.width)
            .h(bounds.size.height)
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(theme::R_LG)
            .bg(c.app)
            // Focus: a faint accent ring just outside the card.
            .when(focused, |d| {
                d.shadow(vec![BoxShadow { color: theme::alpha(c.accent, 0.35), offset: point(px(0.0), px(0.0)), blur_radius: px(0.0), spread_radius: px(1.0), inset: false }])
            })
            .when(dragged, |d| d.opacity(0.35))
            .child(header)
            .child(body_wrap)
            .children(search)
            .when_some(starting, |d, text| {
                d.child(
                    div().absolute().top(px(32.0)).left_0().right_0().bottom_0().flex().items_center().justify_center().child(
                        div().rounded_md().border_1().border_color(c.edge).bg(c.raised).px_3().py_1p5().text_xs().text_color(c.muted).child(text),
                    ),
                )
            })
            // Paint the rounded border on top so inner views (chat/terminal) can never square off the bottom corners.
            .child(div().absolute().top_0().left_0().size_full().rounded(theme::R_LG).border_1().border_color(if focused { c.border_strong } else { c.border }))
    }

    fn render_tiles(&mut self, tree: Option<LayoutNode>, zoomed: Option<String>, threads: &threads::ThreadList, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let bounds = self.tile_bounds;
        let origin = bounds.origin;
        let mut area = div().relative().size_full();
        let Some(tree) = tree else {
            return area.child(self.render_welcome(*c, window, cx));
        };
        if bounds.size.width <= px(0.0) {
            return area;
        }
        let order = leaves(&tree);
        let mut rects = Vec::new();
        let mut gutters = Vec::new();
        match (&zoomed, self.reflowed_tiles(&tree, cx)) {
            (Some(id), _) if order.contains(id) => rects.push(Rect { id: id.clone(), bounds }),
            // Reflowed beside the side panel: equal sizes, no gutters (they'd resize the saved layout).
            (_, Some(shown)) => place(&shown, bounds, &mut Vec::new(), &mut rects, &mut Vec::new()),
            // No gutters while the project filter hides tiles (their paths would miss the saved layout).
            _ if self.state.read(cx).view() == View::Overview && self.state.read(cx).group_view().is_none() && self.thread_ui.overview_only.is_some() => place(&tree, bounds, &mut Vec::new(), &mut rects, &mut Vec::new()),
            // Nor while the project tab hides settled threads' panes.
            _ if self.state.read(cx).view() == View::Workspace && !self.thread_ui.project_hidden.is_empty() => place(&tree, bounds, &mut Vec::new(), &mut rects, &mut Vec::new()),
            _ => place(&tree, bounds, &mut Vec::new(), &mut rects, &mut gutters),
        }
        // The project tab keeps the project's own pane layout, but a thread's own agent pane shows
        // as its thread's tile (the Overview's) in the pane's place, under the pane's id so
        // splits, drag and drop, resize, zoom and ⌘1-9 keep working on the project's layout.
        let thread_leaves: std::collections::HashMap<String, String> =
            rects.iter().filter_map(|r| self.project_thread_tile(&r.id, cx).map(|t| (r.id.clone(), t))).collect();
        let pane_tile_ids: std::collections::HashSet<String> = rects
            .iter()
            .filter(|r| !thread_overview::is_thread_tile(&r.id) && !thread_leaves.contains_key(&r.id))
            .map(|r| r.id.clone())
            .collect();
        for rect in rects {
            let index = order.iter().position(|id| *id == rect.id).unwrap_or(0) + 1;
            let zoomed_here = zoomed.as_ref() == Some(&rect.id);
            if let Some(task_id) = thread_overview::parse_thread_tile_id(&rect.id) {
                if let Some(element) = self.render_thread_tile(&rect.id, task_id, threads, &pane_tile_ids, index, zoomed_here, rect.bounds, origin, c, window, cx) {
                    area = area.child(element);
                }
                continue;
            }
            if let Some(task_id) = thread_leaves.get(&rect.id)
                && let Some(element) = self.render_thread_tile(&rect.id, task_id, threads, &pane_tile_ids, index, zoomed_here, rect.bounds, origin, c, window, cx)
            {
                area = area.child(element);
                continue;
            }
            let Some(pane) = self.state.read(cx).pane(&rect.id).cloned() else { continue };
            let element = self.render_pane(&pane, index, zoomed.as_ref() == Some(&rect.id), rect.bounds, origin, c, window, cx);
            area = area.child(element);
        }
        for (i, gutter) in gutters.into_iter().enumerate() {
            let cursor = if gutter.dir == SplitDir::Row { CursorStyle::ResizeLeftRight } else { CursorStyle::ResizeUpDown };
            let (path, index, dir, span) = (gutter.path, gutter.index, gutter.dir, gutter.span);
            let g = gutter.bounds;
            area = area.child(
                div().id(("gutter", i)).absolute().left(g.origin.x - origin.x).top(g.origin.y - origin.y).w(g.size.width).h(g.size.height).cursor(cursor)
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        let Some(tree) = arrangement(this.state.read(cx), this.narrow_tiles()) else { return };
                        let node = path.iter().fold(&tree, |n, i| match n {
                            LayoutNode::Split { children, .. } => &children[*i],
                            leaf => leaf,
                        });
                        if let LayoutNode::Split { sizes, .. } = node {
                            gpui_kit::base::GlobalState::suppress_text_selection(cx);
                            this.drag = Some(Drag::Gutter(GutterDrag { path: path.clone(), index, dir, span, start: e.position, sizes: sizes.clone() }));
                            cx.notify();
                        }
                    })),
            );
        }
        area
    }

    /// The Archived view: archived threads as thread rows, or one archived pane of no thread
    /// full size.
    fn render_archive(&mut self, threads: &threads::ThreadList, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        use crate::theme::{ICON, ICON_SM, SP_1, SP_4, SP_6, T_MD, T_SM};
        let bounds = self.tile_bounds;
        let open = self.thread_ui.archive_open.as_deref().and_then(|id| self.state.read(cx).pane(id)).filter(|p| p.archived).cloned();
        if let Some(pane) = open {
            let element = self.render_pane(&pane, 1, false, bounds, bounds.origin, c, window, cx);
            return div().relative().size_full().child(element);
        }
        let rows: Vec<AnyElement> = threads
            .archived
            .iter()
            .map(|item| {
                let id = item.id.clone();
                let restore = crate::ui::kit::button(*c, SharedString::from(format!("unarchive-{}", id.as_str())), crate::ui::kit::Look::Ghost)
                    .tooltip(crate::ui::code_view::tip("Put back into its project and the Overview"))
                    .on_click(cx.listener(move |this, _, _, cx| match &id {
                        threads::ThreadId::Task(task) => this.restore_thread(task, cx),
                        threads::ThreadId::Pane(pane) => {
                            let pane = this.state.read(cx).pane(pane).cloned();
                            this.restore_panes(pane.into_iter().collect(), cx);
                        }
                    }))
                    .child(Icon::new(IconName::ArchiveRestore).size(ICON_SM))
                    .child("Restore");
                div()
                    .flex()
                    .items_center()
                    .gap(SP_4)
                    .py(SP_1)
                    .border_b_1()
                    .border_color(c.edge)
                    .child(div().flex_1().min_w_0().child(self.render_thread_row(item, true, *c, cx)))
                    .child(restore)
                    .into_any_element()
            })
            .collect();
        let header = div()
            .flex()
            .items_center()
            .gap(SP_4)
            .h(crate::theme::H_HEADER)
            .flex_shrink_0()
            .px(px(16.0))
            .border_b_1()
            .border_color(c.edge)
            .text_size(T_MD)
            .text_color(c.fg)
            .font_weight(FontWeight::SEMIBOLD)
            .child(Icon::new(IconName::Archive).size(ICON).text_color(c.muted))
            .child("Archived");
        let body = if rows.is_empty() {
            div().flex_1().flex().items_center().justify_center().text_size(T_SM).text_color(c.subtle).child("Nothing archived").into_any_element()
        } else {
            div()
                .id("archived-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .p(SP_6)
                .child(div().w_full().max_w(px(640.0)).flex_shrink_0().flex().flex_col().children(rows))
                .into_any_element()
        };
        div().size_full().flex().flex_col().overflow_hidden().rounded(crate::theme::R_LG).border_1().border_color(c.edge).bg(c.panel).child(header).child(body)
    }

    fn drop_indicator(&self, c: &Colors, cx: &App) -> Option<impl IntoElement + use<>> {
        let Some(Drag::Pane { id, at, active: true, .. }) = &self.drag else { return None };
        let (_, shown, _) = self.tile_layout(cx)?;
        let mut rects = Vec::new();
        place(&shown, self.tile_bounds, &mut Vec::new(), &mut rects, &mut Vec::new());
        let target = rects.iter().find(|r| r.id != *id && r.bounds.contains(at))?;
        let side = drop_side(target.bounds, *at, layout::is_one_column(&shown));
        let b = target.bounds;
        let (mut origin, mut extent) = (b.origin, b.size);
        match side {
            DropSide::Left => extent.width /= 2.0,
            DropSide::Right => {
                extent.width /= 2.0;
                origin.x += extent.width;
            }
            DropSide::Top => extent.height /= 2.0,
            DropSide::Bottom => {
                extent.height /= 2.0;
                origin.y += extent.height;
            }
            DropSide::Center => {}
        }
        let tile = self.tile_bounds.origin;
        Some(
            div()
                .absolute()
                .left(origin.x - tile.x)
                .top(origin.y - tile.y)
                .w(extent.width)
                .h(extent.height)
                .rounded(theme::R_LG)
                .bg(c.accent_soft)
                .border(px(1.5))
                .border_color(theme::alpha(c.accent, 0.7)),
        )
    }
}

impl Root {
    /// Closes the topmost modal layer; true if there was one.
    fn close_top_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.drag.take().is_some() {
            cx.notify();
            return true;
        }
        if self.usage_info_open {
            self.usage_info_open = false;
            cx.notify();
            return true;
        }
        // It draws over the New thread dialog it may have been opened from.
        if self.close_remote_folder(window, cx) || self.leave_cloud_page(cx) {
            return true;
        }
        // Closed first even when Settings already is, so it isn't open the next time.
        if self.close_teams_projects(cx) && self.state.read(cx).settings_open {
            return true;
        }
        if self.close_release_notes(cx) || self.close_bg_popover(cx) || self.close_welcome_picker(cx) || self.close_new_thread(cx) || self.close_pane_note(cx) || self.close_menu(cx) || self.cancel_rename(cx) || self.close_search(cx) || self.close_plugin_layer(cx) || self.close_orchestration_layer(cx) || self.clear_sidebar_search(window, cx) {
            return true;
        }
        if self.usage.popover.take().is_some() {
            cx.notify();
            return true;
        }
        if self.new_menu.open {
            self.new_menu = Default::default();
            cx.notify();
            return true;
        }
        let s = self.state.read(cx);
        if s.palette_query.is_some() {
            self.close_palette(cx);
        } else if s.cheat_sheet_open {
            self.update_state(cx, |s| s.cheat_sheet_open = false);
            self.focused_view = None;
        } else if s.settings_open {
            self.update_state(cx, |s| s.settings_open = false);
            self.focused_view = None;
        } else if s.diff_pane_id.is_some() {
            self.update_state(cx, |s| s.diff_pane_id = None);
        } else if matches!(s.overlay, crate::model::Overlay::NewPane | crate::model::Overlay::Model | crate::model::Overlay::Review | crate::model::Overlay::History | crate::model::Overlay::Branch) {
            self.update_state(cx, |s| {
                s.overlay = crate::model::Overlay::None;
                s.new_pane_provider = None;
            });
        } else {
            return false;
        }
        true
    }

    /// Widgets from the component library and the terminal follow the app's theme.
    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Following the system: show the theme picked for its light or dark setting.
        if self.state.read(cx).theme_mode == "system" {
            let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
            let want = self.state.read(cx).theme_for_system(dark);
            if want != self.state.read(cx).theme {
                self.state.update(cx, |s, cx| {
                    s.theme = want;
                    cx.notify();
                });
            }
        }
        // Another icon set draws from other asset paths: every window repaints.
        if crate::icons::select(&self.state.read(cx).icon_set) {
            cx.defer(|cx| cx.refresh_windows());
        }
        let (id, accent, theme_accent) = {
            let s = self.state.read(cx);
            (s.theme.clone(), s.accent.clone(), s.theme_accent)
        };
        // The theme, the accent and whether themes keep their own: a change to any repaints.
        let key = format!("{id}|{accent}|{theme_accent}");
        if self.applied_theme.as_ref() == Some(&key) {
            return;
        }
        self.applied_theme = Some(key);
        theme::set_accent(&accent, theme_accent);
        theme::set_palette(&id);
        let def = theme::theme_by_id(&id);
        let mode = if def.mode == "light" { ThemeMode::Light } else { ThemeMode::Dark };
        ComponentTheme::change(mode, Some(window), cx);
        let c = theme::colors(&id);
        let t = ComponentTheme::global_mut(cx);
        t.background = c.panel;
        t.foreground = c.fg;
        t.border = c.border;
        t.input = c.border_strong;
        t.ring = c.accent;
        t.muted = c.hover;
        t.muted_foreground = c.muted;
        t.primary = c.accent;
        t.primary_foreground = c.on_accent;
        t.popover = c.raised;
        t.popover_foreground = c.fg;
        t.accent = c.hover;
        t.accent_foreground = c.fg;
        t.selection = Hsla { a: 0.35, ..c.accent };
        t.caret = c.fg;
        t.table_head = c.hover;
        t.table_head_foreground = c.muted;
        t.table_hover = c.hover;
        t.table_row_border = c.border;
        let hl = std::sync::Arc::make_mut(&mut t.highlight_theme);
        hl.style.editor_background = Some(c.panel);
        hl.style.editor_gutter_background = Some(c.panel);
        hl.style.editor_foreground = Some(c.fg);
        hl.style.editor_active_line = Some(c.hover);
        hl.style.editor_line_number = Some(c.subtle);
        hl.style.editor_active_line_number = Some(c.fg);
        ComponentTheme::sync_base(cx);
        window.refresh();
    }
}

impl Root {
    /// Once the saved state is in: what runs from launch on.
    fn start_launch_services(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).hydrated && !std::mem::replace(&mut self.wakes_loaded, true) {
            self.load_wakes(cx);
            self.start_schedule(cx);
            self.start_page_on_launch(cx);
            self.start_auto_settle(cx);
            self.start_sharing(cx);
        }
    }

    /// The parts of a frame that aren't drawing, run while the main window is hidden and has
    /// none (desktop mode).
    fn background_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_theme(window, cx);
        self.sync_wake(window, cx);
        self.start_launch_services(cx);
        self.sync_mobile(cx);
        if !crate::connect::subscribers().is_empty() {
            let threads = self.threads(cx);
            self.share_threads(&threads, cx);
        }
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_theme(window, cx);
        self.sync_wake(window, cx);
        // A dialog that closed takes its focused field with it: without this the keyboard would
        // belong to nothing and shortcuts would stop until the next click. A field that was just
        // focused isn't on screen until it has rendered once, so only a second frame with focus
        // outside the window's tree counts as lost.
        if self.focus.contains_focused(window, cx) {
            self.focus_outside = 0;
        } else {
            self.focus_outside += 1;
            if self.focus_outside >= 2 {
                self.focus_outside = 0;
                self.focus.focus(window, cx);
            } else {
                cx.notify();
            }
        }
        // Development aid: open a layer at launch, to look at it without driving the keyboard.
        #[cfg(debug_assertions)]
        // Development aid: hand the orchestrator a request at launch, as if said to live voice
        // (once the agents are detected, so winfer code is known to be there).
        #[cfg(debug_assertions)]
        if self.state.read(cx).hydrated && !self.state.read(cx).providers.is_empty() {
            static SENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if let Ok(request) = std::env::var("WINFER_NATIVE_ORCHESTRATE")
                && !SENT.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                let result = self.orchestrate(&request, false, Default::default(), cx);
                eprintln!("[orchestrate] {result:?}");
                if let Err(e) = result {
                    self.toast(e, cx);
                }
            }
            if let Ok(request) = std::env::var("WINFER_NATIVE_VOICE_SAY")
                && !SENT.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                self.voice_submit(&request, cx);
            }
        }
        #[cfg(debug_assertions)]
        if self.state.read(cx).hydrated && !self.dev_layer_opened {
            self.home_demo(cx);
        }
        #[cfg(debug_assertions)]
        if self.state.read(cx).hydrated && !std::mem::replace(&mut self.dev_layer_opened, true) {
            // Development aid: start in this theme (`WINFER_NATIVE_THEME=light`).
            if let Ok(theme) = std::env::var("WINFER_NATIVE_THEME") {
                self.update_state(cx, |s| s.theme = theme);
            }
            // Development aid: start with this accent (`WINFER_NATIVE_ACCENT=teal`, `#ff7a59`), and
            // `WINFER_NATIVE_THEME_ACCENT=0` gives every theme it.
            if let Ok(accent) = std::env::var("WINFER_NATIVE_ACCENT") {
                self.update_state(cx, |s| s.accent = accent);
            }
            if let Ok(own) = std::env::var("WINFER_NATIVE_THEME_ACCENT") {
                self.update_state(cx, |s| s.theme_accent = own != "0");
            }
            // Development aid: sidebar thread rows (`WINFER_NATIVE_SIDEBAR_DENSITY=compact`).
            if let Some(d) = std::env::var("WINFER_NATIVE_SIDEBAR_DENSITY").ok().and_then(|d| crate::model::ThreadDensity::parse(&d)) {
                self.update_state(cx, |s| d.write(s));
            }
            self.bg_popover_demo(window);
            // Development aid: start with a group of panes (`WINFER_NATIVE_GROUP=3`).
            self.group_demo(window, cx);
            match std::env::var("WINFER_NATIVE_LAYER").as_deref() {
                Ok("palette") => self.execute(Command::Palette(None), window, cx),
                Ok("side") => window.dispatch_action(Box::new(ToggleSidePanel), cx),
                // `keys:<binding id>,…`: runs those shortcuts' commands in order once the agents
                // are detected (`enter` confirms the New pane dialog), e.g.
                // `keys:new-pane-default-agent,enter,split-down`.
                Ok(v) if v.starts_with("keys:") => self.thread_ui.dev_keys = v["keys:".len()..].split(',').filter(|k| !k.is_empty()).map(str::to_string).collect(),
                Ok(v) if v.starts_with("new-thread") => {
                    let cmd = commands::BINDINGS.iter().find(|b| b.id == "new-thread-in-this-project").and_then(|b| b.run(self.state.read(cx)));
                    if let Some(cmd) = cmd {
                        self.execute(cmd, window, cx);
                    }
                    if let Some(search) = self.sidebar.new_thread.as_ref().map(|nt| nt.where_list.search.clone())
                        && let Some((_, query)) = v.split_once(':')
                    {
                        search.update(cx, |st, cx| st.set_value(query, window, cx));
                    }
                    // `new-thread+others+shared+branch`: the other harnesses open, no worktree, the
                    // keyboard in the Branch field.
                    let flags: Vec<&str> = v.split(':').next().unwrap_or("").split('+').skip(1).collect();
                    self.new_thread_dev_flags(&flags, window, cx);
                }
                Ok("welcome-where") => self.open_welcome_targets(window, cx),
                Ok("toasts") => self.toast_demo(cx),
                Ok("new-pane") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::NewPane),
                Ok("shortcuts") => self.execute(Command::CheatSheet, window, cx),
                Ok("branch") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::Branch),
                Ok("race") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::Race),
                Ok("abtest") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::AbTest),
                Ok("broadcast") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::Broadcast),
                Ok("recipes") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::Recipes),
                Ok("sessions") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::Progress),
                Ok("model") => self.update_state(cx, |s| s.overlay = crate::model::Overlay::Model),
                Ok("usage-info") => {
                    self.usage_info_open = true;
                    cx.notify();
                }
                Ok("overview") => self.execute(Command::View(commands::ViewTarget::Set(View::Overview)), window, cx),
                // Development aid: some settings changed from their defaults, to see the reset marks.
                Ok("changed") => {
                    self.update_state(cx, |s| {
                        s.set_terminal_font_size(15.0);
                        s.default_provider = Some("codex".into());
                        s.show_pane_cost = true;
                        s.agent_models.insert("claude".into(), "opus".into());
                    });
                    self.execute(Command::Settings(Some("agents".into())), window, cx);
                }
                // Development aid: the light theme with Settings open (corners, colors).
                Ok("light-settings") => {
                    self.update_state(cx, |s| s.theme = "light".into());
                    self.execute(Command::Settings(Some("general".into())), window, cx);
                }
                // Development aid: a settings page open at launch (`settings:connect`, or with a tab: `settings:voice:mic`).
                Ok(layer) if layer.starts_with("settings:") => {
                    let leak = |s: &str| &*Box::leak(s.to_string().into_boxed_str());
                    let mut parts = layer.trim_start_matches("settings:").splitn(2, ':');
                    let page = leak(parts.next().unwrap_or_default());
                    self.execute(Command::Settings(Some(page.to_string())), window, cx);
                    if let Some(tab) = parts.next().map(leak) {
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(500)).await;
                            // WinferCode keeps its tab elsewhere: `settings:winfer-code:Thinking levels` opens the tab of that label.
                            let _ = this.update(cx, |this, cx| if page == "winfer-code" { this.open_tab_for_hit(page, tab); cx.notify() } else { this.set_page_tab(page, tab, cx) });
                        })
                        .detach();
                    }
                    // `WINFER_NATIVE_SETTINGS_SCROLL=<px>`: scrolls the page down by that much (for screenshots).
                    if let Some(dy) = std::env::var("WINFER_NATIVE_SETTINGS_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(1500)).await;
                            let _ = this.update(cx, |this, cx| {
                                this.scroll_settings_by(dy);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                }
                // Development aid: made-up servers (`cloud:instabox:setup`, see `cloud_demo`).
                #[cfg(debug_assertions)]
                Ok(v) if v.starts_with("cloud:") => {
                    let mut parts = v.split(':').skip(1);
                    let p = parts.next().and_then(winfer_core::cloud::api::Provider::from_id).unwrap_or(winfer_core::cloud::api::Provider::Hetzner);
                    self.cloud_demo(p, parts.next().unwrap_or("list"), window, cx);
                }
                // Development aid: the "New server" page with made-up offers (`new-server:vultr`).
                #[cfg(debug_assertions)]
                Ok(v) if v.starts_with("new-server") => {
                    let p = v.split_once(':').and_then(|(_, id)| winfer_core::cloud::api::Provider::from_id(id)).unwrap_or(winfer_core::cloud::api::Provider::Hetzner);
                    self.new_server_demo(p, v.starts_with("new-server-asking"), v.starts_with("new-server-free"), window, cx);
                }
                Ok("new-menu") => {
                    self.new_menu.open = true;
                    cx.notify();
                }
                Ok("install") => {
                    self.execute(Command::Settings(Some("agents".into())), window, cx);
                    self.scroll_settings_to_install(cx);
                }
                Ok("review") => self.demo_reviews(cx),
                Ok("usage") => self.demo_usage(cx),
                Ok("usage-limits") => {
                    self.demo_usage(cx);
                    self.usage.popover = None;
                    self.usage.snapshots.remove("claude");
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64);
                    for (id, sh, wh) in [("a1", 3.5, 50.0), ("a2", 0.3, 95.0), ("a3", 1.2, 140.0)] {
                        if let Some(s) = self.usage.snapshots.get_mut(id) {
                            if let Some(w) = s.windows.get_mut(0) { w.resets_at = Some(now + sh * 3_600_000.0); }
                            if let Some(w) = s.windows.get_mut(1) { w.resets_at = Some(now + wh * 3_600_000.0); }
                        }
                    }
                    self.execute(Command::Settings(Some("usage".into())), window, cx);
                    self.settings_ui_for_dev(String::new(), window, cx);
                    if let Some(s) = self.settings.as_mut() {
                        s.page_tabs.insert("usage", "limits");
                    }
                }
                Ok("history") => {
                    if let Some((id, name)) = self.state.read(cx).active().map(|w| (w.id.clone(), w.name.clone())) {
                        review::demo_history(&id, &name);
                    }
                    self.update_state(cx, |s| s.overlay = crate::model::Overlay::History);
                }
                Ok("whats-new") => self.updates.preview(),
                // The updates dialog with a made-up update; `updates-settings` over Settings.
                Ok(v @ ("updates" | "updates-settings")) => {
                    self.updates.preview_available();
                    if v == "updates-settings" {
                        self.execute(Command::Settings(Some("updates".into())), window, cx);
                    }
                    self.execute(Command::ShowUpdates, window, cx);
                }
                Ok("updates-checking") => {
                    self.updates.preview_checking();
                    self.execute(Command::Settings(Some("updates".into())), window, cx);
                }
                Ok("updates-installing") => {
                    self.updates.preview_installing(28 * 1_048_576, 44 * 1_048_576);
                    self.execute(Command::Settings(Some("updates".into())), window, cx);
                }
                Ok("undock") => self.execute(Command::BrowserUndock, window, cx),
                Ok("browser") => self.execute(Command::SidePanel { panel: SidePanel::Browser, show: true }, window, cx),
                Ok("side-terminal") => self.execute(Command::SidePanel { panel: SidePanel::Terminal, show: true }, window, cx),
                Ok("devices") => self.execute(Command::SidePanel { panel: SidePanel::Device, show: true }, window, cx),
                // Development aid: settings with this search typed; after 2s the first result is picked
                // (`settings-pick:Default agent`), the pick's time (epoch ms) goes to
                // `WINFER_NATIVE_PICK_FILE` for screenshots of the flash.
                Ok(other) if other.starts_with("settings-pick:") => {
                    let query = other["settings-pick:".len()..].to_string();
                    self.execute(Command::Settings(Some("general".into())), window, cx);
                    self.settings_ui_for_dev(query.clone(), window, cx);
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(2000)).await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.pick_first_settings_hit_for_dev(&query, window, cx);
                        });
                    })
                    .detach();
                }
                Ok(other) if other.starts_with("settings-search:") => {
                    self.execute(Command::Settings(Some("general".into())), window, cx);
                    self.settings_ui_for_dev(other["settings-search:".len()..].to_string(), window, cx);
                }
                // Development aid: Settings → WinferCode on one of its tabs (interface, models, …, mcp),
                // optionally scrolled down (`code-tab:efficiency@500`).
                // Development aid: a settings page over the demo usage and accounts
                // (`demo-settings:accounts`).
                Ok(other) if other.starts_with("demo-settings:") => {
                    self.demo_usage(cx);
                    self.usage.popover = None;
                    let (page, tab) = other["demo-settings:".len()..].split_once(':').unwrap_or((&other["demo-settings:".len()..], ""));
                    let page: &'static str = Box::leak(page.to_string().into_boxed_str());
                    if page == "usage" && !tab.is_empty() {
                        self.dev_usage_tab(tab, cx);
                    }
                    self.execute(Command::Settings(Some(page.into())), window, cx);
                }
                Ok(other) if other.starts_with("code-tab:") => {
                    let (tab, scroll) = other["code-tab:".len()..].split_once('@').unwrap_or((&other["code-tab:".len()..], "0"));
                    self.harness_page.ui.tab = settings_code::tab_named(tab);
                    self.execute(Command::Settings(Some("winfer-code".into())), window, cx);
                    self.scroll_settings_for_dev(scroll.parse().unwrap_or(0.0), cx);
                }
                // Development aid: a tabbed settings page on one of its tabs, optionally scrolled
                // down (`settings-tab:usage:spend@300`).
                Ok(other) if other.starts_with("settings-tab:") => {
                    let rest = &other["settings-tab:".len()..];
                    let (target, scroll) = rest.split_once('@').unwrap_or((rest, "0"));
                    let (page, tab) = target.split_once(':').unwrap_or((target, ""));
                    let page: &'static str = Box::leak(page.to_string().into_boxed_str());
                    self.execute(Command::Settings(Some(page.into())), window, cx);
                    self.settings_ui_for_dev(String::new(), window, cx);
                    if let Some(s) = self.settings.as_mut().filter(|_| !tab.is_empty()) {
                        s.page_tabs.insert(page, Box::leak(tab.to_string().into_boxed_str()));
                    }
                    self.scroll_settings_for_dev(scroll.parse().unwrap_or(0.0), cx);
                }
                Ok(other) if other.starts_with("settings:") => self.execute(Command::Settings(Some(other["settings:".len()..].to_string())), window, cx),
                Ok(other) if other.starts_with("page:") => self.update_state(cx, |s| s.set_view(View::Page(other["page:".len()..].to_string()))),
                Ok(other) if other.starts_with("file:") => {
                    let path = other["file:".len()..].to_string();
                    self.viewer.update(cx, |v, cx| v.open(path, None, false, cx));
                }
                _ => {}
            }
        }
        self.start_launch_services(cx);
        self.sync_dialogs(window, cx);
        self.sync_orchestration(window, cx);
        self.sync_plugins(window, cx);
        self.sync_search(window, cx);
        self.sync_branch_dialog(window, cx);
        #[cfg(debug_assertions)]
        self.dev_convert(cx);
        #[cfg(debug_assertions)]
        if !self.thread_ui.dev_keys.is_empty() && self.state.read(cx).providers.iter().any(|p| p.installed && p.id != "shell") {
            let mut keys = std::mem::take(&mut self.thread_ui.dev_keys).into_iter();
            let mut ran = false;
            while let Some(key) = keys.next() {
                // Arranging waits a frame for the tiles made before it to reach the layout.
                let arrange = key.starts_with("move:") || key.starts_with("group:");
                if arrange && ran {
                    self.thread_ui.dev_keys = std::iter::once(key).chain(keys).collect();
                    cx.notify();
                    break;
                }
                ran = true;
                if key == "enter" {
                    self.sync_dialogs(window, cx);
                    self.confirm_new_pane(false, window, cx);
                    continue;
                }
                // The start page's composer, sent as it is.
                if key == "start-thread" {
                    self.start_welcome_task(window, cx);
                    continue;
                }
                if let Some(spec) = key.strip_prefix("spawn:") {
                    self.dev_spawn_agent(spec, window, cx);
                    continue;
                }
                if let Some(spec) = key.strip_prefix("move:").or(key.strip_prefix("group:")) {
                    self.dev_arrange(&key, spec, window, cx);
                    continue;
                }
                let cmd = commands::BINDINGS.iter().find(|b| b.id == key).and_then(|b| b.run(self.state.read(cx)));
                match cmd {
                    Some(cmd) => self.execute(cmd, window, cx),
                    None => eprintln!("WINFER_NATIVE_LAYER keys: no shortcut “{key}”"),
                }
            }
        }
        for (provider, opts) in std::mem::take(&mut self.thread_ui.pending_sessions) {
            self.open_session(&provider, opts, None, window, cx);
        }
        if let Some(pane_id) = self.thread_ui.pending_setup_cancel.take() {
            self.handle_setup_action(crate::ui::setup_view::SetupActionEvent::Cancel(pane_id), window, cx);
        }
        self.sync_mobile(cx);
        self.sync_tile_pane(cx);
        self.sync_focus(window, cx);
        self.leave_closed_thread(cx);
        self.load_home(cx);
        // Thread-first: a chat pane is always a thread (older saves, any path that made one bare).
        self.adopt_bare_chat_panes(cx);
        // A thread's own agent is a pane among its project's (older saves kept some headless).
        self.tile_own_agents_once(cx);
        let threads = self.threads(cx);
        self.share_threads(&threads, cx);
        if self.state.read(cx).view() == View::Overview {
            self.sync_thread_overview(&threads, cx);
        }
        self.sync_thread_groups(&threads, window, cx);
        let filter = threads::active_filter(&self.sidebar.filters, self.sidebar.filter_workspace.as_deref());
        self.thread_ui.overview_only = thread_first::filtered_tiles(&threads, filter.as_deref());
        self.thread_ui.project_hidden = {
            let s = self.state.read(cx);
            let panes = s.active().and_then(|w| w.layout.as_ref()).map(leaves).unwrap_or_default();
            thread_overview::settled_project_panes(s, &self.home.tasks, &threads, &panes)
        };
        self.leave_settled_panes(cx);
        let live_count = self.overview_tile_count_from(&threads, cx);
        self.thread_ui.archived_count = threads.archived.len();
        let (theme_id, view, sidebar_open, side_open, side_width, tree, zoomed) = {
            let s = self.state.read(cx);
            // The Overview's tiles, or the project's panes; the start page is the welcome screen.
            let (tree, zoomed) = match s.view() {
                View::Overview => (self.shown_layout(cx), s.overview.zoomed_pane_id.clone()),
                // Settled threads' panes stay out of it, as of the Overview and the sidebar.
                View::Workspace => s.active().map_or((None, None), |w| (self.shown_layout(cx), w.zoomed_pane_id.clone())),
                _ => (None, None),
            };
            (s.theme.clone(), s.view(), s.sidebar_open, s.browser_open, s.browser_width as f32, tree, zoomed)
        };
        let c = theme::colors(&theme_id);
        // Development aid: every kit control in each state, over the app (`WINFER_NATIVE_KIT=1`).
        #[cfg(debug_assertions)]
        let kit_gallery = std::env::var_os("WINFER_NATIVE_KIT").map(|_| kit_gallery::gallery(c));
        #[cfg(not(debug_assertions))]
        let kit_gallery: Option<Div> = None;
        // Home's opening brief: when the user comes to Home after a while away.
        // Home's own chat, not a thread's full page (which Home's chat also draws).
        let home_on = view == View::Home && self.home.thread.is_none();
        if home_on != self.home.shown {
            self.home.shown = home_on;
            if home_on {
                self.home_opened(cx);
            } else {
                self.home_closed();
            }
        }
        // Back from Home or a thread's page to the tiles: the focused tile takes the keys again.
        let paged = view == View::Home;
        if paged != self.thread_ui.paged {
            self.thread_ui.paged = paged;
            if !paged {
                self.focused_view = None;
            }
        }
        // Workspace and overview sit on the main card; Home and the pages draw their own.
        let carded = matches!(view, View::Start | View::Workspace | View::Overview);
        let tiles = match view {
            View::Home => self.render_home(&threads, &c, window, cx),
            View::Archive => self.render_archive(&threads, &c, window, cx),
            View::Branches => self.render_branches_page(&c, window, cx),
            View::Transcripts => self.render_transcripts_page(&c, window, cx),
            View::Page(key) => self.render_plugin_page(&key, &c, cx),
            _ => self.render_tiles(tree, zoomed, &threads, &c, window, cx),
        };
        let indicator = self.drop_indicator(&c, cx);
        // A module is on screen in the side panel on its tab, or in its own window.
        let shows = |this: &Self, panel: SidePanel, cx: &App| (side_open && this.state.read(cx).side_panel() == panel) || this.panel_windows.contains_key(&panel);
        let device_on = shows(self, SidePanel::Device, cx);
        self.android.update(cx, |a, cx| a.set_visible(device_on, cx));
        let browser_on = shows(self, SidePanel::Browser, cx);
        self.browser.update(cx, |b, cx| b.set_visible(browser_on, window, cx));
        // In its own window the viewer's HTML pages are placed by that window's render.
        if !self.panel_windows.contains_key(&SidePanel::Viewer) {
            let viewer_on = side_open && self.state.read(cx).side_panel() == SidePanel::Viewer && !self.modal_layer_open(cx);
            self.viewer.update(cx, |v, cx| {
                v.popped = false;
                v.set_html_allowed(viewer_on, window, cx);
            });
        }
        let mut side_panel = side_open.then(|| self.render_side_panel(&c, window, cx));
        let palette = self.render_palette(&c, cx);
        let sheet = self.render_cheat_sheet(&c, cx);
        let question = self.render_question(&c, cx);
        let new_pane = self.render_new_pane(&c, cx);
        let model = self.render_model_dialog(&c, cx);
        let folder = self.render_remote_folder(&c, cx);
        let diff = self.render_diff(&c, cx);
        let settings = self.render_settings(&c, window, cx);
        let review = self.render_review(&c, window, cx);
        let history = self.render_history(&c, window, cx);
        let race = self.render_race(&c, cx);
        let results = self.render_race_results(&c, cx);
        let broadcast = self.render_broadcast(&c, cx);
        let recipes = self.render_recipes(&c, cx);
        let sessions = self.render_sessions(&c, cx);
        let agent_bar = self.render_agent_bar(&c, window, cx);
        let usage_popover = self.with_shared_usage(|this| this.render_usage_popover(&c, cx));
        let new_menu = self.render_new_menu(&c, cx);
        let new_thread = self.render_new_thread(&c, window, cx);
        let pane_note = self.render_pane_note(&c, cx);
        let bg_popover = self.render_bg_popover(&c, window, cx);
        let apps_menu = self.render_apps_menu(&c, cx);
        let branch_dialog = self.render_branch_dialog(&c, cx);
        let context_menu = self.render_menu(&c, window, cx);
        let approval = self.render_approval(&c, cx);
        let whats_new = self.render_whats_new(&c, cx);
        let usage_info = self.render_usage_info(&c, cx);
        self.sync_voice_strip(cx);
        #[cfg(debug_assertions)]
        self.voice_demo_menu(window, cx);
        #[cfg(windows)]
        let shadow = !self.browser.read(cx).shows_toasts(window);
        #[cfg(not(windows))]
        let shadow = true;
        let toasts = self.render_toasts(&c, shadow, cx);
        #[cfg(windows)]
        self.browser.update(cx, |b, cx| b.show_toasts(toasts.is_some().then(|| window.viewport_size()), window, cx));
        // Nothing to see, so the page stays live under it (a dragged pane shows over the page).
        super::browser::native::shielded(window, matches!(self.drag, Some(Drag::Sidebar | Drag::SidePanel | Drag::Gutter(_))));
        let drag_shield = match &self.drag {
            Some(Drag::Pane { active: true, .. }) => Some(CursorStyle::ClosedHand),
            Some(Drag::Sidebar | Drag::SidePanel) => Some(CursorStyle::ResizeLeftRight),
            Some(Drag::Gutter(g)) => Some(if g.dir == SplitDir::Row { CursorStyle::ResizeLeftRight } else { CursorStyle::ResizeUpDown }),
            _ => None,
        }
        .map(|cursor| {
            div()
                .id("drag-shield")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .cursor(cursor)
                .on_mouse_move(cx.listener(Self::mouse_moved))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_released))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_released))
        });
        let measure = cx.entity();
        // Full sidebar with its resize handle, or the collapsed icon rail.
        let sidebar = if sidebar_open {
            div().flex().h_full().child(self.render_sidebar(&threads, &c, window, cx)).child(
                div().id("sidebar-resize").w(px(8.0)).flex_shrink_0().cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        gpui_kit::base::GlobalState::suppress_text_selection(cx);
                        this.drag = Some(Drag::Sidebar);
                        cx.notify();
                    })),
            ).into_any_element()
        } else {
            div().flex().h_full().child(self.render_sidebar_rail(&c, cx)).child(div().w(px(8.0)).flex_shrink_0()).into_any_element()
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(super::hole::root_background(c.app))
            .text_color(c.fg)
            .font_family(crate::fonts::sans(cx))
            .track_focus(&self.focus)
            .key_context("Root")
            .on_mouse_move(cx.listener(Self::mouse_moved))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_released))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_released))
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.note_user_activity();
                // A click that reaches GPUI is outside the plugin and HTML webviews: keys belong to GPUI again.
                this.reclaim_keyboard();
                this.viewer.read(cx).reclaim_keyboard();
                super::live_html::reclaim_keyboard();
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.note_user_activity();
                if this.record_shortcut(event, cx) || this.paste_welcome_images_from_key(event, cx) || this.welcome_target_key(event, window, cx) {
                    cx.stop_propagation();
                } else if this.settings_key(event, window, cx) || this.handle_shortcut(event, window, cx) {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" && (this.close_top_layer(window, cx) || this.voice_escape(cx)) {
                    cx.stop_propagation();
                } else if this.subagent_back_key(event, window, cx) || this.home_back_key(event, cx) || this.overview_back_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            // Cmd/Ctrl+V in a focused text box is matched as the Input's `Paste` binding before any key-down
            // listener runs, so images for the welcome task box are taken here, ahead of the Input's text paste.
            .capture_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, _, cx| {
                if this.welcome_showing(cx) && this.paste_welcome_images(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidePanel, window, cx| this.execute(Command::ToggleBrowser, window, cx)))
            .child(self.render_title_bar(live_count, &c, window, cx))
            .child(
                div()
                    .track_focus(&self.workspace_focus)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .px_2()
                    .pb_2()
                    .child(sidebar)
                    .child(
                        div().flex_1().min_w_0().when(side_open, |d| d.min_w(px(MIN_PANE_COLUMN))).min_h_0().flex().flex_col().children(agent_bar).child(div().flex_1().min_w_0().min_h_0().flex().flex_col()
                            .when(carded, |d| d.p(px(7.0)).rounded(theme::R_LG).bg(c.panel).border_1().border_color(c.edge))
                            .child(div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(
                                canvas(
                                    move |bounds, _, cx| {
                                        measure.update(cx, |this, cx| {
                                            if this.tile_bounds != bounds {
                                                this.tile_bounds = bounds;
                                                cx.notify();
                                            }
                                        });
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_full(),
                            )
                            .child(tiles)
                            .children(indicator))),
                    )
                    .when(side_open, |d| {
                        d.child(
                            div().id("side-resize").w(px(8.0)).flex_shrink_0().cursor(CursorStyle::ResizeLeftRight)
                                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                    gpui_kit::base::GlobalState::suppress_text_selection(cx);
                                    this.drag = Some(Drag::SidePanel);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .relative()
                                .w(px(side_width.max(MIN_SIDE_PANEL)))
                                .min_w(px(MIN_SIDE_PANEL))
                                .flex_shrink(1.0)
                                .overflow_hidden()
                                .rounded(theme::R_LG)
                                .child(super::hole::background(c.panel, Corners::all(theme::R_LG)))
                                .child(side_panel.take().unwrap())
                                // Paint the rounded border on top so inner views (browser/terminal/files) can never square off the bottom corners.
                                .child(div().absolute().top_0().left_0().size_full().rounded(theme::R_LG).border_1().border_color(c.edge)),
                        )
                    }),
            )
            .children(usage_popover)
            .children(new_menu)
            .children(new_thread)
            .children(pane_note)
            .children(bg_popover)
            .children(settings)
            .children(review)
            .children(history)
            .children(race)
            .children(results)
            .children(broadcast)
            .children(recipes)
            .children(sessions)
            .children(new_pane)
            .children(model)
            .children(folder)
            .children(diff)
            .children(palette)
            .children(sheet)
            .children(question)
            .children(branch_dialog)
            .children(apps_menu)
            .children(context_menu)
            .children(approval)
            .children(whats_new)
            .children(usage_info)
            .children(kit_gallery)
            .children(toasts)
            .children(drag_shield)
            // Last child: runs after every chat's transcript, hiding pages of chats not drawn; and
            // looks whether the menus, dialogs and palette above are over the browser's page.
            .child(canvas(|_, window, _| super::live_html::sweep(window.window_handle().window_id()), |_, _, window, _| super::browser::native::watch(window)).absolute().size_0())
    }
}

#[cfg(test)]
mod save_tests {
    use super::write_in_order;

    #[test]
    fn an_older_save_never_overwrites_a_newer_one() {
        let written = std::sync::Mutex::new(0);
        let mut saved = Vec::new();
        // The flush on quit (2) ran before the background save (1) it overtook.
        for seq in [2, 1, 3] {
            write_in_order(&written, seq, || saved.push(seq));
        }
        assert_eq!(saved, [2, 3]);
    }
}

#[cfg(test)]
mod arrangement_tests {
    use super::{GAP, MIN_PANE_COLUMN, columns_that_fit, edit_arrangement, too_narrow_for_columns};
    use crate::model::AppState;
    use crate::model::layout::{self, DropSide, LayoutNode, SplitDir, leaves, path_to};
    use gpui_kit::{Bounds, point, px, size};

    fn state(tiles: &[&str]) -> AppState {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [{ "id": "w" }], "ui": {} }));
        s.set_view(crate::model::View::Overview);
        s.sync_overview_ids(&tiles.iter().map(|t| t.to_string()).collect::<Vec<_>>());
        s
    }

    #[test]
    fn a_drop_in_a_group_arranges_the_group_and_leaves_the_overview_alone() {
        let mut s = state(&["thread:a", "thread:b", "thread:c"]);
        let overview = s.overview.layout.clone();
        let g = s.thread_groups.join("thread:b", "thread:a").unwrap();
        s.open_group(&g);
        edit_arrangement(&mut s, false, |l| layout::move_pane(l, "thread:b", "thread:a", DropSide::Bottom));
        let shown = s.group_view().unwrap().layout(false).unwrap();
        assert!(matches!(shown, LayoutNode::Split { dir: SplitDir::Col, .. }), "{shown:?}");
        assert_eq!(s.overview.layout, overview);
        // Resizing in the group keeps to the group too.
        edit_arrangement(&mut s, false, |l| layout::set_sizes_at(l, &[], &[0.7, 0.3]));
        assert!(matches!(s.group_view().unwrap().layout(false), Some(LayoutNode::Split { sizes, .. }) if sizes == vec![0.7, 0.3]));
        assert_eq!(s.overview.layout, overview);
    }

    #[test]
    fn a_drop_in_the_project_tab_arranges_the_projects_panes_and_leaves_the_overview_alone() {
        let mut s = state(&["thread:a"]);
        let overview = s.overview.layout.clone();
        let a = s.add_pane("shell", crate::model::AddPane::default());
        let b = s.add_pane("shell", crate::model::AddPane::default());
        s.set_view(crate::model::View::Workspace);
        edit_arrangement(&mut s, false, |l| layout::move_pane(l, &b, &a, DropSide::Bottom));
        let tree = s.active().and_then(|w| w.layout.clone()).unwrap();
        assert!(matches!(tree, LayoutNode::Split { dir: SplitDir::Col, .. }), "{tree:?}");
        assert_eq!(leaves(&tree), vec![a, b]);
        assert_eq!(s.overview.layout, overview);
    }

    #[test]
    fn a_drop_in_the_overview_edits_the_whole_layout_even_while_filtered() {
        let mut s = state(&["thread:a", "thread:b", "thread:c"]);
        // The filter shows only a and b; c stays in the saved layout and keeps its place.
        edit_arrangement(&mut s, false, |l| layout::move_pane(l, "thread:b", "thread:a", DropSide::Top));
        let tree = s.overview.layout.clone().unwrap();
        assert_eq!(leaves(&tree).len(), 3);
        let (b, a) = (path_to(&tree, "thread:b").unwrap(), path_to(&tree, "thread:a").unwrap());
        assert!(b.len() == a.len() && b[..b.len() - 1] == a[..a.len() - 1] && b.last() < a.last(), "b sits right above a: {tree:?}");
    }

    #[test]
    fn tiles_stack_beside_the_side_panel_only_when_a_column_would_be_too_narrow() {
        let ids: Vec<String> = ["a", "b", "c"].into_iter().map(String::from).collect();
        let tall = Bounds::new(point(px(0.0), px(0.0)), size(px(MIN_PANE_COLUMN * 1.5), px(900.0)));
        let wide = Bounds::new(point(px(0.0), px(0.0)), size(px(MIN_PANE_COLUMN * 4.0), px(900.0)));
        let columns = layout::build_preset(layout::Preset::Columns, &ids).unwrap();
        let rows = layout::build_preset(layout::Preset::Rows, &ids).unwrap();
        assert!(too_narrow_for_columns(&columns, tall));
        assert!(!too_narrow_for_columns(&columns, wide));
        // One above the other is never too narrow: those drops work beside the panel.
        assert!(!too_narrow_for_columns(&rows, tall));
    }

    #[test]
    fn many_tiles_beside_the_side_panel_reflow_into_the_columns_that_fit() {
        let area = |w: f32| Bounds::new(point(px(0.0), px(0.0)), size(px(w), px(900.0)));
        assert_eq!(columns_that_fit(area(MIN_PANE_COLUMN * 1.5)), 1);
        assert_eq!(columns_that_fit(area(MIN_PANE_COLUMN * 2.0 + GAP)), 2);
        assert_eq!(columns_that_fit(area(1100.0)), 3);
        assert_eq!(columns_that_fit(area(0.0)), 1);
        // Seven tiles of the auto layout are too narrow at 1100pt but show side by side, not in one column.
        let ids: Vec<String> = ["a", "b", "c", "d", "e", "f", "g"].into_iter().map(String::from).collect();
        let auto = layout::build_preset(layout::Preset::Auto, &ids).unwrap();
        assert!(too_narrow_for_columns(&auto, area(1100.0)));
        let shown = layout::reflowed(&auto, columns_that_fit(area(1100.0)));
        assert!(!layout::is_one_column(&shown));
        assert!(!too_narrow_for_columns(&shown, area(1100.0)));
        // A drop beside a reflowed tile starts from what shows, so the result fits and stays.
        let moved = layout::move_pane(&shown, "b", "a", DropSide::Bottom);
        let moved = layout::move_pane(&moved, "c", "a", DropSide::Right);
        assert!(!too_narrow_for_columns(&moved, area(1100.0)));
    }
}
