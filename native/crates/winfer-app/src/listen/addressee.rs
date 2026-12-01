//! "Bin ich gemeint?" (plan 2.6): a score from 0 to 1 for whether an utterance was said to
//! Jarvis, from rules and simple words of its transcript plus what the app knows about the moment.
//! Pure and local: no network, no model. German and English. The labelled sentences in
//! `sentences.tsv` are its test set.

use crate::wake::detect::{sounds_like, words};
use serde::{Deserialize, Serialize};

/// At least this: offer it silently in the bubble. Below: forget it.
pub const OFFER: f32 = 0.60;

/// What the app knows about the moment an utterance was said.
#[derive(Clone, Copy, Debug, Default)]
pub struct Moment<'a> {
    /// It began in the follow-up window after Jarvis answered or asked.
    pub follow_up: bool,
    /// winfer was audible and the user didn't talk over it.
    pub playback: bool,
    /// Clearly quieter than the user's voice usually is.
    pub quiet: bool,
    /// People are going back and forth: the quiet before it was short, or several utterances not
    /// for Jarvis came just before.
    pub turn_taking: bool,
    /// What Jarvis last said (to notice his own words coming back).
    pub said_by_jarvis: &'a str,
    /// The wake phrase: its last word is Jarvis's name.
    pub phrase: &'a str,
    /// winfer's terms and the open workspaces (`ears::context_terms`).
    pub terms: &'a [String],
}

/// What spoke for and against, without any of the text: what a correction keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Signals {
    /// Jarvis's name, used to address him.
    pub named: bool,
    /// His name, only talked about.
    pub mentioned: bool,
    pub follow_up: bool,
    pub request: bool,
    pub question: bool,
    /// Distinct winfer terms in it.
    pub terms: u8,
    /// Addressed to somebody else by name.
    pub other_name: bool,
    pub third_person: bool,
    pub chatter: bool,
    pub turn_taking: bool,
    pub playback: bool,
    pub quiet: bool,
    pub echo: bool,
    pub words: u16,
}

const DETERMINERS: &[&str] = &[
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "mit", "über", "von", "vom", "beim", "zum", "für", "unser", "unsere", "unserem", "mein", "meine", "meinem", "dein", "deinem", "nennen", "heißt", "the", "a", "an", "with", "about", "of", "for", "this", "that", "our", "my", "your", "called", "named",
];
/// Words that may come before the name when it addresses him.
const GREETINGS: &[&str] = &["hey", "hay", "hei", "hej", "heh", "ey", "hi", "hallo", "hello", "moin", "servus", "tach", "ok", "okay", "yo", "du", "also", "und", "so", "danke", "thanks", "bitte", "please", "morgen", "na"];
/// After the name without a comma, these make it the subject of a statement.
const THIRD_VERBS: &[&str] = &["ist", "hat", "kann", "wird", "soll", "sollte", "will", "war", "macht", "sagt", "meint", "muss", "könnte", "würde", "versteht", "hört", "is", "has", "can", "will", "does", "was", "says", "would", "should", "could", "isn't", "isnt", "doesn't", "doesnt", "keeps", "just", "really"];
/// Skipped to find what a sentence starts with.
const FILLERS: &[&str] = &["hey", "hallo", "hi", "ok", "okay", "also", "und", "so", "dann", "mal", "bitte", "please", "ähm", "äh", "um", "uh", "oh", "ach", "and", "then", "now", "jetzt", "ja", "nein", "yes", "no"];
/// Imperatives a request starts with.
const IMPERATIVES: &[&str] = &[
    "zeig", "zeige", "öffne", "öffnet", "starte", "start", "mach", "mache", "stopp", "stoppe", "schließ", "schließe", "merge", "merg", "mergen", "committe", "pushe", "lies", "lese", "sag", "sage", "gib", "prüf", "prüfe", "check", "checke", "such", "suche", "erstelle", "erzeuge", "lösch", "lösche", "beende", "brich", "frag", "frage", "fass", "fasse", "erklär", "erkläre", "schick", "schicke", "erinner", "erinnere", "merk", "wechsel", "wechsle", "zoome", "archiviere", "aktualisiere", "installiere", "führ", "führe", "lass", "leg", "setz", "setze", "räum",
    "show", "open", "run", "tell", "give", "create", "close", "delete", "kill", "read", "find", "search", "list", "summarize", "summarise", "explain", "remind", "switch", "add", "remove", "ask", "send", "cancel", "pause", "resume", "restart", "fix", "write", "stop", "make", "let's",
];
const REQUEST_PHRASES: &[&str] = &["kannst du", "könntest du", "würdest du", "magst du", "kannste", "ich möchte dass du", "ich will dass du", "can you", "could you", "would you", "will you", "i want you to", "i need you to"];
const INTERROGATIVES: &[&str] = &[
    "was", "wie", "wer", "wo", "wann", "warum", "wieso", "weshalb", "welche", "welcher", "welches", "welchen", "wieviel", "wieviele", "gibt", "läuft", "laufen", "ist", "sind", "hat", "haben", "braucht", "brauchen", "what", "what's", "whats", "how", "how's", "which", "where", "when", "why", "who", "who's", "is", "are", "did", "does", "do", "has", "have", "any",
];
const TERMS: &[&str] = &[
    "agent", "agents", "agenten", "pane", "panes", "task", "tasks", "aufgabe", "aufgaben", "workspace", "workspaces", "worktree", "worktrees", "branch", "branches", "merge", "mergen", "gemerged", "commit", "commits", "diff", "push", "pull", "rebase", "build", "builds", "test", "tests", "terminal", "browser", "winfer", "claude", "codex", "gemini", "opus", "sonnet", "haiku", "review", "reviews", "limit", "usage", "orchestrator", "repo", "repository",
];
/// Common first names and the ways people call each other: used as an address, they mean somebody
/// else is spoken to.
const PEOPLE: &[&str] = &[
    "anna", "lena", "marie", "julia", "sarah", "sara", "laura", "lisa", "sophie", "hannah", "emma", "mia", "lea", "jana", "nina", "max", "paul", "leon", "lukas", "lucas", "jonas", "tim", "tom", "felix", "ben", "jan", "julian", "david", "michael", "micha", "thomas", "stefan", "andreas", "peter", "klaus", "markus", "martin", "daniel", "alex", "chris", "john", "mike", "james", "olivia", "noah", "liam", "kevin", "mom", "mum", "dad", "mama", "papa", "mutti", "vati", "schatz", "babe", "honey", "bro", "alter", "digga", "leute", "guys", "mate", "dude",
];
const THIRD_PRONOUNS: &[&str] = &["er", "sie", "he", "she", "they"];
const NARRATIVE_VERBS: &[&str] = &["hat", "haben", "ist", "sind", "war", "waren", "meinte", "meint", "sagt", "sagte", "wollte", "said", "says", "told", "was", "were", "has", "had", "thinks", "wants", "did"];
const PEOPLE_PHRASES: &[&str] = &["der typ", "die frau", "mein chef", "meine chefin", "mein kollege", "meine kollegin", "my boss", "my colleague", "this guy", "that guy"];
const CHATTER: &[&str] = &[
    "weißt du", "weisst du", "you know", "i mean", "ich mein", "ich meine", "haha", "hahaha", "lol", "genau", "stimmt", "krass", "na ja", "naja", "echt jetzt", "keine ahnung", "voll", "yeah", "oh man", "oh mann", "ach so", "achso", "ich habe gestern", "ich hab gestern", "gestern", "yesterday", "letzte woche", "last week", "letztes wochenende", "last weekend", "ich war", "i was", "wir waren", "we were", "we went",
];

/// The text's words, lowercased, and the punctuation between them.
struct Heard<'a> {
    text: &'a str,
    words: Vec<(String, usize, usize)>,
    /// With apostrophes kept, for the lexicons.
    lower: Vec<String>,
}

impl<'a> Heard<'a> {
    fn new(text: &'a str) -> Self {
        let words = words(text);
        let lower = words.iter().map(|&(_, s, e)| text[s..e].to_lowercase().replace('’', "'")).collect();
        Self { text, words, lower }
    }

    /// Whether a sentence ends or pauses between word `i` and the one after it (or the text ends).
    fn break_after(&self, i: usize) -> bool {
        let end = self.words[i].2;
        match self.words.get(i + 1) {
            Some(next) => self.text[end..next.1].contains([',', '.', '!', '?', ':', ';']),
            None => true,
        }
    }

    fn asked(&self) -> bool {
        self.text.trim_end().ends_with('?')
    }

    fn has(&self, phrase: &str) -> bool {
        let n = phrase.split(' ').count();
        self.lower.windows(n).any(|w| w.iter().map(String::as_str).eq(phrase.split(' ')))
    }

    /// The index of the first word that isn't a filler (or in `skip`).
    fn opening(&self, skip: &[usize]) -> Option<usize> {
        (0..self.lower.len()).find(|i| !skip.contains(i) && !FILLERS.contains(&self.lower[*i].as_str()))
    }
}

/// Jarvis's name: the wake phrase's last word.
pub fn name_of(phrase: &str) -> String {
    words(phrase).pop().map_or_else(|| "jarvis".into(), |w| w.0)
}

/// The wake phrase's words before the final name word (e.g. `["good", "morning"]` for `"Good morning Jarvis"`).
fn phrase_prefix_words(phrase: &str) -> Vec<String> {
    let mut w: Vec<String> = words(phrase).into_iter().map(|(w, ..)| w).collect();
    if !w.is_empty() {
        w.pop();
    }
    w
}

fn is_greeting_or_prefix(lower: &str, norm: &str, prefix: &[String]) -> bool {
    GREETINGS.contains(&lower) || prefix.iter().any(|p| sounds_like(norm, p))
}

/// The indices of the words that are the name used as an address, and whether it was (only)
/// talked about.
fn names(h: &Heard, name: &str, prefix: &[String]) -> (Vec<usize>, bool) {
    let mut addressed = Vec::new();
    let mut mentioned = false;
    for i in 0..h.words.len() {
        let (word, start, end) = &h.words[i];
        let raw = h.text[*start..*end].to_lowercase();
        let possessive = raw.contains(['\'', '’']) && word.strip_suffix('s').is_some_and(|w| sounds_like(w, name));
        // "Jarvisplan", "Jarvis-Plan", "Jarvis's".
        let compound = word.len() > name.len() + 2 && word.starts_with(name);
        if !(sounds_like(word, name) || possessive || compound) {
            continue;
        }
        let hyphenated = h.text[*end..].strip_prefix('-').is_some_and(|r| r.starts_with(char::is_alphanumeric));
        if possessive || compound || hyphenated {
            mentioned = true;
            continue;
        }
        let before = i.checked_sub(1).map(|p| (h.lower[p].as_str(), h.words[p].0.as_str()));
        let broken_before = i == 0 || h.break_after(i - 1);
        // Only greetings (or wake-phrase prefix words) before it, back to the start or a break.
        let greeted = (0..i)
            .rev()
            .take_while(|&p| !h.break_after(p))
            .chain((0..i).rev().find(|&p| h.break_after(p)))
            .all(|p| h.break_after(p) || is_greeting_or_prefix(&h.lower[p], &h.words[p].0, prefix));
        let broken_after = h.break_after(i);
        let last = i + 1 == h.words.len();
        let request = request(h, &[i]);
        let is_address = if !broken_before && before.is_some_and(|(b, _)| DETERMINERS.contains(&b)) {
            last && request
        } else if broken_before || greeted {
            // "Jarvis can you …" speaks to him; "Jarvis can do that" speaks of him.
            let to_him = h.lower.get(i + 2).is_some_and(|n| n == "you" || n == "du");
            broken_after || h.asked() || to_him || !h.lower.get(i + 1).is_some_and(|n| THIRD_VERBS.contains(&n.as_str()))
        } else if last {
            // "…, Jarvis" without the comma.
            request || h.asked() || before.is_some_and(|(b, n)| is_greeting_or_prefix(b, n, prefix))
        } else {
            // "kannst du mal, Jarvis, …" without commas.
            request && before.is_some_and(|(b, _)| ["du", "mal", "you"].contains(&b))
        };
        if is_address {
            addressed.push(i);
        } else {
            mentioned = true;
        }
    }
    let mentioned = mentioned && addressed.is_empty();
    (addressed, mentioned)
}

fn request(h: &Heard, name_at: &[usize]) -> bool {
    h.opening(name_at).is_some_and(|i| IMPERATIVES.contains(&h.lower[i].as_str())) || REQUEST_PHRASES.iter().any(|p| h.has(p)) || h.lower.iter().any(|w| w == "bitte" || w == "please")
}

fn other_name(h: &Heard, name: &str) -> bool {
    let person = |i: usize| PEOPLE.contains(&h.lower[i].as_str()) && !sounds_like(&h.words[i].0, name);
    let Some(last) = h.lower.len().checked_sub(1) else { return false };
    let first = h.opening(&[]).unwrap_or(0);
    let calls = person(first) && (h.break_after(first) || h.lower.get(first + 1).is_some_and(|n| ["kannst", "hast", "bist", "willst", "can", "did", "do", "are", "have", "will", "was", "wie", "what", "how", "du", "you", "schau", "guck", "look"].contains(&n.as_str())));
    calls || (last > 0 && person(last) && h.break_after(last - 1))
}

/// Whether most of what was heard is what Jarvis just said.
fn echo(h: &Heard, said: &str) -> bool {
    // Jarvis's own brief wake replies ("Hmm?", "Yes, sir?", "Hm?", "Ja, Sir?") are 1–2 words:
    // recognize them explicitly so STT never mistakes them for user speech.
    if crate::spoken::is_wake_reply_echo(h.text) {
        return true;
    }
    // Short ones share their words with any answer ("which agents are running").
    if h.words.len() < 5 || said.is_empty() {
        return false;
    }
    let said = format!(" {} ", words(said).into_iter().map(|w| w.0).collect::<Vec<_>>().join(" "));
    // By word pairs: single common words are in any two texts.
    let pairs = h.words.windows(2).filter(|w| said.contains(&format!(" {} {} ", w[0].0, w[1].0))).count();
    pairs * 10 >= (h.words.len() - 1) * 7
}

/// What speaks for and against `text` having been said to Jarvis.
pub fn signals(text: &str, m: &Moment) -> Signals {
    let h = Heard::new(text);
    let name = name_of(m.phrase);
    let prefix = phrase_prefix_words(m.phrase);
    let (at, mentioned) = names(&h, &name, &prefix);
    let phrase_words: Vec<String> = words(m.phrase).into_iter().map(|w| w.0).collect();
    let mut extra: Vec<String> = Vec::new();
    for t in m.terms {
        // Workspace names and the like; the multi-word defaults are covered by [`TERMS`].
        let w = words(t);
        if let [(w, ..)] = w.as_slice()
            && w.chars().count() >= 3
            && !sounds_like(w, &name)
            && !phrase_words.contains(w)
            && !["home", "task", "fish", "sol", "terra", "luna", "focus", "zoom"].contains(&w.as_str())
        {
            extra.push(w.clone());
        }
    }
    let mut terms: Vec<&str> = h.words.iter().map(|w| w.0.as_str()).filter(|w| TERMS.contains(w) || extra.iter().any(|e| e == w)).collect();
    terms.sort_unstable();
    terms.dedup();
    let opening = h.opening(&at);
    Signals {
        named: !at.is_empty(),
        mentioned,
        follow_up: m.follow_up,
        request: request(&h, &at),
        question: h.asked() || opening.is_some_and(|i| INTERROGATIVES.contains(&h.lower[i].as_str())),
        terms: terms.len().min(u8::MAX as usize) as u8,
        other_name: other_name(&h, &name),
        third_person: h.lower.windows(2).any(|w| THIRD_PRONOUNS.contains(&w[0].as_str()) && NARRATIVE_VERBS.contains(&w[1].as_str())) || PEOPLE_PHRASES.iter().any(|p| h.has(p)),
        chatter: CHATTER.iter().any(|p| h.has(p)),
        turn_taking: m.turn_taking,
        playback: m.playback,
        quiet: m.quiet,
        echo: echo(&h, m.said_by_jarvis),
        words: h.words.len().min(u16::MAX as usize) as u16,
    }
}

/// The score the signals add up to.
pub fn score_of(s: &Signals) -> f32 {
    if s.echo || s.words == 0 {
        return 0.0;
    }
    let when = |on: bool, by: f32| if on { by } else { 0.0 };
    let asked = match (s.request, s.question) {
        (true, true) => 0.35,
        (true, false) => 0.25,
        (false, true) => 0.20,
        (false, false) => 0.0,
    };
    let terms = match s.terms {
        0 => 0.0,
        1 => 0.20,
        _ => 0.30,
    };
    let in_favour = (0.20 + when(s.named, 0.75) + when(s.follow_up, 0.65) + asked + terms).min(1.0);
    // Signs of a conversation with others don't count against somebody who called him by name.
    let others = if s.named {
        0.0
    } else {
        when(s.third_person, 0.25) + when(s.chatter, 0.20) + when(s.turn_taking, 0.20) + when(s.mentioned, 0.20) + when(s.words > 30, 0.15) + when(s.words <= 1 && !s.follow_up, 0.15)
    };
    let against = others + when(s.other_name, 0.45) + when(s.playback, 0.35) + when(s.quiet, 0.20);
    // Rounded: the thresholds are decimals.
    (((in_favour - against).clamp(0.0, 1.0)) * 100.0).round() / 100.0
}

/// The utterance without the name that addresses him ("Jarvis, stopp" → "stopp").
pub fn without_name(text: &str, phrase: &str) -> String {
    let h = Heard::new(text);
    let prefix = phrase_prefix_words(phrase);
    let (at, _) = names(&h, &name_of(phrase), &prefix);
    h.words
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            !at.contains(i)
                && !(at.iter().any(|a| a > i)
                    && is_greeting_or_prefix(&h.lower[*i], &h.words[*i].0, &prefix)
                    && !["danke", "thanks"].contains(&h.lower[*i].as_str()))
        })
        .map(|(_, &(_, s, e))| &text[s..e])
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::ears;

    /// The test sentences: `expect`, the moment's flags, the sentence.
    const SENTENCES: &str = include_str!("sentences.tsv");

    fn terms() -> Vec<String> {
        ears::context_terms("Hey Jarvis", &["Kundenportal".into(), "api".into()])
    }

    fn judge(text: &str, flags: &str, terms: &[String]) -> (Signals, f32) {
        let has = |f: &str| flags.split(',').any(|x| x == f);
        let m = Moment { follow_up: has("follow"), playback: has("playback"), quiet: has("quiet"), turn_taking: has("turns"), said_by_jarvis: "Two agents are running right now, and the build is green.", phrase: "Hey Jarvis", terms };
        let s = signals(text, &m);
        (s, score_of(&s))
    }

    /// `answer`: at the normal threshold; `offer`: shown, not answered; `ignore`: dropped.
    #[test]
    fn the_test_sentences_land_where_expected() {
        let terms = terms();
        let mut wrong = Vec::new();
        let mut count = 0;
        for line in SENTENCES.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut parts = line.split('\t');
            let (Some(expect), Some(flags), Some(text)) = (parts.next(), parts.next(), parts.next()) else { panic!("malformed line: {line}") };
            count += 1;
            let (s, score) = judge(text, flags, &terms);
            let got = if score >= 0.85 { "answer" } else if score >= OFFER { "offer" } else { "ignore" };
            if got != expect {
                wrong.push(format!("{text:?} [{flags}] expected {expect}, got {got} ({score}) {s:?}"));
            }
        }
        assert!(count >= 90, "{count}");
        assert!(wrong.is_empty(), "{} of {count}:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn the_name_is_an_address_or_a_mention() {
        let address = |t: &str| judge(t, "-", &[]).0.named;
        for t in ["Jarvis", "Jarvis, öffne den Browser", "hey Jarvis what's up", "Danke, Jarvis.", "stopp Jarvis", "Jarvis ist der Build fertig?", "okay jarvis zeig mir die Tasks"] {
            assert!(address(t), "{t}");
        }
        for t in ["der Jarvis-Plan ist fertig", "ich arbeite am Jarvisplan", "Jarvis ist echt praktisch", "the Jarvis feature ships next week", "Jarvis's voice is nice", "we talked about Jarvis", "gestern hat Jarvis einfach geantwortet"] {
            let s = judge(t, "-", &[]).0;
            assert!(!s.named && s.mentioned, "{t}: {s:?}");
        }
        assert_eq!(name_of("Computer!"), "computer");
        assert_eq!(without_name("Hey Jarvis, stopp", "Hey Jarvis"), "stopp");
        assert_eq!(without_name("Jarvis", "Hey Jarvis"), "");
        assert_eq!(without_name("danke Jarvis", "Hey Jarvis"), "danke");
    }

    #[test]
    fn signals_move_the_score_the_way_the_plan_says() {
        let base = Signals { words: 5, question: true, ..Default::default() };
        let s = score_of(&base);
        for better in [Signals { named: true, ..base }, Signals { follow_up: true, ..base }, Signals { terms: 1, ..base }, Signals { request: true, ..base }] {
            assert!(score_of(&better) > s, "{better:?}");
        }
        for worse in [Signals { other_name: true, ..base }, Signals { third_person: true, ..base }, Signals { turn_taking: true, ..base }, Signals { playback: true, ..base }, Signals { quiet: true, ..base }, Signals { mentioned: true, ..base }] {
            assert!(score_of(&worse) < s, "{worse:?}");
        }
        assert!(score_of(&Signals { named: true, words: 3, ..Default::default() }) >= 0.92, "a direct address answers at every setting");
        assert!(score_of(&Signals { named: true, playback: true, words: 3, ..Default::default() }) < 0.75);
        assert_eq!(score_of(&Signals { named: true, echo: true, words: 3, ..Default::default() }), 0.0);
    }

    #[test]
    fn jarvis_own_words_coming_back_are_nothing() {
        let (s, score) = judge("two agents are running right now and the build is green", "follow", &[]);
        assert!(s.echo);
        assert_eq!(score, 0.0);
        assert!(!judge("which agents are running", "follow", &[]).0.echo);
    }

    #[test]
    fn wake_reply_echo_is_ignored_even_during_follow_up() {
        for phrase in ["Hmm?", "Yes, sir?", "Yes sir", "Hm?", "Ja, Sir?", "Ja sir"] {
            let (s, score) = judge(phrase, "follow", &[]);
            assert!(s.echo, "expected echo for wake reply {phrase:?}: {s:?}");
            assert_eq!(score, 0.0, "wake reply {phrase:?} must score 0.0");
        }
        for user in ["Yes", "Ja", "Open the browser"] {
            assert!(!judge(user, "follow", &[]).0.echo, "must not flag {user:?} as echo");
        }
    }
}
