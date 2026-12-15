//! A compaction in a chat: the agent replacing the conversation so far with a summary of it, to
//! free up context. The harness tells of it as a notice with details, and more as it goes on.

use serde::Deserialize;

use super::state::now_ms;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Running,
    #[default]
    Done,
    Failed,
}

/// What a notice (or a saved transcript's entry) says of one.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub state: Phase,
    #[serde(default)]
    pub before: Option<u64>,
    #[serde(default)]
    pub after: Option<u64>,
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// Its summary shows up while it's written.
    #[serde(default)]
    pub streams: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compaction {
    pub phase: Phase,
    /// Context tokens before and after it, as far as known.
    pub before: Option<u64>,
    pub after: Option<u64>,
    /// When it started and ended here (unix ms; 0 and None in a saved chat).
    pub started: u64,
    pub ended: Option<u64>,
    /// How long it took.
    pub ms: Option<u64>,
    /// What the conversation was replaced with, as far as it's written; empty when the agent
    /// doesn't show it.
    pub summary: String,
    /// Why it failed; None when it was stopped.
    pub error: Option<String>,
    pub streams: bool,
    /// When the summary last grew, and how much of it showed then (see [`Compaction::shown`]).
    grew: (u64, usize),
}

/// How long new text takes to show (ms): deltas come in bursts, it reads as steady writing.
const WRITE_MS: f32 = 400.0;

impl Compaction {
    pub fn new(r: Report) -> Self {
        let started = if r.state == Phase::Running { now_ms() } else { 0 };
        Compaction { phase: r.state, before: r.before, after: r.after, started, ended: None, ms: r.ms, summary: r.summary.unwrap_or_default(), error: r.error, streams: r.streams, grew: (0, 0) }
    }

    pub fn running(&self) -> bool {
        self.phase == Phase::Running
    }

    /// More of the summary.
    pub fn write(&mut self, text: &str) {
        let now = now_ms();
        self.grew = (now, self.shown(now).len());
        self.summary.push_str(text);
    }

    /// Whether its summary was seen being written.
    pub fn written(&self) -> bool {
        self.grew.0 > 0
    }

    /// What's written of the summary at `now`.
    pub fn shown(&self, now: u64) -> &str {
        let (at, from) = self.grew;
        let (len, from) = (self.summary.len(), from.min(self.summary.len()));
        let t = (now.saturating_sub(at) as f32 / WRITE_MS).min(1.0);
        &self.summary[..self.summary.floor_char_boundary(from + ((len - from) as f32 * t) as usize)]
    }

    /// The running one is over, as `r` says.
    pub fn end(&mut self, r: Report) {
        let now = now_ms();
        self.phase = r.state;
        self.before = r.before.or(self.before);
        self.after = r.after;
        self.ended = Some(now);
        self.ms = r.ms.or(Some(now.saturating_sub(self.started)));
        self.error = r.error;
        if let Some(summary) = r.summary {
            self.summary = summary;
        }
    }

    /// What it freed: "116k → 14k tokens".
    pub fn sizes(&self) -> Option<String> {
        let (before, after) = (self.before?, self.after?);
        (after < before).then(|| format!("{} → {} tokens", short(before), short(after)))
    }

    /// In a line of text, for where there's no row for it (a phone, another agent reading along).
    pub fn text(&self) -> String {
        match (self.phase, self.sizes(), &self.error) {
            (Phase::Running, ..) => "Compacting the conversation…".into(),
            (Phase::Done, Some(sizes), _) => format!("Context compacted: {sizes}."),
            (Phase::Done, None, _) => "Context compacted.".into(),
            (Phase::Failed, _, Some(e)) => format!("Couldn't compact the context: {e}"),
            (Phase::Failed, _, None) => "Compacting stopped. Nothing was removed.".into(),
        }
    }
}

/// A context's size at a glance: "950", "4.7k", "116k", "1.2M".
pub fn short(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..9_950 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        9_950..999_500 => format!("{:.0}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_shows_as_if_written_steadily() {
        let mut c = Compaction::default();
        assert_eq!(c.shown(now_ms()), "");
        c.write("Ünder");
        let at = c.grew.0;
        assert_eq!(c.shown(at), "");
        assert_eq!(c.shown(at + 80), "", "not half a letter");
        assert_eq!(c.shown(at + 200), "Ün");
        assert_eq!(c.shown(at + 400), "Ünder");
        c.grew.0 = 1;
        c.write("way");
        assert_eq!(c.shown(c.grew.0), "Ünder", "goes on from there");
        // Started over: what was shown may be more than there is.
        c.summary.clear();
        assert_eq!(c.shown(c.grew.0), "");
    }

    #[test]
    fn sizes_are_short() {
        let shown: Vec<String> = [0, 999, 1_000, 4_684, 9_949, 9_950, 116_420, 999_499, 999_500, 1_240_000].into_iter().map(short).collect();
        assert_eq!(shown, ["0", "999", "1k", "4.7k", "9.9k", "10k", "116k", "999k", "1M", "1.2M"]);
        let c = |before, after| Compaction { before, after, ..Default::default() }.text();
        assert_eq!(c(Some(116_000), Some(14_200)), "Context compacted: 116k → 14k tokens.");
        // A small conversation under a big system prompt: nothing to boast about.
        assert_eq!(c(Some(59_460), Some(60_200)), "Context compacted.");
        assert_eq!(c(Some(59_460), None), "Context compacted.");
    }
}
