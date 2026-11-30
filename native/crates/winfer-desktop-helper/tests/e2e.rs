//! Starts the real helper binary the way the app does and talks to it over its socket.

use serde_json::json;
use winfer_core::jarvis_policy::{ProposedAction, ToolCall, Verdict};
use winfer_desktop_helper::client::{Connection, HelperProcess, Launch};
use winfer_desktop_helper::proto::{Response, TurnInfo, UiRequest};

fn launch() -> (Launch, std::path::PathBuf) {
    // Short: the socket path must fit `sun_path`.
    let root = std::path::PathBuf::from(format!("/tmp/wdh-e2e-{}", rand::random::<u32>()));
    (Launch { exe: env!("CARGO_BIN_EXE_winfer-desktop-helper").into(), runtime_dir: root.join("run"), data_dir: root.join("data") }, root)
}

#[test]
fn the_app_starts_and_talks_to_the_helper() {
    let (l, root) = launch();
    let mut helper = HelperProcess::start(&l).expect("helper starts");
    assert!(helper.alive());
    #[cfg(target_os = "macos")]
    assert!(helper.disclaimed, "the helper should be its own responsible process");
    let mut c = helper.connect().expect("connects");
    let Response::Status(st) = c.tool().status().unwrap() else { panic!() };
    assert_eq!(st.pid, helper.pid());
    // Not inside an app bundle: no signature to check against.
    assert!(!st.peer_verified);
    eprintln!("helper permissions: {:?}", st.permissions);
    let close = ProposedAction::Tool(ToolCall { name: "close_all_panes".into(), args: json!({}), context: Default::default() });
    let Response::Verdict(Verdict::Ask(q)) = c.tool().check(close, TurnInfo { request: "close everything".into(), tainted: false }).unwrap() else { panic!() };
    assert!(matches!(c.ui().send(UiRequest::Confirm { request: q.id, channel: winfer_core::jarvis_policy::Channel::Voice }).unwrap(), Response::Grant(_)));
    assert!(matches!(c.ui().send(UiRequest::AddApp { label: "Bank".into(), bundle_id: "com.example.bank".into() }).unwrap(), Response::NeverTouch { .. }));
    assert!(root.join("data/never-touch.json").exists());

    // Without the secret nobody gets in.
    let sock = l.runtime_dir.join(winfer_desktop_helper::server::SOCKET);
    assert!(Connection::open(&sock, "not-the-secret").is_err());

    helper.stop();
    assert!(!helper.alive());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_helper_quits_with_the_app() {
    let (l, root) = launch();
    let helper = HelperProcess::start(&l).expect("helper starts");
    let pid = helper.pid() as i32;
    // Dropping the process handle closes its stdin (and signals it).
    drop(helper);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "helper still running");
    let _ = std::fs::remove_dir_all(root);
}
