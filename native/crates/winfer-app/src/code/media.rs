//! What the chat's `show_image` and `show_html` rows show and how big: no UI here (unit tested);
//! `ui/media.rs` draws it. The specs and their checks live in the backend (`winfer_backend::media`).

use serde_json::Value;
use std::path::{Path, PathBuf};
use winfer_backend::media::{self, HtmlSpec, ImageSpec, Source, is_show_html, is_show_image};

/// A `show_image` call's picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The chat's copy (from the reply), else the file the agent named.
    pub file: Option<PathBuf>,
    /// An http(s) image the app hasn't kept a copy of (yet).
    pub url: Option<String>,
    pub caption: Option<String>,
    pub alt: Option<String>,
    /// The file name or URL, for when it can't be shown.
    pub label: String,
}

/// The image a tool row shows: for a `show_image` call that didn't fail.
pub fn image_of(name: &str, input: &Value, output: &str, ok: Option<bool>, cwd: Option<&str>) -> Option<Shown> {
    if ok == Some(false) || !is_show_image(name) {
        return None;
    }
    let spec = ImageSpec::parse(input).ok()?;
    let stored = media::stored_of(output).map(PathBuf::from);
    let (file, url) = match (&spec.source, stored) {
        (_, Some(stored)) => (Some(stored), None),
        (Source::Path(p), None) => (Some(media::resolve(p, Path::new(cwd.filter(|c| !c.is_empty()).unwrap_or("/")))), None),
        (Source::Url(u), None) => (None, Some(u.clone())),
    };
    let label = spec.shown().rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or(spec.shown()).to_string();
    Some(Shown { file, url, caption: spec.caption, alt: spec.alt, label })
}

/// The page a tool row shows: for a `show_html` call that didn't fail.
pub fn html_of(name: &str, input: &Value, output: &str, ok: Option<bool>) -> Option<HtmlSpec> {
    html_at(name, input, output, ok, None)
}

/// The copy a `show_html` call's page is read from, when it was given by `path` (on the machine
/// that ran it): None for a page given inline.
pub fn html_file(name: &str, input: &Value, output: &str, ok: Option<bool>) -> Option<PathBuf> {
    if ok == Some(false) || !is_show_html(name) {
        return None;
    }
    media::shown_html_args(input, output)?.get("path").and_then(Value::as_str).map(PathBuf::from)
}

/// `html_of`, with its copy read from `here` (another machine's page, fetched here).
pub fn html_of_copy(name: &str, input: &Value, output: &str, ok: Option<bool>, here: &Path) -> Option<HtmlSpec> {
    html_at(name, input, output, ok, Some(here))
}

fn html_at(name: &str, input: &Value, output: &str, ok: Option<bool>, here: Option<&Path>) -> Option<HtmlSpec> {
    if ok == Some(false) || !is_show_html(name) {
        return None;
    }
    let mut args = media::shown_html_args(input, output)?;
    if let (Some(here), Some(_)) = (here, args.get("path")) {
        args["path"] = Value::from(here.to_string_lossy().into_owned());
    }
    let Some(copy) = args.get("path").and_then(Value::as_str) else { return HtmlSpec::parse(&args).ok() };
    // Rows are drawn every frame, and a copy is named by its content: read it once.
    thread_local!(static READ: std::cell::RefCell<std::collections::HashMap<String, HtmlSpec>> = Default::default());
    READ.with(|read| {
        if let Some(spec) = read.borrow().get(copy) {
            return Some(spec.clone());
        }
        let spec = HtmlSpec::parse(&args).ok()?;
        read.borrow_mut().insert(copy.to_string(), spec.clone());
        Some(spec)
    })
}

/// Whether a tool call is drawn as a picture or page of its own (never folded into work).
pub fn is_media(name: &str) -> bool {
    is_show_image(name) || is_show_html(name)
}

/// The size an image of `natural` px gets in a box of `max`: its aspect kept, never enlarged.
pub fn fit(natural: (f32, f32), max: (f32, f32)) -> (f32, f32) {
    let (w, h) = (natural.0.max(1.0), natural.1.max(1.0));
    let scale = (max.0 / w).min(max.1 / h).min(1.0);
    ((w * scale).round().max(1.0), (h * scale).round().max(1.0))
}

/// Widest an image or page gets in the chat.
pub const MAX_WIDTH: f32 = 760.0;
/// Tallest an image gets before it's shown smaller.
pub const MAX_IMAGE_HEIGHT: f32 = 520.0;
/// Tallest a page's preview fits its content to.
pub const MAX_HTML_HEIGHT: u32 = 900;
/// A page renders at widths in steps of this, so resizing doesn't re-render at every pixel.
pub const WIDTH_STEP: u32 = 64;

/// The width a page renders at for a column of `width` px: in `WIDTH_STEP`s (rounded down, so
/// the preview never overflows), from 320 px up to `MAX_WIDTH`.
pub fn render_width(width: f32) -> u32 {
    let w = width.clamp(320.0, MAX_WIDTH) as u32;
    (w / WIDTH_STEP * WIDTH_STEP).max(320)
}

/// The theme as the CSS variables a page gets (`media::theme_css` adds the rest), from colors as
/// `#rrggbb`.
pub struct ThemeColors<'a> {
    pub bg: &'a str,
    pub card: &'a str,
    pub fg: &'a str,
    pub muted: &'a str,
    pub accent: &'a str,
    pub border: &'a str,
    pub good: &'a str,
    pub warn: &'a str,
    pub bad: &'a str,
}

pub fn theme_vars(t: &ThemeColors, font: &str, mono: &str) -> Vec<(&'static str, String)> {
    let font = format!("\"{font}\", -apple-system, \"Segoe UI\", system-ui, sans-serif");
    let mono = format!("\"{mono}\", ui-monospace, Menlo, Consolas, monospace");
    vec![
        ("bg", t.bg.into()),
        ("panel", t.bg.into()),
        ("card", t.card.into()),
        ("fg", t.fg.into()),
        ("muted", t.muted.into()),
        ("accent", t.accent.into()),
        ("border", t.border.into()),
        ("good", t.good.into()),
        ("warn", t.warn.into()),
        ("bad", t.bad.into()),
        ("font", font),
        ("mono", mono),
    ]
}

/// Like `media::theme_css`, but for desktop HTML cards: keeps all theme CSS variables (including
/// `--bg` if an element explicitly uses it) while defaulting `html, body` to `background: transparent`
/// and zero padding so graphics float directly on the desktop.
pub fn transparent_theme_css(vars: &[(&str, String)], dark: bool) -> String {
    let scheme = if dark { "dark" } else { "light" };
    let vars: String = vars.iter().map(|(k, v)| format!("--{k}:{v};")).collect();
    format!(":root{{{vars}color-scheme:{scheme}}}html,body{{margin:0;padding:0;background:transparent;color:var(--fg);font-family:var(--font);font-size:13px;line-height:1.5}}a{{color:var(--accent)}}*{{box-sizing:border-box}}")
}

/// Changed when pages render differently, so snapshots kept on disk from before aren't shown.
const SNAPSHOT_VERSION: u32 = 2;

/// The name of a page's snapshot: its content, the theme and the width it rendered at.
pub fn snapshot_key(html_id: &str, theme_css: &str, width: u32) -> String {
    format!("{html_id}-{}-{width}-v{SNAPSHOT_VERSION}", &media::hash(theme_css.as_bytes())[..8])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn images_come_from_the_kept_copy_else_the_call() {
        let input = json!({ "path": "out/shot.png", "caption": "After" });
        let kept = image_of("winfer · show_image", &input, "Shown.\nStored at: /data/chat-media/ab.png", Some(true), Some("/w")).unwrap();
        assert_eq!(kept.file, Some(PathBuf::from("/data/chat-media/ab.png")));
        assert_eq!((kept.caption.as_deref(), kept.label.as_str()), (Some("After"), "shot.png"));
        // Still running, or a reply without a copy: the agent's own file, from its folder.
        let running = image_of("mcp__winfer__show_image", &input, "", None, Some("/w")).unwrap();
        assert_eq!(running.file, Some(PathBuf::from("/w/out/shot.png")));
        let web = image_of("show_image", &json!({ "url": "https://x.dev/i/a.webp" }), "", Some(true), None).unwrap();
        assert_eq!((web.file, web.url.as_deref(), web.label.as_str()), (None, Some("https://x.dev/i/a.webp"), "a.webp"));
        assert!(image_of("winfer · show_image", &input, "Not shown", Some(false), None).is_none());
        assert!(image_of("Read", &input, "", Some(true), None).is_none());
        assert!(image_of("show_image", &json!({}), "", Some(true), None).is_none());
    }

    #[test]
    fn pages_come_from_good_calls_only() {
        assert_eq!(html_of("winfer · show_html", &json!({ "html": "<b>x</b>", "title": "T" }), "", Some(true)).unwrap().title.as_deref(), Some("T"));
        assert!(html_of("winfer · show_html", &json!({ "html": "x" }), "", Some(false)).is_none());
        assert!(html_of("winfer · show_html", &json!({ "html": "" }), "", None).is_none());
        assert!(is_media("winfer · show_html") && is_media("mcp__winfer__show_image") && !is_media("winfer · visualize"));
    }

    #[test]
    fn another_machines_page_is_read_from_its_copy_fetched_here() {
        let input = json!({ "path": "~/report.html", "title": "Report" });
        let output = "Shown.\nStored at: /there/data/chat-html-src/ab12.html";
        let name = "winfer · show_html";
        assert_eq!(html_file(name, &input, output, Some(true)).as_deref(), Some(Path::new("/there/data/chat-html-src/ab12.html")));
        assert!(html_file(name, &json!({ "html": "<b>x</b>" }), "", Some(true)).is_none(), "inline: nothing to fetch");
        assert!(html_file(name, &input, output, Some(false)).is_none());
        let dir = std::env::temp_dir().join(format!("winfer-remote-page-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let here = dir.join("copy.html");
        std::fs::write(&here, "<h1>Hi</h1>").unwrap();
        let spec = html_of_copy(name, &input, output, Some(true), &here).unwrap();
        assert_eq!((spec.html.as_str(), spec.title.as_deref()), ("<h1>Hi</h1>", Some("Report")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn images_fit_the_column_and_keep_their_shape() {
        assert_eq!(fit((2880.0, 1800.0), (720.0, 520.0)), (720.0, 450.0));
        assert_eq!(fit((400.0, 2000.0), (720.0, 520.0)), (104.0, 520.0));
        // Small ones stay their size.
        assert_eq!(fit((64.0, 32.0), (720.0, 520.0)), (64.0, 32.0));
        assert_eq!(fit((0.0, 0.0), (720.0, 520.0)), (1.0, 1.0));
    }

    #[test]
    fn pages_render_in_width_steps() {
        assert_eq!(render_width(100.0), 320);
        assert_eq!(render_width(700.0), 640);
        assert_eq!(render_width(703.0), render_width(760.0 - 57.0));
        assert_eq!(render_width(2000.0), 704);
        let key = snapshot_key("abc", ":root{--bg:#000}", 640);
        assert!(key.starts_with("abc-") && key.ends_with("-640-v2"));
        assert_ne!(key, snapshot_key("abc", ":root{--bg:#fff}", 640));
    }

    #[test]
    fn the_theme_becomes_variables() {
        let t = ThemeColors { bg: "#101010", card: "#181818", fg: "#eee", muted: "#999", accent: "#7aa2f7", border: "#333", good: "#0f0", warn: "#ff0", bad: "#f00" };
        let vars = theme_vars(&t, "Inter", "JetBrains Mono");
        let css = media::theme_css(&vars.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>(), true);
        assert!(css.contains("--accent:#7aa2f7;") && css.contains("--font:\"Inter\"") && css.contains("--mono:\"JetBrains Mono\""));
        let desktop_css = transparent_theme_css(&vars.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>(), true);
        assert!(desktop_css.contains("--bg:#101010;") && desktop_css.contains("background:transparent;") && !desktop_css.contains("background:var(--bg)"));
    }
}
