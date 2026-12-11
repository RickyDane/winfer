//! A GPUI window with a page in it, driven by lines on stdin, to try the engine by hand or from
//! `tests/e2e`. `demo <framework> <helper> <data dir>`; answers and events go to stdout as
//! lines, starting with `ok`, `err` or `event`.
//!
//! open <profile> <url> | show <target> | park <target> | close <target> | focus page|app
//! click <x> <y> [left|right] | move <x> <y> | drag <x> <y> <x2> <y2> | wheel <x> <y> <dy>
//! type <text> | key <code> [cmd,shift,ctrl,alt] [characters] | menu on|off | find <query> | zoom <factor>
//! edit copy|paste|... | radius <n> | size <w> <h> | state | quit

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use gpui_kit::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static HOST_VIEW: AtomicUsize = AtomicUsize::new(0);
    static CLICKS: AtomicUsize = AtomicUsize::new(0);

    fn say(line: String) {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", line.replace('\n', " "));
        let _ = out.flush();
    }

    struct Host;

    impl winfer_cef::Host for Host {
        fn event(&self, event: winfer_cef::Event) {
            say(format!("event {event:?}"));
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

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        gpui_kit::application().run(move |cx| {
            winfer_cef::prepare();
            let data = PathBuf::from(&args[3]);
            std::fs::create_dir_all(&data).unwrap();
            let config = winfer_cef::Config {
                framework: args[1].clone().into(),
                helper: args[2].clone().into(),
                log_file: data.join("cef.log"),
                data_dir: data.join("profiles"),
                switches: ["use-mock-keychain", "disable-component-extensions-with-background-pages", "disable-component-update", "disable-background-networking"].map(|s| (s.into(), None)).into_iter().chain([("disable-features".into(), Some("ApproximateGeolocationPermission".into()))]).collect(),
            };
            let t = std::time::Instant::now();
            let port = winfer_cef::start(config, Arc::new(Host)).unwrap();
            say(format!("event Started {port} {:?}", t.elapsed()));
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
                            let url = rest(2);
                            winfer_cef::on_main(move || {
                                winfer_cef::open_tab(&name, &url, |r| match r {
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
                        "size" => { let s = size(px(number(1) as f32), px(number(2) as f32)); _ = cx.update_window(window.into(), |_, window, _| window.resize(s)); }
                        "focus" if word(1) == "app" => winfer_cef::on_main(|| winfer_cef::focus_host(HOST_VIEW.load(Ordering::Relaxed) as *mut _)),
                        "focus" => { let t = word(1); winfer_cef::on_main(move || winfer_cef::focus(&t, true)) }
                        "find" => { let (t, q) = (word(1), rest(2)); winfer_cef::on_main(move || winfer_cef::find(&t, &q, true, false)) }
                        "findnext" => { let (t, q) = (word(1), rest(2)); winfer_cef::on_main(move || winfer_cef::find(&t, &q, true, true)) }
                        "zoom" => { let (t, f) = (word(1), number(2)); winfer_cef::on_main(move || winfer_cef::set_zoom(&t, f)) }
                        "devtools" => { let t = word(1); winfer_cef::on_main(move || winfer_cef::show_dev_tools(&t, None)) }
                        "closeprofile" => { let p = word(1); winfer_cef::on_main(move || winfer_cef::close_profile(&p)) }
                        "edit" => {
                            use winfer_cef::Edit::*;
                            let (t, c) = (word(1), word(2));
                            let c = match c.as_str() { "undo" => Undo, "redo" => Redo, "cut" => Cut, "copy" => Copy, "paste" => Paste, _ => SelectAll };
                            winfer_cef::on_main(move || winfer_cef::edit(&t, c))
                        }
                        "quit" => {
                            winfer_cef::on_main(|| {
                                winfer_cef::stop();
                                say("ok stopped".into());
                                std::process::exit(0);
                            });
                            continue;
                        }
                        _ => {
                            let line = line.clone();
                            winfer_cef::on_main(move || match winfer_cef::drive::run(HOST_VIEW.load(Ordering::Relaxed) as *mut _, &line) {
                                Some(state) if !state.is_empty() => say(format!("ok {state} clicks={}", CLICKS.load(Ordering::Relaxed))),
                                Some(_) => say("ok".into()),
                                None => say(format!("err unknown {line}")),
                            });
                            continue;
                        }
                    }
                    winfer_cef::on_main(|| say("ok".into()));
                }
            })
            .detach();
        });
    }
}
