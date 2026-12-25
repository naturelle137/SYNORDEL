//! The whole component on the emulated kernel, between a display, input and
//! clients that are played here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_contracts::common::{Rect, Size, Value};
use synordel_contracts::compositor::compositor::{Client as Windows, Options};
use synordel_contracts::compositor::shell_control::{self, Client as Shell, Edge, Layer};
use synordel_contracts::compositor::surface::{self, Client as Surface, SurfaceError};
use synordel_contracts::compositor::{Compositor, ShellControl};
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{self, DisplayError, Mode};
use synordel_contracts::input::{Sink, sink};
use synordel_contracts::{CallError, Connection};
use synordel_rt::exec::{self, block_on};
use synordel_rt::sync::Notify;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, Instant, sleep, timeout};
use synordel_rt::{Access, Channel, Mapping, Memory, Rights};

/// Width and height, or x and y.
type Pair = (u32, u32);

/// A display that keeps the picture it was shown.
struct Screen {
    mode: Cell<Mode>,
    pixels: RefCell<Vec<u32>>,
    buffer: RefCell<Option<Mapping>>,
    /// Pictures and areas shown.
    presented: Cell<u32>,
    area: Cell<u64>,
    changed: Notify,
    events: RefCell<Option<display::EventSender>>,
    task: RefCell<Option<exec::JoinHandle<()>>>,
    /// Number of the buffer that `buffer` maps.
    current: Cell<u32>,
    detached: Cell<u32>,
    connections: Cell<u32>,
    /// The driver is not there: connections end at once.
    absent: Cell<bool>,
    /// Takes a pointer: its size, hot spot and position.
    hardware_pointer: Cell<bool>,
    pointer: Cell<(Pair, Pair, Pair)>,
}

struct Server(Rc<Screen>);

impl display::Server for Server {
    async fn mode(&self, _: &display::Context) -> Mode {
        self.0.mode.get()
    }

    async fn modes(&self, _: &display::Context) -> Vec<Mode> {
        vec![self.0.mode.get()]
    }

    async fn set_mode(&self, _: &display::Context, mode: Mode) -> Result<(), DisplayError> {
        self.0.mode.set(mode);
        Ok(())
    }

    async fn attach_buffer(
        &self,
        _: &display::Context,
        buffer: Memory,
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<u32, DisplayError> {
        let mode = self.0.mode.get();
        assert_eq!((width, height), (mode.width, mode.height));
        assert!(stride >= width * 4 && stride.is_multiple_of(64));
        self.0
            .buffer
            .replace(Some(buffer.map(Access::Read).unwrap()));
        self.0.pixels.replace(vec![0; (width * height) as usize]);
        self.0.current.set(self.0.current.get() + 1);
        Ok(self.0.current.get())
    }

    async fn present(
        &self,
        _: &display::Context,
        buffer: u32,
        damage: Vec<Rect>,
    ) -> Result<(), DisplayError> {
        assert_eq!(buffer, self.0.current.get());
        let screen = &self.0;
        let mode = screen.mode.get();
        let stride = (mode.width * 4).next_multiple_of(64) as usize / 4;
        let buffer = screen.buffer.borrow();
        let source = buffer.as_ref().unwrap().as_slice_of::<u32>();
        let mut pixels = screen.pixels.borrow_mut();
        for rect in &damage {
            assert!(rect.x >= 0 && rect.y >= 0);
            for y in rect.y as usize..(rect.y as u32 + rect.height) as usize {
                for x in rect.x as usize..(rect.x as u32 + rect.width) as usize {
                    pixels[y * mode.width as usize + x] = source[y * stride + x] & 0xff_ffff;
                }
            }
            screen
                .area
                .set(screen.area.get() + u64::from(rect.width) * u64::from(rect.height));
        }
        screen.presented.set(screen.presented.get() + 1);
        screen.changed.notify_all();
        Ok(())
    }

    async fn detach_buffer(&self, _: &display::Context, buffer: u32) -> Result<(), DisplayError> {
        assert!(buffer <= self.0.current.get());
        self.0.detached.set(self.0.detached.get() + 1);
        Ok(())
    }

    async fn set_cursor(
        &self,
        _: &display::Context,
        image: Memory,
        width: u32,
        height: u32,
        hot_x: u32,
        hot_y: u32,
    ) -> Result<(), DisplayError> {
        if !self.0.hardware_pointer.get() {
            return Err(DisplayError::Unsupported);
        }
        let mut pixels = vec![0; (width * height * 4) as usize];
        image.read(0, &mut pixels).unwrap();
        let (_, _, position) = self.0.pointer.get();
        self.0
            .pointer
            .set(((width, height), (hot_x, hot_y), position));
        self.0.changed.notify_all();
        Ok(())
    }

    async fn move_cursor(&self, _: &display::Context, x: u32, y: u32) {
        let (size, hot, _) = self.0.pointer.get();
        self.0.pointer.set((size, hot, (x, y)));
        self.0.changed.notify_all();
    }
}

impl Screen {
    fn new(width: u32, height: u32) -> Rc<Screen> {
        Rc::new(Screen {
            mode: Cell::new(Mode {
                width,
                height,
                refresh_millihertz: 0,
            }),
            pixels: RefCell::default(),
            buffer: RefCell::default(),
            presented: Cell::new(0),
            area: Cell::new(0),
            changed: Notify::new(),
            events: RefCell::default(),
            task: RefCell::default(),
            current: Cell::new(0),
            detached: Cell::new(0),
            connections: Cell::new(0),
            absent: Cell::new(false),
            hardware_pointer: Cell::new(false),
            pointer: Cell::default(),
        })
    }

    fn connect(self: &Rc<Self>, channel: Channel) {
        if self.absent.get() {
            return;
        }
        self.connections.set(self.connections.get() + 1);
        let connection = Connection::<Display>::from(channel);
        self.events.replace(Some(connection.events()));
        let server = Server(self.clone());
        self.task.replace(Some(exec::spawn(async move {
            let _ = display::serve(connection, server).await;
        })));
    }

    fn at(&self, x: u32, y: u32) -> u32 {
        self.pixels.borrow()[(y * self.mode.get().width + x) as usize]
    }

    /// The driver ends without a word.
    fn crash(&self) {
        self.events.take();
        self.task.take().unwrap().cancel();
        self.buffer.take();
    }

    async fn until(&self, what: &str, condition: impl Fn(&Self) -> bool) {
        let waiting = async {
            while !condition(self) {
                self.changed.notified().await;
            }
        };
        let done = timeout(Duration::from_secs(60), waiting).await;
        assert!(done.is_ok(), "the display never shows {what}");
    }
}

struct Machine {
    screen: Rc<Screen>,
    compositor: Component,
}

async fn start() -> Machine {
    start_with(Screen::new(800, 600), None).await
}

/// `driver`: the display of a driver of its own, besides that of the firmware.
async fn start_with(screen: Rc<Screen>, driver: Option<Rc<Screen>>) -> Machine {
    let mut builder = Builder::new();
    for name in ["inter-regular", "inter-medium"] {
        let path = format!(
            "{}/../../brand/generated/fonts/{name}.ttf",
            env!("CARGO_MANIFEST_DIR")
        );
        let data = std::fs::read(path).unwrap();
        let memory = Memory::create(data.len()).unwrap();
        memory.write(0, &data).unwrap();
        builder = builder
            .capability(&format!("font/{name}"), memory)
            .argument(&format!("font/{name}.size"), Value::Int(data.len() as i64));
    }
    let display = screen.clone();
    builder = builder.connection("display", move |channel| display.connect(channel));
    if let Some(driver) = driver {
        builder = builder.connection("display-virtio", move |channel| driver.connect(channel));
    }
    let compositor = builder.spawn("compositor", synordel_compositor::run);
    compositor.ready().await;
    Machine { screen, compositor }
}

/// A surface with one buffer of one colour.
struct Board {
    surface: Surface,
    size: Size,
    mapping: Mapping,
    buffer: u32,
}

impl Board {
    async fn new(surface: Surface) -> Board {
        let size = surface.state().await.unwrap().size;
        let memory = Memory::create((size.width * size.height * 4) as usize).unwrap();
        let mapping = memory.map(Access::ReadWrite).unwrap();
        let buffer = surface
            .attach_buffer(memory, size.width, size.height, size.width * 4)
            .await
            .unwrap();
        Board {
            surface,
            size,
            mapping,
            buffer,
        }
    }

    async fn show(&mut self, color: u32) -> Result<(), CallError<SurfaceError>> {
        self.mapping.as_mut_slice_of::<u32>().fill(color);
        let everything = Rect {
            x: 0,
            y: 0,
            width: self.size.width,
            height: self.size.height,
        };
        self.surface.commit(self.buffer, &[everything]).await
    }
}

impl Machine {
    async fn background(&self, color: u32) -> (Shell, Board) {
        let shell = self.compositor.connect::<ShellControl>().unwrap();
        shell.set_motion(false).await.unwrap();
        let layer = shell
            .create_layer(Layer::Background, Edge::Fill, Size::default())
            .await
            .unwrap();
        let mut board = Board::new(layer.surface.into_client()).await;
        board.show(color).await.unwrap();
        (shell, board)
    }

    fn windows(&self) -> Windows {
        self.compositor.connect::<Compositor>().unwrap()
    }
}

async fn window(windows: &Windows, width: u32, height: u32) -> Board {
    let options = Options {
        title: "Fenster".into(),
        size: Size { width, height },
        ..Options::default()
    };
    let surface = windows.create_surface(&options).await.unwrap();
    Board::new(surface.into_client()).await
}

#[test]
fn from_the_start_to_a_window() {
    block_on(async {
        let machine = start().await;
        let screen = &machine.screen;
        // Only the line of the start was touched.
        screen
            .until("the line", |screen| screen.presented.get() > 0)
            .await;
        assert!(screen.area.get() < 1000);
        assert_eq!(screen.at(0, 0), 0);

        let (_shell, _background) = machine.background(0xff11_2233).await;
        // The reply came when it was on screen.
        assert_eq!(screen.at(0, 0), 0x11_2233);
        assert_eq!(screen.at(799, 599), 0x11_2233);

        let windows = machine.windows();
        let mut board = window(&windows, 300, 200).await;
        // Alpha has no meaning in a window.
        board.show(0x0044_5566).await.unwrap();
        assert_eq!(screen.at(400, 300), 0x44_5566);

        // Only what has changed is shown.
        screen.area.set(0);
        let change = Rect {
            x: 10,
            y: 10,
            width: 5,
            height: 5,
        };
        board.surface.commit(board.buffer, &[change]).await.unwrap();
        assert_eq!(screen.area.get(), 25);

        // The component ends, and with it the window.
        drop(board);
        screen
            .until("the background", |screen| screen.at(400, 300) == 0x11_2233)
            .await;
        assert_eq!(machine.compositor.terminate().await, 0);
    });
}

#[test]
fn a_huge_name_of_an_icon_does_not_hide_the_windows() {
    block_on(async {
        let machine = start().await;
        let (shell, _background) = machine.background(0xff00_0000).await;
        let windows = machine.windows();
        let options = Options {
            title: "Fenster".into(),
            icon: "x".repeat(65_000),
            size: Size {
                width: 200,
                height: 100,
            },
            ..Options::default()
        };
        let surface = windows.create_surface(&options).await.unwrap();
        let mut board = Board::new(surface.into_client()).await;
        board.show(0xff00_0001).await.unwrap();
        assert_eq!(shell.windows().await.unwrap()[0].icon, "");
        let set = |icon: &str| board.surface.set_object(None, icon);
        set(&"x".repeat(65_000)).unwrap();
        assert_eq!(shell.windows().await.unwrap()[0].icon, "");
        set("note").unwrap();
        // Another connection: nothing says which message is read first.
        while shell.windows().await.unwrap()[0].icon != "note" {
            sleep(Duration::from_millis(1)).await;
        }
    });
}

#[test]
fn pictures_keep_pace_with_the_display() {
    block_on(async {
        let machine = start().await;
        let (_shell, _background) = machine.background(0xff00_0000).await;
        let windows = machine.windows();
        let mut board = window(&windows, 200, 100).await;
        board.show(0xff00_0001).await.unwrap();
        let start = Instant::now();
        for color in 0..12 {
            board.show(0xff00_0000 + color).await.unwrap();
        }
        // Twelve pictures take eleven periods at least.
        let time = start.elapsed();
        assert!(time >= Duration::from_millis(180), "{time:?}");
        // Sent all at once they are not faster either, and none is lost.
        let everything = [Rect {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        }];
        let start = Instant::now();
        let flood = (0..10).map(|_| board.surface.commit(board.buffer, &everything));
        for result in exec::join_all(flood).await {
            result.unwrap();
        }
        assert!(start.elapsed() >= Duration::from_millis(145));

        // Nobody waits for a window that is not visible, but it is slow.
        let shell = &_shell;
        let id = shell.windows().await.unwrap()[0].id;
        shell.minimize(id, true).await.unwrap();
        let start = Instant::now();
        board.show(0xff00_0000).await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(190));
        // As soon as it is visible again it goes on. A busy computer can be late
        // once, but a picture that waits for its period is late each time.
        let mut fastest = Duration::MAX;
        for _ in 0..20 {
            shell.minimize(id, true).await.unwrap();
            board.show(0xff00_0000).await.unwrap();
            let waiting = async {
                sleep(Duration::from_millis(20)).await;
                shell.focus(id).await.unwrap();
            };
            let start = Instant::now();
            let (result, ()) = exec::join(board.show(0xff00_0000), waiting).await;
            result.unwrap();
            fastest = fastest.min(start.elapsed());
            if fastest < Duration::from_millis(150) {
                break;
            }
        }
        assert!(fastest < Duration::from_millis(150), "{fastest:?}");
    });
}

#[test]
fn survives_the_display() {
    block_on(async {
        let machine = start().await;
        let screen = &machine.screen;
        let (_shell, mut background) = machine.background(0xff11_2233).await;
        screen.crash();
        screen.pixels.borrow_mut().fill(0);
        // Everything is shown again, without help of the components.
        screen
            .until("the desktop again", |screen| {
                screen.at(700, 500) == 0x11_2233
            })
            .await;
        background.show(0xff44_5566).await.unwrap();
        assert_eq!(screen.at(700, 500), 0x44_5566);

        // The display wants another size.
        let mode = Mode {
            width: 1000,
            height: 500,
            refresh_millihertz: 0,
        };
        let mut events = background.surface.events();
        let sender = screen.events.borrow().clone().unwrap();
        sender.preferred_mode(mode).unwrap();
        let state = loop {
            match events.next().await.unwrap() {
                surface::Event::Configure { state } if state.size.width == 1000 => break state,
                _ => {}
            }
        };
        assert_eq!(state.size.height, 500);
        let mut background = Board::new(background.surface).await;
        background.show(0xff66_7788).await.unwrap();
        assert_eq!(screen.at(999, 499), 0x66_7788);
    });
}

fn mode(width: u32, height: u32) -> Mode {
    Mode {
        width,
        height,
        refresh_millihertz: 0,
    }
}

/// A component that draws every size it is told.
async fn follow(mut board: Board, color: u32) {
    let mut events = board.surface.events();
    while let Some(event) = events.next().await {
        if let surface::Event::Configure { state } = event
            && state.size != board.size
        {
            board = Board::new(board.surface).await;
            board.show(color).await.unwrap();
        }
    }
}

#[test]
fn a_new_size_keeps_the_connection_and_shows_no_half_picture() {
    block_on(async {
        let driver = Screen::new(800, 600);
        let firmware = Screen::new(640, 480);
        let machine = start_with(firmware.clone(), Some(driver.clone())).await;
        let (_shell, background) = machine.background(0xff11_2233).await;
        let follower = exec::spawn(follow(background, 0xff44_5566));
        assert_eq!(firmware.presented.get(), 0, "the driver is preferred");

        let shown = driver.presented.get();
        let sender = driver.events.borrow().clone().unwrap();
        sender.preferred_mode(mode(1000, 700)).unwrap();
        driver
            .until("the new size", |screen| {
                screen.presented.get() > shown && screen.mode.get().width == 1000
            })
            .await;
        // The first picture of the new size is complete.
        assert_eq!(driver.at(999, 699), 0x44_5566);
        assert_eq!(driver.at(10, 10), 0x44_5566);
        assert_eq!(driver.connections.get(), 1);
        assert_eq!(driver.detached.get(), 1);
        follower.cancel();
    });
}

#[test]
fn the_firmware_takes_over_until_the_driver_is_back() {
    block_on(async {
        let driver = Screen::new(1000, 700);
        let firmware = Screen::new(800, 600);
        let machine = start_with(firmware.clone(), Some(driver.clone())).await;
        let (_shell, background) = machine.background(0xff11_2233).await;
        let follower = exec::spawn(follow(background, 0xff11_2233));

        driver.absent.set(true);
        driver.crash();
        driver.pixels.borrow_mut().fill(0);
        firmware
            .until("the desktop", |screen| {
                screen.presented.get() > 0 && screen.at(799, 599) == 0x11_2233
            })
            .await;
        // The driver is started again and the compositor connects to it.
        driver.absent.set(false);
        driver
            .until("the desktop again", |screen| {
                screen.connections.get() == 2 && screen.at(999, 699) == 0x11_2233
            })
            .await;
        follower.cancel();
    });
}

#[test]
fn a_display_with_a_pointer_draws_it_itself() {
    block_on(async {
        let driver = Screen::new(800, 600);
        driver.hardware_pointer.set(true);
        let machine = start_with(Screen::new(640, 480), Some(driver.clone())).await;
        let (_shell, _background) = machine.background(0xff11_2233).await;
        let input = machine.compositor.connect::<Sink>().unwrap();
        input.pointer_absolute(32768, 32768).unwrap();
        driver
            .until("a pointer", |screen| {
                let ((width, _), _, position) = screen.pointer.get();
                width > 0 && position == (400, 300)
            })
            .await;
        let ((width, height), hot, _) = driver.pointer.get();
        assert!(width <= 64 && height <= 64 && hot.0 < width && hot.1 < height);
        // Nothing of it is in the picture.
        for (x, y) in [(400, 300), (402, 305), (405, 308)] {
            assert_eq!(driver.at(x, y), 0x11_2233);
        }
    });
}

#[test]
fn input_reaches_the_window() {
    block_on(async {
        let machine = start().await;
        let (_shell, _background) = machine.background(0xff00_0000).await;
        let windows = machine.windows();
        let mut board = window(&windows, 300, 200).await;
        board.show(0xff10_1010).await.unwrap();
        let mut events = board.surface.events();
        let driver = machine.compositor.connect::<Sink>().unwrap();
        let mut lights = driver.events();
        let first = lights.next().await.unwrap();
        assert!(matches!(
            first,
            sink::Event::Lights {
                num_lock: true,
                caps_lock: false,
                ..
            }
        ));
        driver.key(0x39, true).unwrap();
        driver.key(0x39, false).unwrap();
        let caps = lights.next().await.unwrap();
        assert!(matches!(
            caps,
            sink::Event::Lights {
                caps_lock: true,
                ..
            }
        ));
        driver.key(0x33, true).unwrap();
        // Nonsense is ignored.
        driver.key(0x33, true).unwrap();
        driver.key(0xffff, true).unwrap();
        driver.pointer_absolute(0x8000, 0x8000).unwrap();
        driver.button(sink::Button::Left, true).unwrap();
        // The driver ends: nothing stays pressed.
        drop((driver, lights));

        let mut seen = Vec::new();
        while !seen.iter().any(|line: &String| line.starts_with("Up")) {
            let event = timeout(Duration::from_secs(60), events.next()).await;
            match event.expect("an event").expect("the surface") {
                surface::Event::Key { event } if !event.repeat => {
                    seen.push(format!("{:x} {} {}", event.usage, event.down, event.text));
                }
                surface::Event::Pointer { event } => {
                    seen.push(format!("{:?} {} {}", event.kind, event.x, event.y));
                }
                _ => {}
            }
        }
        let start = seen
            .iter()
            .position(|line| line == "33 true Ö")
            .expect("the key");
        let (x, y) = (150, 83);
        assert_eq!(
            seen[start..],
            [
                "33 true Ö".into(),
                format!("Enter {x} {y}"),
                format!("Move {x} {y}"),
                format!("Down {x} {y}"),
                "33 false ".into(),
                format!("Up {x} {y}"),
            ],
            "{seen:?}"
        );
    });
}

#[test]
fn pictures_for_the_shell() {
    block_on(async {
        let machine = start().await;
        let (shell, _background) = machine.background(0xff11_2233).await;
        let windows = machine.windows();
        let mut board = window(&windows, 300, 200).await;
        board.show(0xff44_5566).await.unwrap();
        let id = shell.windows().await.unwrap()[0].id;
        let pixel = |image: &Memory, offset: u32| {
            let mut bytes = [0; 4];
            image.read(offset as usize, &mut bytes).unwrap();
            u32::from_le_bytes(bytes)
        };
        let limit = Size {
            width: 100,
            height: 100,
        };
        let small = shell.thumbnail(id, limit).await.unwrap();
        assert_eq!((small.size.width, small.size.height), (100, 66));
        assert_eq!(pixel(&small.image, 65 * small.stride + 99 * 4), 0xff44_5566);
        let nobody = shell.thumbnail(id + 1000, limit).await;
        let unknown = CallError::Service(shell_control::ShellError::NoSuchWindow);
        assert_eq!(nobody.err(), Some(unknown));

        let picture = shell.screenshot().await.unwrap();
        assert_eq!((picture.size.width, picture.size.height), (800, 600));
        assert_eq!(pixel(&picture.image, 0), 0xff11_2233);
        assert_eq!(
            pixel(&picture.image, 300 * picture.stride + 400 * 4),
            0xff44_5566
        );
        // The shell takes the window away; its component notices.
        shell.discard(id).await.unwrap();
        board.surface.disconnected_soon().await;
    });
}

trait Ending {
    async fn disconnected_soon(&self);
}

impl Ending for Surface {
    async fn disconnected_soon(&self) {
        let mut events = self.events();
        let end = async { while events.next().await.is_some() {} };
        assert!(timeout(Duration::from_secs(60), end).await.is_ok());
    }
}

#[test]
fn texts_of_any_length() {
    block_on(async {
        let machine = start().await;
        let (_shell, _background) = machine.background(0xff00_0000).await;
        let windows = machine.windows();
        let mut board = window(&windows, 300, 200).await;
        board.show(0xff00_0000).await.unwrap();
        let driver = machine.compositor.connect::<Sink>().unwrap();
        let press_ctrl_v = || {
            for (key, down) in [(0xE0, true), (0x19, true), (0x19, false), (0xE0, false)] {
                driver.key(key, down).unwrap();
            }
        };
        let large = |text: &[u8], length: u64| {
            let memory = Memory::create(text.len().max(1)).unwrap();
            memory.write(0, text).unwrap();
            surface::LargeText {
                text: memory.duplicate(Rights::SAME).unwrap(),
                length,
            }
        };
        press_ctrl_v();
        board.surface.state().await.unwrap();
        let text = "Grüße ".repeat(50_000);
        board
            .surface
            .copy_large(large(text.as_bytes(), text.len() as u64))
            .await
            .unwrap();
        press_ctrl_v();
        let pasted = loop {
            // The keys travel on another connection.
            match board.surface.paste_large().await.unwrap() {
                Some(pasted) => break pasted,
                None => sleep(Duration::from_millis(1)).await,
            }
        };
        let mut bytes = vec![0; pasted.length as usize];
        pasted.text.read(0, &mut bytes).unwrap();
        assert_eq!(bytes, text.as_bytes());
        for wrong in [
            large(b"\xff\xfe", 2),
            large(b"abc", 1 << 40),
            large(b"", 9000),
        ] {
            assert_eq!(
                board.surface.copy_large(wrong).await,
                Err(CallError::Service(SurfaceError::BadBuffer))
            );
        }
    });
}
