//! One account of a running compaction (an agent replacing its conversation with a summary to
//! free up context) for the chat. Agents tell different parts of it: some stream the summary,
//! some hand it over afterwards or never, few say what the context is after it. The tracker
//! fills in what's missing from the clock and the usage reports, and keeps the result in the
//! saved transcript.
//!
//! On the wire a compaction is a `notice`, so a client that doesn't know it (an older phone app)
//! still shows its text, with the details under `compaction`; more about it follows as
//! `compaction_update`, which such a client ignores.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::event::{Compacted, Compaction};
use super::session::{CompactionEntry, Entry};

const DONE: &str = "Context compacted.";
/// A second "done" this soon after the first is the same compaction (Codex has two events for it).
const REPEAT: Duration = Duration::from_secs(2);

/// Tokens of what an agent sends besides the conversation (system prompt and tools), measured
/// off the main loop; unset until then, or when it can't be told.
pub type Setup = Arc<OnceLock<u64>>;

#[derive(Default)]
pub struct Tracker {
    run: Option<Run>,
    last: Option<Last>,
    /// A summary that came before anything else about its compaction.
    early: Option<String>,
}

struct Run {
    since: Instant,
    /// The context when it started, as last reported (0: unknown).
    context: u64,
    /// A smaller one reported since.
    smaller: Option<u64>,
    summary: String,
    setup: Setup,
}

/// The latest finished one.
struct Last {
    at: Instant,
    /// Its entry in the transcript.
    entry: usize,
    context: u64,
    /// Usage reports may still carry the context from before it.
    stale: bool,
}

fn running_line(before: Option<u64>) -> Value {
    json!({ "type": "notice", "text": "Compacting the conversation…", "compaction": { "state": "running", "before": before } })
}

fn done_line(e: &CompactionEntry) -> Value {
    json!({ "type": "notice", "text": DONE, "compaction": { "state": "done", "before": e.before, "after": e.after, "ms": e.ms, "summary": e.summary } })
}

fn failed_line(error: Option<&str>) -> Value {
    let text = match error {
        Some(e) => format!("Couldn't compact the context: {e}"),
        None => "Compacting stopped. Nothing was removed.".into(),
    };
    json!({ "type": "notice", "text": text, "compaction": { "state": "failed", "error": error } })
}

/// A backend's event as it is, for `--print --json`.
pub fn line(c: &Compaction) -> Value {
    match c {
        Compaction::Started => running_line(None),
        Compaction::Delta(text) => json!({ "type": "compaction_update", "text": text }),
        Compaction::Summary(text) => json!({ "type": "compaction_update", "summary": text }),
        Compaction::Done(d) => done_line(&CompactionEntry { before: d.before, after: d.after, ms: d.ms, summary: None }),
        Compaction::Failed(e) => failed_line(e.as_deref()),
    }
}

impl Tracker {
    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    /// What to tell the chat about `c`, if it's news. `context`: the tokens in use as last
    /// reported; `setup` is only called when a compaction starts.
    pub fn on(&mut self, c: Compaction, context: u64, transcript: &mut Vec<Entry>, setup: impl FnOnce() -> Setup) -> Option<Value> {
        match c {
            Compaction::Started => {
                if self.run.is_some() {
                    return None;
                }
                self.run = Some(Run { since: Instant::now(), context, smaller: None, summary: String::new(), setup: setup() });
                Some(running_line((context > 0).then_some(context)))
            }
            Compaction::Delta(text) => {
                self.run.as_mut()?.summary.push_str(&text);
                Some(line(&Compaction::Delta(text)))
            }
            Compaction::Summary(text) => {
                if let Some(run) = &mut self.run {
                    run.summary.clone_from(&text);
                } else if self.just_done() {
                    self.entry(transcript)?.summary = Some(text.clone());
                } else {
                    self.early = Some(text);
                    return None;
                }
                Some(line(&Compaction::Summary(text)))
            }
            Compaction::Done(d) => {
                if self.run.is_none() && self.just_done() {
                    return None;
                }
                Some(self.done(d, context, transcript))
            }
            Compaction::Failed(e) => {
                (self.run, self.early) = (None, None);
                // One line: it's shown beside the label.
                let e = e.map(|e| e.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|e| !e.is_empty());
                Some(failed_line(e.as_deref()))
            }
        }
    }

    fn done(&mut self, d: Compacted, context: u64, transcript: &mut Vec<Entry>) -> Value {
        // Some only say that it happened, once it's over.
        let run = self.run.take();
        let context = run.as_ref().map_or(context, |r| r.context);
        let setup = run.as_ref().and_then(|r| r.setup.get().copied());
        let entry = CompactionEntry {
            before: d.before.or((context > 0).then_some(context)),
            after: d
                .after
                .or_else(|| Some(d.kept? + setup?))
                .or_else(|| run.as_ref().and_then(|r| r.smaller)),
            ms: d.ms.or_else(|| run.as_ref().map(|r| r.since.elapsed().as_millis() as u64)),
            summary: run.map(|r| r.summary).or(self.early.take()).filter(|s| !s.trim().is_empty()),
        };
        let line = done_line(&entry);
        self.last = Some(Last { at: Instant::now(), entry: transcript.len(), context, stale: true });
        transcript.push(Entry { role: "notice".into(), text: DONE.into(), compaction: Some(entry), ..Default::default() });
        line
    }

    /// Its turn or its agent ended: one still running won't say how it went.
    pub fn close(&mut self) -> Option<Value> {
        self.run.take().map(|_| failed_line(None))
    }

    /// Takes a usage report's `context` and returns the one to go by: reports made right after a
    /// compaction can still carry the old one. The line is the size after it, once that's known.
    pub fn usage(&mut self, context: u64, transcript: &mut [Entry]) -> (u64, Option<Value>) {
        if let Some(run) = &mut self.run {
            if context > 0 && context < run.context {
                run.smaller = Some(context);
            }
            return (context, None);
        }
        let Some(last) = self.last.as_mut().filter(|l| l.stale) else { return (context, None) };
        let old = context == 0 || context == last.context;
        last.stale = old;
        let before = last.context;
        let Some(entry) = self.entry(transcript) else { return (context, None) };
        match entry.after {
            Some(after) if old => (after, None),
            None if !old && context < before => {
                entry.after = Some(context);
                (context, Some(json!({ "type": "compaction_update", "after": context })))
            }
            _ => (context, None),
        }
    }

    fn just_done(&self) -> bool {
        self.last.as_ref().is_some_and(|l| l.at.elapsed() < REPEAT)
    }

    fn entry<'a>(&self, transcript: &'a mut [Entry]) -> Option<&'a mut CompactionEntry> {
        transcript.get_mut(self.last.as_ref()?.entry)?.compaction.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tokens: u64) -> impl FnOnce() -> Setup {
        move || {
            let s = Setup::default();
            let _ = s.set(tokens);
            s
        }
    }

    fn unknown() -> Setup {
        Setup::default()
    }

    #[test]
    fn a_compaction_whose_agent_tells_all_but_the_whole_context() {
        // Claude Code: its count after leaves out the system prompt and tools, and its summary
        // comes last.
        let (mut t, mut log) = (Tracker::default(), Vec::new());
        let line = t.on(Compaction::Started, 59_460, &mut log, setup(59_000)).unwrap();
        assert_eq!(line["compaction"], json!({ "state": "running", "before": 59_460 }));
        assert!(t.on(Compaction::Started, 59_460, &mut log, unknown).is_none(), "it already runs");
        assert!(log.is_empty());
        let done = Compacted { before: Some(59_460), kept: Some(1_200), ms: Some(4_859), ..Default::default() };
        let line = t.on(Compaction::Done(done), 59_460, &mut log, unknown).unwrap();
        assert_eq!((line["type"].as_str(), line["text"].as_str()), (Some("notice"), Some("Context compacted.")));
        assert_eq!(line["compaction"], json!({ "state": "done", "before": 59_460, "after": 60_200, "ms": 4_859, "summary": null }));
        let line = t.on(Compaction::Summary("1. The goal".into()), 59_460, &mut log, unknown).unwrap();
        assert_eq!(line, json!({ "type": "compaction_update", "summary": "1. The goal" }));
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].compaction.as_ref().unwrap().summary.as_deref(), Some("1. The goal"));
        // The turn's result still has the context from before.
        assert_eq!(t.usage(59_460, &mut log), (60_200, None));
        assert_eq!(t.usage(60_371, &mut log), (60_371, None));
        assert_eq!(t.usage(59_460, &mut log), (59_460, None), "that's a real one now");
    }

    #[test]
    fn the_size_after_comes_from_the_next_usage_report() {
        let (mut t, mut log) = (Tracker::default(), Vec::new());
        t.on(Compaction::Started, 116_000, &mut log, unknown);
        let line = t.on(Compaction::Done(Compacted::default()), 116_000, &mut log, unknown).unwrap();
        assert!(line["compaction"]["after"].is_null() && line["compaction"]["ms"].is_u64());
        assert_eq!(t.usage(116_000, &mut log), (116_000, None));
        assert_eq!(t.usage(14_000, &mut log), (14_000, Some(json!({ "type": "compaction_update", "after": 14_000 }))));
        assert_eq!(t.usage(15_000, &mut log), (15_000, None), "only the first one");
        assert_eq!(log[0].compaction.as_ref().unwrap().after, Some(14_000));

        // Codex reports it before it says it's done, and says so twice.
        t.on(Compaction::Started, 90_000, &mut log, unknown);
        assert_eq!(t.usage(12_000, &mut log), (12_000, None));
        let line = t.on(Compaction::Done(Compacted::default()), 12_000, &mut log, unknown).unwrap();
        assert_eq!((&line["compaction"]["before"], &line["compaction"]["after"]), (&json!(90_000), &json!(12_000)));
        assert!(t.on(Compaction::Done(Compacted::default()), 12_000, &mut log, unknown).is_none());
        assert_eq!(log.len(), 2);
    }

    #[test]
    fn a_streamed_summary_is_kept_with_the_result() {
        let (mut t, mut log) = (Tracker::default(), Vec::new());
        assert!(t.on(Compaction::Delta("stray".into()), 0, &mut log, unknown).is_none());
        t.on(Compaction::Started, 50_000, &mut log, setup(8_000));
        t.on(Compaction::Delta("Half".into()), 50_000, &mut log, unknown);
        t.on(Compaction::Summary(String::new()), 50_000, &mut log, unknown);
        t.on(Compaction::Delta("The ".into()), 50_000, &mut log, unknown);
        assert_eq!(t.on(Compaction::Delta("goal".into()), 50_000, &mut log, unknown).unwrap(), json!({ "type": "compaction_update", "text": "goal" }));
        let line = t.on(Compaction::Done(Compacted { kept: Some(900), ..Default::default() }), 50_000, &mut log, unknown).unwrap();
        assert_eq!((&line["compaction"]["after"], &line["compaction"]["summary"]), (&json!(8_900), &json!("The goal")));
    }

    #[test]
    fn one_that_is_only_told_of_afterwards() {
        let (mut t, mut log) = (Tracker::default(), Vec::new());
        assert!(t.on(Compaction::Summary("The goal".into()), 50_000, &mut log, unknown).is_none());
        let line = t.on(Compaction::Done(Compacted::default()), 50_000, &mut log, unknown).unwrap();
        assert_eq!(line["compaction"], json!({ "state": "done", "before": 50_000, "after": null, "ms": null, "summary": "The goal" }));
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn one_that_fails_or_is_stopped_leaves_nothing_behind() {
        let (mut t, mut log) = (Tracker::default(), Vec::new());
        t.on(Compaction::Started, 50_000, &mut log, unknown);
        let line = t.on(Compaction::Failed(Some("The request\ntimed out.".into())), 50_000, &mut log, unknown).unwrap();
        assert_eq!(line["text"], "Couldn't compact the context: The request timed out.");
        assert_eq!(line["compaction"], json!({ "state": "failed", "error": "The request timed out." }));
        assert!(t.close().is_none(), "it said how it went");
        t.on(Compaction::Started, 50_000, &mut log, unknown);
        assert_eq!(t.close().unwrap()["compaction"], json!({ "state": "failed", "error": null }));
        assert!(!t.running() && log.is_empty());
        assert_eq!(t.usage(50_000, &mut log), (50_000, None));
    }
}
