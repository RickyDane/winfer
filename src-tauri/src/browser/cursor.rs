//! Lightweight CSS cursor hit-testing at a page CSS point (traversing open shadow DOM and
//! same-origin iframes) so the native GPUI panel can display real browser cursors (I-beam,
//! pointer, resize, grab, not-allowed, etc.).

use serde_json::json;
use tauri::{AppHandle, State};

use super::{BrowserManager, Res, instance, short};

/// Returns the effective CSS cursor keyword at CSS viewport point `(x, y)`.
pub(crate) fn cursor_at_js(x: f64, y: f64) -> String {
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
if (!el) return 'default';
const raw = (win.getComputedStyle(el).cursor || 'auto').trim();
const parts = raw.split(',');
const cur = parts[parts.length - 1].trim().toLowerCase();
if (cur && cur !== 'auto') return cur;
if (el.isContentEditable || el.tagName === 'TEXTAREA') return 'text';
if (el.tagName === 'INPUT') {{
  const t = (el.type || 'text').toLowerCase();
  if (!['button','submit','reset','checkbox','radio','file','hidden','image','range','color'].includes(t)) return 'text';
}}
if (el.closest && el.closest('a[href], area[href]')) return 'pointer';
const us = (win.getComputedStyle(el).userSelect || '').toLowerCase();
if (us !== 'none' && doc.caretRangeFromPoint) {{
  try {{
    const range = doc.caretRangeFromPoint(cx, cy);
    if (range && range.startContainer && range.startContainer.nodeType === 3) {{
      const len = range.startContainer.length || 0;
      if (len > 0) {{
        const r = doc.createRange();
        const off = Math.min(range.startOffset, len - 1);
        r.setStart(range.startContainer, off);
        r.setEnd(range.startContainer, Math.min(off + 1, len));
        const br = r.getBoundingClientRect();
        if (cx >= br.left - 2 && cx <= br.right + 2 && cy >= br.top - 2 && cy <= br.bottom + 2) {{
          return 'text';
        }}
      }}
    }}
  }} catch (_) {{}}
}}
return 'default';
}})()"#
    )
}

/// Queries the effective CSS cursor keyword at CSS viewport point `(x, y)` in a tab.
pub async fn browser_cursor_at(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    x: f64,
    y: f64,
) -> Res<String> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let expression = cursor_at_js(x, y);
    let res = instance
        .call_target(
            &target_id,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )
        .await;
    match res {
        Ok(val) => Ok(val["result"]["value"]
            .as_str()
            .unwrap_or("default")
            .to_string()),
        Err(err) => {
            // Cursor probes are best-effort; avoid noisy log spam when a tab is navigating.
            let _ = short(&target_id);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_chromium_cursor_shapes_for_link_input_text_and_css() {
        use std::time::Duration;
        let tmp = std::env::temp_dir().join(format!("winfer-cur-{:x}", rand::random::<u32>()));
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
                    <a id="lnk" href="https://example.com" style="display:inline-block;width:100px;height:30px;">Link</a>
                    <input id="inp" style="display:block;width:120px;height:30px;" value="abc">
                    <div id="rz" style="width:100px;height:30px;cursor:ew-resize;">Resize</div>
                    <div id="gr" style="width:100px;height:30px;cursor:grab;">Grab</div>
                    <div id="na" style="width:100px;height:30px;cursor:not-allowed;">No</div>
                    <p id="tx" style="margin:0;font:16px monospace;">Selectable text</p>
                  `;
                })()"#
                    .into(),
            )
            .await;

            for (id, want) in [
                ("lnk", "pointer"),
                ("inp", "text"),
                ("rz", "ew-resize"),
                ("gr", "grab"),
                ("na", "not-allowed"),
                ("tx", "text"),
            ] {
                let r = eval(format!(
                    "(() => {{ const r = document.getElementById('{id}').getBoundingClientRect(); return {{ x: r.x + 12, y: r.y + r.height/2 }}; }})()"
                ))
                .await;
                let got = eval(cursor_at_js(r["x"].as_f64().unwrap(), r["y"].as_f64().unwrap())).await;
                assert_eq!(got, want, "element #{id}");
            }
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
