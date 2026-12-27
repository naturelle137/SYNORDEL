//! The beginning of a text as far as there is room, styled like in the editor
//! and cut between two lines, never through one.

use super::editor::{BOX, Mark, Sign, paint_sign, spans};
use crate::context::PointerAction;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Cursor, Key};
use crate::theme::{TextRole, Tone};
use crate::{Event, EventCx, LayoutCx, PaintCx};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use synordel_gfx::text::LayoutOptions;
use synordel_gfx::{Chamfer, Color, Rect};

/// How far beside its box a press still means it, logical pixels. Above and
/// below it is the line and no more: the next box is that close.
const REACH: i32 = 6;

pub struct Excerpt<M = ()> {
    text: Rc<str>,
    role: TextRole,
    tone: Tone,
    #[allow(clippy::type_complexity)]
    style: Option<Box<dyn Fn(&str) -> Vec<Mark>>>,
    #[allow(clippy::type_complexity)]
    on_sign: Option<Box<dyn Fn(usize) -> M>>,
}

/// What a box of the last picture stands for and where it is.
#[derive(Default)]
pub struct ExcerptState {
    /// Every box that is shown.
    boxes: RefCell<Vec<Shown>>,
    /// The paragraph the keyboard is on.
    current: usize,
    /// Where a box was pressed last: the second press of a double click there
    /// is no other one, although what stood there is gone.
    pressed: Option<Rect>,
}

#[derive(Clone, Copy)]
struct Shown {
    paragraph: usize,
    /// Where a press means it, and the box itself.
    target: Rect,
    mark: Rect,
}

impl ExcerptState {
    /// The box the keyboard is on: that of its paragraph, else the next one
    /// before it.
    fn at(&self) -> Option<usize> {
        let boxes = self.boxes.borrow();
        let found = boxes.iter().rposition(|b| b.paragraph <= self.current);
        found.or_else(|| (!boxes.is_empty()).then_some(0))
    }
}

/// Shows `text`, one paragraph per line, in all the space offered.
pub fn excerpt<M>(text: impl Into<Rc<str>>) -> Excerpt<M> {
    Excerpt {
        text: text.into(),
        role: TextRole::Body,
        tone: Tone::Text,
        style: None,
        on_sign: None,
    }
}

impl<M> Excerpt<M> {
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

    /// A press on the box of a task, with the number of its paragraph, counted
    /// from 0. With the focus, Up and Down go from box to box and Space
    /// presses the one they are on. Only boxes that are shown can be pressed.
    pub fn on_sign(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.on_sign = Some(Box::new(message));
        self
    }
}

super::leaf!(Excerpt<M>);

impl<M: Clone + 'static> Widget<M> for Excerpt<M> {
    type State = ExcerptState;

    fn layout(
        &self,
        _: &mut ExcerptState,
        _: &mut Children<M>,
        limits: Limits,
        _: &mut LayoutCx<'_>,
    ) -> Size {
        limits.fit(limits.full_width(0), limits.full_height(0))
    }

    fn paint(&self, state: &ExcerptState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        state.boxes.borrow_mut().clear();
        if area.w <= 0 {
            return;
        }
        let base = cx.style(self.role);
        let options = LayoutOptions::paragraph(area.w as f32);
        let mut top = 0;
        // Only what fits is shaped.
        for (index, paragraph) in self.text.lines().enumerate() {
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
                            if matches!(sign, Sign::Box { .. }) && self.on_sign.is_some() {
                                // Coordinates of events are those of the
                                // content.
                                let line = layout.lines().first().map_or(room.h, |l| l.height);
                                let (x, y) = (room.x - area.x, part.y - area.y);
                                let side = cx.px(BOX);
                                let middle = room.y - area.y + (room.h - side) / 2;
                                state.boxes.borrow_mut().push(Shown {
                                    paragraph: index,
                                    target: Rect::new(
                                        x - cx.px(REACH),
                                        y,
                                        room.w + 2 * cx.px(REACH),
                                        line,
                                    ),
                                    mark: Rect::new(x, middle, side, side),
                                });
                            }
                        }
                    }
                });
            }
            top += layout.height();
            if fits < layout.height() {
                break;
            }
        }
        if cx.is_focus_visible()
            && let Some(at) = state.at()
        {
            let mark = state.boxes.borrow()[at].mark;
            let ring = mark.translate(area.x, area.y).inset(-cx.px(3));
            let color = (cx.color(Tone::Accent), cx.px(2));
            let cut = Chamfer::control(cx.px(3));
            cx.shape(ring, cut, Color::TRANSPARENT, Some(color));
        }
    }

    fn event(
        &self,
        state: &mut ExcerptState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let Some(on_sign) = &self.on_sign else { return };
        match event {
            Event::Pointer(p) => {
                let under = || {
                    let boxes = state.boxes.borrow();
                    let found = boxes.iter().find(|b| b.target.contains(p.x, p.y));
                    found.copied()
                };
                match p.action {
                    PointerAction::Down(Button::Left, clicks) => {
                        if clicks > 1 && state.pressed.is_some_and(|area| area.contains(p.x, p.y)) {
                            cx.handled();
                        } else if let Some(Shown {
                            paragraph, target, ..
                        }) = under()
                        {
                            state.pressed = Some(target);
                            state.current = paragraph;
                            cx.handled();
                            cx.emit(on_sign(paragraph));
                        } else {
                            state.pressed = None;
                        }
                    }
                    PointerAction::Move if under().is_some() => cx.set_cursor(Cursor::Hand),
                    _ => {}
                }
            }
            Event::Key(key) if !key.modifiers.control && !key.modifiers.alt => {
                let Some(at) = state.at() else { return };
                let boxes = state.boxes.borrow();
                let next = match key.key() {
                    Key::Up => boxes[at.saturating_sub(1)].paragraph,
                    Key::Down => boxes[(at + 1).min(boxes.len() - 1)].paragraph,
                    Key::Space => boxes[at].paragraph,
                    _ => return,
                };
                drop(boxes);
                state.current = next;
                cx.handled();
                cx.repaint();
                if key.key() == Key::Space && !key.repeat {
                    cx.emit(on_sign(next));
                }
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        self.on_sign.is_some()
    }

    fn focus(&self, state: &ExcerptState) -> Focus {
        // Nothing to press is nothing to stop at.
        match self.on_sign.is_some() && !state.boxes.borrow().is_empty() {
            true => Focus::Own,
            false => Focus::None,
        }
    }

    fn semantics(&self, _: &ExcerptState) -> Option<Semantics> {
        let text: &str = &self.text;
        Some(Semantics::new(Role::Text, text))
    }
}
