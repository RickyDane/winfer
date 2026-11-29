//! The questions a pane's agent waits on, as an orchestrator reads and answers them
//! (`answer_agent`): WinferCode's AskUserQuestion and winfer's `ask_user`, which winfer holds as
//! data, and Claude Code's own picker in a terminal, read off the screen.

use crate::code::protocol::Question;
use crate::request::{clean, read_options};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub const ANSWER_AGENT: &str = "answer_agent";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Asked {
    pub header: String,
    pub question: String,
    /// (label, description or empty)
    pub options: Vec<(String, String)>,
    pub multi: bool,
}

impl From<&Question> for Asked {
    fn from(q: &Question) -> Self {
        let options = q.options.iter().map(|o| (o.label.clone(), o.description.clone())).collect();
        Asked { header: q.header.clone(), question: q.question.clone(), options, multi: q.multi }
    }
}

/// `answer_agent` as an MCP tool.
pub fn tool() -> Value {
    json!({
        "name": ANSWER_AGENT,
        "description": "Answer the question a pane's agent is waiting on (AskUserQuestion, ask_user, Claude Code's single-choice picker); read_pane shows the question and its options. send_to_pane doesn't answer it. Not for permission requests (approve_agent). Answer only what's clear from the request, the code or a sensible default, then tell the user in one line; a decision that's theirs goes to them.",
        "inputSchema": { "type": "object", "properties": {
            "pane": { "type": ["integer", "string"], "description": "As in read_pane: its number, \"workspace/N\" or \"machine:N\"" },
            "answers": { "type": "array", "items": { "type": "array", "items": { "type": "string" } }, "description": "One list per open question, in order: the option label (several only for a multi-select question), or your own text. E.g. [[\"Postgres\"]]" }
        }, "required": ["pane", "answers"] }
    })
}

/// The open questions in full, for `read_pane`.
pub fn describe(asked: &[Asked]) -> String {
    let count = if asked.len() == 1 { "a question".to_string() } else { format!("{} questions", asked.len()) };
    let mut out = format!("[winfer] Waiting for an answer to {count} (answer_agent, one list per question):");
    for (i, q) in asked.iter().enumerate() {
        let header = if q.header.is_empty() { String::new() } else { format!("[{}] ", q.header) };
        let how = match (q.options.is_empty(), q.multi) {
            (true, _) => "free text",
            (false, true) => "multi-select: one or more, or your own text",
            (false, false) => "pick one, or your own text",
        };
        out.push_str(&format!("\n{}. {header}{} ({how})", i + 1, q.question));
        for (label, detail) in &q.options {
            let detail = if detail.is_empty() { String::new() } else { format!(": {detail}") };
            out.push_str(&format!("\n   - {label}{detail}"));
        }
    }
    out
}

/// One line for a "needs input" event (which gets cut off: what to do comes first).
pub fn summary(asked: &[Asked]) -> String {
    let Some(q) = asked.first() else { return String::new() };
    let more = if asked.len() > 1 { format!(" (+{} more)", asked.len() - 1) } else { String::new() };
    let options: Vec<&str> = q.options.iter().map(|o| o.0.as_str()).collect();
    let options = if options.is_empty() { String::new() } else { format!(" [{}]", options.join(" | ")) };
    let text = format!("question, see read_pane, answer_agent{more}: {}{options}", q.question);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bare(label: &str) -> String {
    let label = label.trim().to_lowercase();
    label.strip_suffix("(recommended)").map_or(label.as_str(), str::trim_end).to_string()
}

/// The option `answer` names, ignoring case and a "(Recommended)" mark.
fn option_named(q: &Asked, answer: &str) -> Option<usize> {
    q.options.iter().position(|o| o.0.trim().eq_ignore_ascii_case(answer.trim())).or_else(|| q.options.iter().position(|o| bare(&o.0) == bare(answer)))
}

/// `answer_agent`'s `answers` as one answer text per open question: option labels as the agent
/// wrote them (several joined for a multi-select), anything else as typed.
pub fn resolve(asked: &[Asked], answers: &Value) -> Result<Vec<String>, String> {
    let fail = |why: String| format!("Not answered: {why}\n{}", describe(asked));
    let strings = |v: &Value| -> Option<Vec<String>> {
        let list = match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(l) => l.iter().map(|x| x.as_str().map(str::to_string)).collect::<Option<_>>()?,
            _ => return None,
        };
        Some(list.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
    };
    let list = match answers {
        // One question: its answer (or its picks) may come without the outer list.
        Value::String(_) => vec![answers.clone()],
        Value::Array(l) if asked.len() == 1 && asked[0].multi && l.len() > 1 && l.iter().all(Value::is_string) => vec![answers.clone()],
        Value::Array(l) => l.clone(),
        _ => return Err(fail("give answers, one list per question.".into())),
    };
    if list.len() != asked.len() {
        return Err(fail(format!("{} answers for {} open questions.", list.len(), asked.len())));
    }
    asked
        .iter()
        .zip(&list)
        .map(|(q, v)| {
            let picks = strings(v).filter(|p| !p.is_empty()).ok_or_else(|| fail(format!("no answer for “{}”.", q.question)))?;
            if picks.len() > 1 && !q.multi {
                return Err(fail(format!("“{}” takes one answer.", q.question)));
            }
            Ok(picks.iter().map(|p| option_named(q, p).map_or_else(|| p.clone(), |i| q.options[i].0.clone())).collect::<Vec<_>>().join(", "))
        })
        .collect()
}

/// "“Which?” → “A”", for the caller and the activity log.
pub fn answered(asked: &[Asked], answers: &[String]) -> String {
    asked.iter().zip(answers).map(|(q, a)| format!("“{}” → “{a}”", q.question)).collect::<Vec<_>>().join("; ")
}

/// Claude Code's AskUserQuestion picker as a terminal shows it: one single-choice question.
#[derive(Clone, Debug, PartialEq)]
pub struct Picker {
    pub asked: Asked,
    /// The number of the "Type something" row.
    type_row: usize,
}

impl Picker {
    /// The keys that give `answer` (as `resolve` returns it): the digit to press, then the text to
    /// type and submit when it isn't one of the options.
    pub fn keys(&self, answer: &str) -> Result<(String, Option<String>), String> {
        let (n, typed) = match option_named(&self.asked, answer) {
            Some(i) => (i + 1, None),
            None => (self.type_row, Some(answer.to_string())),
        };
        if n > 9 {
            return Err("That option is past 9, which can't be typed: the user answers it in the pane.".into());
        }
        Ok((n.to_string(), typed))
    }
}

pub const PICKER_UNSUPPORTED: &str = "[winfer] It shows a picker answer_agent can't fill in reliably (multi-select or several questions in a terminal): ask the user to answer it in the pane.";

static CHECKBOX_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[❯>›▶]\s*)?\d{1,2}[.)]\s+\[[ xX✓✔]?\]").unwrap());

/// The question picker at the bottom of a Claude Code screen. `None`: there's none (permission
/// prompts have no "Type something" row); `Err`: one that typing can't answer reliably.
pub fn claude_picker(screen: &str) -> Option<Result<Picker, &'static str>> {
    let all: Vec<String> = screen.split('\n').map(clean).filter(|l| !l.is_empty()).collect();
    let lines = &all[all.len().saturating_sub(40)..];
    // Only a picker still on screen: its key hints end it.
    if !lines.iter().rev().take(3).any(|l| l.contains("Enter to select")) {
        return None;
    }
    let (options, start) = read_options(lines)?;
    let type_row = options.iter().position(|o| o.label.starts_with("Type something"))?;
    // The tab bar of a form: "← ☐ Library ☐ Style ✔ Submit →".
    let form = lines[..start].iter().any(|l| l.contains("Submit") && l.contains(['☐', '☒', '←']));
    if form || lines[start..].iter().any(|l| CHECKBOX_ROW.is_match(l)) {
        return Some(Err(PICKER_UNSUPPORTED));
    }
    let head = lines[..start].iter().rposition(|l| l.starts_with(['☐', '☒']));
    let from = head.map_or(start.saturating_sub(1), |h| h + 1);
    let header = head.map(|h| lines[h].trim_start_matches(['☐', '☒']).trim().to_string()).unwrap_or_default();
    let asked = Asked {
        header,
        question: lines[from..start].join(" "),
        options: options[..type_row].iter().map(|o| (o.label.clone(), o.detail.clone().unwrap_or_default())).collect(),
        multi: false,
    };
    Some(Ok(Picker { asked, type_row: type_row + 1 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str, options: &[&str], multi: bool) -> Asked {
        Asked { header: String::new(), question: text.into(), options: options.iter().map(|o| (o.to_string(), String::new())).collect(), multi }
    }

    #[test]
    fn answers_name_options_or_say_their_own() {
        let asked = [q("DB?", &["Postgres (Recommended)", "SQLite"], false), q("Extras?", &["Auth", "Logs"], true)];
        let got = resolve(&asked, &json!([["postgres"], ["auth", "LOGS", "metrics"]])).unwrap();
        assert_eq!(got, ["Postgres (Recommended)", "Auth, Logs, metrics"]);
        assert_eq!(resolve(&asked, &json!(["DuckDB", ["Auth"]])).unwrap(), ["DuckDB", "Auth"]);
        assert_eq!(answered(&asked[..1], &got), "“DB?” → “Postgres (Recommended)”");
    }

    #[test]
    fn one_question_takes_a_flat_answer() {
        assert_eq!(resolve(&[q("DB?", &["pg"], false)], &json!("pg")).unwrap(), ["pg"]);
        assert_eq!(resolve(&[q("Extras?", &["A", "B"], true)], &json!(["a", "b"])).unwrap(), ["A, B"]);
    }

    #[test]
    fn wrong_answers_say_what_is_asked() {
        let asked = [q("DB?", &["pg", "lite"], false), q("Go?", &["Yes"], false)];
        for bad in [json!([["pg"]]), json!([["pg", "lite"], ["Yes"]]), json!([["pg"], [" "]]), json!(null), json!([[1], ["Yes"]])] {
            let e = resolve(&asked, &bad).unwrap_err();
            assert!(e.starts_with("Not answered") && e.contains("1. DB?") && e.contains("- lite"), "{e}");
        }
    }

    #[test]
    fn descriptions_and_summaries_carry_the_options() {
        let mut asked = q("Which\nlook?", &["Classic", "Modern"], true);
        asked.header = "Style".into();
        asked.options[0].1 = "Grey".into();
        assert_eq!(describe(&[asked.clone()]), "[winfer] Waiting for an answer to a question (answer_agent, one list per question):\n1. [Style] Which\nlook? (multi-select: one or more, or your own text)\n   - Classic: Grey\n   - Modern");
        assert_eq!(summary(&[asked.clone(), asked]), "question, see read_pane, answer_agent (+1 more): Which look? [Classic | Modern]");
    }

    const PICKER: &str = "⏺ I need to know one thing.\n──────\n ☐ Style\n\nWhich look should it have?\n\n❯ 1. Classic\n     Platinum-grey\n  2. Modern\n     Glass blur\n  3. Type something.\n──────\n  4. Chat about this\n\nEnter to select · ↑/↓ to navigate · Esc to cancel";

    #[test]
    fn a_claude_picker_is_answered_by_its_digit_or_typed() {
        let p = claude_picker(PICKER).unwrap().unwrap();
        assert_eq!((p.asked.header.as_str(), p.asked.question.as_str()), ("Style", "Which look should it have?"));
        assert_eq!(p.asked.options.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), ["Classic", "Modern"]);
        assert_eq!(p.keys("modern").unwrap(), ("2".into(), None));
        assert_eq!(p.keys("Something retro").unwrap(), ("3".into(), Some("Something retro".into())));
    }

    #[test]
    fn permission_prompts_and_old_pickers_are_not_questions() {
        let permission = "Bash command\nrm -rf build\nDo you want to proceed?\n❯ 1. Yes\n2. No, and tell Claude\nEsc to cancel";
        assert_eq!(claude_picker(permission), None);
        // A question answered earlier, still in the scrollback above a permission prompt.
        assert_eq!(claude_picker(&format!("{PICKER}\n{permission}")), None);
        assert_eq!(claude_picker(&format!("{PICKER}\n⏺ Thanks.\nDone.\n> \n? for shortcuts")), None);
    }

    #[test]
    fn forms_and_multi_select_pickers_are_left_to_the_user() {
        let multi = PICKER.replace("1. Classic", "1. [ ] Classic").replace("2. Modern", "2. [ ] Modern");
        assert_eq!(claude_picker(&multi), Some(Err(PICKER_UNSUPPORTED)));
        let form = PICKER.replace(" ☐ Style", "←  ☐ Style  ☐ Dock  ✔ Submit  →");
        assert_eq!(claude_picker(&form), Some(Err(PICKER_UNSUPPORTED)));
    }
}
