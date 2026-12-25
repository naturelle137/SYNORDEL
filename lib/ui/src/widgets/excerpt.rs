//! The beginning of a text as far as there is room, styled like in the editor
//! and cut between two lines, never through one.

use super::editor::{Mark, Sign, paint_sign, spans};
use crate::element::{Children, Limits, Role, Semantics, Size, Widget};
use crate::theme::{TextRole, Tone};
use crate::{LayoutCx, PaintCx};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use synordel_gfx::Rect;
use synordel_gfx::text::LayoutOptions;

pub struct Excerpt {
    text: Rc<str>,
    role: TextRole,
    tone: Tone,
    #[allow(clippy::type_complexity)]
    style: Option<Box<dyn Fn(&str) -> Vec<Mark>>>,
}

/// Shows `text`, one paragraph per line, in all the space offered.
pub fn excerpt(text: impl Into<Rc<str>>) -> Excerpt {
    Excerpt {
        text: text.into(),
        role: TextRole::Body,
        tone: Tone::Text,
        style: None,
    }
}

impl Excerpt {
    pub fn role(self, role: TextRole) -> Self {
        Self { role, ..self }
    }

    pub fn tone(self, tone: Tone) -> Self {
        Self { tone, ..self }
    }

    /// As [`super::EditorView::styled`].
    pub fn styled(mut self, style: impl Fn(&str) -> Vec<Mark> + 'static) -> Self {
        self.style = Some(Box::new(style));
        self
    }
}

super::leaf!(Excerpt);

impl<M: 'static> Widget<M> for Excerpt {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        _: &mut LayoutCx<'_>,
    ) -> Size {
        limits.fit(limits.full_width(0), limits.full_height(0))
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        if area.w <= 0 {
            return;
        }
        let base = cx.style(self.role);
        let options = LayoutOptions::paragraph(area.w as f32);
        let mut top = 0;
        // Only what fits is shaped.
        for paragraph in self.text.lines() {
            let style = self.style.as_ref();
            let marks = style.map(|style| style(paragraph)).unwrap_or_default();
            let marked = spans(cx.theme(), &base, marks.clone());
            let layout = cx.rich_text(paragraph, &base, &marked, &options);
            let fits = layout
                .lines()
                .iter()
                .map(|line| line.top + line.height)
                .take_while(|bottom| top + bottom <= area.h)
                .last()
                .unwrap_or(0);
            if fits > 0 {
                let part = Rect::new(area.x, area.y + top, area.w, fits);
                cx.clipped(part, |cx| {
                    let color = cx.color(self.tone);
                    cx.draw_text(&layout, part.x, part.y, color);
                    for mark in &marks {
                        let room = layout.selection(mark.range.clone()).first().copied();
                        let sign: Option<Sign> = mark.sign;
                        if let (Some(sign), Some(room)) = (sign, room) {
                            let room = room.translate(part.x, part.y);
                            paint_sign::<M>(sign, room, layout.height(), cx);
                        }
                    }
                });
            }
            top += layout.height();
            if fits < layout.height() {
                return;
            }
        }
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        let text: &str = &self.text;
        Some(Semantics::new(Role::Text, text))
    }
}
