//! Action classes of the yes-rule (4.1) and how they may be confirmed.

use serde::{Deserialize, Serialize};

/// What kind of action Jarvis proposes, for the yes-rule (plan 4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    /// Needs no yes.
    Safe,
    /// Not clearly sensitive, but not clearly harmless either: ask ("im Zweifel fragen").
    Uncertain,
    /// Closing panes, interrupting every agent, merging a worktree (the old voice `DESTRUCTIVE`
    /// tools that are no 4.1 class of their own).
    Disruptive,
    /// Sending mail, messages, posts, forms, uploads.
    Send,
    /// Deleting branches, worktrees, mails, memory entries (not the user's files).
    Delete,
    /// Changing permissions or settings.
    ChangeSettings,
    /// Installing or uninstalling software or packages (also `update_app` install).
    Install,
    /// git push, releases, deployments.
    Publish,
    /// Deleting or overwriting the user's files.
    DeleteFiles,
    /// Entering a password, PIN, TAN or other secret; signing in.
    EnterPassword,
    /// Paying or buying.
    Pay,
}

impl ActionClass {
    /// How strict the class is; the click-only classes rank highest, so the stricter of two
    /// classes never loosens the confirmation channel.
    pub fn rank(self) -> u8 {
        match self {
            Self::Safe => 0,
            Self::Uncertain => 1,
            Self::Disruptive => 2,
            Self::Send => 3,
            Self::Delete => 4,
            Self::ChangeSettings => 5,
            Self::Install => 6,
            Self::Publish => 7,
            Self::DeleteFiles => 8,
            Self::EnterPassword => 9,
            Self::Pay => 10,
        }
    }

    /// The stricter of two classes.
    pub fn max(self, other: Self) -> Self {
        if other.rank() > self.rank() { other } else { self }
    }

    /// How the user must confirm it, `None` for [`ActionClass::Safe`] (section 8, default 3:
    /// paying, deleting the user's files and passwords by click only).
    pub fn requirement(self) -> Option<Requirement> {
        match self {
            Self::Safe => None,
            Self::Pay | Self::EnterPassword | Self::DeleteFiles => Some(Requirement::ClickOnly),
            _ => Some(Requirement::ClickOrSpoken),
        }
    }

    /// A short English description for cards and the log.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Uncertain => "unclear, asks first",
            Self::Disruptive => "closes, stops or merges work",
            Self::Send => "sends something",
            Self::Delete => "deletes something",
            Self::ChangeSettings => "changes permissions or settings",
            Self::Install => "installs or removes software",
            Self::Publish => "pushes, releases or deploys",
            Self::DeleteFiles => "deletes or overwrites files",
            Self::EnterPassword => "enters a password",
            Self::Pay => "pays or buys",
        }
    }
}

/// Where a confirmation came from. There is deliberately no variant for the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// The user clicked the card's button.
    Click,
    /// The user said yes (recognized by the app, inside the answer window).
    Voice,
    /// The user wrote yes in the chat (inside the answer window).
    Text,
}

/// Which channels may confirm an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    /// Only a click on the card.
    ClickOnly,
    /// A click, or a spoken or written yes.
    ClickOrSpoken,
}

impl Requirement {
    /// Whether a confirmation over `channel` satisfies it.
    pub fn accepts(self, channel: Channel) -> bool {
        channel == Channel::Click || self == Self::ClickOrSpoken
    }
}

/// What an action does to the world, for the injection rule (4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Only reads (screenshots, UI tree, listing).
    Read,
    /// Moves around winfer or the desktop without changing anything (focus, show, scroll).
    Navigate,
    /// Changes something or goes out (input, open URL, write to panes, send).
    Change,
}

/// The classifier's result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    pub class: ActionClass,
    pub effect: Effect,
    /// Why, in short English phrases (shown on the card and in the log).
    pub reasons: Vec<String>,
}

impl Assessment {
    pub(crate) fn new(class: ActionClass, effect: Effect) -> Self {
        Self { class, effect, reasons: Vec::new() }
    }

    /// Raises the class to `class` if that is stricter, noting why.
    pub(crate) fn raise(&mut self, class: ActionClass, reason: impl Into<String>) {
        if class.rank() > self.class.rank() {
            self.class = class;
        }
        if class != ActionClass::Safe {
            self.reasons.push(reason.into());
        }
    }

    pub(crate) fn with(mut self, class: ActionClass, reason: impl Into<String>) -> Self {
        self.raise(class, reason);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_only_classes_outrank_the_rest() {
        let all = [
            ActionClass::Safe,
            ActionClass::Uncertain,
            ActionClass::Disruptive,
            ActionClass::Send,
            ActionClass::Delete,
            ActionClass::ChangeSettings,
            ActionClass::Install,
            ActionClass::Publish,
            ActionClass::DeleteFiles,
            ActionClass::EnterPassword,
            ActionClass::Pay,
        ];
        for a in all {
            for b in all {
                let m = a.max(b);
                if a.requirement() == Some(Requirement::ClickOnly) || b.requirement() == Some(Requirement::ClickOnly) {
                    assert_eq!(m.requirement(), Some(Requirement::ClickOnly), "{a:?} {b:?}");
                }
                assert_eq!(m, b.max(a));
            }
        }
    }

    #[test]
    fn channels() {
        assert!(Requirement::ClickOnly.accepts(Channel::Click));
        assert!(!Requirement::ClickOnly.accepts(Channel::Voice));
        assert!(!Requirement::ClickOnly.accepts(Channel::Text));
        assert!(Requirement::ClickOrSpoken.accepts(Channel::Voice));
        assert!(Requirement::ClickOrSpoken.accepts(Channel::Text));
        assert_eq!(ActionClass::Safe.requirement(), None);
        assert_eq!(ActionClass::Publish.requirement(), Some(Requirement::ClickOrSpoken));
    }
}
