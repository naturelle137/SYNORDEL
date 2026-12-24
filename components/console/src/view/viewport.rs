//! The part above the input. It stays at its end, where the newest result is,
//! until the user goes back.

use synordel_appkit::ui::gfx::{Chamfer, Rect};
use synordel_appkit::ui::*;

pub struct Viewport {
    /// Goes to the end when it changes.
    epoch: u64,
    /// Number of the last wish to scroll, and pages down.
    wish: (u64, i32),
}

pub fn viewport<M: 'static>(
    content: impl Into<Element<M>>,
    epoch: u64,
    wish: (u64, i32),
) -> Element<M> {
    Element::with_children(Viewport { epoch, wish }, alloc::vec![content.into()])
}

#[derive(Default)]
pub struct ViewportState {
    /// Pixels between the end of the content and the lower edge.
    behind: i32,
    /// Pages still to go, applied by the next layout.
    pages: i32,
    view: Size,
    content: i32,
    /// Distance of the pointer to the start of the bar while it is held.
    grabbed: Option<i32>,
}

/// Width of the bar and of the strip that takes the pointer.
const BAR: i32 = 4;
const STRIP: i32 = 12;
const LEAST: i32 = 24;

impl ViewportState {
    fn last(&self) -> i32 {
        (self.content - self.view.h).max(0)
    }

    fn top(&self) -> i32 {
        self.behind + self.view.h - self.content
    }

    /// Start and length of the bar.
    fn thumb(&self, least: i32) -> (i32, i32) {
        let (view, content) = (self.view.h as i64, self.content.max(1) as i64);
        let length = (view * view / content).clamp(least.min(self.view.h) as i64, view);
        let way = view - length;
        let share = self.last().max(1) as i64;
        let start = way - way * self.behind as i64 / share;
        (start as i32, length as i32)
    }

    fn go<M: 'static>(
        &mut self,
        behind: i32,
        children: &mut Children<M>,
        cx: &mut EventCx<'_, M>,
    ) -> bool {
        let behind = behind.clamp(0, self.last());
        if behind == self.behind {
            return false;
        }
        self.behind = behind;
        // Short content stands at the top.
        let top = self.top().min(0);
        cx.move_to(&mut children[0], 0, top);
        cx.repaint();
        true
    }
}

impl<M: 'static> Widget<M> for Viewport {
    type State = ViewportState;

    fn update(&self, old: &Self, state: &mut ViewportState, _: &mut UpdateCx<'_>) -> bool {
        if self.epoch != old.epoch {
            state.behind = 0;
        }
        if self.wish.0 != old.wish.0 {
            state.pages = self.wish.1;
        }
        true
    }

    fn layout(
        &self,
        state: &mut ViewportState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let inner = Limits {
            min_w: limits.min_w,
            max_w: limits.max_w,
            min_h: 0,
            max_h: UNBOUNDED,
        };
        let child = &mut children[0];
        let content = cx.measure(child, inner);
        let size = limits.fit(content.w, limits.full_height(content.h));
        if cx.is_measuring() {
            return size;
        }
        // Whoever reads further up stays there while more is added below.
        let grown = content.h - state.content;
        if state.behind > 0 && state.content > 0 {
            state.behind += grown;
        }
        (state.view, state.content) = (size, content.h);
        let pages = core::mem::take(&mut state.pages);
        state.behind = (state.behind - pages * size.h * 9 / 10).clamp(0, state.last());
        cx.place(child, inner, 0, 0);
        let top = state.top().min(0);
        cx.move_to(child, 0, top);
        size
    }

    fn paint(&self, state: &ViewportState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
        if state.last() > 0 {
            let (start, length) = state.thumb(cx.px(LEAST));
            let width = cx.px(BAR);
            let bar = Rect::new(state.view.w - width - cx.px(2), start, width, length);
            let tone = match state.grabbed {
                Some(_) => Tone::TextSecondary,
                None => Tone::LineStrong,
            };
            cx.shape(bar, Chamfer::control(width / 2), cx.color(tone), None);
        }
    }

    fn event(
        &self,
        state: &mut ViewportState,
        children: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let Event::Pointer(p) = event else {
            return;
        };
        let least = cx.px(LEAST);
        match p.action {
            PointerAction::Wheel(_, dy) => {
                if state.go(state.behind + dy, children, cx) {
                    cx.handled();
                }
            }
            PointerAction::Down(PointerButton::Left, _)
                if state.last() > 0 && p.x >= state.view.w - cx.px(STRIP) =>
            {
                let (start, length) = state.thumb(least);
                let on_bar = (start..start + length).contains(&p.y);
                state.grabbed = Some(if on_bar { p.y - start } else { length / 2 });
                cx.handled();
                cx.repaint();
            }
            PointerAction::Move => {
                if let Some(grabbed) = state.grabbed {
                    let (_, length) = state.thumb(least);
                    let way = (state.view.h - length).max(1) as i64;
                    let start = (p.y - grabbed).clamp(0, way as i32) as i64;
                    let behind = (way - start) * state.last() as i64 / way;
                    state.go(behind as i32, children, cx);
                }
            }
            PointerAction::Up(_) if state.grabbed.take().is_some() => cx.repaint(),
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn claims_pointer(&self, state: &ViewportState, x: i32, _: i32) -> bool {
        // Twice the bar at normal size; the scale is not known here.
        state.last() > 0 && x >= state.view.w - STRIP
    }

    fn clips(&self) -> bool {
        true
    }
}
