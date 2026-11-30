//! Numbers, times and the usual abbreviations as words, in German and English.

use regex::{Captures, Regex};
use std::sync::LazyLock;

const DE_SMALL: [&str; 20] = ["null", "eins", "zwei", "drei", "vier", "fünf", "sechs", "sieben", "acht", "neun", "zehn", "elf", "zwölf", "dreizehn", "vierzehn", "fünfzehn", "sechzehn", "siebzehn", "achtzehn", "neunzehn"];
const DE_TENS: [&str; 8] = ["zwanzig", "dreißig", "vierzig", "fünfzig", "sechzig", "siebzig", "achtzig", "neunzig"];
const EN_SMALL: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
const EN_TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

fn german(n: u64) -> String {
    // "ein" inside a word ("einhundert", "einundzwanzig"), "eins" at its end.
    fn part(n: u64) -> String {
        if n == 1 { "ein".into() } else { german(n) }
    }
    match n {
        0..20 => DE_SMALL[n as usize].into(),
        20..100 if n.is_multiple_of(10) => DE_TENS[n as usize / 10 - 2].into(),
        20..100 => format!("{}und{}", part(n % 10), DE_TENS[n as usize / 10 - 2]),
        100..1_000 => format!("{}hundert{}", part(n / 100), rest_de(n % 100)),
        1_000..1_000_000 => format!("{}tausend{}", part(n / 1_000), rest_de(n % 1_000)),
        1_000_000..1_000_000_000 if n / 1_000_000 == 1 => format!("eine Million {}", rest_de(n % 1_000_000)),
        1_000_000..1_000_000_000 => format!("{} Millionen {}", german(n / 1_000_000), rest_de(n % 1_000_000)),
        _ => digits(&n.to_string(), true),
    }
    .trim()
    .to_string()
}

fn rest_de(n: u64) -> String {
    if n == 0 { String::new() } else { german(n) }
}

fn english(n: u64) -> String {
    let join = |head: String, rest: u64| if rest == 0 { head } else { format!("{head} {}", english(rest)) };
    match n {
        0..20 => EN_SMALL[n as usize].into(),
        20..100 => join(EN_TENS[n as usize / 10 - 2].into(), n % 10),
        100..1_000 => join(format!("{} hundred", english(n / 100)), n % 100),
        1_000..1_000_000 => join(format!("{} thousand", english(n / 1_000)), n % 1_000),
        1_000_000..1_000_000_000 => join(format!("{} million", english(n / 1_000_000)), n % 1_000_000),
        _ => digits(&n.to_string(), false),
    }
}

fn digits(s: &str, de: bool) -> String {
    let table = if de { DE_SMALL } else { EN_SMALL };
    s.chars().filter_map(|c| c.to_digit(10)).map(|d| table[d as usize]).collect::<Vec<_>>().join(" ")
}

/// A whole number as written, years as they're said.
fn whole(s: &str, de: bool) -> String {
    if s.len() > 1 && s.starts_with('0') || s.len() > 9 {
        return digits(s, de);
    }
    let Ok(n) = s.parse::<u64>() else { return digits(s, de) };
    match (s.len(), de) {
        (4, true) if (1100..2000).contains(&n) => format!("{}hundert{}", german(n / 100), rest_de(n % 100)),
        (4, false) if (1100..2000).contains(&n) || (2010..2100).contains(&n) => match n % 100 {
            0 => format!("{} hundred", english(n / 100)),
            r @ 1..10 => format!("{} oh {}", english(n / 100), english(r)),
            r => format!("{} {}", english(n / 100), english(r)),
        },
        (_, true) => german(n),
        (_, false) => english(n),
    }
}

fn ordinal_de(n: u64, ending: &str) -> String {
    let stem = match n {
        1 => "erst".to_string(),
        3 => "dritt".to_string(),
        7 => "siebt".to_string(),
        8 => "acht".to_string(),
        2..20 => format!("{}t", german(n)),
        _ => format!("{}st", german(n)),
    };
    format!("{stem}{ending}")
}

fn ordinal_en(n: u64) -> String {
    let words = english(n);
    let (head, last) = words.rsplit_once(' ').map_or((String::new(), words.as_str()), |(h, l)| (format!("{h} "), l));
    let last = match last {
        "one" => "first".into(),
        "two" => "second".into(),
        "three" => "third".into(),
        "five" => "fifth".into(),
        "eight" => "eighth".into(),
        "nine" => "ninth".into(),
        "twelve" => "twelfth".into(),
        w if w.ends_with('y') => format!("{}ieth", &w[..w.len() - 1]),
        w => format!("{w}th"),
    };
    head + &last
}

static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([01]?\d|2[0-3]):([0-5]\d)\b( Uhr)?").unwrap());
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d+(\.\d+){2,}\b").unwrap());
static GROUPED_DE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{1,3}(\.\d{3})+\b").unwrap());
static GROUPED_EN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{1,3}(,\d{3})+\b").unwrap());
static DECIMAL_DE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+),(\d+)").unwrap());
static DECIMAL_EN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\.(\d+)").unwrap());
static DATE_DE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\b(am|den|dem|vom|zum|bis|ab|seit) )?\b(\d{1,2})\.( (?:Januar|Februar|März|April|Mai|Juni|Juli|August|September|Oktober|November|Dezember)\b)").unwrap());
static ORDINAL_EN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{1,4})(?:st|nd|rd|th)\b").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());

const ABBREVIATIONS_DE: &[(&str, &str)] = &[("z. B.", "zum Beispiel"), ("z.B.", "zum Beispiel"), ("d. h.", "das heißt"), ("d.h.", "das heißt"), ("u. a.", "unter anderem"), ("u.a.", "unter anderem"), ("bzw.", "beziehungsweise"), ("usw.", "und so weiter"), ("ca.", "circa"), ("Dr.", "Doktor"), ("Prof.", "Professor"), ("Nr.", "Nummer"), ("%", " Prozent"), ("€", " Euro"), ("$", " Dollar"), ("&", " und "), ("+", " plus "), ("=", " gleich "), ("°C", " Grad"), ("°", " Grad")];
const ABBREVIATIONS_EN: &[(&str, &str)] = &[("e.g.", "for example"), ("i.e.", "that is"), ("etc.", "et cetera"), ("vs.", "versus"), ("Dr.", "Doctor"), ("Mr.", "Mister"), ("Mrs.", "Missus"), ("%", " percent"), ("€", " euros"), ("$", " dollars"), ("&", " and "), ("+", " plus "), ("=", " equals "), ("°", " degrees")];

/// `text` with numbers, times and abbreviations written out.
pub fn spell_out(text: &str, de: bool) -> String {
    let mut t = text.to_string();
    for (short, long) in if de { ABBREVIATIONS_DE } else { ABBREVIATIONS_EN } {
        t = t.replace(short, long);
    }
    let n = |s: &str| s.parse::<u64>().unwrap_or(0);
    let t = TIME.replace_all(&t, |c: &Captures| {
        let (h, m) = (n(&c[1]), n(&c[2]));
        match (de, m) {
            (true, 0) => format!("{} Uhr", if h == 1 { "ein".into() } else { german(h) }),
            (true, m) => format!("{} Uhr {}", if h == 1 { "ein".into() } else { german(h) }, german(m)),
            (false, 0) => format!("{} o'clock{}", english(h), c.get(3).map_or("", |m| m.as_str())),
            (false, 1..10) => format!("{} oh {}", english(h), english(m)),
            (false, m) => format!("{} {}", english(h), english(m)),
        }
    });
    let t = VERSION.replace_all(&t, |c: &Captures| c[0].split('.').map(|p| whole(p, de)).collect::<Vec<_>>().join(if de { " Punkt " } else { " point " }));
    // "1.000": an amount, never a year.
    let grouped = |c: &Captures| {
        let value = n(&c[0].replace(['.', ','], ""));
        format!(" {} ", if de { german(value) } else { english(value) })
    };
    let t = if de { GROUPED_DE.replace_all(&t, grouped) } else { GROUPED_EN.replace_all(&t, grouped) };
    let t = if de {
        DATE_DE.replace_all(&t, |c: &Captures| {
            let before = c.get(1).map(|m| m.as_str());
            let ordinal = ordinal_de(n(&c[2]), if before.is_some() { "en" } else { "e" });
            format!("{}{ordinal}{}", before.map(|b| format!("{b} ")).unwrap_or_default(), &c[3])
        })
    } else {
        ORDINAL_EN.replace_all(&t, |c: &Captures| ordinal_en(n(&c[1])))
    };
    let decimal = if de { &DECIMAL_DE } else { &DECIMAL_EN };
    let t = decimal.replace_all(&t, |c: &Captures| format!(" {} {} {} ", whole(&c[1], de), if de { "Komma" } else { "point" }, digits(&c[2], de)));
    NUMBER.replace_all(&t, |c: &Captures| format!(" {} ", whole(&c[0], de))).split_whitespace().collect::<Vec<_>>().join(" ").replace(" .", ".").replace(" ,", ",").replace(" !", "!").replace(" ?", "?").replace(" :", ":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_numbers_times_and_dates() {
        assert_eq!(spell_out("21 Tests, 101 Fehler um 9:30 Uhr.", true), "einundzwanzig Tests, einhunderteins Fehler um neun Uhr dreißig.");
        assert_eq!(spell_out("am 3. Mai 1999", true), "am dritten Mai neunzehnhundertneunundneunzig");
        assert_eq!(spell_out("z.B. 3,5% von 1.000", true), "zum Beispiel drei Komma fünf Prozent von eintausend");
        assert_eq!((ordinal_de(1, "e"), ordinal_de(8, "e"), ordinal_de(7, "e"), ordinal_de(20, "e")), ("erste".into(), "achte".into(), "siebte".into(), "zwanzigste".into()));
    }

    #[test]
    fn english_numbers_times_and_versions() {
        assert_eq!(spell_out("The 2nd run at 9:05 took 3.5s in 2026.", false), "The second run at nine oh five took three point five s in twenty twenty six.");
        assert_eq!(spell_out("Version 1.2.3 has 1,200 tests", false), "Version one point two point three has one thousand two hundred tests");
        assert_eq!((ordinal_en(21), ordinal_en(30)), ("twenty first".into(), "thirtieth".into()));
    }
}
