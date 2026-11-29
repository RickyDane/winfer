//! Markdown file parsing and rendering for Jarvis memory areas.
//!
//! Each entry is rendered as a Markdown list item carrying its stable ID in a trailing HTML
//! comment (`- <text> <!-- id:<id> -->`), so hand edits in the file viewer remain mappable back
//! to `index.jsonl`.

use std::collections::BTreeMap;

use super::types::{Area, Conflict, Entry, normalize_entry_text};

/// A single bullet item parsed from a Markdown area file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedItem {
    /// Entry ID from a trailing `<!-- id:... -->` comment, or `None` for a newly hand-added item.
    pub id: Option<String>,
    /// Normalized item text with the trailing ID comment stripped.
    pub text: String,
}

/// Parses list items (`- ...` or `* ...`) from a Markdown file.
///
/// Headings, blank lines, and blockquote conflict notices (`> ...`) are ignored.
pub fn parse_markdown(content: &str) -> Vec<ParsedItem> {
    let mut items = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let body = if let Some(rest) = trimmed.strip_prefix("- ") {
            rest
        } else if let Some(rest) = trimmed.strip_prefix("* ") {
            rest
        } else {
            continue;
        };

        let (text_part, id) = extract_trailing_id(body);
        let text = normalize_entry_text(text_part);
        if text.is_empty() {
            continue;
        }
        items.push(ParsedItem { id, text });
    }
    items
}

/// Renders all entries for an area into a clean Markdown document.
///
/// Active conflicts for entries in this area are shown as blockquotes (`>`) right below their
/// entry so they are visible in the Markdown viewer without being re-parsed as new entries.
pub fn render_markdown(area: &Area, entries: &[&Entry], conflicts: &[&Conflict]) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(&area.heading());
    out.push('\n');

    if entries.is_empty() {
        return out;
    }

    let mut by_entry: BTreeMap<&str, Vec<&Conflict>> = BTreeMap::new();
    for c in conflicts {
        by_entry.entry(c.entry_id.as_str()).or_default().push(c);
    }

    out.push('\n');
    for entry in entries {
        let text = normalize_entry_text(&entry.text);
        out.push_str("- ");
        out.push_str(&text);
        out.push_str(" <!-- id:");
        out.push_str(&entry.id);
        out.push_str(" -->\n");

        if let Some(list) = by_entry.get(entry.id.as_str()) {
            for c in list {
                out.push_str("  > Konflikt (");
                out.push_str(&c.loser_origin);
                out.push_str("): ");
                out.push_str(&normalize_entry_text(&c.loser_text));
                out.push('\n');
            }
        }
    }

    out
}

/// Strips a trailing `<!-- id:... -->` HTML comment from a list item body if present.
fn extract_trailing_id(body: &str) -> (&str, Option<String>) {
    let trimmed = body.trim_end();
    let Some(without_end) = trimmed.strip_suffix("-->") else {
        return (trimmed, None);
    };
    let Some(start) = without_end.rfind("<!--") else {
        return (trimmed, None);
    };
    let inner = without_end[start + 4..].trim();
    let Some(id_raw) = inner.strip_prefix("id:") else {
        return (trimmed, None);
    };
    let id = id_raw.trim();
    if id.is_empty() {
        return (trimmed, None);
    }
    (trimmed[..start].trim_end(), Some(id.to_string()))
}
