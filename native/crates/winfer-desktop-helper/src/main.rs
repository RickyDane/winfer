//! The desktop helper process: reads the per-launch secret from stdin, listens on a private Unix
//! socket, says "ready" on stdout and serves the winfer app until stdin closes (winfer quit or
//! crashed). Started by the app only (`client::HelperProcess`).

// Unix only (the helper is a macOS thing; Linux builds it with stubs). Elsewhere `main` says so.
#[cfg(not(unix))]
fn main() {
    eprintln!("winfer-desktop-helper: not available on this platform");
    std::process::exit(1)
}

#[cfg(unix)]
use std::io::{BufRead, Read, Write};
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use winfer_desktop_helper::peer::{PeerFacts, PeerRules};
#[cfg(unix)]
use winfer_desktop_helper::service::{ListFile, Service};
#[cfg(unix)]
use winfer_desktop_helper::{containing_app, helper_bundle, server};

#[cfg(unix)]
fn arg(name: &str) -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from)
}

#[cfg(unix)]
fn fail(what: &str) -> ! {
    eprintln!("winfer-desktop-helper: {what}");
    std::process::exit(1)
}

#[cfg(unix)]
/// `--self-test [--request] [--only a,b] [--skip c]`: checks the capabilities (see `selftest`). Restarted as
/// its own responsible process first, so macOS checks the helper's permissions, not the
/// terminal's.
fn self_test(args: &[String]) -> ! {
    let steps = winfer_desktop_helper::selftest::select(args).unwrap_or_else(|e| fail(&e));
    // `--request`: show macOS's prompts for what is missing (only then does the helper appear in
    // System Settings' lists).
    let request = args.iter().any(|a| a == "--request");
    #[cfg(target_os = "macos")]
    {
        if !args.iter().any(|a| a == "--self-test-child") {
            let exe = std::env::current_exe().unwrap_or_else(|e| fail(&format!("can't find myself: {e}")));
            // It runs from the same private copy the app starts (whose permissions count): in the
            // data folder named after the helper's bundle identifier, as the app's is
            // (`<app identifier>.desktop-helper`).
            let id = helper_bundle(&exe).and_then(|b| std::fs::read_to_string(b.join("Contents/Info.plist")).ok()).and_then(|x| winfer_core::backend::plist_string(&x, "CFBundleIdentifier"));
            let data = arg("--data-dir").or_else(|| dirs::data_dir().map(|d| d.join(id.as_deref().unwrap_or("dev.winfer.native.desktop-helper")))).unwrap_or_else(|| fail("no data folder"));
            if helper_bundle(&exe).is_none() {
                eprintln!("warning: {} is a bare build, not the helper inside winfer's app bundle: macOS reports this executable's permissions, not those of the helper winfer starts, and it asks for none (run scripts/dev-app-macos.sh and use the bundled helper)", exe.display());
            }
            let launch = winfer_desktop_helper::client::Launch { exe: exe.clone(), runtime_dir: std::env::temp_dir(), data_dir: data };
            let run = winfer_desktop_helper::client::runnable(&launch, true).unwrap_or(exe);
            let mut child: Vec<std::ffi::OsString> = args.iter().skip(1).map(Into::into).collect();
            child.push("--self-test-child".into());
            let child: Vec<&std::ffi::OsStr> = child.iter().map(|a| a.as_os_str()).collect();
            match winfer_desktop_helper::client::run_disclaimed(&run, &child) {
                Ok((code, disclaimed)) => {
                    if !disclaimed {
                        eprintln!("note: macOS didn't let the self-test run on its own: the permissions checked were the terminal's");
                    }
                    std::process::exit(code)
                }
                Err(e) => fail(&format!("couldn't start the self-test: {e}")),
            }
        }
        // The checks on a thread; the main thread runs the run loop they need.
        std::thread::spawn(move || std::process::exit(winfer_desktop_helper::selftest::run(&steps, request)));
        winfer_desktop_helper::macos_computer::run_main_loop()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = steps;
        fail("the self-test needs macOS")
    }
}

#[cfg(unix)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test") {
        self_test(&args);
    }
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
    let bundle = helper_bundle(&exe);
    // The app whose signature callers must have: the one it is in, or, for the copy outside it
    // the app starts (see `client`), the one named by `--app`, which must ship this very helper.
    let app = containing_app(&exe).or_else(|| {
        let app = arg("--app")?;
        let bundle = bundle.as_deref()?;
        #[cfg(target_os = "macos")]
        winfer_desktop_helper::macos::check_ships(&app, bundle).unwrap_or_else(|e| fail(&e));
        let _ = bundle;
        Some(app)
    });
    #[cfg(target_os = "macos")]
    let requirement = app.as_deref().map(|a| winfer_desktop_helper::macos::AppRequirement::of_app(a).unwrap_or_else(|e| fail(&format!("can't read the app's signature: {e}"))));
    #[cfg(target_os = "macos")]
    let caps = winfer_desktop_helper::macos::MacCaps { bundled: bundle.is_some() };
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
    // The IPC server on background threads; the main thread runs AppKit's run loop, where
    // AppKit, NSWorkspace, Accessibility and ScreenCaptureKit work is sent.
    #[cfg(target_os = "macos")]
    {
        std::thread::spawn(move || server::run(listener, rules, secret, service, facts));
        winfer_desktop_helper::macos_computer::run_main_loop()
    }
    #[cfg(not(target_os = "macos"))]
    server::run(listener, rules, secret, service, facts);
}
