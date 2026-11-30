//! CI runs watched with the `watch` tool (`gh run watch`): their result is told apart from
//! other watchers', so a failure can be louder than a success.

use super::Source;

const GH_WATCH: &str = "gh run watch";
const REPORT: &str = "[winfer] Watcher ";

/// Where `gh run watch` ends in `cmd`.
fn gh_watch_end(cmd: &str) -> Option<usize> {
    cmd.match_indices(GH_WATCH).map(|(at, m)| at + m.len()).find(|&end| cmd[end..].chars().next().is_none_or(|c| c.is_whitespace() || ";&|)".contains(c)))
}

/// A watcher's command as it's run: `gh run watch` gets `--exit-status`, without which it
/// succeeds whatever the run does.
pub fn watch_command(cmd: &str) -> String {
    match gh_watch_end(cmd) {
        Some(end) if !cmd.contains("--exit-status") => format!("{} --exit-status{}", &cmd[..end], &cmd[end..]),
        _ => cmd.to_string(),
    }
}

/// Whether a CI watcher's run passed: what `gh` printed about it, else the exit code. None for
/// other watchers, and while nothing tells.
pub fn passed(cmd: &str, exit: Option<i32>, output: &str) -> Option<bool> {
    gh_watch_end(cmd)?;
    // "Run CI (123) completed with 'success'", also "has already completed with '…'".
    let conclusion = output.rsplit_once("completed with '").and_then(|(_, rest)| rest.split_once('\'')).map(|(c, _)| c);
    match conclusion {
        Some(c) => Some(matches!(c, "success" | "skipped" | "neutral")),
        None => exit.map(|code| code == 0 && cmd.contains("--exit-status")).filter(|ok| *ok || exit != Some(0)),
    }
}

/// The mark a CI watcher's report carries right after "Watcher".
pub fn mark(passed: Option<bool>) -> &'static str {
    match passed {
        Some(true) => "[CI passed] ",
        Some(false) => "[CI failed] ",
        None => "",
    }
}

/// What a watcher's report is about, by how it starts (its output can't change that).
pub fn source_of_report(text: &str) -> Option<Source> {
    let rest = text.strip_prefix(REPORT)?;
    Some(if rest.starts_with(mark(Some(true))) {
        Source::CiPassed
    } else if rest.starts_with(mark(Some(false))) {
        Source::CiFailed
    } else {
        Source::Watcher
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_run_watch_gets_an_exit_status() {
        assert_eq!(watch_command("gh run watch 123"), "gh run watch --exit-status 123");
        assert_eq!(watch_command("cd api && gh run watch; echo done"), "cd api && gh run watch --exit-status; echo done");
        assert_eq!(watch_command("gh run watch 1 --exit-status"), "gh run watch 1 --exit-status");
        assert_eq!(watch_command("gh run watching"), "gh run watching");
        assert_eq!(watch_command("make test"), "make test");
    }

    #[test]
    fn the_result_is_read_from_gh() {
        let cmd = "gh run watch --exit-status 1";
        assert_eq!(passed(cmd, Some(0), "✓ build\nRun CI (1) completed with 'success'"), Some(true));
        assert_eq!(passed(cmd, Some(1), "Run CI (1) completed with 'failure'"), Some(false));
        assert_eq!(passed("gh run watch 1; echo", Some(0), "Run CI (1) has already completed with 'cancelled'"), Some(false));
        assert_eq!(passed(cmd, Some(0), ""), Some(true));
        assert_eq!(passed(cmd, Some(1), "HTTP 401"), Some(false));
        assert_eq!(passed("gh run watch 1; echo", Some(0), ""), None, "the exit code is echo's");
        assert_eq!(passed(cmd, None, ""), None);
        assert_eq!(passed("make", Some(1), ""), None);
    }

    #[test]
    fn reports_say_what_they_are() {
        assert_eq!(source_of_report("[winfer] Watcher [CI passed] w1 (`x`) exited"), Some(Source::CiPassed));
        assert_eq!(source_of_report("[winfer] Watcher w1 (`x`) exited. Last output:\n[CI failed] "), Some(Source::Watcher));
        assert_eq!(source_of_report("[winfer] Reminder: x"), None);
    }
}
