//! Clipboard operations for the integrated browser: selection reading across inputs, textareas,
//! contenteditable, open shadow DOM and same-origin iframes; safe cut (never deletes text that
//! wasn't copied); real text & image paste firing `ClipboardEvent('paste')` without ever granting
//! pages host clipboard-read permissions; and cross-OS editing command normalization.

use serde_json::{Value, json};
use tauri::{AppHandle, State};

use super::{BrowserManager, Res, instance, log, short};

/// Shared JS helper: finds the deepest active `(doc, win, el)` traversing open shadow roots
/// and same-origin iframes.
pub(crate) const DEEP_ACTIVE_JS: &str = r#"
function __deepActive(doc) {
  let d = doc, w = doc.defaultView || window, el = doc.activeElement;
  for (let depth = 0; depth < 16 && el; depth++) {
    if (el.shadowRoot && el.shadowRoot.activeElement) {
      el = el.shadowRoot.activeElement;
      continue;
    }
    if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
      try {
        const cd = el.contentDocument;
        if (cd && cd.activeElement) {
          d = cd;
          w = el.contentWindow || cd.defaultView || w;
          el = cd.activeElement;
          continue;
        }
      } catch (_) { break; }
    }
    break;
  }
  return { doc: d, win: w, el };
}
function __isEditable(el) {
  if (!el) return false;
  if (el.isContentEditable) return true;
  if (el.tagName === 'TEXTAREA') return !el.readOnly && !el.disabled;
  if (el.tagName === 'INPUT') {
    if (el.readOnly || el.disabled) return false;
    const nonText = ['button','submit','reset','checkbox','radio','file','hidden','image','range','color'];
    return !nonText.includes((el.type || 'text').toLowerCase());
  }
  return false;
}
"#;

/// Reads selected text across `<input>`, `<textarea>`, `contenteditable`, open shadow DOM, and
/// same-origin iframes. Never copies from `<input type="password">`.
/// When `fireCopy` is true, also dispatches a cancelable `ClipboardEvent('copy')` so pages with
/// custom copy handlers (editors, code blocks) can supply `clipboardData`.
/// Returns `{ text: string, editable: boolean }`.
pub(crate) fn selection_info_js(fire_copy: bool) -> String {
    let fire = if fire_copy { "true" } else { "false" };
    format!(
        r#"(() => {{
{DEEP_ACTIVE_JS}
function textFromInput(el) {{
  if (!el) return null;
  if (el.tagName === 'INPUT') {{
    const t = (el.type || 'text').toLowerCase();
    if (t === 'password') return '';
    try {{
      if (typeof el.selectionStart === 'number' && typeof el.selectionEnd === 'number') {{
        return el.value.slice(el.selectionStart, el.selectionEnd);
      }}
    }} catch (_) {{}}
  }}
  if (el.tagName === 'TEXTAREA') {{
    try {{
      if (typeof el.selectionStart === 'number' && typeof el.selectionEnd === 'number') {{
        return el.value.slice(el.selectionStart, el.selectionEnd);
      }}
    }} catch (_) {{}}
  }}
  return null;
}}
function walkSelection(root, depth) {{
  if (!root || depth > 12) return '';
  try {{
    if (typeof root.getSelection === 'function') {{
      const s = root.getSelection();
      if (s && s.toString()) return s.toString();
    }}
  }} catch (_) {{}}
  if (root.defaultView && typeof root.defaultView.getSelection === 'function') {{
    try {{
      const s = root.defaultView.getSelection();
      if (s && s.toString()) return s.toString();
    }} catch (_) {{}}
  }}
  const frames = root.querySelectorAll ? root.querySelectorAll('iframe, frame') : [];
  for (const f of frames) {{
    try {{
      if (f.contentDocument) {{
        const t = walkSelection(f.contentDocument, depth + 1);
        if (t) return t;
      }}
    }} catch (_) {{}}
  }}
  // Check open shadow roots inside this root if nothing was found yet.
  const all = root.querySelectorAll ? root.querySelectorAll('*') : [];
  for (const n of all) {{
    if (n.shadowRoot) {{
      const t = walkSelection(n.shadowRoot, depth + 1);
      if (t) return t;
    }}
  }}
  return '';
}}
const {{ doc, win, el }} = __deepActive(document);
const editable = __isEditable(el);
let text = '';
const inputSel = textFromInput(el);
if (inputSel !== null) {{
  text = inputSel;
}} else {{
  // Walk shadow root chain of activeElement first (Chromium supports ShadowRoot.getSelection).
  let root = el && el.getRootNode ? el.getRootNode() : null;
  while (root && !text) {{
    try {{
      if (typeof root.getSelection === 'function') {{
        const s = root.getSelection();
        if (s && s.toString()) text = s.toString();
      }}
    }} catch (_) {{}}
    root = root.host && root.host.getRootNode ? root.host.getRootNode() : null;
  }}
  if (!text && win && typeof win.getSelection === 'function') {{
    try {{ text = win.getSelection().toString() || ''; }} catch (_) {{}}
  }}
  if (!text) {{
    text = walkSelection(document, 0);
  }}
}}
if ({fire}) {{
  try {{
    const target = el || doc.body || document.body;
    if (target) {{
      const dt = new DataTransfer();
      if (text) dt.setData('text/plain', text);
      const ev = new ClipboardEvent('copy', {{ clipboardData: dt, bubbles: true, cancelable: true, composed: true }});
      target.dispatchEvent(ev);
      if (ev.defaultPrevented) {{
        const custom = dt.getData('text/plain');
        if (custom !== undefined && custom !== null) text = custom;
      }}
    }}
  }} catch (_) {{}}
}}
return {{ text: text || '', editable }};
}})()"#
    )
}

/// Dispatches a real cancelable `ClipboardEvent('paste')` carrying `text/plain` to the deepest
/// active element (across open shadow DOM and same-origin iframes). Returns `true` if the page's
/// paste handler called `preventDefault()` (meaning it handled insertion itself).
fn paste_text_js(text: &str) -> String {
    let quoted = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
{DEEP_ACTIVE_JS}
const {{ doc, el }} = __deepActive(document);
const target = el || doc.body || document.body;
if (!target) return false;
const dt = new DataTransfer();
dt.setData('text/plain', {quoted});
const ev = new ClipboardEvent('paste', {{ clipboardData: dt, bubbles: true, cancelable: true, composed: true }});
target.dispatchEvent(ev);
return !!ev.defaultPrevented;
}})()"#
    )
}

/// Script for `browser_paste_image`: fires a `paste` event carrying the image on the deepest
/// focused element (including open shadow DOM and same-origin iframes). A file input with nothing
/// handling the event gets the file.
fn paste_image_js(data: &str, name: &str, mime: &str) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
{DEEP_ACTIVE_JS}
const bin = atob({data});
const bytes = new Uint8Array(bin.length);
for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
const file = new File([bytes], {name}, {{ type: {mime} }});
const transfer = new DataTransfer();
transfer.items.add(file);
const {{ doc, el }} = __deepActive(document);
const target = el || doc.body || document.body;
if (!target) return;
const event = new ClipboardEvent('paste', {{ clipboardData: transfer, bubbles: true, cancelable: true, composed: true }});
target.dispatchEvent(event);
if (!event.defaultPrevented && target.tagName === 'INPUT' && target.type === 'file') {{
  target.files = transfer.files;
  target.dispatchEvent(new Event('input', {{ bubbles: true }}));
  target.dispatchEvent(new Event('change', {{ bubbles: true }}));
}}
}})()"#,
        data = q(data),
        name = q(name),
        mime = q(mime),
    )
}

/// Normalizes an `Input.dispatchKeyEvent` carrying Chromium editing `commands` for the OS that is
/// actually hosting Chromium, so a non-macOS desktop driving a macOS server (or vice versa) gets
/// working `selectAll`/`cut`/`undo`/`redo` without double-execution or Cocoa keybinding clashes.
pub(crate) fn normalize_edit_key_event(params: &mut Value, is_macos_host: bool) {
    let Some(obj) = params.as_object_mut() else { return };
    let has_commands = obj
        .get("commands")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if !has_commands {
        return;
    }
    let modifiers = obj.get("modifiers").and_then(Value::as_u64).unwrap_or(0);
    if is_macos_host {
        // Non-macOS client sent Ctrl (bit 1 = 2) with editing commands to a macOS Chromium:
        // remap Ctrl -> Meta (bit 2 = 4) so macOS Cocoa Ctrl+A/X/Z bindings don't fight `commands`.
        if (modifiers & 2) != 0 && (modifiers & 4) == 0 {
            obj.insert("modifiers".into(), json!((modifiers & !2) | 4));
        }
    } else {
        // Windows/Linux Chromium executes Ctrl+A/X/Z/Y natively. If Ctrl is set, drop `commands`
        // so it won't execute twice. If Meta is set (macOS client -> Linux/Win server), remap
        // Meta -> Ctrl and drop `commands` for the standard keys so native + JS handlers both work.
        let key = obj
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let standard = matches!(key.as_str(), "a" | "x" | "z" | "y");
        if (modifiers & 2) != 0 && standard {
            obj.remove("commands");
        } else if (modifiers & 4) != 0 && (modifiers & 2) == 0 && standard {
            obj.insert("modifiers".into(), json!((modifiers & !4) | 2));
            obj.remove("commands");
        }
    }
}

/// Selected text in the page (inputs, textareas, contenteditable, shadow DOM, same-origin iframes).
#[tauri::command]
pub async fn browser_selection(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
) -> Res<String> {
    let info = browser_selection_info(app, manager, workspace_id, target_id, true).await?;
    Ok(info["text"].as_str().unwrap_or_default().to_string())
}

/// Returns `{ "text": String, "editable": bool }` for copy (`fire_copy = true`) or cut pre-check
/// (`fire_copy = false`).
pub async fn browser_selection_info(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    fire_copy: bool,
) -> Res<Value> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let expression = selection_info_js(fire_copy);
    let res = instance
        .call_target(
            &target_id,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )
        .await;
    let res = log::check(
        &format!("[{workspace_id}] selection in tab {}", short(&target_id)),
        res,
    )?;
    let val = &res["result"]["value"];
    Ok(json!({
        "text": val["text"].as_str().unwrap_or_default(),
        "editable": val["editable"].as_bool().unwrap_or(false),
    }))
}

/// Pastes plain `text` into the focused element like a real paste: fires a cancelable
/// `ClipboardEvent('paste')` carrying `text/plain` so page paste handlers see it, and if not
/// prevented inserts the text via CDP `Input.insertText` (preserving native undo stack and
/// working across shadow DOM & iframes).
pub async fn browser_paste_text(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    text: String,
) -> Res<()> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let expression = paste_text_js(&text);
    let prevented = instance
        .call_target(
            &target_id,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )
        .await
        .ok()
        .and_then(|r| r["result"]["value"].as_bool())
        .unwrap_or(false);
    if !prevented {
        let res = instance
            .call_target(&target_id, "Input.insertText", json!({ "text": text }))
            .await;
        log::check(
            &format!("[{workspace_id}] paste text in tab {}", short(&target_id)),
            res,
        )?;
    }
    Ok(())
}

/// Pastes an image (base64 `data` of type `mime`) into the tab: headless Chrome has no system
/// clipboard to paste from, so the page gets the `paste` event with the image attached.
#[tauri::command]
pub async fn browser_paste_image(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    data: String,
    mime: String,
) -> Res<()> {
    if !mime.starts_with("image/")
        || !data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Err("not an image".into());
    }
    let ext = mime
        .trim_start_matches("image/")
        .split(['+', ';'])
        .next()
        .unwrap_or("png");
    let expression = paste_image_js(&data, &format!("image.{ext}"), &mime);
    let instance = instance(&app, &manager, &workspace_id).await?;
    let res = instance
        .call_target(
            &target_id,
            "Runtime.evaluate",
            json!({ "expression": expression }),
        )
        .await;
    log::check(
        &format!("[{workspace_id}] paste image in tab {}", short(&target_id)),
        res,
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_edit_commands_for_macos_and_non_macos_hosts() {
        // Non-mac client (Ctrl=2) -> macOS host: remaps Ctrl->Meta and keeps commands.
        let mut ev = json!({ "type": "rawKeyDown", "key": "a", "modifiers": 2, "commands": ["selectAll"] });
        normalize_edit_key_event(&mut ev, true);
        assert_eq!(ev["modifiers"], 4);
        assert_eq!(ev["commands"], json!(["selectAll"]));

        // macOS client (Meta=4) -> macOS host: keeps Meta and commands.
        let mut ev = json!({ "type": "rawKeyDown", "key": "z", "modifiers": 4, "commands": ["undo"] });
        normalize_edit_key_event(&mut ev, true);
        assert_eq!(ev["modifiers"], 4);
        assert_eq!(ev["commands"], json!(["undo"]));

        // Non-mac client (Ctrl=2) -> Linux/Win host: keeps Ctrl, drops commands to avoid double-exec.
        let mut ev = json!({ "type": "rawKeyDown", "key": "z", "modifiers": 2, "commands": ["undo"] });
        normalize_edit_key_event(&mut ev, false);
        assert_eq!(ev["modifiers"], 2);
        assert!(ev.get("commands").is_none());

        // macOS client (Meta=4 + Shift=8) -> Linux/Win host: remaps Meta->Ctrl, keeps Shift, drops commands.
        let mut ev = json!({ "type": "rawKeyDown", "key": "z", "modifiers": 12, "commands": ["redo"] });
        normalize_edit_key_event(&mut ev, false);
        assert_eq!(ev["modifiers"], 10);
        assert!(ev.get("commands").is_none());

        // Without commands: untouched on both OSes.
        let mut ev = json!({ "type": "rawKeyDown", "key": "a", "modifiers": 2 });
        let before = ev.clone();
        normalize_edit_key_event(&mut ev, true);
        assert_eq!(ev, before);
        normalize_edit_key_event(&mut ev, false);
        assert_eq!(ev, before);
    }

    #[test]
    fn real_chromium_clipboard_inputs_shadow_iframe_and_paste() {
        use std::time::Duration;
        let tmp = std::env::temp_dir().join(format!("winfer-clip-{:x}", rand::random::<u32>()));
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
                  document.body.innerHTML = `
                    <input id="inp" value="hello input">
                    <input id="pwd" type="password" value="secret123">
                    <textarea id="ta">hello textarea</textarea>
                    <div id="ce" contenteditable="true">hello editable</div>
                    <div id="host"></div>
                    <iframe id="fr"></iframe>
                  `;
                  const sr = document.getElementById('host').attachShadow({ mode: 'open' });
                  sr.innerHTML = '<input id="sinp" value="hello shadow">';
                  const fdoc = document.getElementById('fr').contentDocument;
                  fdoc.body.innerHTML = '<input id="finp" value="hello iframe">';
                })()"#
                    .into(),
            )
            .await;

            // 1. <input>
            eval("(() => { const el = document.getElementById('inp'); el.focus(); el.setSelectionRange(0, 5); })()".into()).await;
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "hello");
            assert_eq!(info["editable"], true);

            // 2. <input type="password"> must NOT expose text
            eval("(() => { const el = document.getElementById('pwd'); el.focus(); el.setSelectionRange(0, 6); })()".into()).await;
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "");

            // 3. <textarea>
            eval("(() => { const el = document.getElementById('ta'); el.focus(); el.setSelectionRange(6, 14); })()".into()).await;
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "textarea");
            assert_eq!(info["editable"], true);

            // 4. contenteditable
            eval("(() => { const el = document.getElementById('ce'); el.focus(); const r = document.createRange(); r.selectNodeContents(el); const s = window.getSelection(); s.removeAllRanges(); s.addRange(r); })()".into()).await;
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "hello editable");
            assert_eq!(info["editable"], true);

            // 5. Shadow DOM <input>
            eval("(() => { const el = document.getElementById('host').shadowRoot.getElementById('sinp'); el.focus(); el.setSelectionRange(6, 12); })()".into()).await;
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "shadow");
            assert_eq!(info["editable"], true);

            // 6. Same-origin <iframe> <input>
            eval("(() => { const f = document.getElementById('fr'); f.focus(); const el = f.contentDocument.getElementById('finp'); el.focus(); el.setSelectionRange(6, 12); })()".into()).await;
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "iframe");
            assert_eq!(info["editable"], true);

            // 7. Paste event reaches page handler (both unprevented and prevented)
            eval(
                r#"(() => {
                  window.__pasted = null;
                  const el = document.getElementById('inp');
                  el.value = '';
                  el.focus();
                  el.addEventListener('paste', (e) => {
                    window.__pasted = e.clipboardData.getData('text/plain');
                  }, { once: true });
                })()"#
                    .into(),
            )
            .await;
            let prevented = eval(paste_text_js("pasted text")).await;
            assert_eq!(prevented, false);
            assert_eq!(eval("window.__pasted".into()).await, "pasted text");
            cdp.call("Input.insertText", json!({ "text": "pasted text" }), Some(&session))
                .await
                .unwrap();
            assert_eq!(eval("document.getElementById('inp').value".into()).await, "pasted text");

            // Prevented paste handler takes over
            eval(
                r#"(() => {
                  const el = document.getElementById('inp');
                  el.focus();
                  el.addEventListener('paste', (e) => {
                    e.preventDefault();
                    el.value = 'CUSTOM:' + e.clipboardData.getData('text/plain');
                  }, { once: true });
                })()"#
                    .into(),
            )
            .await;
            let prevented = eval(paste_text_js("xyz")).await;
            assert_eq!(prevented, true);
            assert_eq!(eval("document.getElementById('inp').value".into()).await, "CUSTOM:xyz");

            // 8. Cross-OS selectAll + cut + undo via normalized edit command on real Chromium
            eval("(() => { const el = document.getElementById('inp'); el.value = 'abcdef'; el.focus(); })()".into()).await;
            let mut sel_all = json!({ "type": "rawKeyDown", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 2, "commands": ["selectAll"] });
            normalize_edit_key_event(&mut sel_all, cfg!(target_os = "macos"));
            cdp.call("Input.dispatchKeyEvent", sel_all, Some(&session)).await.unwrap();
            let info = eval(selection_info_js(false)).await;
            assert_eq!(info["text"], "abcdef");

            let mut cut = json!({ "type": "rawKeyDown", "key": "x", "code": "KeyX", "windowsVirtualKeyCode": 88, "modifiers": 2, "commands": ["cut"] });
            normalize_edit_key_event(&mut cut, cfg!(target_os = "macos"));
            cdp.call("Input.dispatchKeyEvent", cut, Some(&session)).await.unwrap();
            assert_eq!(eval("document.getElementById('inp').value".into()).await, "");

            let mut undo = json!({ "type": "rawKeyDown", "key": "z", "code": "KeyZ", "windowsVirtualKeyCode": 90, "modifiers": 2, "commands": ["undo"] });
            normalize_edit_key_event(&mut undo, cfg!(target_os = "macos"));
            cdp.call("Input.dispatchKeyEvent", undo, Some(&session)).await.unwrap();
            assert_eq!(eval("document.getElementById('inp').value".into()).await, "abcdef");

            // 9. Text selection by drag, double-click, triple-click, and Shift+click
            eval(
                r#"(() => {
                  document.body.innerHTML = '<p id="para" style="margin:20px;font:16px monospace;user-select:text;">alpha beta gamma delta</p>';
                })()"#
                    .into(),
            )
            .await;
            let rect = eval("(() => { const r = document.getElementById('para').getBoundingClientRect(); return { x: r.x, y: r.y + r.height/2, w: r.width }; })()".into()).await;
            let (px0, py) = (rect["x"].as_f64().unwrap(), rect["y"].as_f64().unwrap());

            // Drag across "alpha beta"
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":px0+2.0,"y":py,"button":"left","buttons":1,"clickCount":1,"modifiers":0}), Some(&session)).await.unwrap();
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mouseMoved","x":px0+95.0,"y":py,"button":"left","buttons":1,"clickCount":0,"modifiers":0}), Some(&session)).await.unwrap();
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":px0+95.0,"y":py,"button":"left","buttons":0,"clickCount":1,"modifiers":0}), Some(&session)).await.unwrap();
            let dragged = eval(selection_info_js(false)).await["text"].as_str().unwrap_or_default().to_string();
            assert!(dragged.contains("alpha"), "drag selection got {dragged:?}");

            // Double-click on "beta" (~char index 7 * ~9.6px = ~68px)
            let bx = px0 + 72.0;
            for c in [1, 2] {
                cdp.call("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":bx,"y":py,"button":"left","buttons":1,"clickCount":c,"modifiers":0}), Some(&session)).await.unwrap();
                cdp.call("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":bx,"y":py,"button":"left","buttons":0,"clickCount":c,"modifiers":0}), Some(&session)).await.unwrap();
            }
            let dbl = eval(selection_info_js(false)).await["text"].as_str().unwrap_or_default().trim().to_string();
            assert_eq!(dbl, "beta", "double-click selection got {dbl:?}");

            // Triple-click selects the entire paragraph
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":bx,"y":py,"button":"left","buttons":1,"clickCount":3,"modifiers":0}), Some(&session)).await.unwrap();
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":bx,"y":py,"button":"left","buttons":0,"clickCount":3,"modifiers":0}), Some(&session)).await.unwrap();
            let tri = eval(selection_info_js(false)).await["text"].as_str().unwrap_or_default().trim().to_string();
            assert_eq!(tri, "alpha beta gamma delta", "triple-click selection got {tri:?}");

            // Shift+click from start of "alpha" to end of "gamma" (first clear selection, then click anchor, then shift-click end)
            eval("window.getSelection().removeAllRanges()".into()).await;
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":px0+4.0,"y":py,"button":"left","buttons":1,"clickCount":1,"modifiers":0}), Some(&session)).await.unwrap();
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":px0+4.0,"y":py,"button":"left","buttons":0,"clickCount":1,"modifiers":0}), Some(&session)).await.unwrap();
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":px0+155.0,"y":py,"button":"left","buttons":1,"clickCount":1,"modifiers":8}), Some(&session)).await.unwrap();
            cdp.call("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":px0+155.0,"y":py,"button":"left","buttons":0,"clickCount":1,"modifiers":8}), Some(&session)).await.unwrap();
            let shifted = eval(selection_info_js(false)).await["text"].as_str().unwrap_or_default().to_string();
            assert!(shifted.contains("alpha beta"), "shift-click selection got {shifted:?}");
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
