//! Starts the real helper binary the way the app does and talks to it over its socket.

// The helper listens on a Unix socket.
#![cfg(unix)]

use serde_json::json;
use winfer_core::jarvis_policy::{ProposedAction, ToolCall, Verdict};
use winfer_desktop_helper::client::{Connection, HelperProcess, Launch};
use winfer_desktop_helper::proto::{Response, TurnInfo, UiRequest};

fn launch() -> (Launch, std::path::PathBuf) {
    // Short: the socket path must fit `sun_path`.
    let root = std::path::PathBuf::from(format!("/tmp/wdh-e2e-{}", rand::random::<u32>()));
    (Launch { exe: env!("CARGO_BIN_EXE_winfer-desktop-helper").into(), runtime_dir: root.join("run"), data_dir: root.join("data") }, root)
}

// The list survives a restart only with the Keychain's seal key.
#[cfg(target_os = "macos")]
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
    // The calendar: this unbundled helper has no usage text, so it neither asks nor reads.
    #[cfg(target_os = "macos")]
    {
        use winfer_desktop_helper::proto::{Access, Permission};
        let Response::Status(st) = c.tool().status().unwrap() else { panic!() };
        assert!(st.permissions.contains(&(Permission::Calendar, Access::Unavailable)), "{:?}", st.permissions);
        assert!(matches!(c.tool().calendar_events(0, 1).unwrap(), Response::Error { message } if message.contains("isn't available")));
        assert!(matches!(c.ui().send(UiRequest::RequestPermission { permission: Permission::Calendar }).unwrap(), Response::Error { .. }));
    }
    assert!(matches!(c.ui().send(UiRequest::AddApp { label: "Bank".into(), bundle_id: "com.example.bank".into() }).unwrap(), Response::NeverTouch { .. }));
    assert!(root.join("data/never-touch.json").exists());

    // Without the secret nobody gets in.
    let sock = l.runtime_dir.join(winfer_desktop_helper::server::SOCKET);
    assert!(Connection::open(&sock, "not-the-secret").is_err());

    // Sealed with a key the helper put in the login keychain: the list survives a restart.
    let data = root.join("data");
    let st = std::fs::read_to_string(data.join("never-touch.json")).unwrap();
    assert!(st.contains("\"mac\""));
    helper.stop();
    assert!(!helper.alive());
    let mut again = HelperProcess::start(&l).expect("helper starts again");
    let mut c = again.connect().unwrap();
    let Response::Status(st) = c.tool().status().unwrap() else { panic!() };
    assert_eq!(st.list_warning, None);
    let Response::NeverTouch { list, .. } = c.ui().never_touch().unwrap() else { panic!() };
    assert!(list.entries().iter().any(|e| e.label == "Bank"));
    // Edited from outside: refused, the defaults apply, and Settings says why.
    again.stop();
    let edited = std::fs::read_to_string(data.join("never-touch.json")).unwrap().replace("com.example.bank", "com.example.other");
    std::fs::write(data.join("never-touch.json"), edited).unwrap();
    let mut third = HelperProcess::start(&l).expect("helper starts a third time");
    let mut c = third.connect().unwrap();
    let Response::Status(st) = c.tool().status().unwrap() else { panic!() };
    assert!(st.list_warning.unwrap().contains("refused"));
    third.stop();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("security").args(["delete-generic-password", "-s", "dev.winfer.desktop-helper.never-touch", "-a"]).arg(&data).output();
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

/// Started from a folder with spaces and parentheses, like the user's dev checkout on
/// `/Volumes/(DGD) Dane Game Drive/…`. `WINFER_HELPER_TEST_DIR` puts the copy elsewhere (an
/// external volume) to check that case for real.
#[test]
fn starts_from_a_path_with_spaces_and_parentheses() {
    let base = std::env::var_os("WINFER_HELPER_TEST_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into());
    let dir = base.join(format!("winfer (dev) build {}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("winfer-desktop-helper");
    std::fs::copy(env!("CARGO_BIN_EXE_winfer-desktop-helper"), &exe).unwrap();
    let (mut l, root) = launch();
    l.exe = exe;
    l.data_dir = root.join("data (with) spaces");
    let mut helper = HelperProcess::start(&l).unwrap_or_else(|e| panic!("{e}"));
    let mut c = helper.connect().expect("connects");
    assert!(matches!(c.tool().status().unwrap(), Response::Status(_)));
    helper.stop();
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_helper_that_fails_says_why() {
    let (mut l, root) = launch();
    // Its socket folder can't be made: it says so and exits.
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("run"), b"in the way").unwrap();
    l.runtime_dir = root.join("run").join("sub");
    let e = HelperProcess::start(&l).err().expect("doesn't start").to_string();
    assert!(e.contains("exited with status 1") && e.contains("can't listen"), "{e}");
    let _ = std::fs::remove_dir_all(root);
}
