//! The transcript's row for a compaction (the agent replacing the conversation with a summary of
//! it): always one line. While it runs, words lift out of the conversation scrolling by on the
//! left and settle into a few lines on the right; when it's over the drawing folds into a check
//! mark and the line says what it freed (mockups/compaction, design D).

use super::code_view::{Env, ROW_GAP, ROW_H, ROW_ICON, ROW_INDENT, alpha, elapsed, enter, markdown, md_style, tip, toggle_body};
use crate::code::compaction::{Compaction, Phase, short};
use crate::code::protocol::Cmd;
use crate::code::state::{Item, now_ms};
use gpui_kit::assets::IconName;
use gpui_kit::component::text::TextViewStyle;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// How long the drawing takes to turn into the result (ms).
const END_MS: f32 = 1300.0;

/// The drawing: the conversation in `LEFT` px, the summary in the `KEPT` px from `KEPT_X` on.
const LEFT: f32 = 38.0;
const KEPT_X: f32 = 52.0;
const KEPT: f32 = 30.0;
const WIDTH: f32 = KEPT_X + KEPT;
/// From one line of words to the next.
const PITCH: f32 = 4.5;
/// The conversation moves up this fast (px/s).
const SCROLL: f32 = 6.0;
/// A word leaves this often and is on its way this long (s).
const EVERY: f32 = 0.22;
const FLIGHT: f32 = 0.7;

fn seg(v: f32, a: f32, b: f32) -> f32 {
    ((v - a) / (b - a)).clamp(0.0, 1.0)
}

fn smooth(v: f32, a: f32, b: f32) -> f32 {
    let t = seg(v, a, b);
    t * t * (3.0 - 2.0 * t)
}

fn in_out(t: f32) -> f32 {
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    Rgba { r: lerp(a.r, b.r, t), g: lerp(a.g, b.g, t), b: lerp(a.b, b.b, t), a: lerp(a.a, b.a, t) }.into()
}

/// 0..1, the same for the same `(a, b)`.
fn chance(a: usize, b: usize) -> f32 {
    let mut x = (a as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (b as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((x ^ (x >> 31)) >> 40) as f32 / (1u64 << 24) as f32
}

/// The words of the conversation's line `i`: where each starts and how wide it is.
fn words(i: usize) -> Vec<(f32, f32)> {
    let (mut out, mut x) = (Vec::new(), 0.0);
    while x < LEFT * 0.7 {
        let w = 3.0 + 9.0 * chance(i, out.len());
        if x + w > LEFT {
            break;
        }
        out.push((x, w));
        x += w + 2.0;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Said,
    /// On its way, that far.
    Moving(f32),
    Kept,
}

#[derive(Clone, Copy, Debug)]
struct Bar {
    x: f32,
    /// Its middle.
    y: f32,
    w: f32,
    alpha: f32,
    tone: Tone,
}

/// The drawing `t` seconds in, with nothing new leaving after `until`. It follows from the time
/// alone, so it needs no state and can start anywhere.
fn drawing(t: f32, until: f32) -> Vec<Bar> {
    let scroll = SCROLL * t.min(until);
    let line_y = |i: usize, scroll: f32| 5.0 + i as f32 * PITCH - scroll;
    let edge = |y: f32| smooth(y, 1.0, 7.0) * (1.0 - smooth(y, 21.0, 27.0));

    // Every word that left so far: from which line, and its place in the summary.
    struct Flight {
        at: f32,
        line: usize,
        word: (f32, f32),
        slot: (f32, f32, usize),
        bow: f32,
    }
    let mut flights: Vec<Flight> = Vec::new();
    let mut taken: HashMap<(usize, usize), f32> = HashMap::new();
    let (mut x, mut row, mut up) = (0.0, 0, 0.0);
    for n in 1.. {
        let at = n as f32 * EVERY;
        if at > t.min(until) {
            break;
        }
        // A word that's still there, of one of the three lines well inside the box.
        let first = ((2.0 + SCROLL * at) / PITCH).ceil() as usize;
        let (from_line, from_word) = ((chance(n, 1) * 3.0) as usize, (chance(n, 2) * 8.0) as usize);
        let next = (0..3).map(|k| first + (from_line + k) % 3).find_map(|line| {
            let of = words(line);
            (0..of.len()).map(|k| (from_word + k) % of.len()).find(|w| !taken.contains_key(&(line, *w))).map(|w| (line, w, of[w]))
        });
        let Some((line, w, word)) = next else { continue };
        taken.insert((line, w), at);
        let width = (word.1 * 0.75).max(3.0);
        if x + width > KEPT {
            (x, row) = (0.0, row + 1);
            // Three lines fit: the summary moves up for the next.
            if row >= 3 {
                up += PITCH * (1.0 - (-6.2 * (t - at)).exp());
            }
        }
        flights.push(Flight { at, line, word, slot: (x, width, row), bow: 3.0 + 5.0 * chance(n, 3) });
        x += width + 2.0;
    }

    let mut bars = Vec::new();
    let top = (scroll / PITCH) as usize;
    for i in top.saturating_sub(1)..top + 7 {
        let y = line_y(i, scroll);
        for (w, (x, width)) in words(i).into_iter().enumerate() {
            let left = taken.get(&(i, w)).map_or(1.0, |at| (1.0 - 2.4 * (t - at)).max(0.2));
            bars.push(Bar { x, y, w: width, alpha: edge(y) * left, tone: Tone::Said });
        }
    }
    let kept_y = |row: usize| 9.5 + row as f32 * PITCH - up;
    for f in &flights {
        let (x, width, row) = f.slot;
        let to = (KEPT_X + x, kept_y(row));
        let t = (t - f.at) / FLIGHT;
        if t >= 1.0 {
            bars.push(Bar { x: to.0, y: to.1, w: width, alpha: smooth(to.1, 2.0, 8.0), tone: Tone::Kept });
        } else {
            let e = in_out(t.max(0.0));
            let y = lerp(line_y(f.line, scroll), to.1, e) - (e * std::f32::consts::PI).sin() * f.bow;
            bars.push(Bar { x: lerp(f.word.0, to.0, e), y, w: lerp(f.word.1, width, e), alpha: 1.0, tone: Tone::Moving(e) });
        }
    }
    bars.retain(|b| b.alpha > 0.01);
    bars
}

/// "0:07", "1:23".
fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
}

/// 3250 → "3,250".
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// What's being done right now, in words: only what the agent really tells.
fn doing(c: &Compaction, shown: &str, took: u64, tight: bool) -> (&'static str, String) {
    if !shown.trim().is_empty() {
        // Four characters a token, as everywhere a count isn't in yet.
        let n = shown.len().div_ceil(4);
        return (if tight { "Summarizing" } else { "Writing the summary" }, format!("{} token{} · {}", grouped(n), if n == 1 { "" } else { "s" }, clock(took)));
    }
    let label = match (c.streams, tight) {
        (true, true) => "Reading",
        (true, false) => "Reading the conversation",
        (false, true) => "Compacting",
        (false, false) => "Compacting the conversation",
    };
    (label, c.before.map_or_else(|| clock(took), |n| format!("{} tokens · {}", short(n), clock(took))))
}

/// What it did: the context runs down to its new size as `t` goes from 0 to 1.
fn did(c: &Compaction, t: f32, tight: bool) -> String {
    let size = match (c.before, c.after) {
        (Some(before), Some(after)) if after < before => {
            let now = short(lerp(before as f32, after as f32, in_out(t)) as u64);
            if tight { format!("{} to {now}", short(before)) } else { format!("{now} tokens, down from {}", short(before)) }
        }
        (_, Some(after)) => format!("{} tokens", short(after)),
        (Some(before), None) => format!("from {} tokens", short(before)),
        (None, None) => String::new(),
    };
    let took = c.ms.filter(|ms| *ms >= 500).map(|ms| elapsed((ms + 500).max(1000)));
    [Some(size).filter(|s| !s.is_empty()), took].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// How far the running one's end has played, 0..1.
fn ending(c: &Compaction, now: u64) -> f32 {
    match (c.phase, c.ended) {
        (Phase::Running, _) => 0.0,
        (_, Some(at)) => (now.saturating_sub(at) as f32 / END_MS).min(1.0),
        (_, None) => 1.0,
    }
}

/// The context to show while a compaction's end plays: it runs down with the row's count.
pub(super) fn draining(items: &[Item], now: u64) -> Option<u64> {
    let c = items.iter().rev().take(8).find_map(|i| if let Item::Compaction { c, .. } = i { Some(c) } else { None })?;
    let t = ending(c, now);
    let (before, after) = (c.before?, c.after?);
    (c.phase == Phase::Done && t < 1.0 && after < before).then(|| lerp(before as f32, after as f32, in_out(seg(t, 0.25, 1.0))) as u64)
}

pub(super) fn body_shown(env: &Env, key: &str) -> bool {
    env.open(key, false) || matches!(env.toggled.get(key), Some((_, false)))
}

fn link(env: &Env, id: String, label: &'static str) -> Stateful<Div> {
    let c = env.c;
    div().id(SharedString::from(id)).flex_shrink_0().cursor_pointer().text_color(c.muted).underline().text_decoration_color(c.border_strong).hover(move |d| d.text_color(c.fg)).child(label)
}

/// Markdown on one line, without the marks that only make sense when it's laid out.
fn plain(text: &str) -> String {
    let text = text.replace("**", "").replace('`', "");
    text.split_whitespace().filter(|w| !w.chars().all(|c| matches!(c, '#' | '-' | '*' | '|' | '>'))).collect::<Vec<_>>().join(" ")
}

/// The end of the summary as it's written, on one line that moves along with it.
fn ticker(env: &Env, text: &str, size: Pixels) -> impl IntoElement + use<> {
    const TAIL: usize = 180;
    let skip = text.len().saturating_sub(TAIL * 4);
    let tail = &text[text.ceil_char_boundary(skip)..];
    let words = plain(tail);
    let from = words.char_indices().rev().nth(TAIL - 1).map_or(0, |(i, _)| i);
    let text = SharedString::from(words[from..].to_string());
    let (color, behind) = (alpha(env.c.subtle, 0.8), if env.refs.is_some() { env.c.panel } else { env.c.app });
    canvas(|_, _, _| {}, move |bounds, _, window, cx| {
        let run = TextRun { len: text.len(), font: window.text_style().font(), color, background_color: None, underline: None, strikethrough: None };
        let line = window.text_system().shape_line(text, size, &[run], None);
        let over = (line.width - bounds.size.width).max(px(0.0));
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let _ = line.paint(point(bounds.left() - over, bounds.top()), bounds.size.height, TextAlign::Left, None, window, cx);
            if over > px(0.0) {
                let fade = Bounds::new(bounds.origin, gpui_kit::size(px(48.0), bounds.size.height));
                window.paint_quad(fill(fade, linear_gradient(90.0, linear_color_stop(behind, 0.0), linear_color_stop(alpha(behind, 0.0), 1.0))));
            }
        });
    })
    .h(px(ROW_H)).flex_1().min_w_0().max_w(px(380.0 * env.scale))
}

/// `last`: nothing came after it, so trying again still makes sense.
pub(super) fn row(env: &Env, key: &str, c: &Compaction, last: bool) -> AnyElement {
    let colors = env.c;
    let now = now_ms();
    let k = ending(c, now);
    let tight = env.width < 410.0 * env.scale;
    let size = px(12.0 * env.scale);
    let (done, stopped) = (c.phase == Phase::Done, c.phase == Phase::Failed && c.error.is_none());

    // The drawing, and the mark it folds into at the width of every row's icon.
    let mark = match c.phase {
        Phase::Failed => Icon::new(IconName::X).text_color(if stopped { colors.subtle } else { colors.danger }),
        _ => Icon::new(IconName::Check).text_color(colors.success),
    };
    let width = lerp(WIDTH, ROW_ICON / px(1.0), in_out(seg(k, 0.12, 0.66)));
    let viz = div().relative().flex_shrink_0().w(px(width)).h(px(ROW_H))
        .when(k < 0.62, |d| {
            let t = now.saturating_sub(c.started) as f32 / 1000.0;
            let until = c.ended.map_or(f32::MAX, |e| e.saturating_sub(c.started) as f32 / 1000.0);
            let (squash, seen) = (1.0 - in_out(seg(k, 0.08, 0.5)), 1.0 - seg(k, 0.42, 0.62));
            d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
                for b in drawing(t, until) {
                    let (color, strength) = match b.tone {
                        Tone::Said => (colors.subtle, 0.75),
                        Tone::Moving(t) => (mix(colors.fg, colors.accent, t), 1.0),
                        Tone::Kept => (colors.accent, 1.0),
                    };
                    let w = (b.w * lerp(0.3, 1.0, squash)).max(1.0);
                    let at = point(bounds.left() + px(b.x * squash), bounds.top() + px(lerp(ROW_H / 2.0, b.y, squash) - 1.0));
                    window.paint_quad(fill(Bounds::new(at, gpui_kit::size(px(w), px(2.0))), alpha(color, strength * b.alpha * seen)).corner_radii(px(1.0)));
                }
            }).absolute().top_0().left_0().w(px(WIDTH)).h(px(ROW_H)))
        })
        .when(k > 0.4, |d| d.child(div().absolute().top_0().left_0().w(ROW_ICON).h_full().flex().items_center().justify_center().opacity(seg(k, 0.55, 0.8)).child(mark.with_size(ROW_ICON))));

    let line = div().flex_1().min_w_0().h(px(ROW_H)).flex().items_center().gap(ROW_GAP).overflow_hidden().whitespace_nowrap().text_size(size)
        .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
    let label = |text: &'static str| div().flex_shrink_0().text_color(colors.muted).child(text);
    let detail = |text: String| div().flex_shrink_0().text_color(colors.subtle).child(text);
    let line = if k < 0.37 {
        // Claude Code's summary comes at the end: only one seen being written was written.
        let shown = if c.written() { c.shown(now) } else { "" };
        let (what, how) = doing(c, shown, c.ended.unwrap_or(now).saturating_sub(c.started), tight);
        line.opacity(1.0 - seg(k, 0.12, 0.34)).child(label(what)).child(detail(how))
            .when(!tight && !shown.trim().is_empty(), |d| d.child(ticker(env, shown, size)))
    } else if done {
        let open = env.open(key, false);
        let (view, id) = (env.view.clone(), key.to_string());
        line.opacity(seg(k, 0.4, 0.7))
            .child(label(if tight { "Compacted" } else { "Context compacted" }))
            .child(detail(did(c, seg(k, 0.4, 1.0), tight)))
            .when(!c.summary.trim().is_empty(), |d| {
                let text = match (tight, open) {
                    (true, _) => "Summary",
                    (false, false) => "Show summary",
                    (false, true) => "Hide summary",
                };
                d.child(link(env, format!("cmp-sum-{key}"), text).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |v, cx| v.toggle(&id, open, cx));
                }))
            })
    } else {
        let view = env.view.clone();
        let what = match (stopped, tight) {
            (true, _) => "Compacting stopped",
            (false, true) => "Couldn't compact",
            (false, false) => "Couldn't compact the context",
        };
        let why = c.error.as_deref().map(|e| if e.ends_with(['.', '!', '?']) { e.to_string() } else { format!("{e}.") });
        line.opacity(seg(k, 0.4, 0.7))
            .child(div().flex_shrink_0().text_color(if stopped { colors.muted } else { colors.fg }).child(what))
            .when_some(why, |d, why| d.child(div().id(SharedString::from(format!("cmp-why-{key}"))).min_w_0().truncate().text_color(colors.subtle).tooltip(tip(why.clone())).child(why)))
            .when(!tight, |d| d.child(detail("Nothing was removed.".into())))
            .when(last, |d| d.child(link(env, format!("cmp-again-{key}"), "Try again").on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.send(Cmd::Compact, cx));
            })))
    };

    let head = div().w_full().flex().items_center().gap(ROW_GAP).h(px(ROW_H)).child(viz).child(line);
    // The clock draws it: the animations only ask for the frames.
    let head = if k >= 1.0 {
        head.into_any_element()
    } else if c.running() {
        head.with_animation(SharedString::from(format!("cmp-{key}")), Animation::new(Duration::from_secs(10)).repeat().with_max_fps(60.0), |d, _| d).into_any_element()
    } else {
        head.with_animation(SharedString::from(format!("cmp-end-{key}")), Animation::new(Duration::from_millis(END_MS as u64 + 200)), |d, _| d).into_any_element()
    };
    let body = (done && k >= 1.0 && !c.summary.trim().is_empty() && body_shown(env, key)).then(|| {
        // Background reading: quieter than an answer, its headings no larger than its text.
        let size = px(12.5 * env.scale);
        let style = TextViewStyle { heading_font_size: Some(Arc::new(move |_, _| size)), ..md_style(colors) };
        let body = div().ml(ROW_INDENT).mt_0p5().mb_1().max_w(px(560.0 * env.scale)).text_size(size).line_height(relative(1.55)).whitespace_normal().opacity(0.75)
            .child(markdown(env, &format!("cmp-{key}"), &c.summary).style(style));
        toggle_body(key, env.toggled.get(key).copied(), body)
    });
    enter(env, key, div().w_full().flex().flex_col().py(px(if env.compact { 1.0 } else { 1.5 })).child(head).children(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::compaction::Report;

    #[::core::prelude::v1::test]
    fn the_drawing_stays_in_its_box_however_long_it_takes() {
        for ms in (0..120_000).step_by(37) {
            let t = ms as f32 / 1000.0;
            let bars = drawing(t, f32::MAX);
            for b in &bars {
                assert!(b.x >= 0.0 && b.x + b.w <= WIDTH + 0.01 && b.y > 0.0 && b.y < ROW_H, "{t}: {b:?}");
            }
            assert!(bars.iter().filter(|b| b.tone == Tone::Said).count() > 8, "{t}: the conversation is always there");
            assert!(t < 6.0 || bars.iter().filter(|b| b.tone == Tone::Kept).count() >= 5, "{t}: the summary too");
        }
    }

    #[::core::prelude::v1::test]
    fn words_keep_leaving_and_stop_at_the_end() {
        let moving = |t: f32, until: f32| drawing(t, until).iter().filter(|b| matches!(b.tone, Tone::Moving(_))).count();
        let seen: Vec<usize> = (10..600).map(|i| moving(i as f32 / 10.0, f32::MAX)).collect();
        assert!(seen.iter().all(|n| (1..=4).contains(n)), "{seen:?}");
        assert_eq!(moving(10.0 + FLIGHT + 0.01, 10.0), 0);
        // From one frame to the next nothing jumps.
        for i in 0..2_000 {
            let t = 3.0 + i as f32 / 60.0;
            let (a, b) = (drawing(t, f32::MAX), drawing(t + 1.0 / 60.0, f32::MAX));
            for m in a.iter().filter(|b| matches!(b.tone, Tone::Moving(p) if p < 0.9)) {
                let near = b.iter().filter(|b| !matches!(b.tone, Tone::Said)).map(|b| (b.x - m.x).abs() + (b.y - m.y).abs()).fold(f32::MAX, f32::min);
                assert!(near < 6.0, "{t}: {m:?} is gone");
            }
        }
    }

    #[::core::prelude::v1::test]
    fn the_line_says_only_what_is_known() {
        let c = |before, after, ms| Compaction::new(Report { before, after, ms, ..Default::default() });
        assert_eq!(did(&c(Some(116_000), Some(14_200), Some(9_100)), 1.0, false), "14k tokens, down from 116k · 9s");
        assert_eq!(did(&c(Some(116_000), Some(14_200), Some(9_100)), 0.0, false), "116k tokens, down from 116k · 9s");
        assert_eq!(did(&c(Some(116_000), Some(14_200), Some(9_100)), 1.0, true), "116k to 14k · 9s");
        assert_eq!(did(&c(Some(59_460), Some(60_200), Some(4_859)), 1.0, false), "60k tokens · 5s");
        assert_eq!(did(&c(Some(59_460), None, None), 1.0, false), "from 59k tokens");
        assert_eq!(did(&c(None, None, None), 1.0, false), "");

        let mut run = Compaction::new(Report { state: Phase::Running, before: Some(116_000), ..Default::default() });
        assert_eq!(doing(&run, "", 5_400, false), ("Compacting the conversation", "116k tokens · 0:05".into()));
        run.streams = true;
        assert_eq!(doing(&run, "", 65_400, true), ("Reading", "116k tokens · 1:05".into()));
        assert_eq!(plain("## Goal\n- Fix `a_b` in **src**\n\n> now"), "Goal Fix a_b in src now");
        assert_eq!(doing(&run, &"x".repeat(13_000), 6_000, false), ("Writing the summary", "3,250 tokens · 0:06".into()));
    }
}
