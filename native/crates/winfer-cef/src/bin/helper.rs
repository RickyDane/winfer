//! CEF's child processes (renderer, GPU, network...): a small program of its own, so they don't
//! load the whole app.

fn main() {
    #[cfg(target_os = "macos")]
    std::process::exit(winfer_cef::run_child());
}
