//! The app's assets: gpui-kit's icon set plus the providers' brand marks (`assets/providers`),
//! the other icon sets (`assets/sets`, see [`crate::icons`]), filled glyphs (`assets/solid`), the UI's own line icons (`assets/line`, see [`AppIcon`]) and the computers Lucide has no icon for (`assets/devices`).

use gpui_kit::{AssetSource, SharedString};
use std::borrow::Cow;

macro_rules! marks {
    ($($name:literal),*) => {
        const MARKS: &[(&str, &[u8])] = &[$((concat!("providers/", $name, ".svg"), include_bytes!(concat!("../assets/providers/", $name, ".svg")))),*];
    };
}

const SOLID: &[(&str, &[u8])] = &[
    ("solid/sparkle.svg", include_bytes!("../assets/solid/sparkle.svg")),
    ("solid/bolt.svg", include_bytes!("../assets/solid/bolt.svg")),
    ("solid/star.svg", include_bytes!("../assets/solid/star.svg")),
    ("solid/flame.svg", include_bytes!("../assets/solid/flame.svg")),
    ("solid/mode-ask.svg", include_bytes!("../assets/solid/mode-ask.svg")),
    ("solid/mode-edit.svg", include_bytes!("../assets/solid/mode-edit.svg")),
    ("solid/mode-plan.svg", include_bytes!("../assets/solid/mode-plan.svg")),
    ("solid/mode-flag.svg", include_bytes!("../assets/solid/mode-flag.svg")),
    ("solid/mode-autopilot.svg", include_bytes!("../assets/solid/mode-autopilot.svg")),
];

const LINE: &[(&str, &[u8])] = &[
    ("line/cart.svg", include_bytes!("../assets/line/cart.svg")),
    ("line/agent.svg", include_bytes!("../assets/line/agent.svg")),
    ("line/diff.svg", include_bytes!("../assets/line/diff.svg")),
    ("line/gear.svg", include_bytes!("../assets/line/gear.svg")),
    ("line/mode-ask.svg", include_bytes!("../assets/line/mode-ask.svg")),
    ("line/mode-edit.svg", include_bytes!("../assets/line/mode-edit.svg")),
    ("line/mode-plan.svg", include_bytes!("../assets/line/mode-plan.svg")),
    ("line/mode-autopilot.svg", include_bytes!("../assets/line/mode-autopilot.svg")),
    ("line/pr.svg", include_bytes!("../assets/line/pr.svg")),
    ("line/pr-draft.svg", include_bytes!("../assets/line/pr-draft.svg")),
    ("line/worktree.svg", include_bytes!("../assets/line/worktree.svg")),
];

/// Line icons (1.6px stroke, 24px grid) from the UI polish mockup that Lucide lacks or draws differently.
/// Use like any icon: `Icon::new(AppIcon::Gear).size(theme::ICON_SM)`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIcon {
    /// Diamond with a chevron: an agent / agent task.
    Agent,
    /// Shopping cart: something that's ordered and costs money.
    Cart,
    /// Two nodes joined by curves: changes / diff.
    Diff,
    /// The classic toothed cog: settings.
    Gear,
    /// Speech bubble with "?": Supervised (asks before every edit and command).
    ModeAsk,
    /// Pencil: Auto-edit.
    ModeEdit,
    /// Folded map: Plan.
    ModePlan,
    /// Double chevron: Autopilot.
    ModeAutopilot,
    /// Open pull request.
    Pr,
    /// Draft pull request (dashed head).
    PrDraft,
    /// Branch with a box: a git worktree.
    Worktree,
}

impl gpui_kit::assets::IconNamed for AppIcon {
    fn path(self) -> SharedString {
        match self {
            AppIcon::Agent => "line/agent.svg",
            AppIcon::Cart => "line/cart.svg",
            AppIcon::Diff => "line/diff.svg",
            AppIcon::Gear => "line/gear.svg",
            AppIcon::ModeAsk => "line/mode-ask.svg",
            AppIcon::ModeEdit => "line/mode-edit.svg",
            AppIcon::ModePlan => "line/mode-plan.svg",
            AppIcon::ModeAutopilot => "line/mode-autopilot.svg",
            AppIcon::Pr => "line/pr.svg",
            AppIcon::PrDraft => "line/pr-draft.svg",
            AppIcon::Worktree => "line/worktree.svg",
        }
        .into()
    }
}

const DEVICES: &[(&str, &[u8])] = &[
    ("devices/mac-studio.svg", include_bytes!("../assets/devices/mac-studio.svg")),
    ("devices/mac-mini.svg", include_bytes!("../assets/devices/mac-mini.svg")),
];

marks!("agy", "claude", "codex", "cursor", "grok", "local", "muse", "openai", "opencode", "pi", "winfer");

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = MARKS.iter().chain(SOLID).chain(LINE).chain(DEVICES).find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = crate::icons::load(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut out: Vec<SharedString> = MARKS.iter().chain(SOLID).chain(LINE).chain(DEVICES).filter(|(p, _)| p.starts_with(path)).map(|(p, _)| SharedString::from(*p)).collect();
        out.extend(crate::icons::list(path));
        out.extend(gpui_kit::assets::AllAssets.list(path)?);
        Ok(out)
    }
}
