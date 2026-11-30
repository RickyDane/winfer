//! Platform-neutral security policy for Jarvis's desktop mode and computer control
//! (docs/plans/jarvis-desktop.md, sections 2.5, 2.11, 4.1, 4.2 and 4.4).
//!
//! - [`classify`] sorts a proposed action (a winfer tool call or a `computer_*` action) into an
//!   [`ActionClass`] (4.1); shell text typed into panes goes through [`shell::classify_shell`].
//! - [`ApprovalBroker`] issues one-time grants bound to the exact action: the app confirms (click,
//!   or a spoken/written yes inside the answer window), never the model (`confirmed: true` is
//!   ignored). [`Turn`] tracks whether the turn read untrusted content (4.4).
//! - [`NeverTouchList`] is the never-touch list (4.2): blocked apps and sites are refused for every
//!   action, with no override.
//! - [`ActionLog`] keeps what Jarvis did, where, why and what the policy decided.
//! - [`CapabilityProfile`] says which tools the "Alles lokal" tier offers at all (2.11).
//! - [`Policy`] ties them together: [`Policy::check`] before asking, [`Policy::authorize`] right
//!   before executing.
//!
//! Scope (section 8, default 2): this applies to Jarvis/desktop mode and computer control only,
//! not to task agents working in panes. The desktop helper links this module and checks every
//! event against the actual target.

mod action;
mod approval;
mod capability;
mod class;
mod classify;
mod domain;
mod log;
mod never_touch;
mod policy;
pub mod shell;
mod text;

pub use action::{ComputerAction, ComputerKind, Fingerprint, PaneKind, ProposedAction, Target, ToolCall, ToolContext};
pub use approval::{
    ANSWER_WINDOW_MS, ApprovalBroker, ApprovalError, ConfirmReason, ConfirmRequest, GRANT_TTL_MS, Grant, GrantId, RequestId, Turn,
    parse_spoken_answer,
};
pub use capability::{CapabilityProfile, Tier};
pub use class::{ActionClass, Assessment, Channel, Effect, Requirement};
pub use classify::{classify, reads_untrusted};
pub use domain::{UrlInfo, host_matches, normalize_domain, parse_url};
pub use log::{ActionLog, DEFAULT_LOG_CAPACITY, LogDecision, LogEntry};
pub use never_touch::{BlockKind, BlockReason, Category, ListError, NeverTouchEntry, NeverTouchList, is_browser};
pub use policy::{Denial, Policy, Verdict};
