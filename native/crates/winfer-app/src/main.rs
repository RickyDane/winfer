//! winfer as a native GPUI app. The backend comes unchanged from the Tauri app (see
//! `winfer-backend`), and the binary answers the same subcommands so agents can use it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod assets;
mod backend {
    pub use winfer_core::backend::*;
}
mod code;
mod connect {
    pub use winfer_core::connect::*;
}
mod connect_term {
    pub use winfer_core::connect_term::*;
}
mod desktop;
mod dictation;
mod fonts;
mod icons;
mod listen;
mod local_tier;
mod local_voice;
mod measure;
mod mermaid;
mod model {
    pub use winfer_core::model::*;
}
mod pdf;
// Read by the wake listener (`wake`), which is macOS only so far.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod playback;
mod proactive;
mod request {
    pub use winfer_core::request::*;
}
mod status;
mod terminal {
    pub use winfer_core::terminal::*;
}
mod spoken;
mod updates;
mod voice;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod wake;
mod telemetry;
mod theme;
mod ui;

use winfer_backend::{harness, hooks, mcp, usage};

fn run_subcommand() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or(&[]);
    match args.first().map(String::as_str) {
        // Started as administrator by an update (updates.rs) to put the new .exe in place.
        #[cfg(windows)]
        Some(updates::APPLY_ARG) => match rest {
            [download, signature] => std::process::exit(updates::apply_update(download.as_ref(), signature).is_err().into()),
            _ => std::process::exit(2),
        },
        Some("mcp-stdio") => {
            mcp::add_instructions(winfer_core::reminders::INSTRUCTIONS);
            mcp::prefer_ask_user();
            mcp::run_stdio()
        }
        Some("--measure-local-model") => std::process::exit(measure::run(rest)),
        Some("mcp-filter") => std::process::exit(mcp::run_filter(rest)),
        Some("hook") => hooks::run_hook(rest),
        Some("statusline") => usage::run_statusline(),
        Some("code") => harness::run(rest),
        Some("--version") | Some("-v") | Some("-V") => println!("winfer {}", env!("CARGO_PKG_VERSION")),
        _ => return false,
    }
    true
}

fn main() {
    winfer_connect::tls::install();
    if run_subcommand() {
        return;
    }
    telemetry::mark_process_start();
    // Its orchestrators answer terminal agents' questions, so those ask through `ask_user`.
    mcp::prefer_ask_user();
    // The "lean" Claude Code and Codex setups are gone; their saved settings are ignored.
    winfer_backend::harness::config::remove_lean_leftovers();
    // Started by an update (updates::relaunch): the old copy is still quitting, so wait for it to let
    // go of the instance lock. Not passed on to the agents' processes.
    let relaunched = std::env::var_os(updates::RELAUNCH_ENV).is_some();
    if relaunched {
        // SAFETY: no other threads yet.
        unsafe { std::env::remove_var(updates::RELAUNCH_ENV) };
    }
    let wait_until = std::time::Instant::now() + std::time::Duration::from_secs(if relaunched { 30 } else { 0 });
    let instance = loop {
        match backend::acquire_instance_lock() {
            None if std::time::Instant::now() < wait_until => std::thread::sleep(std::time::Duration::from_millis(200)),
            lock => break lock,
        }
    };
    // One winfer at a time: two copies would share the database and kill each other's browsers.
    let Some(_instance) = instance else {
        eprintln!("winfer is already running");
        return;
    };
    // What the last update left: the replaced app or .exe, an unfinished install.
    std::thread::spawn(updates::cleanup);
    ui::browser::native::load();
    telemetry::install_hooks();
    // The phone protocol's extensions this app answers (docs/mobile/protocol.md, "Features").
    winfer_backend::mobile::set_features(&winfer_core::code::mobile::PHONE_FEATURES);
    if let Err(err) = backend::start() {
        eprintln!("winfer failed to start: {err}");
        std::process::exit(1);
    }
    // Desktop mode: only the bubble and the menu bar item.
    let hidden = ui::root::starts_hidden();
    gpui_kit::application().with_assets(assets::AppAssets).run(move |cx| {
        gpui_kit::init(cx);
        icons::init(cx);
        ui::root::bind_keys(cx);
        ui::web_views::prepare();
        ui::browser::native::setup(cx);
        ui::root::open_main_window(hidden, cx);
        cx.on_app_quit(|_| async { ui::browser::native::shutdown(backend::shutdown) }).detach();
    });
}
