//! Manual check of starting and reaching the helper: `peer_probe <helper exe> [--no-disclaim]`
//! starts that helper and asks for its status. Run from inside an app bundle that holds the
//! helper at Contents/Helpers to see the signature check (see scripts/bundle-macos.sh).
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let helper = std::path::PathBuf::from(args.get(1).expect("helper path"));
    let disclaim = !args.iter().any(|a| a == "--no-disclaim");
    let root = std::path::PathBuf::from(format!("/tmp/wdh-probe-{}", std::process::id()));
    let l = winfer_desktop_helper::client::Launch { exe: helper, runtime_dir: root.join("run"), data_dir: root.join("data") };
    match winfer_desktop_helper::client::HelperProcess::start_with(&l, disclaim) {
        Ok(mut p) => {
            match p.connect() {
                Ok(mut c) => println!("connected: {:?}", c.tool().status()),
                Err(e) => println!("refused: {e}"),
            }
            p.stop();
        }
        Err(e) => println!("start failed: {e}"),
    }
    let _ = std::fs::remove_dir_all(root);
}
