//! Without an engine: the panel never asks for any of this, as [`active`] is false.

use super::{Edit, Event};
use crate::ui::hole::Hole;
use gpui_kit::{App, Bounds, Hitbox, Hsla, Pixels, Window};

pub fn load() {}

pub fn setup(_: &mut App) {}

pub fn available() -> bool {
    false
}

pub fn active() -> bool {
    false
}

pub fn shutdown(rest: impl FnOnce() + Send + 'static) {
    rest();
}

pub fn events() -> Option<async_channel::Receiver<Event>> {
    None
}

pub fn backdrop(_: &Window, _: Hsla) {}
pub fn settle(_: &Window, _: Option<Hole>) {}
pub fn mouse(_: &mut Window, _: Hitbox, _: bool) {}
pub fn watch(_: &mut Window) {}
pub fn shielded(_: &Window, _: bool) {}
pub fn page_on_top(_: &Window) -> bool {
    false
}
pub fn paint_still(_: &mut Window, _: Bounds<Pixels>, _: &Hitbox) {}
pub fn keyboard(_: &Window, _: &str, _: bool) {}
pub fn set_zoom(_: &str, _: f32) {}
pub fn edit(_: &str, _: Edit) {}
pub fn find(_: &str, _: &str, _: bool, _: bool) {}
pub fn stop_finding(_: &str) {}
#[cfg(debug_assertions)]
pub fn drive(_: &str, _: std::path::PathBuf) {}
pub fn show_dev_tools(_: &str, _: Option<(f32, f32)>) {}
