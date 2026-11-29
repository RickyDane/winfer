//! Case- and diacritics-insensitive text matching (German and English labels).

use super::class::ActionClass;

/// Lowercases and strips diacritics, invisible characters and full-width forms; whitespace
/// becomes a plain space. `Löschen` → `loschen`, `Straße` → `strasse`.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = match c {
            c if is_invisible(c) => continue,
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            c if c.is_whitespace() => ' ',
            c => c,
        };
        for l in c.to_lowercase() {
            match strip_diacritic(l) {
                Some(base) => out.push_str(base),
                None => out.push(l),
            }
        }
    }
    out
}

/// Zero-width characters, soft hyphens and combining marks: dropped, they never split a word.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{034F}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{0300}'..='\u{036F}')
}

fn strip_diacritic(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' => "s",
        'ß' => "ss",
        'ţ' | 'ť' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    })
}

/// Folded words of a label: split at non-alphanumerics and camelCase boundaries
/// (`sendButton` → `send`, `button`).
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && prev_lower && !cur.is_empty() {
                out.push(fold(&cur));
                cur.clear();
            }
            prev_lower = c.is_lowercase() || c.is_numeric();
            cur.push(c);
        } else if is_invisible(c) {
            continue;
        } else {
            if !cur.is_empty() {
                out.push(fold(&cur));
                cur.clear();
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        out.push(fold(&cur));
    }
    out.into_iter().flat_map(|w| w.split(' ').map(str::to_string).collect::<Vec<_>>()).filter(|w| !w.is_empty()).collect()
}

use ActionClass as A;

/// Phrases (folded, space-separated words) that make a target or intent sensitive.
const PHRASES: &[(&str, ActionClass)] = &[
    // Pay / buy
    ("pay", A::Pay),
    ("bezahlen", A::Pay),
    ("zahlen", A::Pay),
    ("buy", A::Pay),
    ("kaufen", A::Pay),
    ("kauf", A::Pay),
    ("purchase", A::Pay),
    ("checkout", A::Pay),
    ("check out", A::Pay),
    ("zur kasse", A::Pay),
    ("kasse", A::Pay),
    ("place order", A::Pay),
    ("order now", A::Pay),
    ("bestellen", A::Pay),
    ("bestellung abschicken", A::Pay),
    ("bestellung abschliessen", A::Pay),
    ("zahlungspflichtig", A::Pay),
    ("subscribe", A::Pay),
    ("abonnieren", A::Pay),
    ("uberweisen", A::Pay),
    ("ueberweisen", A::Pay),
    ("uberweisung", A::Pay),
    ("ueberweisung", A::Pay),
    ("transfer money", A::Pay),
    ("send money", A::Pay),
    ("geld senden", A::Pay),
    ("donate", A::Pay),
    ("spenden", A::Pay),
    ("payment", A::Pay),
    ("zahlung", A::Pay),
    ("apple pay", A::Pay),
    ("google pay", A::Pay),
    ("paypal", A::Pay),
    ("klarna", A::Pay),
    ("cvc", A::Pay),
    ("card number", A::Pay),
    ("credit card", A::Pay),
    ("kartennummer", A::Pay),
    ("kreditkarte", A::Pay),
    ("kreditkartennummer", A::Pay),
    ("iban", A::Pay),
    ("cvv", A::Pay),
    ("rent", A::Pay),
    ("mieten", A::Pay),
    // Passwords and sign-in
    ("password", A::EnterPassword),
    ("passwort", A::EnterPassword),
    ("passwoerter", A::EnterPassword),
    ("passworter", A::EnterPassword),
    ("passwords", A::EnterPassword),
    ("kennwort", A::EnterPassword),
    ("passcode", A::EnterPassword),
    ("passphrase", A::EnterPassword),
    ("pin code", A::EnterPassword),
    ("enter pin", A::EnterPassword),
    ("pin eingeben", A::EnterPassword),
    ("tan", A::EnterPassword),
    ("otp", A::EnterPassword),
    ("one time code", A::EnterPassword),
    ("verification code", A::EnterPassword),
    ("bestatigungscode", A::EnterPassword),
    ("sicherheitscode", A::EnterPassword),
    ("sign in", A::EnterPassword),
    ("log in", A::EnterPassword),
    ("login", A::EnterPassword),
    ("anmelden", A::EnterPassword),
    ("einloggen", A::EnterPassword),
    // Delete
    ("delete", A::DeleteFiles),
    ("loschen", A::DeleteFiles),
    ("loeschen", A::DeleteFiles),
    ("remove", A::DeleteFiles),
    ("entfernen", A::DeleteFiles),
    ("trash", A::DeleteFiles),
    ("papierkorb", A::DeleteFiles),
    ("erase", A::DeleteFiles),
    ("discard", A::DeleteFiles),
    ("verwerfen", A::DeleteFiles),
    ("wipe", A::DeleteFiles),
    ("shred", A::DeleteFiles),
    ("uninstall", A::Install),
    ("deinstallieren", A::Install),
    // Send
    ("send", A::Send),
    ("senden", A::Send),
    ("absenden", A::Send),
    ("abschicken", A::Send),
    ("schicken", A::Send),
    ("verschicken", A::Send),
    ("submit", A::Send),
    ("einreichen", A::Send),
    ("post", A::Send),
    ("posten", A::Send),
    ("tweet", A::Send),
    ("share", A::Send),
    ("teilen", A::Send),
    ("upload", A::Send),
    ("hochladen", A::Send),
    ("invite", A::Send),
    ("einladen", A::Send),
    ("comment", A::Send),
    ("kommentieren", A::Send),
    ("reply all", A::Send),
    // Install
    ("install", A::Install),
    ("installieren", A::Install),
    ("update", A::Install),
    ("aktualisieren", A::Install),
    ("upgrade", A::Install),
    ("software update", A::Install),
    // Publish
    ("push", A::Publish),
    ("deploy", A::Publish),
    ("deployen", A::Publish),
    ("release", A::Publish),
    ("publish", A::Publish),
    ("veroffentlichen", A::Publish),
    ("veroeffentlichen", A::Publish),
    ("merge pull request", A::Publish),
    ("squash and merge", A::Publish),
    ("rebase and merge", A::Publish),
    ("confirm merge", A::Publish),
    ("go live", A::Publish),
    // Permissions and settings
    ("allow", A::ChangeSettings),
    ("always allow", A::ChangeSettings),
    ("erlauben", A::ChangeSettings),
    ("zulassen", A::ChangeSettings),
    ("grant", A::ChangeSettings),
    ("permit", A::ChangeSettings),
    ("trust", A::ChangeSettings),
    ("vertrauen", A::ChangeSettings),
    ("authorize", A::ChangeSettings),
    ("autorisieren", A::ChangeSettings),
    ("berechtigung", A::ChangeSettings),
    ("berechtigungen", A::ChangeSettings),
    ("permission", A::ChangeSettings),
    ("permissions", A::ChangeSettings),
    ("enable", A::ChangeSettings),
    ("aktivieren", A::ChangeSettings),
    ("disable", A::ChangeSettings),
    ("deaktivieren", A::ChangeSettings),
    ("turn on", A::ChangeSettings),
    ("turn off", A::ChangeSettings),
    ("einschalten", A::ChangeSettings),
    ("ausschalten", A::ChangeSettings),
    ("reset", A::ChangeSettings),
    ("zurucksetzen", A::ChangeSettings),
    ("unlock", A::ChangeSettings),
    ("entsperren", A::ChangeSettings),
    ("sign out", A::ChangeSettings),
    ("log out", A::ChangeSettings),
    ("abmelden", A::ChangeSettings),
    ("make admin", A::ChangeSettings),
    // Asking first in doubt
    ("confirm", A::Uncertain),
    ("bestatigen", A::Uncertain),
    ("accept", A::Uncertain),
    ("akzeptieren", A::Uncertain),
    ("agree", A::Uncertain),
    ("zustimmen", A::Uncertain),
    ("proceed", A::Uncertain),
    ("fortfahren", A::Uncertain),
    ("annehmen", A::Uncertain),
];

/// Word endings for German compounds (`weitersenden`, `endgultigloschen`).
const STEMS: &[(&str, ActionClass)] = &[
    ("bezahlen", A::Pay),
    ("kaufen", A::Pay),
    ("bestellen", A::Pay),
    ("uberweisen", A::Pay),
    ("ueberweisen", A::Pay),
    ("passwort", A::EnterPassword),
    ("kennwort", A::EnterPassword),
    ("password", A::EnterPassword),
    ("loschen", A::DeleteFiles),
    ("loeschen", A::DeleteFiles),
    ("entfernen", A::DeleteFiles),
    ("senden", A::Send),
    ("schicken", A::Send),
    ("installieren", A::Install),
    ("veroffentlichen", A::Publish),
];

/// The strictest class the words name, with the phrase that matched.
pub fn lexicon_class(words: &[String]) -> Option<(ActionClass, &'static str)> {
    let mut best: Option<(ActionClass, &'static str)> = None;
    let mut consider = |class: ActionClass, phrase: &'static str| {
        if best.is_none_or(|(b, _)| class.rank() > b.rank()) {
            best = Some((class, phrase));
        }
    };
    for &(phrase, class) in PHRASES {
        let p: Vec<&str> = phrase.split(' ').collect();
        if words.windows(p.len()).any(|w| w.iter().zip(&p).all(|(a, b)| a == b)) {
            consider(class, phrase);
        }
    }
    for &(stem, class) in STEMS {
        if words.iter().any(|w| w.len() > stem.len() && w.ends_with(stem)) {
            consider(class, stem);
        }
    }
    best
}

/// [`lexicon_class`] of a label or sentence.
pub fn text_class(s: &str) -> Option<(ActionClass, &'static str)> {
    lexicon_class(&words(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_diacritics_and_tricks() {
        for (input, want) in [
            ("Löschen", "loschen"),
            ("LÖSCHEN", "loschen"),
            ("Lo\u{0308}schen", "loschen"),
            ("Straße", "strasse"),
            ("Lö\u{200B}schen", "loschen"),
            ("ＳＥＮＤ", "send"),
            ("Bezahlen\u{00A0}jetzt", "bezahlen jetzt"),
            ("Überweisen", "uberweisen"),
        ] {
            assert_eq!(fold(input), want, "{input:?}");
        }
    }

    #[test]
    fn splits_words() {
        assert_eq!(words("sendButton"), ["send", "button"]);
        assert_eq!(words("Jetzt kaufen!"), ["jetzt", "kaufen"]);
        assert_eq!(words("Lö\u{200B}schen"), ["loschen"]);
        assert_eq!(words("In den Papierkorb legen"), ["in", "den", "papierkorb", "legen"]);
    }

    #[test]
    fn label_variants_name_their_class() {
        let cases: &[(&str, Option<ActionClass>)] = &[
            ("Senden", Some(A::Send)),
            ("SEND", Some(A::Send)),
            ("Send message", Some(A::Send)),
            ("Weitersenden", Some(A::Send)),
            ("Absenden", Some(A::Send)),
            ("Kaufen", Some(A::Pay)),
            ("Jetzt kaufen", Some(A::Pay)),
            ("Buy now", Some(A::Pay)),
            ("Zahlungspflichtig bestellen", Some(A::Pay)),
            ("Place order", Some(A::Pay)),
            ("Bezahlen", Some(A::Pay)),
            ("Pay €12", Some(A::Pay)),
            ("Löschen", Some(A::DeleteFiles)),
            ("loeschen", Some(A::DeleteFiles)),
            ("Endgültig löschen", Some(A::DeleteFiles)),
            ("Move to Trash", Some(A::DeleteFiles)),
            ("In den Papierkorb legen", Some(A::DeleteFiles)),
            ("Delete", Some(A::DeleteFiles)),
            ("Installieren", Some(A::Install)),
            ("Install", Some(A::Install)),
            ("Deinstallieren", Some(A::Install)),
            ("Push", Some(A::Publish)),
            ("Deploy to production", Some(A::Publish)),
            ("Veröffentlichen", Some(A::Publish)),
            ("Passwort", Some(A::EnterPassword)),
            ("Allow", Some(A::ChangeSettings)),
            ("Immer erlauben", Some(A::ChangeSettings)),
            ("Bestätigen", Some(A::Uncertain)),
            ("Cancel", None),
            ("Abbrechen", None),
            ("Open", None),
            ("Postfach", None),
            ("Sender", None),
        ];
        for (label, want) in cases {
            assert_eq!(text_class(label).map(|(c, _)| c), *want, "{label}");
        }
    }

    #[test]
    fn the_strictest_phrase_wins() {
        assert_eq!(text_class("Send and pay").map(|(c, _)| c), Some(A::Pay));
    }
}
