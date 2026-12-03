//! Context menu hit-testing (links, images, selection, editability, navigation history) and
//! safe Downloads filename sanitization shared with browser downloads.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};

use super::{BrowserManager, Res, instance, log, short};

/// Probes the element at CSS viewport point `(x, y)` (traversing open shadow DOM and same-origin
/// iframes) for context menu state: link URL, image info, editable state, and whether there is
/// currently a non-empty text selection.
pub(crate) fn context_at_js(x: f64, y: f64) -> String {
    format!(
        r#"(() => {{
let doc = document, win = window, cx = {x}, cy = {y}, el = null;
for (let depth = 0; depth < 12; depth++) {{
  const hit = doc.elementFromPoint ? doc.elementFromPoint(cx, cy) : null;
  if (!hit) break;
  el = hit;
  if (el.shadowRoot && el.shadowRoot.elementFromPoint) {{
    let s = el.shadowRoot.elementFromPoint(cx, cy);
    while (s && s !== el && s.shadowRoot && s.shadowRoot.elementFromPoint) {{
      el = s;
      s = s.shadowRoot.elementFromPoint(cx, cy);
    }}
    if (s) el = s;
  }}
  if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {{
    try {{
      const cd = el.contentDocument;
      if (cd) {{
        const r = el.getBoundingClientRect();
        cx -= r.left;
        cy -= r.top;
        doc = cd;
        win = el.contentWindow || cd.defaultView || win;
        continue;
      }}
    }} catch (_) {{ break; }}
  }}
  break;
}}
const link = el && el.closest ? el.closest('a[href], area[href]') : null;
const linkUrl = link && link.href ? String(link.href) : '';
const pic = el && el.closest ? el.closest('picture') : null;
const img = el && el.closest ? (el.closest('img, canvas') || (pic && pic.querySelector('img'))) : null;
const hasImage = !!img;
const imageSrc = img && img.tagName === 'IMG' ? String(img.currentSrc || img.src || '') : '';

let editable = false;
const active = doc.activeElement;
const checkEdit = (n) => {{
  if (!n) return false;
  if (n.isContentEditable) return true;
  if (n.tagName === 'TEXTAREA') return !n.readOnly && !n.disabled;
  if (n.tagName === 'INPUT') {{
    if (n.readOnly || n.disabled) return false;
    const t = (n.type || 'text').toLowerCase();
    return !['button','submit','reset','checkbox','radio','file','hidden','image','range','color'].includes(t);
  }}
  return false;
}};
editable = checkEdit(el) || checkEdit(active);

let hasSelection = false;
const checkSel = (n) => {{
  if (!n) return false;
  if (n.tagName === 'INPUT' || n.tagName === 'TEXTAREA') {{
    if (n.tagName === 'INPUT' && (n.type || '').toLowerCase() === 'password') return false;
    try {{
      return typeof n.selectionStart === 'number' && typeof n.selectionEnd === 'number' && n.selectionEnd > n.selectionStart;
    }} catch (_) {{ return false; }}
  }}
  return false;
}};
if (checkSel(el) || checkSel(active)) {{
  hasSelection = true;
}} else {{
  try {{
    const s = win.getSelection && win.getSelection();
    if (s && s.toString().length > 0) hasSelection = true;
  }} catch (_) {{}}
  if (!hasSelection) {{
    try {{
      const s = window.getSelection && window.getSelection();
      if (s && s.toString().length > 0) hasSelection = true;
    }} catch (_) {{}}
  }}
}}
return {{ linkUrl, hasImage, imageSrc, editable, hasSelection }};
}})()"#
    )
}

/// Probes full context menu info at `(x, y)` including navigation history (`canGoBack`/`canGoForward`).
pub async fn browser_context_at(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    x: f64,
    y: f64,
) -> Res<Value> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let expr = context_at_js(x, y);
    let (dom_res, hist_res) = tokio::join!(
        instance.call_target(
            &target_id,
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        ),
        instance.call_target(&target_id, "Page.getNavigationHistory", json!({})),
    );
    let dom = log::check(
        &format!("[{workspace_id}] context at point in tab {}", short(&target_id)),
        dom_res,
    )?;
    let val = &dom["result"]["value"];
    let (can_go_back, can_go_forward) = match hist_res {
        Ok(h) => {
            let idx = h["currentIndex"].as_i64().unwrap_or(0);
            let len = h["entries"].as_array().map_or(0, Vec::len) as i64;
            (idx > 0, idx + 1 < len)
        }
        Err(_) => (false, false),
    };
    Ok(json!({
        "linkUrl": val["linkUrl"].as_str().unwrap_or_default(),
        "hasImage": val["hasImage"].as_bool().unwrap_or(false),
        "imageSrc": val["imageSrc"].as_str().unwrap_or_default(),
        "editable": val["editable"].as_bool().unwrap_or(false),
        "hasSelection": val["hasSelection"].as_bool().unwrap_or(false),
        "canGoBack": can_go_back,
        "canGoForward": can_go_forward,
    }))
}

/// Strictly sanitizes an untrusted filename (from a URL, Content-Disposition, or Chrome download
/// event) so it can NEVER escape the target directory, create hidden dotfiles, or hit Windows
/// reserved device names.
pub fn sanitize_filename(raw: &str, fallback_stem: &str, fallback_ext: Option<&str>) -> String {
    // Strip URL query/fragment before taking the final path segment.
    let without_query = if raw.contains("://") {
        raw.split(['?', '#']).next().unwrap_or_default()
    } else {
        raw
    };
    // Take only the last path segment across both POSIX and Windows separators.
    let tail = without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    // Strip control chars, forbidden filesystem chars, and null bytes.
    let mut cleaned: String = tail
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    // Prevent hidden dotfiles or relative traversals like "." / "..".
    cleaned = cleaned.trim().trim_start_matches('.').trim_end_matches(['.', ' ']).to_string();
    // Collapse long names while keeping extension.
    if cleaned.is_empty() {
        cleaned = match fallback_ext {
            Some(ext) if !ext.is_empty() => format!("{fallback_stem}.{ext}"),
            _ => fallback_stem.to_string(),
        };
    }
    if cleaned.len() > 180 {
        let ext = Path::new(&cleaned)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 16)
            .map(str::to_string);
        let max_stem = 180 - ext.as_ref().map_or(0, |e| e.len() + 1);
        let stem: String = cleaned.chars().take(max_stem).collect();
        cleaned = match ext {
            Some(e) => format!("{stem}.{e}"),
            None => stem,
        };
    }
    // Guard Windows reserved device names (case-insensitive, stem before first dot).
    let stem_upper = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let is_reserved = matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        cleaned = format!("_{cleaned}");
    }
    if let Some(ext) = fallback_ext
        && !ext.is_empty()
        && Path::new(&cleaned).extension().is_none()
    {
        cleaned.push('.');
        cleaned.push_str(ext);
    }
    cleaned
}

/// Resolves a unique destination path strictly inside `dir` (never overwriting an existing file
/// and verifying the result stays inside `dir`).
pub fn unique_path_in_dir(dir: &Path, filename: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("couldn't create Downloads folder: {e}"))?;
    let canonical_dir = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
    let safe_name = sanitize_filename(filename, "download", None);
    let stem = Path::new(&safe_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download")
        .to_string();
    let ext = Path::new(&safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_string);

    for n in 0u32..10_000 {
        let candidate_name = if n == 0 {
            safe_name.clone()
        } else {
            match &ext {
                Some(e) => format!("{stem} ({n}).{e}"),
                None => format!("{stem} ({n})"),
            }
        };
        let candidate = canonical_dir.join(&candidate_name);
        if candidate.parent() != Some(canonical_dir.as_path()) {
            return Err("refused path outside Downloads folder".into());
        }
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("too many files with the same name in Downloads".into())
}

/// Returns the user's Downloads directory (falling back to home/Downloads).
pub fn downloads_dir() -> Result<PathBuf, String> {
    if let Some(d) = dirs::download_dir() {
        return Ok(d);
    }
    if let Some(h) = dirs::home_dir() {
        return Ok(h.join("Downloads"));
    }
    Err("couldn't locate Downloads folder".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_untrusted_filenames_strictly() {
        assert_eq!(sanitize_filename("../../etc/passwd", "download", None), "passwd");
        assert_eq!(sanitize_filename("C:\\Users\\evil\\..\\run.exe", "download", None), "run.exe");
        assert_eq!(sanitize_filename(".env", "download", None), "env");
        assert_eq!(sanitize_filename("...", "download", Some("png")), "download.png");
        assert_eq!(sanitize_filename("CON.txt", "download", None), "_CON.txt");
        assert_eq!(sanitize_filename("nul", "download", Some("png")), "_nul.png");
        assert_eq!(sanitize_filename("https://cdn.example.com/photo.jpg?size=large#top", "image", Some("png")), "photo.jpg");
        assert_eq!(sanitize_filename("bad:name*with?chars\0.png", "image", None), "bad_name_with_chars_.png");
    }

    #[test]
    fn unique_path_deduplicates_and_stays_in_dir() {
        let tmp = std::env::temp_dir().join(format!("winfer-dl-test-{:x}", rand::random::<u32>()));
        let p0 = unique_path_in_dir(&tmp, "shot.png").unwrap();
        assert_eq!(p0.file_name().unwrap(), "shot.png");
        std::fs::write(&p0, b"1").unwrap();
        let p1 = unique_path_in_dir(&tmp, "shot.png").unwrap();
        assert_eq!(p1.file_name().unwrap(), "shot (1).png");
        let p_esc = unique_path_in_dir(&tmp, "../../escape.txt").unwrap();
        assert_eq!(p_esc.parent().unwrap(), std::fs::canonicalize(&tmp).unwrap());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn real_chromium_context_probe_detects_link_image_selection_and_editable() {
        use std::time::Duration;
        let tmp = std::env::temp_dir().join(format!("winfer-ctx-{:x}", rand::random::<u32>()));
        let Some(exe) = super::super::chrome::find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = super::super::chrome::launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = super::super::chrome::ChromeGuard(launched.child);
        tauri::async_runtime::block_on(async {
            let ws = super::super::chrome::wait_ws_url(launched.port, Duration::from_secs(45)).unwrap();
            let cdp = super::super::cdp::Cdp::connect(&ws, |_| {}).await.unwrap();
            let target = cdp
                .call("Target.createTarget", json!({ "url": "about:blank" }), None)
                .await
                .unwrap();
            let session = cdp
                .call(
                    "Target.attachToTarget",
                    json!({ "targetId": target["targetId"], "flatten": true }),
                    None,
                )
                .await
                .unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_string();
            let eval = |expr: String| {
                let cdp = cdp.clone();
                let session = session.clone();
                async move {
                    cdp.call(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "returnByValue": true }),
                        Some(&session),
                    )
                    .await
                    .unwrap()["result"]["value"]
                        .clone()
                }
            };
            eval(
                r#"(() => {
                  document.body.style.margin = '0';
                  document.body.innerHTML = `
                    <a id="lnk" href="https://example.com/page"><canvas id="cv" width="60" height="40"></canvas></a>
                    <input id="inp" style="display:block;width:120px;height:30px;" value="hello">
                  `;
                })()"#
                    .into(),
            )
            .await;

            // Point inside <a href><canvas></a>
            let r = eval("(() => { const r = document.getElementById('cv').getBoundingClientRect(); return { x: r.x + 10, y: r.y + 10 }; })()".into()).await;
            let ctx = eval(context_at_js(r["x"].as_f64().unwrap(), r["y"].as_f64().unwrap())).await;
            assert_eq!(ctx["linkUrl"], "https://example.com/page");
            assert_eq!(ctx["hasImage"], true);
            assert_eq!(ctx["editable"], false);

            // Point inside <input> with selection
            eval("(() => { const el = document.getElementById('inp'); el.focus(); el.setSelectionRange(0, 5); })()".into()).await;
            let r = eval("(() => { const r = document.getElementById('inp').getBoundingClientRect(); return { x: r.x + 10, y: r.y + 10 }; })()".into()).await;
            let ctx = eval(context_at_js(r["x"].as_f64().unwrap(), r["y"].as_f64().unwrap())).await;
            assert_eq!(ctx["editable"], true);
            assert_eq!(ctx["hasSelection"], true);
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
