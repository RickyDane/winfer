//! An agent's page size on a tab nobody else watches, where pages are native views: the panel is
//! told, and can have the page fill its view again for good. A headless Chromium stands in for the
//! app's own; its window for the view.
//! `CHROME=…/chrome-headless-shell cargo test -p winfer-core --test browser_agent_size -- --ignored`

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Manager;
use tokio_tungstenite::tungstenite::Message;
use winfer_backend::browser::{self, BrowserManager, Who};

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A DevTools connection with a session on one tab.
struct Client {
    socket: Socket,
    id: u64,
    session: Option<String>,
}

impl Client {
    async fn connect(http: &str, tab: &str) -> Self {
        let endpoint = format!("{http}/json/version");
        let version = tokio::task::spawn_blocking(move || ureq::get(&endpoint).call().unwrap().body_mut().read_to_string().unwrap()).await.unwrap();
        let url = serde_json::from_str::<Value>(&version).unwrap()["webSocketDebuggerUrl"].as_str().unwrap().to_string();
        let (socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let mut client = Self { socket, id: 0, session: None };
        let attached = client.call("Target.attachToTarget", json!({"targetId": tab, "flatten": true})).await;
        client.session = attached["sessionId"].as_str().map(String::from);
        client
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let mut msg = json!({"id": self.id, "method": method, "params": params});
        if let Some(s) = self.session.as_ref().filter(|_| !method.starts_with("Browser.")) {
            msg["sessionId"] = s.as_str().into();
        }
        self.socket.send(Message::text(msg.to_string())).await.unwrap();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), self.socket.next()).await.expect(method).unwrap().unwrap();
            let answer: Value = serde_json::from_str(next.to_text().unwrap_or_default()).unwrap_or_default();
            if answer["id"] == self.id {
                assert!(answer["error"].is_null(), "{method}: {answer}");
                return answer["result"].clone();
            }
        }
    }

    async fn size(&mut self) -> (u64, u64) {
        let v = self.call("Runtime.evaluate", json!({"expression": "[innerWidth, innerHeight]", "returnByValue": true})).await;
        (v["result"]["value"][0].as_u64().unwrap_or(0), v["result"]["value"][1].as_u64().unwrap_or(0))
    }

    /// Waits for the page to be `want`, and to stay so.
    async fn expect(&mut self, want: (u64, u64), when: &str) {
        let end = Instant::now() + Duration::from_secs(4);
        while self.size().await != want && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(self.size().await, want, "{when}");
    }
}

/// Serves an empty page; its port.
fn serve() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 9\r\nconnection: close\r\n\r\n<h1>x</h1");
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chromium (set CHROME)"]
async fn the_panel_is_told_of_an_agents_size_and_can_fit_the_page_again() {
    let profile = std::env::temp_dir().join(format!("winfer-agent-size-{}", std::process::id()));
    let mut chrome = Command::new(std::env::var("CHROME").expect("CHROME: path to Chromium"))
        .args(["--remote-debugging-port=0", "--use-mock-keychain", "--window-size=1000,700"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let port: u16 = BufReader::new(chrome.stderr.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|l| l.split_once("ws://127.0.0.1:")?.1.split('/').next()?.parse().ok())
        .expect("Chromium says its port");
    browser::embedded::offer(move || Ok(port));

    let app = tauri::AppHandle::new(&format!("dev.winfer.agent-size-test-{}", std::process::id()));
    let data = app.path().app_data_dir().unwrap();
    std::fs::create_dir_all(&data).unwrap();
    app.manage(BrowserManager::default());
    let manager = app.state::<BrowserManager>();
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
    let site = serve();

    let mut view = Client::connect(&format!("http://127.0.0.1:{port}"), &tab).await;
    let window = view.call("Browser.getWindowForTarget", json!({"targetId": tab})).await["windowId"].clone();
    let fills = json!({"windowId": window, "width": 1000, "height": 700});
    view.call("Browser.setContentsSize", fills.clone()).await;
    browser::browser_size_page(&app, &manager, &ws, &tab, None).await.unwrap();
    view.expect((1000, 700), "the page fills its view").await;

    // An agent sizes the page: the panel is told, so it shows it fitted, with handles.
    let mut agent = Client::connect(&manager.cdp_url(&app, &ws).unwrap(), &tab).await;
    agent.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{site}/")})).await;
    let phone = json!({"width": 390, "height": 844, "deviceScaleFactor": 1, "mobile": false});
    agent.call("Emulation.setDeviceMetricsOverride", phone.clone()).await;
    view.expect((390, 844), "the agent's size").await;
    assert_eq!(*told.lock().unwrap(), [(390, 844, true)]);
    assert_eq!(browser::browser_size_holder(&manager, &ws, &tab), Some(Who::Agent));

    // The user has it fill the panel again, and it does so on the pages after, too.
    browser::browser_take_size_back(&manager, &ws, &tab, None).await.unwrap();
    assert_eq!(told.lock().unwrap().last(), Some(&(0, 0, true)));
    view.call("Browser.setContentsSize", fills.clone()).await;
    browser::browser_size_page(&app, &manager, &ws, &tab, None).await.unwrap();
    view.expect((1000, 700), "taken back").await;
    agent.call("Page.reload", json!({})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    view.expect((1000, 700), "after a reload").await;
    agent.call("Page.navigate", json!({"url": format!("http://localhost:{site}/")})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    view.expect((1000, 700), "on another site").await;

    // A size the user gave it (dragged, the phone's) outlasts the agent's letting go, which takes
    // every emulation off.
    let dragged = browser::OwnSize { width: 500, height: 600, scale: 1.0, density: 1.0, mobile: false };
    browser::browser_size_page(&app, &manager, &ws, &tab, Some(dragged)).await.unwrap();
    view.expect((500, 600), "dragged").await;
    agent.call("Page.reload", json!({})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    view.expect((500, 600), "dragged, then reloaded").await;
    agent.call("Emulation.clearDeviceMetricsOverride", json!({})).await;
    view.expect((500, 600), "dragged, and the agent let go").await;
    // Scaled down, it's held at its size for the agent, whose clicks land where it means them.
    let scaled = browser::OwnSize { width: 600, height: 900, scale: 0.7, density: 1.0, mobile: false };
    browser::browser_size_page(&app, &manager, &ws, &tab, Some(scaled)).await.unwrap();
    view.expect((600, 900), "scaled").await;
    assert_eq!(told.lock().unwrap().last(), Some(&(600, 900, true)));
    assert_eq!(browser::browser_size_holder(&manager, &ws, &tab), Some(Who::Host));
    view.call("Runtime.evaluate", json!({"expression": "onclick = e => at = e.clientX + ',' + e.clientY"})).await;
    for kind in ["mousePressed", "mouseReleased"] {
        agent.call("Input.dispatchMouseEvent", json!({"type": kind, "x": 110, "y": 142, "button": "left", "clickCount": 1})).await;
    }
    let at = view.call("Runtime.evaluate", json!({"expression": "at", "returnByValue": true})).await;
    assert_eq!(at["result"]["value"], "110,142");
    browser::browser_size_page(&app, &manager, &ws, &tab, None).await.unwrap();
    assert_eq!(told.lock().unwrap().last(), Some(&(0, 0, true)));
    view.call("Browser.setContentsSize", fills.clone()).await;
    view.expect((1000, 700), "fitted again").await;

    // Until the agent asks again. Its connection ending gives the size back by itself.
    agent.call("Emulation.setDeviceMetricsOverride", phone).await;
    view.expect((390, 844), "the agent's again").await;
    assert_eq!(told.lock().unwrap().last(), Some(&(390, 844, true)));
    drop(agent);
    let end = Instant::now() + Duration::from_secs(4);
    while told.lock().unwrap().last() != Some(&(0, 0, true)) && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    view.call("Browser.setContentsSize", fills).await;
    view.expect((1000, 700), "the agent is gone").await;
    assert_eq!(browser::browser_size_holder(&manager, &ws, &tab), None);

    let _ = chrome.kill();
    let _ = chrome.wait();
    let _ = std::fs::remove_dir_all(&profile);
    let _ = std::fs::remove_dir_all(&data);
}
