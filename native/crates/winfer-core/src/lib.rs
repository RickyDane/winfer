//! winfer's GPUI-free core, shared by the desktop app and the headless `winferd`.

// The saved state is one big `serde_json::json!` map, deeper than the default limit.
#![recursion_limit = "256"]

pub mod accounts_sync;
pub mod backend;
pub mod browser_host;
pub mod change_summary;
pub mod cloud;
pub mod connect;
pub mod connect_browser;
pub mod input_queue;
pub mod connect_devices;
pub mod connect_files;
pub mod connect_term;
pub mod convert;
pub mod devices;
pub mod diff;
pub mod ios_sim;
pub mod jarvis_policy;
pub mod folders;
pub mod git_logins;
pub mod groups;
pub mod hooks;
pub mod layout;
pub mod machine;
pub mod memory;
pub mod model;
pub mod observe;
pub mod os_update;
pub mod picture;
pub mod proactive;
pub mod question;
pub mod quota;
pub mod remote_updates;
pub mod reminders;
pub mod request;
pub mod review;
pub mod scrcpy;
pub mod screens;
pub mod settle;
pub mod setup;
pub mod thread_share;
pub mod transcripts;
pub mod usage;
pub mod usage_auth;
pub mod usage_share;
pub mod standby;
pub mod status;
pub mod teams;
pub mod terminal;
pub mod theme;
pub mod vault_sync;
pub mod version;
pub mod watchers;
pub mod winfer_os;
pub mod worktree_cleanup;

pub mod code {
    pub mod bg_note;
    pub mod chat_text;
    pub mod home_event;
    pub mod mobile;
    pub mod names;
    pub mod protocol;
    pub mod state;
    pub mod swarm;
    pub mod tool_summary;
    pub mod compaction;
}
