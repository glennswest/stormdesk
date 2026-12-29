//! Design tokens (THEME-001). Single source of truth: Slint, GTK and Qt outputs are generated from
//! these values, never written by hand.
//!
//! THEME-002: a light and a dark variant ([`LIGHT`], [`DARK`]), an accent chosen from eight
//! presets ([`AccentPreset`]) or any custom colour ([`Accent::Custom`], fitted by
//! [`fit_accent`]), and the WCAG 2.2 AA pairs every palette must meet ([`contrast_pairs`]).

use std::fmt::Write as _;
use std::str::FromStr;

mod background;
pub use background::Background;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(v: u32) -> Self {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// `self` mixed toward `other` by `num / den` (0 = `self`, 1 = `other`), per sRGB channel.
    pub fn mix(self, other: Rgb, num: u16, den: u16) -> Rgb {
        let d = u32::from(den.max(1));
        let n = u32::from(num).min(d);
        let ch = |a: u8, b: u8| ((u32::from(a) * (d - n) + u32::from(b) * n + d / 2) / d) as u8;
        Rgb(
            ch(self.0, other.0),
            ch(self.1, other.1),
            ch(self.2, other.2),
        )
    }

    /// WCAG 2.2 relative luminance.
    pub fn luminance(self) -> f64 {
        let ch = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(self.0) + 0.7152 * ch(self.1) + 0.0722 * ch(self.2)
    }

    /// WCAG 2.2 contrast ratio, 1.0–21.0.
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub surface: [Rgb; 4],
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub text_disabled: Rgb,
    pub accent: Rgb,
    pub accent_text: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub focus_ring: Rgb,
}

pub const LIGHT: Palette = Palette {
    surface: [
        Rgb::hex(0xf4f4f2),
        Rgb::hex(0xffffff),
        Rgb::hex(0xe9e9e6),
        Rgb::hex(0xd9d9d5),
    ],
    text_primary: Rgb::hex(0x1c1c1a),
    text_secondary: Rgb::hex(0x55554f),
    text_disabled: Rgb::hex(0x8f8f88),
    accent: Rgb::hex(0x2a6f62),
    accent_text: Rgb::hex(0xffffff),
    success: Rgb::hex(0x276b2b),
    warning: Rgb::hex(0x8a5a00),
    error: Rgb::hex(0xb3261e),
    focus_ring: Rgb::hex(0x2a6f62),
};

pub const DARK: Palette = Palette {
    surface: [
        Rgb::hex(0x1d1e21),
        Rgb::hex(0x25262a),
        Rgb::hex(0x2f3035),
        Rgb::hex(0x3a3c41),
    ],
    text_primary: Rgb::hex(0xeeeeea),
    text_secondary: Rgb::hex(0xb0b1ac),
    text_disabled: Rgb::hex(0x76776f),
    accent: Rgb::hex(0x5fbfa9),
    accent_text: Rgb::hex(0x101113),
    success: Rgb::hex(0x7cc882),
    warning: Rgb::hex(0xe0b24f),
    error: Rgb::hex(0xf2867d),
    focus_ring: Rgb::hex(0x5fbfa9),
};

/// High contrast, light (THEME-007): text has at least 7:1, and what is around things is as dark as text.
pub const HIGH_LIGHT: Palette = Palette {
    surface: [
        Rgb::hex(0xf0f0f0),
        Rgb::hex(0xffffff),
        Rgb::hex(0xe4e4e4),
        Rgb::hex(0xd0d0d0),
    ],
    text_primary: Rgb::hex(0x000000),
    text_secondary: Rgb::hex(0x2b2b2b),
    text_disabled: Rgb::hex(0x5e5e5e),
    accent: Rgb::hex(0x0b4238),
    accent_text: Rgb::hex(0xffffff),
    success: Rgb::hex(0x0a4a10),
    warning: Rgb::hex(0x5a3a00),
    error: Rgb::hex(0x8a0f0a),
    focus_ring: Rgb::hex(0x000000),
};

/// High contrast, dark (THEME-007).
pub const HIGH_DARK: Palette = Palette {
    surface: [
        Rgb::hex(0x000000),
        Rgb::hex(0x141414),
        Rgb::hex(0x262626),
        Rgb::hex(0x3a3a3a),
    ],
    text_primary: Rgb::hex(0xffffff),
    text_secondary: Rgb::hex(0xe0e0e0),
    text_disabled: Rgb::hex(0xa0a0a0),
    accent: Rgb::hex(0x8fe8d3),
    accent_text: Rgb::hex(0x000000),
    success: Rgb::hex(0x9be8a0),
    warning: Rgb::hex(0xffd166),
    error: Rgb::hex(0xffb0a8),
    focus_ring: Rgb::hex(0xffffff),
};

/// Light or dark variant (THEME-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Light,
    Dark,
}

impl Variant {
    pub const ALL: [Variant; 2] = [Variant::Light, Variant::Dark];

    /// The variant's palette with its default accent.
    pub const fn base(self) -> Palette {
        match self {
            Variant::Light => LIGHT,
            Variant::Dark => DARK,
        }
    }

    /// The variant's palette in high contrast (THEME-007), which has one accent.
    pub const fn high_contrast(self) -> Palette {
        match self {
            Variant::Light => HIGH_LIGHT,
            Variant::Dark => HIGH_DARK,
        }
    }
}

/// The eight accent presets (THEME-002). Each has its own value for the light and the dark
/// variant, chosen so every pair in [`contrast_pairs`] meets its minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentPreset {
    Teal,
    Blue,
    Indigo,
    Violet,
    Magenta,
    Red,
    Orange,
    Green,
}

impl AccentPreset {
    pub const ALL: [AccentPreset; 8] = [
        AccentPreset::Teal,
        AccentPreset::Blue,
        AccentPreset::Indigo,
        AccentPreset::Violet,
        AccentPreset::Magenta,
        AccentPreset::Red,
        AccentPreset::Orange,
        AccentPreset::Green,
    ];

    /// The default accent.
    pub const DEFAULT: AccentPreset = AccentPreset::Teal;

    pub const fn name(self) -> &'static str {
        match self {
            AccentPreset::Teal => "teal",
            AccentPreset::Blue => "blue",
            AccentPreset::Indigo => "indigo",
            AccentPreset::Violet => "violet",
            AccentPreset::Magenta => "magenta",
            AccentPreset::Red => "red",
            AccentPreset::Orange => "orange",
            AccentPreset::Green => "green",
        }
    }

    /// The accent colour in `variant`.
    pub const fn color(self, variant: Variant) -> Rgb {
        let (light, dark) = match self {
            AccentPreset::Teal => (0x2a6f62, 0x5fbfa9),
            AccentPreset::Blue => (0x2f5fb3, 0x7aa7f0),
            AccentPreset::Indigo => (0x4b4fb8, 0x9a9cf2),
            AccentPreset::Violet => (0x7445a8, 0xc09ae8),
            AccentPreset::Magenta => (0xa33a7a, 0xee8cc4),
            AccentPreset::Red => (0xb03a2e, 0xf28b80),
            AccentPreset::Orange => (0x9a4f00, 0xf0a050),
            AccentPreset::Green => (0x2b7035, 0x7fcf88),
        };
        match variant {
            Variant::Light => Rgb::hex(light),
            Variant::Dark => Rgb::hex(dark),
        }
    }
}

/// The user's accent choice: a preset, or any colour (THEME-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    Preset(AccentPreset),
    Custom(Rgb),
}

impl Default for Accent {
    fn default() -> Self {
        Accent::Preset(AccentPreset::DEFAULT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccentParseError {
    #[error("unknown accent {0:?}: expected a preset name or #rrggbb")]
    Unknown(String),
}

impl FromStr for Accent {
    type Err = AccentParseError;

    /// A preset name (`"teal"`) or a custom colour (`"#3a7bd5"`).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if let Some(p) = AccentPreset::ALL.into_iter().find(|p| p.name() == s) {
            return Ok(Accent::Preset(p));
        }
        let bad = || AccentParseError::Unknown(s.to_owned());
        let hex = s.strip_prefix('#').ok_or_else(bad)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let v = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
        Ok(Accent::Custom(Rgb::hex(v)))
    }
}

impl std::fmt::Display for Accent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Accent::Preset(p) => f.write_str(p.name()),
            Accent::Custom(c) => f.write_str(&c.to_hex()),
        }
    }
}

/// The palette for `variant` with `accent` applied. The focus ring follows the accent. A custom
/// accent is fitted to the variant by [`fit_accent`], so the result always meets
/// [`contrast_pairs`].
pub fn palette(variant: Variant, accent: Accent) -> Palette {
    let mut p = variant.base();
    let a = match accent {
        Accent::Preset(preset) => preset.color(variant),
        Accent::Custom(c) => fit_accent(variant, c),
    };
    p.accent = a;
    p.focus_ring = a;
    p
}

/// Adjust a custom accent to `variant`: unchanged when it already meets every accent pair of
/// [`contrast_pairs`], else mixed toward black (light variant) or white (dark variant) in the
/// smallest step that does. Black and white meet them, so this always ends.
pub fn fit_accent(variant: Variant, color: Rgb) -> Rgb {
    let target = match variant {
        Variant::Light => Rgb(0, 0, 0),
        Variant::Dark => Rgb(255, 255, 255),
    };
    let base = variant.base();
    for step in 0..=255u16 {
        let c = color.mix(target, step, 255);
        let mut p = base;
        p.accent = c;
        p.focus_ring = c;
        if contrast_failures(&p).is_empty() {
            return c;
        }
    }
    target
}

/// One text/background (or indicator/background) pair and the WCAG 2.2 AA minimum it must meet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContrastPair {
    pub what: &'static str,
    pub surface: usize,
    pub fg: Rgb,
    pub bg: Rgb,
    pub min: f64,
}

impl ContrastPair {
    pub fn ratio(&self) -> f64 {
        self.fg.contrast(self.bg)
    }
}

/// Every pair a palette is used in, with its minimum (THEME-002):
/// - primary and secondary text on surfaces 0–3: 4.5 (SC 1.4.3, normal text);
/// - accent, success, warning and error, used as text on surfaces 0–2: 4.5;
/// - accent-text on accent: 4.5;
/// - the focus ring on surfaces 0–3: 3 (SC 1.4.11, non-text contrast).
///
/// Surface 3 is the pressed/hovered control level and carries only primary and secondary text.
/// Disabled text is exempt (SC 1.4.3 excludes inactive components). `surface` is the surface
/// level, or `usize::MAX` for accent-text on accent.
pub fn contrast_pairs(p: &Palette) -> Vec<ContrastPair> {
    let mut v = Vec::new();
    for (i, bg) in p.surface.iter().copied().enumerate() {
        let mut add = |what, fg, min| {
            v.push(ContrastPair {
                what,
                surface: i,
                fg,
                bg,
                min,
            });
        };
        add("text-primary", p.text_primary, 4.5);
        add("text-secondary", p.text_secondary, 4.5);
        add("focus-ring", p.focus_ring, 3.0);
        if i < 3 {
            add("accent", p.accent, 4.5);
            add("success", p.success, 4.5);
            add("warning", p.warning, 4.5);
            add("error", p.error, 4.5);
        }
    }
    v.push(ContrastPair {
        what: "accent-text on accent",
        surface: usize::MAX,
        fg: p.accent_text,
        bg: p.accent,
        min: 4.5,
    });
    v
}

/// The pairs of [`contrast_pairs`] that miss their minimum.
pub fn contrast_failures(p: &Palette) -> Vec<ContrastPair> {
    contrast_pairs(p)
        .into_iter()
        .filter(|c| c.ratio() < c.min)
        .collect()
}

/// An elevation shadow (THEME-001): a black drop shadow `offset_y` px down, `blur` px wide, at
/// `alpha` opacity (0–255). Level 0 is flat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shadow {
    pub offset_y: u32,
    pub blur: u32,
    pub alpha: u8,
}

/// Elevation levels 0–3 on the light variant.
pub const ELEVATION_LIGHT: [Shadow; 4] = [
    Shadow {
        offset_y: 0,
        blur: 0,
        alpha: 0,
    },
    Shadow {
        offset_y: 1,
        blur: 3,
        alpha: 0x29,
    },
    Shadow {
        offset_y: 3,
        blur: 8,
        alpha: 0x2e,
    },
    Shadow {
        offset_y: 8,
        blur: 24,
        alpha: 0x38,
    },
];

/// Elevation levels 0–3 on the dark variant: darker, since dark surfaces show less of a shadow.
pub const ELEVATION_DARK: [Shadow; 4] = [
    Shadow {
        offset_y: 0,
        blur: 0,
        alpha: 0,
    },
    Shadow {
        offset_y: 1,
        blur: 3,
        alpha: 0x66,
    },
    Shadow {
        offset_y: 3,
        blur: 8,
        alpha: 0x73,
    },
    Shadow {
        offset_y: 8,
        blur: 24,
        alpha: 0x8c,
    },
];

impl Variant {
    /// The variant's shadow at elevation `level` (0–3; the highest for more).
    pub fn shadow(self, level: usize) -> Shadow {
        let levels = match self {
            Variant::Light => ELEVATION_LIGHT,
            Variant::Dark => ELEVATION_DARK,
        };
        levels[level.min(levels.len() - 1)]
    }
}

pub const SPACING: [u32; 7] = [2, 4, 8, 12, 16, 24, 32];
pub const RADII: [u32; 3] = [4, 6, 10];
pub const TYPE_SCALE: [u32; 5] = [11, 13, 15, 20, 28];
pub const MOTION_MS: [u32; 4] = [100, 150, 200, 250];
pub const PANEL_HEIGHT: u32 = 40;
/// One family, as Slint takes no list; without it the system's sans-serif shows.
pub const FONT_FAMILY: &str = "Noto Sans";

/// THEME-003: the widgets shell and settings use in place of a toolkit style, drawn only from
/// [`slint_tokens`]. They import `tokens.slint` from the same directory.
pub const SLINT_WIDGETS: &str = include_str!("../ui/widgets.slint");

/// A line of text to fill in, for `import { Field } from "field.slint";`.
pub const SLINT_FIELD: &str = include_str!("../ui/field.slint");

/// The About view: Slint's attribution and the licences of the software in stormdesk (ADR-0002).
pub const SLINT_ABOUT: &str = include_str!("../ui/about.slint");

/// The operating system's name and logo (THEME-010).
pub const SLINT_PRODUCT: &str = include_str!("../ui/product.slint");

/// A crate stormdesk links and the licence it is used under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThirdParty {
    pub name: &'static str,
    pub version: &'static str,
    pub licence: &'static str,
}

/// Every crate stormdesk links, by name (`cargo xtask licences`).
pub fn third_party() -> impl Iterator<Item = ThirdParty> {
    include_str!("../third-party.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut fields = l.split('\t');
            Some(ThirdParty {
                name: fields.next()?,
                version: fields.next()?,
                licence: fields.next()?,
            })
        })
}

/// Write `tokens.slint`, `widgets.slint`, `field.slint`, `product.slint` and `about.slint` into `dir`, for a build script
/// to put on Slint's include path.
pub fn write_slint_theme(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("tokens.slint"), slint_tokens())?;
    std::fs::write(dir.join("widgets.slint"), SLINT_WIDGETS)?;
    std::fs::write(dir.join("field.slint"), SLINT_FIELD)?;
    std::fs::write(dir.join("product.slint"), SLINT_PRODUCT)?;
    std::fs::write(dir.join("about.slint"), SLINT_ABOUT)
}

/// THEME-003: generate the Slint `Tokens` global. Shell and settings build scripts write this to
/// `OUT_DIR/tokens.slint` and import it; `.slint` files must not contain literal colours.
pub fn slint_tokens() -> String {
    let mut s =
        String::from("// Generated by stormdesk-theme. Do not edit.\nexport global Tokens {\n");
    s.push_str("    in-out property <bool> dark: false;\n");
    // THEME-012: every size of text, and what text has to fit in, follow it.
    s.push_str("    in-out property <float> text-scale: 1;\n");
    s.push_str("    out property <float> room: max(1, text-scale);\n");
    // THEME-013: the family the user chose, if any.
    s.push_str("    in-out property <string> font;\n");
    // THEME-007: high contrast has colours of its own.
    s.push_str("    in-out property <bool> contrast: false;\n");
    let (hl, hd) = (HIGH_LIGHT, HIGH_DARK);
    let mut color = |name: &str, of: &dyn Fn(&Palette) -> Rgb| {
        let _ = writeln!(
            s,
            "    out property <color> {name}: contrast ? (dark ? {} : {}) : dark ? {} : {};",
            of(&hd).to_hex(),
            of(&hl).to_hex(),
            of(&DARK).to_hex(),
            of(&LIGHT).to_hex()
        );
    };
    for i in 0..4 {
        color(&format!("surface-{i}"), &|p| p.surface[i]);
    }
    color("text-primary", &|p| p.text_primary);
    color("text-secondary", &|p| p.text_secondary);
    color("text-disabled", &|p| p.text_disabled);
    color("accent", &|p| p.accent);
    color("accent-text", &|p| p.accent_text);
    color("success", &|p| p.success);
    color("warning", &|p| p.warning);
    color("error", &|p| p.error);
    color("focus-ring", &|p| p.focus_ring);
    // What is around a button, a field or a menu.
    s.push_str("    out property <color> outline: contrast ? text-primary : surface-3;\n");
    for (i, v) in SPACING.iter().enumerate() {
        let _ = writeln!(s, "    out property <length> space-{i}: {v}px;");
    }
    for (i, v) in RADII.iter().enumerate() {
        let _ = writeln!(s, "    out property <length> radius-{i}: {v}px;");
    }
    for (i, v) in TYPE_SCALE.iter().enumerate() {
        let _ = writeln!(
            s,
            "    out property <length> font-{i}: round({v} * text-scale) * 1px;"
        );
    }
    for (i, v) in MOTION_MS.iter().enumerate() {
        let _ = writeln!(s, "    out property <duration> motion-{i}: {v}ms;");
    }
    for (i, (l, d)) in ELEVATION_LIGHT
        .iter()
        .zip(ELEVATION_DARK.iter())
        .enumerate()
    {
        let _ = writeln!(
            s,
            "    out property <length> shadow-offset-{i}: dark ? {}px : {}px;",
            d.offset_y, l.offset_y
        );
        let _ = writeln!(
            s,
            "    out property <length> shadow-blur-{i}: dark ? {}px : {}px;",
            d.blur, l.blur
        );
        let _ = writeln!(
            s,
            "    out property <color> shadow-color-{i}: dark ? #000000{:02x} : #000000{:02x};",
            d.alpha, l.alpha
        );
    }
    let _ = writeln!(
        s,
        "    out property <length> panel-height: round({PANEL_HEIGHT} * room) * 1px;"
    );
    let _ = writeln!(
        s,
        "    out property <string> font-family: font == \"\" ? \"{FONT_FAMILY}\" : font;"
    );
    s.push_str("}\n");
    s
}

/// THEME-004: the first line of every file written from the tokens for other toolkits. A writer
/// replaces only a file that is absent or starts with this line, never one the user wrote.
pub const EXPORT_MARKER: &str = "Written by stormdesk from its theme tokens; edits are replaced.";

/// THEME-004: GTK colour definitions for third-party apps, as a `gtk.css` for GTK 3 and 4: the
/// named colours of the newer style (`accent_bg_color`, `window_bg_color`, …) and of the older
/// one (`theme_bg_color`, `theme_selected_bg_color`, …), all from the palette.
pub fn gtk_colors(p: &Palette) -> String {
    let named = [
        ("accent_color", p.accent),
        ("accent_bg_color", p.accent),
        ("accent_fg_color", p.accent_text),
        ("window_bg_color", p.surface[0]),
        ("window_fg_color", p.text_primary),
        ("view_bg_color", p.surface[1]),
        ("view_fg_color", p.text_primary),
        ("headerbar_bg_color", p.surface[2]),
        ("headerbar_fg_color", p.text_primary),
        ("card_bg_color", p.surface[1]),
        ("card_fg_color", p.text_primary),
        ("popover_bg_color", p.surface[1]),
        ("popover_fg_color", p.text_primary),
        ("dialog_bg_color", p.surface[1]),
        ("dialog_fg_color", p.text_primary),
        ("error_color", p.error),
        ("warning_color", p.warning),
        ("success_color", p.success),
        ("theme_bg_color", p.surface[0]),
        ("theme_fg_color", p.text_primary),
        ("theme_base_color", p.surface[1]),
        ("theme_text_color", p.text_primary),
        ("theme_selected_bg_color", p.accent),
        ("theme_selected_fg_color", p.accent_text),
        ("insensitive_fg_color", p.text_disabled),
        ("borders", p.surface[3]),
    ];
    let mut s = format!("/* {EXPORT_MARKER} */\n");
    for (name, c) in named {
        s.push_str(&format!("@define-color {name} {};\n", c.to_hex()));
    }
    s
}

/// THEME-004: a Qt palette, as the `[ColorScheme]` file Qt platform themes load: for the active,
/// disabled and inactive groups, a colour per palette role in the order of Qt's `ColorRole`
/// enumeration (window text, button, light, midlight, dark, mid, text, bright text, button text,
/// base, window, shadow, highlight, highlighted text, link, visited link, alternate base, no role,
/// tooltip base, tooltip text, placeholder text, accent), each `#aarrggbb`.
pub fn qt_colors(p: &Palette) -> String {
    let roles = |text: Rgb, secondary: Rgb| {
        [
            text,                                 // window text
            p.surface[2],                         // button
            p.surface[1],                         // light
            p.surface[1].mix(p.surface[2], 1, 2), // midlight
            p.surface[3],                         // dark
            p.surface[3].mix(p.surface[2], 1, 2), // mid
            text,                                 // text
            p.accent_text,                        // bright text
            text,                                 // button text
            p.surface[1],                         // base
            p.surface[0],                         // window
            Rgb(0, 0, 0),                         // shadow
            p.accent,                             // highlight
            p.accent_text,                        // highlighted text
            p.accent,                             // link
            p.accent.mix(p.text_secondary, 1, 2), // visited link
            p.surface[0],                         // alternate base
            p.surface[0],                         // no role
            p.surface[1],                         // tooltip base
            text,                                 // tooltip text
            secondary,                            // placeholder text
            p.accent,                             // accent
        ]
        .map(|c| format!("#ff{}", &c.to_hex()[1..]))
        .join(", ")
    };
    let active = roles(p.text_primary, p.text_secondary);
    let disabled = roles(p.text_disabled, p.text_disabled);
    format!(
        "# {EXPORT_MARKER}\n[ColorScheme]\nactive_colors={active}\n\
         disabled_colors={disabled}\ninactive_colors={active}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_meets(name: &str, p: &Palette) {
        let mut msg = String::new();
        for c in contrast_failures(p) {
            let (what, surface, ratio, min) = (c.what, c.surface, c.ratio(), c.min);
            msg.push_str(&format!(
                "; {what} on surface-{surface}: {ratio:.2} < {min}"
            ));
        }
        assert!(msg.is_empty(), "{name}{msg}");
    }

    /// THEME-002: both variants, as shipped, meet WCAG 2.2 AA on every pair.
    #[test]
    fn theme_002_contrast() {
        assert_meets("light", &LIGHT);
        assert_meets("dark", &DARK);
        // The variants' own accents are the default preset's.
        for v in Variant::ALL {
            assert_eq!(palette(v, Accent::default()).accent, v.base().accent);
        }
    }

    /// THEME-007: all text in high contrast has 7:1 (WCAG 2.2 AAA) on what it is on.
    #[test]
    fn theme_007_contrast() {
        for v in Variant::ALL {
            for c in contrast_pairs(&v.high_contrast()) {
                let (what, on, ratio) = (c.what, c.surface, c.ratio());
                assert!(ratio >= 7.0, "{v:?}: {what} on surface-{on}: {ratio:.2}");
            }
        }
    }

    /// THEME-002: every one of the eight presets, in both variants, meets every pair unchanged.
    #[test]
    fn theme_002_presets_contrast() {
        assert_eq!(AccentPreset::ALL.len(), 8);
        for preset in AccentPreset::ALL {
            for v in Variant::ALL {
                let p = palette(v, Accent::Preset(preset));
                assert_eq!(p.accent, preset.color(v));
                assert_eq!(p.focus_ring, p.accent);
                assert_meets(&format!("{v:?} {}", preset.name()), &p);
                // A preset is already fitted: fitting leaves it as it is.
                assert_eq!(fit_accent(v, preset.color(v)), preset.color(v));
            }
        }
    }

    /// THEME-002: the presets are eight distinct colours in each variant.
    #[test]
    fn theme_002_presets_distinct() {
        for v in Variant::ALL {
            for (i, a) in AccentPreset::ALL.iter().enumerate() {
                for b in &AccentPreset::ALL[i + 1..] {
                    assert_ne!(a.color(v), b.color(v), "{v:?} {a:?} = {b:?}");
                    assert_ne!(a.name(), b.name());
                }
            }
        }
    }

    /// THEME-002: any custom accent, after fitting, meets every pair in both variants. Sweeps the
    /// RGB cube in steps of 17 (16^3 colours, black and white included).
    #[test]
    fn theme_002_custom_contrast() {
        for r in (0..=255u8).step_by(17) {
            for g in (0..=255u8).step_by(17) {
                for b in (0..=255u8).step_by(17) {
                    for v in Variant::ALL {
                        let p = palette(v, Accent::Custom(Rgb(r, g, b)));
                        assert_meets(&format!("{v:?} custom {}", Rgb(r, g, b).to_hex()), &p);
                    }
                }
            }
        }
    }

    /// A custom accent that already meets the pairs is used as chosen; one that does not is
    /// darkened (light) or lightened (dark), keeping its hue's direction.
    #[test]
    fn theme_002_custom_fitting() {
        let ok = AccentPreset::Blue.color(Variant::Light);
        assert_eq!(fit_accent(Variant::Light, ok), ok);
        let pale = Rgb::hex(0xffd0d0);
        let fitted = fit_accent(Variant::Light, pale);
        assert!(fitted.luminance() < pale.luminance());
        assert!(fitted.0 > fitted.2, "still reddish: {}", fitted.to_hex());
        let deep = Rgb::hex(0x200060);
        let fitted = fit_accent(Variant::Dark, deep);
        assert!(fitted.luminance() > deep.luminance());
        assert!(fitted.2 > fitted.1, "still bluish: {}", fitted.to_hex());
    }

    #[test]
    fn accent_parse_and_display() {
        for preset in AccentPreset::ALL {
            let a: Accent = preset.name().parse().unwrap();
            assert_eq!(a, Accent::Preset(preset));
            assert_eq!(a.to_string(), preset.name());
        }
        let a: Accent = "#3A7bd5".parse().unwrap();
        assert_eq!(a, Accent::Custom(Rgb::hex(0x3a7bd5)));
        assert_eq!(a.to_string(), "#3a7bd5");
        for bad in ["", "tea", "#12345", "#1234567", "3a7bd5", "#3a7bdz"] {
            assert!(bad.parse::<Accent>().is_err(), "{bad:?} parsed");
        }
        assert_eq!(Accent::default(), Accent::Preset(AccentPreset::Teal));
    }

    #[test]
    fn mix_ends() {
        let a = Rgb::hex(0x204080);
        assert_eq!(a.mix(Rgb(255, 255, 255), 0, 255), a);
        assert_eq!(a.mix(Rgb(255, 255, 255), 255, 255), Rgb(255, 255, 255));
        assert_eq!(
            Rgb(0, 0, 0).mix(Rgb(255, 255, 255), 1, 2),
            Rgb(128, 128, 128)
        );
    }

    /// THEME-001: the token set is complete, in the spec's values.
    #[test]
    fn theme_001_tokens() {
        assert_eq!(SPACING, [2, 4, 8, 12, 16, 24, 32]);
        assert_eq!(RADII, [4, 6, 10]);
        assert_eq!(TYPE_SCALE, [11, 13, 15, 20, 28]);
        assert_eq!(MOTION_MS, [100, 150, 200, 250]);
        for e in [ELEVATION_LIGHT, ELEVATION_DARK] {
            assert_eq!((e[0].offset_y, e[0].blur, e[0].alpha), (0, 0, 0));
            for w in e.windows(2) {
                assert!(w[1].offset_y > w[0].offset_y && w[1].blur > w[0].blur);
                assert!(w[1].alpha > w[0].alpha);
            }
        }
    }

    #[test]
    fn slint_tokens_has_no_gaps() {
        let s = slint_tokens();
        assert!(!FONT_FAMILY.contains(','), "Slint takes one family");
        for name in [
            "surface-0",
            "surface-3",
            "text-primary",
            "text-secondary",
            "text-disabled",
            "accent",
            "accent-text",
            "success",
            "warning",
            "error",
            "focus-ring",
            "space-6",
            "radius-2",
            "font-4",
            "motion-3",
            "shadow-offset-3",
            "shadow-blur-3",
            "shadow-color-3",
        ] {
            assert!(s.contains(&format!(" {name}:")), "missing {name}");
        }
        assert!(s.contains("shadow-color-1: dark ? #00000066 : #00000029;"));
        assert!(s.ends_with("}\n"));
    }

    #[test]
    fn theme_004_exports_follow_the_palette() {
        for v in Variant::ALL {
            let p = v.base();
            let gtk = gtk_colors(&p);
            assert!(
                gtk.lines()
                    .next()
                    .is_some_and(|l| l.contains(EXPORT_MARKER))
            );
            assert!(gtk.contains(&format!(
                "@define-color window_bg_color {};",
                p.surface[0].to_hex()
            )));
            assert!(gtk.contains(&format!(
                "@define-color theme_selected_bg_color {};",
                p.accent.to_hex()
            )));
            let qt = qt_colors(&p);
            assert!(qt.lines().next().is_some_and(|l| l.contains(EXPORT_MARKER)));
            for group in ["active_colors=", "disabled_colors=", "inactive_colors="] {
                let line = qt.lines().find(|l| l.starts_with(group)).unwrap();
                let colours: Vec<&str> = line[group.len()..].split(", ").collect();
                assert_eq!(colours.len(), 22, "{group}");
                assert!(colours.iter().all(|c| c.len() == 9 && c.starts_with("#ff")));
                // Window is role 10, highlight role 12.
                assert_eq!(colours[10], format!("#ff{}", &p.surface[0].to_hex()[1..]));
                assert_eq!(colours[12], format!("#ff{}", &p.accent.to_hex()[1..]));
            }
        }
    }
}
