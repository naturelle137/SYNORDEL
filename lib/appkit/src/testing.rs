//! An emulated desktop for host tests: speaks the contracts of the compositor
//! and shows what a component draws, without a screen.
//!
//! ```ignore
//! let desktop = Desktop::new(960, 640);
//! let app = desktop.grants(Builder::new()).spawn("note", my_app::run);
//! let window = desktop.window().await;
//! window.type_text("Hallo");
//! window.settle().await;
//! save(window.image());
//! ```

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::string::String;
use std::vec::Vec;

use synordel_contracts::common::{ObjectId, Rect, Size};
use synordel_contracts::compositor::shell_control::ShellError;
use synordel_contracts::compositor::surface::{
    KeyEvent, LargeText, PointerEvent, PointerKind, State, SurfaceError,
};
use synordel_contracts::compositor::{
    Chooser, Compositor, CursorShape, ShellControl, Surface, Theme, chooser, compositor,
    shell_control, surface,
};
use synordel_idl::{ClientEnd, SendError, ServerEnd};
use synordel_rt::exec::{self, JoinHandle};
use synordel_rt::sync::Notify;
use synordel_rt::testing::Builder;
use synordel_rt::time::{Duration, Instant, sleep, timeout};
use synordel_rt::{Access, Channel, Mapping, Memory};
use synordel_ui::gfx::{Image, ImageRef};

use crate::fonts::FONTS;

type ShellContext = shell_control::Context;

/// Longer waits mean that the component does nothing any more.
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Shared {
    windows: RefCell<Vec<Rc<TestWindow>>>,
    /// Windows already handed to the test.
    seen: Cell<usize>,
    connections: RefCell<Vec<JoinHandle<()>>>,
    changed: Notify,
    clipboard: RefCell<String>,
}

/// The emulated compositor.
#[derive(Clone)]
pub struct Desktop {
    shared: Rc<Shared>,
    state: Rc<RefCell<State>>,
}

impl Desktop {
    /// All windows get this size in logical pixels.
    pub fn new(width: u32, height: u32) -> Desktop {
        Desktop::with(width, height, 100, true, "de-DE")
    }

    pub fn with(width: u32, height: u32, scale: u32, dark: bool, locale: &str) -> Desktop {
        let state = State {
            size: Size {
                width: width * scale / 100,
                height: height * scale / 100,
            },
            scale,
            theme: if dark { Theme::Dark } else { Theme::Light },
            focused: true,
            maximized: false,
            locale: locale.into(),
            motion: false,
        };
        Desktop {
            shared: Rc::default(),
            state: Rc::new(RefCell::new(state)),
        }
    }

    /// Adds the grants that every application has: `compositor` and the fonts.
    pub fn grants(&self, builder: Builder) -> Builder {
        let this = self.clone();
        let mut builder = builder.connection("compositor", move |channel| this.serve(channel));
        let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand/generated/fonts");
        for name in FONTS {
            let file = name.trim_start_matches("font/");
            let data = std::fs::read(fonts.join(file).with_extension("ttf")).expect("font");
            let memory = Memory::create(data.len()).expect("memory");
            memory.write(0, &data).expect("fits");
            let size = synordel_contracts::common::Value::Int(data.len() as i64);
            builder = builder
                .capability(name, memory)
                .argument(&std::format!("{name}.size"), size);
        }
        builder
    }

    /// Adds the grant `chooser`, for the trusted popups of services.
    pub fn chooser_grant(&self, builder: Builder) -> Builder {
        let this = self.clone();
        builder.connection("chooser", move |channel| {
            let server = ServerEnd::<Chooser>::from(channel);
            let desktop = this.clone();
            this.keep(async move {
                let _ = chooser::serve(server, desktop).await;
            });
        })
    }

    /// Adds the grant `shell` for the desktop shell.
    pub fn shell_grant(&self, builder: Builder) -> Builder {
        let this = self.clone();
        builder.connection("shell", move |channel| {
            let server = ServerEnd::<ShellControl>::from(channel);
            let desktop = this.clone();
            this.keep(async move {
                let _ = shell_control::serve(server, desktop).await;
            });
        })
    }

    fn serve(&self, channel: Channel) {
        let server = ServerEnd::<Compositor>::from(channel);
        let desktop = self.clone();
        self.keep(async move {
            let _ = compositor::serve(server, desktop).await;
        });
    }

    fn keep(&self, task: impl Future<Output = ()> + 'static) {
        self.shared.connections.borrow_mut().push(exec::spawn(task));
    }

    fn open(&self, title: &str) -> ClientEnd<Surface> {
        let (client, server) = synordel_idl::pair::<Surface>().expect("emulated kernel");
        let connection = server.into_connection();
        let window = Rc::new(TestWindow {
            events: RefCell::new(Some(connection.events())),
            state: RefCell::new(self.state.borrow().clone()),
            title: RefCell::new(title.into()),
            subtitle: RefCell::default(),
            object: Cell::new(None),
            cursor: Cell::new(CursorShape::Default),
            buffers: RefCell::default(),
            screen: RefCell::new(None),
            commits: Cell::new(0),
            open: Cell::new(true),
            visible: Cell::new(true),
            shared: self.shared.clone(),
        });
        self.shared.windows.borrow_mut().push(window.clone());
        let shared = self.shared.clone();
        self.keep(async move {
            let _ = surface::serve(connection, Served(window.clone())).await;
            window.open.set(false);
            shared.changed.notify_all();
        });
        self.shared.changed.notify_all();
        client
    }

    /// Changes the look of all windows, as the settings do.
    pub fn configure(&self, change: impl Fn(&mut State)) {
        change(&mut self.state.borrow_mut());
        for window in self.shared.windows.borrow().iter() {
            window.configure(&change);
        }
    }

    fn layer(&self, id: u32) -> Result<Rc<TestWindow>, ShellError> {
        let windows = self.shared.windows.borrow();
        let index = (id as usize).wrapping_sub(1);
        windows.get(index).cloned().ok_or(ShellError::NoSuchWindow)
    }

    fn resize(&self, id: u32, size: Size) -> Result<(), ShellError> {
        let scale = self.state.borrow().scale;
        self.layer(id)?.configure(|state| {
            state.size = Size {
                width: size.width * scale / 100,
                height: size.height * scale / 100,
            }
        });
        Ok(())
    }

    /// The next window that was opened, as soon as it shows a picture.
    pub async fn window(&self) -> Rc<TestWindow> {
        let index = self.shared.seen.get();
        self.shared.seen.set(index + 1);
        self.wait("a window with a picture", || {
            let window = self.shared.windows.borrow().get(index)?.clone();
            (window.commits.get() > 0).then_some(window)
        })
        .await
    }

    async fn wait<T>(&self, what: &str, done: impl Fn() -> Option<T>) -> T {
        let waiting = async {
            loop {
                if let Some(value) = done() {
                    return value;
                }
                self.shared.changed.notified().await;
            }
        };
        let result = timeout(PATIENCE, waiting).await;
        result.unwrap_or_else(|_| panic!("there never was {what}"))
    }

    /// Ends all connections at once, as if the compositor had crashed. The
    /// next connection reaches a new one.
    pub fn crash(&self) {
        for connection in self.shared.connections.take() {
            connection.cancel();
        }
        for window in self.shared.windows.borrow().iter() {
            window.events.take();
        }
    }

    pub fn clipboard(&self) -> String {
        self.shared.clipboard.borrow().clone()
    }

    pub fn set_clipboard(&self, text: &str) {
        self.shared.clipboard.replace(text.into());
    }
}

impl compositor::Server for Desktop {
    async fn create_surface(
        &self,
        _: &compositor::Context,
        options: compositor::Options,
    ) -> Result<ClientEnd<Surface>, compositor::SurfaceError> {
        Ok(self.open(&options.title))
    }
}

/// A popup is a window like any other here; there is nothing to focus.
impl chooser::Server for Desktop {
    async fn create(
        &self,
        _: &chooser::Context,
        component: String,
        _: u64,
        _: Rect,
        size: Size,
    ) -> Result<ClientEnd<Surface>, chooser::ChooserError> {
        let surface = self.open(&std::format!("chooser:{component}"));
        let id = self.shared.windows.borrow().len() as u32;
        self.resize(id, size)
            .map_err(|_| chooser::ChooserError::NoWindow)?;
        Ok(surface)
    }

    async fn focus_object(&self, _: &chooser::Context, _: ObjectId) -> bool {
        false
    }
}

/// Layers and their look. There are no windows of others.
impl shell_control::Server for Desktop {
    async fn create_layer(
        &self,
        _: &ShellContext,
        _: shell_control::Layer,
        _: shell_control::Edge,
        size: Size,
    ) -> Result<shell_control::CreateLayerResult, ShellError> {
        let surface = self.open("");
        let id = self.shared.windows.borrow().len() as u32;
        self.resize(id, size)?;
        Ok(shell_control::CreateLayerResult { id, surface })
    }

    async fn set_layer_visible(
        &self,
        _: &ShellContext,
        id: u32,
        visible: bool,
    ) -> Result<(), ShellError> {
        self.layer(id)?.visible.set(visible);
        self.shared.changed.notify_all();
        Ok(())
    }

    async fn resize_layer(&self, _: &ShellContext, id: u32, size: Size) -> Result<(), ShellError> {
        self.resize(id, size)
    }

    async fn windows(&self, _: &ShellContext) -> Vec<shell_control::Window> {
        Vec::new()
    }

    async fn focus(&self, _: &ShellContext, _: u64) -> Result<(), ShellError> {
        Err(ShellError::NoSuchWindow)
    }

    async fn minimize(&self, _: &ShellContext, _: u64, _: bool) -> Result<(), ShellError> {
        Err(ShellError::NoSuchWindow)
    }

    async fn maximize(&self, _: &ShellContext, _: u64, _: bool) -> Result<(), ShellError> {
        Err(ShellError::NoSuchWindow)
    }

    async fn close(&self, _: &ShellContext, _: u64) -> Result<(), ShellError> {
        Err(ShellError::NoSuchWindow)
    }

    async fn discard(&self, _: &ShellContext, _: u64) -> Result<(), ShellError> {
        Err(ShellError::NoSuchWindow)
    }

    async fn set_context(&self, _: &ShellContext, _: u32) -> Result<(), ShellError> {
        Ok(())
    }

    async fn move_to_context(&self, _: &ShellContext, _: u64, _: u32) -> Result<(), ShellError> {
        Err(ShellError::NoSuchWindow)
    }

    async fn set_theme(&self, _: &ShellContext, theme: Theme) {
        self.configure(|state| state.theme = theme);
    }

    async fn set_locale(&self, _: &ShellContext, locale: String, _: String) {
        self.configure(|state| state.locale = locale.clone());
    }

    async fn set_scale(&self, _: &ShellContext, percent: u32) -> Result<(), ShellError> {
        self.configure(|state| state.scale = percent);
        Ok(())
    }

    async fn set_motion(&self, _: &ShellContext, enabled: bool) {
        self.configure(|state| state.motion = enabled);
    }

    async fn place_window(
        &self,
        _: &ShellContext,
        _: String,
        _: u64,
        _: shell_control::WindowPlace,
    ) {
    }

    async fn set_key_repeat(&self, _: &ShellContext, _: u32, _: u32) -> Result<(), ShellError> {
        Ok(())
    }

    async fn screenshot(&self, _: &ShellContext) -> shell_control::ScreenshotResult {
        let (image, size, stride) = blank();
        shell_control::ScreenshotResult {
            image,
            size,
            stride,
        }
    }

    async fn thumbnail(
        &self,
        _: &ShellContext,
        _: u64,
        _: Size,
    ) -> Result<shell_control::ThumbnailResult, ShellError> {
        Err(ShellError::NoSuchWindow)
    }
}

/// One black pixel: there is no whole screen.
fn blank() -> (Memory, Size, u32) {
    let memory = Memory::create(4).expect("memory");
    let size = Size {
        width: 1,
        height: 1,
    };
    (memory, size, 4)
}

struct Buffer {
    mapping: Mapping,
    width: u32,
    height: u32,
    stride: u32,
}

/// A surface as the test sees it.
pub struct TestWindow {
    /// `None` after the end of the connection, which this would keep open.
    events: RefCell<Option<surface::EventSender>>,
    state: RefCell<State>,
    title: RefCell<String>,
    subtitle: RefCell<String>,
    object: Cell<Option<ObjectId>>,
    cursor: Cell<CursorShape>,
    buffers: RefCell<BTreeMap<u32, Buffer>>,
    /// Put together from the damaged areas only.
    screen: RefCell<Option<Image>>,
    commits: Cell<u32>,
    open: Cell<bool>,
    visible: Cell<bool>,
    shared: Rc<Shared>,
}

impl TestWindow {
    pub fn title(&self) -> String {
        self.title.borrow().clone()
    }

    pub fn subtitle(&self) -> String {
        self.subtitle.borrow().clone()
    }

    pub fn object(&self) -> Option<ObjectId> {
        self.object.get()
    }

    /// For layers.
    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    pub fn cursor(&self) -> CursorShape {
        self.cursor.get()
    }

    /// Number of pictures shown so far.
    pub fn commits(&self) -> u32 {
        self.commits.get()
    }

    /// The surface as the user sees it.
    pub fn image(&self) -> Image {
        self.screen.borrow().clone().expect("no picture yet")
    }

    /// Waits until something has happened. On a busy host the only safe way to
    /// see the effect of an input.
    pub async fn until(&self, what: &str, happened: impl Fn(&TestWindow) -> bool) {
        let waiting = async {
            while !happened(self) {
                self.shared.changed.notified().await;
            }
        };
        let result = timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "it never came to this: {what}");
    }

    /// Waits until the component has not drawn anything for a while. A title or
    /// an answer is there before the picture that belongs to it, on a busy host
    /// long before.
    pub async fn settle(&self) {
        const ROUNDS: u32 = 4;
        let start = Instant::now();
        let mut before = self.commits.get();
        let mut calm = 0;
        while calm < ROUNDS {
            assert!(
                start.elapsed() < PATIENCE,
                "the picture never comes to rest"
            );
            sleep(Duration::from_millis(120)).await;
            let now = self.commits.get();
            calm = if now == before { calm + 1 } else { 0 };
            before = now;
        }
    }

    fn send(&self, event: impl FnOnce(&surface::EventSender) -> Result<(), SendError>) {
        // A component that has ended sees nothing any more.
        if let Some(events) = &*self.events.borrow() {
            let _ = event(events);
        }
    }

    pub fn configure(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.borrow_mut());
        let state = self.state.borrow().clone();
        self.send(|events| events.configure(&state));
    }

    /// Presses and releases a key, given as USB usage and the text it makes.
    pub fn key(&self, usage: u16, text: &str, control: bool, shift: bool) {
        for down in [true, false] {
            let event = KeyEvent {
                usage,
                down,
                repeat: false,
                text: if down { text.into() } else { String::new() },
                shift,
                control,
                alt: false,
                super_key: false,
            };
            self.send(|events| events.key(&event));
        }
    }

    pub fn type_text(&self, text: &str) {
        for c in text.chars() {
            self.key(0x64, c.encode_utf8(&mut [0; 4]), false, false);
        }
    }

    /// Clicks with the left button at a position in device pixels.
    pub fn click(&self, x: i32, y: i32) {
        let event = |kind, clicks| PointerEvent {
            kind,
            x,
            y,
            button: 0,
            clicks,
            wheel_x: 0,
            wheel_y: 0,
        };
        self.send(|events| events.pointer(event(PointerKind::Move, 0)));
        self.send(|events| events.pointer(event(PointerKind::Down, 1)));
        self.send(|events| events.pointer(event(PointerKind::Up, 1)));
    }

    /// The user closes the window.
    pub fn request_close(&self) {
        self.send(|events| events.close_requested());
    }

    /// Waits until the component has given the surface back.
    pub async fn closed(&self) {
        self.until("the window is closed", |window| !window.open.get())
            .await;
    }
}

struct Served(Rc<TestWindow>);

impl surface::Server for Served {
    async fn state(&self, _: &surface::Context) -> State {
        self.0.state.borrow().clone()
    }

    async fn attach_buffer(
        &self,
        _: &surface::Context,
        buffer: Memory,
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<u32, SurfaceError> {
        let mapping = buffer
            .map(Access::Read)
            .map_err(|_| SurfaceError::BadBuffer)?;
        if width * 4 > stride || mapping.len() < (stride * height) as usize {
            return Err(SurfaceError::BadBuffer);
        }
        let mut buffers = self.0.buffers.borrow_mut();
        let id = buffers.last_key_value().map_or(1, |(id, _)| id + 1);
        buffers.insert(
            id,
            Buffer {
                mapping,
                width,
                height,
                stride,
            },
        );
        Ok(id)
    }

    async fn detach_buffer(&self, _: &surface::Context, buffer: u32) -> Result<(), SurfaceError> {
        let removed = self.0.buffers.borrow_mut().remove(&buffer);
        removed.map(drop).ok_or(SurfaceError::BadBuffer)
    }

    async fn commit(
        &self,
        _: &surface::Context,
        buffer: u32,
        damage: Vec<Rect>,
    ) -> Result<(), SurfaceError> {
        {
            let buffers = self.0.buffers.borrow();
            let buffer = buffers.get(&buffer).ok_or(SurfaceError::BadBuffer)?;
            let mut screen = self.0.screen.borrow_mut();
            let fits =
                |image: &Image| (image.width(), image.height()) == (buffer.width, buffer.height);
            if !screen.as_ref().is_some_and(fits) {
                *screen = Some(Image::new(buffer.width, buffer.height));
            }
            let screen = screen.as_mut().expect("set above");
            let mut canvas = screen.canvas();
            let pixels = buffer.mapping.as_slice();
            let source = ImageRef::from_bytes(pixels, buffer.width, buffer.height, buffer.stride);
            let source = source.ok_or(SurfaceError::BadBuffer)?;
            for r in damage {
                let area = synordel_ui::gfx::Rect::new(r.x, r.y, r.width as i32, r.height as i32);
                canvas.clipped(area, |canvas| canvas.copy_image(&source, 0, 0));
            }
        }
        self.0.commits.set(self.0.commits.get() + 1);
        self.0.shared.changed.notify_all();
        // As long as a picture takes on a display.
        sleep(Duration::from_millis(4)).await;
        Ok(())
    }

    async fn set_title(&self, _: &surface::Context, title: String) {
        self.0.title.replace(title);
        self.0.shared.changed.notify_all();
    }

    async fn set_subtitle(&self, _: &surface::Context, text: String) {
        self.0.subtitle.replace(text);
        self.0.shared.changed.notify_all();
    }

    async fn set_object(&self, _: &surface::Context, object: Option<ObjectId>, _: String) {
        self.0.object.set(object);
        self.0.shared.changed.notify_all();
    }

    async fn set_cursor(&self, _: &surface::Context, shape: CursorShape) {
        self.0.cursor.set(shape);
    }

    async fn create_popup(
        &self,
        _: &surface::Context,
        _: Rect,
        _: Size,
    ) -> Result<ClientEnd<Surface>, SurfaceError> {
        Err(SurfaceError::BadState)
    }

    async fn copy(&self, _: &surface::Context, text: String) {
        self.0.shared.clipboard.replace(text);
        self.0.shared.changed.notify_all();
    }

    async fn paste(&self, _: &surface::Context) -> Option<String> {
        Some(self.0.shared.clipboard.borrow().clone())
    }

    async fn copy_large(&self, _: &surface::Context, text: LargeText) -> Result<(), SurfaceError> {
        let mut bytes = std::vec![0; text.length as usize];
        let read = text.text.read(0, &mut bytes);
        read.map_err(|_| SurfaceError::BadBuffer)?;
        let text = String::from_utf8(bytes).map_err(|_| SurfaceError::BadBuffer)?;
        self.0.shared.clipboard.replace(text);
        self.0.shared.changed.notify_all();
        Ok(())
    }

    async fn paste_large(&self, _: &surface::Context) -> Option<LargeText> {
        let text = self.0.shared.clipboard.borrow().clone();
        if text.is_empty() {
            return None;
        }
        let memory = Memory::create(text.len()).ok()?;
        memory.write(0, text.as_bytes()).ok()?;
        Some(LargeText {
            text: memory,
            length: text.len() as u64,
        })
    }
}

/// Writes a picture as `build/<folder>/<name>.png` below the root of the
/// repository, to look at it.
pub fn save(image: &Image, folder: &str, name: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build");
    let folder = root.join(folder);
    std::fs::create_dir_all(&folder).expect("folder for pictures");
    let file = std::fs::File::create(folder.join(name).with_extension("png")).expect("file");
    let mut encoder = png::Encoder::new(file, image.width(), image.height());
    encoder.set_color(png::ColorType::Rgb);
    let pixels = image.pixels().iter();
    let bytes: Vec<u8> = pixels
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    let mut writer = encoder.write_header().expect("picture");
    writer.write_image_data(&bytes).expect("picture");
}
