//! Find in page. CDP has no find of its own, so a script matches the page's visible text (open
//! shadow roots too, not frames), selects one match and scrolls it into view. It keeps nothing
//! in the page: the panel passes back which match it wants.

use serde_json::{Value, json};
use tauri::{AppHandle, Manager, State};

use super::{BrowserManager, Res, instance};

const MAX_QUERY: usize = 500;

const FIND_JS: &str = r#"(query, want) => {
  const lower = s => { const l = s.toLowerCase(); return l.length === s.length ? l : s.replace(/[^]/g, c => c.toLowerCase().length === 1 ? c.toLowerCase() : c); };
  const needle = lower(query.replace(/ /g, ' '));
  const inline = /^(A|ABBR|B|BDI|BDO|CITE|CODE|DATA|DFN|EM|FONT|I|KBD|MARK|Q|S|SAMP|SMALL|SPAN|STRONG|SUB|SUP|TIME|U|VAR|WBR)$/;
  const nodes = [], starts = [];
  let text = '', last = null;
  const walk = root => {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      if (n.nodeType === 1) { if (n.shadowRoot) walk(n.shadowRoot); continue; }
      const p = n.parentElement;
      if (!p || !n.data || p.closest('script,style,noscript,template,select,textarea')) continue;
      if (p.checkVisibility && !p.checkVisibility({ visibilityProperty: true })) continue;
      if (last && last !== p && !(inline.test(p.tagName) || inline.test(last.tagName))) text += '\u0000';
      last = p;
      starts.push(text.length); nodes.push(n);
      text += lower(n.data.replace(/[ \n\t\r]/g, ' '));
    }
  };
  if (document.body && needle) walk(document.body);
  const found = [];
  for (let i = needle ? text.indexOf(needle) : -1; i >= 0 && found.length < 10000; i = text.indexOf(needle, i + needle.length)) found.push(i);
  if (!found.length) { getSelection().removeAllRanges(); return { count: 0, index: 0 }; }
  const at = offset => { let a = 0, b = starts.length - 1; while (a < b) { const m = (a + b + 1) >> 1; if (starts[m] <= offset) a = m; else b = m - 1; } return [nodes[a], offset - starts[a]]; };
  const range = i => { const r = document.createRange(); r.setStart(...at(found[i])); const [n, o] = at(found[i] + needle.length - 1); r.setEnd(n, o + 1); return r; };
  let index;
  if (want === null) {
    // A new search starts at the first match from the top of what's showing.
    let a = 0, b = found.length;
    while (a < b) { const m = (a + b) >> 1; if (range(m).getBoundingClientRect().bottom < 0) a = m + 1; else b = m; }
    index = a % found.length;
  } else index = ((want % found.length) + found.length) % found.length;
  const r = range(index);
  getSelection().removeAllRanges(); getSelection().addRange(r);
  let box = r.getBoundingClientRect();
  if (box.top < 0 || box.bottom > innerHeight || box.left < 0 || box.right > innerWidth) {
    r.startContainer.parentElement.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    box = r.getBoundingClientRect();
    if (box.top < 0 || box.bottom > innerHeight) scrollBy({ top: box.top - innerHeight / 2, behavior: 'instant' });
  }
  return { count: found.length, index };
}"#;

fn find_js(query: &str, index: Option<i64>) -> String {
    let query: String = query.chars().take(MAX_QUERY).collect();
    format!("({FIND_JS})({}, {})", json!(query), json!(index))
}

/// Selects match `index` of `query` (wrapping; None: the first from what's showing) and answers
/// `{count, index}`.
#[tauri::command]
pub async fn browser_find(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    query: String,
    index: Option<i64>,
) -> Res<Value> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let mut res = instance
        .call_target(&target_id, "Runtime.evaluate", json!({ "expression": find_js(&query, index), "returnByValue": true, "timeout": 5000 }))
        .await?;
    match res["result"].get_mut("value").map(Value::take) {
        Some(value) if value["count"].is_u64() => Ok(value),
        _ => Err("the page couldn't be searched".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_is_passed_as_a_string_literal() {
        let js = find_js("\"); alert(1); (\"", None);
        assert!(js.ends_with(r#"("\"); alert(1); (\"", null)"#));
        assert!(find_js("a", Some(-1)).ends_with("(\"a\", -1)"));
    }

    #[test]
    fn real_chromium_finds_across_inline_elements_and_wraps() {
        let tmp = std::env::temp_dir().join(format!("winfer-find-{:x}", rand::random::<u32>()));
        let Some(exe) = super::super::chrome::find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = super::super::chrome::launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = super::super::chrome::ChromeGuard(launched.child);
        tauri::async_runtime::block_on(async {
            let ws = super::super::chrome::wait_ws_url(launched.port, std::time::Duration::from_secs(45)).unwrap();
            let cdp = super::super::cdp::Cdp::connect(&ws, |_| {}).await.unwrap();
            let target = cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None).await.unwrap();
            let session = cdp.call("Target.attachToTarget", json!({ "targetId": target["targetId"], "flatten": true }), None).await.unwrap()["sessionId"].as_str().unwrap().to_string();
            let eval = async |expr: String| cdp.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), Some(&session)).await.unwrap()["result"]["value"].clone();
            eval("document.body.innerHTML = '<p>Hel<b>lo</b> world</p><p style=\"display:none\">hello</p><div style=\"height:3000px\"></div><p>HELLO again</p><div id=h></div>'; document.getElementById('h').attachShadow({ mode: 'open' }).innerHTML = '<span>hello shadow</span>'".into()).await;
            assert_eq!(eval(find_js("hello", None)).await, json!({ "count": 3, "index": 0 }));
            assert_eq!(eval("getSelection().toString()".into()).await, json!("Hello"));
            assert_eq!(eval(find_js("hello", Some(1))).await, json!({ "count": 3, "index": 1 }));
            assert_eq!(eval("scrollY > 1000".into()).await, json!(true));
            assert_eq!(eval(find_js("hello", Some(-1))).await["index"], json!(2));
            assert_eq!(eval(find_js("worldhello", None)).await["count"], json!(0));
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
