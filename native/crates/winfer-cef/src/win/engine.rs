//! Starts WebView2 (the system's Edge Chromium) for the app and keeps its tabs. Each tab is a
//! composition controller: its page draws into a DirectComposition visual, which a window's
//! [`Layer`] puts between GPUI's surfaces, or into a visual nobody sees while no window shows it.
//! Everything here runs on the main thread, and outside GPUI's own updates (see [`pump::on_main`]).

use super::layer::{self, Frame};
use super::pump;
use crate::bridge::{self, Bridge};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDevice, IDCompositionVisual,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_PARENT, GetAncestor, GetClassNameW, IsChild, IsIconic, IsWindowVisible, SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, HSTRING, Interface as _, PCWSTR, PWSTR};

/// Over webview2-com's own.
type Result<T, E = String> = std::result::Result<T, E>;

/// Names a tab on this side, from before WebView2 gave it a DevTools target.
type TabKey = u64;

pub struct Config {
    /// Unused here: WebView2 is the system's.
    pub framework: PathBuf,
    /// Unused here.
    pub helper: PathBuf,
    /// WebView2's own files ("user data folder"); one running app at a time. The tabs' cookies and
    /// storage aren't here, profiles are InPrivate.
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
    Popup {
        opened: Opened,
        opener: String,
        foreground: bool,
    },
    Closed {
        target: String,
    },
    /// The page took the keyboard (a click in it).
    Focused {
        target: String,
    },
    /// Find in page: how many matches, and which one is selected (from 1).
    Found {
        target: String,
        count: i32,
        index: i32,
    },
    /// One of the context menu items [`Host::menu`] added was picked.
    Menu {
        target: String,
        command: i32,
        at: MenuAt,
    },
    /// The page wants another mouse cursor: see [`cursor`].
    Cursor {
        target: String,
    },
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
    Item {
        command: i32,
        label: String,
        enabled: bool,
    },
}

/// The app around the browser. Called on the main thread, from inside WebView2: answer at once,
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

/// A page's size while no window shows it.
const PARKED: (i32, i32) = (1280, 800);

struct Tab {
    profile: String,
    controller: Option<ICoreWebView2Controller>,
    composition: Option<ICoreWebView2CompositionController>,
    webview: Option<ICoreWebView2>,
    opened: Option<Opened>,
    /// The page's address and title, as last told.
    title: Option<(String, String)>,
    /// Told once the tab has a target.
    ready: Option<Ready>,
    /// Opened by a page: the opener, and whether it comes to the front.
    popup: Option<(TabKey, bool)>,
    /// The layer that shows it.
    shown_in: Option<usize>,
    focused: bool,
    /// The mouse cursor the page wants (a system cursor's id).
    cursor: u32,
    /// Find in page: the words, and the finder once it started.
    finding: Option<(String, ICoreWebView2Find)>,
    zoom: f64,
}

impl Tab {
    fn new(profile: &str) -> Self {
        Self {
            profile: profile.into(),
            controller: None,
            composition: None,
            webview: None,
            opened: None,
            title: None,
            ready: None,
            popup: None,
            shown_in: None,
            focused: false,
            cursor: 32512,
            finding: None,
            zoom: 1.0,
        }
    }
}

struct Running {
    info: Download,
    operation: ICoreWebView2DownloadOperation,
}

#[derive(Default)]
struct State {
    tabs: HashMap<TabKey, Tab>,
    next_key: TabKey,
    environment: Option<ICoreWebView2Environment>,
    /// Where tabs no window shows draw.
    park: Option<(IDCompositionDevice, IDCompositionVisual)>,
    /// The engine's profile → WebView2's profile name. A profile closed and opened again is
    /// another one: its InPrivate data goes once its last tab closed.
    profiles: HashMap<String, String>,
    next_profile: u64,
    /// (profile, origin or every page, permission, allowed)
    permissions: Vec<(String, Option<String>, String, bool)>,
    downloads: Vec<Running>,
    menu: MenuAt,
}

impl State {
    fn key(&mut self) -> TabKey {
        self.next_key += 1;
        self.next_key
    }

    fn find(&self, target: &str) -> Option<(TabKey, &Tab)> {
        self.tabs
            .iter()
            .find(|(_, t)| t.opened.as_ref().is_some_and(|o| o.target == target))
            .map(|(k, t)| (*k, t))
    }

    fn shown_in(&self, host: usize) -> Option<(TabKey, &Tab)> {
        self.tabs
            .iter()
            .find(|(_, t)| t.shown_in == Some(host))
            .map(|(k, t)| (*k, t))
    }
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

fn target_of(key: TabKey) -> Option<String> {
    STATE.with_borrow(|s| s.tabs.get(&key)?.opened.as_ref().map(|o| o.target.clone()))
}

fn take_string(get: impl FnOnce(&mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut text = PWSTR::null();
    match get(&mut text) {
        Ok(()) => take_pwstr(text),
        Err(_) => String::new(),
    }
}

fn flag(get: impl FnOnce(&mut BOOL) -> windows::core::Result<()>) -> bool {
    let mut on = BOOL::default();
    get(&mut on).is_ok() && on.as_bool()
}

/// Whether WebView2 is on this machine. It is part of Windows 11, and installed with Edge.
pub fn supported() -> bool {
    let mut version = PWSTR::null();
    // SAFETY: a plain query; the string is the caller's to free.
    let found =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }
            .is_ok();
    found && !take_pwstr(version).is_empty()
}

/// Nothing to load here: WebView2 is the system's.
pub fn load(_framework: &std::path::Path) -> bool {
    true
}

/// Readies what the app's windows need. Main thread, before the app's first window.
pub fn prepare() {
    pump::install();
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

    fn call(
        &self,
        profile: String,
        method: &'static str,
        params: serde_json::Value,
        ready: Answer,
    ) {
        pump::on_main(move || call(&profile, method, params, ready));
    }

    fn set_permission(
        &self,
        profile: String,
        origin: Option<String>,
        permission: String,
        allow: Option<bool>,
        done: Box<dyn FnOnce() + Send>,
    ) {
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
    let webview = STATE.with_borrow(|s| {
        s.tabs
            .values()
            .find(|t| t.profile == profile && t.opened.is_some())
            .and_then(|t| t.webview.clone())
    });
    let Some(webview) = webview else {
        return ready(None);
    };
    send(&webview, method, &params, move |answer| ready(Some(answer)));
}

/// A DevTools command to a tab; `then` gets its answer.
fn send(
    webview: &ICoreWebView2,
    method: &str,
    params: &serde_json::Value,
    then: impl FnOnce(Result<serde_json::Value, String>) + 'static,
) {
    let then = std::rc::Rc::new(RefCell::new(Some(then)));
    let answered = then.clone();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, json| {
        let answer = match hr {
            Ok(()) => serde_json::from_str(&json).map_err(|e| e.to_string()),
            Err(e) => Err(serde_json::from_str::<serde_json::Value>(&json)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| e.message().to_string())),
        };
        if let Some(then) = answered.borrow_mut().take() {
            then(answer);
        }
        Ok(())
    }));
    // SAFETY: a live tab, on its own thread.
    let sent = unsafe {
        webview.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params.to_string()),
            &handler,
        )
    };
    if let Err(e) = sent
        && let Some(then) = then.borrow_mut().take()
    {
        then(Err(e.message().to_string()));
    }
}

/// Starts WebView2 and returns the port of the DevTools endpoint winfer uses, on 127.0.0.1.
/// Main thread, with the application running; blocks while WebView2 starts.
pub fn start(config: Config, host: Arc<dyn Host>) -> Result<u16, String> {
    let _ = HOST.set(host);
    pump::install();
    std::fs::create_dir_all(&config.data_dir)
        .map_err(|e| format!("no folder for the browser: {e}"))?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_err(|e| format!("no port for the browser: {e}"))?
        .port();
    let mut args = vec![
        format!("--remote-debugging-port={port}"),
        // Pages no window shows still draw: agents read and screenshot them.
        "--disable-features=CalculateNativeWinOcclusion".into(),
        "--disable-renderer-backgrounding".into(),
        "--disable-backgrounding-occluded-windows".into(),
        "--disable-background-timer-throttling".into(),
    ];
    args.extend(config.switches.iter().map(|(name, value)| match value {
        Some(value) => format!("--{name}={value}"),
        None => format!("--{name}"),
    }));
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: the options object is ours.
    unsafe { options.set_additional_browser_arguments(args.join(" ")) };
    let made: std::rc::Rc<RefCell<Option<Result<ICoreWebView2Environment, String>>>> =
        std::rc::Rc::default();
    let told = made.clone();
    let done =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, environment| {
            *told.borrow_mut() = Some(
                hr.map_err(|e| e.message().to_string())
                    .and_then(|_| environment.ok_or_else(|| "no environment".to_string())),
            );
            Ok(())
        }));
    let folder = HSTRING::from(config.data_dir.as_os_str());
    // SAFETY: arguments live across the call; the handler runs on this thread.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &folder,
            &ICoreWebView2EnvironmentOptions::from(options),
            &done,
        )
    }
    .map_err(|e| format!("the browser didn't start: {}", e.message()))?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    pump::run_until(|| made.borrow().is_some() || std::time::Instant::now() > until);
    let environment = made
        .borrow_mut()
        .take()
        .ok_or("the browser didn't start in time")?
        .map_err(|e| format!("the browser didn't start: {e}"))?;
    // SAFETY: a device with no target draws nowhere.
    let park = unsafe {
        let device: IDCompositionDevice =
            DCompositionCreateDevice2(None).map_err(|e| e.message().to_string())?;
        let visual = device.CreateVisual().map_err(|e| e.message().to_string())?;
        let _ = device.Commit();
        (device, visual)
    };
    STATE.with_borrow_mut(|s| {
        s.environment = Some(environment);
        s.park = Some(park);
    });
    pump::set_running(true);
    let bridge = Bridge::new(Arc::new(Remote), port);
    let own = bridge
        .serve()
        .map_err(|e| format!("no port for the browser: {e}"))?;
    let _ = BRIDGE.set(bridge.clone());
    // WebView2 starts its browser, and DevTools with it, with the first tab: one of the engine's
    // own keeps it, which no client hears of.
    let kept: Arc<std::sync::Mutex<Option<Result<(), String>>>> = Arc::default();
    let told = kept.clone();
    anchor(KEEPER, move |done| *told.lock().unwrap() = Some(done));
    pump::run_until(|| kept.lock().unwrap().is_some() || std::time::Instant::now() > until);
    kept.lock()
        .unwrap()
        .take()
        .ok_or("the browser didn't start in time")?
        .map_err(|e| format!("the browser didn't start: {e}"))?;
    Ok(own)
}

/// The profile of the engine's own tab.
const KEEPER: &str = "\u{1}keeper";

/// What [`set_permission`] can set.
pub(crate) const PERMISSIONS: [&str; 7] = [
    "geolocation",
    "notifications",
    "audioCapture",
    "videoCapture",
    "sensors",
    "clipboardReadWrite",
    "windowManagement",
];

fn permission_name(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<&'static str> {
    Some(match kind {
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => "geolocation",
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => "notifications",
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => "audioCapture",
        COREWEBVIEW2_PERMISSION_KIND_CAMERA => "videoCapture",
        COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS => "sensors",
        COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => "clipboardReadWrite",
        COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT => "windowManagement",
        _ => return None,
    })
}

/// `https://a.b/c` → `https://a.b`.
fn origin_of(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!(
            "{scheme}://{}",
            rest.split(['/', '?', '#']).next().unwrap_or_default()
        ),
        None => url.to_string(),
    }
}

/// Lets `origin` (None: every page) in `profile` use `permission`, as DevTools names it, or keeps
/// it from it; None for `allow` goes back to the default. It holds from the page's next question.
fn set_permission(profile: &str, origin: Option<&str>, permission: &str, allow: Option<bool>) {
    STATE.with_borrow_mut(|s| {
        s.permissions.retain(|(p, o, n, _)| {
            (p.as_str(), o.as_deref(), n.as_str()) != (profile, origin, permission)
        });
        if let Some(allow) = allow {
            s.permissions.push((
                profile.to_string(),
                origin.map(str::to_string),
                permission.to_string(),
                allow,
            ));
        }
    });
}

/// The profile's WebView2 name, made on first use.
fn profile_name(s: &mut State, profile: &str) -> String {
    if let Some(name) = s.profiles.get(profile) {
        return name.clone();
    }
    s.next_profile += 1;
    let name = format!("winfer{}", s.next_profile);
    s.profiles.insert(profile.to_string(), name.clone());
    name
}

/// Opens a tab in `profile`, which has cookies and storage of its own, in memory, and says what
/// it's called once it exists.
pub fn open_tab(
    profile: &str,
    url: &str,
    ready: impl FnOnce(Result<Opened, String>) + Send + 'static,
) {
    if STATE.with_borrow(|s| s.profiles.contains_key(profile)) {
        return open_in(profile, url, Box::new(ready));
    }
    let (profile, url) = (profile.to_string(), url.to_string());
    anchor(&profile.clone(), move |done| match done {
        Ok(()) => open_in(&profile, &url, Box::new(ready)),
        Err(e) => ready(Err(e)),
    });
}

/// Starts `profile` with a tab of the engine's own, which no client hears of: WebView2 ends an
/// InPrivate profile, and its DevTools context, with its last tab, and the profile is to last
/// until [`close_profile`]. `then` once it's there.
fn anchor(profile: &str, then: impl FnOnce(Result<(), String>) + Send + 'static) {
    if let Some(bridge) = BRIDGE.get() {
        bridge.hiding();
    }
    open_in(
        profile,
        "about:blank",
        Box::new(move |opened| {
            if let Some(bridge) = BRIDGE.get() {
                bridge.hide(opened.as_ref().ok().map(|o| o.target.as_str()));
            }
            then(opened.map(|_| ()))
        }),
    );
}

fn open_in(profile: &str, url: &str, ready: Ready) {
    let key = STATE.with_borrow_mut(|s| {
        let key = s.key();
        log::debug!("tab {key}: opening {url} in {profile:?}");
        let mut tab = Tab::new(profile);
        tab.ready = Some(ready);
        s.tabs.insert(key, tab);
        key
    });
    let url = url.to_string();
    if let Err(e) = create(key, move |webview| unsafe {
        webview.Navigate(&HSTRING::from(url.as_str()))
    }) {
        fail(key, e);
    }
}

fn fail(key: TabKey, error: String) {
    let tab = STATE.with_borrow_mut(|s| s.tabs.remove(&key));
    if let Some(ready) = tab.and_then(|mut t| t.ready.take()) {
        ready(Err(error));
    }
}

/// Makes tab `key`'s controller; `then` starts its page.
fn create(
    key: TabKey,
    then: impl FnOnce(&ICoreWebView2) -> windows::core::Result<()> + 'static,
) -> Result<(), String> {
    let (environment, name) = STATE
        .with_borrow_mut(|s| {
            let profile = s.tabs.get(&key)?.profile.clone();
            Some((s.environment.clone()?, profile_name(s, &profile)))
        })
        .ok_or("the browser isn't running")?;
    let environment: ICoreWebView2Environment10 =
        environment.cast().map_err(|e| e.message().to_string())?;
    let mut then = Some(then);
    let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
        move |hr, composition| {
            let made = hr.and_then(|_| {
                composition.ok_or_else(|| {
                    windows::core::Error::from_hresult(windows::Win32::Foundation::E_POINTER)
                })
            });
            match made {
                Ok(composition) => {
                    if let Err(e) = adopt(key, composition, then.take()) {
                        fail(
                            key,
                            format!("couldn't create a browser tab: {}", e.message()),
                        );
                    }
                }
                Err(e) => fail(
                    key,
                    format!("couldn't create a browser tab: {}", e.message()),
                ),
            }
            Ok(())
        },
    ));
    // SAFETY: plain WebView2 calls on its thread; the handler runs on it too.
    unsafe {
        let options = environment
            .CreateCoreWebView2ControllerOptions()
            .map_err(|e| e.message().to_string())?;
        options
            .SetProfileName(&HSTRING::from(name.as_str()))
            .map_err(|e| e.message().to_string())?;
        options
            .SetIsInPrivateModeEnabled(true)
            .map_err(|e| e.message().to_string())?;
        environment
            .CreateCoreWebView2CompositionControllerWithOptions(pump::window(), &options, &handler)
            .map_err(|e| e.message().to_string())?;
    }
    Ok(())
}

/// A tab's controller is there: wires its events up and starts its page.
fn adopt(
    key: TabKey,
    composition: ICoreWebView2CompositionController,
    then: Option<impl FnOnce(&ICoreWebView2) -> windows::core::Result<()>>,
) -> windows::core::Result<()> {
    let controller: ICoreWebView2Controller = composition.cast()?;
    // SAFETY: plain WebView2 calls on its thread.
    let webview = unsafe { controller.CoreWebView2()? };
    if STATE.with_borrow(|s| !s.tabs.contains_key(&key)) {
        // Closed meanwhile.
        let _ = unsafe { controller.Close() };
        return Ok(());
    }
    park(&controller, &composition);
    let mut token = 0i64;
    // SAFETY: plain WebView2 calls on its thread; each handler holds only the tab's key.
    unsafe {
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetAreDefaultContextMenusEnabled(true);
            let _ = settings.SetIsStatusBarEnabled(false);
            let _ = settings.SetAreDevToolsEnabled(true);
        }
        controller.add_GotFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                STATE.with_borrow_mut(|s| s.tabs.get_mut(&key).map(|t| t.focused = true));
                // Windows hands the page the keyboard as the window is activated, though the
                // app may have it elsewhere (the find bar, say): unless it was clicked, or the
                // app wants it there, it goes back.
                let shown_in = STATE.with_borrow(|s| s.tabs.get(&key).and_then(|t| t.shown_in));
                let Some(layer) = shown_in.and_then(|h| layer::find(h as *mut c_void)) else {
                    return Ok(());
                };
                let welcome = {
                    let s = layer.state.borrow();
                    s.keys || s.pressed.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(1))
                };
                if !welcome {
                    let host = shown_in.unwrap_or_default();
                    pump::on_main(move || focus_host(host as *mut c_void));
                    return Ok(());
                }
                if let Some(target) = target_of(key) {
                    emit(Event::Focused { target });
                }
                Ok(())
            })),
            &mut token,
        )?;
        controller.add_LostFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                STATE.with_borrow_mut(|s| s.tabs.get_mut(&key).map(|t| t.focused = false));
                Ok(())
            })),
            &mut token,
        )?;
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                offer_shortcut(key, args)
            })),
            &mut token,
        )?;
        composition.add_CursorChanged(
            &CursorChangedEventHandler::create(Box::new(move |composition, _| {
                let mut id = 0u32;
                if let Some(c) = composition {
                    let _ = c.SystemCursorId(&mut id);
                }
                let changed = STATE.with_borrow_mut(|s| {
                    s.tabs
                        .get_mut(&key)
                        .filter(|t| t.cursor != id)
                        .map(|t| t.cursor = id)
                        .is_some()
                });
                if changed && let Some(target) = target_of(key) {
                    emit(Event::Cursor { target });
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |webview, _| {
                titled(key, webview)
            })),
            &mut token,
        )?;
        webview.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |webview, _| titled(key, webview))),
            &mut token,
        )?;
        webview.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| popup(key, args))),
            &mut token,
        )?;
        webview.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                pump::on_main(move || close_key(key));
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                permission(key, args)
            })),
            &mut token,
        )?;
        if let Ok(webview) = webview.cast::<ICoreWebView2_4>() {
            webview.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| download(key, args))),
                &mut token,
            )?;
        }
        if let Ok(webview) = webview.cast::<ICoreWebView2_11>() {
            webview.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |webview, args| {
                    context_menu(key, webview, args)
                })),
                &mut token,
            )?;
        }
    }
    STATE.with_borrow_mut(|s| {
        if let Some(tab) = s.tabs.get_mut(&key) {
            tab.controller = Some(controller.clone());
            tab.composition = Some(composition.clone());
            tab.webview = Some(webview.clone());
        }
    });
    if let Some(then) = then {
        then(&webview)?;
    }
    send(
        &webview,
        "Target.getTargetInfo",
        &serde_json::json!({}),
        move |answer| identified(key, answer),
    );
    Ok(())
}

/// The tab's DevTools target is known.
fn identified(key: TabKey, answer: Result<serde_json::Value, String>) {
    let opened = answer.ok().and_then(|v| {
        let info = &v["targetInfo"];
        Some(Opened {
            target: info["targetId"].as_str()?.to_string(),
            context: info["browserContextId"].as_str()?.to_string(),
        })
    });
    log::debug!("tab {key}: {opened:?}");
    let told = STATE.with_borrow_mut(|s| {
        let tab = s.tabs.get_mut(&key)?;
        tab.opened = opened.clone();
        let (ready, popup, profile) = (tab.ready.take(), tab.popup, tab.profile.clone());
        if let (Some(bridge), Some(opened)) = (BRIDGE.get(), &opened) {
            bridge.opened(&profile, &opened.context);
            if let Some((url, title)) = &tab.title {
                bridge.titled(opened, url, title);
            }
        }
        let opener =
            popup.and_then(|p| s.tabs.get(&p.0)?.opened.as_ref().map(|o| o.target.clone()));
        Some((ready, popup.map(|p| (opener.unwrap_or_default(), p.1))))
    });
    let Some((ready, popup)) = told else { return };
    if let Some(ready) = ready {
        ready(
            opened
                .clone()
                .ok_or_else(|| "the tab has no DevTools target".into()),
        );
    }
    if let (Some((opener, foreground)), Some(opened)) = (popup, opened) {
        emit(Event::Popup {
            opened,
            opener,
            foreground,
        });
    }
}

fn titled(key: TabKey, webview: Option<ICoreWebView2>) -> windows::core::Result<()> {
    let Some(webview) = webview else {
        return Ok(());
    };
    // SAFETY: plain getters.
    let (url, title) = unsafe {
        (
            take_string(|p| webview.Source(p)),
            take_string(|p| webview.DocumentTitle(p)),
        )
    };
    STATE.with_borrow_mut(|s| {
        let Some(tab) = s.tabs.get_mut(&key) else {
            return;
        };
        if let (Some(bridge), Some(opened)) = (BRIDGE.get(), &tab.opened) {
            bridge.titled(opened, &url, &title);
        }
        tab.title = Some((url, title));
    });
    Ok(())
}

/// A page's new window becomes a tab of the same workspace; it keeps its `opener`.
fn popup(
    opener: TabKey,
    args: Option<ICoreWebView2NewWindowRequestedEventArgs>,
) -> windows::core::Result<()> {
    let Some(args) = args else { return Ok(()) };
    let Some(profile) = STATE.with_borrow(|s| s.tabs.get(&opener).map(|t| t.profile.clone()))
    else {
        return Ok(());
    };
    // SAFETY: plain WebView2 calls on its thread.
    let deferral = unsafe { args.GetDeferral()? };
    let key = STATE.with_borrow_mut(|s| {
        let key = s.key();
        let mut tab = Tab::new(&profile);
        tab.popup = Some((opener, true));
        s.tabs.insert(key, tab);
        key
    });
    let (given, finished) = (args.clone(), deferral.clone());
    let made = create(key, move |webview| unsafe {
        let set = given.SetNewWindow(webview);
        let _ = finished.Complete();
        set
    });
    if let Err(e) = made {
        log::warn!("a page's new window didn't open: {e}");
        fail(key, e);
        // SAFETY: plain WebView2 calls.
        unsafe {
            let _ = args.SetHandled(true);
            let _ = deferral.Complete();
        }
    }
    Ok(())
}

/// Nothing asks the user: a page that wasn't let is told no.
fn permission(
    key: TabKey,
    args: Option<ICoreWebView2PermissionRequestedEventArgs>,
) -> windows::core::Result<()> {
    let Some(args) = args else { return Ok(()) };
    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
    // SAFETY: plain getters.
    unsafe { args.PermissionKind(&mut kind)? };
    let origin = origin_of(&unsafe { take_string(|p| args.Uri(p)) });
    let allowed = permission_name(kind).and_then(|name| {
        STATE.with_borrow(|s| {
            let profile = &s.tabs.get(&key)?.profile;
            let rule = |o: Option<&str>| {
                s.permissions
                    .iter()
                    .find(|(p, at, n, _)| p == profile && at.as_deref() == o && n == name)
                    .map(|r| r.3)
            };
            rule(Some(&origin)).or_else(|| rule(None))
        })
    });
    let state = if allowed == Some(true) {
        COREWEBVIEW2_PERMISSION_STATE_ALLOW
    } else {
        COREWEBVIEW2_PERMISSION_STATE_DENY
    };
    // SAFETY: plain setter.
    unsafe { args.SetState(state)? };
    Ok(())
}

/// Shaped like Chromium's own download ids.
pub(crate) fn guid() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let random = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    let (a, b) = (random(), random());
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xffff,
        b >> 48,
        b & 0xffff_ffff_ffff
    )
}

/// A download goes where the bridge says, under its id, without WebView2's own download list.
fn download(
    key: TabKey,
    args: Option<ICoreWebView2DownloadStartingEventArgs>,
) -> windows::core::Result<()> {
    let Some(args) = args else { return Ok(()) };
    // SAFETY: plain WebView2 calls on its thread.
    unsafe {
        let operation = args.DownloadOperation()?;
        let Some((profile, target)) = STATE.with_borrow(|s| {
            s.tabs.get(&key).map(|t| {
                (
                    t.profile.clone(),
                    t.opened
                        .as_ref()
                        .map(|o| o.target.clone())
                        .unwrap_or_default(),
                )
            })
        }) else {
            return args.SetCancel(true);
        };
        let suggested = take_string(|p| args.ResultFilePath(p));
        let mut total = 0i64;
        let _ = operation.TotalBytesToReceive(&mut total);
        let info = Download {
            profile: profile.clone(),
            target,
            guid: guid(),
            url: take_string(|p| operation.Uri(p)),
            name: std::path::Path::new(&suggested)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            received: 0,
            total: total.max(0),
            state: DownloadState::Began,
        };
        tell(&info);
        let _ = args.SetHandled(true);
        let Some(dir) = BRIDGE.get().and_then(|b| b.download_dir(&profile)) else {
            tell(&Download {
                state: DownloadState::Canceled,
                ..info
            });
            return args.SetCancel(true);
        };
        args.SetResultFilePath(&HSTRING::from(dir.join(&info.guid).as_os_str()))?;
        let guid = info.guid.clone();
        let mut token = 0i64;
        operation.add_BytesReceivedChanged(
            &BytesReceivedChangedEventHandler::create(Box::new({
                let guid = guid.clone();
                move |_, _| {
                    progressed(&guid);
                    Ok(())
                }
            })),
            &mut token,
        )?;
        operation.add_StateChanged(
            &StateChangedEventHandler::create(Box::new(move |_, _| {
                progressed(&guid);
                Ok(())
            })),
            &mut token,
        )?;
        STATE.with_borrow_mut(|s| s.downloads.push(Running { info, operation }));
    }
    Ok(())
}

fn progressed(guid: &str) {
    let info = STATE.with_borrow_mut(|s| {
        let at = s.downloads.iter().position(|d| d.info.guid == guid)?;
        let running = &mut s.downloads[at];
        // SAFETY: plain getters.
        let (received, total, state) = unsafe {
            let (mut received, mut total, mut state) =
                (0i64, 0i64, COREWEBVIEW2_DOWNLOAD_STATE::default());
            let _ = running.operation.BytesReceived(&mut received);
            let _ = running.operation.TotalBytesToReceive(&mut total);
            let _ = running.operation.State(&mut state);
            (received, total, state)
        };
        running.info.received = received;
        running.info.total = total.max(0);
        running.info.state = match state {
            COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => DownloadState::Completed,
            COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => DownloadState::Canceled,
            _ => DownloadState::Running,
        };
        let info = running.info.clone();
        if info.state != DownloadState::Running {
            s.downloads.remove(at);
        }
        Some(info)
    });
    if let Some(info) = info {
        tell(&info);
    }
}

fn cancel_download(guid: &str) {
    let operation = STATE.with_borrow(|s| {
        s.downloads
            .iter()
            .find(|d| d.info.guid == guid)
            .map(|d| d.operation.clone())
    });
    if let Some(operation) = operation {
        // SAFETY: plain WebView2 call.
        let _ = unsafe { operation.Cancel() };
    }
}

/// The app's entries above WebView2's own, which stay for a text field (undo, cut, spelling); for
/// the rest they are its own idea of a browser's (print, save as).
fn context_menu(
    key: TabKey,
    webview: Option<ICoreWebView2>,
    args: Option<ICoreWebView2ContextMenuRequestedEventArgs>,
) -> windows::core::Result<()> {
    let (Some(webview), Some(args), Some(host)) = (webview, args, HOST.get()) else {
        return Ok(());
    };
    let environment = STATE
        .with_borrow(|s| s.environment.clone())
        .and_then(|e| e.cast::<ICoreWebView2Environment9>().ok());
    let Some(environment) = environment else {
        return Ok(());
    };
    let scale = STATE
        .with_borrow(|s| s.tabs.get(&key).and_then(|t| t.shown_in))
        .and_then(|h| layer::find(h as *mut c_void))
        .map_or(1.0, |l| l.state.borrow().scale);
    // SAFETY: plain WebView2 calls on its thread.
    unsafe {
        let target = args.ContextMenuTarget()?;
        let mut at = POINT::default();
        let _ = args.Location(&mut at);
        let mut kind = COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND::default();
        let _ = target.Kind(&mut kind);
        let some = |text: String| (!text.is_empty()).then_some(text);
        let menu = MenuAt {
            x: (at.x as f64 / scale).round() as i32,
            y: (at.y as f64 / scale).round() as i32,
            link: flag(|b| target.HasLinkUri(b))
                .then(|| take_string(|p| target.LinkUri(p)))
                .and_then(some),
            image: (kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE
                && flag(|b| target.HasSourceUri(b)))
            .then(|| take_string(|p| target.SourceUri(p)))
            .and_then(some),
            selection: flag(|b| target.HasSelection(b))
                .then(|| take_string(|p| target.SelectionText(p)))
                .and_then(some),
            editable: flag(|b| target.IsEditable(b)),
            can_go_back: flag(|b| webview.CanGoBack(b)),
            can_go_forward: flag(|b| webview.CanGoForward(b)),
        };
        let items = args.MenuItems()?;
        if !menu.editable {
            let mut count = 0u32;
            let _ = items.Count(&mut count);
            for _ in 0..count {
                items.RemoveValueAtIndex(0)?;
            }
        }
        for (index, entry) in host.menu(&menu).into_iter().enumerate() {
            let item = match entry {
                MenuEntry::Separator => environment.CreateContextMenuItem(
                    &HSTRING::new(),
                    None,
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR,
                )?,
                MenuEntry::Item {
                    command,
                    label,
                    enabled,
                } => {
                    let item = environment.CreateContextMenuItem(
                        &HSTRING::from(label.as_str()),
                        None,
                        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                    )?;
                    item.SetIsEnabled(enabled)?;
                    let mut token = 0i64;
                    item.add_CustomItemSelected(
                        &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                            if let Some(target) = target_of(key) {
                                let at = STATE.with_borrow(|s| s.menu.clone());
                                // Out of WebView2's menu first.
                                pump::on_main(move || {
                                    emit(Event::Menu {
                                        target,
                                        command,
                                        at,
                                    })
                                });
                            }
                            Ok(())
                        })),
                        &mut token,
                    )?;
                    item
                }
            };
            items.InsertValueAtIndex(index as u32, &item)?;
        }
        STATE.with_borrow_mut(|s| s.menu = menu);
    }
    Ok(())
}

/// A key pressed in a page with Ctrl or Alt held, or a function key, for [`on_shortcut`]: the
/// app has the first look, as it would have had in its own view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    /// GPUI's name of the key: "l", "f5", "left", "=".
    pub key: String,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Windows key.
    pub platform: bool,
}

type Shortcuts = Rc<dyn Fn(*mut c_void, &Shortcut) -> bool>;

thread_local! {
    static SHORTCUTS: RefCell<Option<Shortcuts>> = RefCell::default();
}

/// Asks `used` about each shortcut pressed in a page shown in layer `host`; the page gets the key
/// only if it says no. On the main thread.
pub fn on_shortcut(used: impl Fn(*mut c_void, &Shortcut) -> bool + 'static) {
    SHORTCUTS.set(Some(Rc::new(used)));
}

/// With the page focused, gives the app the first look at a shortcut (a key with Ctrl or Alt, or
/// a function key): the page gets it only if the app didn't use it.
fn offer_shortcut(
    key: TabKey,
    args: Option<ICoreWebView2AcceleratorKeyPressedEventArgs>,
) -> windows::core::Result<()> {
    let Some(args) = args else { return Ok(()) };
    let Some(host) = STATE.with_borrow(|s| s.tabs.get(&key).and_then(|t| t.shown_in)) else {
        return Ok(());
    };
    let Some(used) = SHORTCUTS.with_borrow(|s| s.clone()) else {
        return Ok(());
    };
    // SAFETY: plain WebView2 and Win32 calls on the window's thread.
    unsafe {
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        args.KeyEventKind(&mut kind)?;
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }
        let mut vk = 0u32;
        args.VirtualKey(&mut vk)?;
        let held = |key: VIRTUAL_KEY| GetKeyState(key.0 as i32) < 0;
        let function = (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&vk);
        let (control, alt) = (held(VK_CONTROL), held(VK_MENU));
        // Ctrl+Alt is AltGr on many layouts: typing, not a shortcut.
        if !(control ^ alt || function) {
            return Ok(());
        }
        let Some(name) = key_name(vk) else {
            return Ok(());
        };
        let shortcut = Shortcut {
            key: name,
            control,
            alt,
            shift: held(VK_SHIFT),
            platform: held(VK_LWIN) || held(VK_RWIN),
        };
        let taken = used(host as *mut c_void, &shortcut);
        log::debug!("shortcut {shortcut:?}: the app's {taken}");
        if taken {
            args.SetHandled(true)?;
        }
    }
    Ok(())
}

/// GPUI's name of a key, as its Windows platform names it; None for a modifier.
fn key_name(vk: u32) -> Option<String> {
    let named = match VIRTUAL_KEY(vk as u16) {
        VK_SPACE => "space",
        VK_BACK => "backspace",
        VK_RETURN => "enter",
        VK_TAB => "tab",
        VK_UP => "up",
        VK_DOWN => "down",
        VK_RIGHT => "right",
        VK_LEFT => "left",
        VK_HOME => "home",
        VK_END => "end",
        VK_PRIOR => "pageup",
        VK_NEXT => "pagedown",
        VK_ESCAPE => "escape",
        VK_INSERT => "insert",
        VK_DELETE => "delete",
        VK_SHIFT | VK_CONTROL | VK_MENU | VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL
        | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN | VK_CAPITAL => return None,
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.into());
    }
    if (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&vk) {
        return Some(format!("f{}", vk - VK_F1.0 as u32 + 1));
    }
    // Letters, digits and punctuation: the character the key types unshifted.
    // SAFETY: a plain query.
    let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0xffff;
    char::from_u32(c)
        .filter(|c| !c.is_control())
        .map(|c| c.to_lowercase().to_string())
}

/// Puts a tab where nobody sees it, still drawing.
fn park(controller: &ICoreWebView2Controller, composition: &ICoreWebView2CompositionController) {
    let visual = STATE.with_borrow(|s| s.park.as_ref().map(|p| p.1.clone()));
    // SAFETY: plain WebView2 calls on its thread.
    unsafe {
        let _ = controller.SetParentWindow(pump::window());
        if let Some(visual) = visual {
            let _ = composition.SetRootVisualTarget(&visual);
        }
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: PARKED.0,
            bottom: PARKED.1,
        });
        let _ = controller.SetIsVisible(true);
    }
    if let Some(device) = STATE.with_borrow(|s| s.park.as_ref().map(|p| p.0.clone())) {
        let _ = unsafe { device.Commit() };
    }
}

/// Parks tab `key` if the layer `host` (gone now) showed it.
pub(crate) fn park_key(key: TabKey, host: usize) {
    let parts = STATE.with_borrow_mut(|s| {
        let tab = s.tabs.get_mut(&key).filter(|t| t.shown_in == Some(host))?;
        tab.shown_in = None;
        Some((tab.controller.clone()?, tab.composition.clone()?))
    });
    if let Some((controller, composition)) = parts {
        park(&controller, &composition);
    }
}

/// A PNG of the page layer `host` shows, as it looks now; None when it shows none or the capture
/// fails. Main thread; `done` runs on it later.
pub fn still(host: *mut c_void, done: impl FnOnce(Option<Vec<u8>>) + 'static) {
    let webview = layer::find(host)
        .and_then(|l| l.state.borrow().tab)
        .and_then(|key| STATE.with_borrow(|s| s.tabs.get(&key)?.webview.clone()));
    // SAFETY: a stream of our own.
    let (Some(webview), Some(stream)) = (webview, unsafe { SHCreateMemStream(None) }) else {
        return done(None);
    };
    let done = Rc::new(RefCell::new(Some(done)));
    let answer = done.clone();
    let read = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
        let png = hr.ok().and_then(|_| read_all(&read));
        if let Some(done) = answer.borrow_mut().take() {
            done(png);
        }
        Ok(())
    }));
    // SAFETY: a plain WebView2 call on its thread.
    let asked = unsafe {
        webview.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
    };
    if asked.is_err()
        && let Some(done) = done.borrow_mut().take()
    {
        done(None);
    }
}

fn read_all(stream: &IStream) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    // SAFETY: reads into a buffer of ours, as long as it says.
    unsafe {
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        loop {
            let mut read = 0u32;
            stream
                .Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut read))
                .ok()
                .ok()?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
    }
    (!bytes.is_empty()).then_some(bytes)
}

/// Gives a tab its place in the window of `layer`. The page draws at its visual's origin all the
/// same; this is where WebView2 puts its own popups (menus, a select's options) and the tab's unseen
/// window, which goes off the screen while the layer's window isn't there to be above it
/// ([`pump::AWAY`]).
fn set_bounds(controller: &ICoreWebView2Controller, layer: &layer::Layer) {
    let (width, height) = layer.page_size();
    // SAFETY: plain calls on the thread of the window and of WebView2.
    unsafe {
        let gone = IsIconic(layer.hwnd).as_bool() || !IsWindowVisible(layer.hwnd).as_bool();
        let (left, top) = if gone { (pump::AWAY, pump::AWAY) } else { layer.page_origin() };
        let _ = controller.SetBounds(RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        });
    }
}

/// The window of layer `host` moved, or was minimized, restored, shown or hidden: the tab it shows
/// goes along, which WebView2 doesn't see to by itself. Main thread, not from inside GPUI.
pub(crate) fn follow(host: *mut c_void) {
    let Some(layer) = layer::find(host) else { return };
    let Some(key) = layer.state.borrow().tab else { return };
    let Some(controller) = STATE.with_borrow(|s| s.tabs.get(&key)?.controller.clone()) else { return };
    set_bounds(&controller, &layer);
    // SAFETY: a plain WebView2 call on its thread.
    let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
}

/// Puts a tab into the window of layer `host` at `frame`, or parks it.
pub fn place(target: &str, at: Option<(*mut c_void, Frame)>) {
    let Some((key, controller, composition, before)) = STATE.with_borrow(|s| {
        let (key, tab) = s.find(target)?;
        Some((
            key,
            tab.controller.clone()?,
            tab.composition.clone()?,
            tab.shown_in,
        ))
    }) else {
        return;
    };
    let Some((host, frame)) = at else {
        STATE.with_borrow_mut(|s| s.tabs.get_mut(&key).map(|t| t.shown_in = None));
        if let Some(layer) = before.and_then(|h| layer::find(h as *mut c_void)) {
            layer.set_tab(None);
        }
        return park(&controller, &composition);
    };
    let Some(layer) = layer::find(host) else {
        return;
    };
    // Another tab that was there goes.
    let other = STATE.with_borrow(|s| {
        s.shown_in(host as usize)
            .filter(|(k, _)| *k != key)
            .and_then(|(k, _)| Some(k))
    });
    if let Some(other) = other {
        park_key(other, host as usize);
    }
    if let Some(gone) = before
        .filter(|h| *h != host as usize)
        .and_then(|h| layer::find(h as *mut c_void))
    {
        gone.set_tab(None);
    }
    layer.set_frame(frame);
    layer.set_tab(Some(key));
    let (scale, backdrop) = {
        let s = layer.state.borrow();
        (s.scale, s.backdrop)
    };
    // SAFETY: plain WebView2 calls on its thread.
    unsafe {
        if before != Some(host as usize) {
            let _ = controller.SetParentWindow(layer.hwnd);
            let _ = composition.SetRootVisualTarget(&layer.page);
        }
        if let Ok(c) = controller.cast::<ICoreWebView2Controller3>() {
            let _ = c.SetShouldDetectMonitorScaleChanges(false);
            let _ = c.SetRasterizationScale(scale);
        }
        if let Ok(c) = controller.cast::<ICoreWebView2Controller2>() {
            let [r, g, b] = backdrop.map(|c| (c * 255.0).round() as u8);
            let _ = c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: r,
                G: g,
                B: b,
            });
        }
        set_bounds(&controller, &layer);
        let _ = controller.SetIsVisible(true);
    }
    layer.commit();
    STATE.with_borrow_mut(|s| {
        s.tabs
            .get_mut(&key)
            .map(|t| t.shown_in = Some(host as usize))
    });
}

/// Colours what shows of the page before it draws.
pub fn set_backdrop(host: *mut c_void, color: [f64; 3]) {
    let Some(layer) = layer::find(host) else {
        return;
    };
    layer.state.borrow_mut().backdrop = color;
    let controller = STATE.with_borrow(|s| {
        s.shown_in(host as usize)
            .and_then(|(_, t)| t.controller.clone())
    });
    if let Some(c) = controller.and_then(|c| c.cast::<ICoreWebView2Controller2>().ok()) {
        let [r, g, b] = color.map(|c| (c * 255.0).round() as u8);
        // SAFETY: plain setter.
        let _ = unsafe {
            c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: r,
                G: g,
                B: b,
            })
        };
    }
}

/// Whether something of GPUI's is over the page under the mouse: then the page doesn't get it.
pub fn set_covered(host: *mut c_void, covered: bool) {
    if let Some(layer) = layer::find(host) {
        layer.state.borrow_mut().covered = covered;
    }
}

pub fn page_has_focus(host: *mut c_void) -> bool {
    let Some(layer) = layer::find(host) else {
        return false;
    };
    // The window takes the keyboard back as it's activated, without the page hearing of it: the
    // keyboard is the page's only while in its own window, inside this one.
    // SAFETY: plain Win32 queries.
    let inside = unsafe {
        let focus = GetFocus();
        !focus.is_invalid() && focus != layer.hwnd && IsChild(layer.hwnd, focus).as_bool()
    };
    inside && STATE.with_borrow(|s| s.shown_in(host as usize).is_some_and(|(_, t)| t.focused))
}

/// Whether another web view in the window has the keyboard: a plugin's page or an HTML file's,
/// which wry puts in child windows of their own.
pub fn other_has_focus(host: *mut c_void) -> bool {
    let Some(layer) = layer::find(host) else {
        return false;
    };
    // SAFETY: plain Win32 queries; a window that is gone has no parent, which ends the walk.
    unsafe {
        let mut at = GetFocus();
        while !at.is_invalid() && at != layer.hwnd {
            let mut name = [0u16; 32];
            let len = GetClassNameW(at, &mut name).max(0) as usize;
            if String::from_utf16_lossy(&name[..len]) == "WRY_WEBVIEW" {
                return IsChild(layer.hwnd, at).as_bool();
            }
            at = GetAncestor(at, GA_PARENT);
        }
    }
    false
}

/// Whether the app wants the keyboard in the page shown in layer `host`: if not, the page
/// can have it only by a click.
pub fn wants_keys(host: *mut c_void, on: bool) {
    if let Some(layer) = layer::find(host) {
        layer.state.borrow_mut().keys = on;
    }
}

/// Gives the window's GPUI view the keyboard back.
pub fn focus_host(host: *mut c_void) {
    if let Some(layer) = layer::find(host) {
        // SAFETY: the window is alive while its layer is.
        let _ = unsafe { SetFocus(Some(layer.hwnd)) };
    }
}

/// Gives the page the keyboard, or takes it.
pub fn focus(target: &str, on: bool) {
    let Some((controller, shown_in)) = STATE.with_borrow(|s| {
        s.find(target)
            .and_then(|(_, t)| Some((t.controller.clone()?, t.shown_in)))
    }) else {
        return;
    };
    if on {
        // SAFETY: plain WebView2 call.
        let _ = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
    } else if let Some(host) = shown_in {
        focus_host(host as *mut c_void);
    }
}

/// The mouse cursor the page shown in layer `host` wants: a system cursor's id (`IDC_*`).
pub fn cursor(host: *mut c_void) -> Option<u32> {
    STATE.with_borrow(|s| s.shown_in(host as usize).map(|(_, t)| t.cursor))
}

/// A mouse button, for [`pointer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// What the mouse did, for [`pointer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Move,
    Down {
        button: Button,
        clicks: usize,
    },
    Up {
        button: Button,
    },
    Leave,
    /// In lines (as many as the system scrolls a notch), or pixels.
    Wheel {
        x: f64,
        y: f64,
        lines: bool,
    },
}

/// The mouse over the window of layer `host`, at `x`, `y` in GPUI's pixels from the window's top
/// left. True when it went to the page.
pub fn pointer(
    host: *mut c_void,
    what: Pointer,
    x: f64,
    y: f64,
    shift: bool,
    control: bool,
) -> bool {
    let Some(layer) = layer::find(host) else {
        return false;
    };
    let Some((composition, target)) = STATE.with_borrow(|s| {
        s.shown_in(host as usize)
            .and_then(|(_, t)| Some((t.composition.clone()?, t.opened.as_ref()?.target.clone())))
    }) else {
        return false;
    };
    let bit = |b: Button| match b {
        Button::Left => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_LEFT_BUTTON.0,
        Button::Right => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_RIGHT_BUTTON.0,
        Button::Middle => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_MIDDLE_BUTTON.0,
    } as u32;
    let (covered, buttons) = {
        let s = layer.state.borrow();
        (s.covered, s.buttons)
    };
    // A press that began on the page keeps the mouse there until it ends. Otherwise the mouse is
    // GPUI's: the page hears it left.
    // The page lets go only of what it was pressed with.
    if let Pointer::Up { button } = what
        && buttons & bit(button) == 0
    {
        return false;
    }
    let left = covered && buttons == 0 && what != Pointer::Leave;
    if left && !layer.state.borrow().hovered {
        return false;
    }
    let what = if left { Pointer::Leave } else { what };
    let mut buttons = buttons;
    let kind = match what {
        Pointer::Move => COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
        Pointer::Leave => COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
        Pointer::Down { button, clicks } => {
            buttons |= bit(button);
            match (button, clicks) {
                (Button::Left, 2) => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK,
                (Button::Left, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN,
                (Button::Right, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN,
                (Button::Middle, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN,
            }
        }
        Pointer::Up { button } => {
            buttons &= !bit(button);
            match button {
                Button::Left => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP,
                Button::Right => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP,
                Button::Middle => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP,
            }
        }
        Pointer::Wheel { .. } => COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
    };
    {
        let mut s = layer.state.borrow_mut();
        s.buttons = buttons;
        s.hovered = what != Pointer::Leave;
        if matches!(what, Pointer::Down { .. }) {
            s.pressed = Some(std::time::Instant::now());
        }
    }
    let mut keys = buttons;
    if shift {
        keys |= COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_SHIFT.0 as u32;
    }
    if control {
        keys |= COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_CONTROL.0 as u32;
    }
    let keys = COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(keys as _);
    // A press gives the page the keyboard, out of GPUI's dispatch: the window hears of it.
    if let Pointer::Down { .. } = what {
        pump::on_main(move || focus(&target, true));
    }
    let (px, py) = layer.to_page(x, y);
    let at = POINT { x: px, y: py };
    // SAFETY: plain WebView2 calls on its thread.
    unsafe {
        if let Pointer::Wheel {
            x: dx,
            y: dy,
            lines,
        } = what
        {
            // WebView2 takes a wheel's own units: 120 a notch, which scrolls the system's lines.
            let per_notch = if lines {
                wheel_lines()
            } else {
                wheel_lines() * 16.0
            };
            let units = |d: f64| (d / per_notch * 120.0).round() as i32;
            if dy != 0.0 {
                let _ = composition.SendMouseInput(
                    COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
                    keys,
                    units(dy) as u32,
                    at,
                );
            }
            if dx != 0.0 {
                let _ = composition.SendMouseInput(
                    COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL,
                    keys,
                    (-units(dx)) as u32,
                    at,
                );
            }
        } else {
            let _ = composition.SendMouseInput(kind, keys, 0, at);
        }
    }
    !left
}

/// How many lines a notch of the wheel scrolls.
fn wheel_lines() -> f64 {
    let mut lines = 3u32;
    // SAFETY: a plain query into a local.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some(&mut lines as *mut u32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if lines == 0 || lines > 100 {
        3.0
    } else {
        lines as f64
    }
}

/// Closes a profile's tabs and forgets it; its InPrivate data is gone with its last tab.
pub fn close_profile(name: &str) {
    let keys: Vec<_> = STATE.with_borrow_mut(|s| {
        s.permissions.retain(|(p, ..)| p != name);
        s.profiles.remove(name);
        s.tabs
            .iter()
            .filter(|(_, t)| t.profile == name)
            .map(|(k, _)| *k)
            .collect()
    });
    for key in keys {
        close_key(key);
    }
}

/// Without asking a page that has unsaved changes.
pub fn close(target: &str) {
    if let Some(key) = STATE.with_borrow(|s| s.find(target).map(|(k, _)| k)) {
        close_key(key);
    }
}

fn close_key(key: TabKey) {
    let Some(mut tab) = STATE.with_borrow_mut(|s| s.tabs.remove(&key)) else {
        return;
    };
    log::debug!("tab {key}: closing {:?}", tab.opened);
    if let Some(layer) = tab.shown_in.and_then(|h| layer::find(h as *mut c_void)) {
        layer.set_tab(None);
    }
    if let Some(controller) = tab.controller.take() {
        // SAFETY: plain WebView2 call.
        let _ = unsafe { controller.Close() };
    }
    if let Some(ready) = tab.ready.take() {
        ready(Err("the tab closed before it opened".into()));
    }
    if let Some(opened) = tab.opened.take() {
        if let Some(bridge) = BRIDGE.get() {
            bridge.closed(&opened.target);
        }
        emit(Event::Closed {
            target: opened.target,
        });
    }
}

fn webview_of(target: &str) -> Option<ICoreWebView2> {
    STATE.with_borrow(|s| s.find(target).and_then(|(_, t)| t.webview.clone()))
}

/// `query` again moves on to the next match (or the one before).
pub fn find(target: &str, query: &str, forward: bool, again: bool) {
    let Some((key, webview, finding)) = STATE.with_borrow(|s| {
        s.find(target)
            .and_then(|(k, t)| Some((k, t.webview.clone()?, t.finding.clone())))
    }) else {
        return;
    };
    // SAFETY: plain WebView2 calls on its thread.
    unsafe {
        if let Some((words, finder)) = finding.filter(|(words, _)| again && words == query) {
            let _ = words;
            let _ = if forward {
                finder.FindNext()
            } else {
                finder.FindPrevious()
            };
            return;
        }
        let (Ok(webview), Some(environment)) = (
            webview.cast::<ICoreWebView2_28>(),
            STATE
                .with_borrow(|s| s.environment.clone())
                .and_then(|e| e.cast::<ICoreWebView2Environment15>().ok()),
        ) else {
            return log::warn!("this WebView2 can't find in page");
        };
        let Ok(finder) = webview.Find() else { return };
        let Ok(options) = environment.CreateFindOptions() else {
            return;
        };
        let _ = options.SetFindTerm(&HSTRING::from(query));
        let _ = options.SetSuppressDefaultFindDialog(true);
        let _ = options.SetShouldHighlightAllMatches(true);
        let fresh = STATE.with_borrow_mut(|s| {
            let tab = s.tabs.get_mut(&key)?;
            let fresh = tab.finding.is_none();
            tab.finding = Some((query.to_string(), finder.clone()));
            Some(fresh)
        });
        if fresh == Some(true) {
            let mut token = 0i64;
            let found = move |finder: Option<ICoreWebView2Find>| {
                let Some(finder) = finder else { return Ok(()) };
                let (mut count, mut index) = (0i32, -1i32);
                let _ = finder.MatchCount(&mut count);
                let _ = finder.ActiveMatchIndex(&mut index);
                if let Some(target) = target_of(key) {
                    emit(Event::Found {
                        target,
                        count,
                        index,
                    });
                }
                Ok(())
            };
            let _ = finder.add_MatchCountChanged(
                &FindMatchCountChangedEventHandler::create(Box::new(move |f, _| found(f))),
                &mut token,
            );
            let _ = finder.add_ActiveMatchIndexChanged(
                &FindActiveMatchIndexChangedEventHandler::create(Box::new(move |f, _| found(f))),
                &mut token,
            );
        }
        let backwards = finder.clone();
        let _ = finder.Start(
            &options,
            &FindStartCompletedHandler::create(Box::new(move |_| {
                if !forward {
                    let _ = backwards.FindPrevious();
                }
                Ok(())
            })),
        );
    }
}

pub fn stop_finding(target: &str) {
    let finder = STATE.with_borrow(|s| {
        s.find(target)
            .and_then(|(_, t)| t.finding.as_ref().map(|f| f.1.clone()))
    });
    if let Some(finder) = finder {
        // SAFETY: plain WebView2 call.
        let _ = unsafe { finder.Stop() };
    }
}

pub fn set_zoom(target: &str, factor: f64) {
    let controller = STATE.with_borrow_mut(|s| {
        let key = s.find(target)?.0;
        let tab = s.tabs.get_mut(&key)?;
        tab.zoom = factor;
        tab.controller.clone()
    });
    if let Some(controller) = controller {
        // SAFETY: plain setter.
        let _ = unsafe { controller.SetZoomFactor(factor) };
    }
}

/// The developer tools, in a window of their own. WebView2 opens them on no element in particular.
pub fn show_dev_tools(target: &str, _at: Option<(i32, i32)>) {
    if let Some(webview) = webview_of(target) {
        // SAFETY: plain WebView2 call.
        let _ = unsafe { webview.OpenDevToolsWindow() };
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
    let Some(webview) = webview_of(target) else {
        return;
    };
    let name = match command {
        Edit::Undo => "undo",
        Edit::Redo => "redo",
        Edit::Cut => "cut",
        Edit::Copy => "copy",
        Edit::Paste => "paste",
        Edit::SelectAll => "selectAll",
    };
    // Chromium's own editing commands, as a key press that carries one.
    send(
        &webview,
        "Input.dispatchKeyEvent",
        &serde_json::json!({ "type": "rawKeyDown", "commands": [name] }),
        |answer| {
            if let Err(e) = answer {
                log::warn!("an editing command failed: {e}");
            }
        },
    );
    send(
        &webview,
        "Input.dispatchKeyEvent",
        &serde_json::json!({ "type": "keyUp" }),
        |_| {},
    );
}

/// Closes every tab and WebView2 itself, if it runs.
pub fn stop() {
    if !pump::is_running() {
        return;
    }
    let keys: Vec<_> = STATE.with_borrow(|s| s.tabs.keys().copied().collect());
    for key in keys {
        close_key(key);
    }
    // Lets the browser process hear of it.
    for _ in 0..20 {
        pump::turn();
    }
    pump::set_running(false);
    let left = STATE.with_borrow_mut(std::mem::take);
    drop(left);
    for layer in layer::all() {
        layer.set_tab(None);
    }
}
