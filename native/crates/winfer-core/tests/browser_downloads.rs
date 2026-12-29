//! Downloads through the browser panel's own Chromium, from a server that sends slowly, breaks off
//! or answers with a page: saved, canceled, interrupted, and downloaded again.
//! `CHROME=…/chrome cargo test -p winfer-core --test browser_downloads -- --ignored`

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tauri::Manager;
use winfer_backend::browser::{self, BrowserManager, downloads};

/// `/slow` never ends by itself, `/flaky` breaks off until `fixed`, `/gone` turns into a page then.
fn serve(fixed: Arc<AtomicBool>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let fixed = fixed.load(Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut out = stream.try_clone().unwrap();
                let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
                let path = lines.next().and_then(|l| l.split(' ').nth(1).map(str::to_string)).unwrap_or_default();
                lines.find(|l| l.is_empty());
                let file = |size: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{}.bin\"\r\n{size}Connection: close\r\n\r\n", &path[1..]);
                let chunk = [7u8; 65536];
                let sized = "Content-Length: 655360\r\n";
                let _ = match path.as_str() {
                    "/quick" => out.write_all(file(sized).as_bytes()).and_then(|_| (0..10).try_for_each(|_| out.write_all(&chunk))),
                    "/slow" => out.write_all(file("Content-Length: 65536000\r\n").as_bytes()).and_then(|_| {
                        (0..1000).try_for_each(|_| {
                            std::thread::sleep(Duration::from_millis(50));
                            out.write_all(&chunk)
                        })
                    }),
                    "/flaky" | "/gone" if !fixed => out.write_all(file(sized).as_bytes()).and_then(|_| out.write_all(&chunk)).map(|_| std::thread::sleep(Duration::from_millis(700))),
                    "/flaky" => out.write_all(file(sized).as_bytes()).and_then(|_| (0..10).try_for_each(|_| out.write_all(&chunk))),
                    _ => out.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<title>Sign in</title>"),
                };
            });
        }
    });
    url
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chromium (set CHROME)"]
async fn downloads_end_cancel_and_start_again() {
    let home = std::env::temp_dir().join(format!("winfer-downloads-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // Nothing of the user's is touched.
    unsafe {
        std::env::set_var("WINFER_CHROME", std::env::var("CHROME").expect("CHROME: path to Chromium"));
        std::env::set_var("HOME", &home);
        for var in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_DOWNLOAD_DIR"] {
            std::env::remove_var(var);
        }
    }
    let app = tauri::AppHandle::new("dev.winfer.downloads-test");
    app.manage(BrowserManager::default());
    struct Cleanup(tauri::AppHandle, std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let (app, dir) = (self.0.clone(), self.1.clone());
            let _ = std::thread::spawn(move || {
                app.state::<BrowserManager>().shutdown();
                let _ = std::fs::remove_dir_all(dir);
            })
            .join();
        }
    }
    let _cleanup = Cleanup(app.clone(), home);
    let (tx, rx) = mpsc::channel::<Value>();
    app.listen_any(move |event, payload| {
        if event == "browser://download" {
            let _ = tx.send(serde_json::to_value(payload).unwrap());
        }
    });
    let until = |name: &str, state: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let event = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("no {state} for {name}"));
            if event["name"] == name && event["state"] != "progress" || event["state"] == state {
                assert_eq!((&event["name"], &event["state"]), (&json!(name), &json!(state)), "{event}");
                return event;
            }
        }
    };
    let fixed = Arc::new(AtomicBool::new(false));
    let url = serve(fixed.clone());
    let ws = "w1".to_string();
    let manager = || app.state::<BrowserManager>();
    let tabs = || async { serde_json::to_value(browser::browser_open(app.clone(), manager(), ws.clone()).await.unwrap()).unwrap().as_array().unwrap().clone() };
    let first = tabs().await[0]["id"].as_str().unwrap().to_string();
    let get = |path: &str| browser::browser_navigate(app.clone(), manager(), ws.clone(), first.clone(), format!("{url}{path}"));
    let retry = |url: String| downloads::browser_download_retry(app.clone(), manager(), ws.clone(), url);

    let _ = get("/quick").await;
    let saved = until("quick.bin", "saved");
    assert_eq!((saved["received"].as_f64(), std::fs::metadata(saved["path"].as_str().unwrap()).unwrap().len()), (Some(655360.0), 655360));

    // Progress says how far it is, and canceling says so.
    let _ = get("/slow").await;
    let running = until("slow.bin", "progress");
    assert_eq!((running["total"].as_f64(), running["url"].as_str()), (Some(65536000.0), Some(format!("{url}/slow").as_str())));
    let id = running["id"].as_str().unwrap().to_string();
    downloads::browser_download_cancel(app.clone(), manager(), ws.clone(), id.clone()).await.unwrap();
    until("slow.bin", "canceled");
    assert!(downloads::browser_download_cancel(app.clone(), manager(), ws.clone(), id).await.is_err());

    // Broken off, then again: through a tab that goes by itself.
    for path in ["/flaky", "/gone"] {
        let _ = get(path).await;
        let failed = until(&format!("{}.bin", &path[1..]), "failed");
        assert_eq!(failed["url"], format!("{url}{path}"));
    }
    fixed.store(true, Ordering::SeqCst);
    assert_eq!(retry(format!("{url}/flaky")).await.unwrap(), None);
    until("flaky.bin", "saved");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(tabs().await.len(), 1, "the retry's tab is closed");

    // A page instead of the file: it stays to be looked at.
    let page = retry(format!("{url}/gone")).await.unwrap().expect("a tab with the page");
    assert!(tabs().await.iter().any(|t| t["id"] == page.as_str()));
    assert!(retry("http://127.0.0.1:1/x".into()).await.is_err());
    assert!(retry("file:///etc/passwd".into()).await.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(tabs().await.len(), 2, "the failed one's tab is closed");
}
