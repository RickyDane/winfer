//! Color themes, the Tauri app's definitions exported to JSON (`winfer-core/assets/themes.json`).

use gpui_kit::{Hsla, Rgba, rgba};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ui {
    pub app: String,
    pub panel: String,
    pub panel_raised: String,
    pub hover: String,
    pub active: String,
    pub border: String,
    pub border_strong: String,
    pub fg: String,
    pub fg_muted: String,
    pub fg_subtle: String,
    pub accent: String,
    pub on_accent: String,
    pub success: String,
    pub warning: String,
    pub danger: String,
    pub claude: String,
}

#[derive(Clone, Deserialize)]
pub struct ThemeDef {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub pair: String,
    pub ui: Ui,
    pub ansi: [String; 16],
}

pub static THEMES: LazyLock<Vec<ThemeDef>> =
    LazyLock::new(|| serde_json::from_str(winfer_core::theme::JSON).expect("themes.json"));

pub fn theme_by_id(id: &str) -> &'static ThemeDef {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

// ── Design tokens (UI polish v2, `mockups/ui-polish/v2.src.html` `:root`) ─────────────────────────
// Colours live in `Colors` (per theme); sizes below are theme-independent. Prefer these over ad-hoc
// `px(..)` literals: `.text_size(T_SM)`, `.rounded(R_MD)`, `.h(H_BTN)`, `.gap(SP_3)`.

pub use tokens::*;

#[allow(dead_code)]
mod tokens {
    use gpui_kit::{Pixels, px};

    /// Type scale: meta / labels / body / titles / page headings.
    pub const T_XS: Pixels = px(11.0);
    pub const T_SM: Pixels = px(12.0);
    pub const T_MD: Pixels = px(13.0);
    pub const T_LG: Pixels = px(15.0);
    pub const T_XL: Pixels = px(20.0);

    /// Corner radii: controls (buttons, chips, inputs) / rows, menus, cards / panels, popovers, dialogs.
    pub const R_SM: Pixels = px(6.0);
    pub const R_MD: Pixels = px(8.0);
    pub const R_LG: Pixels = px(12.0);

    /// Spacing scale (gaps and paddings) the mockup uses consistently.
    pub const SP_1: Pixels = px(2.0);
    pub const SP_2: Pixels = px(4.0);
    pub const SP_3: Pixels = px(6.0);
    pub const SP_4: Pixels = px(8.0);
    pub const SP_5: Pixels = px(10.0);
    pub const SP_6: Pixels = px(12.0);
    pub const SP_7: Pixels = px(14.0);

    /// Control heights.
    pub const H_BTN: Pixels = px(28.0);
    pub const H_BTN_SM: Pixels = px(24.0);
    /// Large button (dialogs' main action, big forms).
    pub const H_BTN_LG: Pixels = px(32.0);
    pub const H_CHIP: Pixels = px(26.0);
    /// Inputs, search fields, menu rows.
    pub const H_INPUT: Pixels = px(32.0);
    /// Sidebar navigation rows.
    pub const H_NAV: Pixels = px(34.0);
    /// Window title bar.
    pub const H_TITLEBAR: Pixels = px(40.0);
    /// Thread, pane and page headers.
    pub const H_HEADER: Pixels = px(44.0);

    /// Icon sizes: default / in buttons and rows / inline with small text.
    pub const ICON: Pixels = px(16.0);
    pub const ICON_SM: Pixels = px(14.0);
    pub const ICON_XS: Pixels = px(12.0);
}

#[allow(dead_code)]
/// Brand and effect colours that are not part of a theme, in one place.
pub mod brand {
    /// Provider marks (logos, model badges, agent tints).
    pub const CLAUDE: &str = "#d97757";
    pub const OPENAI: &str = "#10a37f";
    pub const GEMINI: &str = "#5b8def";
    pub const MINIMAX: &str = "#f2545b";
    pub const MUSE: &str = "#fb7185";
    pub const CURSOR: &str = "#a0a0ff";
    pub const OPENCODE: &str = "#f5b544";
    /// Its mark is black or white: a tint of its own, for charts.
    pub const GROK: &str = "#b794f6";
    pub const LOCAL: &str = "#7ee787";
    /// Ultracode / Nebula effect hues (glows, gradients, sparkles).
    pub const FX_VIOLET: &str = "#a855f7";
    pub const FX_INDIGO: &str = "#6366f1";
    pub const FX_PURPLE: &str = "#7c3aed";
    pub const FX_DEEP: &str = "#5b21b6";
    pub const FX_NIGHT: &str = "#2e1065";
    pub const FX_CYAN: &str = "#38bdf8";
    pub const FX_SKY: &str = "#7dd3fc";
    pub const FX_ORCHID: &str = "#e879f9";
    pub const FX_ROSE: &str = "#fb7185";
    pub const FX_PERIWINKLE: &str = "#818cf8";
    pub const FX_OCEAN: &str = "#0284c7";
    pub const FX_MAGENTA: &str = "#c026d3";
    pub const FX_MAUVE: &str = "#c084fc";
    /// Pale sparkle / star tints.
    pub const FX_STAR: &str = "#e0e7ff";
    pub const FX_SNOW: &str = "#f8fafc";
    pub const FX_ICE: &str = "#bae6fd";
    pub const FX_MIST: &str = "#e0f2fe";
    pub const FX_LILAC: &str = "#e9d5ff";

    /// An agent or provider's brand tint (`claude`, `codex`, `agy`, `opencode`, `cursor`, `pi`/`local`, `muse`, ...),
    /// None for ones without a colour of their own (winfer → accent, shell → fg: the caller's choice).
    pub fn tint(id: &str) -> Option<gpui_kit::Hsla> {
        let h = match id {
            "claude" => CLAUDE,
            "codex" | "openai" | "chatgpt" => OPENAI,
            "agy" | "gemini" | "antigravity" => GEMINI,
            "opencode" => OPENCODE,
            "cursor" => CURSOR,
            "pi" | "local" => LOCAL,
            "muse" => MUSE,
            "minimax" => MINIMAX,
            _ => return None,
        };
        Some(super::hex(h))
    }
}

pub fn hex(s: &str) -> Hsla {
    rgb_of(s).into()
}

/// Opaque sRGB linear blend of `over` on top of `base` (`amount` in `0.0..=1.0`), with `a = 1.0`.
/// Keeps floating surfaces opaque so GPUI drop shadows never bleed through their interior.
pub fn blend(base: Hsla, over: Hsla, amount: f32) -> Hsla {
    let t = amount.clamp(0.0, 1.0);
    // Exact at the ends: the RGB round trip would otherwise nudge the colour by a float ulp.
    if t == 0.0 {
        return Hsla { a: 1.0, ..base };
    }
    if t == 1.0 {
        return Hsla { a: 1.0, ..over };
    }
    let (a, b) = (Rgba::from(base), Rgba::from(over));
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: 1.0,
    }
    .into()
}

fn rgb_of(s: &str) -> Rgba {
    let h = s.trim_start_matches('#');
    let expanded: String = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.to_string() };
    let n = u32::from_str_radix(&expanded, 16).unwrap_or(0);
    if expanded.len() == 8 { rgba(n) } else { rgba((n << 8) | 0xff) }
}

/// `c` with its alpha scaled by `a`.
pub fn alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a: c.a * a, ..c }
}

/// A theme's colors, ready to paint. Mockup names: `app`/`panel`/`raised` as is, `border` = `--line`,
/// `border_strong` = `--line-2`, `success`/`warning`/`danger` = `--ok`/`--warn`/`--bad`.
#[derive(Clone, Copy)]
pub struct Colors {
    pub light: bool,
    /// Window background (sidebar, title bar).
    pub app: Hsla,
    /// Main content surface (thread, panes).
    pub panel: Hsla,
    /// Selected rows, cards, inputs on a panel.
    pub raised: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    /// Hairline dividers and quiet outlines (`--line`).
    pub border: Hsla,
    /// Control outlines, popover edges (`--line-2`).
    pub border_strong: Hsla,
    /// Subtle outer edge for cards, groups, inputs, buttons and floating surfaces.
    pub edge: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub subtle: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub claude: Hsla,
    /// Selected/running tint behind accent text or icons (`--accent-soft`).
    #[allow(dead_code)]
    pub accent_soft: Hsla,
    /// Keyboard focus ring around controls: a spread shadow in the accent.
    pub ring: Hsla,
    /// Primary button face ("Ink"): the foreground colour, white on dark and near-black on light.
    pub primary: Hsla,
    /// Text and icons on [`Self::primary`].
    pub on_primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_press: Hsla,
    /// Opaque popover / menu / palette / toast surface (`--float`).
    #[allow(dead_code)]
    pub float: Hsla,
    /// Idle status dot, empty meter track.
    #[allow(dead_code)]
    pub idle: Hsla,
    /// Near-black text on bright fills (warning buttons, hot CTAs, brand badges).
    pub ink: Hsla,
    /// Modal backdrop.
    pub scrim: Hsla,
    /// Drop shadow under floating surfaces.
    pub shadow: Hsla,
}

impl Colors {
    /// Soft tinted background for a status colour, like `--accent-soft` (pills: `c.soft(c.success)`).
    #[allow(dead_code)]
    pub fn soft(&self, color: Hsla) -> Hsla {
        alpha(color, if self.light { 0.12 } else { 0.13 })
    }
}

// ── Accent (Appearance → Accent) ─────────────────────────────────────────────────────────────────

/// The accent presets: id, label, and the shade on dark and on light themes. `mono` has no hue:
/// it takes the theme's foreground. `violet` is winfer's accent before the setting existed.
pub const ACCENTS: [(&str, &str, &str, &str); 6] = [
    ("blue", "Blue", "#4f8cff", "#2563eb"),
    ("teal", "Teal", "#2ec4b0", "#0d9488"),
    ("lime", "Lime", "#a3e635", "#65a30d"),
    ("magenta", "Magenta", "#e070d8", "#c026d3"),
    ("mono", "Mono", "", ""),
    ("violet", "Violet", "#8b7cff", "#4f5ff0"),
];

/// The user's accent (`AppState::accent`, `AppState::theme_accent`), applied by [`colors`].
static ACCENT: std::sync::RwLock<(String, bool)> = std::sync::RwLock::new((String::new(), true));

/// Makes [`colors`] use this accent choice. Cheap when nothing changed; call it before painting.
pub fn set_accent(accent: &str, theme_accent: bool) {
    let same = ACCENT.read().is_ok_and(|a| a.0 == accent && a.1 == theme_accent);
    if !same && let Ok(mut a) = ACCENT.write() {
        *a = (accent.to_string(), theme_accent);
    }
}

/// A custom accent written as `#rgb` or `#rrggbb`.
pub fn is_hex_colour(s: &str) -> bool {
    let h = s.strip_prefix('#').unwrap_or("");
    matches!(h.len(), 3 | 6) && h.chars().all(|c| c.is_ascii_hexdigit())
}

/// The accent a theme paints with: its own, or the user's pick (always on winfer's own themes,
/// on the others only when they don't keep their own).
fn accent_for(def: &ThemeDef, fg: Hsla, id: &str, theme_accent: bool) -> Hsla {
    let own = hex(&def.ui.accent);
    let winfer_theme = def.id == "dark" || def.id == "light";
    if id.is_empty() || (!winfer_theme && theme_accent) {
        return own;
    }
    let light = def.mode == "light";
    if is_hex_colour(id) {
        let c = hex(id);
        // A darker shade on light themes so text and icons on it stay readable.
        return if light { blend(c, Hsla { h: 0.0, s: 0.0, l: 0.0, a: 1.0 }, 0.2) } else { c };
    }
    match ACCENTS.iter().find(|a| a.0 == id) {
        Some(("mono", ..)) => fg,
        Some((_, _, dark, light_shade)) => hex(if light { light_shade } else { dark }),
        None => own,
    }
}

/// Relative luminance (sRGB, 0..1).
fn luminance(c: Hsla) -> f32 {
    let r = Rgba::from(c);
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(r.r) + 0.7152 * lin(r.g) + 0.0722 * lin(r.b)
}

/// A theme's colours, with the user's accent (see [`set_accent`]).
pub fn colors(id: &str) -> Colors {
    match ACCENT.read() {
        Ok(a) => colors_with(id, &a.0, a.1),
        Err(_) => colors_with(id, "", true),
    }
}

/// A theme's colours with this accent choice (`""` keeps the theme's own).
pub fn colors_with(id: &str, accent_pick: &str, theme_accent: bool) -> Colors {
    let def = theme_by_id(id);
    let u = &def.ui;
    let (border, border_strong) = (hex(&u.border), hex(&u.border_strong));
    let light = def.mode == "light";
    let fg = hex(&u.fg);
    let (panel, raised, subtle) = (hex(&u.panel), hex(&u.panel_raised), hex(&u.fg_subtle));
    let accent = accent_for(def, fg, accent_pick, theme_accent);
    let own_accent = accent == hex(&u.accent);
    let black = Hsla { h: 0.0, s: 0.0, l: 0.0, a: 1.0 };
    let white = Hsla { h: 0.0, s: 0.0, l: 1.0, a: 1.0 };
    // Text on accent fills: the theme's own choice, else dark on bright accents and white on the rest.
    let on_accent = if own_accent { hex(&u.on_accent) } else if luminance(accent) > 0.4 { Hsla { l: 0.07, ..black } } else { white };
    let app = hex(&u.app);
    Colors {
        light,
        app,
        panel,
        raised,
        hover: hex(&u.hover),
        active: hex(&u.active),
        border,
        border_strong,
        edge: blend(border, border_strong, 0.4),
        fg,
        muted: hex(&u.fg_muted),
        subtle,
        accent,
        on_accent,
        success: hex(&u.success),
        warning: hex(&u.warning),
        danger: hex(&u.danger),
        claude: hex(&u.claude),
        accent_soft: alpha(accent, if light { 0.12 } else { 0.13 }),
        ring: alpha(accent, if light { 0.28 } else { 0.34 }),
        primary: fg,
        on_primary: app,
        primary_hover: if light { blend(fg, white, 0.16) } else { white },
        primary_press: if light { black } else { blend(fg, panel, 0.18) },
        float: if light { raised } else { blend(panel, raised, 0.75) },
        idle: blend(panel, subtle, 0.6),
        ink: Hsla { l: 0.07, ..black },
        scrim: alpha(black, if light { 0.25 } else { 0.5 }),
        shadow: alpha(black, if light { 0.12 } else { 0.4 }),
    }
}

pub use winfer_core::theme::{Palette, palette, set_palette};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_derives_its_tokens() {
        assert_eq!(THEMES.len(), 17);
        for t in THEMES.iter() {
            let c = colors(&t.id);
            assert_eq!(c.light, t.mode == "light", "{}", t.id);
            assert_eq!(c.float.a, 1.0, "{}: popovers stay opaque", t.id);
            assert!(c.accent_soft.a > 0.0 && c.accent_soft.a < 0.2, "{}", t.id);
            assert!(c.ink.l < 0.1 && c.scrim.a < 1.0 && c.shadow.a < 1.0, "{}", t.id);
            assert!(c.primary == c.fg && c.on_primary == c.app, "{}: primary is ink", t.id);
        }
        assert!(brand::tint("claude").is_some() && brand::tint("winfer").is_none());
    }

    #[test]
    fn accent_setting_applies_to_winfer_themes_and_optionally_others() {
        assert_eq!(colors_with("dark", "blue", true).accent, hex("#4f8cff"));
        assert_eq!(colors_with("light", "blue", true).accent, hex("#2563eb"));
        assert_eq!(colors_with("nord", "blue", true).accent, hex(&theme_by_id("nord").ui.accent), "keeps its own");
        assert_eq!(colors_with("nord", "blue", false).accent, hex("#4f8cff"));
        assert_eq!(colors_with("dark", "mono", true).accent, colors_with("dark", "mono", true).fg);
        assert!(colors_with("dark", "mono", true).on_accent.l < 0.2, "dark text on a white accent");
        assert_eq!(colors_with("dark", "#ff7a59", true).accent, hex("#ff7a59"));
        assert!(colors_with("light", "#ff7a59", true).accent.l < hex("#ff7a59").l, "darker on light themes");
        assert_eq!(colors_with("dark", "nonsense", true).accent, hex("#8b7cff"), "unknown ids fall back to the theme");
        assert!(is_hex_colour("#abc") && is_hex_colour("#A0b1C2") && !is_hex_colour("abc") && !is_hex_colour("#12345"));
    }
}
