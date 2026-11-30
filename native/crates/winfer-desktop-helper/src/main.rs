//! The desktop helper process: reads the per-launch secret from stdin, listens on a private Unix
//! socket, says "ready" on stdout and serves the winfer app until stdin closes (winfer quit or
//! crashed). Started by the app only (`client::HelperProcess`).

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use winfer_desktop_helper::peer::{PeerFacts, PeerRules};
use winfer_desktop_helper::service::{ListFile, Service};
use winfer_desktop_helper::{containing_app, server};

fn arg(name: &str) -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from)
}

fn fail(what: &str) -> ! {
    eprintln!("winfer-desktop-helper: {what}");
    std::process::exit(1)
}

fn main() {
    let runtime = arg("--runtime-dir").unwrap_or_else(|| fail("--runtime-dir is missing (the winfer app starts the helper)"));
    let data = arg("--data-dir").or_else(|| dirs::data_dir().map(|d| d.join("dev.winfer.desktop-helper"))).unwrap_or_else(|| fail("no data folder"));
    let mut secret = String::new();
    if std::io::stdin().lock().read_line(&mut secret).is_err() || secret.trim().len() < 32 {
        fail("no secret on stdin");
    }
    let secret = secret.trim().to_string();
    // winfer holds stdin open: when it goes, so does the helper.
    std::thread::spawn(move || {
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin();
        while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
        std::process::exit(0);
    });

    let exe = std::env::current_exe().unwrap_or_default();
    let app = containing_app(&exe);
    #[cfg(target_os = "macos")]
    let requirement = app.as_deref().map(|a| winfer_desktop_helper::macos::AppRequirement::of_app(a).unwrap_or_else(|e| fail(&format!("can't read the app's signature: {e}"))));
    #[cfg(target_os = "macos")]
    let caps = winfer_desktop_helper::macos::MacCaps;
    #[cfg(not(target_os = "macos"))]
    let caps = winfer_desktop_helper::service::Stubs::default();
    let rules = PeerRules { uid: unsafe { libc::geteuid() }, require_signature: app.is_some() };
    #[cfg(target_os = "macos")]
    let key = winfer_desktop_helper::macos::KeychainKey::new("dev.winfer.desktop-helper.never-touch", &data.to_string_lossy());
    #[cfg(not(target_os = "macos"))]
    let key = winfer_desktop_helper::sealed::MemKey(rand::random());
    let service = Arc::new(Mutex::new(Service::new(caps, Some(ListFile::new(data.join("never-touch.json"), key)), app.is_some())));
    let listener = server::bind(&runtime).unwrap_or_else(|e| fail(&format!("can't listen in {}: {e}", runtime.display())));
    #[cfg(target_os = "macos")]
    let facts: Arc<dyn Fn(&std::os::unix::net::UnixStream) -> PeerFacts + Send + Sync> = {
        use std::os::fd::AsRawFd;
        let requirement = requirement.map(Arc::new);
        Arc::new(move |s| winfer_desktop_helper::macos::peer_facts(s.as_raw_fd(), requirement.as_deref()))
    };
    #[cfg(not(target_os = "macos"))]
    let facts: Arc<dyn Fn(&std::os::unix::net::UnixStream) -> PeerFacts + Send + Sync> = Arc::new(|_| PeerFacts { uid: unsafe { libc::geteuid() }, pid: -1, signature: winfer_desktop_helper::peer::Signature::Unchecked("unsupported platform".into()) });
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "ready");
    let _ = out.flush();
    drop(out);
    server::run(listener, rules, secret, service, facts);
}
