//! Title bars: icon, title, secondary text, buttons with 45° and 90° glyphs.

use alloc::string::String;

use synordel_gfx::text::LayoutOptions;
use synordel_gfx::{
    Canvas, Chamfer, Color, Icon, Image, Path, Rect, Stroke, TextLayout, Transform,
};
use synordel_ui::{TextRole, Theme, Tone};

use super::metrics::Metrics;
use super::surface::{Closing, Id, Window};
use super::{Desktop, texts::Texts};

/// Logical sizes.
const BUTTON: i32 = 36;
const GLYPH: i32 = 12;
const ICON: i32 = 16;
/// Room for the cut before the icon.
const LEFT: i32 = 14;
const GAP: i32 = 8;
/// A shorter piece of secondary text says nothing.
const SUBTITLE: i32 = 40;
/// Characters of a title that are looked at.
const LONGEST: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Minimize,
    Maximize,
    Close,
}

impl Button {
    /// From left to right.
    fn of(window: &Window) -> &'static [Button] {
        if window.dialog {
            &[Button::Close]
        } else {
            &[Button::Minimize, Button::Maximize, Button::Close]
        }
    }
}

/// Everything the picture of a title bar depends on.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    width: i32,
    title: String,
    subtitle: String,
    icon: Option<Icon>,
    dialog: bool,
    maximized: bool,
    silent: bool,
    active: bool,
    button: (Option<Button>, bool),
    dark: bool,
    scale: u32,
    language: synordel_i18n::Language,
}

/// Picture of a title bar, kept until something about it changes.
#[derive(Default)]
pub struct Bar {
    look: Option<Look>,
    pub image: Image,
}

/// A title as a single line of reasonable length.
pub fn one_line(text: &str) -> String {
    text.chars()
        .take(LONGEST)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

impl Desktop {
    pub(super) fn theme(&self) -> Theme {
        Theme {
            dark: self.dark,
            scale: self.metrics.scale,
            motion: self.motion,
            faces: self.fonts.faces,
        }
    }

    fn button_width(&self) -> i32 {
        self.metrics.px(BUTTON)
    }

    /// Button at a position in the title bar.
    pub(super) fn button_at(&self, window: &Window, x: i32, y: i32) -> Option<Button> {
        let content = self.metrics.content(window.frame, window.frame_maximized);
        if y >= content.y || y < window.frame.y {
            return None;
        }
        let from_right = content.right().checked_sub(1 + x).filter(|d| *d >= 0)?;
        let buttons = Button::of(window);
        let index = (from_right / self.button_width()) as usize;
        buttons.iter().rev().nth(index).copied()
    }

    /// Draws all title bars that are out of date and damages them.
    pub(super) fn refresh_bars(&mut self) {
        for id in self.order.clone() {
            if self.is_shown(id)
                && self.prepare_bar(id)
                && let Some(window) = self.surfaces[&id].window()
            {
                let frame = window.frame;
                self.add_damage(Rect::new(frame.x, frame.y, frame.w, self.metrics.bar));
            }
        }
    }

    /// Draws the title bar of a window again if it is out of date. True if it
    /// was.
    pub(super) fn prepare_bar(&mut self, id: Id) -> bool {
        let button = self.button_state(id);
        let active = self.active() == Some(id);
        let (metrics, theme) = (self.metrics, self.theme());
        let language = self.locale.language;
        let locale = self.locale;
        let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
            return false;
        };
        let look = Look {
            width: window.frame.w,
            title: window.title.clone(),
            subtitle: window.subtitle.clone(),
            icon: window.icon,
            dialog: window.dialog,
            maximized: window.frame_maximized,
            silent: window.closing == Closing::Silent,
            active,
            button,
            dark: theme.dark,
            scale: metrics.scale.percent(),
            language,
        };
        if window.bar.look.as_ref() == Some(&look) {
            return false;
        }
        let (width, height) = (window.frame.w.max(1) as u32, metrics.bar as u32);
        if (window.bar.image.width(), window.bar.image.height()) != (width, height) {
            window.bar.image = Image::new(width, height);
        } else {
            window.bar.image.pixels_mut().fill(0);
        }
        let buttons = Button::of(window);
        let mut canvas = window.bar.image.canvas();
        let warning = look.silent.then(|| Texts::new(locale).not_responding());
        draw(
            &mut canvas,
            &mut self.fonts.system,
            &theme,
            &metrics,
            &look,
            buttons,
            warning,
        );
        window.bar.look = Some(look);
        true
    }

    /// Colour of the line around a window.
    pub(super) fn line_color(&self, id: Id) -> Color {
        line_color(&self.theme(), self.active() == Some(id))
    }
}

fn line_color(theme: &Theme, active: bool) -> Color {
    theme.color(if active { Tone::Accent } else { Tone::Line })
}

fn draw(
    canvas: &mut Canvas<'_>,
    fonts: &mut synordel_gfx::FontSystem,
    theme: &Theme,
    metrics: &Metrics,
    look: &Look,
    buttons: &[Button],
    warning: Option<&str>,
) {
    let px = |logical: i32| metrics.px(logical);
    let (width, bar, line) = (look.width, metrics.bar, metrics.line);
    let outline = line_color(theme, look.active);
    let plane = theme.color(Tone::Plane);
    let whole = Rect::new(0, 0, width, bar);
    if look.maximized {
        canvas.fill_rect(whole, plane);
        canvas.hline(0, 0, width, line, outline);
    } else {
        // The bar is the upper part of the frame; its lower line is outside.
        let frame = Rect::new(0, 0, width, bar + metrics.cut);
        canvas.draw_chamfer(frame, Chamfer::window(metrics.cut), plane, outline, line);
    }
    let side = if look.maximized { 0 } else { line };
    let separator = theme.color(Tone::Line);
    canvas.hline(side, bar - line, width - 2 * side, line, separator);

    // Buttons
    let step = px(BUTTON);
    let mut right = width - side;
    for button in buttons.iter().rev() {
        let area = Rect::new(right - step, line, step, bar - 2 * line);
        draw_button(canvas, theme, metrics, look, *button, area);
        right -= step;
    }

    // Icon
    let (primary, secondary) = if look.active {
        (Tone::Text, Tone::TextSecondary)
    } else {
        (Tone::TextSecondary, Tone::TextDisabled)
    };
    let mut x = px(LEFT);
    let size = px(ICON);
    let y = (bar - size) / 2;
    let icon = if look.silent {
        Icon::named("warning").map(|icon| (icon, Tone::Warning, Tone::Warning))
    } else {
        let accent = if look.active {
            Tone::Accent
        } else {
            Tone::TextSecondary
        };
        look.icon.map(|icon| (icon, primary, accent))
    };
    if let Some((icon, primary, accent)) = icon
        && x + size < right
    {
        canvas.draw_icon(&icon, x, y, size, theme.color(primary), theme.color(accent));
        x += size + px(GAP);
    }

    // Texts on a common baseline
    let room = right - px(GAP) - x;
    if room <= 0 {
        return;
    }
    let gap = px(GAP);
    // A warning is more important than the title, which gives way for it.
    let warning = warning.map(|warning| {
        let style = theme.text(TextRole::Small);
        TextLayout::new(fonts, warning, &style, &LayoutOptions::label(room as f32))
    });
    let reserved = warning.as_ref().map_or(0, |warning| warning.width() + gap);
    let style = theme.text(TextRole::Label);
    let options = LayoutOptions::label((room - reserved).max(1) as f32);
    let title = TextLayout::new(fonts, &look.title, &style, &options);
    let y = (bar - title.height()) / 2;
    let baseline = y + title.first_baseline();
    title.draw(canvas, fonts, x, y, theme.color(primary));
    if title.width() > 0 {
        x += title.width() + gap;
    }
    let room = right - gap - x;
    let (text, tone) = match warning {
        Some(warning) => (warning, Tone::Warning),
        None if look.subtitle.is_empty() || room < px(SUBTITLE) => return,
        None => {
            let style = theme.text(TextRole::Small);
            let options = LayoutOptions::label(room as f32);
            let text = TextLayout::new(fonts, &look.subtitle, &style, &options);
            (text, secondary)
        }
    };
    let y = baseline - text.first_baseline();
    text.draw(canvas, fonts, x, y, theme.color(tone));
}

fn draw_button(
    canvas: &mut Canvas<'_>,
    theme: &Theme,
    metrics: &Metrics,
    look: &Look,
    button: Button,
    area: Rect,
) {
    let (over, pressed) = look.button;
    let over = over == Some(button);
    if over {
        let tone = if pressed {
            Tone::AccentPlane
        } else {
            Tone::Hover
        };
        canvas.fill_rect(area, theme.color(tone));
    }
    let color = theme.color(match (over, button) {
        (true, Button::Close) => Tone::Danger,
        (true, _) => Tone::Text,
        (false, _) if look.active => Tone::TextSecondary,
        (false, _) => Tone::TextDisabled,
    });
    let (size, line) = (metrics.px(GLYPH), metrics.line);
    let x = area.x + (area.w - size) / 2;
    let y = area.y + (area.h - size) / 2;
    let cut = size / 4;
    match button {
        Button::Minimize => {
            let below = y + (size * 3 + 3) / 4 - line;
            canvas.hline(x, below, size, line, color);
        }
        Button::Maximize if look.maximized => {
            // Two of the same shape, the front one at the lower left.
            let part = size - size / 4;
            let front = Rect::new(x, y + size - part, part, part);
            canvas.stroke_chamfer(front, Chamfer::window(cut), line, color);
            let back = x + size / 4;
            canvas.hline(back, y, size - size / 4, line, color);
            canvas.vline(x + size - line, y, part, line, color);
        }
        Button::Maximize => {
            let square = Rect::new(x, y, size, size);
            canvas.stroke_chamfer(square, Chamfer::window(cut), line, color);
        }
        Button::Close => {
            // Both diagonals run through the corners of pixels.
            let (x, y, size) = (x as f32, y as f32, size as f32);
            let mut path = Path::new();
            path.move_to(x + 0.5, y + 0.5)
                .line_to(x + size - 0.5, y + size - 0.5)
                .move_to(x + size - 0.5, y + 0.5)
                .line_to(x + 0.5, y + size - 0.5);
            let stroke = Stroke::new(line as f32 * 1.25);
            canvas.stroke_path(&path, &Transform::IDENTITY, &stroke, color);
        }
    }
}
