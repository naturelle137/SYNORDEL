//! The running interface of one surface: takes input, keeps the application
//! and its view in step, and paints what changed. It knows nothing about the
//! system; [`crate::run`] connects it to one.

use crate::app::{App, Cx};
use crate::context::{
    Core, Event, Outbox, Placement, Pointer, PointerAction, PopupRequest, Request,
};
use crate::element::{ContextMenu, Element, ElementExt, Focus, Limits, Semantics};
use crate::input::{
    Button, Cursor, Input, Key, KeyEvent, Modifiers, PointerEvent, PointerKind, Surface,
};
use crate::motion::Motion;
use crate::node::{Node, NodeId};
use crate::scene::{Draw, Scene};
use crate::task::{BoxFuture, Queue, Sender, Step, Task};
use crate::textcache::TextCache;
use crate::theme::{Fonts, Theme, Tone};
use crate::widgets::{menu, toast};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;
use synordel_gfx::{Canvas, Chamfer, Color, Rect, Region, Scale};

/// Current time on both clocks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Time {
    /// Since some fixed moment, never goes back.
    pub monotonic: Duration,
    /// Nanoseconds since 1970 UTC.
    pub wall: i64,
}

/// Time the pointer rests before a tooltip shows.
const TOOLTIP_DELAY: Duration = Duration::from_millis(500);
/// Shortest distance of frames while something moves.
const FRAME: Duration = Duration::from_millis(8);
/// Distance the content moves per notch of the wheel, logical pixels.
const NOTCH: i64 = 96;

struct Popup<M> {
    node: Node<M>,
    placement: Placement,
    /// Widget that opened it.
    owner: NodeId,
    appear: Motion,
}

struct ToastEntry<M> {
    node: Node<M>,
    appear: Motion,
    /// Remaining time, `None` while the pointer rests on it.
    until: Duration,
    left: Option<Duration>,
    /// Says that something was done.
    done: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    Root,
    Popup(usize),
    Toast(usize),
}

struct Timer<M> {
    at: Duration,
    key: Option<&'static str>,
    message: M,
}

struct Running<M> {
    key: Option<&'static str>,
    future: BoxFuture<Option<M>>,
}

/// What a buffer still lacks; `None` = everything.
struct BufferState {
    id: u32,
    size: (i32, i32),
    stale: Option<Region>,
}

/// Work of the last frame, for tests and tuning.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Drawing commands of the picture.
    pub commands: usize,
    /// Pixels that differ from the picture before.
    pub damage: i64,
    /// Texts that did not fit and end with "…".
    pub cut: usize,
    /// Texts shaped since the start.
    pub texts: u64,
}

/// A widget that says what it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    pub semantics: Semantics,
    /// Visible part on the surface.
    pub rect: Rect,
    pub focused: bool,
}

pub struct Ui<A: App> {
    app: A,
    core: Core,
    root: Node<A::Message>,
    popups: Vec<Popup<A::Message>>,
    toasts: Vec<ToastEntry<A::Message>>,
    tip: Tip<A::Message>,
    /// Open dialogs with the focus to return to.
    scopes: Vec<(NodeId, Option<NodeId>)>,
    view_dirty: bool,
    pointer: Option<(i32, i32)>,
    title: Option<alloc::string::String>,
    shown_cursor: Cursor,
    scene: Scene,
    before: Scene,
    buffers: Vec<BufferState>,
    /// Changes since the last [`Ui::render`].
    damage: Region,
    last_frame: Duration,
    timers: Vec<Timer<A::Message>>,
    running: Vec<Running<A::Message>>,
    queue: Rc<RefCell<Queue<A::Message>>>,
    stats: Stats,
}

struct Tip<M> {
    /// Node with the text and when the pointer or the focus came to it.
    over: Option<(NodeId, Duration)>,
    /// Closed by a key or a click until the pointer moves elsewhere.
    dismissed: bool,
    shown: Option<Popup<M>>,
}

impl<A: App> Ui<A> {
    pub fn new(app: A, fonts: Fonts, surface: Surface, time: Time) -> Self {
        let theme = Theme {
            dark: surface.dark,
            scale: Scale::new(surface.scale),
            motion: surface.motion,
            faces: fonts.faces,
        };
        let mut core = Core {
            theme,
            fonts,
            text: TextCache::default(),
            surface,
            now: time.monotonic,
            wall: time.wall,
            modifiers: Modifiers::NONE,
            hover: Vec::new(),
            capture: None,
            focus: None,
            focus_visible: false,
            focus_request: None,
            ring: None,
            ticking: Vec::new(),
            moving: false,
            wake: None,
            cursor: Cursor::Default,
            requests: Vec::new(),
            repaint: true,
            next_id: 0,
        };
        let root = Node::new(crate::spacer().element(), &mut core);
        let mut ui = Self {
            app,
            core,
            root,
            popups: Vec::new(),
            toasts: Vec::new(),
            tip: Tip {
                over: None,
                dismissed: false,
                shown: None,
            },
            scopes: Vec::new(),
            view_dirty: true,
            pointer: None,
            title: None,
            shown_cursor: Cursor::Default,
            scene: Scene::default(),
            before: Scene::default(),
            buffers: Vec::new(),
            damage: Region::new(),
            last_frame: Duration::ZERO,
            timers: Vec::new(),
            running: Vec::new(),
            queue: Rc::new(RefCell::new(Queue {
                messages: Vec::new(),
                waker: None,
            })),
            stats: Stats::default(),
        };
        let task = ui.app.start(&ui.cx());
        ui.perform(task);
        ui
    }

    // Access ---------------------------------------------------------------

    pub fn app(&self) -> &A {
        &self.app
    }

    pub fn into_app(self) -> A {
        self.app
    }

    pub fn surface(&self) -> Surface {
        self.core.surface
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    fn cx(&self) -> Cx {
        let s = &self.core.surface;
        Cx {
            locale: s.locale,
            now: self.core.wall,
            width: self.core.theme.scale.logical(s.width),
            height: self.core.theme.scale.logical(s.height),
            dark: s.dark,
            focused: s.focused,
        }
    }

    /// What the platform has to do, in order.
    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.core.requests)
    }

    /// Whether [`Ui::frame`] would do something now.
    pub fn wants_frame(&self, time: Time) -> bool {
        let now = time.monotonic;
        let moving = self.core.moving || !self.core.ticking.is_empty();
        self.core.repaint
            || self.view_dirty
            || moving && now >= self.last_frame + FRAME
            || self.core.wake.is_some_and(|wake| now >= wake)
    }

    /// When to call [`Ui::input`] with [`Input::Wake`] at the latest;
    /// `frames` includes the time of the next frame.
    pub fn deadline(&self, frames: bool) -> Option<Duration> {
        let mut deadline = self.timers.iter().map(|t| t.at).min();
        let mut at = |time| deadline = Some(deadline.map_or(time, |d: Duration| d.min(time)));
        for toast in &self.toasts {
            if toast.left.is_none() {
                at(toast.until);
            }
        }
        if frames {
            if self.core.moving || !self.core.ticking.is_empty() {
                at(self.last_frame + FRAME);
            }
            if let Some(wake) = self.core.wake {
                at(wake);
            }
        }
        deadline
    }

    /// Texts and controls of the interface in reading order.
    pub fn describe(&self) -> Vec<Described> {
        let mut list = Vec::new();
        let screen = Rect::new(0, 0, self.core.surface.width, self.core.surface.height);
        let mut visit = |node: &Node<A::Message>, rect: Rect| {
            if let Some(semantics) = node.widget.semantics(node.state.as_ref()) {
                list.push(Described {
                    semantics,
                    rect: rect.intersect(&screen),
                    focused: self.core.focus == Some(node.id),
                });
            }
        };
        self.root.visit((0, 0), &self.core, &mut visit);
        for popup in &self.popups {
            popup.node.visit((0, 0), &self.core, &mut visit);
        }
        for toast in &self.toasts {
            toast.node.visit((0, 0), &self.core, &mut visit);
        }
        list
    }

    // Layers ---------------------------------------------------------------

    fn layer(&self, layer: Layer) -> Option<&Node<A::Message>> {
        match layer {
            Layer::Root => Some(&self.root),
            Layer::Popup(i) => self.popups.get(i).map(|p| &p.node),
            Layer::Toast(i) => self.toasts.get(i).map(|t| &t.node),
        }
    }

    fn layers(&self) -> impl Iterator<Item = Layer> + use<A> {
        let (popups, toasts) = (self.popups.len(), self.toasts.len());
        core::iter::once(Layer::Root)
            .chain((0..popups).map(Layer::Popup))
            .chain((0..toasts).map(Layer::Toast))
    }

    fn find(&self, id: NodeId) -> Option<(Layer, Vec<usize>)> {
        self.layers().find_map(|layer| {
            let mut path = Vec::new();
            let found = self.layer(layer)?.path_to(id, &mut path);
            found.then_some((layer, path))
        })
    }

    fn node(&self, id: NodeId) -> Option<&Node<A::Message>> {
        let (layer, path) = self.find(id)?;
        self.layer(layer)?.at(&path)
    }

    /// Topmost node at a point: layer, and path from the outside in.
    fn hit(&self, x: i32, y: i32) -> Option<(Layer, Vec<usize>)> {
        let mut layers: Vec<Layer> = self.layers().collect();
        layers.reverse();
        // While a menu is open the view below does not react.
        layers.retain(|layer| self.popups.is_empty() || *layer != Layer::Root);
        layers.into_iter().find_map(|layer| {
            let mut path = Vec::new();
            let hit = self.layer(layer)?.hit(x, y, &self.core, &mut path);
            path.reverse();
            hit.then_some((layer, path))
        })
    }

    fn dispatch(
        &mut self,
        layer: Layer,
        path: &[usize],
        event: &Event<'_>,
        bubble: bool,
    ) -> Outbox<A::Message> {
        let mut out = Outbox::default();
        let node = match layer {
            Layer::Root => Some(&mut self.root),
            Layer::Popup(i) => {
                out.level = Some(i);
                self.popups.get_mut(i).map(|p| &mut p.node)
            }
            Layer::Toast(i) => self.toasts.get_mut(i).map(|t| &mut t.node),
        };
        if let Some(node) = node {
            node.dispatch(path, (0, 0), event, bubble, &mut self.core, &mut out);
        }
        out
    }

    /// Carries out what an event led to. Returns the node that handled it.
    fn finish(&mut self, layer: Layer, out: Outbox<A::Message>) -> Option<NodeId> {
        let owner = self.popups.first().map(|p| p.owner);
        if let Some(keep) = out.close_popups {
            self.popups.truncate(keep);
        }
        if let Layer::Toast(i) = layer
            && out.dismissed
        {
            self.toasts.remove(i);
            self.core.repaint = true;
        }
        for request in out.open {
            self.open(request);
        }
        for message in out.messages {
            self.update(message);
        }
        if let (Some(owner), Some(command)) = (owner, out.command) {
            self.send(owner, &Event::Edit(command));
        }
        out.handler
    }

    fn send(&mut self, id: NodeId, event: &Event<'_>) {
        if let Some((layer, path)) = self.find(id) {
            let out = self.dispatch(layer, &path, event, false);
            self.finish(layer, out);
        }
    }

    fn open(&mut self, request: PopupRequest<A::Message>) {
        let mut appear = Motion::at(0.0);
        appear.go(1.0, self.core.now, self.core.theme.motion);
        self.popups.push(Popup {
            node: Node::new(request.content, &mut self.core),
            placement: request.placement,
            owner: request.owner,
            appear,
        });
        self.core.repaint = true;
    }

    // Application ----------------------------------------------------------

    fn update(&mut self, message: A::Message) {
        let cx = self.cx();
        let task = self.app.update(message, &cx);
        self.view_dirty = true;
        self.perform(task);
    }

    /// Handles a message as if a widget had sent it.
    pub fn send_message(&mut self, message: A::Message, time: Time) {
        self.set_time(time);
        self.update(message);
    }

    fn perform(&mut self, task: Task<A::Message>) {
        for (key, step) in task.steps {
            if let Some(key) = key {
                self.cancel(key);
            }
            match step {
                Step::Message(message) => self.update(message),
                Step::Future(future) => self.running.push(Running { key, future }),
                Step::Stream(work) => {
                    let done = work(Sender(self.queue.clone()));
                    let future = async move {
                        done.await;
                        None
                    };
                    self.running.push(Running {
                        key,
                        future: alloc::boxed::Box::pin(future),
                    });
                }
                Step::After(delay, message) => self.timers.push(Timer {
                    at: self.core.now + delay,
                    key,
                    message,
                }),
                Step::Copy(text) => self.core.requests.push(Request::Copy(text)),
                Step::Focus(id) => {
                    // The element may appear only with the view of this
                    // message.
                    self.settle();
                    let mut found = None;
                    self.root.visit((0, 0), &self.core, &mut |node, _| {
                        if node.props.id == Some(id) {
                            found = Some(node.id);
                        }
                    });
                    if let Some(found) = found {
                        self.core.focus_request =
                            Some(self.first_focusable(found).unwrap_or(found));
                        self.core.repaint = true;
                    }
                }
                Step::Toast(toast) => self.show_toast(toast),
                Step::Cancel(key) => self.cancel(key),
                Step::Close => self.core.requests.push(Request::Close),
            }
        }
    }

    fn cancel(&mut self, key: &'static str) {
        self.timers.retain(|t| t.key != Some(key));
        self.running.retain(|r| r.key != Some(key));
    }

    fn show_toast(&mut self, toast: crate::task::Toast<A::Message>) {
        /// More would cover the content; the oldest leaves.
        const MOST: usize = 3;
        // One report about what was done is enough, as on the desktop: the way
        // back from earlier things is in the log.
        let done = toast.tone == Tone::Success;
        self.toasts.retain(|other| !(done && other.done));
        if self.toasts.len() == MOST {
            self.toasts.remove(0);
        }
        let until = self.core.now + toast.duration;
        let mut appear = Motion::at(0.0);
        appear.go(1.0, self.core.now, self.core.theme.motion);
        let element = toast::element(toast, self.core.surface.locale);
        self.toasts.push(ToastEntry {
            node: Node::new(element, &mut self.core),
            appear,
            until,
            left: None,
            done,
        });
        self.core.repaint = true;
    }

    /// Lets running tasks go on. Returns whether one has sent a message; then
    /// call [`Ui::settle_tasks`].
    pub fn poll(&mut self, cx: &mut core::task::Context<'_>) -> bool {
        self.queue.borrow_mut().waker = Some(cx.waker().clone());
        let queue = self.queue.clone();
        self.running.retain_mut(|task| {
            let result = task.future.as_mut().poll(cx);
            if let core::task::Poll::Ready(Some(message)) = result {
                queue.borrow_mut().messages.push(message);
                return false;
            }
            result.is_pending()
        });
        !self.queue.borrow().messages.is_empty()
    }

    /// Handles the messages of tasks.
    pub fn settle_tasks(&mut self, time: Time) {
        self.set_time(time);
        let messages = core::mem::take(&mut self.queue.borrow_mut().messages);
        for message in messages {
            self.update(message);
        }
    }

    fn set_time(&mut self, time: Time) {
        self.core.now = time.monotonic;
        self.core.wall = time.wall;
    }

    fn run_timers(&mut self) {
        let now = self.core.now;
        while let Some(due) = (0..self.timers.len())
            .filter(|&i| self.timers[i].at <= now)
            .min_by_key(|&i| self.timers[i].at)
        {
            let timer = self.timers.remove(due);
            self.update(timer.message);
        }
        let count = self.toasts.len();
        self.toasts.retain(|t| t.left.is_some() || t.until > now);
        self.core.repaint |= self.toasts.len() != count;
    }

    // View and layout ------------------------------------------------------

    /// Brings the running interface in step with the application.
    fn settle(&mut self) {
        // The focus moving in or a dialog closing may change things again.
        for _ in 0..4 {
            if self.view_dirty {
                self.view_dirty = false;
                self.core.repaint = true;
                self.rebuild();
            }
            self.layout();
            self.settle_scopes();
            if let Some(id) = self.core.focus_request.take()
                && self.node(id).is_some()
            {
                self.focus(Some(id));
                self.reveal(id);
            }
            if !self.view_dirty && self.core.focus_request.is_none() {
                break;
            }
        }
        self.layout();
    }

    fn rebuild(&mut self) {
        let cx = self.cx();
        let title = self.app.title(&cx);
        if title != self.title {
            if let Some(title) = &title {
                self.core.requests.push(Request::Title(title.clone()));
            }
            self.title = title;
        }
        let element = self.app.view(&cx);
        if self.root.matches(&element) {
            self.root.update(element, &mut self.core);
        } else {
            self.root = Node::new(element, &mut self.core);
        }
        if self.core.focus.is_some_and(|id| self.node(id).is_none()) {
            self.core.focus = None;
        }
        if self.core.capture.is_some_and(|id| self.node(id).is_none()) {
            self.core.capture = None;
        }
        // A menu belongs to the widget that opened it.
        if let Some(gone) =
            (0..self.popups.len()).find(|&i| self.node(self.popups[i].owner).is_none())
        {
            self.popups.truncate(gone);
        }
    }

    fn layout(&mut self) {
        let core = &mut self.core;
        let (w, h) = (core.surface.width, core.surface.height);
        self.root.place(Limits::exactly(w, h), 0, 0, core);
        for popup in &mut self.popups {
            place_popup(popup, w, h, core);
        }
        if let Some(tip) = &mut self.tip.shown {
            place_popup(tip, w, h, core);
        }
        let margin = core.theme.px(16);
        // Above a status line, and above a report of the desktop if the view
        // reaches down there.
        let above = if h > core.theme.px(320) { 64 } else { 16 };
        let mut bottom = h - core.theme.px(above);
        for toast in self.toasts.iter_mut().rev() {
            let limits = Limits::up_to((w - 2 * margin).max(0), h);
            let size = toast.node.measure(limits, core);
            bottom -= size.h;
            toast.node.place(limits, (w - size.w) / 2, bottom, core);
            bottom -= core.theme.px(8);
        }
    }

    /// Moves the focus into dialogs that opened and back from closed ones.
    fn settle_scopes(&mut self) {
        let mut open = Vec::new();
        self.root.visit((0, 0), &self.core, &mut |node, _| {
            if node.widget.modal() {
                open.push(node.id);
            }
        });
        while let Some(&(id, before)) = self.scopes.last()
            && !open.contains(&id)
        {
            self.scopes.pop();
            if self.core.focus.is_none() && self.core.focus_request.is_none() {
                self.core.focus_request = before;
            }
        }
        for id in open {
            if self.scopes.iter().all(|s| s.0 != id) {
                self.scopes.push((id, self.core.focus));
                // Shows what Enter does, whatever opened the dialog.
                self.core.focus_visible = true;
                let inside = |wanted: NodeId| {
                    let mut path = Vec::new();
                    self.node(id).is_some_and(|n| n.path_to(wanted, &mut path))
                };
                if !self.core.focus_request.is_some_and(inside) {
                    self.core.focus_request = self.first_focusable(id);
                }
            }
        }
    }

    // Focus ----------------------------------------------------------------

    fn first_focusable(&self, id: NodeId) -> Option<NodeId> {
        focusable(self.node(id)?, &self.core).first().copied()
    }

    /// Node that receives keys if nothing else does.
    fn scope(&self) -> NodeId {
        self.scopes.last().map_or(self.root.id, |s| s.0)
    }

    fn focus(&mut self, id: Option<NodeId>) {
        if id == self.core.focus {
            return;
        }
        let before = core::mem::replace(&mut self.core.focus, id);
        self.core.repaint = true;
        if let Some(before) = before {
            self.send(before, &Event::Focus(false));
        }
        if let Some(id) = id {
            self.send(id, &Event::Focus(true));
        }
    }

    fn focus_next(&mut self, backwards: bool) {
        let mut order = match self.node(self.scope()) {
            Some(scope) => focusable(scope, &self.core),
            None => return,
        };
        for toast in &self.toasts {
            order.extend(focusable(&toast.node, &self.core));
        }
        if order.is_empty() {
            return;
        }
        let at = self
            .core
            .focus
            .and_then(|id| order.iter().position(|o| *o == id));
        let next = match (at, backwards) {
            (None, false) => 0,
            (None, true) => order.len() - 1,
            (Some(i), false) => (i + 1) % order.len(),
            (Some(i), true) => (i + order.len() - 1) % order.len(),
        };
        self.core.focus_visible = true;
        self.focus(Some(order[next]));
        self.reveal(order[next]);
    }

    /// Scrolls the node into view.
    fn reveal(&mut self, id: NodeId) {
        let Some((Layer::Root, path)) = self.find(id) else {
            return;
        };
        let Some(node) = self.root.at(&path) else {
            return;
        };
        let content = node.content(&self.core);
        // With room for the focus ring.
        let margin = self.core.theme.px(4);
        let rect = Rect::new(
            node.rect.x - content.x,
            node.rect.y - content.y,
            node.rect.w,
            node.rect.h,
        );
        let mut out = Outbox::default();
        self.root
            .reveal(&path, rect.inset(-margin), &mut self.core, &mut out);
        self.finish(Layer::Root, out);
    }

    // Input ----------------------------------------------------------------

    pub fn input(&mut self, input: Input, time: Time) {
        self.set_time(time);
        self.run_timers();
        self.settle();
        match input {
            Input::Configure(surface) => self.configure(surface),
            Input::Pointer(event) => self.pointer(&event),
            Input::Key(event) => self.key(&event),
            Input::CloseRequested => {
                let cx = self.cx();
                let task = self.app.close_requested(&cx);
                self.view_dirty = true;
                self.perform(task);
            }
            Input::BufferFree | Input::Wake => {}
        }
    }

    /// Answer to [`Request::Paste`].
    pub fn pasted(&mut self, node: NodeId, text: &str, time: Time) {
        self.set_time(time);
        self.settle();
        self.send(node, &Event::Paste(text));
    }

    fn configure(&mut self, surface: Surface) {
        let before = core::mem::replace(&mut self.core.surface, surface);
        self.core.theme.dark = surface.dark;
        self.core.theme.motion = surface.motion;
        self.core.theme.scale = Scale::new(surface.scale);
        self.view_dirty = true;
        if (before.width, before.height, before.scale)
            != (surface.width, surface.height, surface.scale)
        {
            self.popups.clear();
            invalidate_all(&mut self.root);
            for toast in &mut self.toasts {
                invalidate_all(&mut toast.node);
            }
        }
        if !surface.focused {
            // Releases of keys held now go to another window.
            self.core.modifiers = Modifiers::NONE;
            self.popups.clear();
        }
    }

    fn pointer(&mut self, event: &PointerEvent) {
        self.pointer = (event.kind != PointerKind::Leave).then_some((event.x, event.y));
        let pointer = |action, modifiers| {
            Event::Pointer(Pointer {
                action,
                x: event.x,
                y: event.y,
                modifiers,
            })
        };
        let modifiers = self.core.modifiers;
        match event.kind {
            PointerKind::Enter | PointerKind::Move => {
                self.core.cursor = Cursor::Default;
                self.update_hover();
                self.dispatch_pointer(&pointer(PointerAction::Move, modifiers));
                self.sync_cursor();
            }
            PointerKind::Leave => {
                if self.core.capture.is_none() {
                    self.update_hover();
                }
            }
            PointerKind::Down => {
                self.update_hover();
                self.hide_tip();
                self.core.focus_visible = false;
                let Some((layer, path)) = self.hit(event.x, event.y) else {
                    // Outside of an open menu: only closes it.
                    self.popups.clear();
                    self.core.repaint = true;
                    return;
                };
                self.focus_by_pointer(layer, &path);
                let action = PointerAction::Down(event.button, event.clicks.max(1));
                let out = self.dispatch(layer, &path, &pointer(action, modifiers), true);
                let opened = !out.open.is_empty();
                self.core.capture = self.finish(layer, out);
                if event.button == Button::Right && !opened {
                    // The click may have selected what the menu is about.
                    self.settle();
                    if let Some((layer, path)) = self.hit(event.x, event.y) {
                        self.open_context_menu(layer, &path, Placement::At(event.x, event.y));
                    }
                }
                // The view of the message decides what lies below now.
                self.core.repaint = true;
            }
            PointerKind::Up => {
                self.update_hover();
                let action = PointerAction::Up(event.button);
                self.dispatch_pointer(&pointer(action, modifiers));
                self.core.capture = None;
                self.core.repaint = true;
                self.update_hover();
            }
            PointerKind::Wheel => {
                let px = |notches: i32| {
                    let logical = notches as i64 * NOTCH * self.core.surface.scale as i64;
                    (logical / (120 * 100)).clamp(-100_000, 100_000) as i32
                };
                let (mut x, mut y) = (px(event.wheel_x), px(event.wheel_y));
                if modifiers.shift && x == 0 {
                    core::mem::swap(&mut x, &mut y);
                }
                if let Some((layer, path)) = self.hit(event.x, event.y) {
                    let event = pointer(PointerAction::Wheel(x, y), modifiers);
                    let out = self.dispatch(layer, &path, &event, true);
                    self.finish(layer, out);
                }
            }
        }
    }

    /// To the widget that holds the button, else to the one below the pointer.
    fn dispatch_pointer(&mut self, event: &Event<'_>) {
        if let Some(id) = self.core.capture {
            return self.send(id, event);
        }
        let Some((x, y)) = self.pointer else { return };
        if let Some((layer, path)) = self.hit(x, y) {
            let out = self.dispatch(layer, &path, event, true);
            self.finish(layer, out);
        }
    }

    fn sync_cursor(&mut self) {
        if self.core.cursor != self.shown_cursor {
            self.shown_cursor = self.core.cursor;
            self.core.requests.push(Request::Cursor(self.shown_cursor));
        }
    }

    fn focus_by_pointer(&mut self, layer: Layer, path: &[usize]) {
        // Menus act on the focused widget without taking the focus.
        if matches!(layer, Layer::Popup(_)) {
            return;
        }
        let Some(mut node) = self.layer(layer) else {
            return;
        };
        let mut target = None;
        let mut consider = |node: &Node<A::Message>| {
            if node.widget.focus(node.state.as_ref()) != Focus::None {
                target = Some(node.id);
            }
        };
        consider(node);
        for &i in path {
            let Some(child) = node.children.get(i) else {
                return;
            };
            node = child;
            consider(node);
        }
        if target.is_some() {
            self.focus(target);
        }
    }

    fn update_hover(&mut self) {
        let mut hover = Vec::new();
        if let Some((x, y)) = self.pointer
            && let Some((layer, path)) = self.hit(x, y)
            && let Some(mut node) = self.layer(layer)
        {
            hover.push(node.id);
            for &i in &path {
                let Some(child) = node.children.get(i) else {
                    break;
                };
                node = child;
                hover.push(node.id);
            }
            hover.reverse();
        }
        if hover == self.core.hover {
            return;
        }
        let before = core::mem::replace(&mut self.core.hover, hover);
        self.core.repaint = true;
        for id in &before {
            if !self.core.hover.contains(id) {
                self.send(*id, &Event::Hover(false));
            }
        }
        for id in self.core.hover.clone() {
            if !before.contains(&id) {
                self.send(id, &Event::Hover(true));
            }
        }
        // Toasts stay while the pointer is on them.
        let now = self.core.now;
        for toast in &mut self.toasts {
            let over = self.core.hover.contains(&toast.node.id);
            match toast.left {
                None if over => toast.left = Some(toast.until.saturating_sub(now)),
                Some(left) if !over => {
                    toast.until = now + left.max(Duration::from_secs(2));
                    toast.left = None;
                }
                _ => {}
            }
        }
    }

    fn key(&mut self, event: &KeyEvent) {
        let key = event.key();
        let mut modifiers = event.modifiers;
        // The flags of a modifier key itself may describe the time before.
        match key {
            Key::Shift => modifiers.shift = event.down,
            Key::Control => modifiers.control = event.down,
            Key::Alt => modifiers.alt = event.down,
            Key::Super => modifiers.super_key = event.down,
            _ => {}
        }
        self.core.modifiers = modifiers;
        if matches!(key, Key::Shift | Key::Control | Key::Alt | Key::Super) {
            return;
        }
        if event.down {
            self.hide_tip();
        }
        if matches!(
            key,
            Key::Tab
                | Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
        ) {
            self.core.repaint |= !self.core.focus_visible;
            self.core.focus_visible = true;
        }

        let (layer, path) = self.key_target();
        let own = if event.down {
            Event::Key(event)
        } else {
            Event::KeyUp(event)
        };
        let out = self.dispatch(layer, &path, &own, true);
        if self.finish(layer, out).is_some() || !event.down {
            return;
        }
        if let Layer::Popup(top) = layer {
            if key == Key::Escape {
                self.popups.truncate(top);
                self.core.repaint = true;
            }
            return;
        }
        self.settle();
        // Held a little too long, a key must not do things again and again;
        // only ways are gone on.
        let moves = matches!(
            key,
            Key::Left | Key::Right | Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::F(3)
        );
        if let Some(message) = self.shortcut(event) {
            if !event.repeat || moves {
                self.update(message);
            }
            return;
        }
        match key {
            Key::Tab if !modifiers.control && !modifiers.alt => self.focus_next(modifiers.shift),
            Key::Menu => self.context_menu_by_key(),
            Key::F(10) if modifiers.shift => self.context_menu_by_key(),
            _ => {}
        }
    }

    fn key_target(&self) -> (Layer, Vec<usize>) {
        if let Some(top) = self.popups.len().checked_sub(1) {
            return (Layer::Popup(top), Vec::new());
        }
        let scope = self.find(self.scope()).unwrap_or((Layer::Root, Vec::new()));
        match self.core.focus.and_then(|id| self.find(id)) {
            Some((layer @ Layer::Toast(_), path)) => (layer, path),
            // A dialog keeps the keys from what lies below it.
            Some((layer, path)) if path.starts_with(&scope.1) => (layer, path),
            _ => scope,
        }
    }

    fn shortcut(&self, event: &KeyEvent) -> Option<A::Message> {
        let mut found = None;
        self.node(self.scope())?
            .visit((0, 0), &self.core, &mut |node, _| {
                let shortcuts = &node.props.shortcuts;
                let Some((_, message)) = shortcuts.iter().rfind(|s| s.0.matches(event)) else {
                    return;
                };
                // A button that cannot be pressed has no keys either.
                let semantics = node.widget.semantics(node.state.as_ref());
                if semantics.is_none_or(|semantics| semantics.enabled) {
                    found = Some(message.clone());
                }
            });
        found
    }

    fn context_menu_by_key(&mut self) {
        let (layer, path) = self.key_target();
        let rect = self
            .layer(layer)
            .and_then(|node| node.rect_at(&path, &self.core));
        if let Some(rect) = rect {
            let anchor = self
                .layer(layer)
                .and_then(|node| node.at(&path))
                .and_then(|node| node.menu_anchor(&self.core));
            let place = match anchor {
                Some(anchor) => anchor.translate(rect.x, rect.y),
                None => rect,
            };
            let (x, y) = (place.x, place.bottom());
            self.open_context_menu(layer, &path, Placement::At(x, y));
        }
    }

    /// Opens the menu of the innermost element at `path` that has one.
    fn open_context_menu(&mut self, layer: Layer, path: &[usize], placement: Placement) {
        let Some(mut node) = self.layer(layer) else {
            return;
        };
        let mut found = node.props.context.clone().map(|menu| (node.id, menu));
        for &i in path {
            let Some(child) = node.children.get(i) else {
                break;
            };
            node = child;
            if let Some(menu) = &node.props.context {
                found = Some((node.id, menu.clone()));
            }
        }
        match (found, placement) {
            (Some((owner, ContextMenu::Here(menu))), placement) => self.open(PopupRequest {
                content: menu::element(menu()),
                placement,
                owner,
            }),
            (Some((_, ContextMenu::Asked(message))), Placement::At(x, y)) => {
                self.update(message(x, y));
            }
            _ => {}
        }
    }

    // Tooltips -------------------------------------------------------------

    fn hide_tip(&mut self) {
        self.core.repaint |= self.tip.shown.is_some();
        self.tip.shown = None;
        self.tip.dismissed = true;
    }

    /// Follows pointer and focus; shows the text after a rest.
    fn update_tip(&mut self) {
        let has_tip = |id: &NodeId| {
            self.node(*id)
                .is_some_and(|node| node.props.tooltip.is_some())
        };
        let hovered = self.core.hover.iter().find(|id| has_tip(id)).copied();
        let focused = self
            .core
            .focus
            .filter(|id| self.core.focus_visible && has_tip(id));
        let over = hovered.or(focused).filter(|_| self.popups.is_empty());
        let now = self.core.now;
        if over != self.tip.over.map(|o| o.0) {
            // From one button to the next the text follows at once.
            let since = if self.tip.shown.is_some() {
                now.saturating_sub(TOOLTIP_DELAY)
            } else {
                now
            };
            self.tip = Tip {
                over: over.map(|id| (id, since)),
                dismissed: false,
                shown: None,
            };
        }
        let Some((id, since)) = self.tip.over else {
            return;
        };
        if self.tip.dismissed || self.tip.shown.is_some() {
            return;
        }
        if now < since + TOOLTIP_DELAY {
            let wake = since + TOOLTIP_DELAY;
            self.core.wake = Some(self.core.wake.map_or(wake, |w| w.min(wake)));
            return;
        }
        let Some((layer, path)) = self.find(id) else {
            return;
        };
        let text = self.node(id).and_then(|node| node.props.tooltip.clone());
        let rect = self
            .layer(layer)
            .and_then(|node| node.rect_at(&path, &self.core));
        if let (Some(text), Some(rect)) = (text, rect) {
            let mut appear = Motion::at(0.0);
            appear.go(1.0, now, self.core.theme.motion);
            self.tip.shown = Some(Popup {
                node: Node::new(tip_element(&text), &mut self.core),
                placement: Placement::Below(rect),
                owner: id,
                appear,
            });
            self.layout();
        }
    }

    // Frames ---------------------------------------------------------------

    /// Brings everything up to date and records the picture. What changed is
    /// drawn by [`Ui::render`].
    pub fn frame(&mut self, time: Time) {
        self.set_time(time);
        self.run_timers();
        self.core.moving = false;
        self.core.wake = None;
        for id in core::mem::take(&mut self.core.ticking) {
            self.send(id, &Event::Tick);
        }
        self.settle();
        // Content may have moved below the resting pointer.
        // Whatever is below a resting pointer now sets its own shape with the
        // next movement; that of what was there before is wrong at once.
        let below = self.core.hover.first().copied();
        self.update_hover();
        if self.core.capture.is_none() && self.core.hover.first().copied() != below {
            self.core.cursor = Cursor::Default;
            self.sync_cursor();
        }
        self.settle();
        self.update_tip();
        self.core.repaint = false;
        self.paint();
        self.last_frame = self.core.now;
        self.core.text.end_frame();
    }

    fn paint(&mut self) {
        core::mem::swap(&mut self.scene, &mut self.before);
        self.scene.clear();
        let core = &mut self.core;
        core.ring = None;
        let screen = Rect::new(0, 0, core.surface.width, core.surface.height);
        let background = core.theme.color(self.app.background());
        self.scene.push(Draw::Fill(screen, background), &screen);
        self.root.paint(core, &mut self.scene, (0, 0), screen, 255);
        draw_ring(core, &mut self.scene);
        for popup in self.popups.iter().chain(&self.tip.shown) {
            let (shift, opacity) = appearing(&popup.appear, core);
            // Slides from the side of the widget it belongs to.
            let shift = match popup.placement {
                Placement::Below(r) if popup.node.rect.y < r.y => shift,
                _ => -shift,
            };
            popup
                .node
                .paint(core, &mut self.scene, (0, shift), screen, opacity);
        }
        for toast in &self.toasts {
            let (shift, opacity) = appearing(&toast.appear, core);
            toast
                .node
                .paint(core, &mut self.scene, (0, shift), screen, opacity);
        }
        draw_ring(core, &mut self.scene);

        let mut damage = Region::new();
        self.scene.difference(&self.before, &mut damage);
        self.stats = Stats {
            commands: self.scene.len(),
            cut: self.scene.cut_texts(),
            damage: damage.area(),
            texts: core.text.laid_out(),
        };
        for rect in damage.rects() {
            self.damage.add_damage(*rect);
            for buffer in &mut self.buffers {
                if let Some(stale) = &mut buffer.stale {
                    stale.add_damage(*rect);
                }
            }
        }
    }

    /// Draws into the buffer `id` what changed since it was last drawn.
    /// Returns what differs from the picture rendered before, for the
    /// compositor.
    pub fn render(&mut self, canvas: &mut Canvas<'_>, id: u32) -> Region {
        /// Double and triple buffering, and one more after a resize.
        const MOST: usize = 4;
        let size = (canvas.width(), canvas.height());
        let whole = Rect::new(0, 0, size.0, size.1);
        // Another size than before makes every picture new.
        let known_size = self.buffers.iter().any(|b| b.size == size);
        let mut buffer = match self.buffers.iter().position(|b| b.id == id) {
            Some(at) => self.buffers.remove(at),
            None => BufferState {
                id,
                size,
                stale: None,
            },
        };
        if buffer.size != size {
            buffer = BufferState {
                id,
                size,
                stale: None,
            };
        }
        let region = buffer.stale.take().unwrap_or_else(|| Region::from(whole));
        if !self.core.theme.color(self.app.background()).is_opaque() {
            canvas.for_damage(&region, |canvas| canvas.clear(Color::TRANSPARENT));
        }
        self.scene.draw(canvas, &mut self.core.fonts, &region);
        buffer.stale = Some(Region::new());
        if self.buffers.len() >= MOST {
            self.buffers.remove(0);
        }
        self.buffers.push(buffer);
        let changed = core::mem::take(&mut self.damage);
        if known_size {
            changed
        } else {
            Region::from(whole)
        }
    }

    /// Lays everything out again instead of only what changed, for tests.
    pub fn forget_layout(&mut self) {
        invalidate_all(&mut self.root);
        self.layout();
    }

    /// Copies the picture as it would be drawn from nothing, for tests.
    pub fn render_all(&mut self, canvas: &mut Canvas<'_>) {
        let whole = Rect::new(0, 0, canvas.width(), canvas.height());
        if !self.core.theme.color(self.app.background()).is_opaque() {
            canvas.clear(Color::TRANSPARENT);
        }
        self.scene
            .draw(canvas, &mut self.core.fonts, &Region::from(whole));
    }
}

fn invalidate_all<M: 'static>(node: &mut Node<M>) {
    node.invalidate();
    node.children.iter_mut().for_each(invalidate_all);
}

pub(crate) fn focusable<M: 'static>(node: &Node<M>, core: &Core) -> Vec<NodeId> {
    let mut list = Vec::new();
    node.visit((0, 0), core, &mut |node, _| {
        if node.widget.focus(node.state.as_ref()) != Focus::None {
            list.push(node.id);
        }
    });
    list
}

/// Offset and opacity of something that appears.
fn appearing(motion: &Motion, core: &mut Core) -> (i32, u8) {
    let t = motion.value(core.now);
    core.moving |= motion.is_moving(core.now);
    let distance = core.theme.px(6) as f32;
    (((1.0 - t) * distance + 0.5) as i32, (t * 255.0 + 0.5) as u8)
}

fn place_popup<M: 'static>(popup: &mut Popup<M>, w: i32, h: i32, core: &mut Core) {
    let margin = core.theme.px(8);
    let gap = core.theme.px(6);
    let mut limits = Limits::up_to((w - 2 * margin).max(0), (h - 2 * margin).max(0));
    // Tooltips and menus are at least as wide as what they belong to, unless
    // that is an icon or a whole line.
    let menu = popup.node.widget.takes_pointer();
    if let Placement::Below(r) = popup.placement
        && menu
    {
        limits.min_w = r.w.min(limits.max_w);
    }
    let size = popup.node.measure(limits, core);
    let (x, y) = match popup.placement {
        Placement::Below(r) => {
            let x = if menu { r.x } else { r.x + (r.w - size.w) / 2 };
            let below = r.bottom() + gap;
            let above = r.y - gap - size.h;
            let fits = below + size.h <= h - margin || above < margin;
            (x, if fits { below } else { above })
        }
        Placement::Beside(r) => {
            let right = r.right() + gap;
            let left = r.x - gap - size.w;
            let fits = right + size.w <= w - margin || left < margin;
            (if fits { right } else { left }, r.y)
        }
        Placement::At(x, y) => {
            let above = y - size.h;
            let fits = y + size.h <= h - margin || above < margin;
            (x, if fits { y } else { above })
        }
    };
    let clamp = |v: i32, size: i32, all: i32| v.min(all - margin - size).max(margin.min(all));
    popup
        .node
        .place(limits, clamp(x, size.w, w), clamp(y, size.h, h), core);
}

fn tip_element<M: Clone + 'static>(text: &str) -> Element<M> {
    crate::text(text)
        .role(crate::TextRole::Small)
        .max_width(320)
        .padding_xy(8, 5)
        .background(Tone::Raised)
        .border(Tone::LineStrong)
}

/// Two pixels of accent with a gap of two around the focused element.
fn draw_ring(core: &mut Core, scene: &mut Scene) {
    let Some((rect, clip, focus)) = core.ring.take() else {
        return;
    };
    let theme = core.theme;
    let width = theme.px(2);
    let (rect, clip, grow) = match focus {
        Focus::Ring => {
            let reach = theme.px(4);
            // The ring may leave the area of a list or a panel by its width.
            (rect.inset(-reach), clip.inset(-reach), reach)
        }
        _ => (rect, clip, 0),
    };
    let cut = match focus {
        // A parallel line around a 45° cut has a cut longer by 0.59 · distance.
        Focus::Ring => Chamfer::control(theme.px(crate::theme::size::CUT) + grow * 3 / 5),
        _ => Chamfer::NONE,
    };
    let draw = Draw::Shape {
        rect,
        cut,
        fill: Color::TRANSPARENT,
        line: theme.color(Tone::Accent),
        width,
    };
    scene.push(draw, &clip);
}
