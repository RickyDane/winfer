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
/// Largest page file `show_html` and desktop cards read by `path`.
pub const MAX_HTML_FILE: usize = 2 * 1024 * 1024;
/// The folder under the app's data folder with copies of the pages shown by `path`.
pub const HTML_SOURCE_DIR: &str = "chat-html-src";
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

/// Hands a drafted Teams reply to the user (`winfer_core::teams::desk`); it sends nothing.
pub const TEAMS_DRAFT: &str = "submit_teams_draft";

/// The project's releases, commits and builds, for an agent on a Teams message (native
/// `teams_facts`). It takes no input and only reads.
pub const PROJECT_STATUS: &str = "project_status";

/// winfer tools that only show the user something, or look up a fixed thing: never asked about.
pub fn only_shows(name: &str) -> bool {
    crate::viz::is_visualize(name) || is_show_image(name) || is_show_html(name) || is_tool(name, TEAMS_DRAFT) || is_tool(name, PROJECT_STATUS)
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
    /// A call's page: `html` itself, or the file at `path` (absolute or `~/…`), read now.
    pub fn parse(input: &Value) -> Result<Self, String> {
        let v = args_of(input, &["html", "path"]);
        let inline = v.get("html").and_then(Value::as_str).filter(|h| !h.trim().is_empty());
        match (inline, text(v, "path")) {
            (Some(_), Some(_)) => Err("give `html` or `path`, not both".into()),
            (None, Some(path)) => Self::with(v, read_html_file(&path)?),
            (Some(html), None) if html.len() > MAX_HTML => Err(format!("`html` is {} KB; at most {} KB (for a larger local file give its `path`)", html.len() / 1024, MAX_HTML / 1024)),
            (Some(html), None) => Self::with(v, html.to_string()),
            (None, None) => Err("`html` is empty (give `html`, or `path` to a local .html file)".into()),
        }
    }

    /// A page already taken in (a desktop card's spec), which may have come from a file.
    pub fn kept(spec: &Value) -> Result<Self, String> {
        let html = spec.get("html").and_then(Value::as_str).filter(|h| !h.trim().is_empty() && h.len() <= MAX_HTML_FILE).ok_or("the page is empty or too large")?;
        Self::with(spec, html.to_string())
    }

    fn with(v: &Value, html: String) -> Result<Self, String> {
        let height = v.get("height").and_then(|h| h.as_f64().or_else(|| h.as_str()?.trim().trim_end_matches("px").parse().ok())).map(|h| (h.round().max(0.0) as u32).clamp(MIN_HEIGHT, MAX_HEIGHT));
        Ok(Self { html, title: text(v, "title"), height })
    }

    pub fn id(&self) -> String {
        hash(self.html.as_bytes())
    }
}

/// The page in the file at `path`: absolute or `~/…`, a regular UTF-8 `.html`/`.htm` file (also
/// after following links) of at most `MAX_HTML_FILE`.
pub fn read_html_file(path: &str) -> Result<String, String> {
    let named = resolve(path.strip_prefix("file://").map(|p| crate::files::strip_drive_slash(p)).as_deref().unwrap_or(path), Path::new(""));
    if !named.is_absolute() {
        return Err(format!("`path` must be absolute (or start with ~/): {path}"));
    }
    let is_page = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    let cant = |e: std::io::Error| format!("can't read {}: {e}", named.display());
    let file = std::fs::canonicalize(&named).map_err(cant)?;
    if !is_page(&named) || !is_page(&file) {
        return Err(format!("{} isn't an .html or .htm file", named.display()));
    }
    // Checked before opening: opening a pipe would block.
    if !std::fs::metadata(&file).map_err(cant)?.is_file() {
        return Err(format!("{} isn't a regular file", named.display()));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(std::fs::File::open(&file).map_err(cant)?, MAX_HTML_FILE as u64 + 1), &mut bytes).map_err(cant)?;
    if bytes.len() > MAX_HTML_FILE {
        return Err(format!("{} is larger than {} MB", named.display(), MAX_HTML_FILE >> 20));
    }
    let html = String::from_utf8(bytes).map_err(|_| format!("{} isn't UTF-8 text", named.display()))?;
    if html.trim().is_empty() {
        return Err(format!("{} is empty", named.display()));
    }
    Ok(html)
}

/// A finished `show_html` call's arguments as they're drawn: a call by `path` names the copy its
/// reply points to, never the original file (which may have changed, or be on another machine).
/// `None` while there is no copy.
pub fn shown_html_args(input: &Value, output: &str) -> Option<Value> {
    let mut v = args_of(input, &["html", "path"]).clone();
    if text(&v, "path").is_some() && text(&v, "html").is_none() {
        let stored = stored_of(output).filter(|p| Path::new(p).parent().and_then(Path::file_name).is_some_and(|d| d == HTML_SOURCE_DIR))?;
        v["path"] = json!(stored);
    }
    Some(v)
}

/// Keeps a page shown by `path` in `<data>/chat-html-src`, named by its content.
fn store_page(html: &str, data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join(HTML_SOURCE_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{}.html", hash(html.as_bytes())));
    if !file.is_file() {
        let tmp = file.with_extension("part");
        std::fs::write(&tmp, html).and_then(|()| std::fs::rename(&tmp, &file)).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// Runs a `show_html` call: the reply, and whether it worked.
pub fn show_html(args: &Value, data_dir: Option<&Path>) -> (bool, String) {
    let shown = HtmlSpec::parse(args).and_then(|spec| {
        if text(args_of(args, &["html", "path"]), "path").is_none() {
            return Ok(None);
        }
        store_page(&spec.html, data_dir.ok_or("winfer has no data folder")?).map(Some)
    });
    match shown {
        Ok(stored) => {
            let mut reply = "Shown to the user in the chat as a rendered preview; clicking it opens it interactive. Don't repeat what it shows; add what it means.".to_string();
            if let Some(file) = stored {
                reply.push_str(&format!("\n{STORED}{}", file.display()));
            }
            (true, reply)
        }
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

/// How a page that overflows the webview holding it is fitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Only a page too wide is scaled down (to half at most, so it stays readable); a tall one
    /// keeps its size and scrolls. The chat and the side panel.
    Width,
    /// Scaled down whole, centered: desktop cards, which don't scroll.
    Whole,
}

/// Chat pages scroll: a slim scrollbar in the theme's colors, where those take up room.
const SCROLL_CSS: &str = "html{scrollbar-width:thin;scrollbar-color:var(--border) transparent}";

/// The auto-fit (the page's sandbox allows inline scripts only), a function called with whether to
/// fit the page whole. After load, on resize and when the content's height changes it measures the
/// page at its natural size and, only when that overflows (see `Fit`), scales `<body>` through a
/// style of its own. The body is also laid out as wide as the content, so the page's fluid parts
/// fill the width next to its fixed ones. A page that fits is left untouched: nothing is wrapped
/// around its markup, which would break a flex or grid body, `height:100%` and `inset:0`.
const FIT_JS: &str = r#"(function (whole) {
  var body = document.body, root = document.documentElement;
  if (!body) return;
  var css = document.head.appendChild(document.createElement('style')), height = 0, runs = 0;
  function fit() {
    css.textContent = '';
    var doc = document.scrollingElement || root;
    var vw = doc.clientWidth || innerWidth, vh = doc.clientHeight || innerHeight;
    if (vw < 40 || vh < 40) return;
    var w = doc.scrollWidth, h = doc.scrollHeight, s = 1;
    if (w > vw + 1) {
      // Centered content overflows on the left too, which scrollWidth leaves out.
      var left = 0;
      for (var i = 0; i < body.children.length; i++) left = Math.min(left, body.children[i].getBoundingClientRect().left + scrollX);
      w = Math.ceil(w - left + (parseFloat(getComputedStyle(body).paddingRight) || 0));
      s = vw / w;
    } else {
      w = vw;
    }
    s = whole ? Math.max(0.02, Math.min(s, vh / h)) : Math.max(0.5, s);
    if (s < 0.999) {
      s = Math.floor(s * 1e4) / 1e4;
      var x = whole ? Math.max(0, (vw - w * s) / 2) : 0;
      var rule = function (gap) {
        css.textContent = 'body{box-sizing:border-box!important;width:' + w + 'px!important;min-width:0!important;max-width:none!important;min-height:' + (whole ? h : Math.floor(vh / s)) + 'px!important;margin:0 0 ' + -gap + 'px!important;transform-origin:0 0!important;transform:translateX(' + x + 'px) scale(' + s + ')!important}';
      };
      rule(0);
      // A transform keeps the layout's height: take back what the scaled page no longer covers.
      rule(Math.ceil(body.offsetHeight * (1 - s)));
    }
    height = body.offsetHeight;
  }
  function run() { requestAnimationFrame(function () { requestAnimationFrame(fit); }); }
  run();
  addEventListener('load', run);
  addEventListener('resize', run);
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(run);
  if (window.ResizeObserver) new ResizeObserver(function () {
    if (Math.abs(body.offsetHeight - height) > 1 && runs++ < 200) run();
  }).observe(body);
})"#;

/// Returns the byte offset immediately after the closing `>` of the first `<tag ...>` in `lower`
/// (ensuring `tag` is a complete tag name, so `<head` does not match `<header>`).
fn tag_end(lower: &str, tag: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = lower[from..].find(tag) {
        let at = from + rel;
        let next = lower.as_bytes().get(at + tag.len()).copied();
        if next.is_some_and(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace()) {
            return lower[at..].find('>').map(|e| at + e + 1);
        }
        from = at + tag.len();
    }
    None
}

/// The page as winfer shows it: `html` with the sandbox's policy and the theme put first in its
/// head, and the auto-fit's script (see `FIT_JS`) at the end of its body. Works for fragments and
/// full documents alike (one without `</body>` gets the script at its end).
pub fn page(html: &str, theme_css: &str, dark: bool, fit: Fit) -> String {
    let scheme = if dark { "dark" } else { "light" };
    let scroll = if fit == Fit::Width { SCROLL_CSS } else { "" };
    let head = format!("<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\"><meta name=\"color-scheme\" content=\"{scheme}\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><style>{theme_css}{scroll}</style>");
    let script = format!("<script>{FIT_JS}({});</script>", fit == Fit::Whole);
    let lower = html.to_ascii_lowercase();
    let page = if let Some(at) = tag_end(&lower, "<head") {
        format!("{}{head}{}", &html[..at], &html[at..])
    } else if let Some(at) = tag_end(&lower, "<html") {
        format!("{}<head>{head}</head>{}", &html[..at], &html[at..])
    } else {
        return format!("<!doctype html><html><head>{head}</head><body>{html}{script}</body></html>");
    };
    let lower = page.to_ascii_lowercase();
    let end = lower.rfind("</body>").or_else(|| lower.rfind("</html>")).unwrap_or(page.len());
    format!("{}{script}{}", &page[..end], &page[end..])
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
        "description": format!("Show the user a custom visualization you write in HTML (with inline CSS and JS), rendered inline in the chat as a preview; clicking it opens it interactive in the side panel. Use it for visuals `visualize` can't draw: diagrams, timelines, flows, architecture maps, styled mockups, small interactive widgets. Prefer `visualize` for ordinary charts, tables and KPI tiles, and show_image for existing images. Give either `html` or `path` (not both): prefer `path` for an existing local .html/.htm file (absolute or ~/…, UTF-8, at most {} MB), so you needn't paste its content. The page is sandboxed: self-contained only, relative files next to it are not loaded (inline <style> and <script>, data: images and fonts; no network, CDNs, fetch or external links). Use winfer's theme through CSS variables: --bg, --fg, --muted, --accent, --border, --card, --good, --warn, --bad, --font, --mono (the body already uses --bg, --fg and --font, with 14px padding). Keep inline `html` at most {} KB. height ({MIN_HEIGHT}-{MAX_HEIGHT} px) fixes the preview's height; without it, it fits the content (up to 900 px).", MAX_HTML_FILE >> 20, MAX_HTML / 1024),
        "inputSchema": { "type": "object", "properties": {
            "html": { "type": "string", "description": "The page: a fragment or a full document" },
            "path": { "type": "string", "description": "Instead of html: a local self-contained .html file (absolute or ~/…)" },
            "title": { "type": "string", "description": "Shown above it" },
            "height": { "type": "number", "description": "Preview height in px" }
        } }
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
        assert!(only_shows("mcp__winfer__visualize") && only_shows("mcp__winfer__project_status"));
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
    fn html_pages_load_by_path() {
        let dir = tmp("html-path");
        let file = dir.join("page.html");
        std::fs::write(&file, "<b>from disk</b>").unwrap();
        let path = file.display().to_string();
        assert_eq!(HtmlSpec::parse(&json!({ "path": path, "title": "T" })).unwrap().html, "<b>from disk</b>");
        let err = |v: Value| HtmlSpec::parse(&v).unwrap_err();
        assert!(err(json!({ "path": path, "html": "x" })).contains("not both"));
        assert!(err(json!({ "path": dir.join("missing.html").display().to_string() })).contains("can't read"));
        assert!(err(json!({ "path": "page.html" })).contains("absolute"));
        std::fs::write(dir.join("notes.txt"), "hi").unwrap();
        assert!(err(json!({ "path": dir.join("notes.txt").display().to_string() })).contains(".html"));
        std::fs::create_dir(dir.join("folder.html")).unwrap();
        assert!(err(json!({ "path": dir.join("folder.html").display().to_string() })).contains("regular file"));
        std::fs::write(dir.join("big.htm"), "x".repeat(MAX_HTML_FILE + 1)).unwrap();
        assert!(err(json!({ "path": dir.join("big.htm").display().to_string() })).contains("larger than"));
        // A file may be larger than inline `html`, and is kept as such.
        let large = "x".repeat(MAX_HTML + 1);
        std::fs::write(&file, &large).unwrap();
        assert!(HtmlSpec::kept(&json!({ "html": HtmlSpec::parse(&json!({ "path": path })).unwrap().html })).is_ok());
        // The chat draws the copy, which outlives the original.
        let input = json!({ "path": path });
        let (ok, reply) = show_html(&input, Some(&dir.join("data")));
        assert!(ok, "{reply}");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(HtmlSpec::parse(&shown_html_args(&input, &reply).unwrap()).unwrap().html, large);
        assert!(shown_html_args(&input, "").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pages_get_the_policy_and_theme_first() {
        let css = theme_css(&[("bg", "#111".into()), ("fg", "#eee".into())], true);
        assert!(css.starts_with(":root{--bg:#111;--fg:#eee;color-scheme:dark}"));
        let frag = page("<p>hi</p>", &css, true, Fit::Width);
        assert!(frag.starts_with("<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\""));
        // The markup stays the body's own child: a wrapper would break flex and full-height bodies.
        assert!(frag.contains("<body><p>hi</p><script>"), "{frag}");
        assert!(frag.ends_with("(false);</script></body></html>"), "{frag}");
        let full = page("<!DOCTYPE html><HTML lang=en><Head><script>x()</script></head><BODY><main>hi</main></BODY></html>", &css, false, Fit::Width);
        let (policy, script) = (full.find("Content-Security-Policy").unwrap(), full.find("<script>").unwrap());
        assert!(policy < script, "{full}");
        assert!(full.contains("content=\"light\""));
        assert!(full.contains("<BODY><main>hi</main><script>") && full.ends_with("</script></BODY></html>"), "{full}");
        let no_head = page("<html><body>b</body></html>", &css, true, Fit::Width);
        assert!(no_head.starts_with("<html><head><meta charset"), "{no_head}");
        assert!(CSP.contains("connect-src 'none'") && CSP.contains("default-src 'none'"));
    }

    #[test]
    fn only_desktop_cards_fit_whole() {
        let css = theme_css(&[], true);
        let (chat, card) = (page("<p>x</p>", &css, true, Fit::Width), page("<p>x</p>", &css, true, Fit::Whole));
        assert!(chat.contains("})(false);") && chat.contains(SCROLL_CSS));
        assert!(card.contains("})(true);") && !card.contains(SCROLL_CSS));
        // Runs under the sandbox's policy: inline, nothing external.
        assert!(CSP.contains("script-src 'unsafe-inline'") && CSP.contains("style-src 'unsafe-inline'"));
        assert!(["http", "src=", "url(", "</"].iter().all(|s| !FIT_JS.contains(s)));
    }

    #[test]
    fn the_fit_script_lands_after_the_markup_in_any_document_shape() {
        let css = theme_css(&[], false);
        let no_close = page("<!DOCTYPE html><html><head></head><body><div id=\"x\">t</div>", &css, false, Fit::Width);
        assert!(no_close.contains("<body><div id=\"x\">t</div><script>") && no_close.ends_with("</script>"), "{no_close}");
        let only_head = page("<head><title>t</title></head><p>b</p></html>", &css, false, Fit::Width);
        assert!(only_head.contains("<p>b</p><script>") && only_head.ends_with("</script></html>"), "{only_head}");
        // Fragment starting with <header> is not mistaken for <head>.
        let header = page("<header>title</header><p>body</p>", &css, true, Fit::Width);
        assert!(header.contains("<body><header>title</header><p>body</p><script>"), "{header}");
    }
}
