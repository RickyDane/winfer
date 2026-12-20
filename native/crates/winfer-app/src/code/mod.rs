//! winfer code as a native chat pane: what a winfer pane shows instead of the terminal TUI when
//! "Use TUI style" is off (port of `src/features/code`). `protocol` and `state` are the data
//! model (no UI, unit tested); `session` runs `winfer code --serve`.

pub use winfer_core::code::bg_note;
pub use winfer_core::code::home_event;
pub mod commands;
pub mod links;
pub mod mentions;
pub use winfer_core::code::mobile;
pub mod toolbody;
pub mod viz;
pub mod media;
pub mod viz_svg;
#[cfg(debug_assertions)]
pub mod demo;
pub use winfer_core::code::names;
pub use winfer_core::code::protocol;
pub mod session;
pub use winfer_core::code::state;
pub use winfer_core::code::swarm;
pub use winfer_core::code::tool_summary;
pub use winfer_core::code::compaction;
