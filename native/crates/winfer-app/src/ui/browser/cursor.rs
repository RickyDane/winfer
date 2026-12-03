//! CSS cursor mapping and throttled, 1-in-flight cursor probing for the browser panel.

use gpui_kit::CursorStyle;
use std::collections::HashSet;
use std::time::{Duration, Instant};

const LOCAL_INTERVAL: Duration = Duration::from_millis(55);
const REMOTE_INTERVAL: Duration = Duration::from_millis(120);
const MIN_MOVE_SQ: f32 = 9.0; // 3 CSS px

/// Maps a CSS `cursor` keyword to GPUI's `CursorStyle`.
pub fn css_to_cursor_style(css: &str) -> CursorStyle {
    match css.trim().to_ascii_lowercase().as_str() {
        "pointer" => CursorStyle::PointingHand,
        "text" => CursorStyle::IBeam,
        "vertical-text" => CursorStyle::IBeamCursorForVerticalLayout,
        "crosshair" | "cell" => CursorStyle::Crosshair,
        "grab" => CursorStyle::OpenHand,
        "grabbing" | "move" | "all-scroll" => CursorStyle::ClosedHand,
        "not-allowed" | "no-drop" => CursorStyle::OperationNotAllowed,
        "w-resize" => CursorStyle::ResizeLeft,
        "e-resize" => CursorStyle::ResizeRight,
        "ew-resize" => CursorStyle::ResizeLeftRight,
        "n-resize" => CursorStyle::ResizeUp,
        "s-resize" => CursorStyle::ResizeDown,
        "ns-resize" => CursorStyle::ResizeUpDown,
        "nwse-resize" | "nw-resize" | "se-resize" => CursorStyle::ResizeUpLeftDownRight,
        "nesw-resize" | "ne-resize" | "sw-resize" => CursorStyle::ResizeUpRightDownLeft,
        "col-resize" => CursorStyle::ResizeColumn,
        "row-resize" => CursorStyle::ResizeRow,
        "copy" => CursorStyle::DragCopy,
        "alias" => CursorStyle::DragLink,
        "context-menu" => CursorStyle::ContextualMenu,
        _ => CursorStyle::Arrow,
    }
}

/// Manages throttled, coalesced 1-in-flight cursor queries so pointer moves stay cheap.
pub struct CursorProbeState {
    pub style: CursorStyle,
    pub busy: bool,
    pub pending: Option<(f32, f32)>,
    last_sent_at: Option<Instant>,
    last_sent_pos: Option<(f32, f32)>,
    /// Remote peers that don't support `cursorAt` yet (graceful degradation for older winferd).
    unsupported_peers: HashSet<String>,
}

impl Default for CursorProbeState {
    fn default() -> Self {
        Self {
            style: CursorStyle::Arrow,
            busy: false,
            pending: None,
            last_sent_at: None,
            last_sent_pos: None,
            unsupported_peers: HashSet::new(),
        }
    }
}

impl CursorProbeState {
    pub fn reset(&mut self) {
        self.style = CursorStyle::Arrow;
        self.pending = None;
        self.last_sent_pos = None;
    }

    pub fn is_peer_unsupported(&self, peer: &str) -> bool {
        self.unsupported_peers.contains(peer)
    }

    pub fn mark_peer_unsupported(&mut self, peer: String) {
        self.unsupported_peers.insert(peer);
    }

    /// Records a pointer position and returns `Some((x, y))` if a new probe should be launched now.
    pub fn on_move(&mut self, pos: (f32, f32), now: Instant, remote: bool) -> Option<(f32, f32)> {
        if let Some((lx, ly)) = self.last_sent_pos {
            let (dx, dy) = (pos.0 - lx, pos.1 - ly);
            if dx * dx + dy * dy < MIN_MOVE_SQ {
                return None;
            }
        }
        if self.busy {
            self.pending = Some(pos);
            return None;
        }
        let min_gap = if remote { REMOTE_INTERVAL } else { LOCAL_INTERVAL };
        if self
            .last_sent_at
            .is_some_and(|at| now.saturating_duration_since(at) < min_gap)
        {
            self.pending = Some(pos);
            return None;
        }
        self.take_for_dispatch(pos, now)
    }

    /// Called when an in-flight probe completes; returns `Some((x, y))` if a coalesced position
    /// is waiting and ready to dispatch.
    pub fn on_finish(&mut self, now: Instant, remote: bool) -> Option<(f32, f32)> {
        self.busy = false;
        let next = self.pending.take()?;
        let min_gap = if remote { REMOTE_INTERVAL } else { LOCAL_INTERVAL };
        if self
            .last_sent_at
            .is_some_and(|at| now.saturating_duration_since(at) < min_gap)
        {
            // Keep pending; next mouse move will pick it up if pointer keeps moving.
            self.pending = Some(next);
            return None;
        }
        self.take_for_dispatch(next, now)
    }

    fn take_for_dispatch(&mut self, pos: (f32, f32), now: Instant) -> Option<(f32, f32)> {
        self.busy = true;
        self.pending = None;
        self.last_sent_at = Some(now);
        self.last_sent_pos = Some(pos);
        Some(pos)
    }

    /// Updates the displayed cursor style; returns `true` only if it actually changed.
    pub fn set_css(&mut self, css: &str) -> bool {
        let next = css_to_cursor_style(css);
        if self.style != next {
            self.style = next;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_css_cursors_to_gpui_styles() {
        assert_eq!(css_to_cursor_style("pointer"), CursorStyle::PointingHand);
        assert_eq!(css_to_cursor_style("text"), CursorStyle::IBeam);
        assert_eq!(css_to_cursor_style("ew-resize"), CursorStyle::ResizeLeftRight);
        assert_eq!(css_to_cursor_style("ns-resize"), CursorStyle::ResizeUpDown);
        assert_eq!(css_to_cursor_style("nwse-resize"), CursorStyle::ResizeUpLeftDownRight);
        assert_eq!(css_to_cursor_style("nesw-resize"), CursorStyle::ResizeUpRightDownLeft);
        assert_eq!(css_to_cursor_style("col-resize"), CursorStyle::ResizeColumn);
        assert_eq!(css_to_cursor_style("row-resize"), CursorStyle::ResizeRow);
        assert_eq!(css_to_cursor_style("grab"), CursorStyle::OpenHand);
        assert_eq!(css_to_cursor_style("grabbing"), CursorStyle::ClosedHand);
        assert_eq!(css_to_cursor_style("not-allowed"), CursorStyle::OperationNotAllowed);
        assert_eq!(css_to_cursor_style("default"), CursorStyle::Arrow);
        assert_eq!(css_to_cursor_style("auto"), CursorStyle::Arrow);
    }

    #[test]
    fn throttles_and_coalesces_cursor_probes() {
        let mut s = CursorProbeState::default();
        let t0 = Instant::now();
        // First move dispatches immediately.
        assert_eq!(s.on_move((10.0, 10.0), t0, false), Some((10.0, 10.0)));
        // Tiny sub-3px move ignored.
        assert_eq!(s.on_move((11.0, 11.0), t0 + Duration::from_millis(100), false), None);
        // Move while busy coalesces into pending.
        assert_eq!(s.on_move((50.0, 50.0), t0 + Duration::from_millis(10), false), None);
        assert_eq!(s.on_move((80.0, 80.0), t0 + Duration::from_millis(20), false), None);
        // Finishing after interval dispatches only the latest coalesced point.
        assert_eq!(s.on_finish(t0 + Duration::from_millis(70), false), Some((80.0, 80.0)));
    }
}
