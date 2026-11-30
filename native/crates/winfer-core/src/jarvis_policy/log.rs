//! The action log (plan 4.4): what Jarvis did or tried, where, why, and what the policy said.
//! In memory only, bounded; the bubble shows it.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use super::action::{ProposedAction, clip};
use super::class::{ActionClass, Assessment, Channel};

/// Entries kept by default.
pub const DEFAULT_LOG_CAPACITY: usize = 500;

/// What the policy decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LogDecision {
    /// Ran without asking.
    Allowed,
    /// The user was asked.
    Asked,
    /// Ran after the user's yes.
    Confirmed { channel: Channel },
    /// The user said no.
    Declined,
    /// Refused by the never-touch list.
    Blocked { reason: String },
    /// Not offered in this tier.
    NotOffered { reason: String },
    /// Refused for a missing, expired, reused or mismatched grant.
    Refused { reason: String },
}

/// One log line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Unix time, ms.
    pub at_ms: u64,
    pub tool: String,
    pub what: String,
    /// Where (app, window, address, pane).
    pub place: String,
    /// Why: the declared intent.
    pub intent: Option<String>,
    pub class: ActionClass,
    pub decision: LogDecision,
}

impl LogEntry {
    /// An entry for `action`; typed secrets are left out.
    pub fn new(action: &ProposedAction, assessment: Option<&Assessment>, decision: LogDecision, at_ms: u64) -> Self {
        let class = assessment.map_or(ActionClass::Safe, |a| a.class);
        Self {
            at_ms,
            tool: action.tool_name().to_string(),
            what: action.describe_what(class == ActionClass::EnterPassword),
            place: action.describe_where(),
            intent: action.intent().map(|s| clip(s, 200)),
            class,
            decision,
        }
    }
}

/// A bounded in-memory log, oldest first.
#[derive(Clone, Debug)]
pub struct ActionLog {
    capacity: usize,
    entries: VecDeque<LogEntry>,
}

impl Default for ActionLog {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_CAPACITY)
    }
}

impl ActionLog {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), entries: VecDeque::new() }
    }

    /// Adds an entry, dropping the oldest when full.
    pub fn push(&mut self, entry: LogEntry) {
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &LogEntry> {
        self.entries.iter()
    }

    /// The newest `n` entries, newest first.
    pub fn recent(&self, n: usize) -> Vec<&LogEntry> {
        self.entries.iter().rev().take(n).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::super::action::{ComputerAction, ComputerKind, Target};
    use super::super::class::Effect;
    use super::*;

    fn typed(n: u64) -> ProposedAction {
        ProposedAction::Computer(ComputerAction {
            kind: ComputerKind::Type,
            target: Target { app_name: Some("Safari".into()), url: Some("https://x.example/login".into()), label: Some("Passwort".into()), ..Default::default() },
            intent: format!("sign in {n}"),
            text: Some("hunter2".into()),
            args: serde_json::Value::Null,
        })
    }

    #[test]
    fn keeps_the_newest_and_hides_secrets() {
        let mut log = ActionLog::new(3);
        let a = Assessment { class: ActionClass::EnterPassword, effect: Effect::Change, reasons: vec![] };
        for i in 0..5 {
            log.push(LogEntry::new(&typed(i), Some(&a), LogDecision::Confirmed { channel: Channel::Click }, i));
        }
        assert_eq!(log.len(), 3);
        assert_eq!(log.entries().next().unwrap().at_ms, 2);
        let newest = log.recent(1)[0];
        assert_eq!(newest.at_ms, 4);
        assert_eq!(newest.intent.as_deref(), Some("sign in 4"));
        assert_eq!(newest.tool, "computer_type");
        assert!(newest.place.contains("Safari") && newest.place.contains("x.example"));
        assert!(!newest.what.contains("hunter2"));
        let json = serde_json::to_string(newest).unwrap();
        assert!(json.contains("\"kind\":\"confirmed\"") && !json.contains("hunter2"));
        log.clear();
        assert!(log.is_empty());
    }
}
