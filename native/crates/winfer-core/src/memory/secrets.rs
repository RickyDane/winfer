//! Secret filter preventing passwords, API keys, tokens, private keys, and vault secret names
//! from ever being written to Jarvis's memory or observation buffer.

use regex::Regex;
use std::sync::OnceLock;

use super::types::MemoryError;

struct PatternRule {
    label: &'static str,
    regex: Regex,
}

fn builtin_rules() -> &'static [PatternRule] {
    static RULES: OnceLock<Vec<PatternRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let specs: &[(&str, &str)] = &[
            ("private key block", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----"),
            ("OpenAI/Anthropic API key", r"\bsk-(?:proj-|ant-|live-|test-)?[A-Za-z0-9_-]{20,}\b"),
            ("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b"),
            ("GitLab token", r"\bglpat-[A-Za-z0-9_-]{20,}\b"),
            ("AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
            ("Google API key", r"\bAIza[0-9A-Za-z_-]{35}\b"),
            ("Slack token", r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b"),
            ("Stripe key", r"\b(?:sk|pk|rk)_(?:live|test)_[0-9A-Za-z]{16,}\b"),
            ("JWT token", r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"),
            ("Authorization header token", r"(?i)\b(?:bearer|basic)\s+[A-Za-z0-9._~+/=-]{16,}"),
            (
                "credential assignment",
                r"(?i)\b(?:password|passwort|passwd|pwd|secret|api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|private[_-]?key|client[_-]?secret)\s*[:=]\s*\S+",
            ),
        ];
        specs
            .iter()
            .map(|(label, pat)| PatternRule { label, regex: Regex::new(pat).expect("valid secret regex") })
            .collect()
    })
}

/// Checks text against common secret patterns, high-entropy tokens, and caller-supplied vault
/// secret names.
#[derive(Clone, Debug, Default)]
pub struct SecretFilter {
    vault_names: Vec<String>,
}

impl SecretFilter {
    pub fn new(vault_names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let vault_names = vault_names
            .into_iter()
            .map(Into::into)
            .map(|s| s.trim().to_string())
            .filter(|s| s.len() >= 3)
            .collect();
        Self { vault_names }
    }

    /// Replaces the list of known vault secret names.
    pub fn set_vault_names(&mut self, vault_names: impl IntoIterator<Item = impl Into<String>>) {
        self.vault_names = vault_names
            .into_iter()
            .map(Into::into)
            .map(|s| s.trim().to_string())
            .filter(|s| s.len() >= 3)
            .collect();
    }

    pub fn vault_names(&self) -> &[String] {
        &self.vault_names
    }

    /// Returns `Ok(())` if `text` is safe to store, or `Err(MemoryError::SecretRejected)` if it
    /// matches a secret pattern, high-entropy token, or configured vault secret name.
    pub fn check(&self, text: &str) -> Result<(), MemoryError> {
        for rule in builtin_rules() {
            if rule.regex.is_match(text) {
                return Err(MemoryError::SecretRejected { reason: format!("matched {}", rule.label) });
            }
        }

        if let Some(name) = self.matched_vault_name(text) {
            return Err(MemoryError::SecretRejected { reason: format!("references vault secret '{name}'") });
        }

        if has_high_entropy_token(text) {
            return Err(MemoryError::SecretRejected { reason: "contains high-entropy secret-like token".to_string() });
        }

        Ok(())
    }

    fn matched_vault_name(&self, text: &str) -> Option<&str> {
        if self.vault_names.is_empty() {
            return None;
        }
        let lower = text.to_lowercase();
        for name in &self.vault_names {
            let needle = name.to_lowercase();
            if contains_identifier(&lower, &needle) {
                return Some(name.as_str());
            }
        }
        None
    }
}

/// Checks whether `needle` appears in `haystack` on non-alphanumeric boundaries.
fn contains_identifier(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let before_ok = haystack[..pos].chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let after_pos = pos + needle.len();
        let after_ok = haystack[after_pos..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if before_ok && after_ok {
            return true;
        }
        start = pos + needle.len().max(1);
    }
    false
}

/// Detects standalone high-entropy strings typical of randomly generated keys or tokens while
/// ignoring normal prose, URLs, and filesystem paths.
fn has_high_entropy_token(text: &str) -> bool {
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | ',' | '.' | ';' | '(' | ')' | '[' | ']' | '{' | '}'));
        if token.len() < 24 {
            continue;
        }
        if token.starts_with("http://") || token.starts_with("https://") || token.starts_with('/') || token.starts_with("~/") {
            continue;
        }
        // Skip path-like segments with multiple slashes or dots (e.g. file paths, module names).
        if token.matches('/').count() >= 2 || token.matches('\\').count() >= 2 {
            continue;
        }
        // Skip standard UUIDs (8-4-4-4-12 hex with hyphens).
        if is_uuid(token) {
            continue;
        }

        let is_hex = token.len() >= 32 && token.bytes().all(|b| b.is_ascii_hexdigit());
        if is_hex && shannon_entropy(token) >= 3.5 {
            return true;
        }

        let mut classes = 0u8;
        if token.bytes().any(|b| b.is_ascii_lowercase()) {
            classes += 1;
        }
        if token.bytes().any(|b| b.is_ascii_uppercase()) {
            classes += 1;
        }
        if token.bytes().any(|b| b.is_ascii_digit()) {
            classes += 1;
        }
        if token.bytes().any(|b| matches!(b, b'+' | b'/' | b'=' | b'_' | b'-' | b'!' | b'@' | b'#' | b'$' | b'%' | b'^' | b'*')) {
            classes += 1;
        }

        if classes >= 3 && shannon_entropy(token) >= 4.2 {
            return true;
        }
    }
    false
}

fn is_uuid(s: &str) -> bool {
    if s.len() != 36 {
        return false;
    }
    let b = s.as_bytes();
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    let len = s.len() as f64;
    for &b in s.as_bytes() {
        counts[b as usize] += 1;
    }
    let mut entropy = 0.0;
    for &c in &counts {
        if c > 0 {
            let p = c as f64 / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}
