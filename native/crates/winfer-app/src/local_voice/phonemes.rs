//! Text to the IPA the Piper voices were trained on (as espeak-ng writes it), without espeak-ng:
//! a pronunciation dictionary per language (ipa-dict for German, CMUdict for English), compounds
//! split into dictionary words, and spelling rules for the rest.

use super::numbers::spell_out;

const STRESS: char = 'ˈ';
const SECONDARY: char = 'ˌ';

fn vowel(c: char) -> bool {
    "aeiouyæøœɐɑɒɔəɚɛɜɪʊʏɨʌᵻ".contains(c)
}

/// A dictionary file kept as it is, with its lines sorted by lowercased word.
pub struct Lexicon {
    text: String,
    lines: Vec<u32>,
}

/// The line's headword: up to the tab (ipa-dict, whose entries may be phrases), else up to the
/// first space (CMUdict).
fn word_of(line: &str) -> &str {
    let line = line.split('\n').next().unwrap_or_default();
    line.split_once('\t').or_else(|| line.split_once(' ')).map_or(line, |(word, _)| word)
}

fn lower(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(char::to_lowercase)
}

impl Lexicon {
    /// `ipa-dict` ("word\t/ipa/, /ipa/") for German, CMUdict ("word PH PH") for English.
    pub fn new(text: String) -> Self {
        let mut lines = Vec::new();
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            if !word_of(line).is_empty() {
                lines.push(at as u32);
            }
            at += line.len();
        }
        lines.sort_by(|a, b| lower(word_of(&text[*a as usize..])).cmp(lower(word_of(&text[*b as usize..]))));
        Self { text, lines }
    }

    /// The entry after the word, preferring the one spelled with the same case.
    fn get(&self, word: &str) -> Option<&str> {
        let at = |i: u32| &self.text[i as usize..];
        let start = self.lines.partition_point(|&i| lower(word_of(at(i))).lt(lower(word)));
        let mut same = self.lines[start..].iter().map(|&i| at(i)).take_while(|l| lower(word_of(l)).eq(lower(word))).peekable();
        let first = *same.peek()?;
        let line = same.find(|l| word_of(l) == word).unwrap_or(first);
        let line = line.split('\n').next().unwrap_or_default();
        Some(line[word_of(line).len()..].trim())
    }
}

pub struct Phonemizer {
    de: bool,
    lexicon: Lexicon,
}

/// Words said without stress.
const UNSTRESSED_DE: &[&str] = &["der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "und", "oder", "ist", "im", "in", "an", "am", "zu", "zum", "zur", "mit", "von", "für", "auf", "es", "er", "sie", "ich", "du", "wir", "sich", "so", "da", "bei", "als", "wie", "hat"];
const UNSTRESSED_EN: &[&str] = &["the", "a", "an", "and", "or", "of", "to", "in", "on", "at", "is", "it", "as", "for", "with", "by", "be", "i", "you", "he", "she", "we", "that", "than", "from"];

/// English auxiliaries and modals: said with a secondary stress, as espeak-ng does.
const WEAK_EN: &[&str] = &["am", "are", "was", "were", "can", "could", "shall", "should", "will", "would", "may", "might", "must", "do", "does", "did", "have", "has", "had"];

/// Names and borrowed words the dictionaries don't have, or have the wrong way.
const OVERRIDES_DE: &[(&str, &str)] = &[("winfer", "vˈɪnfɜ"), ("jarvis", "dʒˈɑːɾvɪs"), ("sir", "sˈœɾ"), ("task", "tˈaːsk"), ("tasks", "tˈaːsks"), ("merge", "mˈœɾtʃ"), ("review", "ɾɪvjˈuː"), ("branch", "bɾˈantʃ"), ("commit", "kɔmˈɪt"), ("worktree", "vˈœɾktɾiː"), ("update", "ˈapdeːt"), ("updates", "ˈapdeːts"), ("watcher", "vˈɔtʃɜ"), ("pull", "pˈʊl"), ("request", "ɾɪkvˈɛst"), ("build", "bˈɪlt"), ("fish", "fˈɪʃ")];
const OVERRIDES_EN: &[(&str, &str)] = &[("winfer", "wˈɪnfɚ"), ("jarvis", "dʒˈɑːɹvɪs"), ("worktree", "wˈɜːktɹiː"), ("a", "ɐ"), ("the", "ðə"), ("to", "tə"), ("and", "ænd"), ("of", "ʌv")];

const LETTERS_DE: [&str; 26] = ["ʔˈaː", "bˈeː", "tsˈeː", "dˈeː", "ˈeː", "ˈɛf", "ɡˈeː", "hˈaː", "ˈiː", "jˈɔt", "kˈaː", "ˈɛl", "ˈɛm", "ˈɛn", "ˈoː", "pˈeː", "kˈuː", "ˈɛɾ", "ˈɛs", "tˈeː", "ˈuː", "fˈaʊ", "vˈeː", "ˈɪks", "ˈʏpsiːlɔn", "tsˈɛt"];
const LETTERS_EN: [&str; 26] = ["ˈeɪ", "bˈiː", "sˈiː", "dˈiː", "ˈiː", "ˈɛf", "dʒˈiː", "ˈeɪtʃ", "ˈaɪ", "dʒˈeɪ", "kˈeɪ", "ˈɛl", "ˈɛm", "ˈɛn", "ˈoʊ", "pˈiː", "kjˈuː", "ˈɑːɹ", "ˈɛs", "tˈiː", "jˈuː", "vˈiː", "dˈʌbəljˌuː", "ˈɛks", "wˈaɪ", "zˈiː"];

impl Phonemizer {
    pub fn new(lang: &str, lexicon: String) -> Self {
        Self { de: lang == "de", lexicon: Lexicon::new(lexicon) }
    }

    /// `text` as one phoneme string per sentence, punctuation kept.
    pub fn phonemize(&self, text: &str) -> Vec<String> {
        let text = spell_out(text, self.de);
        let mut sentences = Vec::new();
        let mut current = String::new();
        let mut word = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let inner = matches!(c, '\'' | '’') && !word.is_empty() && chars.peek().is_some_and(|n| n.is_alphabetic());
            // Accents written as combining marks stay with their word.
            if c.is_alphabetic() || inner || ('\u{300}'..='\u{36f}').contains(&c) {
                word.push(if inner { '\'' } else { c });
                continue;
            }
            self.flush(&mut word, &mut current);
            match c {
                '.' | '!' | '?' | '…' => {
                    if current.chars().any(vowel) {
                        current.push(if c == '…' { '.' } else { c });
                        if chars.peek().is_none_or(|n| n.is_whitespace()) {
                            sentences.push(std::mem::take(&mut current).trim().to_string());
                        }
                    }
                }
                ',' | ';' | ':' => current.push(c),
                '—' | '–' => current.push(','),
                _ => {
                    if !current.is_empty() && !current.ends_with(' ') {
                        current.push(' ');
                    }
                }
            }
        }
        self.flush(&mut word, &mut current);
        if current.chars().any(vowel) {
            sentences.push(current.trim().to_string());
        }
        sentences
    }

    fn flush(&self, word: &mut String, out: &mut String) {
        if word.is_empty() {
            return;
        }
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(&self.word(word));
        word.clear();
    }

    pub fn word(&self, word: &str) -> String {
        let small = word.to_lowercase();
        let overrides = if self.de { OVERRIDES_DE } else { OVERRIDES_EN };
        let count = word.chars().count();
        let caps = word.chars().all(char::is_uppercase);
        // "CI", "PR", "API": letter by letter.
        if caps && ((2..=3).contains(&count) || count > 3 && !small.chars().any(|c| "aeiouäöüy".contains(c))) {
            return self.letters(&small);
        }
        if let Some((_, p)) = overrides.iter().find(|(w, _)| *w == small) {
            return p.to_string();
        }
        // "I" is a word, other single letters are letters.
        if count == 1 && small != "i" {
            return self.letters(&small);
        }
        if let Some(p) = self.known(word) {
            return p;
        }
        if !self.de
            && let Some(base) = small.strip_suffix("'s")
        {
            return format!("{}z", self.word(base));
        }
        if let Some(parts) = self.compound(&small, 0) {
            return parts.iter().enumerate().map(|(i, p)| if i == 0 { p.clone() } else { p.replace(STRESS, &SECONDARY.to_string()) }).collect();
        }
        if self.de { rules_de(&small) } else { rules_en(&small) }
    }

    fn letters(&self, word: &str) -> String {
        let table = if self.de { &LETTERS_DE } else { &LETTERS_EN };
        word.chars()
            .filter_map(|c| match c {
                'a'..='z' => Some(table[c as usize - 'a' as usize].to_string()),
                'ä' => Some("ˈɛː".into()),
                'ö' => Some("ˈøː".into()),
                'ü' => Some("ˈyː".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
            .replace('ʔ', "")
    }

    /// The dictionary's pronunciation.
    fn known(&self, word: &str) -> Option<String> {
        let small = word.to_lowercase();
        let unstressed = if self.de { UNSTRESSED_DE } else { UNSTRESSED_EN }.contains(&small.as_str());
        let out = if self.de {
            // "Die" at a sentence's start is "die", not the capitalized (foreign) entry.
            let entry = self.lexicon.get(if unstressed { &small } else { word })?;
            let mut variants = entry.split(',').map(|v| v.trim().trim_matches('/'));
            let first = variants.next()?;
            // "fertig" ends in "ich", as espeak says it.
            let chosen = if small.ends_with("ig") { std::iter::once(first).chain(variants).find(|v| v.ends_with(['ç', '\u{327}'])).unwrap_or(first) } else { first };
            espeak_de(chosen)
        } else {
            arpabet(self.lexicon.get(&small)?.split('#').next().unwrap_or_default())
        };
        Some(if unstressed {
            out.replace([STRESS, SECONDARY], "")
        } else if !self.de && WEAK_EN.contains(&small.as_str()) {
            stressed(out).replace(STRESS, "ˌ")
        } else {
            stressed(out)
        })
    }

    /// The word as dictionary words one after another (longest first), if it is.
    fn compound(&self, word: &str, depth: usize) -> Option<Vec<String>> {
        let at: Vec<usize> = word.char_indices().map(|(i, _)| i).collect();
        if at.len() < 6 || depth > 3 || at.len() > 40 {
            return None;
        }
        for &cut in at[3..=at.len() - 3].iter().rev() {
            let (head, tail) = word.split_at(cut);
            // German joins with "s" or "n": "Aufgabe·n·liste", "Arbeit·s·platz".
            let (head_sound, link) = match self.known(head) {
                Some(p) => (p, ""),
                None if self.de => match head.strip_suffix('s').map(|h| (h, "s")).or_else(|| head.strip_suffix('n').map(|h| (h, "n"))) {
                    Some((h, link)) if h.chars().count() >= 3 => match self.known(h) {
                        Some(p) => (p, link),
                        None => continue,
                    },
                    _ => continue,
                },
                None => continue,
            };
            if let Some(rest) = self.known(tail).map(|p| vec![p]).or_else(|| self.compound(tail, depth + 1)) {
                return Some(std::iter::once(format!("{head_sound}{link}")).chain(rest).collect());
            }
        }
        None
    }
}

/// Marks the first vowel when nothing is stressed.
fn stressed(mut p: String) -> String {
    if !p.contains(STRESS)
        && let Some(i) = p.find(vowel)
    {
        p.insert(i, STRESS);
    }
    p
}

/// ipa-dict's notation in espeak-ng's German one.
fn espeak_de(ipa: &str) -> String {
    let t = ipa
        .replace("ɐ\u{32f}", "ʁ")
        .replace("n\u{329}", "ən")
        .replace("l\u{329}", "əl")
        .replace("m\u{329}", "əm")
        .replace("ŋ\u{329}", "əŋ")
        .replace(['\u{32f}', '\u{361}', '\u{35c}', 'ʔ', '.', '‿', '|'], "")
        .replace('ɐ', "ɜ")
        .replace("ɔɪ", "ɔø")
        .replace("ɔʏ", "ɔø")
        .replace('g', "ɡ")
        // The voice knows "ç" as c with a cedilla.
        .replace('ç', "c\u{327}");
    // Stress goes before the vowel, not before its syllable; "r" is "r" only at the start.
    let mut out = String::new();
    let mut waiting = None;
    for c in t.chars() {
        match c {
            STRESS | SECONDARY => waiting = Some(c),
            'ʁ' => out.push(if out.is_empty() { 'r' } else { 'ɾ' }),
            c => {
                if vowel(c)
                    && let Some(mark) = waiting.take()
                {
                    out.push(mark);
                }
                out.push(c);
            }
        }
    }
    out
}

/// CMUdict's phones in espeak-ng's American IPA.
fn arpabet(phones: &str) -> String {
    let phones: Vec<(&str, Option<u8>)> = phones.split_whitespace().map(|p| p.strip_suffix(['0', '1', '2']).map_or((p, None), |s| (s, p.bytes().last().map(|b| b - b'0')))).collect();
    let mut out = String::new();
    let mut i = 0;
    while i < phones.len() {
        let (p, stress) = phones[i];
        match stress {
            Some(1) => out.push(STRESS),
            // None before a word-final "i" ("thirty").
            Some(2) if !(p == "IY" && i + 1 == phones.len()) => out.push(SECONDARY),
            _ => {}
        }
        let r = phones.get(i + 1).is_some_and(|(n, _)| *n == "R");
        // "or", "air", "ear", "ar".
        let last = i + 1 == phones.len();
        // The ending of "changes", "boxes".
        let ending = i + 2 == phones.len() && phones[i + 1].0 == "Z" && stress == Some(0) && matches!(p, "AH" | "IH") && i > 0 && matches!(phones[i - 1].0, "S" | "Z" | "SH" | "ZH" | "CH" | "JH");
        let colored = match p {
            "AH" | "IH" if ending => Some("ᵻ"),
            "IY" if last && stress != Some(1) => Some("i"),
            "AO" if r => Some("ɔː"),
            "EH" if r => Some("ɛ"),
            "IH" | "IY" if r => Some("ɪ"),
            "AA" if r => Some("ɑː"),
            _ => None,
        };
        let sound = colored.unwrap_or(match p {
            "AA" => "ɑː",
            "AE" => "æ",
            "AH" if stress == Some(0) => "ə",
            "AH" => "ʌ",
            "AO" => "ɔː",
            "AW" => "aʊ",
            "AY" => "aɪ",
            "B" => "b",
            "CH" => "tʃ",
            "D" => "d",
            "DH" => "ð",
            "EH" => "ɛ",
            "ER" if stress == Some(0) => "ɚ",
            "ER" => "ɜː",
            "EY" => "eɪ",
            "F" => "f",
            "G" => "ɡ",
            "HH" => "h",
            "IH" => "ɪ",
            "IY" if stress == Some(0) => "i",
            "IY" => "iː",
            "JH" => "dʒ",
            "K" => "k",
            "L" => "l",
            "M" => "m",
            "N" => "n",
            "NG" => "ŋ",
            "OW" => "oʊ",
            "OY" => "ɔɪ",
            "P" => "p",
            "R" => "ɹ",
            "S" => "s",
            "SH" => "ʃ",
            // The American flap: "water", "city".
            "T" if i > 0 && phones[i - 1].1.is_some() && phones.get(i + 1).is_some_and(|(_, s)| *s == Some(0)) => "ɾ",
            "T" => "t",
            "TH" => "θ",
            "UH" => "ʊ",
            "UW" => "uː",
            "V" => "v",
            "W" => "w",
            "Y" => "j",
            "Z" => "z",
            "ZH" => "ʒ",
            _ => "",
        });
        out.push_str(sound);
        i += 1;
    }
    out
}

/// The first rule matching at `i` wins.
fn at(chars: &[char], i: usize, s: &str) -> bool {
    s.chars().enumerate().all(|(k, c)| chars.get(i + k) == Some(&c))
}

fn rules_de(word: &str) -> String {
    let c: Vec<char> = word.chars().collect();
    let n = c.len();
    let is_vowel = |i: usize| c.get(i).is_some_and(|c| "aeiouäöüy".contains(*c));
    let mut out = String::new();
    let mut i = 0;
    while i < n {
        let end = |len: usize| i + len == n;
        let (sound, len): (&str, usize) = if at(&c, i, "tsch") {
            ("tʃ", 4)
        } else if at(&c, i, "sch") {
            ("ʃ", 3)
        } else if at(&c, i, "tion") {
            ("tsioːn", 4)
        } else if at(&c, i, "chs") {
            ("ks", 3)
        } else if at(&c, i, "ch") {
            (if i > 0 && "aou".contains(c[i - 1]) { "x" } else { "c\u{327}" }, 2)
        } else if at(&c, i, "ck") {
            ("k", 2)
        } else if at(&c, i, "ph") {
            ("f", 2)
        } else if at(&c, i, "th") {
            ("t", 2)
        } else if at(&c, i, "qu") {
            ("kv", 2)
        } else if at(&c, i, "ng") {
            ("ŋ", 2)
        } else if i == 0 && at(&c, i, "st") {
            ("ʃt", 2)
        } else if i == 0 && at(&c, i, "sp") {
            ("ʃp", 2)
        } else if at(&c, i, "ei") || at(&c, i, "ai") {
            ("aɪ", 2)
        } else if at(&c, i, "au") {
            ("aʊ", 2)
        } else if at(&c, i, "eu") || at(&c, i, "äu") {
            ("ɔø", 2)
        } else if at(&c, i, "ie") {
            ("iː", 2)
        } else if i > 0 && at(&c, i, "er") && end(2) {
            ("ɜ", 2)
        } else if i > 0 && at(&c, i, "ig") && end(2) {
            ("ɪc\u{327}", 2)
        } else if i > 0 && at(&c, i, "en") && end(2) {
            ("ən", 2)
        } else if is_vowel(i) && (c.get(i + 1) == Some(&'h') || c.get(i + 1) == Some(&c[i])) {
            // "ah", "aa": long.
            (long_de(c[i]), 2)
        } else {
            let single = match c[i] {
                'a' => "a",
                'e' if i > 0 && end(1) => "ə",
                'e' => "ɛ",
                'i' => "ɪ",
                'o' => "ɔ",
                'u' => "ʊ",
                'ä' => "ɛ",
                'ö' => "œ",
                'ü' | 'y' => "ʏ",
                'b' if end(1) => "p",
                'd' if end(1) => "t",
                'g' if end(1) => "k",
                'b' => "b",
                'c' => "k",
                'd' => "d",
                'f' | 'v' => "f",
                'g' => "ɡ",
                'h' => "h",
                'j' => "j",
                'k' => "k",
                'l' => "l",
                'm' => "m",
                'n' => "n",
                'p' => "p",
                'q' => "k",
                'r' if i == 0 => "r",
                'r' => "ɾ",
                's' if is_vowel(i + 1) => "z",
                's' | 'ß' => "s",
                't' => "t",
                'w' => "v",
                'x' => "ks",
                'z' => "ts",
                _ => "",
            };
            // A doubled consonant is said once.
            (single, if !is_vowel(i) && c.get(i + 1) == Some(&c[i]) { 2 } else { 1 })
        };
        out.push_str(sound);
        i += len;
    }
    stressed(out)
}

fn long_de(c: char) -> &'static str {
    match c {
        'a' => "aː",
        'e' => "eː",
        'i' => "iː",
        'o' => "oː",
        'u' => "uː",
        'ä' => "ɛː",
        'ö' => "øː",
        _ => "yː",
    }
}

fn rules_en(word: &str) -> String {
    let c: Vec<char> = word.chars().filter(|c| *c != '\'').collect();
    let n = c.len();
    let is_vowel = |i: usize| c.get(i).is_some_and(|c| "aeiou".contains(*c));
    let mut out = String::new();
    let mut i = 0;
    const PAIRS: &[(&str, &str)] = &[("tion", "ʃən"), ("tch", "tʃ"), ("ch", "tʃ"), ("sh", "ʃ"), ("th", "θ"), ("ph", "f"), ("ck", "k"), ("ng", "ŋ"), ("qu", "kw"), ("ee", "iː"), ("ea", "iː"), ("oo", "uː"), ("ou", "aʊ"), ("ow", "oʊ"), ("oa", "oʊ"), ("ai", "eɪ"), ("ay", "eɪ"), ("oi", "ɔɪ"), ("oy", "ɔɪ"), ("er", "ɚ"), ("ir", "ɜː"), ("ur", "ɜː"), ("ar", "ɑːɹ"), ("or", "oːɹ")];
    while i < n {
        if let Some((s, sound)) = PAIRS.iter().find(|(s, _)| at(&c, i, s)) {
            out.push_str(sound);
            i += s.len();
            continue;
        }
        // "make", "site": the vowel says its name and the e is silent.
        let magic = i + 3 == n && !is_vowel(i + 1) && c[n - 1] == 'e';
        out.push_str(match c[i] {
            'a' if magic => "eɪ",
            'i' if magic => "aɪ",
            'o' if magic => "oʊ",
            'u' if magic => "uː",
            'a' => "æ",
            'e' if i + 1 == n && n > 2 => "",
            'e' => "ɛ",
            'i' => "ɪ",
            'o' => "ɑː",
            'u' => "ʌ",
            'y' if i == 0 => "j",
            'y' => "i",
            'c' if c.get(i + 1).is_some_and(|c| "eiy".contains(*c)) => "s",
            'c' | 'k' | 'q' => "k",
            'g' => "ɡ",
            'j' => "dʒ",
            'r' => "ɹ",
            'x' => "ks",
            'b' => "b",
            'd' => "d",
            'f' => "f",
            'h' => "h",
            'l' => "l",
            'm' => "m",
            'n' => "n",
            'p' => "p",
            's' => "s",
            't' => "t",
            'v' => "v",
            'w' => "w",
            'z' => "z",
            _ => "",
        });
        i += if !is_vowel(i) && c.get(i + 1) == Some(&c[i]) { 2 } else { 1 };
    }
    stressed(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn de() -> Phonemizer {
        Phonemizer::new("de", "ist an\t/x/\nAufgabe\t/ˈaʊ̯fˌɡaːbə/\nfertig\t/ˈfɛʁtɪk/, /ˈfɛʁtɪç/\nist\t/ɪst/\nliste\t/ˈlɪstə/\nrot\t/ʁoːt/\n".into())
    }

    fn en() -> Phonemizer {
        Phonemizer::new("en", "done D AH1 N\nis IH1 Z\ntask T AE1 S K\nthe DH AH0\nthe(2) DH IY0\nwater W AO1 T ER0 # note\n".into())
    }

    #[test]
    fn german_follows_the_dictionary_in_espeaks_notation() {
        let p = de();
        assert_eq!(p.phonemize("Aufgabe ist fertig. Rot!"), ["ˈaʊfɡˌaːbə ɪst fˈɛɾtɪc\u{327}.", "rˈoːt!"]);
        // A compound, with a joining "n".
        assert_eq!(p.word("Aufgabenliste"), "ˈaʊfɡˌaːbənlˌɪstə");
        assert_eq!(p.word("CI"), "tsˈeː ˈiː");
    }

    #[test]
    fn english_follows_cmudict() {
        let p = en();
        assert_eq!(p.phonemize("The task is done, water."), ["ðə tˈæsk ɪz dˈʌn, wˈɔːɾɚ."]);
        assert_eq!(p.word("task's"), "tˈæskz");
    }

    #[test]
    fn unknown_words_are_still_said() {
        for (p, word) in [(de(), "Schnurzel"), (en(), "blorptide")] {
            let said = p.word(word);
            assert!(said.contains(STRESS) && said.chars().any(vowel), "{said}");
        }
        assert_eq!(de().phonemize("... — !"), Vec::<String>::new());
        // Odd input never panics.
        for p in [de(), en()] {
            p.phonemize("İẞß ''’ a'b 0 00 1,2.3.4:99 99999999999999999999 3. Mai 0. Mai 25:99 €$%& e\u{301} Ω 你好 😀 Donaudampfschifffahrtsgesellschaftskapitänswitwenrentenauszahlungsstelle");
        }
    }
}
