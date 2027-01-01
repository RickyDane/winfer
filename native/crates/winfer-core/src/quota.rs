//! An agent stopped by its provider's usage limit or quota, whoever the provider is: what its
//! error says, and when it resets.

use regex::Regex;
use std::sync::LazyLock;

/// What Claude Code, Codex and Antigravity (also Google's 429 `RESOURCE_EXHAUSTED`) say when the
/// plan's limit or quota is used up.
static STOP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(usage limit reached|you(?:'|’)?(?:ve| have)? hit your (?:[\w-]+ )?(?:[\w-]+ )?limit|5-hour limit reached|weekly limit reached|out of extra usage|usageLimitExceeded|usage_limit_reached|individual quota reached|(?:model|third-party|api|your) quota (?:reached|exceeded|exhausted)|quota (?:reached|exceeded)[.,:]? .{0,80}resets? in|exhausted your (?:\w+ )?(?:capacity|quota)|RESOURCE_EXHAUSTED \(code 429\)|429\b.{0,60}RESOURCE_EXHAUSTED|RESOURCE_EXHAUSTED\b.{0,60}\b429)"#).unwrap()
});
static AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)limit reached\|(\d{9,13})").unwrap());
static IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:resets?|try again|retry)\s+(?:in|after)\s+((?:\d+(?:\.\d+)?\s*(?:days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)[\s,]*(?:and\s+)?)+)").unwrap()
});
static DELAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?:quotaResetDelay|retryDelay)\\?"\s*:\s*\\?"([0-9dhms.]+)"#).unwrap());
static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([a-z]+)").unwrap());
static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)resets\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)").unwrap());

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuotaStop {
    /// How long until it resets (ms), when the text says.
    pub reset_in_ms: Option<f64>,
}

/// Whether an agent's error (or short reply) says its usage limit or quota stopped it.
pub fn is_quota_stop(text: &str) -> bool {
    STOP.is_match(text)
}

/// The stop `text` reports. `minute_of_day`: the local time now, for "resets 8:50am".
pub fn quota_stop(text: &str, now_ms: f64, minute_of_day: Option<u32>) -> Option<QuotaStop> {
    if !is_quota_stop(text) {
        return None;
    }
    let at = AT.captures(text).and_then(|c| c[1].parse::<f64>().ok()).map(|t| (if t < 1e11 { t * 1000.0 } else { t }) - now_ms);
    let span = || {
        let said = IN.captures(text).or_else(|| DELAY.captures(text))?;
        let total: f64 = PART.captures_iter(&said[1]).filter_map(|p| {
            let unit = match p[2].chars().next()?.to_ascii_lowercase() {
                'd' => 86_400_000.0,
                'h' => 3_600_000.0,
                'm' => 60_000.0,
                _ => 1000.0,
            };
            Some(p[1].parse::<f64>().ok()? * unit)
        }).sum();
        (total > 0.0).then_some(total)
    };
    let clock = || {
        let (c, now) = (CLOCK.captures(text)?, minute_of_day?);
        let hour = c[1].parse::<u32>().ok().filter(|h| (1..=12).contains(h))? % 12 + if c[3].eq_ignore_ascii_case("pm") { 12 } else { 0 };
        let minute = hour * 60 + c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        Some(f64::from((minute + 1440 - now % 1440) % 1440) * 60_000.0)
    };
    Some(QuotaStop { reset_in_ms: at.filter(|ms| *ms > 0.0).or_else(span).or_else(clock) })
}

/// Whose quota it is, by the model spec ("agy/gemini-4") or provider id.
pub fn vendor(model: &str) -> &'static str {
    let model = model.to_ascii_lowercase();
    match model.split('/').next().unwrap_or_default() {
        "claude" => "Claude",
        "codex" | "chatgpt" => "Codex",
        "agy" if model.contains("gemini") || model == "agy" => "Gemini",
        "agy" => "Antigravity",
        "grok" => "Grok",
        _ if model.contains("gemini") => "Gemini",
        _ if model.starts_with("gpt") => "Codex",
        _ => "Provider",
    }
}

/// "73h 58m", "40m": a wait, rounded up to the minute.
pub fn wait_text(ms: f64) -> String {
    let minutes = (ms.max(0.0) / 60_000.0).ceil() as u64;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_800_000_000_000.0;
    const AGY: &str = "Antigravity stopped: I1130 error: Individual quota reached. Contact your administrator to enable overages. Resets in 73h57m49s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429)\",\"full_error\":\"...\"}";

    fn reset(text: &str) -> Option<f64> {
        quota_stop(text, NOW, Some(8 * 60 + 36)).expect(text).reset_in_ms
    }

    #[test]
    fn antigravity_quota() {
        let ms = reset(AGY).unwrap();
        assert_eq!(ms, (73.0 * 3600.0 + 57.0 * 60.0 + 49.0) * 1000.0);
        assert_eq!(wait_text(ms), "73h 58m");
        assert_eq!(reset("Third-party quota reached"), None);
        assert_eq!(reset(r#"error: 429 RESOURCE_EXHAUSTED {"retryDelay":"90s"}"#), Some(90_000.0));
        assert_eq!(reset(r#"AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429)"}"#), None);
    }

    #[test]
    fn claude_limits() {
        // 8:36 now.
        assert_eq!(reset("You've hit your 5-hour limit · resets 8:50am (Europe/Berlin)"), Some(14.0 * 60_000.0));
        assert_eq!(reset("You've hit your limit · resets 3pm (Europe/Berlin)"), Some((6.0 * 60.0 + 24.0) * 60_000.0));
        assert_eq!(reset("You've hit your 5-hour limit · resets 1:30am"), Some((16.0 * 60.0 + 54.0) * 60_000.0));
        assert_eq!(reset("Claude AI usage limit reached|1800000600"), Some(600_000.0));
        // A day or date needs the account's own reading.
        assert_eq!(reset("You've hit your weekly limit · resets Mon 9am"), None);
    }

    #[test]
    fn codex_limits() {
        assert_eq!(reset("Codex: You've hit your usage limit. Upgrade to Pro or try again in 3 days 2 hours 5 minutes."), Some((74.0 * 60.0 + 5.0) * 60_000.0));
        assert_eq!(reset("You've hit your usage limit. Upgrade to Pro or try again later."), None);
        assert_eq!(reset(r#"Codex: {"codexErrorInfo":"usageLimitExceeded"}"#), None);
    }

    #[test]
    fn other_errors_are_not_stops() {
        for text in ["API Error: 500 Internal server error", "Prompt is too long", "context limit reached", "ENOSPC: disk quota exceeded", "You hit your stride", "grep found RESOURCE_EXHAUSTED in api.rs", "Not logged in · Please run /login"] {
            assert!(!is_quota_stop(text), "{text}");
        }
    }

    #[test]
    fn vendors() {
        assert_eq!(vendor("agy/gemini-4-neon"), "Gemini");
        assert_eq!(vendor("agy"), "Gemini");
        assert_eq!(vendor("grok/gemini-4-neon"), "Grok");
        assert_eq!(vendor("agy/claude-sonnet"), "Antigravity");
        assert_eq!(vendor("claude/opus"), "Claude");
        assert_eq!(vendor("codex/gpt-6"), "Codex");
    }
}
