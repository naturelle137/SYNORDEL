//! Two areas with a movable border.

use crate::context::PointerAction;
use crate::element::{Children, Element, Focus, Limits, Size, Widget};
use crate::input::{Button, Cursor, Key};
use crate::theme::Tone;
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::vec;
use synordel_gfx::Rect;

pub struct Split<M> {
    first: Element<M>,
    second: Element<M>,
    area: SplitArea<M>,
}

struct SplitArea<M> {
    vertical: bool,
    /// Logical size of the area that keeps its size.
    initial: i32,
    least: (i32, i32),
    /// The second area keeps its size when the window grows, not the first.
    end: bool,
    on_resize: Option<Box<dyn Fn(i32) -> M>>,
}

/// Two areas next to each other; the first is `.initial(…)` wide until the
/// user moves the border. A double click on the border resets it.
pub fn split<M: 'static>(first: impl Into<Element<M>>, second: impl Into<Element<M>>) -> Split<M> {
    Split {
        first: first.into(),
        second: second.into(),
        area: SplitArea {
            vertical: false,
            initial: 240,
            least: (120, 160),
            end: false,
            on_resize: None,
        },
    }
}

impl<M> Split<M> {
    /// Areas below each other.
    pub fn vertical(mut self) -> Self {
        self.area.vertical = true;
        self
    }

    /// Size of the first area at the start.
    pub fn initial(mut self, size: i32) -> Self {
        self.area.initial = size;
        self
    }

    /// Size of the second area at the start; it keeps it when the window
    /// changes.
    pub fn initial_end(mut self, size: i32) -> Self {
        (self.area.initial, self.area.end) = (size, true);
        self
    }

    /// Smallest sizes of both areas.
    pub fn least(mut self, first: i32, second: i32) -> Self {
        self.area.least = (first, second);
        self
    }

    /// Reports the size after the border was moved, to remember it.
    pub fn on_resize(mut self, message: impl Fn(i32) -> M + 'static) -> Self {
        self.area.on_resize = Some(Box::new(message));
        self
    }
}

impl<M: 'static> From<Split<M>> for Element<M> {
    fn from(split: Split<M>) -> Self {
        Element::with_children(split.area, vec![split.first, split.second])
    }
}

#[derive(Default)]
pub struct SplitState {
    /// Logical size chosen by the user.
    size: Option<i32>,
    border: Rect,
    reach: i32,
    dragging: Option<i32>,
    hovered: bool,
}

impl<M: 'static> SplitArea<M> {
    fn resize(&self, state: &mut SplitState, first: i32, cx: &mut EventCx<'_, M>) {
        let all = if self.vertical {
            cx.size().h
        } else {
            cx.size().w
        };
        let line = cx.theme().scale.hairline();
        let size = if self.end { all - first - line } else { first };
        let (least, other) = if self.end {
            (self.least.1, self.least.0)
        } else {
            self.least
        };
        let most = cx.theme().scale.logical(all - line) - other;
        let size = cx.theme().scale.logical(size).min(most).max(least);
        if state.size != Some(size) {
            state.size = Some(size);
            cx.relayout();
        }
    }

    fn report(&self, state: &SplitState, cx: &mut EventCx<'_, M>) {
        if let (Some(on_resize), Some(size)) = (&self.on_resize, state.size) {
            cx.emit(on_resize(size));
        }
    }
}

impl<M: 'static> Widget<M> for SplitArea<M> {
    type State = SplitState;

    fn update(&self, old: &Self, state: &mut SplitState, _: &mut UpdateCx<'_>) -> bool {
        if self.initial != old.initial {
            state.size = None;
        }
        (self.vertical, self.initial, self.least, self.end)
            != (old.vertical, old.initial, old.least, old.end)
    }

    fn layout(
        &self,
        state: &mut SplitState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let size = limits.fit(
            limits.full_width(cx.px(480)),
            limits.full_height(cx.px(240)),
        );
        let all = if self.vertical { size.h } else { size.w };
        let line = cx.theme().scale.hairline();
        let wanted = cx.px(state.size.unwrap_or(self.initial));
        let first = if self.end {
            all - line - wanted
        } else {
            wanted
        };
        let least = (cx.px(self.least.0), cx.px(self.least.1));
        // If there is no room for both, the first gives way.
        let first = first.max(least.0).min(all - line - least.1).max(0);
        let rest = (all - first - line).max(0);
        let (a, b) = if self.vertical {
            (
                Limits::exactly(size.w, first),
                Limits::exactly(size.w, rest),
            )
        } else {
            (
                Limits::exactly(first, size.h),
                Limits::exactly(rest, size.h),
            )
        };
        cx.place(&mut children[0], a, 0, 0);
        let second = first + line;
        if self.vertical {
            cx.place(&mut children[1], b, 0, second);
        } else {
            cx.place(&mut children[1], b, second, 0);
        }
        if !cx.is_measuring() {
            state.reach = cx.px(4);
            state.border = if self.vertical {
                Rect::new(0, first, size.w, line)
            } else {
                Rect::new(first, 0, line, size.h)
            };
        }
        size
    }

    fn paint(&self, state: &SplitState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.clipped(cx.area(), |cx| {
            for child in children {
                cx.clipped(child.rect, |cx| cx.child(child));
            }
        });
        let active = state.dragging.is_some() || state.hovered || cx.is_focus_visible();
        cx.fill(state.border, cx.color(Tone::Line));
        if active {
            let width = cx.px(2);
            let r = state.border;
            let mark = if self.vertical {
                Rect::new(r.x, r.y - (width - r.h) / 2, r.w, width)
            } else {
                Rect::new(r.x - (width - r.w) / 2, r.y, width, r.h)
            };
            cx.fill(mark, cx.color(Tone::Accent));
        }
    }

    fn event(
        &self,
        state: &mut SplitState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        match event {
            Event::Hover(false) => {
                state.hovered = false;
                cx.repaint();
            }
            Event::Pointer(p) => {
                let at = if self.vertical { p.y } else { p.x };
                let over = self.claims_pointer(state, p.x, p.y);
                let start = if self.vertical {
                    state.border.y
                } else {
                    state.border.x
                };
                match p.action {
                    PointerAction::Move => {
                        if let Some(grab) = state.dragging {
                            self.resize(state, at - grab, cx);
                        }
                        if over || state.dragging.is_some() {
                            cx.set_cursor(if self.vertical {
                                Cursor::ResizeVertical
                            } else {
                                Cursor::ResizeHorizontal
                            });
                        }
                        if over != state.hovered {
                            state.hovered = over;
                            cx.repaint();
                        }
                    }
                    PointerAction::Down(Button::Left, clicks) if over => {
                        if clicks == 2 {
                            state.size = None;
                            cx.relayout();
                        } else {
                            state.dragging = Some(at - start);
                        }
                        cx.handled();
                    }
                    PointerAction::Up(_) if state.dragging.take().is_some() => {
                        self.report(state, cx);
                        cx.repaint();
                    }
                    _ => {}
                }
            }
            Event::Key(key) if cx.is_focused() => {
                let start = if self.vertical {
                    state.border.y
                } else {
                    state.border.x
                };
                let step = cx.px(16);
                let to = match (key.key(), self.vertical) {
                    (Key::Left, false) | (Key::Up, true) => start - step,
                    (Key::Right, false) | (Key::Down, true) => start + step,
                    _ => return,
                };
                self.resize(state, to, cx);
                self.report(state, cx);
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        false
    }

    fn claims_pointer(&self, state: &SplitState, x: i32, y: i32) -> bool {
        let r = state.border;
        if self.vertical {
            (y - r.y).abs() <= state.reach
        } else {
            (x - r.x).abs() <= state.reach
        }
    }

    fn focus(&self, _: &SplitState) -> Focus {
        Focus::Own
    }
}
