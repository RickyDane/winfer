mod accounts;
mod android;
mod app_updates;
mod browser;
mod chatgpt;
mod context_breakdown;
mod editors;
mod env;
mod files;
mod harness;
mod hooks;
mod llm;
mod local_llm;
mod mcp;
mod mobile;
// Only the native app locks; the shared modules ask it.
#[allow(dead_code)]
mod net_lock;
mod notify;
mod plugins;
mod skills;
#[cfg(target_os = "macos")]
mod menu;
mod provider_updates;
mod providers;
mod pty;
mod review;
mod store;
mod tool_stats;
mod undock;
mod uploads;
mod usage;
mod usage_history;
mod vault;
mod viz;
mod media;
mod realtime;
mod chatgpt_voice;
mod diagnostics;
mod transfer;
mod worktree;

use tauri::Manager;

/// `winfer mcp-stdio`: the MCP server agents launch to talk to the running app.
pub fn run_mcp_stdio() {
    mcp::run_stdio();
}

/// `winfer mcp-filter <tools> -- <command> [args]`: runs an MCP server with some of its tools
/// hidden; returns its exit code.
pub fn run_mcp_filter(args: &[String]) -> i32 {
    mcp::run_filter(args)
}

/// `winfer statusline`: reports Claude Code's usage limits, then runs the user's status line.
pub fn run_statusline() {
    usage::run_statusline();
}

/// `winfer code [args]`: winfer's own coding agent TUI (see harness/).
pub fn run_code(args: &[String]) {
    #[cfg(windows)]
    let args = &harness::attach_console(args.to_vec());
    if let Some(dir) = dirs::data_dir().map(|d| d.join("dev.winfer.app")) {
        diagnostics::init(&dir);
    }
    harness::run(args);
}

/// `winfer hook <provider> <event> [json]`: forwards an agent hook event to the running app.
pub fn run_hook(args: &[String]) {
    hooks::run_hook(args);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Crash hooks before anything can crash. The full file log waits for
    // `setup`: only Tauri knows the real identifier (a `.dev` build has its
    // own data dir), and initialising here would lock logging to the
    // production folder.
    if let Some(dir) = dirs::data_dir().map(|d| d.join("dev.winfer.app").join("logs")) {
        diagnostics::install_panic_hook(dir);
    }
    // Resolve the login-shell environment off the main thread so the first spawn is fast.
    std::thread::spawn(|| {
        env::login_env();
    });

    let builder =
        tauri::Builder::default()
        // One winfer at a time: a second launch focuses the running window instead. Two copies
        // would share the database and kill each other's browsers as "orphans".
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    #[cfg(target_os = "macos")]
    let builder = builder.menu(menu::build);

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        // Updates come from latest.json on the latest GitHub release, or on the nebula-channel
        // release, per the channel picked in settings (see app_updates.rs).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(pty::PtyManager::default())
        .manage(browser::BrowserManager::default())
        .manage(android::AndroidManager::default())
        .manage(realtime::LiveBrowser::default())
        .manage(chatgpt_voice::ChatgptVoice::default())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            diagnostics::init(&data_dir);
            diagnostics::breadcrumb("app setup".to_string());
            if let Err(e) = transfer::apply_pending(&data_dir) {
                diagnostics::error("import", &format!("import failed: {e}"));
            }
            plugins::init(&data_dir);
            harness::backend::screenshots::sweep_saved();
            app.manage(store::Store::open(&data_dir.join("winfer.db"))?);
            app.manage(usage_history::UsageHistory::open(&data_dir.join("usage.db"))?);
            usage_history::start(app.handle());
            hooks::start(app.handle().clone(), &data_dir)?;
            mobile::start(app.handle().clone(), &data_dir);
            browser::kill_orphans(app.handle());
            undock::create_main_window(app.handle())?;
            Ok(())
        })
        // Channel messages (PTY output, code-pane streams, screencasts) are
        // the one high-volume transport we cannot size at each call site, so
        // oversized ones are named here instead. Never consumes the message.
        .channel_interceptor(|_webview, callback, _index, body| {
            crate::diagnostics::log_large_payload("channel", &format!("callback {}", callback.0), crate::diagnostics::payload_bytes(body));
            false
        })
        .invoke_handler(tauri::generate_handler![
            app_updates::app_update_check,
            providers::providers_list,
            providers::providers_models,
            provider_updates::providers_versions,
            provider_updates::providers_update,
            plugins::plugins_list,
            plugins::plugins_set_enabled,
            plugins::plugins_dir,
            plugins::plugins_source,
            plugins::plugins_read_file,
            files::files_resolve,
            uploads::upload_chunk,
            uploads::upload_mentions,
            files::files_read_text,
            files::files_modified,
            files::files_write_text,
            files::files_read_bytes,
            plugins::plugins_write_file,
            plugins::plugins_catalog,
            plugins::plugins_install,
            plugins::plugins_uninstall,
            skills::skills_targets,
            skills::skills_list,
            skills::skills_repo,
            skills::skills_install,
            skills::skills_uninstall,
            skills::skills_copy,
            vault::vault_list,
            vault::vault_set,
            vault::vault_delete,
            vault::vault_reveal,
            vault::vault_exec,
            browser::browser_fill_secret,
            undock::browser_window_close,
            undock::browser_window_focus,
            undock::browser_window_theme,
            pty::pty_spawn,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_kill,
            store::state_load,
            store::state_save,
            worktree::worktree_create,
            worktree::worktree_diff,
            worktree::worktree_changed_files,
            worktree::worktree_merge,
            worktree::worktree_remove,
            worktree::worktree_remove_many,
            worktree::worktree_commit,
            worktree::worktree_list,
            worktree::worktree_branches,
            worktree::worktree_from_branch,
            worktree::worktree_fetch,
            worktree::worktree_conflicts,
            worktree::worktree_sync,
            editors::editors_list,
            editors::editor_open,
            notify::notify_action,
            android::android_status,
            android::android_start_avd,
            android::android_mirror_start,
            android::android_mirror_stop,
            android::android_screenshot,
            android::android_input,
            store::history_add,
            store::history_search,
            store::history_delete,
            review::review_test_command,
            review::review_run_tests,
            browser::browser_screenshot,
            browser::browser_status,
            browser::browser_install,
            browser::browser_open,
            browser::browser_new_tab,
            browser::browser_close_tab,
            browser::browser_navigate,
            browser::browser_allow_invalid_certificates,
            browser::browser_history,
            browser::browser_attach,
            browser::browser_detach,
            browser::browser_frame_done,
            browser::browser_resize,
            browser::browser_input,
            browser::clipboard::browser_selection,
            browser::browser_select_probe,
            browser::browser_select_pick,
            browser::browser_image_at,
            browser::clipboard::browser_paste_image,
            browser::log::browser_log,
            browser::inspect::browser_console,
            browser::inspect::browser_console_clear,
            browser::inspect::browser_pick_start,
            browser::inspect::browser_pick_cancel,
            browser::inspect::browser_pick_hover,
            realtime::realtime_client_secret,
            realtime::realtime_set_api_key,
            realtime::realtime_has_api_key,
            realtime::realtime_browser_tools,
            realtime::realtime_browser_call,
            realtime::realtime_bg_tool,
            realtime::realtime_bg,
            realtime::live_voice_log,
            chatgpt_voice::chatgpt_voice_call,
            chatgpt_voice::chatgpt_voice_join,
            chatgpt_voice::chatgpt_voice_send,
            chatgpt_voice::chatgpt_voice_close,
            chatgpt_voice::chatgpt_tool_turn,
            chatgpt_voice::chatgpt_voice_ready,
            mcp::mcp_respond,
            mobile::mobile_status,
            mobile::mobile_pair_start,
            mobile::mobile_revoke,
            mobile::mobile_set_relay_url,
            mobile::mobile_send,
            mobile::mobile_activity,
            mobile::mobile_thread,
            accounts::accounts_list,
            accounts::accounts_add,
            accounts::accounts_remove,
            accounts::accounts_update,
            accounts::accounts_reorder,
            accounts::accounts_clear_exhausted,
            accounts::accounts_mark_exhausted,
            accounts::accounts_pick,
            accounts::accounts_login,
            usage::usage_codex,
            usage::usage_codex_resets,
            usage::usage_codex_redeem_reset,
            usage::usage_claude,
            usage::usage_agy,
            usage::usage_codex_context,
            context_breakdown::usage_context_breakdown,
            usage::usage_opencode,
            usage::usage_opencode_context,
            usage::usage_opencode_model,
            usage_history::usage_history,
            usage_history::usage_dirs,
            usage_history::usage_sessions,
            usage_history::usage_by_dir,
            tool_stats::usage_tool_stats,
            llm::llm_compose,
            chatgpt::chatgpt_status,
            chatgpt::chatgpt_sign_in,
            chatgpt::chatgpt_cancel_sign_in,
            chatgpt::chatgpt_sign_out,
            chatgpt::chatgpt_models,
            plugins::plugins_app_exe,
            harness::harness_settings,
            harness::harness_set_settings,
            harness::harness_models,
            harness::harness_claude_skills,
            mcp::bg_stop,
            local_llm::local_llm_test,
            transfer::data_export,
            transfer::data_import_inspect,
            transfer::data_import_stage,
            transfer::data_import_take_local,
            diagnostics::diagnostics_frontend_log,
            diagnostics::diagnostics_info,
            diagnostics::diagnostics_set_verbose,
            diagnostics::diagnostics_export,
            diagnostics::diagnostics_clear,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                diagnostics::mark_clean_exit();
                app.state::<realtime::LiveBrowser>().shutdown();
                app.state::<browser::BrowserManager>().shutdown();
                app.state::<android::AndroidManager>().shutdown();
                harness::bg::stop_all();
            }
        });
}
