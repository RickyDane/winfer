//! How long scrolling takes to settle on a slow page, with and without input merging, against
//! the browser panel's own headless Chromium:
//! `CHROME=…/chrome-headless-shell cargo test -p winfer-core --test browser_scroll -- --ignored --nocapture`

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;
use winfer_core::input_queue;

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Browser(Child);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn call(ws: &mut Socket, id: &mut u64, session: Option<&str>, method: &str, params: Value) -> Value {
    *id += 1;
    let mut msg = json!({ "id": *id, "method": method, "params": params });
    if let Some(s) = session {
        msg["sessionId"] = s.into();
    }
    ws.send(Message::text(msg.to_string())).await.unwrap();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(30), ws.next()).await.expect(method).unwrap().unwrap();
        let Ok(text) = next.to_text() else { continue };
        let answer: Value = serde_json::from_str(text).unwrap_or_default();
        if answer["id"] == *id {
            assert!(answer["error"].is_null(), "{method}: {answer}");
            return answer["result"].clone();
        }
    }
}

/// One second of wheel events at 120 Hz, down then (from the middle) up. Returns the number of
/// dispatches, ms from turning around until the page was told, and ms from the last event until
/// nothing was left.
async fn scroll(ws: &mut Socket, id: &mut u64, session: &str, merge: bool) -> (usize, u128, u128) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let producer = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_micros(8333));
        let mut turned = None;
        for i in 0..120 {
            tick.tick().await;
            if i == 60 {
                turned = Some(Instant::now());
            }
            let dy = if i < 60 { 40 } else { -40 };
            let _ = tx.send(json!({ "type": "mouseWheel", "x": 100, "y": 100, "deltaX": 0, "deltaY": dy, "modifiers": 0 }));
        }
        (turned.unwrap(), Instant::now())
    });
    let mut waiting: VecDeque<((), Value)> = VecDeque::new();
    let (mut sent, mut first_up) = (0, None);
    loop {
        if waiting.is_empty() {
            let Some(p) = rx.recv().await else { break };
            input_queue::push(&mut waiting, (), p);
        }
        // Without merging, one event leaves the (unbounded) channel per dispatch.
        while merge {
            let Ok(p) = rx.try_recv() else { break };
            input_queue::push(&mut waiting, (), p);
        }
        let (_, params) = waiting.pop_front().unwrap();
        let up = params["deltaY"].as_f64().unwrap_or(0.0) < 0.0;
        call(ws, id, Some(session), "Input.dispatchMouseEvent", params).await;
        sent += 1;
        if up && first_up.is_none() {
            first_up = Some(Instant::now());
        }
    }
    let done = Instant::now();
    let (turned, last) = producer.await.unwrap();
    (sent, first_up.unwrap().duration_since(turned).as_millis(), done.duration_since(last).as_millis())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs headless Chromium (set CHROME)"]
async fn merged_wheels_settle_quickly() {
    let chrome = std::env::var("CHROME").expect("CHROME: path to chrome-headless-shell");
    let profile = std::env::temp_dir().join(format!("winfer-scroll-{}", std::process::id()));
    let mut child = Command::new(chrome)
        .args(["--headless", "--remote-debugging-port=0", "--no-first-run", "about:blank"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let _browser = Browser(child);
    let mut lines = BufReader::new(stderr).lines();
    let url = lines.find_map(|l| l.unwrap().split_once("listening on ").map(|(_, u)| u.to_string())).unwrap();
    std::thread::spawn(move || lines.for_each(drop));
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut id = 0;
    let target = call(&mut ws, &mut id, None, "Target.createTarget", json!({ "url": "about:blank" })).await["targetId"].clone();
    let session = call(&mut ws, &mut id, None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true })).await["sessionId"].as_str().unwrap().to_string();
    // A tall page whose wheel handler takes 25 ms, as heavy pages do.
    let page = "document.body.style.height='100000px'; addEventListener('wheel', () => { const t = performance.now(); while (performance.now() - t < 25); }, { passive: false }); scrollTo(0, 50000)";
    call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({ "expression": page })).await;
    let mut settled = [0; 2];
    for (i, merge) in [false, true].into_iter().enumerate() {
        let (sent, turn, settle) = scroll(&mut ws, &mut id, &session, merge).await;
        println!("{}: {sent} dispatches for 120 events, reversal reached the page after {turn} ms, settled {settle} ms after the last event", if merge { "merged" } else { "one per event" });
        settled[i] = settle;
    }
    let _ = std::fs::remove_dir_all(profile);
    assert!(settled[1] < 200 && settled[1] < settled[0]);
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats(samples: &[f64]) -> (f64, f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let avg = s.iter().sum::<f64>() / s.len() as f64;
    (avg, percentile(&s, 0.50), percentile(&s, 0.95), *s.last().unwrap())
}

/// End-to-end performance benchmark through `winfer_backend::browser` (`BrowserManager`):
/// measures click-to-frame, input-to-frame, scroll/animation FPS, resize latency, and `<select>`
/// behavior against headless Chromium.
/// `CHROME=…/chrome-headless-shell cargo test -p winfer-core --test browser_scroll measure_browser_pipeline -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs headless Chromium (set CHROME)"]
async fn measure_browser_pipeline() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use tauri::Manager;
    use tauri::ipc::{Channel, InvokeResponseBody};
    use winfer_backend::browser::{self, BrowserManager};

    let chrome = std::env::var("CHROME").expect("CHROME: path to chrome-headless-shell");
    unsafe {
        std::env::set_var("WINFER_CHROME", &chrome);
    }
    let ident = format!("dev.winfer.perf-bench-{}", std::process::id());
    let app = tauri::AppHandle::new(&ident);
    let data_dir = app.path().app_data_dir().unwrap();
    let _ = std::fs::create_dir_all(&data_dir);
    app.manage(BrowserManager::default());
    let manager = app.state::<BrowserManager>();

    struct Cleanup(tauri::AppHandle, std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let app = self.0.clone();
            let dir = self.1.clone();
            let _ = std::thread::spawn(move || {
                app.state::<BrowserManager>().shutdown();
                let _ = std::fs::remove_dir_all(&dir);
            })
            .join();
        }
    }
    let _cleanup = Cleanup(app.clone(), data_dir);

    let ws = "bench-ws".to_string();
    let tabs = browser::browser_open(app.clone(), manager.clone(), ws.clone()).await.unwrap();
    let tab = serde_json::to_value(&tabs).unwrap()[0]["id"].as_str().unwrap().to_string();

    // Rich page with a click target, a <select>, a tall scrollable grid, and toggleable rAF animation.
    let html = r#"<!doctype html><html><head><style>
        body { margin:0; font:14px system-ui; background:#111; color:#eee; }
        #bar { position:fixed; top:0; left:0; right:0; height:60px; background:#224; display:flex; align-items:center; gap:12px; padding:0 16px; z-index:10; }
        #btn { width:140px; height:36px; background:#36c; color:#fff; border:0; border-radius:6px; font-size:15px; }
        #sel { width:160px; height:32px; font-size:14px; }
        #box { width:100px; height:36px; background:#c33; }
        #content { padding-top:70px; }
        .row { height:80px; margin:8px 16px; border-radius:8px; padding:12px;
               background:linear-gradient(90deg,#233,#345); border:1px solid #456; }
    </style></head><body>
    <div id="bar">
        <button id="btn">Click 0</button>
        <select id="sel"><option value="a">Alpha</option><option value="b">Beta</option><option value="c">Gamma</option></select>
        <div id="box"></div>
        <span id="info">0</span>
    </div>
    <div id="content"></div>
    <script>
        const c = document.getElementById('content');
        for (let i = 0; i < 200; i++) {
            const d = document.createElement('div');
            d.className = 'row';
            d.style.background = `linear-gradient(90deg, hsl(${(i*23)%360},45%,25%), hsl(${(i*23+60)%360},45%,20%))`;
            d.textContent = `Row ${i} — Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt.`;
            c.appendChild(d);
        }
        window.__clicks = 0;
        window.__selEvents = [];
        const btn = document.getElementById('btn');
        const box = document.getElementById('box');
        btn.addEventListener('mousedown', () => {
            window.__clicks++;
            btn.textContent = 'Click ' + window.__clicks;
            box.style.background = `hsl(${(window.__clicks * 73) % 360}, 85%, 50%)`;
        });
        const sel = document.getElementById('sel');
        for (const ev of ['mousedown', 'mouseup', 'click', 'focus', 'input', 'change']) {
            sel.addEventListener(ev, () => window.__selEvents.push(ev));
        }
        window.__anim = false;
        window.__busy = false;
        let tick = 0;
        function frame() {
            if (window.__busy) {
                const t = performance.now();
                while (performance.now() - t < 20) {}
            }
            if (window.__anim) {
                tick++;
                box.style.transform = `translateX(${(tick * 7) % 120}px)`;
                box.style.background = `hsl(${(tick * 5) % 360}, 80%, 50%)`;
                document.getElementById('info').textContent = String(tick);
            }
            requestAnimationFrame(frame);
        }
        requestAnimationFrame(frame);
        window.addEventListener('keydown', (e) => {
            if (e.key === 'F9') { window.__anim = !window.__anim; return; }
            if (e.key === 'F7') { window.__busy = !window.__busy; return; }
            if (e.key === 'F8') {
                const info = document.getElementById('info');
                info.textContent = JSON.stringify({ clicks: window.__clicks, sel: sel.value, selEvents: window.__selEvents });
                const r = document.createRange(); r.selectNodeContents(info);
                const s = window.getSelection(); s.removeAllRanges(); s.addRange(r);
                return;
            }
            tick++;
            box.style.background = `hsl(${(tick * 41) % 360}, 90%, 50%)`;
            document.getElementById('info').textContent = 'key:' + e.key + ':' + tick;
        });
    </script></body></html>"#;
    let url = format!("data:text/html;charset=utf-8,{}", urlencoding(html));
    browser::browser_navigate(app.clone(), manager.clone(), ws.clone(), tab.clone(), url).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;

    let attach_id = "bench-attach-1".to_string();
    let (frame_tx, mut frame_rx) = tokio::sync::mpsc::unbounded_channel::<(Instant, usize)>();
    let auto_ack = Arc::new(AtomicBool::new(true));
    let total_frames = Arc::new(AtomicU64::new(0));
    let total_bytes = Arc::new(AtomicU64::new(0));
    let (ack_app, ack_ws, ack_id, ack_flag) = (app.clone(), ws.clone(), attach_id.clone(), auto_ack.clone());
    let (tf, tb) = (total_frames.clone(), total_bytes.clone());
    let channel = Channel::new(move |body| {
        if let InvokeResponseBody::Raw(bytes) = body {
            let now = Instant::now();
            tf.fetch_add(1, Ordering::Relaxed);
            tb.fetch_add(bytes.len() as u64, Ordering::Relaxed);
            let _ = frame_tx.send((now, bytes.len()));
            if ack_flag.load(Ordering::Relaxed) {
                browser::browser_frame_done_sync(&ack_app.state::<BrowserManager>(), &ack_ws, &ack_id);
            }
        }
        Ok(())
    });

    // Attach at 1200x800 @ 2x Retina (realistic macOS panel size), quality 80, uncapped FPS.
    let viewport: browser::Viewport = serde_json::from_value(json!({
        "width": 1200, "height": 800, "deviceScaleFactor": 2.0, "mobile": false
    }))
    .unwrap();
    browser::set_screencast_options(&attach_id, Some(80), 0);
    browser::browser_attach(app.clone(), manager.clone(), ws.clone(), tab.clone(), viewport, attach_id.clone(), channel)
        .await
        .unwrap();
    // Wait for initial frame and drain.
    let _ = tokio::time::timeout(Duration::from_secs(5), frame_rx.recv()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while frame_rx.try_recv().is_ok() {}

    // 1. Click-to-frame latency: WITH select_probe (current behavior) vs WITHOUT select_probe.
    let mut click_with_probe = Vec::new();
    let mut click_direct = Vec::new();
    let mut probe_only = Vec::new();
    for with_probe in [true, false] {
        for _ in 0..10 {
            while frame_rx.try_recv().is_ok() {}
            let t0 = Instant::now();
            if with_probe {
                let tp = Instant::now();
                let _ = browser::browser_select_probe(app.clone(), manager.clone(), ws.clone(), tab.clone(), 80.0, 30.0).await.unwrap();
                probe_only.push(tp.elapsed().as_secs_f64() * 1000.0);
            }
            browser::browser_input(
                app.clone(),
                manager.clone(),
                ws.clone(),
                tab.clone(),
                "Input.dispatchMouseEvent".into(),
                json!({ "type": "mousePressed", "x": 80.0, "y": 30.0, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0 }),
            )
            .await
            .unwrap();
            let (t_frame, _sz) = tokio::time::timeout(Duration::from_secs(3), frame_rx.recv()).await.unwrap().unwrap();
            let ms = t_frame.duration_since(t0).as_secs_f64() * 1000.0;
            if with_probe {
                click_with_probe.push(ms);
            } else {
                click_direct.push(ms);
            }
            browser::browser_input(
                app.clone(),
                manager.clone(),
                ws.clone(),
                tab.clone(),
                "Input.dispatchMouseEvent".into(),
                json!({ "type": "mouseReleased", "x": 80.0, "y": 30.0, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0 }),
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    // Also measure click-to-frame on a busy page (20ms main-thread work per frame, simulating a heavy SPA).
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchKeyEvent".into(),
        json!({ "type": "rawKeyDown", "key": "F7", "code": "F7", "windowsVirtualKeyCode": 118, "modifiers": 0 }),
    )
    .await
    .unwrap();
    let mut busy_click_probe = Vec::new();
    let mut busy_click_direct = Vec::new();
    for with_probe in [true, false] {
        for _ in 0..8 {
            while frame_rx.try_recv().is_ok() {}
            let t0 = Instant::now();
            if with_probe {
                let _ = browser::browser_select_probe(app.clone(), manager.clone(), ws.clone(), tab.clone(), 80.0, 30.0).await.unwrap();
            }
            browser::browser_input(
                app.clone(),
                manager.clone(),
                ws.clone(),
                tab.clone(),
                "Input.dispatchMouseEvent".into(),
                json!({ "type": "mousePressed", "x": 80.0, "y": 30.0, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0 }),
            )
            .await
            .unwrap();
            if let Ok(Some((t_frame, _))) = tokio::time::timeout(Duration::from_secs(3), frame_rx.recv()).await {
                let ms = t_frame.duration_since(t0).as_secs_f64() * 1000.0;
                if with_probe { busy_click_probe.push(ms); } else { busy_click_direct.push(ms); }
            }
            browser::browser_input(
                app.clone(),
                manager.clone(),
                ws.clone(),
                tab.clone(),
                "Input.dispatchMouseEvent".into(),
                json!({ "type": "mouseReleased", "x": 80.0, "y": 30.0, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0 }),
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchKeyEvent".into(),
        json!({ "type": "rawKeyDown", "key": "F7", "code": "F7", "windowsVirtualKeyCode": 118, "modifiers": 0 }),
    )
    .await
    .unwrap();

    // 2. Key-to-frame latency.
    let mut key_to_frame = Vec::new();
    for _ in 0..10 {
        while frame_rx.try_recv().is_ok() {}
        let t0 = Instant::now();
        browser::browser_input(
            app.clone(),
            manager.clone(),
            ws.clone(),
            tab.clone(),
            "Input.dispatchKeyEvent".into(),
            json!({ "type": "keyDown", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 0, "text": "a" }),
        )
        .await
        .unwrap();
        let (t_frame, _) = tokio::time::timeout(Duration::from_secs(3), frame_rx.recv()).await.unwrap().unwrap();
        key_to_frame.push(t_frame.duration_since(t0).as_secs_f64() * 1000.0);
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    // 3. Wheel-to-frame latency (single wheel event -> first visual frame).
    let mut wheel_to_frame = Vec::new();
    for i in 0..10 {
        while frame_rx.try_recv().is_ok() {}
        let dy = if i % 2 == 0 { 120.0 } else { -120.0 };
        let t0 = Instant::now();
        browser::browser_input(
            app.clone(),
            manager.clone(),
            ws.clone(),
            tab.clone(),
            "Input.dispatchMouseEvent".into(),
            json!({ "type": "mouseWheel", "x": 400.0, "y": 400.0, "deltaX": 0.0, "deltaY": dy, "modifiers": 0 }),
        )
        .await
        .unwrap();
        let (t_frame, _) = tokio::time::timeout(Duration::from_secs(3), frame_rx.recv()).await.unwrap().unwrap();
        wheel_to_frame.push(t_frame.duration_since(t0).as_secs_f64() * 1000.0);
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    // 4. Continuous scrolling FPS (1.0s at 60Hz wheel input, coalesced as panel does).
    while frame_rx.try_recv().is_ok() {}
    let scroll_start = Instant::now();
    let (s_app, s_ws, s_tab) = (app.clone(), ws.clone(), tab.clone());
    let scroller = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(16));
        for i in 0..60 {
            tick.tick().await;
            let dy = if i < 30 { 60.0 } else { -60.0 };
            let _ = browser::browser_input(
                s_app.clone(),
                s_app.state::<BrowserManager>(),
                s_ws.clone(),
                s_tab.clone(),
                "Input.dispatchMouseEvent".into(),
                json!({ "type": "mouseWheel", "x": 400.0, "y": 400.0, "deltaX": 0.0, "deltaY": dy, "modifiers": 0 }),
            )
            .await;
        }
    });
    let mut scroll_times = Vec::new();
    let mut scroll_sizes = Vec::new();
    let deadline = scroll_start + Duration::from_millis(1100);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(50), frame_rx.recv()).await {
            Ok(Some((t, sz))) => {
                scroll_times.push(t);
                scroll_sizes.push(sz);
            }
            _ => {}
        }
    }
    let _ = scroller.await;
    let scroll_dur = scroll_start.elapsed().as_secs_f64();
    let scroll_fps = scroll_times.len() as f64 / scroll_dur;
    let scroll_intervals: Vec<f64> = scroll_times.windows(2).map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1000.0).collect();

    // 5. Animation FPS (1.5s rAF animation at 1200x800 @ 2x).
    while frame_rx.try_recv().is_ok() {}
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchKeyEvent".into(),
        json!({ "type": "rawKeyDown", "key": "F9", "code": "F9", "windowsVirtualKeyCode": 120, "modifiers": 0 }),
    )
    .await
    .unwrap();
    let anim_start = Instant::now();
    let mut anim_times = Vec::new();
    let anim_deadline = anim_start + Duration::from_millis(1500);
    while Instant::now() < anim_deadline {
        if let Ok(Some((t, _))) = tokio::time::timeout(Duration::from_millis(50), frame_rx.recv()).await {
            anim_times.push(t);
        }
    }
    let anim_dur = anim_start.elapsed().as_secs_f64();
    let anim_fps = anim_times.len() as f64 / anim_dur;
    let anim_intervals: Vec<f64> = anim_times.windows(2).map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1000.0).collect();
    for (idx, dt) in anim_intervals.iter().enumerate() {
        if *dt > 30.0 {
            let at_ms = anim_times[idx + 1].duration_since(anim_start).as_secs_f64() * 1000.0;
            println!("  [anim spike] frame #{idx} -> #{}: {dt:.1}ms (at t={at_ms:.0}ms)", idx + 1);
        }
    }
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchKeyEvent".into(),
        json!({ "type": "rawKeyDown", "key": "F9", "code": "F9", "windowsVirtualKeyCode": 120, "modifiers": 0 }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    // 6. Resize latency:
    let mut resize_rpc = Vec::new();
    let mut resize_to_frame = Vec::new();
    for (w, h) in [(900, 700), (1100, 750), (800, 600), (1200, 800), (1000, 700)] {
        while frame_rx.try_recv().is_ok() {}
        let vp: browser::Viewport = serde_json::from_value(json!({
            "width": w, "height": h, "deviceScaleFactor": 2.0, "mobile": false
        }))
        .unwrap();
        let t0 = Instant::now();
        browser::browser_resize(app.clone(), manager.clone(), ws.clone(), tab.clone(), vp).await.unwrap();
        let rpc_ms = t0.elapsed().as_secs_f64() * 1000.0;
        resize_rpc.push(rpc_ms);
        match tokio::time::timeout(Duration::from_millis(800), frame_rx.recv()).await {
            Ok(Some((t_frame, sz))) => {
                let f_ms = t_frame.duration_since(t0).as_secs_f64() * 1000.0;
                println!("  [resize {w}x{h}] rpc={rpc_ms:.2}ms frame={f_ms:.2}ms bytes={sz}");
                resize_to_frame.push(f_ms);
            }
            _ => {
                println!("  [resize {w}x{h}] rpc={rpc_ms:.2}ms NO FRAME within 800ms");
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    // Verify screencast is still alive after resize by sending one click.
    while frame_rx.try_recv().is_ok() {}
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchMouseEvent".into(),
        json!({ "type": "mousePressed", "x": 80.0, "y": 30.0, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0 }),
    )
    .await
    .unwrap();
    let post_resize_frame = tokio::time::timeout(Duration::from_millis(500), frame_rx.recv()).await.ok().flatten();
    println!("  [post-resize click frame] arrived={}", post_resize_frame.is_some());

    // 7. Test clicking <select> directly (x=240, y=30) to see if headless Chromium traps subsequent clicks.
    let probe = browser::browser_select_probe(app.clone(), manager.clone(), ws.clone(), tab.clone(), 240.0, 30.0).await.unwrap();
    assert!(probe.is_some(), "expected <select> at (240, 30)");
    // Send real mousePressed + mouseReleased to the <select>, then click #btn and check if #btn still responds!
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchMouseEvent".into(),
        json!({ "type": "mousePressed", "x": 240.0, "y": 30.0, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0 }),
    )
    .await
    .unwrap();
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchMouseEvent".into(),
        json!({ "type": "mouseReleased", "x": 240.0, "y": 30.0, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0 }),
    )
    .await
    .unwrap();
    // Now pick option 2 via select_pick, then click #btn.
    browser::browser_select_pick(app.clone(), manager.clone(), ws.clone(), tab.clone(), Some(2)).await.unwrap();
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchMouseEvent".into(),
        json!({ "type": "mousePressed", "x": 80.0, "y": 30.0, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0 }),
    )
    .await
    .unwrap();
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchMouseEvent".into(),
        json!({ "type": "mouseReleased", "x": 80.0, "y": 30.0, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0 }),
    )
    .await
    .unwrap();
    browser::browser_input(
        app.clone(),
        manager.clone(),
        ws.clone(),
        tab.clone(),
        "Input.dispatchKeyEvent".into(),
        json!({ "type": "rawKeyDown", "key": "F8", "code": "F8", "windowsVirtualKeyCode": 119, "modifiers": 0 }),
    )
    .await
    .unwrap();
    let report = browser::browser_selection(app.clone(), manager.clone(), ws.clone(), tab.clone()).await.unwrap();
    println!("\n=== SELECT DIRECT-CLICK CHECK ===\n{report}");

    browser::browser_detach(manager.clone(), ws.clone(), attach_id).await.unwrap();

    let fmt = |name: &str, v: &[f64]| {
        let (avg, p50, p95, max) = stats(v);
        println!("{name:<34} avg={avg:6.2}ms  p50={p50:6.2}ms  p95={p95:6.2}ms  max={max:6.2}ms  (n={})", v.len());
    };
    println!("\n=== BROWSER PIPELINE METRICS (1200x800 @ 2x, q=80) ===");
    fmt("select_probe RPC only", &probe_only);
    fmt("click-to-frame (WITH probe)", &click_with_probe);
    fmt("click-to-frame (direct)", &click_direct);
    fmt("busy click-to-frame (WITH probe)", &busy_click_probe);
    fmt("busy click-to-frame (direct)", &busy_click_direct);
    fmt("key-to-frame", &key_to_frame);
    fmt("wheel-to-frame (single)", &wheel_to_frame);
    fmt("scroll frame interval", &scroll_intervals);
    let avg_kb = if scroll_sizes.is_empty() { 0.0 } else { scroll_sizes.iter().sum::<usize>() as f64 / scroll_sizes.len() as f64 / 1024.0 };
    println!("{:<34} {:.1} fps  ({} frames in {:.2}s, avg JPEG {:.1} KB)", "scroll FPS", scroll_fps, scroll_times.len(), scroll_dur, avg_kb);
    fmt("animation frame interval", &anim_intervals);
    println!("{:<34} {:.1} fps  ({} frames in {:.2}s)", "animation FPS", anim_fps, anim_times.len(), anim_dur);
    fmt("resize RPC only", &resize_rpc);
    fmt("resize-to-frame", &resize_to_frame);
}

fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Measures:
/// 1) Chromium's smooth-scrolling lag on wheel reversal (default vs `--disable-smooth-scrolling`)
/// 2) Whether `Emulation.setDeviceMetricsOverride` triggers a `Page.screencastFrame` on a static page
///    and how quickly a forced repaint / screenshot frame arrives after resize.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs headless Chromium (set CHROME)"]
async fn diagnose_smooth_scroll_and_resize() {
    let chrome = std::env::var("CHROME").expect("CHROME: path to chrome-headless-shell");
    for disable_smooth in [false, true] {
        let profile = std::env::temp_dir().join(format!("winfer-smooth-{}-{disable_smooth}", std::process::id()));
        let mut cmd = Command::new(&chrome);
        cmd.args(["--headless", "--remote-debugging-port=0", "--no-first-run"])
            .arg(format!("--user-data-dir={}", profile.display()));
        if disable_smooth {
            cmd.args([
                "--disable-smooth-scrolling",
                "--disable-background-timer-throttling",
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
            ]);
        }
        cmd.arg("about:blank").stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let stderr = child.stderr.take().unwrap();
        let _browser = Browser(child);
        let mut lines = BufReader::new(stderr).lines();
        let url = lines.find_map(|l| l.unwrap().split_once("listening on ").map(|(_, u)| u.to_string())).unwrap();
        std::thread::spawn(move || lines.for_each(drop));
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let mut id = 0;
        let target = call(&mut ws, &mut id, None, "Target.createTarget", json!({ "url": "about:blank" })).await["targetId"].clone();
        let session = call(&mut ws, &mut id, None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true })).await["sessionId"].as_str().unwrap().to_string();
        call(&mut ws, &mut id, Some(&session), "Emulation.setDeviceMetricsOverride", json!({ "width": 1200, "height": 800, "deviceScaleFactor": 2, "mobile": false })).await;
        // Tall page recording scrollY over time on every rAF.
        let page = r#"
            document.body.style.height = '100000px';
            document.body.style.background = 'repeating-linear-gradient(180deg,#222 0 40px,#334 40px 80px)';
            scrollTo(0, 50000);
            window.__samples = [];
            function loop() {
                window.__samples.push([performance.now(), window.scrollY]);
                requestAnimationFrame(loop);
            }
            requestAnimationFrame(loop);
        "#;
        call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({ "expression": page })).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Send a burst of downward wheels (200ms), then immediately reverse upward!
        for _ in 0..8 {
            call(&mut ws, &mut id, Some(&session), "Input.dispatchMouseEvent", json!({
                "type": "mouseWheel", "x": 400, "y": 400, "deltaX": 0, "deltaY": 150, "modifiers": 0
            })).await;
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        let turn_js = call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({
            "expression": "[performance.now(), window.scrollY]", "returnByValue": true
        })).await;
        let turn_t = turn_js["result"]["value"][0].as_f64().unwrap();
        let turn_y = turn_js["result"]["value"][1].as_f64().unwrap();

        // Reverse direction immediately!
        for _ in 0..8 {
            call(&mut ws, &mut id, Some(&session), "Input.dispatchMouseEvent", json!({
                "type": "mouseWheel", "x": 400, "y": 400, "deltaX": 0, "deltaY": -150, "modifiers": 0
            })).await;
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;

        let samples = call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({
            "expression": "window.__samples", "returnByValue": true
        })).await;
        let arr = samples["result"]["value"].as_array().unwrap();
        let mut max_y = turn_y;
        let mut max_t = turn_t;
        let mut first_up_t = None;
        let mut prev_y = turn_y;
        for s in arr {
            let t = s[0].as_f64().unwrap();
            let y = s[1].as_f64().unwrap();
            if t >= turn_t {
                if y > max_y {
                    max_y = y;
                    max_t = t;
                }
                if y < prev_y - 1.0 && first_up_t.is_none() {
                    first_up_t = Some(t);
                }
                prev_y = y;
            }
        }
        let overshoot_px = max_y - turn_y;
        let overshoot_ms = max_t - turn_t;
        let reversal_ms = first_up_t.map_or(-1.0, |t| t - turn_t);
        println!(
            "smooth_disabled={disable_smooth:<5}: overshoot={overshoot_px:6.1}px over {overshoot_ms:5.1}ms, first upward scrollY after {reversal_ms:5.1}ms (turn_y={turn_y:.0} -> max_y={max_y:.0})"
        );
        let _ = std::fs::remove_dir_all(profile);
    }

    // Check resize -> screencastFrame behavior directly on headless Chromium.
    let profile = std::env::temp_dir().join(format!("winfer-resize-diag-{}", std::process::id()));
    let mut child = Command::new(&chrome)
        .args(["--headless", "--remote-debugging-port=0", "--no-first-run", "about:blank"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let _browser = Browser(child);
    let mut lines = BufReader::new(stderr).lines();
    let url = lines.find_map(|l| l.unwrap().split_once("listening on ").map(|(_, u)| u.to_string())).unwrap();
    std::thread::spawn(move || lines.for_each(drop));
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut id = 0;
    let target = call(&mut ws, &mut id, None, "Target.createTarget", json!({ "url": "about:blank" })).await["targetId"].clone();
    let session = call(&mut ws, &mut id, None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true })).await["sessionId"].as_str().unwrap().to_string();
    call(&mut ws, &mut id, Some(&session), "Emulation.setDeviceMetricsOverride", json!({ "width": 1200, "height": 800, "deviceScaleFactor": 2, "mobile": false })).await;
    call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({
        "expression": "document.body.style.cssText='margin:0;height:100vh;background:linear-gradient(135deg,#234,#843)'; document.body.innerHTML='<div style=\"padding:40px;color:#fff;font:32px sans-serif\">Resize test</div>'"
    })).await;
    call(&mut ws, &mut id, Some(&session), "Page.startScreencast", json!({ "format": "jpeg", "quality": 80, "everyNthFrame": 1 })).await;
    // Wait for first frame and ack it.
    async fn wait_frame(ws: &mut Socket, id: &mut u64, session: &str) -> Option<(Option<f64>, Option<f64>)> {
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline {
            if let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_millis(100), ws.next()).await {
                if let Ok(text) = msg.to_text() {
                    let v: Value = serde_json::from_str(text).unwrap_or_default();
                    if v["method"] == "Page.screencastFrame" {
                        let sid = v["params"]["sessionId"].clone();
                        let w = v["params"]["metadata"]["deviceWidth"].as_f64();
                        let h = v["params"]["metadata"]["deviceHeight"].as_f64();
                        *id += 1;
                        let ack = json!({ "id": *id, "method": "Page.screencastFrameAck", "params": { "sessionId": sid }, "sessionId": session });
                        ws.send(Message::text(ack.to_string())).await.unwrap();
                        return Some((w, h));
                    }
                }
            }
        }
        None
    }
    let f0 = wait_frame(&mut ws, &mut id, &session).await;
    println!("initial frame: {f0:?}");
    let t0 = Instant::now();
    call(&mut ws, &mut id, Some(&session), "Emulation.setDeviceMetricsOverride", json!({ "width": 900, "height": 600, "deviceScaleFactor": 2, "mobile": false })).await;
    let f1 = wait_frame(&mut ws, &mut id, &session).await;
    println!("after setDeviceMetricsOverride(900x600): {f1:?} in {:.1}ms", t0.elapsed().as_secs_f64() * 1000.0);
    let win = call(&mut ws, &mut id, None, "Browser.getWindowForTarget", json!({ "targetId": target })).await;
    let t1 = Instant::now();
    call(&mut ws, &mut id, Some(&session), "Emulation.setDeviceMetricsOverride", json!({ "width": 1100, "height": 700, "deviceScaleFactor": 2, "mobile": false })).await;
    let _ = call(&mut ws, &mut id, None, "Browser.setContentsSize", json!({ "windowId": win["windowId"], "width": 1100, "height": 700 })).await;
    let f2 = wait_frame(&mut ws, &mut id, &session).await;
    println!("after setDeviceMetricsOverride+setContentsSize(1100x700): {f2:?} in {:.1}ms", t1.elapsed().as_secs_f64() * 1000.0);
    let _ = std::fs::remove_dir_all(profile);
}

/// Measures the remaining (a1) optimization candidates against real headless Chromium:
/// - Candidate #2: `cdp.call` (1-in-flight) vs `cdp.send` (fire-and-forget / 16ms paced) on fast & slow pages
/// - Candidate #3: `serde_json::from_str::<Value>` vs fast-path scanner on real screencastFrame JSON
/// - Candidate #5: `Page.startScreencast` actual pixel size, JPEG size, FPS & switch latency across `maxWidth`/`maxHeight`
/// - Candidate #6: Ack timing (after-decode vs 1-in-flight vs immediate-on-receive) under 2ms & 12ms decode loads
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs headless Chromium (set CHROME)"]
async fn measure_a1_candidates() {
    let chrome = std::env::var("CHROME").expect("CHROME: path to chrome-headless-shell");
    let profile = std::env::temp_dir().join(format!("winfer-a1-{}", std::process::id()));
    let mut child = Command::new(&chrome)
        .args([
            "--headless",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--disable-smooth-scrolling",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-ipc-flooding-protection",
            "about:blank",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let _browser = Browser(child);
    let mut lines = BufReader::new(stderr).lines();
    let url = lines.find_map(|l| l.unwrap().split_once("listening on ").map(|(_, u)| u.to_string())).unwrap();
    std::thread::spawn(move || lines.for_each(drop));
    let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    let (mut ws, _) = tokio_tungstenite::connect_async_with_config(url, Some(config), true).await.unwrap();
    let mut id = 0u64;
    let target = call(&mut ws, &mut id, None, "Target.createTarget", json!({ "url": "about:blank" })).await["targetId"].clone();
    let session = call(&mut ws, &mut id, None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true })).await["sessionId"].as_str().unwrap().to_string();

    // --- Candidate #2: cdp.call (1-in-flight) vs credit-window=2 vs cdp.send (paced 16ms) ---
    println!("\n=== CANDIDATE #2: cdp.call (1-in-flight) vs credit-window=2 vs cdp.send(16ms) ===");
    for (page_label, handler_ms) in [("fast page (0ms wheel)", 0), ("slow page (25ms wheel)", 25), ("very slow (60ms wheel)", 60)] {
        let setup = format!(
            "document.body.style.height='100000px'; scrollTo(0,50000); \
             if (window.__wh) removeEventListener('wheel', window.__wh); \
             window.__wc = 0; \
             window.__wh = (e) => {{ window.__wc++; if ({handler_ms} > 0) {{ const t = performance.now(); while (performance.now() - t < {handler_ms}); }} }}; \
             addEventListener('wheel', window.__wh, {{ passive: false }});"
        );
        call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({ "expression": setup })).await;

        // Mode A: cdp.call coalesced (1-in-flight, current)
        let (sent_a, turn_a, settle_a) = scroll(&mut ws, &mut id, &session, true).await;

        // Mode B: adaptive credit window (2 in-flight when last RTT < 35ms, drops to 1 on slow pages)
        call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({ "expression": "scrollTo(0,50000); window.__wc = 0;" })).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let producer = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_micros(8333));
            let mut turned = None;
            for i in 0..120 {
                tick.tick().await;
                if i == 60 {
                    turned = Some(Instant::now());
                }
                let dy = if i < 60 { 40 } else { -40 };
                let _ = tx.send(json!({ "type": "mouseWheel", "x": 100, "y": 100, "deltaX": 0, "deltaY": dy, "modifiers": 0 }));
            }
            (turned.unwrap(), Instant::now())
        });
        let mut waiting: VecDeque<((), Value)> = VecDeque::new();
        let mut in_flight: VecDeque<(u64, Instant, bool)> = VecDeque::new();
        let (mut sent_b, mut first_up_b, mut producer_done) = (0usize, None, false);
        let mut window = input_queue::AdaptiveWindow::new();
        loop {
            while let Ok(p) = rx.try_recv() {
                input_queue::push(&mut waiting, (), p);
            }
            while in_flight.len() < window.limit(Instant::now()) && !waiting.is_empty() {
                let (_, params) = waiting.pop_front().unwrap();
                let up = params["deltaY"].as_f64().unwrap_or(0.0) < 0.0;
                id += 1;
                let msg = json!({ "id": id, "method": "Input.dispatchMouseEvent", "params": params, "sessionId": session });
                ws.send(Message::text(msg.to_string())).await.unwrap();
                in_flight.push_back((id, Instant::now(), up));
                sent_b += 1;
            }
            if producer_done && waiting.is_empty() && in_flight.is_empty() {
                break;
            }
            tokio::select! {
                ev = rx.recv(), if !producer_done => match ev {
                    Some(p) => input_queue::push(&mut waiting, (), p),
                    None => producer_done = true,
                },
                msg = ws.next(), if !in_flight.is_empty() => {
                    if let Some(Ok(Message::Text(text))) = msg {
                        let v: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
                        if let Some(rid) = v["id"].as_u64() {
                            if let Some(pos) = in_flight.iter().position(|(x, _, _)| *x == rid) {
                                let (_, sent_at, up) = in_flight.remove(pos).unwrap();
                                window.record_rtt(sent_at.elapsed(), Instant::now());
                                if up && first_up_b.is_none() {
                                    first_up_b = Some(Instant::now());
                                }
                            }
                        }
                    }
                }
            }
        }
        let done_b = Instant::now();
        let (turned_b, last_b) = producer.await.unwrap();
        let turn_b = first_up_b.unwrap().duration_since(turned_b).as_millis();
        let settle_b = done_b.duration_since(last_b).as_millis();
        println!(
            "  {page_label:<22}: 1-in-flight => {sent_a:2} dispatches, turn={turn_a:3}ms, settle={settle_a:3}ms | adaptive(1-2) => {sent_b:3} dispatches, turn={turn_b:3}ms, settle={settle_b:3}ms"
        );
    }
    // Remove wheel handler before Candidates #5 & #6!
    call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({
        "expression": "if (window.__wh) { removeEventListener('wheel', window.__wh); window.__wh = null; }"
    })).await;

    // --- Candidate #5: Screencast actual JPEG size & FPS across maxWidth/maxHeight & scale ---
    println!("\n=== CANDIDATE #5: Screencast dimensions, JPEG size, FPS & restart cost ===");
    let rich = r#"
        document.body.innerHTML = '';
        document.body.style.cssText = 'margin:0;background:#111;color:#eee;font:14px system-ui';
        for (let i = 0; i < 150; i++) {
            const d = document.createElement('div');
            d.style.cssText = `height:70px;margin:8px 16px;padding:10px;border-radius:8px;background:linear-gradient(90deg,hsl(${(i*29)%360},45%,25%),hsl(${(i*29+50)%360},45%,20%));border:1px solid #456`;
            d.textContent = `Row ${i} — Quick brown fox jumps over the lazy dog 0123456789`;
            document.body.appendChild(d);
        }
    "#;
    call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({ "expression": rich })).await;

    let mut sample_json_1x = String::new();
    let mut sample_json_2x = String::new();

    for (label, dsf, max_w, max_h) in [
        ("dsf=2.0 no-cap", 2.0, None, None),
        ("dsf=2.0 cap=2400x1600", 2.0, Some(2400), Some(1600)),
        ("dsf=2.0 cap=1200x800", 2.0, Some(1200), Some(800)),
        ("dsf=2.0 cap=800x533", 2.0, Some(800), Some(533)),
        ("dsf=1.0 no-cap", 1.0, None, None),
    ] {
        call(&mut ws, &mut id, Some(&session), "Emulation.setDeviceMetricsOverride", json!({
            "width": 1200, "height": 800, "deviceScaleFactor": dsf, "mobile": false
        })).await;
        let t_sw = Instant::now();
        let _ = call(&mut ws, &mut id, Some(&session), "Page.stopScreencast", json!({})).await;
        let mut sc_params = json!({ "format": "jpeg", "quality": 80, "everyNthFrame": 1 });
        if let (Some(mw), Some(mh)) = (max_w, max_h) {
            sc_params["maxWidth"] = json!(mw);
            sc_params["maxHeight"] = json!(mh);
        }
        call(&mut ws, &mut id, Some(&session), "Page.startScreencast", sc_params).await;
        let switch_ms = t_sw.elapsed().as_secs_f64() * 1000.0;

        // Scroll for 0.8s, collecting screencast frames with immediate ack.
        let t0 = Instant::now();
        let mut frames = 0usize;
        let mut bytes_sum = 0usize;
        let mut jpeg_dims = (0u16, 0u16);
        for step in 0..45 {
            id += 1;
            let dy = if step < 22 { 80 } else { -80 };
            let msg = json!({
                "id": id, "method": "Input.dispatchMouseEvent",
                "params": { "type": "mouseWheel", "x": 400, "y": 400, "deltaX": 0, "deltaY": dy, "modifiers": 0 },
                "sessionId": session
            });
            ws.send(Message::text(msg.to_string())).await.unwrap();
            let step_end = Instant::now() + Duration::from_millis(16);
            while Instant::now() < step_end {
                let rem = step_end.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, ws.next()).await {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        let s = text.as_str();
                        if s.contains("\"Page.screencastFrame\"") {
                            let v: Value = serde_json::from_str(s).unwrap_or_default();
                            if v["method"] == "Page.screencastFrame" {
                                let b64 = v["params"]["data"].as_str().unwrap_or_default();
                                if let Ok(raw) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64) {
                                    bytes_sum += raw.len();
                                    if jpeg_dims == (0, 0) {
                                        jpeg_dims = jpeg_dimensions(&raw).unwrap_or((0, 0));
                                    }
                                }
                                if frames == 2 {
                                    if label == "dsf=2.0 cap=1200x800" { sample_json_1x = s.to_string(); }
                                    if label == "dsf=2.0 cap=2400x1600" { sample_json_2x = s.to_string(); }
                                }
                                frames += 1;
                                id += 1;
                                let ack = json!({
                                    "id": id, "method": "Page.screencastFrameAck",
                                    "params": { "sessionId": v["params"]["sessionId"] },
                                    "sessionId": session
                                });
                                ws.send(Message::text(ack.to_string())).await.unwrap();
                            }
                        }
                    }
                    _ => break,
                }
            }
        }
        let dur = t0.elapsed().as_secs_f64();
        let avg_kb = if frames > 0 { bytes_sum as f64 / frames as f64 / 1024.0 } else { 0.0 };
        println!(
            "  {label:<24}: jpeg={}x{}  avg={avg_kb:6.1} KB  fps={:5.1} ({frames} frames/{dur:.2}s)  switch={switch_ms:.2}ms",
            jpeg_dims.0, jpeg_dims.1, frames as f64 / dur
        );
    }

    // --- Candidate #3: serde_json::from_str::<Value> vs fast-path scan on real screencastFrame JSON ---
    println!("\n=== CANDIDATE #3: serde_json::Value vs fast-path screencastFrame parse ===");
    for (label, json_str) in [("1x frame JSON", &sample_json_1x), ("2x frame JSON", &sample_json_2x)] {
        if json_str.is_empty() { continue; }
        let n = 100;
        let t0 = Instant::now();
        for _ in 0..n {
            let Value::Object(mut obj) = serde_json::from_str::<Value>(json_str).unwrap() else { unreachable!() };
            let params = obj.remove("params").unwrap();
            std::hint::black_box(&params);
        }
        let serde_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

        let t1 = Instant::now();
        for _ in 0..n {
            let parsed = fast_scan_screencast(json_str).unwrap();
            std::hint::black_box(&parsed);
        }
        let fast_ms = t1.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!(
            "  {label:<15} ({:6.1} KB): serde_json={serde_ms:.3}ms  fast_scan={fast_ms:.3}ms  ({:.1}x faster)",
            json_str.len() as f64 / 1024.0,
            serde_ms / fast_ms.max(0.0001)
        );
    }

    // --- Candidate #6: Ack timing under simulated 2ms, 8ms, and 15ms decode loads ---
    println!("\n=== CANDIDATE #6: Ack timing (after-decode vs 1-in-flight vs immediate-ack) ===");
    call(&mut ws, &mut id, Some(&session), "Emulation.setDeviceMetricsOverride", json!({
        "width": 1200, "height": 800, "deviceScaleFactor": 2.0, "mobile": false
    })).await;
    // Fixed on-screen animated element so every rAF visibly paints regardless of scroll offset.
    call(&mut ws, &mut id, Some(&session), "Runtime.evaluate", json!({
        "expression": "scrollTo(0,0); const hud=document.createElement('div'); hud.style.cssText='position:fixed;top:10px;left:10px;width:240px;height:60px;background:#e44;color:#fff;font:24px monospace;z-index:99'; document.body.appendChild(hud); window.__t=0; (function loop(){ window.__t++; hud.textContent='tick '+window.__t; hud.style.background=`hsl(${(window.__t*7)%360},80%,45%)`; requestAnimationFrame(loop); })()"
    })).await;

    for decode_ms in [2u64, 8u64, 15u64] {
        for mode in ["after-decode", "1-in-flight", "immediate-ack"] {
            let _ = call(&mut ws, &mut id, Some(&session), "Page.stopScreencast", json!({})).await;
            // Drain any stale screencast frames from the stopped stream.
            while let Ok(Some(Ok(_))) = tokio::time::timeout(Duration::from_millis(20), ws.next()).await {}
            call(&mut ws, &mut id, Some(&session), "Page.startScreencast", json!({ "format": "jpeg", "quality": 80, "everyNthFrame": 1 })).await;
            let t0 = Instant::now();
            let mut received = 0usize;
            let mut decoded = 0usize;
            let mut decode_busy_until = Instant::now();
            let mut pending_ack: Option<Value> = None;
            let end = t0 + Duration::from_millis(1000);
            while Instant::now() < end {
                // Flush pending ack when decode finishes (for after-decode / 1-in-flight).
                if let Some(sid) = pending_ack.take() {
                    if Instant::now() >= decode_busy_until {
                        id += 1;
                        let ack = json!({ "id": id, "method": "Page.screencastFrameAck", "params": { "sessionId": sid }, "sessionId": session });
                        ws.send(Message::text(ack.to_string())).await.unwrap();
                        decoded += 1;
                    } else {
                        pending_ack = Some(sid);
                    }
                }
                if let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(Duration::from_millis(2), ws.next()).await {
                    let s = text.as_str();
                    if s.contains("\"Page.screencastFrame\"") {
                        let v: Value = serde_json::from_str(s).unwrap_or_default();
                        if v["method"] == "Page.screencastFrame" {
                            received += 1;
                            let sid = v["params"]["sessionId"].clone();
                            let now = Instant::now();
                            match mode {
                                "after-decode" => {
                                    // Ack only after decode completes.
                                    decode_busy_until = now.max(decode_busy_until) + Duration::from_millis(decode_ms);
                                    if let Some(old) = pending_ack.replace(sid) {
                                        id += 1;
                                        let ack = json!({ "id": id, "method": "Page.screencastFrameAck", "params": { "sessionId": old }, "sessionId": session });
                                        ws.send(Message::text(ack.to_string())).await.unwrap();
                                    }
                                }
                                "1-in-flight" => {
                                    // Ack immediately if idle; hold ack if busy.
                                    if now >= decode_busy_until {
                                        decode_busy_until = now + Duration::from_millis(decode_ms);
                                        decoded += 1;
                                        id += 1;
                                        let ack = json!({ "id": id, "method": "Page.screencastFrameAck", "params": { "sessionId": sid }, "sessionId": session });
                                        ws.send(Message::text(ack.to_string())).await.unwrap();
                                    } else if let Some(old) = pending_ack.replace(sid) {
                                        id += 1;
                                        let ack = json!({ "id": id, "method": "Page.screencastFrameAck", "params": { "sessionId": old }, "sessionId": session });
                                        ws.send(Message::text(ack.to_string())).await.unwrap();
                                    }
                                }
                                "immediate-ack" => {
                                    // Ack immediately on receive (keeps both Chrome slots filled); drop if decoder busy.
                                    id += 1;
                                    let ack = json!({ "id": id, "method": "Page.screencastFrameAck", "params": { "sessionId": sid }, "sessionId": session });
                                    ws.send(Message::text(ack.to_string())).await.unwrap();
                                    if now >= decode_busy_until {
                                        decode_busy_until = now + Duration::from_millis(decode_ms);
                                        decoded += 1;
                                    }
                                }
                                _ => unreachable!(),
                            }
                        }
                    }
                }
            }
            // Drain any leftover pending ack so next run starts clean.
            if let Some(sid) = pending_ack.take() {
                id += 1;
                let ack = json!({ "id": id, "method": "Page.screencastFrameAck", "params": { "sessionId": sid }, "sessionId": session });
                ws.send(Message::text(ack.to_string())).await.unwrap();
            }
            println!("  decode={decode_ms:2}ms  {mode:<14}: received={received:2} fps  decoded={decoded:2} fps");
        }
    }

    let _ = std::fs::remove_dir_all(profile);
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u16, u16)> {
    let mut i = 2;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if matches!(marker, 0xC0 | 0xC1 | 0xC2) {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]);
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]);
            return Some((w, h));
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 {
            break;
        }
        i += 2 + len;
    }
    None
}

fn fast_scan_screencast(text: &str) -> Option<(&str, u64, &str, &str)> {
    // Zero-copy slice of "data", params."sessionId" (integer), "metadata", and outer "sessionId" (string).
    let data_pos = text.find("\"data\"")?;
    let rest = &text[data_pos + 6..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let data_end = rest.find('"')?;
    let data = &rest[..data_end];
    let after_data = &rest[data_end + 1..];

    let meta_pos = after_data.find("\"metadata\"")?;
    let mrest = &after_data[meta_pos + 10..];
    let brace = mrest.find('{')?;
    let mend = mrest[brace..].find('}')?;
    let metadata = &mrest[brace..brace + mend + 1];

    // Inside params: `"sessionId":<integer>`; outside params: `"sessionId":"<string>"`.
    let mut ack_id = None;
    let mut outer_session = None;
    let mut scan = text;
    while let Some(p) = scan.find("\"sessionId\"") {
        let r = scan[p + 11..].trim_start().strip_prefix(':')?.trim_start();
        if let Some(s) = r.strip_prefix('"') {
            let e = s.find('"')?;
            outer_session = Some(&s[..e]);
            scan = &s[e + 1..];
        } else {
            let e = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
            ack_id = r[..e].parse::<u64>().ok();
            scan = &r[e..];
        }
    }
    Some((data, ack_id?, metadata, outer_session?))
}
