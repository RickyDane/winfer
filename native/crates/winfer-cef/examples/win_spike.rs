//! Windows spike: a WebView2 page on a gpui-fast native surface, under a GPUI menu.
//! `win_spike <data dir> <url> [KEY=VALUE…]`; the pairs become environment variables (SPIKE_*), and
//! what happens, panics included, goes to <data dir>\spike.log.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    spike::main();
}

#[cfg(windows)]
mod spike {
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::{Cell, RefCell};
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::rc::Rc;
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::*;
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::core::{HSTRING, IUnknown, Interface, PCWSTR};

    static LOG: std::sync::OnceLock<std::sync::Mutex<std::fs::File>> = std::sync::OnceLock::new();

    fn log(line: impl AsRef<str>) {
        if let Some(f) = LOG.get() {
            let mut f = f.lock().unwrap();
            let _ = writeln!(
                f,
                "{:?} {}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis(),
                line.as_ref()
            );
            let _ = f.flush();
        }
    }

    #[derive(Default)]
    struct Web {
        controller: Option<ICoreWebView2Controller>,
        composition: Option<ICoreWebView2CompositionController>,
        /// Where the surface is, in window pixels (logical), and the scale.
        origin: Cell<Point<Pixels>>,
        scale: Cell<f32>,
        size: Cell<(i32, i32)>,
        buttons: Cell<u32>,
        frames: Cell<u32>,
    }

    struct Spike {
        web: Rc<RefCell<Web>>,
        surface: Option<WindowCompositionSurface>,
        menu: bool,
        under: bool,
        started: bool,
        content: Option<CompositionSurfaceId>,
        data: PathBuf,
        url: String,
    }

    fn hwnd(window: &Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
            _ => None,
        }
    }

    fn keys(buttons: u32, modifiers: &Modifiers) -> COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS {
        let mut k = buttons;
        if modifiers.shift {
            k |= COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_SHIFT.0 as u32;
        }
        if modifiers.control {
            k |= COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_CONTROL.0 as u32;
        }
        COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(k as _)
    }

    fn button_bits(b: MouseButton) -> u32 {
        (match b {
            MouseButton::Left => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_LEFT_BUTTON,
            MouseButton::Right => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_RIGHT_BUTTON,
            MouseButton::Middle => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_MIDDLE_BUTTON,
            _ => COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_NONE,
        })
        .0 as u32
    }

    /// GPUI's input over the page, to the page.
    fn forward(web: &Web, input: &PlatformInput) -> DispatchEventResult {
        let Some(cc) = web.composition.clone() else {
            return DispatchEventResult::default();
        };
        let at = |p: Point<Pixels>| {
            let o = web.origin.get();
            let s = web.scale.get();
            POINT {
                x: ((p.x - o.x).as_f32() * s).round() as i32,
                y: ((p.y - o.y).as_f32() * s).round() as i32,
            }
        };
        let send = |kind: COREWEBVIEW2_MOUSE_EVENT_KIND,
                    k: COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS,
                    data: u32,
                    p: POINT| {
            if let Err(e) = unsafe { cc.SendMouseInput(kind, k, data, p) } {
                log(format!("SendMouseInput {kind:?} failed: {e}"));
            }
        };
        match input {
            PlatformInput::MouseMove(e) => send(
                COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
                keys(web.buttons.get(), &e.modifiers),
                0,
                at(e.position),
            ),
            PlatformInput::MouseDown(e) => {
                web.buttons.set(web.buttons.get() | button_bits(e.button));
                let kind = match (e.button, e.click_count) {
                    (MouseButton::Left, 2) => {
                        COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK
                    }
                    (MouseButton::Left, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN,
                    (MouseButton::Right, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN,
                    (MouseButton::Middle, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN,
                    _ => return DispatchEventResult::default(),
                };
                if let Some(c) = &web.controller {
                    _ = unsafe { c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
                }
                log(format!("down {:?} at {:?}", e.button, at(e.position)));
                send(
                    kind,
                    keys(web.buttons.get(), &e.modifiers),
                    0,
                    at(e.position),
                );
            }
            PlatformInput::MouseUp(e) => {
                web.buttons.set(web.buttons.get() & !button_bits(e.button));
                let kind = match e.button {
                    MouseButton::Left => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP,
                    MouseButton::Right => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP,
                    MouseButton::Middle => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP,
                    _ => return DispatchEventResult::default(),
                };
                send(
                    kind,
                    keys(web.buttons.get(), &e.modifiers),
                    0,
                    at(e.position),
                );
            }
            PlatformInput::MouseExited(e) => send(
                COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
                keys(0, &e.modifiers),
                0,
                at(e.position),
            ),
            PlatformInput::Scroll(e) => {
                let (dx, dy) = match e.delta {
                    ScrollDelta::Lines(d) => (d.x * 120.0, d.y * 120.0),
                    ScrollDelta::Pixels(d) => {
                        (d.x.as_f32() * 120.0 / 48.0, d.y.as_f32() * 120.0 / 48.0)
                    }
                };
                log(format!("scroll {dx} {dy}"));
                if dy != 0.0 {
                    send(
                        COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
                        keys(web.buttons.get(), &e.modifiers),
                        dy.round() as i32 as u32,
                        at(e.position),
                    );
                }
                if dx != 0.0 {
                    send(
                        COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL,
                        keys(web.buttons.get(), &e.modifiers),
                        (-dx).round() as i32 as u32,
                        at(e.position),
                    );
                }
            }
            _ => return DispatchEventResult::default(),
        }
        DispatchEventResult {
            propagate: false,
            default_prevented: true,
        }
    }

    fn probe(visual: &IUnknown, w: u32, h: u32) -> windows::core::Result<()> {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
        use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*, Dxgi::*};
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
            let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
            let factory: IDXGIFactory2 = dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForComposition(&dev, &desc, None)?;
            let texture: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut view = None;
            dev.CreateRenderTargetView(&texture, None, Some(&mut view))?;
            ctx.ClearRenderTargetView(view.as_ref().unwrap(), &[0.8, 0.2, 0.2, 1.0]);
            chain.Present(0, DXGI_PRESENT(0)).ok()?;
            visual.cast::<IDCompositionVisual>()?.SetContent(&chain)?;
            std::mem::forget(chain);
        }
        Ok(())
    }

    thread_local!(static OWN: RefCell<Option<windows::Win32::Graphics::DirectComposition::IDCompositionDevice>> = const { RefCell::new(None) });

    fn own_visual(hwnd: HWND) -> windows::core::Result<IUnknown> {
        use windows::Win32::Graphics::DirectComposition::*;
        unsafe {
            let mode = std::env::var("SPIKE_OWN").unwrap_or_default();
            let device: IDCompositionDevice = if mode.contains("dxgi") {
                use windows::Win32::Foundation::HMODULE;
                use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::*};
                let mut dev = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    None,
                )?;
                DCompositionCreateDevice(&dev.unwrap().cast::<IDXGIDevice>()?)?
            } else {
                DCompositionCreateDevice2(None)?
            };
            let target = device.CreateTargetForHwnd(hwnd, !mode.contains("below"))?;
            let root = device.CreateVisual()?;
            root.SetOffsetX2(268.0)?;
            root.SetOffsetY2(8.0)?;
            target.SetRoot(&root)?;
            device.Commit()?;
            let unknown: IUnknown = if mode.contains("clip") {
                let child = device.CreateVisual()?;
                let clip = device.CreateRectangleClip()?;
                clip.SetRight2(824.0)?;
                clip.SetBottom2(704.0)?;
                child.SetClip(&clip)?;
                root.SetOffsetX2(0.0)?;
                root.SetOffsetY2(0.0)?;
                child.SetOffsetX2(268.0)?;
                child.SetOffsetY2(8.0)?;
                root.AddVisual(&child, true, None)?;
                device.Commit()?;
                let u = child.cast()?;
                std::mem::forget((child, clip));
                u
            } else {
                root.cast()?
            };
            OWN.with(|o| *o.borrow_mut() = Some(device.clone()));
            std::mem::forget((device, target, root));
            Ok(unknown)
        }
    }

    /// A visual on a DirectComposition device of our own, placed in GPUI's tree as an external surface.
    struct Own {
        device: windows::Win32::Graphics::DirectComposition::IDCompositionDevice,
        visual: windows::Win32::Graphics::DirectComposition::IDCompositionVisual,
        clip: windows::Win32::Graphics::DirectComposition::IDCompositionRectangleClip,
        bounds: Cell<Bounds<DevicePixels>>,
        parent: Cell<Point<DevicePixels>>,
    }

    impl Own {
        fn new() -> windows::core::Result<Self> {
            use windows::Win32::Graphics::DirectComposition::*;
            unsafe {
                let device: IDCompositionDevice = DCompositionCreateDevice2(None)?;
                let visual = device.CreateVisual()?;
                let clip = device.CreateRectangleClip()?;
                visual.SetClip(&clip)?;
                OWN.with(|o| *o.borrow_mut() = Some(device.clone()));
                Ok(Self {
                    device,
                    visual,
                    clip,
                    bounds: Cell::default(),
                    parent: Cell::default(),
                })
            }
        }
        fn place(&self) -> anyhow::Result<()> {
            let (b, p) = (self.bounds.get(), self.parent.get());
            unsafe {
                self.visual.SetOffsetX2((b.origin.x - p.x).0 as f32)?;
                self.visual.SetOffsetY2((b.origin.y - p.y).0 as f32)?;
                self.clip.SetRight2(b.size.width.0 as f32)?;
                self.clip.SetBottom2(b.size.height.0 as f32)?;
                self.device.Commit()?;
            }
            Ok(())
        }
    }

    impl PlatformSurfaceAttachment for Own {
        fn set_bounds(&self, bounds: Bounds<DevicePixels>) -> anyhow::Result<()> {
            self.bounds.set(bounds);
            self.place()
        }
        fn bounds(&self) -> Bounds<DevicePixels> {
            self.bounds.get()
        }
        fn set_parent_origin(&self, origin: Point<DevicePixels>) -> anyhow::Result<()> {
            self.parent.set(origin);
            self.place()
        }
        fn set_visible(&self, visible: bool) -> anyhow::Result<()> {
            use windows::Win32::Graphics::DirectComposition::IDCompositionVisual3;
            unsafe {
                self.visual
                    .cast::<IDCompositionVisual3>()?
                    .SetOpacity2(if visible { 1.0 } else { 0.0 })?;
                self.device.Commit()?;
            }
            Ok(())
        }
        fn input_forwarding(&self) -> bool {
            true
        }
        fn platform_handle(&self) -> anyhow::Result<Box<dyn std::any::Any>> {
            Ok(Box::new(self.visual.cast::<IUnknown>()?))
        }
    }

    /// Paints its child on another GPUI composition surface.
    struct OnSurface {
        surface: Option<CompositionSurfaceId>,
        child: AnyElement,
    }

    impl Element for OnSurface {
        type RequestLayoutState = ();
        type PrepaintState = ();
        fn id(&self) -> Option<ElementId> {
            None
        }
        fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
            None
        }
        fn request_layout(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (LayoutId, ()) {
            (self.child.request_layout(window, cx), ())
        }
        fn prepaint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            window: &mut Window,
            cx: &mut App,
        ) {
            match self.surface {
                Some(s) => {
                    _ = window.with_composition_surface(s, |w| _ = self.child.prepaint(w, cx))
                }
                None => _ = self.child.prepaint(window, cx),
            }
        }
        fn paint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            _: &mut (),
            window: &mut Window,
            cx: &mut App,
        ) {
            match self.surface {
                Some(s) => _ = window.with_composition_surface(s, |w| self.child.paint(w, cx)),
                None => self.child.paint(window, cx),
            }
        }
    }

    impl Spike {
        fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            self.started = true;
            let composition = match window.enable_window_composition() {
                Ok(c) => c,
                Err(e) => return log(format!("enable_window_composition: {e:#}")),
            };
            let surface = if std::env::var_os("SPIKE_EXT").is_some() {
                Own::new()
                    .map_err(anyhow::Error::from)
                    .and_then(|own| composition.create_external_gpu_surface(Rc::new(own)))
            } else {
                composition.create_native_surface()
            };
            let surface = match surface {
                Ok(s) => s,
                Err(e) => return log(format!("create_native_surface: {e:#}")),
            };
            let web = self.web.clone();
            if let Err(e) =
                composition.on_input(surface.id(), move |input| forward(&web.borrow(), input))
            {
                log(format!("on_input: {e:#}"));
            }
            let visual: IUnknown = *surface
                .platform_surface()
                .unwrap()
                .platform_handle()
                .unwrap()
                .downcast::<IUnknown>()
                .unwrap();
            if std::env::var_os("SPIKE_PROBE").is_some() {
                log(format!("probe: {:?}", probe(&visual, 400, 300)));
            }
            let rebind = self.web.clone();
            _ = surface
                .platform_surface()
                .unwrap()
                .set_compositor_recreated_callback(std::rc::Rc::new(move |handle| {
                    let visual = *handle
                        .downcast::<IUnknown>()
                        .map_err(|_| anyhow::anyhow!("not a visual"))?;
                    log("compositor recreated");
                    if let Some(cc) = &rebind.borrow().composition {
                        unsafe { cc.SetRootVisualTarget(&visual)? };
                    }
                    Ok(())
                }));
            if std::env::var_os("SPIKE_BELOW").is_some() {
                match composition.create_gpui_surface(None) {
                    Ok(content) => {
                        log(format!(
                            "content below overlay: {:?}",
                            composition
                                .place_below(content.id(), composition.overlay_surface())
                                .err()
                        ));
                        self.content = Some(content.id());
                        std::mem::forget(content);
                    }
                    Err(e) => log(format!("content surface: {e:#}")),
                }
            }
            self.surface = Some(surface);
            let Some(hwnd) = hwnd(window) else {
                return log("no hwnd");
            };
            let visual = if std::env::var_os("SPIKE_OWN").is_some() {
                let v = own_visual(hwnd);
                log(format!("own visual: {:?}", v.as_ref().err()));
                v.unwrap_or(visual)
            } else {
                visual
            };
            let (tx, rx) = flume::unbounded::<()>();
            let web = self.web.clone();
            let data = self.data.clone();
            let url = self.url.clone();
            let opened = std::time::Instant::now();
            let made = move |env: ICoreWebView2Environment| -> windows::core::Result<()> {
                log(format!("environment after {:?}", opened.elapsed()));
                let env10: ICoreWebView2Environment10 = env.cast()?;
                for (profile, shown) in [("one", true), ("two", false)] {
                    let opts = unsafe { env10.CreateCoreWebView2ControllerOptions()? };
                    unsafe { opts.SetProfileName(&HSTRING::from(profile))? };
                    let web = web.clone();
                    let tx = tx.clone();
                    let visual = visual.clone();
                    let url = url.clone();
                    if shown && std::env::var_os("SPIKE_WINDOWED").is_some() {
                        let url = url.clone();
                        let h = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                            move |hr, c| {
                                hr?;
                                let c = c.unwrap();
                                log("windowed controller");
                                unsafe {
                                    c.SetBounds(RECT {
                                        left: 300,
                                        top: 20,
                                        right: 1000,
                                        bottom: 600,
                                    })?;
                                    c.SetIsVisible(true)?;
                                    c.CoreWebView2()?.Navigate(&HSTRING::from(url.as_str()))?;
                                }
                                std::mem::forget(c);
                                Ok(())
                            },
                        ));
                        unsafe { env10.CreateCoreWebView2ControllerWithOptions(hwnd, &opts, &h)? };
                        continue;
                    }
                    let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(
                        Box::new(move |hr, cc| {
                            hr?;
                            let cc = cc.unwrap();
                            let controller: ICoreWebView2Controller = cc.cast()?;
                            let webview = unsafe { controller.CoreWebView2()? };
                            log(format!("controller {profile} after {:?}", opened.elapsed()));
                            unsafe {
                                if shown {
                                    cc.SetRootVisualTarget(&visual)?;
                                    log(format!(
                                        "root visual set, size {:?}",
                                        web.borrow().size.get()
                                    ));
                                    let (w, h) = web.borrow().size.get();
                                    controller.SetBounds(RECT {
                                        left: 0,
                                        top: 0,
                                        right: w.max(1),
                                        bottom: h.max(1),
                                    })?;
                                    controller.SetIsVisible(true)?;
                                    let mut token = Default::default();
                                    cc.add_CursorChanged(
                                        &CursorChangedEventHandler::create(Box::new(|cc, _| {
                                            let mut id = 0u32;
                                            unsafe { cc.unwrap().SystemCursorId(&mut id)? };
                                            log(format!("cursor {id}"));
                                            Ok(())
                                        })),
                                        &mut token,
                                    )?;
                                    let mut w = web.borrow_mut();
                                    w.controller = Some(controller.clone());
                                    w.composition = Some(cc.clone());
                                }
                                webview.Navigate(&HSTRING::from(if shown {
                                    url.as_str()
                                } else {
                                    "about:blank"
                                }))?;
                                webview.CallDevToolsProtocolMethod(
                                    &HSTRING::from("Target.getTargetInfo"),
                                    &HSTRING::from("{}"),
                                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                                        move |hr, json| {
                                            log(format!("target info {profile}: {hr:?} {json}"));
                                            Ok(())
                                        },
                                    )),
                                )?;
                            }
                            _ = tx.send(());
                            Ok(())
                        }),
                    );
                    unsafe {
                        env10.CreateCoreWebView2CompositionControllerWithOptions(
                            hwnd, &opts, &handler,
                        )?
                    };
                }
                Ok(())
            };
            let options = CoreWebView2EnvironmentOptions::default();
            unsafe {
                options.set_additional_browser_arguments(format!(
                    "--remote-debugging-port=9333 {}",
                    std::env::var("SPIKE_ARGS").unwrap_or_default()
                ))
            };
            let done =
                CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                    if let Err(e) = hr.and_then(|_| made(env.unwrap())) {
                        log(format!("creating: {e}"));
                    }
                    Ok(())
                }));
            if let Err(e) = unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &HSTRING::from(data.join("webview").as_os_str()),
                    &ICoreWebView2EnvironmentOptions::from(options),
                    &done,
                )
            } {
                log(format!("CreateCoreWebView2EnvironmentWithOptions: {e}"));
            }
            cx.spawn(async move |this, cx| {
                while rx.recv_async().await.is_ok() {
                    _ = this.update(cx, |_, cx| cx.notify());
                }
            })
            .detach();
            cx.spawn(async move |this, cx| {
                for _ in 0..40 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    impl Render for Spike {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if !self.started {
                self.start(window, cx);
            }
            let surface = self.surface.clone();
            let web = self.web.clone();
            let content = self.content;
            let root = div()
                .size_full()
                .flex()
                .when(std::env::var_os("SPIKE_BELOW").is_none(), |d| {
                    d.bg(rgb(0x1e1f22))
                })
                .child(
                    div()
                        .w(px(260.))
                        .bg(rgb(0x1e1f22))
                        .h_full()
                        .p_4()
                        .gap_2()
                        .flex()
                        .flex_col()
                        .text_color(rgb(0xffffff))
                        .child("GPUI sidebar")
                        .child(
                            div()
                                .id("menu")
                                .p_2()
                                .bg(rgb(0x3a3d44))
                                .rounded_md()
                                .child("Toggle menu")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.menu = !this.menu;
                                    log(format!("menu {}", this.menu));
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("under")
                                .p_2()
                                .bg(rgb(0x3a3d44))
                                .rounded_md()
                                .child("Toggle absolute box")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.under = !this.under;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div().flex_1().h_full().p_2().child(
                        canvas(
                            move |bounds, window, _| {
                                let scale = window.scale_factor();
                                let w = web.borrow();
                                w.origin.set(bounds.origin);
                                w.scale.set(scale);
                                let device = bounds
                                    .scale(scale)
                                    .map(|v| DevicePixels(v.as_f32().round() as i32));
                                let size = (device.size.width.0, device.size.height.0);
                                if w.size.replace(size) != size
                                    && let Some(c) = &w.controller
                                {
                                    _ = unsafe {
                                        c.SetBounds(RECT {
                                            left: 0,
                                            top: 0,
                                            right: size.0.max(1),
                                            bottom: size.1.max(1),
                                        })
                                    };
                                }
                                OWN.with(|o| o.borrow().as_ref().map(|d| unsafe { d.Commit() }));
                                if let Some(s) = &surface {
                                    if w.frames.replace(w.frames.get() + 1) % 8 == 0 {
                                        log(format!("prepaint {:?}", device));
                                    }
                                    if let Err(e) =
                                        s.platform_surface().and_then(|p| p.set_bounds(device))
                                    {
                                        log(format!("set_bounds: {e:#}"));
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
                )
                .children(self.under.then(|| {
                    div()
                        .absolute()
                        .left(px(300.))
                        .top(px(300.))
                        .w(px(240.))
                        .h(px(120.))
                        .bg(rgb(0xaa3355))
                        .child("absolute, in the root view")
                }))
                .children(self.menu.then(|| {
                    deferred(
                        anchored().position(point(px(200.), px(60.))).child(
                            div()
                                .id("pop")
                                .w(px(300.))
                                .h(px(220.))
                                .occlude()
                                .rounded_lg()
                                .shadow_lg()
                                .bg(rgb(0x3355aa))
                                .text_color(rgb(0xffffff))
                                .p_4()
                                .child("A deferred menu over the page")
                                .on_click(|_, _, _| log("menu clicked")),
                        ),
                    )
                }));
            OnSurface {
                surface: content,
                child: root.into_any_element(),
            }
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        let data = PathBuf::from(
            args.get(1)
                .cloned()
                .unwrap_or_else(|| "C:\\winfer-spike".into()),
        );
        let url = args
            .get(2)
            .cloned()
            .unwrap_or_else(|| "https://example.com".into());
        std::fs::create_dir_all(&data).unwrap();
        _ = LOG.set(std::sync::Mutex::new(
            std::fs::File::create(data.join("spike.log")).unwrap(),
        ));
        for pair in args.iter().skip(3) {
            if let Some((k, v)) = pair.split_once('=') {
                // SAFETY: nothing else runs yet.
                unsafe { std::env::set_var(k, v) };
            }
        }
        std::panic::set_hook(Box::new(|info| {
            log(format!(
                "panic: {info}\n{}",
                std::backtrace::Backtrace::force_capture()
            ))
        }));
        log(format!("start {:?}", &args[1..]));
        gpui_kit::application().run(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(60.), px(60.)),
                    size: size(px(1100.), px(720.)),
                })),
                window_background: if std::env::var_os("SPIKE_BELOW").is_some() {
                    WindowBackgroundAppearance::Transparent
                } else {
                    WindowBackgroundAppearance::Opaque
                },
                ..Default::default()
            };
            cx.open_window(options, move |_, cx| {
                cx.new(|_| Spike {
                    web: Rc::default(),
                    surface: None,
                    menu: false,
                    under: false,
                    started: false,
                    content: None,
                    data,
                    url,
                })
            })
            .unwrap();
            cx.activate(true);
        });
    }
}
