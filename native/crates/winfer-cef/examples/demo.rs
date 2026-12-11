//! A GPUI window with a page in it, driven by lines on stdin, to try the engine by hand or from
//! `tests/e2e`. `demo <framework> <helper> <data dir> <port>`; answers and events go to stdout as
//! lines, starting with `ok`, `err` or `event`.
//!
//! open <profile> <url> | show <target> | park <target> | close <target> | focus page|app
//! click <x> <y> [left|right] | move <x> <y> | drag <x> <y> <x2> <y2> | wheel <x> <y> <dy>
//! type <text> | key <code> [cmd,shift,ctrl,alt] [characters] | menu on|off | find <query> | zoom <factor>
//! edit copy|paste|... | radius <n> | size <w> <h> | state | cancel <guid> | refuse on|off | quit

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use gpui_kit::*;
    use objc2_app_kit::{NSApplication, NSCursor, NSEvent, NSEventModifierFlags, NSEventType, NSView};
    use objc2_foundation::{MainThreadMarker, NSPoint, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static HOST_VIEW: AtomicUsize = AtomicUsize::new(0);
    static REFUSE: AtomicBool = AtomicBool::new(false);
    static CLICKS: AtomicUsize = AtomicUsize::new(0);

    fn say(line: String) {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", line.replace('\n', " "));
        let _ = out.flush();
    }

    struct Host(PathBuf);

    impl winfer_cef::Host for Host {
        fn event(&self, event: winfer_cef::Event) {
            say(format!("event {event:?}"));
        }
        fn download_dir(&self, _: &str, _: &str) -> Option<PathBuf> {
            (!REFUSE.load(Ordering::Relaxed)).then(|| self.0.join("downloads"))
        }
        fn menu(&self, at: &winfer_cef::MenuAt) -> Vec<winfer_cef::MenuEntry> {
            say(format!("event Asked {at:?}"));
            vec![winfer_cef::MenuEntry::Item { command: 1, label: "Back".into(), enabled: false }]
        }
    }

    struct Demo {
        target: Option<String>,
        menu: bool,
        radius: f64,
        focus: FocusHandle,
    }

    impl Render for Demo {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (target, radius) = (self.target.clone(), self.radius);
            div()
                .size_full()
                .flex()
                .child(div().w(px(220.)).h_full().bg(rgb(0x202225)).text_color(rgb(0xffffff)).p_4().child("Sidebar"))
                .child(
                    div()
                        .id("page")
                        .flex_1()
                        .h_full()
                        .track_focus(&self.focus)
                        .on_click(|_, _, _| _ = CLICKS.fetch_add(1, Ordering::Relaxed))
                        .on_key_down(|e, _, _| {
                            let k = &e.keystroke;
                            say(format!("event GpuiKey {}{}{}", if k.modifiers.platform { "cmd-" } else { "" }, if k.modifiers.control { "ctrl-" } else { "" }, k.key))
                        })
                        .child(
                            canvas(
                                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                                move |bounds, hitbox, window, _| {
                                    let Some(host) = host_view(window) else { return };
                                    HOST_VIEW.store(host, Ordering::Relaxed);
                                    let Some(target) = target else { return };
                                    let frame = winfer_cef::ViewFrame {
                                        x: bounds.origin.x.as_f32() as f64,
                                        y: bounds.origin.y.as_f32() as f64,
                                        width: bounds.size.width.as_f32() as f64,
                                        height: bounds.size.height.as_f32() as f64,
                                        radius,
                                    };
                                    winfer_cef::on_main(move || winfer_cef::place(&target, Some((host as *mut _, frame))));
                                    let covered = !hitbox.is_hovered(window);
                                    winfer_cef::on_main(move || winfer_cef::set_covered(host as *mut _, covered));
                                    window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, _| {
                                        if phase == DispatchPhase::Capture {
                                            winfer_cef::set_covered(host as *mut _, !hitbox.is_hovered(window));
                                        }
                                    });
                                },
                            )
                            .size_full(),
                        ),
                )
                .children(self.menu.then(|| {
                    div().absolute().left(px(180.)).top(px(40.)).w(px(260.)).h(px(200.)).occlude().rounded_lg().shadow_lg().bg(rgb(0x3355aa)).p_4().child("A menu over the page")
                }))
        }
    }

    fn host_view(window: &Window) -> Option<usize> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return None };
        Some(h.ns_view.as_ptr() as usize)
    }

    fn host() -> &'static NSView {
        // SAFETY: the demo's only window lives as long as the app.
        unsafe { &*(HOST_VIEW.load(Ordering::Relaxed) as *const NSView) }
    }

    /// `x`, `y` from the window's top left, as a person would point.
    fn mouse(kind: NSEventType, x: f64, y: f64, clicks: isize) {
        let window = host().window().unwrap();
        let at = NSPoint::new(x, host().bounds().size.height - y);
        let time = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, at, NSEventModifierFlags::empty(), time, window.windowNumber(), None, 0, clicks, if clicks > 0 { 1.0 } else { 0.0 },
        )
        .unwrap();
        // Moves reach tracking areas' owners, which a synthesized event doesn't look up.
        if kind == NSEventType::MouseMoved {
            host().mouseMoved(&event);
            let hit = window.contentView().unwrap().hitTest(at);
            if let Some(view) = hit.filter(|v| !std::ptr::eq(&**v, host())) {
                view.mouseMoved(&event);
            }
            return;
        }
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).sendEvent(&event);
    }

    fn key(code: u16, flags: NSEventModifierFlags, characters: &str) {
        let window = host().window().unwrap();
        let time = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        let text = NSString::from_str(characters);
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, flags, time, window.windowNumber(), None, &text, &text, false, code,
            )
            .unwrap();
            NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).sendEvent(&event);
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        gpui_kit::application().run(move |cx| {
            winfer_cef::prepare();
            let data = PathBuf::from(&args[3]);
            std::fs::create_dir_all(data.join("downloads")).unwrap();
            let config = winfer_cef::Config {
                framework: args[1].clone().into(),
                helper: args[2].clone().into(),
                log_file: data.join("cef.log"),
                data_dir: data.join("profiles"),
                port: args[4].parse().unwrap(),
                switches: ["use-mock-keychain", "disable-component-extensions-with-background-pages", "disable-component-update", "disable-background-networking"].map(|s| (s.into(), None)).into_iter().chain([("disable-features".into(), Some("ApproximateGeolocationPermission".into()))]).collect(),
            };
            let t = std::time::Instant::now();
            winfer_cef::start(config, Arc::new(Host(data.clone()))).unwrap();
            say(format!("event Started {:?}", t.elapsed()));
            let options = WindowOptions {
                window_background: WindowBackgroundAppearance::Transparent,
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(120.), px(120.)), size: size(px(1100.), px(760.)) })),
                ..Default::default()
            };
            let demo: Rc<RefCell<Option<Entity<Demo>>>> = Rc::default();
            let slot = demo.clone();
            let window = cx
                .open_window(options, move |window, cx| {
                    let view = cx.new(|cx| Demo { target: None, menu: false, radius: 0.0, focus: cx.focus_handle() });
                    view.read(cx).focus.clone().focus(window, cx);
                    *slot.borrow_mut() = Some(view.clone());
                    view
                })
                .unwrap();
            let demo = demo.borrow().clone().unwrap();
            cx.on_app_quit(|_| async {}).detach();
            cx.activate(true);

            let (tx, rx) = flume::unbounded::<String>();
            std::thread::spawn(move || {
                for line in std::io::stdin().lines().map_while(Result::ok) {
                    let _ = tx.send(line);
                }
                let _ = tx.send("quit".into());
            });
            cx.spawn(async move |cx| {
                while let Ok(line) = rx.recv_async().await {
                    let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
                    let number = |i: usize| words.get(i).and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0);
                    let word = |i: usize| words.get(i).cloned().unwrap_or_default();
                    let rest = |n: usize| line.splitn(n + 1, ' ').nth(n).unwrap_or_default().to_string();
                    let change = |cx: &mut AsyncApp, f: Box<dyn FnOnce(&mut Demo)>| {
                        _ = cx.update_window(window.into(), |_, _, cx| demo.update(cx, |d, cx| { f(d); cx.notify(); }));
                    };
                    match word(0).as_str() {
                        "open" => {
                            let name = word(1);
                            let dir = (!name.starts_with("mem")).then(|| data.join("profiles").join(&name));
                            let url = rest(2);
                            winfer_cef::on_main(move || {
                                winfer_cef::open_tab(&winfer_cef::Profile { name, dir }, &url, |r| match r {
                                    Ok(o) => say(format!("ok {} {}", o.target, o.context)),
                                    Err(e) => say(format!("err {e}")),
                                })
                            });
                            continue;
                        }
                        "show" => { let t = word(1); change(cx, Box::new(move |d| d.target = Some(t))) }
                        "park" => {
                            change(cx, Box::new(|d| d.target = None));
                            let t = word(1);
                            winfer_cef::on_main(move || winfer_cef::place(&t, None));
                        }
                        "close" => { let t = word(1); winfer_cef::on_main(move || winfer_cef::close(&t)) }
                        "menu" => { let on = word(1) == "on"; change(cx, Box::new(move |d| d.menu = on)) }
                        "radius" => { let r = number(1); change(cx, Box::new(move |d| d.radius = r)) }
                        "refuse" => REFUSE.store(word(1) == "on", Ordering::Relaxed),
                        "size" => { let s = size(px(number(1) as f32), px(number(2) as f32)); _ = cx.update_window(window.into(), |_, window, _| window.resize(s)); }
                        "focus" if word(1) == "app" => winfer_cef::on_main(|| winfer_cef::focus_host(HOST_VIEW.load(Ordering::Relaxed) as *mut _)),
                        "focus" => { let t = word(1); winfer_cef::on_main(move || winfer_cef::focus(&t, true)) }
                        "find" => { let (t, q) = (word(1), rest(2)); winfer_cef::on_main(move || winfer_cef::find(&t, &q, true, false)) }
                        "findnext" => { let (t, q) = (word(1), rest(2)); winfer_cef::on_main(move || winfer_cef::find(&t, &q, true, true)) }
                        "zoom" => { let (t, f) = (word(1), number(2)); winfer_cef::on_main(move || winfer_cef::set_zoom(&t, f)) }
                        "devtools" => { let t = word(1); winfer_cef::on_main(move || winfer_cef::show_dev_tools(&t, None)) }
                        "cancel" => { let g = word(1); winfer_cef::on_main(move || winfer_cef::cancel_download(&g)) }
                        "permit" => {
                            let (p, o, n, a) = (word(1), word(2), word(3), word(4));
                            winfer_cef::on_main(move || _ = winfer_cef::set_permission(&p, Some(&o).filter(|o| *o != "*").map(|o| o.as_str()), &n, match a.as_str() { "allow" => Some(true), "block" => Some(false), _ => None }));
                        }
                        "closeprofile" => { let p = word(1); winfer_cef::on_main(move || winfer_cef::close_profile(&p)) }
                        "edit" => {
                            use winfer_cef::Edit::*;
                            let (t, c) = (word(1), word(2));
                            let c = match c.as_str() { "undo" => Undo, "redo" => Redo, "cut" => Cut, "copy" => Copy, "paste" => Paste, _ => SelectAll };
                            winfer_cef::on_main(move || winfer_cef::edit(&t, c))
                        }
                        "move" => { let (x, y) = (number(1), number(2)); winfer_cef::on_main(move || mouse(NSEventType::MouseMoved, x, y, 0)) }
                        "click" => {
                            let (x, y, right) = (number(1), number(2), word(3) == "right");
                            let n = number(4).max(1.0) as isize;
                            winfer_cef::on_main(move || {
                                mouse(NSEventType::MouseMoved, x, y, 0);
                                let (down, up) = if right { (NSEventType::RightMouseDown, NSEventType::RightMouseUp) } else { (NSEventType::LeftMouseDown, NSEventType::LeftMouseUp) };
                                for i in 1..=n {
                                    mouse(down, x, y, i);
                                    mouse(up, x, y, i);
                                }
                            });
                        }
                        "drag" => {
                            let (x, y, x2, y2) = (number(1), number(2), number(3), number(4));
                            winfer_cef::on_main(move || {
                                mouse(NSEventType::MouseMoved, x, y, 0);
                                mouse(NSEventType::LeftMouseDown, x, y, 1);
                                for i in 1..=8 {
                                    let f = i as f64 / 8.0;
                                    mouse(NSEventType::LeftMouseDragged, x + (x2 - x) * f, y + (y2 - y) * f, 1);
                                }
                                mouse(NSEventType::LeftMouseUp, x2, y2, 1);
                            });
                        }
                        "type" => {
                            let t = rest(1);
                            winfer_cef::on_main(move || t.chars().for_each(|c| key(0, NSEventModifierFlags::empty(), &c.to_string())));
                        }
                        "key" => {
                            let code = number(1) as u16;
                            let mut flags = NSEventModifierFlags::empty();
                            for f in word(2).split(',') {
                                flags |= match f {
                                    "cmd" => NSEventModifierFlags::Command,
                                    "shift" => NSEventModifierFlags::Shift,
                                    "ctrl" => NSEventModifierFlags::Control,
                                    "alt" => NSEventModifierFlags::Option,
                                    _ => NSEventModifierFlags::empty(),
                                };
                            }
                            let c = match word(3).as_str() {
                                "up" => "\u{f700}".into(), "down" => "\u{f701}".into(), "left" => "\u{f702}".into(), "right" => "\u{f703}".into(),
                                "enter" => "\r".into(), "tab" => "\t".into(), "escape" => "\u{1b}".into(), "backspace" => "\u{7f}".into(),
                                other => other.to_string(),
                            };
                            winfer_cef::on_main(move || key(code, flags, &c));
                        }
                        "state" => winfer_cef::on_main(|| {
                            let window = host().window().unwrap();
                            let responder = window.firstResponder().map(|r| format!("{}", r.class().name().to_string_lossy()));
                            #[allow(deprecated)]
                            let cursor = NSCursor::currentCursor();
                            let cursor = if cursor == NSCursor::pointingHandCursor() { "hand" } else if cursor == NSCursor::IBeamCursor() { "ibeam" } else if cursor == NSCursor::arrowCursor() { "arrow" } else { "other" };
                            let page = winfer_cef::page_has_focus(HOST_VIEW.load(Ordering::Relaxed) as *mut _);
                            say(format!("ok pageFocus={page} responder={} clicks={} cursor={cursor} key={}", responder.unwrap_or_default(), CLICKS.load(Ordering::Relaxed), window.isKeyWindow()));
                        }),
                        "quit" => {
                            winfer_cef::on_main(|| {
                                winfer_cef::stop();
                                say("ok stopped".into());
                                std::process::exit(0);
                            });
                            continue;
                        }
                        other => say(format!("err unknown {other}")),
                    }
                    if word(0) != "state" {
                        winfer_cef::on_main(|| say("ok".into()));
                    }
                }
            })
            .detach();
        });
    }
}
