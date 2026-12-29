//! What a winfer code chat pane shows a paired phone: its live thread and the exact approval or
//! question it waits on (port of `features/mobile/liveThread.ts`). The chat knows these itself, so
//! nothing is read back off a screen.

use super::names::{effort_levels, match_model, model_name};
use super::state::{CodeState, Item};
use crate::request::{AgentRequest, RequestOption};
use serde_json::{Value, json};
use std::borrow::Cow;

/// One of Home's app events as a phone notice: `event` says which kind, `detail` holds a
/// question, error or report in full.
fn event_row(id: &str, e: &super::home_event::HomeEvent, at: u64) -> Value {
    use super::home_event::EventKind::*;
    let kind = match e.kind {
        Finished => "finished",
        NeedsInput => "needs-input",
        Error | Quota => "error",
        Report => "report",
        BgExit => "bg",
        Opened | Mention | ModelMention => "prompt",
        Info => "info",
    };
    json!({ "id": id, "role": "notice", "kind": "event", "event": kind, "text": e.summary(), "detail": e.detail, "ts": (at > 0).then_some(at) })
}

/// The transcript as the phone's thread: your messages, the replies, and a row per tool call.
pub fn live_thread(state: &CodeState, limit: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for item in &state.items {
        match item {
            Item::User { key, text, at, images } => match super::home_event::parse_message(text).filter(|e| !e.is_empty()) {
                // Home's app events: a compact line each. Phones that don't know kind "event" show
                // it as a plain note, so older apps keep working.
                Some(events) => out.extend(events.iter().enumerate().map(|(n, e)| event_row(&format!("{key}-{n}"), e, *at))),
                None => {
                    let mut row = json!({ "id": key, "role": "user", "text": text, "ts": (*at > 0).then_some(*at) });
                    // When its turn ended, or that it's part of the running one.
                    if let Some(ms) = state.turn_times.get(key) {
                        row["ended"] = json!(ms.filter(|_| *at > 0).map(|ms| *at + ms));
                    } else if state.busy && *at > 0 {
                        row["live"] = json!(true);
                    }
                    // Its attached pictures, by position; the phone asks for each with `media`.
                    if !images.is_empty() {
                        row["images"] = images.iter().map(|i| json!({ "name": picture_name(i) })).collect();
                    }
                    out.push(row);
                }
            },
            // An orchestrator's "[silent]" (the event needed nothing from the user) isn't a reply.
            Item::Text { text, .. } if super::home_event::is_silent(text) => {}
            Item::Text { key, text, .. } => out.push(json!({ "id": key, "role": "assistant", "text": text, "ts": null })),
            Item::Tool { key, name, title, input, ok, started, ended, .. } => {
                let task = state.tasks.iter().find(|t| t.ev.tool_id.as_deref() == Some(key.as_str()));
                let status = match task.and_then(|t| t.ev.status.as_deref()) {
                    Some("running") => "running",
                    Some("failed") => "failed",
                    _ if ended.is_none() => "running",
                    _ if *ok == Some(false) => "failed",
                    _ => "done",
                };
                let desc = input.get("description").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
                let summary = super::tool_summary::display_title(name, input, title);
                let mut row = json!({
                    "id": key,
                    "role": "tool",
                    "text": if summary.is_empty() { name } else { &summary },
                    "tool": name,
                    "ts": (*started > 0).then_some(*started),
                    "ended": ended.filter(|e| *e > 0),
                    "state": status,
                    "background": task.is_some(),
                });
                if let Some(d) = desc {
                    row["desc"] = json!(d);
                }
                // A finished `visualize` call is a chart on the phone too.
                if let Some(report) = (status != "failed").then(|| winfer_backend::viz::phone_report(name, input)).flatten() {
                    row["report"] = report;
                }
                // A finished `show_image` / `show_html` is a picture or a page: the phone fetches it
                // with a `media` request (`media`), the row only says what it is.
                if status == "done" {
                    if let Some(m) = media_marker(name, input) {
                        row["media"] = m;
                    }
                }
                out.push(row);
            }
            Item::Notice { key, text, error: false } => {
                if let Some(n) = super::bg_note::parse(text) {
                    let detail = [n.cmd.as_str(), n.output.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
                    out.push(json!({ "id": key, "role": "bg", "text": n.title(), "detail": detail, "state": if n.failed() { "failed" } else { "done" }, "ts": null }));
                } else if let Some(kind) = notice_kind(text) {
                    out.push(json!({ "id": key, "role": "notice", "kind": kind, "text": text, "ts": null }));
                }
            }
            Item::Compaction { key, c } => {
                out.push(json!({ "id": key, "role": "notice", "kind": "compact", "text": c.text(), "ts": null }));
            }
            _ => {}
        }
    }
    if let (true, Some(Item::Reasoning { key, streaming: true, started, .. })) = (state.busy, state.items.last()) {
        out.push(json!({ "id": key, "role": "thinking", "text": "", "ts": started }));
    }
    let skip = out.len().saturating_sub(limit);
    out.split_off(skip)
}

/// What a finished `show_image` / `show_html` row tells the phone: what to fetch and how to label it.
fn media_marker(name: &str, input: &Value) -> Option<Value> {
    use winfer_backend::media::{ImageSpec, is_show_html, is_show_image};
    if is_show_image(name) {
        let spec = ImageSpec::parse(input).ok()?;
        return Some(json!({ "kind": "image", "caption": spec.caption, "alt": spec.alt }));
    }
    if is_show_html(name) {
        let args = winfer_backend::media::args_of(input, &["html", "path"]);
        let title = args.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
        let height = args.get("height").and_then(Value::as_f64).map(|h| h.round().clamp(80.0, 1600.0) as u32);
        return Some(json!({ "kind": "html", "title": title, "height": height }));
    }
    None
}

/// The biggest picture or page sent to a phone in one frame (raw bytes; relay frames are 1 MiB and
/// base64'd twice).
const MEDIA_MAX: usize = 380 * 1024;

/// The chat's tool call `id` (a copy, to read its picture off the UI thread).
pub fn tool_item(state: &CodeState, id: &str) -> Option<Item> {
    state.items.iter().find(|i| matches!(i, Item::Tool { key, .. } if key == id)).cloned()
}

/// The phone's theme from a `media` request: `vars` as `[[name, value], …]` (names without `--`).
/// Only plain names and values are kept, as they go into the page's CSS.
pub fn theme_of(vars: &Value, dark: bool) -> (Vec<(String, String)>, bool) {
    let plain = |s: &str, extra: &str| !s.is_empty() && s.len() <= 200 && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c));
    let list = vars.as_array().into_iter().flatten().filter_map(|p| Some((p.get(0)?.as_str()?, p.get(1)?.as_str()?)));
    (list.filter(|(k, v)| plain(k, "-") && plain(v, " #.,%()'\"-_/")).map(|(k, v)| (k.to_string(), v.to_string())).collect(), dark)
}

/// What a phone's `media {paneId, toolId}` gets: the picture (a JPEG small enough for a frame) or the
/// page of the chat's tool call `id`. `vars` and `dark` are the phone's theme, put in the page.
pub fn media(tool: &Item, vars: &[(String, String)], dark: bool) -> Result<Value, String> {
    use winfer_backend::media::{self, Fit, HtmlSpec, is_show_html, is_show_image};
    let Item::Tool { name, input, output, ok, .. } = tool else { return Err("That message has no picture or page.".into()) };
    if *ok == Some(false) {
        return Err("That call failed, so there is nothing to show.".into());
    }
    if is_show_image(name) {
        let file = media::stored_of(output).map(std::path::PathBuf::from).filter(|f| f.is_file()).ok_or("This picture is kept on another machine.")?;
        let bytes = std::fs::read(&file).map_err(|e| format!("can't read the picture: {e}"))?;
        let (mime, data) = fit_picture(&bytes)?;
        return Ok(json!({ "t": "media", "kind": "image", "mime": mime, "data": crate::connect_term::b64(&data) }));
    }
    if is_show_html(name) {
        let args = media::shown_html_args(input, output).ok_or("This page is kept on another machine.")?;
        let spec = HtmlSpec::parse(&args)?;
        let vars: Vec<(&str, String)> = vars.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let page = media::page(&spec.html, &media::theme_css(&vars, dark), dark, Fit::Width);
        if page.len() > MEDIA_MAX * 2 {
            return Err(format!("This page is too big for the phone ({} KB).", page.len() / 1024));
        }
        return Ok(json!({ "t": "media", "kind": "html", "html": page, "title": spec.title, "height": spec.height }));
    }
    Err("That message has no picture or page.".into())
}

/// The biggest picture file read for a phone.
const PICTURE_MAX: u64 = 64 << 20;

/// The file name of a user message's picture; None for a pasted one (a data URL).
fn picture_name(image: &str) -> Option<&str> {
    (!image.starts_with("data:")).then(|| image.rsplit(['/', '\\']).next().unwrap_or(image))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten() {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a message's `text` names the picture `path` (as written, or percent-encoded by the
/// phone's markdown). A phone gets only pictures its chat names, not any file here.
pub fn names_picture(text: &str, path: &str) -> bool {
    !path.trim().is_empty() && (text.contains(path) || text.contains(&percent_decode(path)))
}

/// Why a `media {path}` got nothing.
pub const NOT_NAMED: &str = "This chat doesn't show that picture.";

/// Whether a `media` request asks for a picture of the chat's text (feature `pictures`) rather than
/// for a tool row's: `{toolId, image: n}`, the user's message `toolId`'s nth, or `{path}`, a file a
/// message names.
pub fn asks_picture(req: &Value) -> bool {
    req["path"].is_string() || req["image"].is_u64()
}

/// Where the picture such a request asks for is, for [`picture`].
pub fn asked_picture(state: &CodeState, req: &Value) -> Result<String, String> {
    if let Some(path) = req["path"].as_str() {
        let named = state.items.iter().any(|i| matches!(i, Item::User { text, .. } | Item::Text { text, .. } if names_picture(text, path)));
        return named.then(|| path.to_string()).ok_or_else(|| NOT_NAMED.into());
    }
    let (id, n) = (req["toolId"].as_str().unwrap_or_default(), req["image"].as_u64().unwrap_or(0) as usize);
    let found = state.items.iter().find_map(|i| match i {
        Item::User { key, images, .. } if key == id => images.get(n).cloned(),
        _ => None,
    });
    found.ok_or_else(|| "That message is gone.".into())
}

/// The `media` answer for a picture: a data URL, or a file (absolute, `~/`, `file://` or relative
/// to the chat's folder `cwd`), in a size that fits one frame.
pub fn picture(source: &str, cwd: &str) -> Result<Value, String> {
    let bytes = match source.strip_prefix("data:") {
        Some(url) => crate::connect_term::unb64(url.split_once("base64,").map_or("", |(_, data)| data)),
        None => {
            let cwd = crate::folders::expand(cwd);
            let written = source.strip_prefix("file://").unwrap_or(source);
            let file = [written.to_string(), percent_decode(written)]
                .iter()
                .map(|p| winfer_backend::media::resolve(&crate::folders::strip_drive_slash(p), &cwd))
                .find(|f| f.is_file())
                .ok_or("This picture isn't on this machine.")?;
            let size = std::fs::metadata(&file).map_err(|e| format!("can't read the picture: {e}"))?.len();
            if size > PICTURE_MAX {
                return Err(format!("This picture is too big ({} MB).", size >> 20));
            }
            std::fs::read(&file).map_err(|e| format!("can't read the picture: {e}"))?
        }
    };
    let (mime, data) = fit_picture(&bytes)?;
    Ok(json!({ "t": "media", "kind": "image", "mime": mime, "data": crate::connect_term::b64(&data) }))
}

/// `bytes` as something a phone can take in one frame: a small enough picture goes as it is, a
/// bigger one is scaled down and sent as a JPEG.
fn fit_picture(bytes: &[u8]) -> Result<(&'static str, Vec<u8>), String> {
    let kind = winfer_backend::media::format_of(bytes).ok_or("not a picture")?;
    let mime = match kind {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/jpeg",
    };
    if bytes.len() <= MEDIA_MAX {
        return Ok((mime, bytes.to_vec()));
    }
    let img = image::load_from_memory(bytes).map_err(|e| format!("can't read the picture: {e}"))?;
    for (side, quality) in [(1600, 80), (1280, 75), (1000, 70), (720, 65), (480, 60)] {
        let small = if img.width().max(img.height()) > side { img.thumbnail(side, side) } else { img.clone() };
        // JPEG has no transparency: lay it on white.
        let rgba = small.to_rgba8();
        let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
        for (x, y, p) in rgba.enumerate_pixels() {
            let a = u32::from(p[3]);
            let mix = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
            rgb.put_pixel(x, y, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
        }
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&rgb).map_err(|e| e.to_string())?;
        if out.len() <= MEDIA_MAX {
            return Ok(("image/jpeg", out));
        }
    }
    Err("That picture is too big for the phone.".into())
}

/// Which of the harness's notices the phone shows too: compaction, micro-compaction and a move
/// to another account (or a wait) over a usage limit. The texts are the backends' (`harness/backend`).
fn notice_kind(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.starts_with("Micro-compacted") {
        Some("microcompact")
    } else if t.starts_with("Context compacted") || t.starts_with("Conversation compacted") || t.starts_with("Compacting the conversation") || t.starts_with("Couldn't compact the context") || (t.starts_with("Context ") && t.ends_with("compacting…")) {
        Some("compact")
    } else if (t.starts_with("Account \"") && t.contains("out of usage")) || t.starts_with("Continuing on \"") || t.starts_with("Queued until the usage limit resets") || t.starts_with("The usage limit has reset") {
        Some("account")
    } else {
        None
    }
}

/// The first pending approval or question as the phone shows it. For a form of several questions,
/// `answered` is how many the phone has answered so far.
pub fn request(state: &CodeState, answered: usize) -> Option<AgentRequest> {
    let a = state.approvals.first()?;
    if a.questions.is_empty() {
        let detail = a.detail.trim();
        let head = format!("Allow {}?\n{}", if a.tool.is_empty() { "this" } else { &a.tool }, a.title);
        let text = if detail.is_empty() || detail == a.title { head } else { format!("{head}\n\n{}", detail.chars().take(600).collect::<String>()) };
        return Some(AgentRequest { kind: "approval", text, options: None, order: None });
    }
    let total = a.questions.len();
    let q = &a.questions[answered.min(total - 1)];
    let progress = if total > 1 { format!("({}/{})", answered.min(total - 1) + 1, total) } else { String::new() };
    let head = match (q.header.is_empty(), progress.is_empty()) {
        (false, true) => format!("{}\n", q.header),
        (false, false) => format!("{} {progress}\n", q.header),
        (true, false) => format!("{progress}\n"),
        (true, true) => String::new(),
    };
    let multi = if q.multi { "\n(Several apply? Type them, comma-separated.)" } else { "" };
    let mut options: Vec<RequestOption> = q.options.iter().enumerate().map(|(i, o)| RequestOption { n: i + 1, label: o.label.clone(), detail: (!o.description.is_empty()).then(|| o.description.clone()) }).collect();
    options.push(RequestOption { n: options.len() + 1, label: "Type something".into(), detail: None });
    Some(AgentRequest { kind: "question", text: format!("{head}{}{multi}", q.question), options: Some(options), order: None })
}

/// The answer a phone's pick stands for: option `n` of the current question, or typed text on the
/// row after the options. `None` when that choice doesn't exist.
pub fn pick(state: &CodeState, answered: usize, n: usize, typed: &str) -> Option<String> {
    let a = state.approvals.first().filter(|a| !a.questions.is_empty())?;
    let q = &a.questions[answered.min(a.questions.len() - 1)];
    let answer = if (1..=q.options.len()).contains(&n) { q.options[n - 1].label.clone() } else if n == q.options.len() + 1 { typed.trim().to_string() } else { String::new() };
    (!answer.is_empty()).then_some(answer)
}

/// The protocol extensions this desktop answers (`welcome.features`, docs/mobile/protocol.md
/// "Features"). A phone hides what a machine doesn't list, so older desktops keep working.
pub const PHONE_FEATURES: [&str; 16] = ["pr", "mode", "ultracode", "start.worktree", "start.files", "form", "plan", "stats", "changes", "usage.accounts", "push.prefs", "transcripts", "pictures", "machines", "cloud", "settle"];

/// A phone's `pane.new` with the files it uploaded first (`files: [{key, name}]`, feature
/// `start.files`) as its first message takes them: a WinferCode chat's `attachments`, for another
/// agent `@"path"` mentions in the text. An error when one didn't arrive here.
pub fn with_uploads(req: &Value, chat: bool) -> Result<Cow<'_, Value>, String> {
    use winfer_backend::uploads;
    let Some(files) = req["files"].as_array().filter(|f| !f.is_empty()) else { return Ok(Cow::Borrowed(req)) };
    let mut out = req.clone();
    if chat {
        let mut attachments = req["attachments"].as_array().cloned().unwrap_or_default();
        for f in files {
            let path = uploads::resolve(f["key"].as_str().unwrap_or_default(), f["name"].as_str().unwrap_or_default())?;
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            attachments.push(json!({ "name": name, "path": path.to_string_lossy() }));
        }
        out["attachments"] = json!(attachments);
    } else {
        out["text"] = json!(uploads::mention_files(req["text"].as_str().unwrap_or_default(), &req["files"])?);
    }
    Ok(Cow::Owned(out))
}

/// One question of a form as the phone's `request.form` lists it.
pub fn form_question(header: &str, question: &str, options: &[(&str, &str)], multi: bool) -> Value {
    let options: Vec<Value> = options.iter().map(|(label, detail)| if detail.is_empty() { json!({ "label": label }) } else { json!({ "label": label, "detail": detail }) }).collect();
    json!({ "header": header, "question": question, "options": options, "multi": multi })
}

/// A whole form, so the phone can step back and forth and send every answer at once (`answer`).
/// `offset`: questions already answered elsewhere, left out of `questions`.
pub fn form_json(id: &str, offset: usize, questions: Vec<Value>) -> Value {
    json!({ "id": id, "offset": offset, "questions": questions })
}

/// The chat's pending form from question `answered` on, when it waits on one.
pub fn chat_form(state: &CodeState, answered: usize) -> Option<Value> {
    let a = state.approvals.first().filter(|a| !a.questions.is_empty())?;
    let rest = a.questions.iter().skip(answered.min(a.questions.len())).map(|q| {
        let options: Vec<(&str, &str)> = q.options.iter().map(|o| (o.label.as_str(), o.description.as_str())).collect();
        form_question(&q.header, &q.question, &options, q.multi)
    });
    Some(form_json(&a.id, answered, rest.collect()))
}

/// What a phone's skipped question (an empty answer) tells the agent.
pub const SKIPPED: &str = "(skipped)";

/// The phone's answers to a form as the agent gets them: empty ones are skipped.
pub fn form_answers(answers: &Value) -> Option<Vec<String>> {
    answers.as_array().map(|a| a.iter().map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(SKIPPED).to_string()).collect())
}

/// The agent's plan (its todo list), as the phone's plan block shows it; None without one.
pub fn plan_json(todos: &[super::protocol::Todo]) -> Option<Value> {
    let items: Vec<Value> = todos.iter().filter(|t| !t.content.trim().is_empty()).map(|t| json!({ "text": t.content.trim(), "status": if t.status.is_empty() { "pending" } else { t.status.as_str() } })).collect();
    (!items.is_empty()).then(|| Value::Array(items))
}

/// The running (or last) turn's numbers as the phone's stats line shows them. Rounded so a
/// streaming turn changes them seldom; the caller sends them at most every few seconds.
pub fn stats_json(input: u64, cached: u64, output: u64, tps: Option<f32>, ms: Option<u64>, live: bool) -> Option<Value> {
    if input == 0 && output == 0 {
        return None;
    }
    let cached_pct = if input + cached > 0 { ((cached as f64 / (input + cached) as f64) * 100.0).round() as u64 } else { 0 };
    Some(json!({
        "in": input + cached,
        "out": output,
        "cached": cached_pct,
        "tps": tps.filter(|r| r.is_finite() && *r > 0.0).map(|r| r.round() as u64),
        "ms": ms.map(|m| m / 1000 * 1000),
        "live": live,
    }))
}

/// A chat's stats line from its state.
pub fn chat_stats(state: &CodeState, now: u64) -> Option<Value> {
    let live = state.busy;
    let ms = if live {
        state.turn_started.map(|t| now.saturating_sub(t))
    } else {
        // The last of your messages whose turn ended.
        state.items.iter().rev().find_map(|i| match i { super::state::Item::User { key, .. } => state.turn_times.get(key).copied().flatten(), _ => None })
    };
    stats_json(state.turn_input(), state.turn_cached(), state.turn_output(), if live { state.tokens_per_second() } else { state.last_rate }, ms, live)
}

/// The permission modes a chat offers, as `config.modes`.
pub fn modes_json() -> Vec<Value> {
    super::protocol::Mode::ALL.iter().map(|m| json!({ "id": m.id(), "label": m.label(), "hint": m.hint() })).collect()
}

/// A chat pane's model and effort as the phone shows them.
pub fn chat_config(state: &CodeState) -> Value {
    let offered = match_model(&state.models, &state.model).and_then(|i| i.efforts.clone());
    json!({
        "model": state.model,
        "label": if state.model.is_empty() { String::new() } else { model_name(&state.model, state.actual_model.as_deref()) },
        "effort": if state.effort.is_empty() { "default" } else { state.effort.as_str() },
        "efforts": effort_levels(offered),
        "mode": state.mode.label(),
        "modeId": state.mode.id(),
        "modes": modes_json(),
        // "yolo" is the wire field name older phones read; it means Autopilot.
        "yolo": matches!(state.mode, super::protocol::Mode::Autopilot | super::protocol::Mode::AutopilotPlan),
        "ultracode": state.ultracode && super::names::supports_ultracode(&state.model),
        "ultracodeOk": super::names::supports_ultracode(&state.model),
        "cwd": state.cwd,
        "branch": state.branch,
    })
}

/// The models a chat pane offers, each with the effort levels it takes.
pub fn chat_models(state: &CodeState) -> Vec<Value> {
    state.models.iter().map(|m| json!({
        "id": m.spec,
        "name": if m.label.is_empty() { model_name(&m.spec, None) } else { m.label.clone() },
        "detail": m.detail,
        "efforts": effort_levels(m.efforts.clone()),
    })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::protocol::{Approval, Ev, Question, QuestionOption};
    use serde_json::json;

    fn ev(v: Value) -> Ev {
        serde_json::from_value(v).unwrap()
    }

    /// docs/mobile/test-vectors.json: the phone's tests read the same shapes.
    fn vectors() -> Value {
        serde_json::from_str::<Value>(include_str!("../../../../../docs/mobile/test-vectors.json")).unwrap()["protocol"].clone()
    }

    fn tool(name: &str, input: Value, output: &str) -> Item {
        Item::Tool { key: "t1".into(), name: name.into(), title: String::new(), input, output: output.into(), ok: Some(true), diff: None, started: 1, ended: Some(2) }
    }

    #[test]
    fn show_rows_carry_a_marker_and_media_answers_them() {
        let dir = std::env::temp_dir().join(format!("winfer-media-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A picture bigger than one frame comes back scaled down as a JPEG.
        let mut png = Vec::new();
        let noisy = image::RgbaImage::from_fn(1800, 1200, |x, y| image::Rgba([(x * 7 % 251) as u8, (y * 13 % 241) as u8, ((x ^ y) % 256) as u8, 255]));
        image::DynamicImage::ImageRgba8(noisy).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        assert!(png.len() > MEDIA_MAX);
        let file = dir.join("shot.png");
        std::fs::write(&file, &png).unwrap();
        let output = format!("Shown.\nStored at: {}", file.display());

        let image = tool("winfer · show_image", json!({ "path": "shot.png", "caption": "A" }), &output);
        assert_eq!(media_marker("winfer · show_image", &json!({ "path": "shot.png", "caption": "A" })), Some(json!({ "kind": "image", "caption": "A", "alt": null })));
        let got = media(&image, &[], true).unwrap();
        assert_eq!((got["kind"].as_str(), got["mime"].as_str()), (Some("image"), Some("image/jpeg")));
        assert!(got["data"].as_str().unwrap().len() <= MEDIA_MAX * 4 / 3 + 4);

        // A page comes back themed and sandboxed.
        let page = tool("winfer · show_html", json!({ "html": "<b>hi</b>", "title": "T", "height": 300 }), "Shown.");
        let (vars, dark) = theme_of(&json!([["bg", "#101010"], ["font", "-apple-system, 'SF Pro'"], ["x", "red;}</style>"]]), true);
        assert_eq!(vars.len(), 2, "a value that could close the style is dropped");
        let got = media(&page, &vars, dark).unwrap();
        let html = got["html"].as_str().unwrap();
        assert!(html.contains("<b>hi</b>") && html.contains("--bg:#101010") && html.contains("Content-Security-Policy"));
        assert_eq!((got["title"].as_str(), got["height"].as_u64()), (Some("T"), Some(300)));

        // A picture kept on another machine isn't here.
        let away = tool("winfer · show_image", json!({ "path": "x.png" }), "Shown.\nStored at: /nowhere/x.png");
        assert!(media(&away, &[], true).unwrap_err().contains("another machine"));
        assert!(media_marker("Bash", &json!({})).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn phones_get_the_pictures_their_chat_shows_and_no_others() {
        let dir = std::env::temp_dir().join(format!("winfer-phone-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = |name: &str| {
            let path = dir.join(name);
            image::RgbImage::new(2, 2).save(&path).unwrap();
            path.to_string_lossy().into_owned()
        };
        let (attached, shown, secret) = (png("attached.png"), png("a chart.png"), png("secret.png"));
        let cwd = dir.to_string_lossy().into_owned();
        std::fs::write(dir.join("notes.txt"), "no picture").unwrap();

        let mut s = CodeState::default();
        let pasted = crate::connect_term::b64(&std::fs::read(&attached).unwrap());
        s.submit("look", &[
            crate::code::state::Attachment { data: pasted.clone(), mime: "image/png".into(), name: "p.png".into(), path: None },
            crate::code::state::Attachment { data: String::new(), mime: String::new(), name: "attached.png".into(), path: Some(attached.clone()) },
            crate::code::state::Attachment { data: String::new(), mime: String::new(), name: "notes.txt".into(), path: Some(format!("{cwd}/notes.txt")) },
        ], None);
        s.apply(ev(json!({ "type": "text", "id": "a", "text": "![chart](<a chart.png>) and notes.txt" })));

        let row = live_thread(&s, 10).into_iter().next().unwrap();
        assert_eq!(row["images"], json!([{ "name": null }, { "name": "attached.png" }]), "other files aren't pictures");
        let get = |req: Value| asked_picture(&s, &req).and_then(|p| picture(&p, &cwd));
        for n in 0..2 {
            let got = get(json!({ "toolId": row["id"], "image": n })).unwrap();
            assert_eq!((&got["mime"], &got["data"]), (&json!("image/png"), &json!(pasted)));
        }
        assert!(get(json!({ "toolId": row["id"], "image": 2 })).is_err());
        // Relative to the chat's folder, encoded as the phone's markdown has it.
        assert_eq!(get(json!({ "path": "a%20chart.png" })).unwrap()["kind"], "image");
        // Not named by the chat; named but no picture; gone.
        assert_eq!(get(json!({ "path": secret })).unwrap_err(), NOT_NAMED);
        assert_eq!(get(json!({ "path": "notes.txt" })).unwrap_err(), "not a picture");
        std::fs::remove_file(&shown).unwrap();
        assert!(get(json!({ "path": "a%20chart.png" })).unwrap_err().contains("isn't on this machine"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_new_threads_uploads_go_with_its_first_message() {
        use winfer_backend::uploads;
        let key = uploads::new_key();
        let path = uploads::write_chunk(&key, "a b.png", 0, 2, b"hi", true).unwrap().unwrap();
        let req = json!({ "text": "look", "files": [{ "key": key, "name": "a b.png" }] });

        let chat = with_uploads(&req, true).unwrap();
        assert_eq!(chat["text"], "look");
        let attached = crate::code::state::attachments_from_json(&chat["attachments"]);
        assert_eq!(attached.iter().map(|a| (a.name.as_str(), a.path.as_deref())).collect::<Vec<_>>(), [("a b.png", path.to_str())]);

        let other = with_uploads(&req, false).unwrap();
        assert_eq!(other["text"], format!("look\n@\"{}\"", path.display()));
        assert!(other.get("attachments").is_none());

        // Nothing starts without a file that didn't arrive; no files change nothing.
        let lost = json!({ "files": [{ "key": uploads::new_key(), "name": "b.png" }] });
        assert!(with_uploads(&lost, true).unwrap_err().contains("didn't arrive"));
        assert!(with_uploads(&lost, false).is_err());
        let plain = json!({ "text": "hi", "files": [] });
        assert_eq!(*with_uploads(&plain, true).unwrap(), plain);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn vectors_match_the_desktops_messages() {
        let v = vectors();
        assert_eq!(json!(PHONE_FEATURES), v["features"]);
        let todos: Vec<crate::code::protocol::Todo> = v["todos"].as_array().unwrap().iter().map(|t| crate::code::protocol::Todo { content: t["content"].as_str().unwrap().into(), status: t["status"].as_str().unwrap().into() }).collect();
        assert_eq!(plan_json(&todos), Some(v["plan"].clone()));
        assert_eq!(plan_json(&[]), None);
        let i = &v["statsIn"];
        let stats = stats_json(i["input"].as_u64().unwrap(), i["cached"].as_u64().unwrap(), i["output"].as_u64().unwrap(), Some(i["tps"].as_f64().unwrap() as f32), i["ms"].as_u64(), true);
        assert_eq!(stats, Some(v["stats"].clone()));
        assert_eq!(stats_json(0, 0, 0, None, None, false), None);
        assert_eq!(form_answers(&v["answer"]["answers"]), serde_json::from_value(v["answersToAgent"].clone()).unwrap());
        assert_eq!(v["paneSet"]["mode"].as_str().and_then(crate::code::protocol::Mode::parse), Some(crate::code::protocol::Mode::Plan));
        assert_eq!(v["paneNew"]["mode"].as_str().and_then(crate::code::protocol::Mode::parse), Some(crate::code::protocol::Mode::AutoEdit));
        assert!(v["welcome"]["features"] == v["features"]);
    }

    #[test]
    fn mode_vectors_keep_the_old_ids_and_show_autopilot() {
        use crate::code::protocol::Mode;
        let v = vectors();
        // The list a desktop sends: old ids, new labels.
        assert_eq!(json!(modes_json()), v["modes"]);
        // Old and new spellings both resolve to the same (old) wire id.
        for (alias, id) in v["modeAliases"].as_object().unwrap() {
            assert_eq!(Mode::parse(alias).map(Mode::id), id.as_str(), "{alias}");
        }
        // The `yolo` field older phones read is still true for both Autopilot modes.
        for (mode, on) in [(Mode::Autopilot, true), (Mode::AutopilotPlan, true), (Mode::Plan, false), (Mode::Ask, false)] {
            let mut state = CodeState::default();
            state.mode = mode;
            let cfg = chat_config(&state);
            assert_eq!(cfg["yolo"], on);
            assert_eq!(cfg["modeId"], mode.id());
            assert!(!cfg["mode"].as_str().unwrap().to_lowercase().contains("yolo"));
        }
    }

    #[test]
    fn a_form_lists_its_unanswered_questions_with_their_options() {
        let v = vectors();
        let f = &v["form"];
        let qs: Vec<Value> = f["questions"].as_array().unwrap().iter().map(|q| {
            let opts: Vec<(&str, &str)> = q["options"].as_array().unwrap().iter().map(|o| (o["label"].as_str().unwrap(), o["detail"].as_str().unwrap_or(""))).collect();
            form_question(q["header"].as_str().unwrap(), q["question"].as_str().unwrap(), &opts, q["multi"].as_bool().unwrap())
        }).collect();
        assert_eq!(form_json("a1", 1, qs), *f);
        let mut state = CodeState::default();
        state.approvals.push(form());
        let live = chat_form(&state, 1).unwrap();
        assert_eq!(live["offset"], 1);
        assert_eq!(live["questions"].as_array().unwrap().len(), 1);
        assert_eq!(live["questions"][0]["question"], "Which dock?");
        assert_eq!(live["questions"][0]["options"][1], json!({ "label": "Modern" }));
    }

    #[test]
    fn changes_and_file_patches_match_the_vectors() {
        use crate::change_summary::{FileChange, Kind, file_patch, phone_changes};
        let v = vectors();
        let files = vec![
            (Kind::Edited, FileChange { path: "native/src/theme.rs".into(), lines: Some((48, 3)) }),
            (Kind::Added, FileChange { path: "native/src/ui/tokens.rs".into(), lines: Some((112, 0)) }),
            (Kind::Deleted, FileChange { path: "native/src/ui/old_colors.rs".into(), lines: Some((0, 40)) }),
            (Kind::Added, FileChange { path: "assets/logo.png".into(), lines: None }),
        ];
        let got = phone_changes(&files);
        let want = &v["changes"];
        assert_eq!(got["files"], want["files"]);
        assert_eq!((got["add"].clone(), got["del"].clone()), (want["add"].clone(), want["del"].clone()));
        let patch = v["patch"].as_str().unwrap();
        assert_eq!(file_patch(patch, "native/src/theme.rs").as_deref(), v["fileDiff"].as_str());
        assert!(file_patch(patch, "other.rs").unwrap().ends_with("+b\n"));
        assert_eq!(file_patch(patch, "missing.rs"), None);
    }

    #[test]
    fn chat_config_names_modes_and_ultracode() {
        let mut state = CodeState::default();
        state.model = "claude/sonnet".into();
        state.ultracode = true;
        let c = chat_config(&state);
        assert_eq!(c["modeId"], "ask");
        assert_eq!(c["modes"].as_array().unwrap().len(), 5);
        assert_eq!((c["ultracode"].clone(), c["ultracodeOk"].clone()), (json!(true), json!(true)));
        state.model = "openrouter/x".into();
        assert_eq!(chat_config(&state)["ultracode"], false);
    }

    fn form() -> Approval {
        let q = |text: &str| Question { header: "Style".into(), question: text.into(), multi: false, options: vec![QuestionOption { label: "Classic".into(), description: "Grey".into() }, QuestionOption { label: "Modern".into(), description: String::new() }] };
        Approval { id: "a1".into(), questions: vec![q("Which look?"), q("Which dock?")], ..Default::default() }
    }

    #[test]
    fn thread_has_messages_tools_and_thinking() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "turn_start" })));
        s.apply(ev(json!({ "type": "text", "id": "a", "text": "Hello" })));
        s.apply(ev(json!({ "type": "tool_start", "id": "t", "name": "Bash", "title": "ls", "input": { "description": "List files" } })));
        let t = live_thread(&s, 10);
        assert_eq!(t.iter().map(|m| m["role"].as_str().unwrap()).collect::<Vec<_>>(), ["assistant", "tool"]);
        assert_eq!(t[1]["state"], "running");
        assert_eq!(t[1]["desc"], "List files");
        assert!(t[1]["ended"].is_null());
        s.apply(ev(json!({ "type": "tool_end", "id": "t", "ok": false, "output": "" })));
        let done = live_thread(&s, 10);
        assert_eq!(done[1]["state"], "failed");
        assert!(done[1]["ended"].as_u64().is_some());
        assert_eq!(live_thread(&s, 1).len(), 1);
    }

    #[test]
    fn visualize_calls_carry_their_report() {
        let mut s = CodeState::default();
        let input = json!({ "title": "Times", "blocks": [{ "type": "bar", "labels": ["a", "b"], "series": [{ "name": "s", "values": [1, 2] }] }] });
        s.apply(ev(json!({ "type": "tool_start", "id": "v", "name": "winfer · visualize", "title": "Times", "input": input })));
        s.apply(ev(json!({ "type": "tool_end", "id": "v", "ok": true, "output": "" })));
        s.apply(ev(json!({ "type": "tool_start", "id": "b", "name": "winfer · visualize", "title": "Bad", "input": { "blocks": [] } })));
        let t = live_thread(&s, 10);
        assert_eq!(t[0]["report"]["title"], "Times");
        assert_eq!(t[0]["report"]["blocks"][0]["type"], "bar");
        assert!(t[1].get("report").is_none());
    }

    #[test]
    fn bg_notes_become_compact_rows() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "bg_note", "text": "Background task bg1 \"Dev\" (`npm run dev`) exited with code 1 after 4s. Its output since your last read:\nboom" })));
        s.apply(ev(json!({ "type": "notice", "text": "Resumed" })));
        let t = live_thread(&s, 10);
        assert_eq!(t.len(), 1);
        assert_eq!((t[0]["role"].as_str(), t[0]["text"].as_str(), t[0]["state"].as_str()), (Some("bg"), Some("Dev · exit 1 · 4s"), Some("failed")));
        assert_eq!(t[0]["detail"], "npm run dev\n\nboom");
    }

    #[test]
    fn home_events_are_notices_and_silent_answers_vanish() {
        let mut s = CodeState::default();
        s.items.push(Item::User { key: "u".into(), text: "[winfer] Task 2 · a/2 (c) needs input: Go?\n[winfer] x:1 (c) finished.".into(), at: 5, images: Vec::new() });
        s.items.push(Item::Text { key: "t".into(), text: "[silent]".into(), streaming: false });
        s.items.push(Item::User { key: "m".into(), text: "my own".into(), at: 6, images: Vec::new() });
        let t = live_thread(&s, 10);
        assert_eq!(t.len(), 3);
        assert_eq!((t[0]["role"].as_str(), t[0]["kind"].as_str(), t[0]["event"].as_str(), t[0]["text"].as_str()), (Some("notice"), Some("event"), Some("needs-input"), Some("Task 2 · a/2 needs input: Go?")));
        assert_eq!((t[1]["id"].as_str(), t[1]["event"].as_str()), (Some("u-1"), Some("finished")));
        assert_eq!(t[2]["role"], "user");
    }

    #[test]
    fn compaction_and_account_notices_reach_the_phone() {
        let mut s = CodeState::default();
        for text in ["Context compacted.", "Micro-compacted: trimmed 42 KB of old tool output.", "Context at 91%; compacting…", "Account \"Work\" is out of usage for 2h; continuing on \"Home\".", "Resumed", "The model hit its output limit."] {
            s.apply(ev(json!({ "type": "notice", "text": text })));
        }
        let t = live_thread(&s, 10);
        assert!(t.iter().all(|m| m["role"] == "notice"));
        assert_eq!(t.iter().map(|m| m["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["compact", "microcompact", "compact", "account"]);
        assert_eq!(t[3]["text"], "Account \"Work\" is out of usage for 2h; continuing on \"Home\".");
        // One whose agent tells more is one row that changes.
        s.apply(ev(json!({ "type": "notice", "text": "Compacting the conversation…", "compaction": { "state": "running", "before": 116_000 } })));
        let row = |s: &CodeState| live_thread(s, 10).pop().unwrap();
        let running = row(&s);
        assert_eq!((running["kind"].as_str(), running["text"].as_str()), (Some("compact"), Some("Compacting the conversation…")));
        s.apply(ev(json!({ "type": "notice", "text": "Context compacted.", "compaction": { "state": "done", "before": 116_000, "after": 14_000, "ms": 9_000 } })));
        let done = row(&s);
        assert_eq!((&done["id"], done["text"].as_str()), (&running["id"], Some("Context compacted: 116k → 14k tokens.")));
    }

    #[test]
    fn approvals_become_requests() {
        let mut s = CodeState::default();
        s.approvals.push(Approval { id: "a".into(), tool: "Bash".into(), title: "rm -rf build".into(), detail: "rm -rf build".into(), ..Default::default() });
        let r = request(&s, 0).unwrap();
        assert_eq!(r.kind, "approval");
        assert_eq!(r.text, "Allow Bash?\nrm -rf build");
        assert!(request(&CodeState::default(), 0).is_none());
    }

    #[test]
    fn questions_show_progress_options_and_a_free_text_row() {
        let mut s = CodeState::default();
        s.approvals.push(form());
        let r = request(&s, 1).unwrap();
        assert_eq!(r.kind, "question");
        assert!(r.text.starts_with("Style (2/2)\nWhich dock?"));
        let options = r.options.unwrap();
        assert_eq!(options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Classic", "Modern", "Type something"]);
        assert_eq!(pick(&s, 0, 2, ""), Some("Modern".into()));
        assert_eq!(pick(&s, 0, 3, " Pixel art "), Some("Pixel art".into()));
        assert_eq!(pick(&s, 0, 3, ""), None);
        assert_eq!(pick(&s, 0, 9, ""), None);
    }
}
