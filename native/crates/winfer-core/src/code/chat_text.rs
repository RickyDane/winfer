//! A chat read as text from the phone-style thread (`thread.get`): what `read_pane` shows of a
//! WinferCode pane on a winferd too old to give its transcript, and the final reply of a finished
//! sub-agent. The rows are `mobile::live_thread`'s: role user | assistant | tool | bg | notice | event.

use serde_json::Value;

/// The most characters of a transcript read (the rest of the start is cut).
pub const MAX_CHARS: usize = 24_000;
/// The most characters of a final reply passed on.
pub const MAX_REPLY: usize = 4_000;

fn text(row: &Value) -> &str {
    row["text"].as_str().unwrap_or_default().trim()
}

/// The last `lines` lines of the thread as text. Long transcripts lose their start (said so);
/// no rows at all read "(no messages yet)".
pub fn transcript(rows: &[Value], lines: usize) -> String {
    let mut parts = Vec::new();
    for row in rows {
        let t = text(row);
        let part = match row["role"].as_str().unwrap_or_default() {
            "user" if !t.is_empty() => format!("User: {t}"),
            "assistant" if !t.is_empty() => format!("Assistant: {t}"),
            "tool" if !t.is_empty() => format!("[{}{}] {t}", row["tool"].as_str().unwrap_or("tool"), if row["state"] == "failed" { " failed" } else { "" }),
            "bg" | "notice" | "event" if !t.is_empty() => format!("[{t}]"),
            _ => continue,
        };
        parts.push(part);
    }
    let all = parts.join("\n\n");
    if all.trim().is_empty() {
        return "(no messages yet)".to_string();
    }
    let lines_all: Vec<&str> = all.lines().collect();
    let cut_lines = lines_all.len().saturating_sub(lines.max(1));
    let mut out = lines_all[cut_lines..].join("\n").trim_start().to_string();
    let mut cut = cut_lines > 0;
    if out.chars().count() > MAX_CHARS {
        let skip = out.chars().count() - MAX_CHARS;
        out = out.chars().skip(skip).collect();
        cut = true;
    }
    if cut { format!("(earlier output cut)\n{out}") } else { out }
}

/// What the agent last said: its final reply, cut to `MAX_REPLY`; None when it said nothing yet.
pub fn final_reply(rows: &[Value]) -> Option<String> {
    let reply = rows.iter().rev().find(|r| r["role"] == "assistant" && !text(r).is_empty()).map(text)?;
    Some(if reply.chars().count() > MAX_REPLY { format!("{}…", reply.chars().take(MAX_REPLY).collect::<String>()) } else { reply.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows() -> Vec<Value> {
        vec![
            json!({"role": "user", "text": "Fix the build"}),
            json!({"role": "tool", "tool": "Bash", "text": "cargo build", "state": "failed"}),
            json!({"role": "assistant", "text": "It's the lockfile.\nRegenerating."}),
            json!({"role": "notice", "kind": "x", "text": "Compacted"}),
            json!({"role": "assistant", "text": "  Fixed and pushed.  "}),
        ]
    }

    #[test]
    fn a_thread_reads_as_text_with_its_tools_and_notes() {
        assert_eq!(transcript(&rows(), 80), "User: Fix the build\n\n[Bash failed] cargo build\n\nAssistant: It's the lockfile.\nRegenerating.\n\n[Compacted]\n\nAssistant: Fixed and pushed.");
    }

    #[test]
    fn an_empty_thread_says_so() {
        assert_eq!(transcript(&[], 80), "(no messages yet)");
        assert_eq!(transcript(&[json!({"role": "assistant", "text": " "})], 80), "(no messages yet)");
    }

    #[test]
    fn a_long_transcript_keeps_its_end_and_says_what_was_cut() {
        assert_eq!(transcript(&rows(), 2), "(earlier output cut)\nAssistant: Fixed and pushed.");
        let big = vec![json!({"role": "assistant", "text": "x".repeat(MAX_CHARS * 2)})];
        let t = transcript(&big, 400);
        assert!(t.starts_with("(earlier output cut)\n"));
        assert_eq!(t.chars().count(), "(earlier output cut)\n".chars().count() + MAX_CHARS);
    }

    #[test]
    fn the_final_reply_is_the_last_thing_said_and_is_cut_when_huge() {
        assert_eq!(final_reply(&rows()).as_deref(), Some("Fixed and pushed."));
        assert_eq!(final_reply(&[json!({"role": "user", "text": "hi"})]), None);
        let huge = vec![json!({"role": "assistant", "text": "y".repeat(MAX_REPLY + 50)})];
        let r = final_reply(&huge).unwrap();
        assert_eq!(r.chars().count(), MAX_REPLY + 1);
        assert!(r.ends_with('…'));
    }
}
