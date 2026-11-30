//! Manual check of the helper's peer verification: run from inside an app bundle that holds the
//! helper at Contents/Helpers (see scripts/bundle-macos.sh); prints what the helper says.
//! `peer_probe <helper exe>` starts that helper and asks for its status.
fn main() {
    let helper = std::env::args().nth(1).map(std::path::PathBuf::from).expect("helper path");
    let root = std::path::PathBuf::from(format!("/tmp/wdh-probe-{}", std::process::id()));
    let l = winfer_desktop_helper::client::Launch { exe: helper, runtime_dir: root.join("run"), data_dir: root.join("data") };
    let mut p = winfer_desktop_helper::client::HelperProcess::start(&l).expect("start");
    match p.connect() {
        Ok(mut c) => println!("connected: {:?}", c.tool().status()),
        Err(e) => println!("refused: {e}"),
    }
    p.stop();
    let _ = std::fs::remove_dir_all(root);
}
