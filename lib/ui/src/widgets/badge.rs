//! Small marks for states and counts.

use crate::element::{Children, Limits, Size, Widget};
use crate::theme::{TextRole, Tone};
use crate::{LayoutCx, PaintCx, UpdateCx};
use alloc::string::String;
use synordel_gfx::text::{Align, Features, LayoutOptions};
use synordel_gfx::{Chamfer, Icon, Point, Rect, TextStyle};

pub struct Badge {
    label: String,
    tone: Tone,
    icon: Option<Icon>,
    plain: bool,
}

/// State in a word, with a coloured mark in front: `badge("läuft")
/// .tone(Tone::Success)`.
pub fn badge(label: impl Into<String>) -> Badge {
    Badge {
        label: label.into(),
        tone: Tone::TextSecondary,
        icon: None,
        plain: false,
    }
}

impl Badge {
    pub fn tone(self, tone: Tone) -> Self {
        Self { tone, ..self }
    }

    /// Icon instead of the square mark.
    pub fn icon(self, name: &str) -> Self {
        Self {
            icon: Icon::named(name),
            ..self
        }
    }

    /// Without a mark, for counts and key names.
    pub fn plain(self) -> Self {
        Self {
            plain: true,
            ..self
        }
    }

    fn style(&self, theme: &crate::Theme) -> TextStyle {
        theme.text(TextRole::SmallLabel).features(Features::TABULAR)
    }

    /// Padding at the start and space for the mark.
    fn mark(&self) -> (i32, i32) {
        match (self.plain, self.icon) {
            (true, _) => (6, 0),
            (_, Some(_)) => (6, 12 + 5),
            _ => (7, 8 + 6),
        }
    }
}

super::leaf!(Badge);

impl<M: 'static> Widget<M> for Badge {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        self.label != old.label || self.mark() != old.mark()
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let style = self.style(cx.theme());
        let text = cx.text(&self.label, &style, &LayoutOptions::label(1e6));
        let height = cx.px(20);
        let (padding, mark) = self.mark();
        cx.set_baseline(Some((height - text.height()) / 2 + text.first_baseline()));
        let width = text.width() + 2 * cx.px(padding) + if mark > 0 { cx.px(mark) } else { 0 };
        limits.fit(width.max(height), height)
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let line = cx.theme().scale.hairline();
        let edge = (cx.color(Tone::Line), line);
        cx.shape(
            area,
            Chamfer::control(cx.px(4)),
            cx.color(Tone::Raised),
            Some(edge),
        );
        let color = cx.color(self.tone);
        let (padding, mark) = self.mark();
        let (padding, mark) = (cx.px(padding), if mark > 0 { cx.px(mark) } else { 0 });
        if let Some(icon) = self.icon.filter(|_| !self.plain) {
            let side = cx.px(12);
            cx.icon(&icon, padding, (area.h - side) / 2, side, color, color);
        } else if !self.plain {
            let radius = cx.px(4) as f32;
            let center = Point::new(padding as f32 + radius, area.h as f32 / 2.0);
            cx.diamond(center, radius, color);
        }
        let style = self.style(cx.theme());
        let text = Rect::from_edges(padding + mark, 0, area.w - padding, area.h);
        let align = if self.plain {
            Align::Center
        } else {
            Align::Start
        };
        cx.label_styled(&self.label, &style, Tone::Text, text, align);
    }

    fn shrinks(&self) -> bool {
        false
    }
}
