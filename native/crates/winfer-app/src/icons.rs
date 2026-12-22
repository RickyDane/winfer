//! The icon sets (Appearance → Icons). Code names Lucide icons (and winfer's own `line/` ones) as
//! ever; a resolver on gpui-kit's `Icon` swaps in the picked set's glyph as it is drawn. GPUI
//! caches SVGs by path, so switching sets takes effect at once. A name the set lacks keeps its
//! usual glyph.

use gpui_kit::{App, SharedString};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;

include!(concat!(env!("OUT_DIR"), "/icon_sets.rs"));

pub struct IconSet {
    /// The id in the settings, and the folder in `assets/sets` (Lucide has none).
    pub id: &'static str,
    pub name: &'static str,
    /// What it looks like, and whose it is.
    pub about: &'static str,
}

/// In the order the settings list them; the default first.
pub const SETS: &[IconSet] = &[
    IconSet { id: "solar-linear", name: "Solar Linear", about: "Soft rounded lines. By 480 Design, CC BY 4.0." },
    IconSet { id: "solar-duotone", name: "Solar Duotone", about: "Rounded two-tone shapes. By 480 Design, CC BY 4.0." },
    IconSet { id: "phosphor", name: "Phosphor", about: "Even, rounded lines. By Phosphor Icons, MIT." },
    IconSet { id: "phosphor-fill", name: "Phosphor Fill", about: "Solid shapes. By Phosphor Icons, MIT." },
    IconSet { id: "phosphor-duotone", name: "Phosphor Duotone", about: "Lines over a soft tint. By Phosphor Icons, MIT." },
    IconSet { id: "hugeicons", name: "Hugeicons", about: "Friendly rounded strokes. By Hugeicons, MIT." },
    IconSet { id: "tabler", name: "Tabler", about: "Crisp 2px lines. By Paweł Kuna, MIT." },
    IconSet { id: "iconoir", name: "Iconoir", about: "Airy, geometric lines. By Luca Burgio, MIT." },
    IconSet { id: "lucide", name: "Lucide", about: "winfer's classic icons. By Lucide Contributors, ISC." },
];

/// Index into [`SETS`] of the set drawn now.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// Per set, the replacement of each asset path it has a glyph for.
static SWAPS: LazyLock<Vec<HashMap<String, &'static str>>> = LazyLock::new(|| {
    SETS.iter()
        .map(|set| {
            let prefix = format!("sets/{}/", set.id);
            FILES.iter()
                .filter_map(|(path, _)| {
                    let name = path.strip_prefix(&prefix)?;
                    let original = match name.strip_prefix("line-") {
                        Some(own) => format!("line/{own}"),
                        None => format!("icons/{name}"),
                    };
                    Some((original, *path))
                })
                .collect()
        })
        .collect()
});

/// The set `id` names; an unknown one (from a newer winfer) is the default.
pub fn index_of(id: &str) -> usize {
    SETS.iter().position(|s| s.id == id).unwrap_or(0)
}

/// Draws with the set `id` from now on; true when that is a change (repaint the windows then).
pub fn select(id: &str) -> bool {
    let index = index_of(id);
    CURRENT.swap(index, Ordering::Relaxed) != index
}

/// The path `set` draws `path` from.
pub fn path_in(set: &str, path: &str) -> SharedString {
    match SWAPS[index_of(set)].get(path) {
        Some(swap) => SharedString::from(*swap),
        None => SharedString::from(path.to_string()),
    }
}

pub fn init(cx: &mut App) {
    gpui_kit::component::set_icon_resolver(cx, |path, _| SWAPS[CURRENT.load(Ordering::Relaxed)].get(path).map(|p| SharedString::from(*p)));
}

/// The bytes of a `sets/` asset.
pub fn load(path: &str) -> Option<&'static [u8]> {
    FILES.binary_search_by_key(&path, |(p, _)| p).ok().map(|i| FILES[i].1)
}

pub fn list(prefix: &str) -> impl Iterator<Item = SharedString> + '_ {
    FILES.iter().filter(move |(p, _)| p.starts_with(prefix)).map(|(p, _)| SharedString::from(*p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_set_swaps_the_common_icons() {
        assert_eq!(SETS[0].id, crate::model::DEFAULT_ICON_SET);
        for set in SETS.iter().filter(|s| s.id != "lucide") {
            for path in ["icons/house.svg", "icons/x.svg", "icons/settings.svg", "line/diff.svg"] {
                // Solar has no diff glyph of its own: winfer's stays.
                if path == "line/diff.svg" && set.id.starts_with("solar") {
                    continue;
                }
                let swapped = path_in(set.id, path);
                assert_ne!(swapped.as_ref(), path, "{}", set.id);
                assert!(load(&swapped).is_some(), "{swapped}");
            }
        }
        assert_eq!(path_in("lucide", "icons/house.svg").as_ref(), "icons/house.svg");
    }
}
