//! The element an agent is at in a tab, for the panel to outline: the one it clicks, or the one it
//! types into. Like the panel's other probes (`cursor`), it only reads the page.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, State};

use super::{BrowserManager, Res, instance};

/// An element's border box in the page's CSS pixels, relative to the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AgentTarget {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Of its corners.
    pub radius: f64,
}

/// The control at a viewport point (the element itself if it's in none), or without a point the
/// one with the keyboard. Goes through open shadow roots and same-origin frames. Null for the page
/// itself and whatever else takes up most of it: an outline around that tells nothing.
fn target_js(point: Option<(f64, f64)>) -> String {
    let at = point.map_or(Value::Null, |(x, y)| json!([x, y]));
    format!("({TARGET_JS})({at})")
}

const TARGET_JS: &str = r#"at => {
  let doc = document, dx = 0, dy = 0, found = null;
  for (let depth = 0; depth < 12; depth++) {
    let el = null, root = doc;
    while (root) {
      const next = at ? root.elementFromPoint(at[0] - dx, at[1] - dy) : root.activeElement;
      if (!next || next === el) break;
      el = next;
      root = el.shadowRoot;
    }
    if (!el || el === doc.body || el === doc.documentElement) break;
    found = { el, dx, dy };
    let inner = null;
    if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
      try { inner = el.contentDocument; } catch (_) {}
    }
    if (!inner) break;
    const frame = el.getBoundingClientRect();
    dx += frame.left + el.clientLeft;
    dy += frame.top + el.clientTop;
    doc = inner;
  }
  if (!found) return null;
  const controls = 'a[href],button,input,select,textarea,label,summary,[contenteditable],[role=button],[role=link],[role=tab],[role=option],[role=menuitem],[role=checkbox],[role=radio],[role=switch],[role=combobox]';
  const el = (at && found.el.closest(controls)) || found.el;
  const r = el.getBoundingClientRect();
  if (r.width < 1 || r.height < 1 || r.width * r.height > innerWidth * innerHeight / 2) return null;
  const corner = getComputedStyle(el).borderTopLeftRadius, side = Math.min(r.width, r.height);
  const radius = corner.endsWith('%') ? parseFloat(corner) / 100 * side : parseFloat(corner);
  return { x: r.left + found.dx, y: r.top + found.dy, width: r.width, height: r.height, radius: Math.min(radius || 0, side / 2) };
}"#;

/// The element at `point`, or the focused one, if there is one worth an outline.
pub async fn browser_agent_target(
    app: AppHandle,
    manager: State<'_, BrowserManager>,
    workspace_id: String,
    target_id: String,
    point: Option<(f64, f64)>,
) -> Res<Option<AgentTarget>> {
    let instance = instance(&app, &manager, &workspace_id).await?;
    let found = instance
        .call_target(&target_id, "Runtime.evaluate", json!({ "expression": target_js(point), "returnByValue": true }))
        .await?;
    Ok(serde_json::from_value(found["result"]["value"].clone()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_an_agent_clicks_and_types_into_in_a_real_browser() {
        use super::super::{cdp::Cdp, chrome};
        let tmp = std::env::temp_dir().join(format!("winfer-target-{:x}", rand::random::<u32>()));
        let Some(exe) = chrome::find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = chrome::launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = chrome::ChromeGuard(launched.child);
        tauri::async_runtime::block_on(async {
            let ws = chrome::wait_ws_url(launched.port, std::time::Duration::from_secs(45)).unwrap();
            let cdp = Cdp::connect(&ws, |_| {}).await.unwrap();
            let target = cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None).await.unwrap();
            let session = cdp
                .call("Target.attachToTarget", json!({ "targetId": target["targetId"], "flatten": true }), None)
                .await
                .unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_string();
            let eval = async |expression: String| {
                let params = json!({ "expression": expression, "returnByValue": true });
                cdp.call("Runtime.evaluate", params, Some(&session)).await.unwrap()["result"]["value"].clone()
            };
            let probe = async |point| serde_json::from_value::<Option<AgentTarget>>(eval(target_js(point)).await).unwrap();
            eval(
                r#"(() => {
                  document.body.style.margin = '0';
                  document.body.innerHTML = `
                    <button style="position:absolute;left:10px;top:10px;width:100px;height:40px;border-radius:8px"><b>Go</b></button>
                    <div id="host" style="position:absolute;left:10px;top:60px;width:100px;height:20px"></div>
                    <iframe style="position:absolute;left:200px;top:100px;width:150px;height:80px;border:5px solid"></iframe>`;
                  document.getElementById('host').attachShadow({ mode: 'open' }).innerHTML = '<input style="box-sizing:border-box;width:90px;height:20px">';
                  const inner = document.querySelector('iframe').contentDocument;
                  inner.body.innerHTML = '<a href="/" style="position:absolute;left:20px;top:10px;width:50px;height:16px"></a>';
                })()"#
                    .into(),
            )
            .await;
            let rect = |t: Option<AgentTarget>| t.map(|t| (t.x, t.y, t.width, t.height));
            // The button, not the text in it.
            let button = probe(Some((60.0, 30.0))).await;
            assert_eq!(rect(button), Some((10.0, 10.0, 100.0, 40.0)));
            assert_eq!(button.map(|t| t.radius), Some(8.0));
            // In a shadow root, and in a frame.
            assert_eq!(rect(probe(Some((20.0, 70.0))).await), Some((10.0, 60.0, 90.0, 20.0)));
            assert_eq!(rect(probe(Some((240.0, 120.0))).await), Some((225.0, 115.0, 50.0, 16.0)));
            // The page itself isn't one.
            assert_eq!(probe(Some((400.0, 400.0))).await, None);
            assert_eq!(probe(None).await, None);
            eval("document.getElementById('host').shadowRoot.querySelector('input').focus()".into()).await;
            assert_eq!(rect(probe(None).await), Some((10.0, 60.0, 90.0, 20.0)));
        });
    }
}
