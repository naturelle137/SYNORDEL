//! What widgets can see and do while they lay out, paint and handle events.

use crate::element::{Element, Focus, Limits, Size};
use crate::input::{Button, Cursor, KeyEvent, Modifiers, Surface};
use crate::motion::Motion;
use crate::node::{Node, NodeId, reconcile};
use crate::scene::{Draw, Picture, Scene};
use crate::textcache::TextCache;
use crate::theme::{Fonts, TextRole, Theme, Tone};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use synordel_gfx::text::{LayoutOptions, Span};
use synordel_gfx::{
    Chamfer, Color, Icon, Path, PathData, Point, Rect, Stroke, TextLayout, TextStyle,
};
use synordel_i18n::Locale;

/// Something the platform has to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Title(String),
    Cursor(Cursor),
    Copy(String),
    /// Answer with [`crate::Ui::pasted`].
    Paste(NodeId),
    Close,
}

/// State of the interface that does not depend on the message type.
pub struct Core {
    pub(crate) theme: Theme,
    pub(crate) fonts: Fonts,
    pub(crate) text: TextCache,
    pub(crate) surface: Surface,
    pub(crate) now: Duration,
    /// Nanoseconds since 1970 UTC.
    pub(crate) wall: i64,
    pub(crate) modifiers: Modifiers,
    /// Nodes below the pointer, innermost first.
    pub(crate) hover: Vec<NodeId>,
    /// Receives all pointer events until the button is released.
    pub(crate) capture: Option<NodeId>,
    pub(crate) focus: Option<NodeId>,
    /// The focus was moved by keyboard, so the ring shows.
    pub(crate) focus_visible: bool,
    pub(crate) focus_request: Option<NodeId>,
    /// Ring of the focused node found while painting.
    pub(crate) ring: Option<(Rect, Rect, Focus)>,
    /// Nodes that receive `Event::Tick` with the next frame.
    pub(crate) ticking: Vec<NodeId>,
    /// Paint again as soon as possible: something moves.
    pub(crate) moving: bool,
    pub(crate) wake: Option<Duration>,
    pub(crate) cursor: Cursor,
    pub(crate) requests: Vec<Request>,
    pub(crate) repaint: bool,
    pub(crate) next_id: u64,
}

impl Core {
    pub(crate) fn new_id(&mut self) -> NodeId {
        self.next_id += 1;
        NodeId(self.next_id)
    }

    fn wake_at(&mut self, time: Duration) {
        self.wake = Some(self.wake.map_or(time, |w| w.min(time)));
    }

    fn layout_text(
        &mut self,
        text: &str,
        style: &TextStyle,
        spans: &[Span],
        options: &LayoutOptions,
    ) -> Rc<TextLayout> {
        self.text
            .get(&self.fonts.system, text, style, spans, options)
    }
}

pub(crate) fn faded(color: Color, opacity: u8) -> Color {
    if opacity == 255 {
        return color;
    }
    color.with_alpha(((color.a as u32 * opacity as u32 + 127) / 255) as u8)
}

macro_rules! common {
    () => {
        pub fn theme(&self) -> &Theme {
            &self.core.theme
        }

        pub fn locale(&self) -> Locale {
            self.core.surface.locale
        }

        /// Logical to device pixels.
        pub fn px(&self, logical: i32) -> i32 {
            self.core.theme.px(logical)
        }

        /// Time of this frame or event on the monotonic clock.
        pub fn now(&self) -> Duration {
            self.core.now
        }

        /// Nanoseconds since 1970 UTC.
        pub fn wall_time(&self) -> i64 {
            self.core.wall
        }

        /// Shaped text, remembered between frames.
        pub fn text(
            &mut self,
            text: &str,
            style: &TextStyle,
            options: &LayoutOptions,
        ) -> Rc<TextLayout> {
            self.core.layout_text(text, style, &[], options)
        }

        pub fn rich_text(
            &mut self,
            text: &str,
            style: &TextStyle,
            spans: &[Span],
            options: &LayoutOptions,
        ) -> Rc<TextLayout> {
            self.core.layout_text(text, style, spans, options)
        }
    };
}

pub struct UpdateCx<'a> {
    pub(crate) core: &'a mut Core,
    pub(crate) node: NodeId,
}

impl UpdateCx<'_> {
    common!();

    /// Starts a transition of this widget.
    pub fn animate(&mut self, motion: &mut Motion, to: f32) {
        motion.go(to, self.core.now, self.core.theme.motion);
    }

    /// Takes the focus with the next frame.
    pub fn request_focus(&mut self) {
        self.core.focus_request = Some(self.node);
    }
}

pub struct LayoutCx<'a> {
    pub(crate) core: &'a mut Core,
    pub(crate) measuring: bool,
    pub(crate) baseline: Option<i32>,
}

impl LayoutCx<'_> {
    common!();

    /// Only the size is wanted: the layout may be asked again with other
    /// limits, so nothing may be stored that belongs to this one.
    pub fn is_measuring(&self) -> bool {
        self.measuring
    }

    /// Size of a child within `limits`, remembered per child.
    pub fn measure<M: 'static>(&mut self, child: &mut Node<M>, limits: Limits) -> Size {
        child.measure(limits, self.core)
    }

    /// Lays a child out with its corner at `x`, `y`.
    pub fn place<M: 'static>(
        &mut self,
        child: &mut Node<M>,
        limits: Limits,
        x: i32,
        y: i32,
    ) -> Size {
        if self.measuring {
            child.measure(limits, self.core)
        } else {
            child.place(limits, x, y, self.core)
        }
    }

    /// Moves a child that was placed before.
    pub fn move_to<M: 'static>(&mut self, child: &mut Node<M>, x: i32, y: i32) {
        if !self.measuring {
            (child.rect.x, child.rect.y) = (x, y);
        }
    }

    /// Replaces the children by the ones `elements` describe and keeps the
    /// state of those that stay: for lists that build only visible rows.
    pub fn set_children<M: 'static>(
        &mut self,
        children: &mut Vec<Node<M>>,
        elements: Vec<Element<M>>,
    ) {
        if !self.measuring {
            reconcile(children, elements, self.core);
        }
    }

    /// Line on which text stands, for rows aligned by baseline.
    pub fn set_baseline(&mut self, baseline: Option<i32>) {
        self.baseline = baseline;
    }
}

pub struct PaintCx<'a> {
    pub(crate) core: &'a mut Core,
    pub(crate) scene: &'a mut Scene,
    pub(crate) origin: (i32, i32),
    pub(crate) clip: Rect,
    pub(crate) opacity: u8,
    pub(crate) node: NodeId,
    pub(crate) size: Size,
}

impl PaintCx<'_> {
    common!();

    pub fn color(&self, tone: Tone) -> Color {
        self.core.theme.color(tone)
    }

    pub fn style(&self, role: TextRole) -> TextStyle {
        self.core.theme.text(role)
    }

    /// Size of the content box.
    pub fn size(&self) -> Size {
        self.size
    }

    /// The content box, starting at 0, 0.
    pub fn area(&self) -> Rect {
        Rect::new(0, 0, self.size.w, self.size.h)
    }

    /// Part of the widget that can be seen.
    pub fn visible(&self) -> Rect {
        self.clip.translate(-self.origin.0, -self.origin.1)
    }

    pub fn is_hovered(&self) -> bool {
        self.core.hover.contains(&self.node) && self.core.capture.is_none_or(|id| id == self.node)
    }

    /// Pressed and the pointer is still on it.
    pub fn is_pressed(&self) -> bool {
        self.core.capture == Some(self.node) && self.core.hover.contains(&self.node)
    }

    /// Has the keyboard focus of a focused window.
    pub fn is_focused(&self) -> bool {
        self.core.focus == Some(self.node) && self.core.surface.focused
    }

    /// Focused by keyboard: show where the keys go.
    pub fn is_focus_visible(&self) -> bool {
        self.is_focused() && self.core.focus_visible
    }

    /// Current value of a transition; paints again while it moves.
    pub fn animated(&mut self, motion: &Motion) -> f32 {
        self.core.moving |= motion.is_moving(self.core.now);
        motion.value(self.core.now)
    }

    /// Paints again as soon as possible.
    pub fn request_frame(&mut self) {
        self.core.moving = true;
    }

    /// Paints again at `time`.
    pub fn wake_at(&mut self, time: Duration) {
        self.core.wake_at(time);
    }

    pub fn child<M: 'static>(&mut self, child: &Node<M>) {
        child.paint(self.core, self.scene, self.origin, self.clip, self.opacity);
    }

    pub fn children<M: 'static>(&mut self, children: &[Node<M>]) {
        for child in children {
            self.child(child);
        }
    }

    /// Paints with everything outside of `rect` cut off.
    pub fn clipped(&mut self, rect: Rect, paint: impl FnOnce(&mut Self)) {
        let clip = self.clip;
        self.clip = clip.intersect(&rect.translate(self.origin.0, self.origin.1));
        if !self.clip.is_empty() {
            paint(self);
        }
        self.clip = clip;
    }

    /// Paints everything with `opacity` from 0 to 1.
    pub fn faded(&mut self, opacity: f32, paint: impl FnOnce(&mut Self)) {
        let before = self.opacity;
        self.opacity = (before as f32 * opacity.clamp(0.0, 1.0) + 0.5) as u8;
        if self.opacity > 0 {
            paint(self);
        }
        self.opacity = before;
    }

    fn push(&mut self, draw: Draw) {
        self.scene.push(draw, &self.clip);
    }

    fn place(&self, rect: Rect) -> Rect {
        rect.translate(self.origin.0, self.origin.1)
    }

    fn shade(&self, color: Color) -> Color {
        faded(color, self.opacity)
    }

    pub fn fill(&mut self, rect: Rect, color: Color) {
        self.push(Draw::Fill(self.place(rect), self.shade(color)));
    }

    /// Chamfered area, optionally with a line of `width` pixels inside.
    pub fn shape(&mut self, rect: Rect, cut: Chamfer, fill: Color, line: Option<(Color, i32)>) {
        let (line, width) = line.unwrap_or((Color::TRANSPARENT, 0));
        self.push(Draw::Shape {
            rect: self.place(rect),
            cut,
            fill: self.shade(fill),
            line: self.shade(line),
            width,
        });
    }

    pub fn draw_text(&mut self, layout: &Rc<TextLayout>, x: i32, y: i32, color: Color) {
        let (x, y) = (x + self.origin.0, y + self.origin.1);
        self.push(Draw::Text(layout.clone(), x, y, self.shade(color)));
    }

    /// One line in the vertical middle of `rect`, cut with an ellipsis.
    pub fn label(
        &mut self,
        text: &str,
        role: TextRole,
        tone: Tone,
        rect: Rect,
        align: synordel_gfx::text::Align,
    ) {
        let style = self.style(role);
        self.label_styled(text, &style, tone, rect, align);
    }

    pub fn label_styled(
        &mut self,
        text: &str,
        style: &TextStyle,
        tone: Tone,
        rect: Rect,
        align: synordel_gfx::text::Align,
    ) {
        if rect.w <= 0 {
            return;
        }
        // Widths are rounded to pixels; a text that just fits stays whole.
        let options = LayoutOptions::label(rect.w as f32 + 0.1).align(align);
        let layout = self.text(text, style, &options);
        let y = rect.y + (rect.h - layout.height()) / 2;
        let color = self.color(tone);
        self.draw_text(&layout, rect.x, y, color);
    }

    pub fn icon(&mut self, icon: &Icon, x: i32, y: i32, size: i32, primary: Color, accent: Color) {
        let rect = self.place(Rect::new(x, y, size, size));
        self.push(Draw::Icon(
            *icon,
            rect,
            self.shade(primary),
            self.shade(accent),
        ));
    }

    pub fn picture(&mut self, picture: &Picture, to: Rect) {
        self.push(Draw::Picture(picture.clone(), self.place(to), self.opacity));
    }

    /// Line through `points`, or a filled area without a stroke.
    pub fn path(&mut self, path: &Path, stroke: Option<Stroke>, color: Color) {
        let mut placed = Path::new();
        let (x, y) = (self.origin.0 as f32, self.origin.1 as f32);
        placed.append(path, &synordel_gfx::Transform::translate(x, y));
        self.push(Draw::Path(Rc::new(placed), stroke, self.shade(color)));
    }

    pub fn polygon(&mut self, points: &[(f32, f32)], color: Color) {
        let mut path = Path::new();
        path.polygon(points);
        self.path(&path, None, color);
    }

    pub fn polyline(&mut self, points: &[(f32, f32)], width: f32, color: Color) {
        let Some((first, rest)) = points.split_first() else {
            return;
        };
        let mut path = Path::new();
        path.move_to(first.0, first.1);
        for p in rest {
            path.line_to(p.0, p.1);
        }
        self.path(&path, Some(Stroke::new(width)), color);
    }

    /// Raster of small squares over `rect`; `from` is the place of one.
    pub fn dots(&mut self, rect: Rect, from: (i32, i32), step: i32, size: i32, color: Color) {
        self.push(Draw::Dots {
            rect: self.place(rect),
            from: (from.0 + self.origin.0, from.1 + self.origin.1),
            step,
            size,
            color: self.shade(color),
        });
    }

    /// Square standing on its corner: the mark of selection and state.
    /// `radius` is half of its diagonal.
    pub fn diamond(&mut self, center: Point, radius: f32, color: Color) {
        let (x, y) = (center.x, center.y);
        self.polygon(
            &[
                (x, y - radius),
                (x + radius, y),
                (x, y + radius),
                (x - radius, y),
            ],
            color,
        );
    }

    /// Line of `width` pixels along the inside of such a square.
    pub fn diamond_line(&mut self, center: Point, radius: f32, width: f32, color: Color) {
        // Moved inwards by half of the width, measured along the diagonal.
        let r = radius - width * core::f32::consts::FRAC_1_SQRT_2;
        let (x, y) = (center.x, center.y);
        let mut path = Path::new();
        path.polygon(&[(x, y - r), (x + r, y), (x, y + r), (x - r, y)]);
        self.path(&path, Some(Stroke::new(width)), color);
    }

    /// Outline from the brand, for example [`synordel_gfx::brand::MARK`].
    pub fn outline(
        &mut self,
        outline: &'static PathData,
        x: i32,
        y: i32,
        height: i32,
        color: Color,
    ) {
        let (x, y) = (x + self.origin.0, y + self.origin.1);
        self.push(Draw::Outline(outline, x, y, height, self.shade(color)));
    }

    /// Focus line inside the edge of `rect`, for parts of a widget.
    pub fn focus_inside(&mut self, rect: Rect, cut: Chamfer) {
        let color = self.color(Tone::Accent);
        self.shape(rect, cut, Color::TRANSPARENT, Some((color, self.px(2))));
    }
}

/// An event as a widget sees it, relative to its content box.
#[derive(Clone, Copy, Debug)]
pub enum Event<'a> {
    Pointer(Pointer),
    /// Key went down or repeats. Goes to the focused widget first.
    Key(&'a KeyEvent),
    KeyUp(&'a KeyEvent),
    /// The pointer came or went.
    Hover(bool),
    /// The keyboard focus came or went.
    Focus(bool),
    /// Next frame after [`EventCx::tick`].
    Tick,
    /// Answer to [`EventCx::paste`].
    Paste(&'a str),
    /// Chosen in the context menu of a text.
    Edit(EditCommand),
}

/// Commands every text understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    pub action: PointerAction,
    pub x: i32,
    pub y: i32,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Move,
    /// Button and number of the click in a row.
    Down(Button, u32),
    Up(Button),
    /// Device pixels the content should move, right and down positive.
    Wheel(i32, i32),
}

impl Event<'_> {
    pub(crate) fn relative_to(&self, x: i32, y: i32) -> Self {
        match self {
            Self::Pointer(p) => Self::Pointer(Pointer {
                x: p.x - x,
                y: p.y - y,
                ..*p
            }),
            other => *other,
        }
    }
}

/// Where a popup opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Below `Rect`, or above if there is no room; at least as wide.
    Below(Rect),
    /// Right of `Rect`, or left.
    Beside(Rect),
    /// At a point.
    At(i32, i32),
}

pub(crate) struct PopupRequest<M> {
    pub content: Element<M>,
    pub placement: Placement,
    pub owner: NodeId,
}

/// Results of handling an event.
pub(crate) struct Outbox<M> {
    pub messages: Vec<M>,
    pub handler: Option<NodeId>,
    pub relayout: bool,
    pub open: Vec<PopupRequest<M>>,
    /// Number of popups to keep.
    pub close_popups: Option<usize>,
    /// Index of the popup that handles the event.
    pub level: Option<usize>,
    /// The toast around the widget has done its duty.
    pub dismissed: bool,
    /// For the widget that opened the menu.
    pub command: Option<EditCommand>,
}

impl<M> Default for Outbox<M> {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            handler: None,
            relayout: false,
            open: Vec::new(),
            close_popups: None,
            level: None,
            dismissed: false,
            command: None,
        }
    }
}

pub struct EventCx<'a, M> {
    pub(crate) core: &'a mut Core,
    pub(crate) out: &'a mut Outbox<M>,
    pub(crate) node: NodeId,
    /// Content box on the surface.
    pub(crate) rect: Rect,
}

impl<M: 'static> EventCx<'_, M> {
    common!();

    pub fn color(&self, tone: Tone) -> Color {
        self.core.theme.color(tone)
    }

    /// Size of the content box.
    pub fn size(&self) -> Size {
        Size {
            w: self.rect.w,
            h: self.rect.h,
        }
    }

    /// Content box on the surface, for things that open outside of it.
    pub fn bounds(&self) -> Rect {
        self.rect
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.rect.w && y < self.rect.h
    }

    pub fn modifiers(&self) -> Modifiers {
        self.core.modifiers
    }

    /// Sends a message to the application.
    pub fn emit(&mut self, message: M) {
        self.out.messages.push(message);
    }

    /// Stops the event here. After a pressed button the widget receives all
    /// pointer events until the release.
    pub fn handled(&mut self) {
        self.out.handler = Some(self.node);
        self.core.repaint = true;
    }

    pub fn repaint(&mut self) {
        self.core.repaint = true;
    }

    /// The size or the children of this widget change.
    pub fn relayout(&mut self) {
        self.out.relayout = true;
        self.core.repaint = true;
    }

    /// Moves a child, for example while scrolling.
    pub fn move_to(&mut self, child: &mut Node<M>, x: i32, y: i32) {
        (child.rect.x, child.rect.y) = (x, y);
        self.core.repaint = true;
    }

    pub fn request_focus(&mut self) {
        self.core.focus_request = Some(self.node);
    }

    /// Moves the focus to the first thing in `child` that takes it. False if
    /// there is none.
    pub fn focus_within(&mut self, child: &Node<M>) -> bool {
        let found = crate::ui::focusable(child, self.core).first().copied();
        if found.is_some() {
            self.core.focus_request = found;
            self.core.focus_visible = true;
            self.core.repaint = true;
        }
        found.is_some()
    }

    pub fn is_focused(&self) -> bool {
        self.core.focus == Some(self.node)
    }

    /// Starts a transition and paints until it ends.
    pub fn animate(&mut self, motion: &mut Motion, to: f32) {
        motion.go(to, self.core.now, self.core.theme.motion);
        self.core.repaint = true;
    }

    /// Sends [`Event::Tick`] with the next frame.
    pub fn tick(&mut self) {
        if !self.core.ticking.contains(&self.node) {
            self.core.ticking.push(self.node);
        }
        self.core.repaint = true;
    }

    /// Pointer shape until the pointer moves again.
    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.core.cursor = cursor;
    }

    pub fn copy(&mut self, text: impl Into<String>) {
        self.core.requests.push(Request::Copy(text.into()));
    }

    /// The text arrives as [`Event::Paste`].
    pub fn paste(&mut self) {
        self.core.requests.push(Request::Paste(self.node));
    }

    /// Opens `content` above everything, `placement` relative to the content
    /// box. It gets all keys until it closes; a click outside closes it.
    pub fn open_popup(&mut self, content: Element<M>, placement: Placement) {
        let (x, y) = (self.rect.x, self.rect.y);
        let placement = match placement {
            Placement::Below(r) => Placement::Below(r.translate(x, y)),
            Placement::Beside(r) => Placement::Beside(r.translate(x, y)),
            Placement::At(px, py) => Placement::At(px + x, py + y),
        };
        self.out.open.push(crate::context::PopupRequest {
            content,
            placement,
            owner: self.node,
        });
        self.core.repaint = true;
    }

    /// Closes all popups.
    pub fn close_popups(&mut self) {
        self.out.close_popups = Some(0);
        self.core.repaint = true;
    }

    /// Whether the button of the pointer went down on this widget.
    pub fn is_captured(&self) -> bool {
        self.core.capture == Some(self.node)
    }

    /// From inside a popup: closes the ones opened from it.
    pub(crate) fn close_children(&mut self) {
        if let Some(level) = self.out.level {
            self.out.close_popups = Some(level + 1);
            self.core.repaint = true;
        }
    }

    pub(crate) fn send_command(&mut self, command: EditCommand) {
        self.out.command = Some(command);
    }

    /// Whether this is in a popup opened from another one.
    pub(crate) fn is_submenu(&self) -> bool {
        self.out.level.is_some_and(|level| level > 0)
    }

    /// From inside a popup or toast: closes it.
    pub fn dismiss(&mut self) {
        self.out.close_popups = self.out.level.or(Some(usize::MAX));
        self.out.dismissed = true;
        self.core.repaint = true;
    }

    /// Closes the toast around this widget, if any.
    pub(crate) fn answer_toast(&mut self) {
        self.out.dismissed = true;
    }
}
