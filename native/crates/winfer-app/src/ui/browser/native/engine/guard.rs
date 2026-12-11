//! Chromium runs in the app's process: if it can't start on a machine, it takes winfer with it,
//! every time. After two such starts in a row the panel uses the headless browser, until an
//! update brings another Chromium.

use std::path::{Path, PathBuf};

const TRIES: u32 = 2;

fn file(dir: &Path) -> PathBuf {
    dir.join("starting")
}

/// How many starts of this version didn't get through.
fn failed(dir: &Path) -> u32 {
    let text = std::fs::read_to_string(file(dir)).unwrap_or_default();
    text.trim().split_once(' ').filter(|(version, _)| *version == env!("CARGO_PKG_VERSION")).and_then(|(_, n)| n.parse().ok()).unwrap_or(0)
}

pub fn tripped(dir: &Path) -> bool {
    failed(dir) >= TRIES
}

pub fn starting(dir: &Path) {
    count(dir, failed(dir) + 1);
}

/// Takes back one [`starting`]: it got this far, and starts in earnest later.
pub fn loaded(dir: &Path) {
    count(dir, failed(dir).saturating_sub(1));
}

fn count(dir: &Path, failed: u32) {
    _ = std::fs::write(file(dir), format!("{} {failed}", env!("CARGO_PKG_VERSION")));
}

/// It runs, or ended as it should.
pub fn fine(dir: &Path) {
    _ = std::fs::remove_file(file(dir));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_bad_starts_in_a_row_are_enough() {
        let dir = std::env::temp_dir().join(format!("wf-engine-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        starting(&dir);
        assert!(!tripped(&dir));
        fine(&dir);
        for _ in 0..2 {
            starting(&dir);
            loaded(&dir);
        }
        starting(&dir);
        assert!(!tripped(&dir), "loading it isn't a bad start");
        starting(&dir);
        assert!(tripped(&dir));
        std::fs::write(file(&dir), "0.0.1 5").unwrap();
        assert!(!tripped(&dir), "another version's");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
