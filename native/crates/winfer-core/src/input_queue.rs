//! Browser input waiting to be dispatched. A dispatch is a full round trip to the page, much
//! slower than a wheel or pointer produces events: what waits is merged, so no backlog builds up.

use serde_json::Value;
use std::collections::VecDeque;

fn continuous(params: &Value) -> bool {
    matches!(params["type"].as_str(), Some("mouseWheel" | "mouseMoved"))
}

/// Queues one `Input.*` event's `params`; `key` is where it goes (tab, method).
///
/// Wheel events and pointer moves are merged with the waiting one of their kind, as long as only
/// those two stand between them: nothing is ever reordered around a press, release or key.
/// Waiting wheel distances add up, except on an axis that turned around, where the new distance
/// replaces what hadn't been scrolled yet.
pub fn push<K: PartialEq>(queue: &mut VecDeque<(K, Value)>, key: K, mut params: Value) {
    if continuous(&params) {
        for i in (0..queue.len()).rev() {
            let (k, waiting) = &queue[i];
            let same_kind = waiting["type"] == params["type"];
            let other_buttons = same_kind && waiting["buttons"] != params["buttons"];
            if *k != key || !continuous(waiting) || waiting["modifiers"] != params["modifiers"] || other_buttons {
                break;
            }
            if !same_kind {
                continue;
            }
            if params["type"] == "mouseWheel" {
                for axis in ["deltaX", "deltaY"] {
                    let (old, new) = (waiting[axis].as_f64().unwrap_or(0.0), params[axis].as_f64().unwrap_or(0.0));
                    if old * new >= 0.0 {
                        params[axis] = (old + new).into();
                    }
                }
                // The merged wheel keeps its place: the page waits no longer for it.
                queue[i].1 = params;
            } else {
                queue.remove(i);
                queue.push_back((key, params));
            }
            return;
        }
    }
    queue.push_back((key, params));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wheel(dx: f64, dy: f64, modifiers: u32) -> Value {
        json!({ "type": "mouseWheel", "x": 1, "y": 2, "deltaX": dx, "deltaY": dy, "modifiers": modifiers })
    }

    fn event(kind: &str) -> Value {
        json!({ "type": kind, "modifiers": 0, "buttons": 0 })
    }

    fn run(events: Vec<(&'static str, Value)>) -> Vec<(&'static str, Value)> {
        let mut q = VecDeque::new();
        for (k, p) in events {
            push(&mut q, k, p);
        }
        q.into()
    }

    #[test]
    fn waiting_wheels_add_up() {
        let q = run((0..50).map(|_| ("a", wheel(1.0, 10.0, 0))).collect());
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].1["deltaX"].as_f64(), q[0].1["deltaY"].as_f64()), (Some(50.0), Some(500.0)));
    }

    #[test]
    fn turning_around_drops_what_waited() {
        let q = run(vec![("a", wheel(5.0, 400.0, 0)), ("a", wheel(5.0, -10.0, 0)), ("a", wheel(0.0, -10.0, 0))]);
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].1["deltaX"].as_f64(), q[0].1["deltaY"].as_f64()), (Some(10.0), Some(-20.0)));
    }

    #[test]
    fn presses_and_keys_keep_their_place() {
        for kind in ["mousePressed", "mouseReleased", "keyDown"] {
            let q = run(vec![("a", wheel(0.0, 1.0, 0)), ("a", event(kind)), ("a", wheel(0.0, -1.0, 0))]);
            assert_eq!(q.len(), 3, "{kind}");
            assert_eq!(q[1].1["type"], kind);
        }
    }

    #[test]
    fn other_tabs_and_modifiers_stay_apart() {
        assert_eq!(run(vec![("a", wheel(0.0, 1.0, 0)), ("b", wheel(0.0, 1.0, 0))]).len(), 2);
        assert_eq!(run(vec![("a", wheel(0.0, 1.0, 0)), ("a", wheel(0.0, 1.0, 2))]).len(), 2);
    }

    #[test]
    fn interleaved_moves_do_not_build_a_backlog() {
        let q = run((0..40).flat_map(|_| [("a", wheel(0.0, 2.0, 0)), ("a", event("mouseMoved"))]).collect());
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].1["deltaY"].as_f64(), Some(80.0));
    }

    #[test]
    fn a_drag_does_not_swallow_a_hover() {
        let drag = json!({ "type": "mouseMoved", "modifiers": 0, "buttons": 1 });
        assert_eq!(run(vec![("a", event("mouseMoved")), ("a", drag.clone()), ("a", drag)]).len(), 2);
    }
}
