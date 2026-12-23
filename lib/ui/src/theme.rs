//! Design tokens: the only place with colours, sizes and fonts. The values
//! are those of `docs/design.md`.

use synordel_gfx::text::Features;
use synordel_gfx::{Color, FontId, FontSystem, Scale, TextStyle};

/// A colour by its meaning. Widgets never name values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Desktop, and the veil behind dialogs.
    Canvas,
    /// Bars and side areas.
    Plane,
    /// Content of a window.
    Surface,
    /// Cards, inputs, menus.
    Raised,
    Hover,
    Line,
    LineStrong,
    Text,
    TextSecondary,
    TextDisabled,
    /// Fills and marks without text on them.
    Accent,
    /// Fill of the primary action: carries small text, so it is one step
    /// deeper than `Accent` (4.5:1 against `OnAccent`).
    AccentFill,
    /// Small text and icons; on `AccentPlane` only icons.
    AccentText,
    /// Background of selected things.
    AccentPlane,
    /// Text and icons on `Accent` and `AccentFill`.
    OnAccent,
    Warning,
    Danger,
    Success,
    Transparent,
}

const TONES: usize = Tone::Transparent as usize + 1;

const fn palette(values: [u32; TONES - 1]) -> [Color; TONES] {
    let mut colors = [Color::TRANSPARENT; TONES];
    let mut i = 0;
    while i < values.len() {
        colors[i] = Color::rgb(values[i]);
        i += 1;
    }
    colors
}

const DARK: [Color; TONES] = palette([
    0x0B1118, 0x101820, 0x16202A, 0x1D2935, 0x253443, 0x2B3A49, 0x41546A, 0xF4F7FA, 0xA5B2C0,
    0x667482, 0x397FCB, 0x2E6DB5, 0x71ADF0, 0x1B3350, 0xF4F7FA, 0xE0A458, 0xE5746B, 0x6DBE95,
]);
const LIGHT: [Color; TONES] = palette([
    0xE4EAF0, 0xEDF2F6, 0xF4F7FA, 0xFFFFFF, 0xE3EBF3, 0xCBD6E0, 0xA5B2C0, 0x101820, 0x52606D,
    0x8794A1, 0x397FCB, 0x2E6DB5, 0x2E6DB5, 0xD6E6F7, 0xFFFFFF, 0x8F5A0A, 0xB3372E, 0x22704B,
]);

/// Text styles by their use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextRole {
    /// 13/18, the interface.
    #[default]
    Body,
    /// 13/18, weight 500: buttons, tabs, names.
    Label,
    /// 13/18, weight 600: headings of groups.
    Strong,
    /// 12/16, secondary information.
    Small,
    /// 12/16, weight 500: column headings, badges.
    SmallLabel,
    /// 15/22, longer texts.
    Reading,
    /// 15/22, weight 600: headings of dialogs and sections.
    Heading,
    /// Manrope 20/26: heading of a view.
    Title,
    /// 13/20, identifiers and console.
    Mono,
}

/// Fonts of the interface.
#[derive(Clone, Copy, Debug)]
pub struct Faces {
    pub regular: FontId,
    pub medium: FontId,
    pub semibold: FontId,
    pub title: FontId,
    pub mono: FontId,
}

/// Font system with the fonts of the interface.
pub struct Fonts {
    pub system: FontSystem,
    pub faces: Faces,
}

impl Fonts {
    /// Loads the interface fonts by their names in `brand/generated/fonts`,
    /// for example `inter-regular`, usually from the system bundle. `None` if
    /// one is missing or damaged.
    pub fn load(mut data: impl FnMut(&str) -> Option<&'static [u8]>) -> Option<Self> {
        let mut system = FontSystem::new();
        let mut add = |name| system.add(data(name)?).ok();
        let faces = Faces {
            regular: add("inter-regular")?,
            medium: add("inter-medium")?,
            semibold: add("inter-semibold")?,
            title: add("manrope-semibold")?,
            mono: add("jetbrainsmono-regular")?,
        };
        system.set_fallback(&[faces.regular, faces.mono]);
        Some(Self { system, faces })
    }
}

/// Everything the look depends on.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub scale: Scale,
    /// Setting `appearance.motion`.
    pub motion: bool,
    pub faces: Faces,
}

/// Sizes in logical pixels.
pub mod size {
    pub const CONTROL: i32 = 32;
    pub const ROW: i32 = 32;
    pub const BAR: i32 = 36;
    pub const ICON: i32 = 16;
    /// 45° cut of controls.
    pub const CUT: i32 = 5;
    /// 45° cut of windows, dialogs and panels.
    pub const WINDOW_CUT: i32 = 12;
}

impl Theme {
    pub fn color(&self, tone: Tone) -> Color {
        let palette = if self.dark { &DARK } else { &LIGHT };
        palette[tone as usize]
    }

    /// Logical to device pixels.
    pub fn px(&self, logical: i32) -> i32 {
        self.scale.px(logical)
    }

    pub fn text(&self, role: TextRole) -> TextStyle {
        let f = &self.faces;
        let (font, size, line) = match role {
            TextRole::Body => (f.regular, 13, 18),
            TextRole::Label => (f.medium, 13, 18),
            TextRole::Strong => (f.semibold, 13, 18),
            TextRole::Small => (f.regular, 12, 16),
            TextRole::SmallLabel => (f.medium, 12, 16),
            TextRole::Reading => (f.regular, 15, 22),
            TextRole::Heading => (f.semibold, 15, 22),
            TextRole::Title => (f.title, 20, 26),
            TextRole::Mono => (f.mono, 13, 20),
        };
        let style = TextStyle::new(font, self.scale.pxf(size as f32), self.px(line));
        if role == TextRole::Mono {
            style.features(Features::SLASHED_ZERO)
        } else {
            style
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color) -> f32 {
        let lane = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                libm::powf((v + 0.055) / 1.055, 2.4)
            }
        };
        0.2126 * lane(c.r) + 0.7152 * lane(c.g) + 0.0722 * lane(c.b)
    }

    fn contrast(a: Color, b: Color) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG: text 4.5:1, marks that carry meaning 3:1.
    #[test]
    fn contrast_is_sufficient() {
        for palette in [&DARK, &LIGHT] {
            let of = |a: Tone, b: Tone| contrast(palette[a as usize], palette[b as usize]);
            for plane in [Tone::Plane, Tone::Surface, Tone::Raised, Tone::AccentPlane] {
                for text in [Tone::Text, Tone::TextSecondary, Tone::AccentText] {
                    let ratio = of(text, plane);
                    // On selected things blue is only for icons.
                    let icon = text == Tone::AccentText && plane == Tone::AccentPlane;
                    let least = if icon { 3.0 } else { 4.5 };
                    assert!(ratio >= least, "{text:?} on {plane:?}: {ratio}");
                }
                assert!(of(Tone::Accent, plane) >= 3.0, "Accent on {plane:?}");
            }
            for state in [Tone::Warning, Tone::Danger, Tone::Success] {
                assert!(of(state, Tone::Surface) >= 4.5 && of(state, Tone::Raised) >= 4.5);
            }
            assert!(of(Tone::OnAccent, Tone::AccentFill) >= 4.5);
            assert!(of(Tone::OnAccent, Tone::Accent) >= 3.0);
        }
    }
}
