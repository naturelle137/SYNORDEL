//! Scrolling: the area for any content and the bar shared with lists.

use crate::context::PointerAction;
use crate::element::{Children, Element, Focus, Limits, Size, UNBOUNDED, Widget};
use crate::input::{Button, Key};
use crate::motion::Motion;
use crate::theme::Tone;
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::vec;
use core::time::Duration;
use synordel_gfx::{Chamfer, Rect};

/// Length of the visible part, of the whole and the distance scrolled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Extent {
    pub view: i64,
    pub content: i64,
    pub offset: i64,
}

impl Extent {
    pub fn last(&self) -> i64 {
        (self.content - self.view).max(0)
    }

    pub fn is_scrollable(&self) -> bool {
        self.content > self.view && self.view > 0
    }
}

/// Bar at the edge of an area: narrow, wider while the pointer is on it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Bar {
    hovered: bool,
    /// Where the thumb was grabbed.
    grabbed: Option<i32>,
}

/// Width of the strip that reacts to the pointer.
const STRIP: i32 = 12;

impl Bar {
    /// Start and length of the thumb on a track.
    fn thumb(extent: &Extent, track: i32, least: i32) -> (i32, i32) {
        let track = track as i64;
        let len = (track * extent.view / extent.content.max(1))
            .clamp(least as i64, track.max(least as i64));
        let start = (track - len) * extent.offset.clamp(0, extent.last()) / extent.last().max(1);
        (start as i32, len as i32)
    }

    fn strip(vertical: bool, area: Rect, width: i32) -> Rect {
        if vertical {
            Rect::new(area.right() - width, area.y, width, area.h)
        } else {
            Rect::new(area.x, area.bottom() - width, area.w, width)
        }
    }

    pub fn claims(vertical: bool, area: Rect, extent: &Extent, width: i32, x: i32, y: i32) -> bool {
        extent.is_scrollable() && Self::strip(vertical, area, width).contains(x, y)
    }

    pub fn width(px: impl Fn(i32) -> i32) -> i32 {
        px(STRIP)
    }

    pub fn paint(&self, vertical: bool, area: Rect, extent: &Extent, cx: &mut PaintCx<'_>) {
        if !extent.is_scrollable() {
            return;
        }
        let active = self.hovered || self.grabbed.is_some();
        let (gap, width) = (cx.px(2), cx.px(if active { 8 } else { 4 }));
        let strip = Self::strip(vertical, area, width + gap);
        let track = if vertical { area.h } else { area.w } - 2 * gap;
        let (start, len) = Self::thumb(extent, track, cx.px(24));
        let rect = if vertical {
            Rect::new(strip.x, area.y + gap + start, width, len)
        } else {
            Rect::new(area.x + gap + start, strip.y, len, width)
        };
        let tone = if active {
            Tone::TextDisabled
        } else {
            Tone::LineStrong
        };
        cx.shape(rect, Chamfer::control(width / 2), cx.color(tone), None);
    }

    /// Returns the offset the pointer asks for.
    pub fn event<M: 'static>(
        &mut self,
        vertical: bool,
        area: Rect,
        extent: &Extent,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) -> Option<i64> {
        if let Event::Hover(false) = event {
            self.hovered = false;
            return None;
        }
        let Event::Pointer(p) = event else {
            return None;
        };
        let strip = Self::strip(vertical, area, cx.px(STRIP));
        let gap = cx.px(2);
        let track = if vertical { area.h } else { area.w } - 2 * gap;
        let at = if vertical { p.y - area.y } else { p.x - area.x } - gap;
        let (start, len) = Self::thumb(extent, track, cx.px(24));
        let over = extent.is_scrollable() && strip.contains(p.x, p.y);
        match p.action {
            PointerAction::Move => {
                if over != self.hovered {
                    self.hovered = over;
                    cx.repaint();
                }
                let grab = self.grabbed?;
                let free = (track - len).max(1) as i64;
                Some(((at - grab) as i64 * extent.last() / free).clamp(0, extent.last()))
            }
            PointerAction::Down(Button::Left, _) if over => {
                cx.handled();
                if at >= start && at < start + len {
                    self.grabbed = Some(at - start);
                    return None;
                }
                // Beside the thumb: one page towards the pointer.
                let page = extent.view * 9 / 10;
                let to = extent.offset + if at < start { -page } else { page };
                Some(to.clamp(0, extent.last()))
            }
            PointerAction::Up(_) => {
                if self.grabbed.take().is_some() {
                    cx.repaint();
                }
                None
            }
            _ => None,
        }
    }

    pub fn is_grabbed(&self) -> bool {
        self.grabbed.is_some()
    }
}

/// Distance on one axis that glides to its target.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Glide {
    target: i64,
    /// Way still to go. Only this part moves, so that offsets of millions of
    /// pixels stay exact.
    rest: Motion,
}

impl Glide {
    pub fn target(&self) -> i64 {
        self.target
    }

    pub fn value(&self, now: Duration) -> i64 {
        self.target + libm::roundf(self.rest.value(now)) as i64
    }

    pub fn jump(&mut self, to: i64) {
        *self = Self {
            target: to,
            rest: Motion::at(0.0),
        };
    }

    pub fn go(&mut self, to: i64, now: Duration, motion: bool) {
        let mut rest = Motion::at((self.value(now) - to) as f32);
        rest.go(0.0, now, motion);
        *self = Self { target: to, rest };
    }

    pub fn is_moving(&self, now: Duration) -> bool {
        self.rest.is_moving(now)
    }

    /// Keeps the target inside after the content became shorter.
    pub fn limit(&mut self, last: i64) {
        if self.target() > last {
            self.jump(last);
        }
    }
}

/// Offset of an axis so that `from..to` is visible in `view`.
pub(crate) fn offset_showing(offset: i64, view: i64, from: i64, to: i64) -> i64 {
    if to - from > view || from < offset {
        from
    } else if to > offset + view {
        to - view
    } else {
        offset
    }
}

pub struct Scroll<M> {
    content: Element<M>,
    horizontal: bool,
}

/// Area that scrolls its content vertically when it is higher.
pub fn scroll<M: 'static>(content: impl Into<Element<M>>) -> Scroll<M> {
    Scroll {
        content: content.into(),
        horizontal: false,
    }
}

impl<M> Scroll<M> {
    /// Scrolls in both directions; the content keeps its natural width.
    pub fn both(self) -> Self {
        Self {
            horizontal: true,
            ..self
        }
    }
}

impl<M: 'static> From<Scroll<M>> for Element<M> {
    fn from(scroll: Scroll<M>) -> Self {
        let area = ScrollArea {
            horizontal: scroll.horizontal,
        };
        Element::with_children(area, vec![scroll.content])
    }
}

#[derive(PartialEq)]
struct ScrollArea {
    horizontal: bool,
}

#[derive(Default)]
struct ScrollState {
    x: Glide,
    y: Glide,
    view: Size,
    content: Size,
    bars: (Bar, Bar),
    strip: i32,
    /// Nothing inside can take the focus, so the area does.
    focusable: bool,
}

impl ScrollState {
    fn extents(&self, now: Duration) -> (Extent, Extent) {
        (
            Extent {
                view: self.view.w as i64,
                content: self.content.w as i64,
                offset: self.x.value(now),
            },
            Extent {
                view: self.view.h as i64,
                content: self.content.h as i64,
                offset: self.y.value(now),
            },
        )
    }

    fn area(&self) -> Rect {
        Rect::new(0, 0, self.view.w, self.view.h)
    }

    /// Glides to an offset. Returns whether that is another one than before.
    fn go<M: 'static>(
        &mut self,
        x: i64,
        y: i64,
        smooth: bool,
        children: &mut Children<M>,
        cx: &mut EventCx<'_, M>,
    ) -> bool {
        let (across, down) = self.extents(cx.now());
        let (x, y) = (x.clamp(0, across.last()), y.clamp(0, down.last()));
        if (x, y) == (self.x.target(), self.y.target()) {
            return false;
        }
        let motion = smooth && cx.theme().motion;
        self.x.go(x, cx.now(), motion);
        self.y.go(y, cx.now(), motion);
        self.follow(children, cx);
        true
    }

    /// Moves the content to where the glide is now.
    fn follow<M: 'static>(&mut self, children: &mut Children<M>, cx: &mut EventCx<'_, M>) {
        let now = cx.now();
        let (x, y) = (self.x.value(now), self.y.value(now));
        cx.move_to(&mut children[0], -(x as i32), -(y as i32));
        if self.x.is_moving(now) || self.y.is_moving(now) {
            cx.tick();
        }
    }
}

impl<M: 'static> Widget<M> for ScrollArea {
    type State = ScrollState;

    fn update(&self, old: &Self, _: &mut ScrollState, _: &mut UpdateCx<'_>) -> bool {
        self != old
    }

    fn layout(
        &self,
        state: &mut ScrollState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let inner = Limits {
            max_w: if self.horizontal {
                UNBOUNDED
            } else {
                limits.max_w
            },
            max_h: UNBOUNDED,
            ..limits
        };
        let child = &mut children[0];
        let content = cx.measure(child, inner);
        let size = limits.fit(content.w, content.h);
        if cx.is_measuring() {
            return size;
        }
        cx.place(child, inner, 0, 0);
        (state.view, state.content) = (size, content);
        state.strip = Bar::width(|v| cx.px(v));
        let now = cx.now();
        let (across, down) = state.extents(now);
        state.x.limit(across.last());
        state.y.limit(down.last());
        let (x, y) = (state.x.value(now), state.y.value(now));
        cx.move_to(child, -(x as i32), -(y as i32));
        state.focusable =
            (across.is_scrollable() || down.is_scrollable()) && !child.contains_focusable();
        size
    }

    fn paint(&self, state: &ScrollState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
        let (across, down) = state.extents(cx.now());
        state.bars.1.paint(true, state.area(), &down, cx);
        state.bars.0.paint(false, state.area(), &across, cx);
    }

    fn event(
        &self,
        state: &mut ScrollState,
        children: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let (across, down) = state.extents(cx.now());
        let area = state.area();
        if let Some(y) = state.bars.1.event(true, area, &down, event, cx) {
            let smooth = !state.bars.1.is_grabbed();
            state.go(state.x.target(), y, smooth, children, cx);
            return;
        }
        if let Some(x) = state.bars.0.event(false, area, &across, event, cx) {
            let smooth = !state.bars.0.is_grabbed();
            state.go(x, state.y.target(), smooth, children, cx);
            return;
        }
        let (x, y) = (state.x.target(), state.y.target());
        match event {
            Event::Tick => state.follow(children, cx),
            Event::Pointer(p) => {
                if let PointerAction::Wheel(dx, dy) = p.action
                    // At the end the area around takes over.
                    && state.go(x - dx as i64, y - dy as i64, true, children, cx)
                {
                    cx.handled();
                }
            }
            Event::Key(key) if !key.modifiers.control && !key.modifiers.alt => {
                let (line, page) = (cx.px(40) as i64, down.view * 9 / 10);
                let to = match key.key() {
                    Key::Up => (x, y - line),
                    Key::Down => (x, y + line),
                    Key::Left if self.horizontal => (x - line, y),
                    Key::Right if self.horizontal => (x + line, y),
                    Key::PageUp => (x, y - page),
                    Key::PageDown | Key::Space => (x, y + page),
                    Key::Home => (x, 0),
                    Key::End => (x, down.last()),
                    _ => return,
                };
                if state.go(to.0, to.1, true, children, cx) {
                    cx.handled();
                }
            }
            _ => {}
        }
    }

    fn reveal(
        &self,
        state: &mut ScrollState,
        children: &mut Children<M>,
        rect: Rect,
        cx: &mut EventCx<'_, M>,
    ) -> Rect {
        let now = cx.now();
        // Where the content is now, and where it will be.
        let (x, y) = (state.x.value(now), state.y.value(now));
        let (left, top) = (rect.x as i64 + x, rect.y as i64 + y);
        let show = |target, view: i32, from: i64, len: i32| {
            offset_showing(target, view as i64, from, from + len as i64)
        };
        let to_x = show(state.x.target(), state.view.w, left, rect.w);
        let to_y = show(state.y.target(), state.view.h, top, rect.h);
        state.go(to_x, to_y, true, children, cx);
        let (x, y) = (state.x.target(), state.y.target());
        Rect::new((left - x) as i32, (top - y) as i32, rect.w, rect.h)
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn claims_pointer(&self, state: &ScrollState, x: i32, y: i32) -> bool {
        let (across, down) = state.extents(Duration::MAX);
        Bar::claims(true, state.area(), &down, state.strip, x, y)
            || Bar::claims(false, state.area(), &across, state.strip, x, y)
    }

    fn clips(&self) -> bool {
        true
    }

    fn focus(&self, state: &ScrollState) -> Focus {
        if state.focusable {
            Focus::Inside
        } else {
            Focus::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_shows_place_and_share() {
        let extent = |offset| Extent {
            view: 100,
            content: 400,
            offset,
        };
        assert_eq!(Bar::thumb(&extent(0), 100, 10), (0, 25));
        assert_eq!(Bar::thumb(&extent(300), 100, 10), (75, 25));
        let long = Extent {
            view: 100,
            content: 10_000_000,
            offset: 9_999_900,
        };
        assert_eq!(Bar::thumb(&long, 100, 24), (76, 24));
    }

    #[test]
    fn shows_as_little_as_needed() {
        assert_eq!(offset_showing(50, 100, 60, 80), 50);
        assert_eq!(offset_showing(50, 100, 20, 40), 20);
        assert_eq!(offset_showing(50, 100, 140, 170), 70);
        assert_eq!(offset_showing(50, 100, 60, 400), 60);
    }
}
