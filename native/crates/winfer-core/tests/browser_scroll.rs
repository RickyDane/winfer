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
