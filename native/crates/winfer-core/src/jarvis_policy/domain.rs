//! URL and host normalization for the never-touch list: the host a browser really goes to
//! (userinfo, ports, percent-encoding, backslashes and IDN handled as the WHATWG URL standard
//! does), plus a lookalike skeleton so `pаypal.com` (Cyrillic а) matches too.

use url::Url;

use super::text::fold;

/// The parts of a URL the policy looks at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlInfo {
    /// Lowercased scheme (`https`, `whatsapp`, `about`).
    pub scheme: String,
    /// Lowercased ASCII (punycode) host without a trailing dot; `None` for `about:`, `data:`, ….
    pub host: Option<String>,
    /// The path, lowercased.
    pub path: String,
}

/// Parses what a browser would load for `input`. Scheme-less input (`paypal.com/login`,
/// `localhost:3000`, `//bank.de`) counts as `https://`. `blob:`, `view-source:` and
/// `filesystem:` URLs are unwrapped to the URL inside.
pub fn parse_url(input: &str) -> Option<UrlInfo> {
    let s: String = input.trim().chars().filter(|c| !matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}')).collect();
    if s.is_empty() {
        return None;
    }
    let url = if let Some(rest) = s.strip_prefix("//") {
        Url::parse(&format!("https://{rest}")).ok()?
    } else {
        match Url::parse(&s) {
            Ok(_) if looks_like_host_port(&s) => Url::parse(&format!("https://{s}")).ok()?,
            Ok(u) => u,
            Err(url::ParseError::RelativeUrlWithoutBase) => Url::parse(&format!("https://{s}")).ok()?,
            Err(_) => return None,
        }
    };
    let scheme = url.scheme().to_ascii_lowercase();
    if matches!(scheme.as_str(), "blob" | "view-source" | "filesystem") {
        let inner = &s[s.find(':')? + 1..];
        return parse_url(inner);
    }
    let host = url.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()).filter(|h| !h.is_empty());
    Some(UrlInfo { scheme, host, path: url.path().to_lowercase() })
}

/// `paypal.com:443/x` parses with scheme `paypal.com`, `localhost:3000` with `localhost`: a
/// digit after the colon means host and port.
fn looks_like_host_port(s: &str) -> bool {
    if s.contains("://") {
        return false;
    }
    // A port right after the colon; `x-apple.systempreferences:com.apple…` stays a scheme.
    s.split_once(':').is_some_and(|(_, rest)| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// A domain entry as the list stores it: lowercase ASCII, no scheme, path, port, `*.` or
/// `www.` prefix. Accepts URLs and Unicode (IDN) names. `None` if it isn't a domain.
pub fn normalize_domain(entry: &str) -> Option<String> {
    let e = entry.trim().trim_start_matches("*.");
    if e.contains('*') {
        // A label pattern like `sparkasse-*.de`: keep as is, lowercased.
        let p = e.to_ascii_lowercase();
        return p.split('.').all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '*')).then_some(p);
    }
    let host = parse_url(e)?.host?;
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (host.contains('.') || !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(host)
}

/// Whether `host` is `domain` or one of its subdomains (label-wise, `*` matches within one
/// label); compares the lookalike skeletons too, so homoglyph and diacritic variants match.
pub fn host_matches(host: &str, domain: &str) -> bool {
    suffix_match(host, domain) || suffix_match(&skeleton(host), &skeleton(domain))
}

fn suffix_match(host: &str, pattern: &str) -> bool {
    let h: Vec<&str> = host.split('.').collect();
    let p: Vec<&str> = pattern.split('.').collect();
    p.len() <= h.len() && h[h.len() - p.len()..].iter().zip(&p).all(|(hl, pl)| glob(pl, hl))
}

/// `*` matches any run of characters within a label.
fn glob(pattern: &str, s: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == s,
        Some((pre, rest)) => {
            let Some(tail) = s.strip_prefix(pre) else { return false };
            (0..=tail.len()).filter(|&i| tail.is_char_boundary(i)).any(|i| glob(rest, &tail[i..]))
        }
    }
}

/// The host with punycode decoded, diacritics stripped and common Cyrillic/Greek lookalikes
/// mapped to Latin letters.
pub(crate) fn skeleton(host: &str) -> String {
    host.split('.')
        .map(|label| {
            let unicode = label.strip_prefix("xn--").and_then(punycode_decode).unwrap_or_else(|| label.to_string());
            fold(&unicode).chars().map(confusable).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn confusable(c: char) -> char {
    match c {
        'а' | 'α' => 'a',
        'в' | 'β' => 'b',
        'с' | 'ϲ' => 'c',
        'ԁ' => 'd',
        'е' | 'ε' => 'e',
        'ɡ' => 'g',
        'һ' => 'h',
        'і' | 'ι' | 'ı' | 'ӏ' => 'i',
        'ј' => 'j',
        'κ' | 'к' => 'k',
        'м' => 'm',
        'η' | 'п' => 'n',
        'о' | 'ο' | 'σ' => 'o',
        'р' | 'ρ' => 'p',
        'ԛ' => 'q',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' | 'μ' => 'u',
        'ν' | 'ѵ' => 'v',
        'ԝ' | 'ω' => 'w',
        'х' | 'χ' => 'x',
        'у' | 'γ' => 'y',
        'ᴢ' => 'z',
        c => c,
    }
}

/// RFC 3492 punycode decoding of one label (without `xn--`).
fn punycode_decode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    let (basic, ext) = match input.rfind('-') {
        Some(i) => (&input[..i], &input[i + 1..]),
        None => ("", input),
    };
    if !basic.is_ascii() {
        return None;
    }
    let mut out: Vec<char> = basic.chars().collect();
    let (mut n, mut i, mut bias) = (128u32, 0u32, 72u32);
    let mut bytes = ext.bytes().peekable();
    while bytes.peek().is_some() {
        let old_i = i;
        let mut w = 1u32;
        let mut k = BASE;
        loop {
            let digit = match bytes.next()? {
                b @ b'a'..=b'z' => b - b'a',
                b @ b'A'..=b'Z' => b - b'A',
                b @ b'0'..=b'9' => b - b'0' + 26,
                _ => return None,
            } as u32;
            i = i.checked_add(digit.checked_mul(w)?)?;
            let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
            if digit < t {
                break;
            }
            w = w.checked_mul(BASE - t)?;
            k += BASE;
        }
        let len = out.len() as u32 + 1;
        bias = adapt(i - old_i, len, old_i == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        out.insert(i as usize, char::from_u32(n)?);
        i += 1;
    }
    Some(out.into_iter().collect())
}

fn adapt(delta: u32, points: u32, first: bool) -> u32 {
    let mut delta = if first { delta / 700 } else { delta / 2 };
    delta += delta / points;
    let mut k = 0;
    while delta > (35 * 26) / 2 {
        delta /= 35;
        k += 36;
    }
    k + (36 * delta) / (delta + 38)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(u: &str) -> Option<String> {
        parse_url(u).and_then(|i| i.host)
    }

    #[test]
    fn finds_the_real_host() {
        let cases: &[(&str, Option<&str>)] = &[
            ("https://paypal.com/login", Some("paypal.com")),
            ("HTTPS://WWW.PayPal.COM", Some("www.paypal.com")),
            ("paypal.com", Some("paypal.com")),
            ("paypal.com/signin", Some("paypal.com")),
            ("paypal.com:443/x", Some("paypal.com")),
            ("https://paypal.com:8443", Some("paypal.com")),
            ("localhost:3000", Some("localhost")),
            ("//sparkasse.de/x", Some("sparkasse.de")),
            ("https://paypal.com.", Some("paypal.com")),
            // userinfo: the host is after the @
            ("https://paypal.com@evil.example", Some("evil.example")),
            ("https://evil.example@paypal.com", Some("paypal.com")),
            ("https://user:pw@paypal.com/", Some("paypal.com")),
            ("https://paypal.com%2F@evil.example", Some("evil.example")),
            ("https://evil.example#@paypal.com", Some("evil.example")),
            ("https://evil.example?@paypal.com", Some("evil.example")),
            // backslashes count as slashes in special schemes, as in browsers
            ("https://evil.example\\@paypal.com", Some("evil.example")),
            ("https:\\\\paypal.com", Some("paypal.com")),
            ("https://pay%70al.com", Some("paypal.com")),
            ("  https://pay\tpal.com \n", Some("paypal.com")),
            ("https://pay\u{200B}pal.com", Some("paypal.com")),
            ("https://münchen.de", Some("xn--mnchen-3ya.de")),
            ("blob:https://paypal.com/1234", Some("paypal.com")),
            ("view-source:https://paypal.com/", Some("paypal.com")),
            ("about:blank", None),
            ("data:text/html,hi", None),
            ("", None),
        ];
        for (input, want) in cases {
            assert_eq!(host(input).as_deref(), *want, "{input:?}");
        }
        assert_eq!(parse_url("whatsapp://send?text=hi").unwrap().scheme, "whatsapp");
        assert_eq!(parse_url("mailto:a@b.de").unwrap().scheme, "mailto");
    }

    #[test]
    fn matches_domains_and_subdomains_only() {
        let cases: &[(&str, &str, bool)] = &[
            ("paypal.com", "paypal.com", true),
            ("www.paypal.com", "paypal.com", true),
            ("a.b.paypal.com", "paypal.com", true),
            ("paypal.com.evil.example", "paypal.com", false),
            ("notpaypal.com", "paypal.com", false),
            ("paypal.co", "paypal.com", false),
            ("sparkasse-koelnbonn.de", "sparkasse-*.de", true),
            ("banking.sparkasse-koelnbonn.de", "sparkasse-*.de", true),
            ("sparkasse.de", "sparkasse-*.de", false),
            ("evil-sparkasse-x.de", "sparkasse-*.de", false),
            // lookalikes: Cyrillic а, Greek ο, diacritics
            (&host("https://pаypal.com").unwrap(), "paypal.com", true),
            (&host("https://pαypal.com").unwrap(), "paypal.com", true),
            (&host("https://päypal.com").unwrap(), "paypal.com", true),
            (&host("https://www.cοmmerzbank.de").unwrap(), "commerzbank.de", true),
            ("mabanque.bnpparibas", "bnpparibas", true),
        ];
        for (h, d, want) in cases {
            assert_eq!(host_matches(h, d), *want, "{h} vs {d}");
        }
    }

    #[test]
    fn decodes_punycode_like_the_url_crate_encodes_it() {
        for word in ["münchen", "bücher", "пример", "日本語", "straße-bank", "παράδειγμα"] {
            let ascii = host(&format!("https://{word}.de")).unwrap();
            let code = ascii.strip_suffix(".de").and_then(|l| l.strip_prefix("xn--")).unwrap();
            assert_eq!(punycode_decode(code), Some(word.to_lowercase()), "{word}");
        }
        assert_eq!(punycode_decode("mnchen-3ya").as_deref(), Some("münchen"));
        assert_eq!(punycode_decode("!!"), None);
    }

    #[test]
    fn normalizes_list_entries() {
        let cases: &[(&str, Option<&str>)] = &[
            ("paypal.com", Some("paypal.com")),
            ("https://www.PayPal.com/de/home", Some("paypal.com")),
            ("*.sparkasse.de", Some("sparkasse.de")),
            ("Sparkasse-München.de", Some("xn--sparkasse-mnchen-tzb.de")),
            ("sparkasse-*.de", Some("sparkasse-*.de")),
            ("bnpparibas", Some("bnpparibas")),
            ("", None),
            ("about:blank", None),
            ("a b", None),
        ];
        for (input, want) in cases {
            assert_eq!(normalize_domain(input).as_deref(), *want, "{input:?}");
        }
    }
}
