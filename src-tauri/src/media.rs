//! `show_image` and `show_html`: what an agent sends to show a picture or its own HTML inline in
//! the chat. Like `visualize`, the chat draws them from the tool call itself; the app only checks
//! them here (and keeps a copy of an image, so the chat still shows it once the file is gone).

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Largest image `show_image` takes.
pub const MAX_IMAGE: usize = 20 * 1024 * 1024;
/// Largest page `show_html` takes.
pub const MAX_HTML: usize = 512 * 1024;
pub const MIN_HEIGHT: u32 = 80;
pub const MAX_HEIGHT: u32 = 1600;
/// The height of a page whose content has none of its own (it fills the viewport).
pub const DEFAULT_HEIGHT: u32 = 420;
/// The line of a `show_image` reply that names the chat's copy of the image.
pub const STORED: &str = "Stored at: ";
/// Folders under the app's data folder: images shown, pages shown (one folder each).
pub const MEDIA_DIR: &str = "chat-media";
pub const HTML_DIR: &str = "chat-html";

/// What a `show_html` page may do: run its own inline code and styles, nothing from anywhere else.
pub const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; worker-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'";

/// Whether `name` is winfer's tool `tool` as the backends display it ("winfer · show_image",
/// "mcp__winfer__show_image", plain "show_image").
fn is_tool(name: &str, tool: &str) -> bool {
    name == tool || name.ends_with(&format!("· {tool}")) || name.ends_with(&format!("__{tool}")) || name.ends_with(&format!("_{tool}")) && name.contains("winfer")
}

pub fn is_show_image(name: &str) -> bool {
    is_tool(name, "show_image")
}

pub fn is_show_html(name: &str) -> bool {
    is_tool(name, "show_html")
}

/// winfer tools that only draw something in the chat: never asked about.
pub fn only_shows(name: &str) -> bool {
    crate::viz::is_visualize(name) || is_show_image(name) || is_show_html(name)
}

/// The arguments inside a tool call's input: bare (Claude), under `arguments` (Codex),
/// `Arguments` (Antigravity) or `args`.
pub fn args_of<'a>(input: &'a Value, key: &[&str]) -> &'a Value {
    if key.iter().any(|k| input.get(*k).is_some()) {
        return input;
    }
    ["arguments", "Arguments", "args"].iter().map(|k| &input[*k]).find(|v| key.iter().any(|k| v.get(*k).is_some())).unwrap_or(input)
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

// ---------------------------------------------------------------------------------------------
// Images

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Path(String),
    Url(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageSpec {
    pub source: Source,
    pub caption: Option<String>,
    pub alt: Option<String>,
}

impl ImageSpec {
    pub fn parse(input: &Value) -> Result<Self, String> {
        let v = args_of(input, &["path", "url", "src"]);
        let raw = text(v, "path").or_else(|| text(v, "url")).or_else(|| text(v, "src")).ok_or("give `path` (a local image) or `url` (an http(s) image)")?;
        let source = if raw.starts_with("http://") || raw.starts_with("https://") {
            Source::Url(raw)
        } else if raw.contains("://") && !raw.starts_with("file://") {
            return Err(format!("`{raw}` isn't a file or an http(s) URL"));
        } else {
            Source::Path(crate::files::strip_drive_slash(raw.trim_start_matches("file://")).into_owned())
        };
        Ok(Self { source, caption: text(v, "caption"), alt: text(v, "alt") })
    }

    /// The file or URL as the agent gave it.
    pub fn shown(&self) -> &str {
        match &self.source {
            Source::Path(p) | Source::Url(p) => p,
        }
    }
}

/// The image format by its first bytes: png, jpg, gif or webp.
pub fn format_of(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// `path` as a file: `~` expanded, relative to `cwd`.
pub fn resolve(path: &str, cwd: &Path) -> PathBuf {
    let p = match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    };
    if p.is_absolute() { p } else { cwd.join(p) }
}

/// The image's bytes: read from disk, or downloaded.
fn fetch(spec: &ImageSpec, cwd: &Path) -> Result<Vec<u8>, String> {
    match &spec.source {
        Source::Path(p) => {
            let file = resolve(p, cwd);
            let meta = std::fs::metadata(&file).map_err(|e| format!("can't read {}: {e}", file.display()))?;
            if !meta.is_file() {
                return Err(format!("{} isn't a file", file.display()));
            }
            if meta.len() as usize > MAX_IMAGE {
                return Err(format!("{} is larger than {} MB", file.display(), MAX_IMAGE >> 20));
            }
            std::fs::read(&file).map_err(|e| format!("can't read {}: {e}", file.display()))
        }
        Source::Url(url) => {
            crate::net_lock::check(url, "an image download")?;
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).http_status_as_error(false).build().into();
            let mut res = agent.get(url).call().map_err(|e| format!("couldn't download {url}: {e}"))?;
            if !res.status().is_success() {
                return Err(format!("{url} answered {}", res.status()));
            }
            res.body_mut().with_config().limit(MAX_IMAGE as u64).read_to_vec().map_err(|e| format!("couldn't download {url}: {e}"))
        }
    }
}

/// Keeps `bytes` in `<data>/chat-media`, named by their content.
pub fn store_image(bytes: &[u8], data_dir: &Path) -> Result<PathBuf, String> {
    let ext = format_of(bytes).ok_or("not a png, jpg, gif or webp image")?;
    let dir = data_dir.join(MEDIA_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{}.{ext}", hash(bytes)));
    if !file.is_file() {
        let tmp = file.with_extension(format!("{ext}.part"));
        std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &file)).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// Runs a `show_image` call: the reply, and whether it worked.
pub fn show_image(args: &Value, cwd: &Path, data_dir: &Path) -> (bool, String) {
    let shown = ImageSpec::parse(args).and_then(|spec| {
        let bytes = fetch(&spec, cwd)?;
        let kind = format_of(&bytes).ok_or("not a png, jpg, gif or webp image")?;
        let stored = store_image(&bytes, data_dir)?;
        Ok((kind, bytes.len(), stored))
    });
    match shown {
        Ok((kind, len, stored)) => (true, format!("Shown to the user in the chat ({kind}, {}). Don't describe it again unless asked.\n{STORED}{}", size(len), stored.display())),
        Err(e) => (false, format!("Not shown: {e}")),
    }
}

/// The chat's copy of the image a `show_image` reply names.
pub fn stored_of(output: &str) -> Option<&str> {
    output.lines().find_map(|l| l.trim().strip_prefix(STORED)).map(str::trim).filter(|p| !p.is_empty())
}

fn size(n: usize) -> String {
    if n >= 1 << 20 { format!("{:.1} MB", n as f64 / (1 << 20) as f64) } else { format!("{} KB", n.div_ceil(1024)) }
}

pub fn hash(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes)[..12])
}

// ---------------------------------------------------------------------------------------------
// HTML

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlSpec {
    pub html: String,
    pub title: Option<String>,
    /// The preview's height in px, else it fits the content.
    pub height: Option<u32>,
}

impl HtmlSpec {
    pub fn parse(input: &Value) -> Result<Self, String> {
        let v = args_of(input, &["html"]);
        let html = v.get("html").and_then(Value::as_str).filter(|h| !h.trim().is_empty()).ok_or("`html` is empty")?;
        if html.len() > MAX_HTML {
            return Err(format!("`html` is {} KB; at most {} KB", html.len() / 1024, MAX_HTML / 1024));
        }
        let height = v.get("height").and_then(|h| h.as_f64().or_else(|| h.as_str()?.trim().trim_end_matches("px").parse().ok())).map(|h| (h.round().max(0.0) as u32).clamp(MIN_HEIGHT, MAX_HEIGHT));
        Ok(Self { html: html.to_string(), title: text(v, "title"), height })
    }

    pub fn id(&self) -> String {
        hash(self.html.as_bytes())
    }
}

pub fn show_html(args: &Value) -> (bool, String) {
    match HtmlSpec::parse(args) {
        Ok(_) => (true, "Shown to the user in the chat as a rendered preview; clicking it opens it interactive. Don't repeat what it shows; add what it means.".into()),
        Err(e) => (false, format!("Not shown: {e}")),
    }
}

/// The CSS winfer puts before a page's own: the theme as variables, and a body that uses them.
/// `vars` are `(name without --, value)`.
pub fn theme_css(vars: &[(&str, String)], dark: bool) -> String {
    let scheme = if dark { "dark" } else { "light" };
    let vars: String = vars.iter().map(|(k, v)| format!("--{k}:{v};")).collect();
    format!(":root{{{vars}color-scheme:{scheme}}}html,body{{margin:0;background:var(--bg);color:var(--fg);font-family:var(--font);font-size:13px;line-height:1.5}}body{{padding:14px}}a{{color:var(--accent)}}*{{box-sizing:border-box}}")
}

/// The page as winfer shows it: `html` with the sandbox's policy and the theme put first in its head.
pub fn page(html: &str, theme_css: &str, dark: bool) -> String {
    let scheme = if dark { "dark" } else { "light" };
    let head = format!("<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\"><meta name=\"color-scheme\" content=\"{scheme}\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><style>{theme_css}</style>");
    let lower = html.to_ascii_lowercase();
    let tag_end = |tag: &str| lower.find(tag).and_then(|at| lower[at..].find('>').map(|e| at + e + 1));
    if let Some(at) = tag_end("<head") {
        format!("{}{head}{}", &html[..at], &html[at..])
    } else if let Some(at) = tag_end("<html") {
        format!("{}<head>{head}</head>{}", &html[..at], &html[at..])
    } else {
        format!("<!doctype html><html><head>{head}</head><body>{html}</body></html>")
    }
}

// ---------------------------------------------------------------------------------------------
// Tool schemas

pub fn image_tool() -> Value {
    json!({
        "name": "show_image",
        "description": "Show the user an image inline in the chat: a screenshot you took, a rendered diagram or chart image, a design, a photo. path: a local png, jpg, gif or webp (absolute, or relative to your working directory); or url: an http(s) image. winfer keeps a copy with the chat, so it stays when the file changes. It's sized to the chat; the user can click it to enlarge it or open it in the file viewer. Use it whenever seeing the image is the point (e.g. a screenshot of what you changed) instead of open_file or describing it. Add a short caption; alt describes it in words.",
        "inputSchema": { "type": "object", "properties": {
            "path": { "type": "string", "description": "Local image file" },
            "url": { "type": "string", "description": "http(s) image, instead of path" },
            "caption": { "type": "string", "description": "Shown under the image" },
            "alt": { "type": "string", "description": "What the image shows, in words" }
        } }
    })
}

pub fn html_tool() -> Value {
    json!({
        "name": "show_html",
        "description": format!("Show the user a custom visualization you write in HTML (with inline CSS and JS), rendered inline in the chat as a preview; clicking it opens it interactive in the side panel. Use it for visuals `visualize` can't draw: diagrams, timelines, flows, architecture maps, styled mockups, small interactive widgets. Prefer `visualize` for ordinary charts, tables and KPI tiles, and show_image for existing images. The page is sandboxed: self-contained only (inline <style> and <script>, data: images and fonts; no network, CDNs, fetch or external links). Use winfer's theme through CSS variables: --bg, --fg, --muted, --accent, --border, --card, --good, --warn, --bad, --font, --mono (the body already uses --bg, --fg and --font, with 14px padding). Keep it at most {} KB. height ({MIN_HEIGHT}-{MAX_HEIGHT} px) fixes the preview's height; without it, it fits the content (up to 900 px).", MAX_HTML / 1024),
        "inputSchema": { "type": "object", "properties": {
            "html": { "type": "string", "description": "The page: a fragment or a full document" },
            "title": { "type": "string", "description": "Shown above it" },
            "height": { "type": "number", "description": "Preview height in px" }
        }, "required": ["html"] }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("winfer-media-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn finds_the_tools_under_every_display_name() {
        for n in ["show_image", "winfer · show_image", "mcp__winfer__show_image", "mcp_winfer_show_image"] {
            assert!(is_show_image(n), "{n}");
            assert!(only_shows(n), "{n}");
        }
        assert!(is_show_html("winfer · show_html"));
        assert!(only_shows("mcp__winfer__visualize"));
        assert!(!is_show_image("mcp__other__show_html"));
        assert!(!only_shows("Bash"));
    }

    #[test]
    fn image_specs_take_paths_and_urls() {
        let s = ImageSpec::parse(&json!({ "path": "shot.png", "caption": " After ", "alt": "" })).unwrap();
        assert_eq!(s.source, Source::Path("shot.png".into()));
        assert_eq!((s.caption.as_deref(), s.alt), (Some("After"), None));
        assert_eq!(ImageSpec::parse(&json!({ "url": "https://x.dev/a.png" })).unwrap().source, Source::Url("https://x.dev/a.png".into()));
        assert_eq!(ImageSpec::parse(&json!({ "path": "https://x.dev/a.png" })).unwrap().source, Source::Url("https://x.dev/a.png".into()));
        assert_eq!(ImageSpec::parse(&json!({ "arguments": { "path": "file:///tmp/a.png" } })).unwrap().source, Source::Path("/tmp/a.png".into()));
        assert!(ImageSpec::parse(&json!({})).is_err());
        assert!(ImageSpec::parse(&json!({ "url": "ftp://x/a.png" })).is_err());
    }

    #[test]
    fn formats_come_from_the_bytes() {
        assert_eq!(format_of(PNG), Some("png"));
        assert_eq!(format_of(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(format_of(b"GIF89a.."), Some("gif"));
        assert_eq!(format_of(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(format_of(b"<svg"), None);
    }

    #[test]
    fn shown_images_are_kept_with_the_chat() {
        let dir = tmp("store");
        std::fs::write(dir.join("shot.png"), PNG).unwrap();
        std::fs::write(dir.join("notes.txt"), "hi").unwrap();
        let data = dir.join("data");
        let (ok, text) = show_image(&json!({ "path": "shot.png" }), &dir, &data);
        assert!(ok, "{text}");
        let stored = stored_of(&text).unwrap();
        assert!(stored.starts_with(&data.join(MEDIA_DIR).display().to_string()) && stored.ends_with(".png"));
        // The copy outlives the original.
        std::fs::remove_file(dir.join("shot.png")).unwrap();
        assert_eq!(std::fs::read(stored).unwrap(), PNG);
        let (ok, text) = show_image(&json!({ "path": "notes.txt" }), &dir, &data);
        assert!(!ok && text.contains("not a png"), "{text}");
        let (ok, text) = show_image(&json!({ "path": "missing.png" }), &dir, &data);
        assert!(!ok && text.starts_with("Not shown: can't read"), "{text}");
        assert_eq!(stored_of("Shown.\nnothing here"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn html_specs_are_checked() {
        let s = HtmlSpec::parse(&json!({ "html": "<b>hi</b>", "title": "T", "height": 20 })).unwrap();
        assert_eq!((s.title.as_deref(), s.height), (Some("T"), Some(MIN_HEIGHT)));
        assert_eq!(HtmlSpec::parse(&json!({ "html": "x", "height": "300px" })).unwrap().height, Some(300));
        assert_eq!(HtmlSpec::parse(&json!({ "args": { "html": "x", "height": 9000 } })).unwrap().height, Some(MAX_HEIGHT));
        assert!(HtmlSpec::parse(&json!({ "html": "  " })).is_err());
        assert!(HtmlSpec::parse(&json!({ "html": "x".repeat(MAX_HTML + 1) })).unwrap_err().contains("at most"));
        assert_eq!(s.id(), HtmlSpec::parse(&json!({ "html": "<b>hi</b>" })).unwrap().id());
    }

    #[test]
    fn pages_get_the_policy_and_theme_first() {
        let css = theme_css(&[("bg", "#111".into()), ("fg", "#eee".into())], true);
        assert!(css.starts_with(":root{--bg:#111;--fg:#eee;color-scheme:dark}"));
        let frag = page("<p>hi</p>", &css, true);
        assert!(frag.starts_with("<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\""));
        assert!(frag.ends_with("<body><p>hi</p></body></html>"));
        let full = page("<!DOCTYPE html><HTML lang=en><Head><script>x()</script></head><body></body></html>", &css, false);
        let (policy, script) = (full.find("Content-Security-Policy").unwrap(), full.find("<script>").unwrap());
        assert!(policy < script, "{full}");
        assert!(full.contains("content=\"light\""));
        let no_head = page("<html><body>b</body></html>", &css, true);
        assert!(no_head.starts_with("<html><head><meta charset"), "{no_head}");
        assert!(CSP.contains("connect-src 'none'") && CSP.contains("default-src 'none'"));
    }
}
