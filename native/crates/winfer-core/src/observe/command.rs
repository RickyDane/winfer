//! Spoken and typed commands about observing, German and English. Only a whole utterance is one
//! (the name and a "please" around it don't count).

use super::PauseFor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Pause(PauseFor),
    Resume,
    /// "Forget everything you saw."
    Forget,
}

const PAUSE: &[&str] = &[
    "schau nicht hin", "schau nicht mehr hin", "schau weg", "guck weg", "guck nicht hin", "nicht hinschauen", "nicht hingucken", "hör auf zu beobachten", "beobachte mich nicht", "beobachte mich nicht mehr", "beobachten pausieren", "pause beobachten", "pausiere das beobachten", "privatmodus", "privatmodus an",
    "stop watching", "stop watching me", "don't watch", "don't watch me", "don't look", "look away", "pause watching", "pause observation", "stop observing", "privacy mode", "privacy mode on",
];

const RESUME: &[&str] = &[
    "schau wieder hin", "du kannst wieder hinschauen", "du darfst wieder hinschauen", "guck wieder hin", "beobachte wieder", "beobachten fortsetzen", "privatmodus aus",
    "resume watching", "start watching again", "you can watch again", "you can look again", "watch again", "resume observation", "privacy mode off",
];

const FORGET: &[&str] = &[
    "vergiss alles was du gesehen hast", "alles vergessen was du gesehen hast", "vergiss was du gesehen hast", "forget everything you saw", "forget everything you've seen", "forget everything you have seen", "forget what you saw",
];

/// How long, said at the end of a pause command.
const FOR: &[(&str, PauseFor)] = &[
    ("für 15 minuten", PauseFor::Quarter), ("für fünfzehn minuten", PauseFor::Quarter), ("für eine viertelstunde", PauseFor::Quarter), ("for 15 minutes", PauseFor::Quarter), ("for fifteen minutes", PauseFor::Quarter),
    ("für 1 stunde", PauseFor::Hour), ("für eine stunde", PauseFor::Hour), ("eine stunde lang", PauseFor::Hour), ("for an hour", PauseFor::Hour), ("for one hour", PauseFor::Hour), ("for 1 hour", PauseFor::Hour),
    ("bis auf weiteres", PauseFor::UntilResumed), ("bis ich es sage", PauseFor::UntilResumed), ("until i say so", PauseFor::UntilResumed), ("until further notice", PauseFor::UntilResumed), ("until i tell you", PauseFor::UntilResumed),
];

fn words(text: &str) -> String {
    text.to_lowercase()
        .replace(['’', '`'], "'")
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty() && !["bitte", "please", "hey", "okay", "ok", "jarvis", "mal", "kurz", "jetzt", "now"].contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` as a command, if that's all it says. A pause without a time lasts 15 minutes.
pub fn command(text: &str) -> Option<Command> {
    let said = words(text);
    let is = |list: &[&str]| list.iter().any(|c| words(c) == said);
    if is(RESUME) {
        return Some(Command::Resume);
    }
    if is(FORGET) {
        return Some(Command::Forget);
    }
    if is(PAUSE) {
        return Some(Command::Pause(PauseFor::Quarter));
    }
    FOR.iter().find_map(|(tail, how)| {
        let head = said.strip_suffix(&words(tail))?.trim();
        PAUSE.iter().any(|c| words(c) == head).then_some(Command::Pause(*how))
    })
}
