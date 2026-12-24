//! Connects the toolkit to a surface of the compositor.
//!
//! One buffer is enough: the compositor copies what has changed, and its reply
//! to a `commit` says that the picture is on screen. Only then the next one is
//! drawn, which paces drawing to the display.
//!
//! If the compositor ends, the surface is opened again and gets the picture
//! that was shown last, so that the application does not even notice.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use synordel_contracts::common;
use synordel_contracts::compositor::{CursorShape, Theme, surface};
use synordel_idl::CallError;
use synordel_rt::sync::Notify;
use synordel_rt::time::{Instant, Sleep, sleep_until, unix_time};
use synordel_rt::{Access, Mapping, Memory, Rights, Startup, exec, warn};
use synordel_ui::gfx::Rect;
use synordel_ui::i18n::{Locale, Zone};
use synordel_ui::{
    Buffer, Cursor, Input, KeyEvent, Modifiers, Platform, PointerButton, PointerEvent, PointerKind,
    Surface, Time,
};

pub(crate) type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// Opens the surface, at the start and after the compositor has ended.
/// `None`: it is gone for good.
pub(crate) type Opener = Box<dyn Fn(Appearance) -> LocalFuture<Option<surface::Client>>>;

/// What a new surface should look like.
#[derive(Clone, Default)]
pub(crate) struct Appearance {
    pub title: String,
    /// Logical size of the surface before, if there was one.
    pub size: Option<common::Size>,
    /// It had the keyboard.
    pub focused: bool,
    /// There was one before.
    pub returns: bool,
}

const BYTES: usize = 4;
/// Rows start at a cache line.
const STRIDE_STEP: usize = 64;
/// Resizing by dragging should not allocate for each step.
const SIZE_STEP: usize = 1 << 20;
/// Longer texts do not fit into a message.
const SHORT_TEXT: usize = 32 * 1024;
/// Characters of a title. More never fit into a title bar.
pub(crate) const TITLE_LIMIT: usize = 300;
/// Longest text taken from the clipboard.
const TEXT_LIMIT: usize = 64 << 20;

/// Time and language as the user has set them.
pub fn locale(tag: &str) -> Locale {
    // The language stands for the place as long as the only other choice is
    // named in the tag itself (BCP 47, extension U).
    let zone = if tag.contains("-u-tz-utc") {
        Zone::Utc
    } else {
        Zone::CentralEurope
    };
    Locale::from_tag(tag).zone(zone)
}

fn convert(state: &surface::State) -> Surface {
    let length = |v: u32| i32::try_from(v).unwrap_or(0);
    Surface {
        width: length(state.size.width),
        height: length(state.size.height),
        scale: state.scale.clamp(50, 400),
        dark: state.theme == Theme::Dark,
        focused: state.focused,
        maximized: state.maximized,
        locale: locale(&state.locale),
        motion: state.motion,
    }
}

fn key(event: surface::KeyEvent) -> Input {
    Input::Key(KeyEvent {
        usage: event.usage,
        down: event.down,
        repeat: event.repeat,
        text: event.text,
        modifiers: Modifiers {
            shift: event.shift,
            control: event.control,
            alt: event.alt,
            super_key: event.super_key,
        },
    })
}

fn pointer(event: surface::PointerEvent) -> Input {
    Input::Pointer(PointerEvent {
        kind: match event.kind {
            surface::PointerKind::Enter => PointerKind::Enter,
            surface::PointerKind::Leave => PointerKind::Leave,
            surface::PointerKind::Move => PointerKind::Move,
            surface::PointerKind::Down => PointerKind::Down,
            surface::PointerKind::Up => PointerKind::Up,
            surface::PointerKind::Wheel => PointerKind::Wheel,
        },
        x: event.x,
        y: event.y,
        // Numbered like `synordel.input.Sink.Button`.
        button: match event.button {
            1 => PointerButton::Right,
            2 => PointerButton::Middle,
            3 => PointerButton::Back,
            4 => PointerButton::Forward,
            _ => PointerButton::Left,
        },
        clicks: event.clicks,
        wheel_x: event.wheel_x,
        wheel_y: event.wheel_y,
    })
}

fn shape(cursor: Cursor) -> CursorShape {
    match cursor {
        Cursor::Default => CursorShape::Default,
        Cursor::Text => CursorShape::Text,
        Cursor::Hand => CursorShape::Hand,
        Cursor::Move => CursorShape::Move,
        Cursor::ResizeHorizontal => CursorShape::ResizeHorizontal,
        Cursor::ResizeVertical => CursorShape::ResizeVertical,
        Cursor::ResizeDiagonalDown => CursorShape::ResizeDiagonalDown,
        Cursor::ResizeDiagonalUp => CursorShape::ResizeDiagonalUp,
        Cursor::Wait => CursorShape::Wait,
        Cursor::Hidden => CursorShape::Hidden,
    }
}

fn damage_rect(rect: &Rect) -> common::Rect {
    common::Rect {
        x: rect.x,
        y: rect.y,
        width: rect.w.max(0) as u32,
        height: rect.h.max(0) as u32,
    }
}

/// Memory for the picture and the name the compositor knows it by.
struct Slot {
    /// Name towards the toolkit; a new one for each size.
    id: u32,
    memory: Memory,
    mapping: Mapping,
    width: u32,
    height: u32,
    stride: u32,
    /// Holds a whole picture that was presented.
    presented: bool,
    remote: Remote,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Remote {
    None,
    Attaching,
    Attached(u32),
}

impl Slot {
    fn has_size(&self, width: u32, height: u32) -> bool {
        (self.width, self.height) == (width, height)
    }
}

/// What an application changes about its window while it runs. Kept for a new
/// surface after a restart of the compositor.
#[derive(Default)]
pub(crate) struct Details {
    pub surface: Option<surface::Client>,
    pub subtitle: String,
    pub object: Option<(Option<common::ObjectId>, String)>,
    /// A picture of this surface is on screen.
    pub shown: bool,
    /// Tells about `surface` and `shown`.
    pub changed: Rc<Notify>,
}

impl Details {
    fn send(&self) {
        let Some(surface) = &self.surface else {
            return;
        };
        // If the surface is gone, the next one gets this.
        if !self.subtitle.is_empty() {
            let _ = surface.set_subtitle(&self.subtitle);
        }
        if let Some((object, icon)) = &self.object {
            let _ = surface.set_object(*object, icon);
        }
    }
}

/// Answers of the compositor, collected by tasks and read by
/// [`Window::next`], which may be dropped at any time.
#[derive(Default)]
struct Answers {
    list: Vec<(u32, Answer)>,
    waker: Option<Waker>,
}

enum Answer {
    Attached(u32, Option<u32>),
    Shown,
}

type Opened = Option<(surface::Client, surface::State)>;

/// A surface of the compositor: a window or a part of the desktop.
pub(crate) struct Window {
    open: Opener,
    surface: surface::Client,
    events: surface::Events,
    state: surface::State,
    title: String,
    cursor: Cursor,
    details: Rc<RefCell<Details>>,
    slot: Option<Slot>,
    next_id: u32,
    /// The compositor has not answered the last commit yet.
    committing: bool,
    answers: Rc<RefCell<Answers>>,
    /// Counts surfaces, so that answers of an earlier one do not count.
    surface_number: u32,
    opening: Option<LocalFuture<Opened>>,
    /// Handed out by `next` first.
    ready: VecDeque<Input>,
    wake: Option<Sleep>,
    termination: Option<LocalFuture<()>>,
    /// Without memory for pictures the view has to close.
    failed: bool,
}

async fn open_surface(opening: LocalFuture<Option<surface::Client>>) -> Opened {
    let surface = opening.await?;
    let state = surface.state().await.ok()?;
    Some((surface, state))
}

impl Window {
    pub async fn open(
        startup: Startup,
        open: Opener,
        title: String,
        details: Rc<RefCell<Details>>,
    ) -> Option<Window> {
        let appearance = Appearance {
            title: title.clone(),
            ..Appearance::default()
        };
        let (surface, state) = open_surface(open(appearance)).await?;
        details.borrow_mut().surface = Some(surface.clone());
        details.borrow().send();
        Some(Window {
            open,
            events: surface.events(),
            surface,
            state,
            title,
            cursor: Cursor::Default,
            details,
            slot: None,
            next_id: 0,
            committing: false,
            answers: Rc::default(),
            surface_number: 0,
            opening: None,
            ready: VecDeque::new(),
            wake: None,
            termination: Some(Box::pin(async move { startup.terminating().await })),
            failed: false,
        })
    }

    pub fn state(&self) -> Surface {
        convert(&self.state)
    }

    fn answer(answers: &RefCell<Answers>, surface: u32, answer: Answer) {
        let mut answers = answers.borrow_mut();
        answers.list.push((surface, answer));
        if let Some(waker) = answers.waker.take() {
            waker.wake();
        }
    }

    /// Makes the buffer known to the compositor, in the place of `old`.
    fn attach(&mut self, old: Remote) {
        let Some(slot) = &mut self.slot else {
            return;
        };
        slot.remote = Remote::Attaching;
        // The compositor only reads pictures.
        let rights = Rights::READ | Rights::MAP | Rights::TRANSFER | Rights::INSPECT;
        let shared = slot.memory.duplicate(rights);
        let (id, width, height, stride) = (slot.id, slot.width, slot.height, slot.stride);
        let (surface, answers) = (self.surface.clone(), self.answers.clone());
        let number = self.surface_number;
        exec::spawn(async move {
            if let Remote::Attached(old) = old {
                let _ = surface.detach_buffer(old).await;
            }
            let remote = match shared {
                Ok(memory) => surface.attach_buffer(memory, width, height, stride).await,
                Err(error) => Err(error.into()),
            };
            if let Err(error) = &remote
                && !error.is_disconnected()
            {
                warn!("the compositor refuses a buffer of {width}x{height}: {error:?}");
            }
            Self::answer(&answers, number, Answer::Attached(id, remote.ok()));
        });
    }

    fn commit(&mut self, remote: u32, damage: Vec<common::Rect>) {
        self.committing = true;
        let (surface, answers) = (self.surface.clone(), self.answers.clone());
        let number = self.surface_number;
        exec::spawn(async move {
            if let Err(error) = surface.commit(remote, &damage).await
                && !error.is_disconnected()
            {
                warn!("the compositor refuses a picture: {error:?}");
            }
            Self::answer(&answers, number, Answer::Shown);
        });
    }

    /// Makes a buffer of this size and tells the compositor about it.
    fn prepare(&mut self, width: u32, height: u32) {
        let stride = (width as usize * BYTES).next_multiple_of(STRIDE_STEP);
        let needed = stride.saturating_mul(height as usize);
        self.next_id = self.next_id.wrapping_add(1);
        let before = self.slot.take();
        let old = before.as_ref().map_or(Remote::None, |slot| slot.remote);
        let fits = |slot: &Slot| {
            let size = slot.mapping.len();
            size >= needed && size / 2 <= needed.max(SIZE_STEP)
        };
        let memory = match before.filter(fits) {
            Some(slot) => Ok((slot.mapping, slot.memory)),
            // The former memory has gone back already. Committed: too little
            // memory is an error here and not a fault while drawing.
            None => {
                let size = needed.checked_next_multiple_of(SIZE_STEP).unwrap_or(needed);
                Memory::create_committed(size)
                    .and_then(|memory| Ok((memory.map(Access::ReadWrite)?, memory)))
            }
        };
        match memory {
            Ok((mapping, memory)) => {
                self.slot = Some(Slot {
                    id: self.next_id,
                    memory,
                    mapping,
                    width,
                    height,
                    stride: stride as u32,
                    presented: false,
                    remote: Remote::None,
                });
                self.attach(old);
            }
            Err(error) => {
                synordel_rt::error!("no memory for {width}x{height} pixels: {error:?}");
                self.failed = true;
            }
        }
    }

    /// Reads the answers of the compositor. Returns whether a buffer may be
    /// free now.
    fn take_answers(&mut self, context: &mut Context<'_>) -> bool {
        let list = {
            let mut answers = self.answers.borrow_mut();
            answers.waker = Some(context.waker().clone());
            core::mem::take(&mut answers.list)
        };
        let mut free = false;
        for (number, answer) in list {
            if number != self.surface_number {
                continue;
            }
            match answer {
                Answer::Shown => {
                    self.committing = false;
                    free = true;
                    let mut details = self.details.borrow_mut();
                    if !core::mem::replace(&mut details.shown, true) {
                        details.changed.notify_all();
                    }
                }
                Answer::Attached(id, remote) => {
                    let Some(slot) = self.slot.as_mut().filter(|slot| slot.id == id) else {
                        continue;
                    };
                    let Some(remote) = remote else {
                        slot.remote = Remote::None;
                        // Without a connection a new one follows.
                        self.failed |= !self.surface.as_ref().is_disconnected();
                        continue;
                    };
                    slot.remote = Remote::Attached(remote);
                    free = true;
                    if slot.presented {
                        // The picture from before the compositor ended.
                        let whole = common::Rect {
                            x: 0,
                            y: 0,
                            width: slot.width,
                            height: slot.height,
                        };
                        self.commit(remote, alloc::vec![whole]);
                    }
                }
            }
        }
        free
    }

    fn reopen(&mut self) {
        let scale = self.state.scale.max(1) as u64;
        let logical = |v: u32| (v as u64 * 100 / scale) as u32;
        let size = common::Size {
            width: logical(self.state.size.width),
            height: logical(self.state.size.height),
        };
        let appearance = Appearance {
            title: self.title.clone(),
            size: Some(size),
            focused: self.state.focused,
            returns: true,
        };
        self.opening = Some(Box::pin(open_surface((self.open)(appearance))));
    }

    fn reopened(&mut self, surface: surface::Client, state: surface::State) {
        self.surface_number = self.surface_number.wrapping_add(1);
        self.events = surface.events();
        {
            let mut details = self.details.borrow_mut();
            details.surface = Some(surface.clone());
            details.shown = false;
            details.changed.notify_all();
            details.send();
        }
        self.surface = surface;
        self.committing = false;
        self.state = state;
        let _ = self.surface.set_cursor(shape(self.cursor));
        let (width, height) = (self.state.size.width, self.state.size.height);
        match &mut self.slot {
            Some(slot) if slot.has_size(width, height) => self.attach(Remote::None),
            Some(slot) => slot.remote = Remote::None,
            None => {}
        }
        self.ready.push_back(Input::Configure(self.state()));
    }

    fn poll_next(&mut self, context: &mut Context<'_>) -> Poll<Option<Input>> {
        loop {
            if self.failed {
                return Poll::Ready(None);
            }
            if let Some(input) = self.ready.pop_front() {
                return Poll::Ready(Some(input));
            }
            if let Some(termination) = &mut self.termination
                && termination.as_mut().poll(context).is_ready()
            {
                self.termination = None;
                return Poll::Ready(Some(Input::CloseRequested));
            }
            if let Some(opening) = &mut self.opening {
                match opening.as_mut().poll(context) {
                    Poll::Ready(Some((surface, state))) => {
                        self.opening = None;
                        self.reopened(surface, state);
                        continue;
                    }
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Pending => break,
                }
            }
            if self.take_answers(context) {
                return Poll::Ready(Some(Input::BufferFree));
            }
            match self.events.poll_next(context) {
                Poll::Ready(Some(event)) => {
                    return Poll::Ready(Some(match event {
                        surface::Event::Configure { state } => {
                            self.state = state;
                            Input::Configure(self.state())
                        }
                        surface::Event::Key { event } => key(event),
                        surface::Event::Pointer { event } => pointer(event),
                        surface::Event::CloseRequested => Input::CloseRequested,
                    }));
                }
                Poll::Ready(None) => self.reopen(),
                Poll::Pending => break,
            }
        }
        match &mut self.wake {
            Some(wake) => pin!(wake).poll(context).map(|()| Some(Input::Wake)),
            None => Poll::Pending,
        }
    }
}

impl Platform for Window {
    fn time(&self) -> Time {
        Time {
            monotonic: Duration::from_nanos(Instant::now().0),
            wall: unix_time(),
        }
    }

    async fn next(&mut self, deadline: Option<Duration>) -> Option<Input> {
        self.wake = deadline.map(|at| sleep_until(Instant(0) + at));
        core::future::poll_fn(|context| self.poll_next(context)).await
    }

    fn buffer(&mut self, width: u32, height: u32) -> Option<Buffer<'_>> {
        if self.failed || self.opening.is_some() || self.committing {
            return None;
        }
        match &self.slot {
            Some(slot) if slot.remote == Remote::Attaching => return None,
            Some(slot) if slot.has_size(width, height) && slot.remote != Remote::None => {}
            _ => {
                self.prepare(width, height);
                return None;
            }
        }
        let slot = self.slot.as_mut()?;
        let bytes = slot.stride as usize * slot.height as usize;
        Some(Buffer {
            id: slot.id,
            pixels: &mut slot.mapping.as_mut_slice()[..bytes],
            width,
            height,
            stride: slot.stride,
        })
    }

    fn present(&mut self, id: u32, damage: &[Rect]) {
        if let Some(slot) = self.slot.as_mut().filter(|slot| slot.id == id)
            && let Remote::Attached(remote) = slot.remote
        {
            slot.presented = true;
            self.commit(remote, damage.iter().map(damage_rect).collect());
        }
    }

    fn set_title(&mut self, title: &str) {
        self.title = title.chars().take(TITLE_LIMIT).collect();
        // If the surface is gone, the next one gets the title.
        let _ = self.surface.set_title(&self.title);
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
        let _ = self.surface.set_cursor(shape(cursor));
    }

    fn copy(&mut self, text: &str) {
        let (surface, text) = (self.surface.clone(), String::from(text));
        exec::spawn(async move {
            if let Err(error) = copy(&surface, &text).await {
                warn!("nothing was copied: {error:?}");
            }
        });
    }

    fn paste(&mut self) -> LocalFuture<Option<String>> {
        let surface = self.surface.clone();
        Box::pin(async move {
            let content = surface.paste_large().await.ok()??;
            let length = usize::try_from(content.length).ok()?;
            let length = length.min(content.text.size().ok()?).min(TEXT_LIMIT);
            let mut bytes = alloc::vec![0; length];
            content.text.read(0, &mut bytes).ok()?;
            Some(match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
            })
        })
    }
}

async fn copy(
    surface: &surface::Client,
    text: &str,
) -> Result<(), CallError<surface::SurfaceError>> {
    if text.len() <= SHORT_TEXT {
        return surface.copy(text).await.map_err(CallError::widen);
    }
    let memory = Memory::create(text.len())?;
    memory.write(0, text.as_bytes())?;
    let large = surface::LargeText {
        text: memory,
        length: text.len() as u64,
    };
    surface.copy_large(large).await
}
