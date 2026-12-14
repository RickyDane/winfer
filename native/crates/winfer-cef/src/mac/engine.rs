//! Starts Chromium in the app's process and keeps its tabs. Everything here runs on the main
//! thread, and outside GPUI's own updates (see [`pump::on_main`]).

use super::{application, child, pump, view};
use crate::bridge::{self, Bridge};
use cef::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::os::raw::c_int;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Names a tab on this side, from before Chromium gave it a DevTools target.
type TabKey = u64;

pub struct Config {
    /// `Chromium Embedded Framework.framework`, inside the app's own bundle: the child processes'
    /// sandbox lets them read nothing outside it.
    pub framework: PathBuf,
    /// The `winfer-browser-helper` program.
    pub helper: PathBuf,
    /// Chromium's own files; one running app at a time. The tabs' cookies and storage aren't here,
    /// profiles are in memory.
    pub data_dir: PathBuf,
    pub log_file: PathBuf,
    pub switches: Vec<(String, Option<String>)>,
}

/// What a new tab is called over DevTools.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub target: String,
    /// The profile's `browserContextId`.
    pub context: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A page opened a tab of its own (a link, `window.open`).
    Popup { opened: Opened, opener: String, foreground: bool },
    Closed { target: String },
    /// The page took the keyboard (a click in it).
    Focused { target: String },
    /// Find in page: how many matches, and which one is selected (from 1).
    Found { target: String, count: i32, index: i32 },
    /// One of the context menu items [`Host::menu`] added was picked.
    Menu { target: String, command: i32, at: MenuAt },
}

/// What DevTools tells about a download.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Download {
    pub profile: String,
    pub target: String,
    /// Names the download, and its file in the folder [`Bridge::download_dir`] gave.
    pub guid: String,
    pub url: String,
    pub name: String,
    pub received: i64,
    pub total: i64,
    pub state: DownloadState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadState {
    Began,
    Running,
    Completed,
    Canceled,
}

/// What was right-clicked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MenuAt {
    pub x: i32,
    pub y: i32,
    pub link: Option<String>,
    pub image: Option<String>,
    pub selection: Option<String>,
    pub editable: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// An entry of the context menu.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuEntry {
    Separator,
    /// `command` comes back in [`Event::Menu`]; from 0 up.
    Item { command: i32, label: String, enabled: bool },
}

/// The app around the browser. Called on the main thread, from inside Chromium: answer at once,
/// and take anything else elsewhere.
pub trait Host: Send + Sync {
    fn event(&self, event: Event);
    /// The context menu, above the editing commands of a text field.
    fn menu(&self, at: &MenuAt) -> Vec<MenuEntry>;
}

static HOST: OnceLock<Arc<dyn Host>> = OnceLock::new();
static BRIDGE: OnceLock<Arc<Bridge>> = OnceLock::new();

fn tell(download: &Download) {
    if let Some(bridge) = BRIDGE.get() {
        bridge.download(download);
    }
}

fn emit(event: Event) {
    if let Some(host) = HOST.get() {
        host.event(event);
    }
}

/// What a DevTools command was answered.
pub(crate) type Answer = Box<dyn FnOnce(Option<Result<serde_json::Value, String>>) + Send>;

type Ready = Box<dyn FnOnce(Result<Opened, String>) + Send>;

struct Tab {
    profile: String,
    container: Option<view::Container>,
    browser: Option<Browser>,
    opened: Option<Opened>,
    /// The page's address and title, as last told.
    title: Option<(String, String)>,
    /// An `alert`, `confirm` or `prompt` that is open. Dropping it answers it with "cancel".
    dialog: Option<JsdialogCallback>,
    /// Told once the tab has a target.
    ready: Option<Ready>,
    /// Opened by a page: the opener, its popup's number there, and whether it comes to the front.
    popup: Option<(TabKey, c_int, bool)>,
    /// DevTools commands under way, by their id.
    calls: HashMap<c_int, Answer>,
    _observer: Option<Registration>,
}

impl Tab {
    fn new(profile: &str, container: view::Container) -> Self {
        Self { profile: profile.into(), container: Some(container), browser: None, opened: None, title: None, dialog: None, ready: None, popup: None, calls: HashMap::new(), _observer: None }
    }
}

struct Running {
    info: Download,
    callback: Option<DownloadItemCallback>,
    cancel: bool,
}

#[derive(Default)]
struct State {
    tabs: HashMap<TabKey, Tab>,
    contexts: HashMap<String, RequestContext>,
    downloads: HashMap<u32, Running>,
    menu: MenuAt,
    /// What pages were let or kept from: profile, origin (None: all), permission, which.
    permissions: Vec<(String, Option<String>, String, bool)>,
    /// The sites each profile went to: profiles in memory take no setting for all of them.
    visited: HashMap<String, HashSet<String>>,
    next_key: TabKey,
    next_call: c_int,
}

impl State {
    fn key(&mut self) -> TabKey {
        self.next_key += 1;
        self.next_key
    }

    /// Whether a page of `profile` (None: any) may have the location.
    fn locatable(&self, profile: &str, origin: Option<&str>) -> bool {
        let same = |o: &str| origin.is_none_or(|origin| o.trim_end_matches('/') == origin.trim_end_matches('/'));
        self.permissions.iter().any(|(p, o, name, allow)| *allow && name == "geolocation" && p == profile && o.as_deref().is_none_or(same))
    }

    fn find(&self, target: &str) -> Option<(TabKey, &Tab)> {
        self.tabs.iter().find(|(_, t)| t.opened.as_ref().is_some_and(|o| o.target == target)).map(|(k, t)| (*k, t))
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// The page in the container `id` took the keyboard: as when it was clicked into, which Chromium
/// doesn't report itself.
pub(crate) fn page_focused(id: usize) {
    let target = STATE.with_borrow(|s| s.tabs.values().find(|t| t.container.as_ref().is_some_and(|c| c.id() == id))?.opened.as_ref().map(|o| o.target.clone()));
    if let Some(target) = target {
        emit(Event::Focused { target });
    }
}

fn target_of(key: TabKey) -> Option<String> {
    STATE.with_borrow(|s| s.tabs.get(&key)?.opened.as_ref().map(|o| o.target.clone()))
}

fn text(value: &CefStringUserfree) -> String {
    CefString::from(value).to_string()
}

fn some_text(value: &CefStringUserfree) -> Option<String> {
    Some(text(value)).filter(|t| !t.is_empty())
}

wrap_browser_process_handler! {
    struct ProcessHandler { framework: String, }

    impl BrowserProcessHandler {
        fn on_before_child_process_launch(&self, command_line: Option<&mut CommandLine>) {
            if let Some(cmd) = command_line {
                cmd.append_switch_with_value(Some(&child::FRAMEWORK_SWITCH.into()), Some(&self.framework.as_str().into()));
            }
        }

        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            pump::schedule(delay_ms);
        }
    }
}

wrap_app! {
    struct EngineApp { framework: String, switches: Vec<(String, Option<String>)>, }

    impl App {
        fn on_before_command_line_processing(&self, process_type: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            if process_type.is_some_and(|t| !t.to_string().is_empty()) {
                return;
            }
            let Some(cmd) = command_line else { return };
            for (name, value) in &self.switches {
                match value {
                    Some(v) => cmd.append_switch_with_value(Some(&name.as_str().into()), Some(&v.as_str().into())),
                    None => cmd.append_switch(Some(&name.as_str().into())),
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(ProcessHandler::new(self.framework.clone()))
        }
    }
}

wrap_life_span_handler! {
    struct LifeSpan { key: TabKey, }

    impl LifeSpanHandler {
        /// A page's new window becomes a tab of the same workspace; it keeps its `opener`.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            popup_id: c_int,
            _target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            _user_gesture: c_int,
            _popup_features: Option<&PopupFeatures>,
            window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut c_int>,
        ) -> c_int {
            let (Some(info), Some(client)) = (window_info, client) else { return 1 };
            let container = view::Container::new();
            *info = info.clone().set_as_child(container.ptr(), &container.bounds());
            let key = STATE.with_borrow_mut(|s| {
                let profile = s.tabs.get(&self.key)?.profile.clone();
                let key = s.key();
                let mut tab = Tab::new(&profile, container);
                tab.popup = Some((self.key, popup_id, target_disposition != WindowOpenDisposition::NEW_BACKGROUND_TAB));
                s.tabs.insert(key, tab);
                Some(key)
            });
            let Some(key) = key else { return 1 };
            *client = Some(TabClient::new(key));
            0
        }

        fn on_before_popup_aborted(&self, _browser: Option<&mut Browser>, popup_id: c_int) {
            let gone = STATE.with_borrow_mut(|s| {
                let key = s.tabs.iter().find(|(_, t)| t.browser.is_none() && t.popup.is_some_and(|p| (p.0, p.1) == (self.key, popup_id))).map(|(k, _)| *k)?;
                s.tabs.remove(&key)
            });
            drop(gone);
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return };
            let host = browser.host();
            let registration = host.as_ref().and_then(|h| h.add_dev_tools_message_observer(Some(&mut Observer::new(self.key))));
            STATE.with_borrow_mut(|s| {
                let locatable = s.tabs.get(&self.key).is_some_and(|t| s.locatable(&t.profile, None));
                if let Some(tab) = s.tabs.get_mut(&self.key) {
                    tab.browser = Some(browser.clone());
                    tab._observer = registration;
                    if let Some(container) = &tab.container {
                        container.filled();
                        // A hidden page's question whether it may have the location isn't asked.
                        if locatable {
                            container.keep_awake();
                        }
                    }
                }
            });
            if let Some(host) = host {
                host.execute_dev_tools_method(TARGET_INFO, Some(&"Target.getTargetInfo".into()), None);
            }
        }

        /// Answered with "handled": otherwise Chromium closes the window the tab is in, which is
        /// the app's. Taking its view away is what ends the tab.
        fn do_close(&self, _browser: Option<&mut Browser>) -> c_int {
            let key = self.key;
            pump::on_main(move || {
                let container = STATE.with_borrow_mut(|s| s.tabs.get_mut(&key).and_then(|t| t.container.take()));
                drop(container);
            });
            1
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let tab = STATE.with_borrow_mut(|s| s.tabs.remove(&self.key));
            let Some(mut tab) = tab else { return };
            let (ready, opened) = (tab.ready.take(), tab.opened.take());
            drop(tab);
            if let Some(ready) = ready {
                ready(Err("the tab closed before it opened".into()));
            }
            if let Some(opened) = opened {
                if let Some(bridge) = BRIDGE.get() {
                    bridge.closed(&opened.target);
                }
                emit(Event::Closed { target: opened.target });
            }
        }
    }
}

const TARGET_INFO: i32 = 1_000_001;

wrap_dev_tools_message_observer! {
    struct Observer { key: TabKey, }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: c_int,
            success: c_int,
            result: Option<&[u8]>,
        ) {
            if message_id != TARGET_INFO {
                let call = STATE.with_borrow_mut(|s| s.tabs.get_mut(&self.key)?.calls.remove(&message_id));
                if let Some(call) = call {
                    let value: serde_json::Value = serde_json::from_slice(result.unwrap_or_default()).unwrap_or_default();
                    call(Some(if success != 0 { Ok(value) } else { Err(value["message"].as_str().unwrap_or("the browser refused").to_string()) }));
                }
                return;
            }
            let json = String::from_utf8_lossy(result.unwrap_or_default()).into_owned();
            let opened = (success != 0).then(|| Some(Opened { target: json_string(&json, "targetId")?, context: json_string(&json, "browserContextId")? })).flatten();
            let told = STATE.with_borrow_mut(|s| {
                let tab = s.tabs.get_mut(&self.key)?;
                tab.opened = opened.clone();
                let (ready, popup, profile) = (tab.ready.take(), tab.popup, tab.profile.clone());
                if let (Some(bridge), Some(opened)) = (BRIDGE.get(), &opened) {
                    bridge.opened(&profile, &opened.context);
                    if let Some((url, title)) = &tab.title {
                        bridge.titled(opened, url, title);
                    }
                }
                let opener = popup.and_then(|p| s.tabs.get(&p.0)?.opened.as_ref().map(|o| o.target.clone()));
                Some((ready, popup.map(|p| (opener.unwrap_or_default(), p.2))))
            });
            let Some((ready, popup)) = told else { return };
            if let Some(ready) = ready {
                ready(opened.clone().ok_or_else(|| "the tab has no DevTools target".into()));
            }
            if let (Some((opener, foreground)), Some(opened)) = (popup, opened) {
                emit(Event::Popup { opened, opener, foreground });
            }
        }
    }
}

/// The value of a plain string field (ids have nothing to unescape).
fn json_string(text: &str, field: &str) -> Option<String> {
    let rest = text.split_once(&format!("\"{field}\":"))?.1.trim_start().strip_prefix('"')?;
    rest.split_once('"').map(|(v, _)| v.to_string())
}

wrap_focus_handler! {
    struct Focus { key: TabKey, }

    impl FocusHandler {
        fn on_got_focus(&self, _browser: Option<&mut Browser>) {
            if let Some(target) = target_of(self.key) {
                emit(Event::Focused { target });
            }
        }
    }
}

wrap_display_handler! {
    struct Display { key: TabKey, }

    impl DisplayHandler {
        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            let url = browser.and_then(|b| b.main_frame()).map(|f| text(&f.url())).unwrap_or_default();
            let title = title.map(ToString::to_string).unwrap_or_default();
            STATE.with_borrow_mut(|s| {
                let Some(tab) = s.tabs.get_mut(&self.key) else { return };
                if let (Some(bridge), Some(opened)) = (BRIDGE.get(), &tab.opened) {
                    bridge.titled(opened, &url, &title);
                }
                tab.title = Some((url, title));
            });
        }
    }
}

// The page's dialogs are the app's to show: it hears of them over DevTools and answers there too,
// as agents do. Only a tab nobody watches gets Chromium's own.
wrap_jsdialog_handler! {
    struct Dialogs { key: TabKey, }

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            _origin_url: Option<&CefString>,
            _dialog_type: JsdialogType,
            _message_text: Option<&CefString>,
            _default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress_message: Option<&mut c_int>,
        ) -> c_int {
            keep_dialog(self.key, callback)
        }

        fn on_before_unload_dialog(&self, _browser: Option<&mut Browser>, _message_text: Option<&CefString>, _is_reload: c_int, callback: Option<&mut JsdialogCallback>) -> c_int {
            keep_dialog(self.key, callback)
        }

        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            // Dropped outside of the borrow: that may answer the page.
            let dialog = STATE.with_borrow_mut(|s| s.tabs.get_mut(&self.key)?.dialog.take());
            drop(dialog);
        }
    }
}

/// Holds a dialog open until it's answered over DevTools, if somebody there can; 1 if so.
fn keep_dialog(key: TabKey, callback: Option<&mut JsdialogCallback>) -> c_int {
    let watched = target_of(key).is_some_and(|t| BRIDGE.get().is_some_and(|b| b.watched(&t)));
    let (true, Some(callback)) = (watched, callback) else { return 0 };
    let before = STATE.with_borrow_mut(|s| s.tabs.get_mut(&key)?.dialog.replace(callback.clone()));
    drop(before);
    1
}

wrap_find_handler! {
    struct Find { key: TabKey, }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: c_int,
            count: c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: c_int,
            final_update: c_int,
        ) {
            if final_update != 0 && let Some(target) = target_of(self.key) {
                emit(Event::Found { target, count, index: active_match_ordinal });
            }
        }
    }
}

wrap_download_handler! {
    struct Downloads { key: TabKey, }

    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, _url: Option<&CefString>, _request_method: Option<&CefString>) -> c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else { return 0 };
            let tab = STATE.with_borrow(|s| s.tabs.get(&self.key).map(|t| (t.profile.clone(), t.opened.as_ref().map(|o| o.target.clone()).unwrap_or_default())));
            let Some((profile, target)) = tab else { return 1 };
            let dir = BRIDGE.get().and_then(|b| b.download_dir(&profile));
            let info = Download {
                profile,
                target,
                guid: guid(),
                url: text(&item.url()),
                name: suggested_name.map(ToString::to_string).unwrap_or_default(),
                received: 0,
                total: item.total_bytes().max(0),
                state: DownloadState::Began,
            };
            tell(&info);
            let Some(dir) = dir else {
                tell(&Download { state: DownloadState::Canceled, ..info });
                return 1;
            };
            let path = dir.join(&info.guid);
            STATE.with_borrow_mut(|s| s.downloads.insert(item.id(), Running { info, callback: None, cancel: false }));
            callback.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let id = item.id();
            let ended = if item.is_complete() != 0 {
                Some(DownloadState::Completed)
            } else if item.is_canceled() != 0 || item.is_interrupted() != 0 {
                Some(DownloadState::Canceled)
            } else {
                None
            };
            let (info, cancel) = {
                let Some((info, cancel)) = STATE.with_borrow_mut(|s| {
                    let running = s.downloads.get_mut(&id)?;
                    running.info.received = item.received_bytes();
                    running.info.total = item.total_bytes().max(0);
                    running.info.state = ended.unwrap_or(DownloadState::Running);
                    running.callback = callback.as_deref().cloned();
                    let out = (running.info.clone(), running.cancel);
                    if ended.is_some() {
                        s.downloads.remove(&id);
                    }
                    Some(out)
                }) else { return };
                (info, cancel)
            };
            if cancel && ended.is_none() && let Some(callback) = callback {
                callback.cancel();
                return;
            }
            tell(&info);
        }
    }
}

/// Shaped like Chromium's own download ids.
pub(crate) fn guid() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let (a, b) = (random(), random());
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xffff, b >> 48, b & 0xffff_ffff_ffff)
}

/// The app's entries, from Chromium's id for the first of them.
const MENU_FIRST: i32 = 26500;

wrap_context_menu_handler! {
    struct ContextMenu { key: TabKey, }

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            let (Some(browser), Some(params), Some(model), Some(host)) = (browser, params, model, HOST.get()) else { return };
            let image = (params.media_type() == ContextMenuMediaType::IMAGE).then(|| some_text(&params.source_url())).flatten();
            let at = MenuAt {
                x: params.xcoord(),
                y: params.ycoord(),
                link: some_text(&params.link_url()),
                image,
                selection: some_text(&params.selection_text()),
                editable: params.is_editable() != 0,
                can_go_back: browser.can_go_back() != 0,
                can_go_forward: browser.can_go_forward() != 0,
            };
            // Chromium's own entries stay for a text field (undo, cut, spelling); for the rest they
            // are its own idea of a browser's (print, view source).
            if !at.editable {
                model.clear();
            }
            let mut index = 0;
            for entry in host.menu(&at) {
                match entry {
                    MenuEntry::Separator => model.insert_separator_at(index),
                    MenuEntry::Item { command, label, enabled } => {
                        model.insert_item_at(index, MENU_FIRST + command, Some(&label.as_str().into()));
                        model.set_enabled_at(index, enabled as c_int)
                    }
                };
                index += 1;
            }
            STATE.with_borrow_mut(|s| s.menu = at);
        }

        fn on_context_menu_command(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _params: Option<&mut ContextMenuParams>,
            command_id: c_int,
            _event_flags: EventFlags,
        ) -> c_int {
            if !(MENU_FIRST..MENU_FIRST + 1000).contains(&command_id) {
                return 0;
            }
            if let Some(target) = target_of(self.key) {
                let at = STATE.with_borrow(|s| s.menu.clone());
                emit(Event::Menu { target, command: command_id - MENU_FIRST, at });
            }
            1
        }
    }
}

wrap_request_handler! {
    struct Requests { key: TabKey, }

    impl RequestHandler {
        fn on_before_browse(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _user_gesture: c_int, _is_redirect: c_int) -> c_int {
            let profile = STATE.with_borrow(|s| s.tabs.get(&self.key).map(|t| t.profile.clone()));
            if let (Some(profile), Some(request)) = (profile, request) {
                visit(&profile, &text(&request.url()));
            }
            0
        }

        /// ⌘-click and middle click on a link.
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            _user_gesture: c_int,
        ) -> c_int {
            let foreground = target_disposition != WindowOpenDisposition::NEW_BACKGROUND_TAB;
            if foreground && ![WindowOpenDisposition::NEW_FOREGROUND_TAB, WindowOpenDisposition::NEW_WINDOW, WindowOpenDisposition::NEW_POPUP].contains(&target_disposition) {
                return 0;
            }
            let (Some(url), Some(opener)) = (target_url.map(ToString::to_string), target_of(self.key)) else { return 1 };
            let Some(profile) = STATE.with_borrow(|s| s.tabs.get(&self.key).map(|t| t.profile.clone())) else { return 1 };
            pump::on_main(move || {
                open_in(&profile, &url, Box::new(move |opened| {
                    if let Ok(opened) = opened {
                        emit(Event::Popup { opened, opener, foreground });
                    }
                }));
            });
            1
        }
    }
}

wrap_client! {
    struct TabClient { key: TabKey, }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(LifeSpan::new(self.key))
        }

        fn focus_handler(&self) -> Option<FocusHandler> {
            Some(Focus::new(self.key))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(Display::new(self.key))
        }

        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(Dialogs::new(self.key))
        }

        fn find_handler(&self) -> Option<FindHandler> {
            Some(Find::new(self.key))
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(Downloads::new(self.key))
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(ContextMenu::new(self.key))
        }

        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(Permissions::new(self.key))
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(Requests::new(self.key))
        }
    }
}

/// Chromium refuses a profile outside its data folder, comparing the paths with links followed on
/// one side only.
fn real(path: &std::path::Path) -> PathBuf {
    match (path.canonicalize(), path.parent(), path.file_name()) {
        (Ok(p), ..) => p,
        (_, Some(parent), Some(name)) => parent.canonicalize().map_or_else(|_| path.to_path_buf(), |p| p.join(name)),
        _ => path.to_path_buf(),
    }
}

/// The bridge's way to the main thread.
struct Remote;

impl bridge::Engine for Remote {
    fn open_tab(&self, profile: String, url: String, ready: Ready) {
        pump::on_main(move || open_tab(&profile, &url, ready));
    }

    fn close_tab(&self, target: String) {
        pump::on_main(move || close(&target));
    }

    fn close_profile(&self, name: String) {
        pump::on_main(move || close_profile(&name));
    }

    fn call(&self, profile: String, method: &'static str, params: serde_json::Value, ready: Answer) {
        pump::on_main(move || call(&profile, method, params, ready));
    }

    fn set_permission(&self, profile: String, origin: Option<String>, permission: String, allow: Option<bool>, done: Box<dyn FnOnce() + Send>) {
        pump::on_main(move || {
            set_permission(&profile, origin.as_deref(), &permission, allow);
            done();
        });
    }

    fn cancel_download(&self, guid: String) {
        pump::on_main(move || cancel_download(&guid));
    }
}

/// A DevTools command to one of the profile's tabs; None when it has none.
fn call(profile: &str, method: &str, params: serde_json::Value, ready: Answer) {
    let mut ready = Some(ready);
    let at = STATE.with_borrow_mut(|s| {
        s.next_call += 1;
        let id = TARGET_INFO + s.next_call;
        let tab = s.tabs.values_mut().find(|t| t.profile == profile && t.opened.is_some() && t.container.is_some())?;
        tab.calls.insert(id, ready.take()?);
        Some((tab.browser.as_ref()?.host()?, id))
    });
    match at {
        Some((host, id)) => {
            let message = serde_json::json!({ "id": id, "method": method, "params": params }).to_string();
            host.send_dev_tools_message(Some(message.as_bytes()));
        }
        None => {
            if let Some(ready) = ready {
                ready(None);
            }
        }
    }
}

/// Loads Chromium, once. While it loads it puts its own memory allocator in place of the system's,
/// and ends the process if another thread frees something at that moment: call this before the app
/// has any.
pub fn load(framework: &std::path::Path) -> bool {
    static LOADED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOADED.get_or_init(|| child::load_framework(framework))
}

/// Starts Chromium and returns the port of its DevTools endpoint on 127.0.0.1. Main thread, with
/// the application running; blocks for a moment.
pub fn start(config: Config, host: Arc<dyn Host>) -> Result<u16, String> {
    if !load(&config.framework) {
        return Err(format!("couldn't load the browser from {}", config.framework.display()));
    }
    api_hash(sys::CEF_API_VERSION_LAST, 0);
    let _ = HOST.set(host);
    application::adopt();
    pump::install();
    std::fs::create_dir_all(&config.data_dir).map_err(|e| format!("no folder for the browser: {e}"))?;
    // Chromium takes no "any port".
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| format!("no port for the browser: {e}"))?.port();
    let path = |p: &std::path::Path| CefString::from(p.to_string_lossy().as_ref());
    let settings = Settings {
        browser_subprocess_path: path(&config.helper),
        framework_dir_path: path(&config.framework),
        external_message_pump: 1,
        root_cache_path: path(&real(&config.data_dir)),
        log_file: path(&config.log_file),
        log_severity: LogSeverity::ERROR,
        remote_debugging_port: port.into(),
        disable_signal_handlers: 1,
        ..Default::default()
    };
    let args = args::Args::new();
    let mut app = EngineApp::new(config.framework.to_string_lossy().into_owned(), config.switches);
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
        return Err(format!("the browser didn't start (code {})", get_exit_code()));
    }
    pump::set_running(true);
    let bridge = Bridge::new(Arc::new(Remote), port);
    let own = bridge.serve().map_err(|e| format!("no port for the browser: {e}"))?;
    let _ = BRIDGE.set(bridge);
    Ok(own)
}

/// What [`set_permission`] can set. Only these: for some others (midi, storageAccess) Chromium ends
/// the process over the call.
pub(crate) const PERMISSIONS: [&str; 11] = [
    "geolocation", "notifications", "audioCapture", "videoCapture", "backgroundSync", "sensors", "paymentHandler", "idleDetection", "clipboardReadWrite", "windowManagement", "localFonts",
];

fn setting(permission: &str) -> Option<ContentSettingTypes> {
    use ContentSettingTypes as T;
    Some(match permission {
        "geolocation" => T::GEOLOCATION,
        "notifications" => T::NOTIFICATIONS,
        "audioCapture" => T::MEDIASTREAM_MIC,
        "videoCapture" => T::MEDIASTREAM_CAMERA,
        "backgroundSync" => T::BACKGROUND_SYNC,
        "sensors" => T::SENSORS,
        "paymentHandler" => T::PAYMENT_HANDLER,
        "idleDetection" => T::IDLE_DETECTION,
        "clipboardReadWrite" => T::CLIPBOARD_READ_WRITE,
        "windowManagement" => T::WINDOW_MANAGEMENT,
        "localFonts" => T::LOCAL_FONTS,
        _ => return None,
    })
}

/// A site is about to load in `profile`: gives it what goes for every page.
fn visit(profile: &str, url: &str) {
    let Some((scheme, rest)) = url.split_once("://").filter(|(scheme, _)| scheme.starts_with("http")) else { return };
    let origin = format!("{scheme}://{}", rest.split(['/', '?', '#']).next().unwrap_or_default());
    let Some((context, all)) = STATE.with_borrow_mut(|s| {
        let context = s.contexts.get(profile).cloned()?;
        s.visited.entry(profile.to_string()).or_default().insert(origin.clone()).then_some(())?;
        let all: Vec<_> = s.permissions.iter().filter(|(p, o, ..)| p == profile && o.is_none()).map(|(_, _, name, allow)| (name.clone(), *allow)).collect();
        Some((context, all))
    }) else { return };
    // A page's second download would ask, and nothing here asks.
    context.set_content_setting(Some(&origin.as_str().into()), None, ContentSettingTypes::AUTOMATIC_DOWNLOADS, ContentSettingValues::ALLOW);
    for (name, allow) in all {
        if let Some(kind) = setting(&name) {
            context.set_content_setting(Some(&origin.as_str().into()), None, kind, if allow { ContentSettingValues::ALLOW } else { ContentSettingValues::BLOCK });
        }
    }
}

/// Lets `origin` (None: every page) in `profile` use `permission`, as DevTools names it, or keeps
/// it from it; None for `allow` goes back to the default. False: not one that can be set.
fn set_permission(profile: &str, origin: Option<&str>, permission: &str, allow: Option<bool>) -> bool {
    let Some(kind) = setting(permission) else { return false };
    let Some((context, origins)) = STATE.with_borrow_mut(|s| {
        let context = s.contexts.get(profile).cloned()?;
        s.permissions.retain(|(p, o, n, _)| (p.as_str(), o.as_deref(), n.as_str()) != (profile, origin, permission));
        if let Some(allow) = allow {
            s.permissions.push((profile.to_string(), origin.map(str::to_string), permission.to_string(), allow));
        }
        if permission == "geolocation" && allow == Some(true) {
            s.tabs.values().filter(|t| t.profile == profile).filter_map(|t| t.container.as_ref()).for_each(|c| c.keep_awake());
        }
        let origins = match origin {
            Some(origin) => vec![origin.to_string()],
            None => s.visited.get(profile).into_iter().flatten().cloned().collect(),
        };
        Some((context, origins))
    }) else { return false };
    let value = match allow {
        Some(true) => ContentSettingValues::ALLOW,
        Some(false) => ContentSettingValues::BLOCK,
        None => ContentSettingValues::DEFAULT,
    };
    for origin in origins {
        context.set_content_setting(Some(&origin.as_str().into()), None, kind, value);
    }
    true
}

wrap_permission_handler! {
    struct Permissions { key: TabKey, }

    impl PermissionHandler {
        /// Nothing asks the user: a page that wasn't let is told no, for this once. Chromium also
        /// asks about a location it was let have while macOS keeps the app from it; a made-up one
        /// (`Emulation.setGeolocationOverride`) works all the same.
        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            _prompt_id: u64,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            let origin = requesting_origin.map(ToString::to_string).unwrap_or_default();
            let location = requested_permissions == sys::cef_permission_request_types_t::CEF_PERMISSION_TYPE_GEOLOCATION as u32;
            let let_have = location
                && STATE.with_borrow(|s| {
                    let Some(tab) = s.tabs.get(&self.key) else { return false };
                    s.locatable(&tab.profile, Some(&origin))
                });
            callback.cont(if let_have { PermissionRequestResult::ACCEPT } else { PermissionRequestResult::DISMISS });
            1
        }
    }
}

/// Opens a tab in `profile`, which has cookies and storage of its own, in memory, and says what
/// it's called once it exists.
pub fn open_tab(profile: &str, url: &str, ready: impl FnOnce(Result<Opened, String>) + Send + 'static) {
    if STATE.with_borrow(|s| !s.contexts.contains_key(profile)) {
        let Some(context) = request_context_create_context(Some(&RequestContextSettings::default()), None) else {
            return ready(Err("couldn't create the browser profile".into()));
        };
        STATE.with_borrow_mut(|s| s.contexts.insert(profile.to_string(), context));
    }
    open_in(profile, url, Box::new(ready));
}

fn open_in(profile: &str, url: &str, ready: Ready) {
    let Some(mut context) = STATE.with_borrow(|s| s.contexts.get(profile).cloned()) else {
        return ready(Err("the browser profile is closed".into()));
    };
    let container = view::Container::new();
    let info = WindowInfo::default().set_as_child(container.ptr(), &container.bounds());
    let key = STATE.with_borrow_mut(|s| {
        let key = s.key();
        let mut tab = Tab::new(profile, container);
        tab.ready = Some(ready);
        s.tabs.insert(key, tab);
        key
    });
    let ok = browser_host_create_browser(
        Some(&info),
        Some(&mut TabClient::new(key)),
        Some(&url.into()),
        Some(&BrowserSettings::default()),
        None,
        Some(&mut context),
    );
    if ok != 1 {
        let tab = STATE.with_borrow_mut(|s| s.tabs.remove(&key));
        if let Some(ready) = tab.and_then(|mut t| t.ready.take()) {
            ready(Err("couldn't create a browser tab".into()));
        }
    }
}

/// Closes a profile's tabs and forgets it; one in memory is gone with that.
pub fn close_profile(name: &str) {
    let (browsers, context) = STATE.with_borrow_mut(|s| {
        let browsers: Vec<_> = s.tabs.values().filter(|t| t.profile == name).filter_map(|t| t.browser.clone()).collect();
        s.permissions.retain(|(p, ..)| p != name);
        s.visited.remove(name);
        (browsers, s.contexts.remove(name))
    });
    for host in browsers.iter().filter_map(|b| b.host()) {
        host.close_browser(1);
    }
    drop(context);
}

/// Puts a tab's view below the GPUI view `host` at `rect` (points from its top left), or parks it.
pub fn place(target: &str, at: Option<(*mut std::ffi::c_void, view::Frame)>) {
    STATE.with_borrow(|s| {
        if let Some(container) = s.find(target).and_then(|(_, t)| t.container.as_ref()) {
            container.place(at);
        }
    });
}

/// Gives the page the keyboard, or takes it.
pub fn focus(target: &str, on: bool) {
    if let Some(host) = host(target) {
        view::allowing_focus(|| host.set_focus(on as c_int));
    }
}

/// Without asking a page that has unsaved changes.
pub fn close(target: &str) {
    let Some(host) = host(target) else { return };
    let params = dictionary_value_create();
    if let Some(p) = &params {
        p.set_string(Some(&"targetId".into()), Some(&target.into()));
    }
    host.execute_dev_tools_method(0, Some(&"Target.closeTarget".into()), params.clone().as_mut());
}

/// `query` again moves on to the next match (or the one before).
pub fn find(target: &str, query: &str, forward: bool, again: bool) {
    if let Some(host) = host(target) {
        host.find(Some(&query.into()), forward as c_int, 0, again as c_int);
    }
}

pub fn stop_finding(target: &str) {
    if let Some(host) = host(target) {
        host.stop_finding(0);
    }
}

pub fn set_zoom(target: &str, factor: f64) {
    if let Some(host) = host(target) {
        host.set_zoom_level(factor.ln() / 1.2f64.ln());
    }
}

/// Chromium's own developer tools, in a window of their own; on the element at a point of the page.
pub fn show_dev_tools(target: &str, at: Option<(i32, i32)>) {
    if let Some(host) = host(target) {
        host.show_dev_tools(None, None, None, at.map(|(x, y)| Point { x, y }).as_ref());
    }
}

/// An editing command in the frame that has the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

pub fn edit(target: &str, command: Edit) {
    let frame = STATE.with_borrow(|s| s.find(target).and_then(|(_, t)| t.browser.clone())).and_then(|b| b.focused_frame().or_else(|| b.main_frame()));
    let Some(frame) = frame else { return };
    match command {
        Edit::Undo => frame.undo(),
        Edit::Redo => frame.redo(),
        Edit::Cut => frame.cut(),
        Edit::Copy => frame.copy(),
        Edit::Paste => frame.paste(),
        Edit::SelectAll => frame.select_all(),
    }
}

fn cancel_download(guid: &str) {
    let callback = STATE.with_borrow_mut(|s| {
        let running = s.downloads.values_mut().find(|d| d.info.guid == guid)?;
        running.cancel = true;
        running.callback.clone()
    });
    if let Some(callback) = callback {
        callback.cancel();
    }
}

fn host(target: &str) -> Option<BrowserHost> {
    STATE.with_borrow(|s| s.find(target).and_then(|(_, t)| t.browser.clone())).and_then(|b| b.host())
}

/// How often Chromium gets to work after the last tab closed.
const SETTLE_TURNS: u32 = 20;

/// Closes every tab and Chromium itself, if it runs.
pub fn stop() {
    if !pump::is_running() {
        return;
    }
    let browsers: Vec<_> = STATE.with_borrow(|s| s.tabs.values().filter_map(|t| t.browser.clone()).collect());
    for host in browsers.iter().filter_map(|b| b.host()) {
        host.close_browser(1);
    }
    drop(browsers);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while STATE.with_borrow(|s| !s.tabs.is_empty()) && std::time::Instant::now() < until {
        pump::turn();
    }
    // A window of Chromium's own that belonged to a tab (its passkey dialog) goes a moment after it.
    // One that is still there without Chromium takes the app down when AppKit closes it.
    for _ in 0..SETTLE_TURNS {
        pump::turn();
    }
    pump::set_running(false);
    let left = STATE.with_borrow_mut(|s| (std::mem::take(&mut s.tabs), std::mem::take(&mut s.contexts), std::mem::take(&mut s.downloads)));
    if !left.0.is_empty() {
        log::warn!("{} browser tabs didn't close in time", left.0.len());
    }
    drop(left);
    shutdown();
}

pub use view::{Frame as ViewFrame, focus_host, other_has_focus, page_has_focus, prepare, set_backdrop, set_covered};
