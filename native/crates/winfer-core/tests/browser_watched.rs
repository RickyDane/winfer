//! The size of a tab that other machines watch, on the browser panel's own headless Chromium:
//! who has it, and who gets it back.
//! `CHROME=…/chrome-headless-shell cargo test -p winfer-core --test browser_watched -- --ignored`

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Manager;
use tokio_tungstenite::tungstenite::Message;
use winfer_backend::browser::{self, BrowserManager, TabPictures, Who};

fn viewport(width: u32, height: u32) -> browser::Viewport {
    serde_json::from_value(json!({"width": width, "height": height, "deviceScaleFactor": 2.0, "mobile": false})).unwrap()
}

/// The page's size, once it's `want`; else what it stayed at.
async fn size(pictures: &mut TabPictures, want: (u32, u32)) -> (u32, u32) {
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        let (_, w, h) = pictures.take(60).await.unwrap();
        let size = (w.round() as u32, h.round() as u32);
        if size == want || Instant::now() > end {
            return size;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chromium (set CHROME)"]
async fn a_watched_tab_has_the_size_asked_for_last_and_goes_back() {
    unsafe { std::env::set_var("WINFER_CHROME", std::env::var("CHROME").expect("CHROME: path to Chromium")) };
    let app = tauri::AppHandle::new(&format!("dev.winfer.watched-test-{}", std::process::id()));
    let data = app.path().app_data_dir().unwrap();
    std::fs::create_dir_all(&data).unwrap();
    app.manage(BrowserManager::default());
    let manager = app.state::<BrowserManager>();
    // What the panel hears of sizes: (width, height, held).
    let told: Arc<Mutex<Vec<(u64, u64, bool)>>> = Arc::default();
    let hears = told.clone();
    app.listen_any(move |event, p| {
        if event == "browser://viewport" {
            hears.lock().unwrap().push((p["width"].as_u64().unwrap(), p["height"].as_u64().unwrap(), p["held"] == true));
        }
    });

    let ws = "w".to_string();
    let tabs = browser::browser_open(app.clone(), manager.clone(), ws.clone()).await.unwrap();
    let tab = serde_json::to_value(&tabs).unwrap()[0]["id"].as_str().unwrap().to_string();
    let mut pictures = TabPictures::new(&app, &manager, &ws, &tab).await.unwrap();

    // This machine's panel shows it.
    let (ack_app, ack_ws) = (app.clone(), ws.clone());
    let channel = tauri::ipc::Channel::new(move |_| {
        browser::browser_frame_done_sync(&ack_app.state::<BrowserManager>(), &ack_ws, "panel");
        Ok(())
    });
    browser::browser_attach(app.clone(), manager.clone(), ws.clone(), tab.clone(), viewport(1000, 700), "panel".into(), channel).await.unwrap();
    assert_eq!(size(&mut pictures, (1000, 700)).await, (1000, 700));

    // Another machine watches it, then resizes its panel.
    browser::browser_watched(&app, &manager, &ws, &tab, "a", viewport(500, 900)).await.unwrap();
    assert_eq!(size(&mut pictures, (500, 900)).await, (500, 900));
    browser::browser_watched(&app, &manager, &ws, &tab, "a", viewport(620, 900)).await.unwrap();
    assert_eq!(size(&mut pictures, (620, 900)).await, (620, 900));
    assert_eq!(*told.lock().unwrap(), [(500, 900, true), (620, 900, true)]);
    // This machine's panel resizing doesn't take it.
    browser::browser_resize(app.clone(), manager.clone(), ws.clone(), tab.clone(), viewport(1100, 700)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(size(&mut pictures, (620, 900)).await, (620, 900));

    // A second one, at another size; when it leaves, the first has its own again.
    browser::browser_watched(&app, &manager, &ws, &tab, "b", viewport(1300, 800)).await.unwrap();
    assert_eq!(size(&mut pictures, (1300, 800)).await, (1300, 800));
    browser::browser_unwatched(&manager, &ws, &tab, "b").await;
    assert_eq!(size(&mut pictures, (620, 900)).await, (620, 900));

    // An agent's size shows everywhere until it lets go of it, or its connection ends.
    let endpoint = format!("{}/json/version", manager.cdp_url(&app, &ws).unwrap());
    let version = tokio::task::spawn_blocking(move || ureq::get(&endpoint).call().unwrap().body_mut().read_to_string().unwrap()).await.unwrap();
    let endpoint = serde_json::from_str::<Value>(&version).unwrap()["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let (mut agent, _) = tokio_tungstenite::connect_async(endpoint).await.unwrap();
    let mut id = 0;
    let mut call = async |method: &str, params: Value, session: Option<&str>| {
        id += 1;
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = s.into();
        }
        agent.send(Message::text(msg.to_string())).await.unwrap();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), agent.next()).await.expect(method).unwrap().unwrap();
            let answer: Value = serde_json::from_str(next.to_text().unwrap_or_default()).unwrap_or_default();
            if answer["id"] == id {
                assert!(answer["error"].is_null(), "{method}: {answer}");
                return answer["result"].clone();
            }
        }
    };
    let session = call("Target.attachToTarget", json!({"targetId": tab, "flatten": true}), None).await["sessionId"].as_str().unwrap().to_string();
    call("Emulation.setDeviceMetricsOverride", json!({"width": 375, "height": 812, "deviceScaleFactor": 1, "mobile": false}), Some(&session)).await;
    assert_eq!(size(&mut pictures, (375, 812)).await, (375, 812));
    assert_eq!(browser::browser_size_holder(&manager, &ws, &tab), Some(Who::Agent));
    call("Emulation.clearDeviceMetricsOverride", json!({}), Some(&session)).await;
    assert_eq!(size(&mut pictures, (620, 900)).await, (620, 900));

    // This machine takes it back: its panel is told, and sizes the page as it likes.
    browser::browser_take_size_back(&manager, &ws, &tab, None).await.unwrap();
    assert_eq!(told.lock().unwrap().last(), Some(&(0, 0, true)));
    browser::browser_resize(app.clone(), manager.clone(), ws.clone(), tab.clone(), viewport(1000, 700)).await.unwrap();
    assert_eq!(size(&mut pictures, (1000, 700)).await, (1000, 700));
    // Until the other machine asks again. It leaves, and the panel has its page as before.
    browser::browser_watched(&app, &manager, &ws, &tab, "a", viewport(640, 900)).await.unwrap();
    assert_eq!(size(&mut pictures, (640, 900)).await, (640, 900));
    browser::browser_unwatched(&manager, &ws, &tab, "a").await;
    assert_eq!(told.lock().unwrap().last(), Some(&(0, 0, true)));
    assert_eq!(browser::browser_size_holder(&manager, &ws, &tab), None);
    browser::browser_resize(app.clone(), manager.clone(), ws.clone(), tab.clone(), viewport(1000, 700)).await.unwrap();
    assert_eq!(size(&mut pictures, (1000, 700)).await, (1000, 700));

    let (app, dir) = (app.clone(), data);
    std::thread::spawn(move || {
        app.state::<BrowserManager>().shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    })
    .join()
    .unwrap();
}
