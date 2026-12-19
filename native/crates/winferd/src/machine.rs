//! The server's health for its row in the desktop's sidebar (`server.stats` in the mirror). Its
//! folders (`fs.list`, `git.clone`, the deploy key) are in `winfer_core::folders`.

use serde_json::Value;
pub use winfer_core::folders::*;

/// Load, CPU, memory, disk, uptime and battery: winfer's own reading (`winfer_core::machine`).
pub fn stats() -> Value {
    winfer_core::machine::stats()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_clones_after_the_repo() {
        assert_eq!(repo_name("https://github.com/RickyDane/winfer.git").as_deref(), Some("winfer"));
        assert_eq!(repo_name("git@github.com:org/tool.git").as_deref(), Some("tool"));
        assert_eq!(repo_name("https://example.com/x/y/").as_deref(), Some("y"));
        assert_eq!(repo_name("https://example.com/.."), None);
        assert!(looks_like_git_url("git@github.com:org/tool.git"));
        assert!(!looks_like_git_url("~/code"));
    }

    #[test]
    fn lists_folders_with_home_as_tilde() {
        let v = list("~");
        assert_eq!(v["path"], "~");
        assert!(v["dirs"].is_array());
        assert!(stats()["cpus"].as_u64().unwrap() >= 1);
    }
}

