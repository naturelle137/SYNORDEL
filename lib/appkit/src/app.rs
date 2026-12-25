//! Start of an application, from its grants to its window.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::{Cell, RefCell};
use core::fmt;

use synordel_contracts::common::{ObjectId, Rect, Size};
use synordel_contracts::compositor::shell_control::{Edge, Layer};
use synordel_contracts::compositor::{
    Chooser, Compositor, Returns, ShellControl, Surface, SurfaceRole, compositor,
};
use synordel_contracts::storage::DataObject;
use synordel_idl::{CallError, ClientEnd, Contract};
use synordel_rt::time::{Duration, Instant, timeout, unix_time};
use synordel_rt::{Startup, error};
use synordel_ui::{App, Time, Ui};

use crate::fonts::FontFiles;
use crate::link::{Connections, Link};
use crate::surface::{Appearance, Details, Opener, TITLE_LIMIT, Window};

/// Why an application could not start; the reason is in the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// A font grant is missing or damaged.
    Fonts,
    /// The compositor gave no surface.
    Surface,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Failure::Fonts => "the interface fonts are missing",
            Failure::Surface => "there is no surface to draw on",
        })
    }
}

impl core::error::Error for Failure {}

/// First size and properties of a window. Sizes are logical pixels.
#[derive(Clone, Debug)]
pub struct WindowOptions {
    /// Until [`App::title`] says something else.
    pub title: String,
    pub icon: String,
    pub size: (u32, u32),
    pub min_size: (u32, u32),
    pub resizable: bool,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            title: String::new(),
            icon: "component".into(),
            size: (960, 640),
            min_size: (480, 320),
            resizable: true,
        }
    }
}

/// Lets an application change its own window while it runs.
#[derive(Clone, Default)]
pub struct WindowHandle(Rc<RefCell<Details>>);

impl WindowHandle {
    /// Text behind the title, such as "Version 7 · saved".
    pub fn set_subtitle(&self, text: &str) {
        let mut details = self.0.borrow_mut();
        let text: String = text.chars().take(TITLE_LIMIT).collect();
        if details.subtitle != text {
            if let Some(surface) = &details.surface {
                // If the surface is gone, the next one gets it.
                let _ = surface.set_subtitle(&text);
            }
            details.subtitle = text;
        }
    }

    /// The window shows another object now.
    pub fn set_object(&self, object: Option<ObjectId>, icon: &str) {
        let mut details = self.0.borrow_mut();
        details.object = Some((object, icon.into()));
        if let Some(surface) = &details.surface {
            let _ = surface.set_object(object, icon);
        }
    }
}

/// What an application gets from the system: connections to the services of
/// its manifest, fonts, and its window.
pub struct Kit {
    startup: Startup,
    fonts: FontFiles,
    connections: Connections,
    window: WindowHandle,
    ready: Cell<bool>,
    /// Set this while the application is made.
    pub options: WindowOptions,
}

impl Kit {
    /// For programs that open their surfaces themselves, see [`run_layer`].
    pub fn new(startup: Startup) -> Result<Kit, Failure> {
        let fonts = FontFiles::take(&startup).ok_or(Failure::Fonts)?;
        Ok(Kit {
            startup,
            fonts,
            connections: Connections::default(),
            window: WindowHandle::default(),
            ready: Cell::new(false),
            options: WindowOptions::default(),
        })
    }

    pub fn startup(&self) -> &Startup {
        &self.startup
    }

    /// Connection to the service behind a grant of the manifest.
    pub fn link<C: Contract>(&self, grant: &str) -> Link<C> {
        self.connections.link(&self.startup, grant)
    }

    /// The object the user has chosen, if the application was started with one.
    pub fn document(&self) -> Option<Link<DataObject>> {
        // The grant comes with a ready connection; the link opens its own ones.
        let given = self.startup.take_client::<DataObject>("document").is_ok();
        given.then(|| self.link("document"))
    }

    pub fn connections(&self) -> &Connections {
        &self.connections
    }

    pub fn window(&self) -> &WindowHandle {
        &self.window
    }
}

/// Runs an application in a window until the user closes it:
///
/// ```ignore
/// #[synordel_rt::main]
/// async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_appkit::Failure> {
///     synordel_appkit::run(startup, |kit| Notes::new(kit)).await
/// }
/// ```
///
/// Needs the grants `compositor` and those of [`crate::FONTS`].
pub async fn run<A: App>(
    startup: Startup,
    make: impl FnOnce(&mut Kit) -> A,
) -> Result<(), Failure> {
    let mut kit = Kit::new(startup)?;
    let app = make(&mut kit);
    let options = kit.options.clone();
    let compositor = kit.link::<Compositor>("compositor");
    let opener = opener(compositor, move |compositor, appearance| {
        let options = options.clone();
        async move {
            let (width, height) = options.size;
            let request = compositor::Options {
                title: appearance.title,
                role: match options.resizable {
                    true => SurfaceRole::Window,
                    false => SurfaceRole::Dialog,
                },
                size: appearance.size.unwrap_or(Size { width, height }),
                min_size: Size {
                    width: options.min_size.0,
                    height: options.min_size.1,
                },
                icon: options.icon,
                object: None,
                returns: match (appearance.returns, appearance.focused) {
                    (false, _) => Returns::No,
                    (true, false) => Returns::Behind,
                    (true, true) => Returns::InFront,
                },
            };
            compositor.create_surface(&request).await
        }
    });
    let title = kit.options.title.clone();
    let details = kit.window.0.clone();
    let window = Window::open(kit.startup.clone(), opener, title, details);
    let window = window.await.ok_or(Failure::Surface)?;
    show(&kit, window, app).await.map(drop)
}

/// How long the connection of a compositor that has ended may stay open after
/// that of a surface.
const CLOSING: Duration = Duration::from_millis(200);
/// How long a layer waits for the one before it.
const ORDER: Duration = Duration::from_secs(2);

/// Opens a surface with `create`, again after every restart of the compositor.
fn opener<C, E, F>(link: Link<C>, create: impl Fn(C::Client, Appearance) -> F + 'static) -> Opener
where
    C: Contract,
    E: fmt::Debug + 'static,
    F: Future<Output = Result<ClientEnd<Surface>, CallError<E>>> + 'static,
{
    let create = Rc::new(create);
    let last: Rc<RefCell<Option<C::Client>>> = Rc::default();
    Box::new(move |appearance: Appearance| {
        let (link, create, last) = (link.clone(), create.clone(), last.clone());
        Box::pin(async move {
            let before = last.take();
            if let Some(before) = before
                && timeout(CLOSING, before.as_ref().disconnected())
                    .await
                    .is_err()
            {
                // The compositor is there and has closed only this surface.
                return None;
            }
            loop {
                let client = link.client().await?;
                last.replace(Some(client.clone()));
                match create(client, appearance.clone()).await {
                    Ok(surface) => return Some(surface.into_client()),
                    Err(error) if error.is_disconnected() => continue,
                    Err(error) => {
                        error!("cannot open a surface: {error:?}");
                        return None;
                    }
                }
            }
        })
    })
}

async fn show<A: App>(kit: &Kit, mut window: Window, app: A) -> Result<A, Failure> {
    let fonts = kit.fonts.load().ok_or(Failure::Fonts)?;
    let time = Time {
        monotonic: core::time::Duration::from_nanos(Instant::now().0),
        wall: unix_time(),
    };
    let ui = Ui::new(app, fonts, window.state(), time);
    if !kit.ready.replace(true) {
        kit.startup.ready();
    }
    Ok(synordel_ui::run(ui, &mut window).await)
}

/// Place of a part of the desktop, see `ShellControl.create_layer`.
#[derive(Clone, Copy, Debug)]
pub struct LayerOptions {
    pub layer: Layer,
    pub edge: Edge,
    /// Logical pixels: the thickness for edges, both for `Center`.
    pub size: (u32, u32),
    pub visible: bool,
}

struct LayerState {
    id: Option<u32>,
    options: LayerOptions,
    /// Connection the layer belongs to.
    connection: Option<<ShellControl as Contract>::Client>,
    /// Layer that is made before this one.
    before: Option<LayerHandle>,
}

/// Shows, hides and resizes a layer while it runs, also across restarts of the
/// compositor.
#[derive(Clone)]
pub struct LayerHandle {
    shell: Link<ShellControl>,
    state: Rc<RefCell<LayerState>>,
    details: Rc<RefCell<Details>>,
}

impl LayerHandle {
    pub fn new(shell: &Link<ShellControl>, options: LayerOptions) -> LayerHandle {
        LayerHandle {
            shell: shell.clone(),
            state: Rc::new(RefCell::new(LayerState {
                id: None,
                options,
                connection: None,
                before: None,
            })),
            details: Rc::default(),
        }
    }

    /// Makes this layer after `other`, also when the compositor has restarted:
    /// bars take their edge from the room that earlier ones have left.
    pub fn after(self, other: &LayerHandle) -> LayerHandle {
        self.state.borrow_mut().before = Some(other.clone());
        self
    }

    /// Completes when a picture of the layer is on screen, or would be if it
    /// were visible.
    pub async fn shown(&self) {
        loop {
            let changed = {
                let details = self.details.borrow();
                if details.shown {
                    return;
                }
                details.changed.clone()
            };
            changed.notified().await;
        }
    }

    /// Whether the layer exists on a connection that lasts.
    fn exists(&self) -> bool {
        let state = self.state.borrow();
        let lasts =
            |client: &<ShellControl as Contract>::Client| !client.as_ref().is_disconnected();
        state.connection.as_ref().is_some_and(lasts)
    }

    async fn wait_for_existence(&self) {
        let changed = self.details.borrow().changed.clone();
        while !self.exists() {
            changed.notified().await;
        }
    }

    pub fn is_visible(&self) -> bool {
        self.state.borrow().options.visible
    }

    /// Number for `ShellControl`, once the layer exists.
    pub fn id(&self) -> Option<u32> {
        self.state.borrow().id
    }

    pub async fn set_visible(&self, visible: bool) {
        self.state.borrow_mut().options.visible = visible;
        let Some(id) = self.id() else {
            return;
        };
        let answer = self
            .shell
            .call(|shell| async move { shell.set_layer_visible(id, visible).await });
        // A new layer after a restart gets the state from `open`.
        let _ = answer.await;
    }

    pub async fn resize(&self, width: u32, height: u32) {
        self.state.borrow_mut().options.size = (width, height);
        let Some(id) = self.id() else {
            return;
        };
        let size = Size { width, height };
        let answer = self
            .shell
            .call(|shell| async move { shell.resize_layer(id, size).await });
        let _ = answer.await;
    }

    fn opener(&self) -> Opener {
        let (state, details) = (self.state.clone(), self.details.clone());
        opener(self.shell.clone(), move |shell, _| {
            let (state, details) = (state.clone(), details.clone());
            async move {
                let before = state.borrow().before.clone();
                if let Some(before) = before {
                    // One that cannot be made does not hold up the others.
                    let _ = timeout(ORDER, before.wait_for_existence()).await;
                }
                let LayerOptions {
                    layer, edge, size, ..
                } = state.borrow().options;
                let size = Size {
                    width: size.0,
                    height: size.1,
                };
                let created = shell.create_layer(layer, edge, size).await?;
                {
                    let mut state = state.borrow_mut();
                    state.id = Some(created.id);
                    state.connection = Some(shell.clone());
                }
                details.borrow().changed.notify_all();
                // Overlays are hidden at first, everything else is visible.
                let visible = state.borrow().options.visible;
                if visible != (layer != Layer::Overlay) {
                    shell.set_layer_visible(created.id, visible).await?;
                }
                Ok(created.surface)
            }
        })
    }
}

/// Runs a part of the desktop on a layer, for the shell. Several of them run
/// next to each other in one component with `join`; they share the [`Kit`].
pub async fn run_layer<A: App>(kit: &Kit, layer: &LayerHandle, app: A) -> Result<A, Failure> {
    let details = layer.details.clone();
    let window = Window::open(kit.startup.clone(), layer.opener(), String::new(), details);
    let window = window.await.ok_or(Failure::Surface)?;
    show(kit, window, app).await
}

/// Runs a small view beside a part of the desktop, for example a label next to
/// a bar. `anchor` and `size` are device pixels, see `Surface.create_popup`. It
/// ends with the layer; dropping the future closes it.
pub async fn run_popup<A: App>(
    kit: &Kit,
    layer: &LayerHandle,
    anchor: Rect,
    size: Size,
    app: A,
) -> Result<A, Failure> {
    let parent = layer.details.borrow().surface.clone();
    let parent = RefCell::new(Some(parent.ok_or(Failure::Surface)?));
    let opener: Opener = Box::new(move |_| {
        // Once: after a restart of the compositor nobody points there any more.
        let parent = parent.take();
        Box::pin(async move {
            let surface = parent?.create_popup(anchor, size).await.ok()?;
            Some(surface.into_client())
        })
    });
    let details = Rc::default();
    let window = Window::open(kit.startup.clone(), opener, String::new(), details);
    let window = window.await.ok_or(Failure::Surface)?;
    show(kit, window, app).await
}

/// Runs a choice in a popup of the window of another component, see
/// `synordel.desktop.Chooser`. `anchor` is in device pixels of that window,
/// `size` in logical ones. It ends when the application closes or the surface
/// goes away; dropping the future takes it off the screen.
pub async fn run_chooser<A: App>(
    kit: &Kit,
    chooser: &Link<Chooser>,
    (component, instance): (&str, u64),
    anchor: Rect,
    (width, height): (u32, u32),
    app: A,
) -> Result<A, Failure> {
    let compositor = chooser.client().await.ok_or(Failure::Surface)?;
    let size = Size { width, height };
    let request = RefCell::new(Some((compositor, String::from(component))));
    let opener: Opener = Box::new(move |_| {
        // Once: after a restart of the compositor the window is another one.
        let request = request.take();
        Box::pin(async move {
            let (compositor, component) = request?;
            let surface = compositor.create(&component, instance, anchor, size).await;
            Some(surface.ok()?.into_client())
        })
    });
    let details = Rc::default();
    let window = Window::open(kit.startup.clone(), opener, String::new(), details);
    let window = window.await.ok_or(Failure::Surface)?;
    show(kit, window, app).await
}
