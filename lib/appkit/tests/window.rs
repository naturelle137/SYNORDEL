//! Applications in a window of the emulated desktop.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_appkit::contracts::common::Value;
use synordel_appkit::contracts::compositor::ShellControl;
use synordel_appkit::contracts::compositor::shell_control::{Edge, Layer};
use synordel_appkit::contracts::test::{Probe, probe};
use synordel_appkit::testing::{Desktop, TestWindow};
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, Failure, Kit, LayerHandle, LayerOptions, Link, WindowHandle};
use synordel_rt::exec::{block_on, join};
use synordel_rt::testing::Builder;
use synordel_rt::{Startup, spawn};

/// A field, a button, and the state of a service.
struct Sample {
    text: String,
    presses: Rc<Cell<u32>>,
    connections: Connections,
    window: WindowHandle,
    probe: Link<Probe>,
    value: Option<String>,
}

#[derive(Clone)]
enum Message {
    Input(String),
    Pressed,
    Value(String),
    Connections,
}

impl App for Sample {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        let follow = self.probe.follow(|probe, sender| async move {
            if let Ok(Some(answer)) = probe.run("da").await {
                sender.send(Message::Value(answer));
                probe.as_ref().disconnected().await;
            }
        });
        follow.and(self.connections.watch(Message::Connections))
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let button_: Button<Message> = button("Zählen").primary().on_press(Message::Pressed);
        col![
            text_field(self.text.as_str()).on_input(Message::Input),
            row![button_, spacer()],
            text(format!("{:?}", self.value)),
            spacer(),
        ]
        .push_some(self.connections.notice(cx.locale))
        .gap(8)
        .padding(16)
    }

    fn update(&mut self, message: Message, _: &Cx) -> Task<Message> {
        match message {
            Message::Input(text) => {
                self.window.set_subtitle(&text);
                self.text = text;
            }
            Message::Pressed => self.presses.set(self.presses.get() + 1),
            Message::Value(value) => self.value = Some(value),
            Message::Connections => {}
        }
        Task::none()
    }

    fn title(&self, _: &Cx) -> Option<String> {
        Some(format!("Probe {}", self.text))
    }
}

fn sample(kit: &Kit, presses: &Rc<Cell<u32>>) -> Sample {
    Sample {
        text: String::new(),
        presses: presses.clone(),
        connections: kit.connections().clone(),
        window: kit.window().clone(),
        probe: kit.link("probe"),
        value: None,
    }
}

async fn serve_probe(channel: synordel_rt::Channel) {
    struct Echo;
    impl probe::Server for Echo {
        async fn run(&self, _: &probe::Context, check: String) -> Option<String> {
            Some(check)
        }
    }
    let _ = probe::serve(channel, Echo).await;
}

struct Running {
    desktop: Desktop,
    app: synordel_rt::testing::Component,
    window: Rc<TestWindow>,
    presses: Rc<Cell<u32>>,
}

async fn start(desktop: Desktop) -> Running {
    let presses = Rc::new(Cell::new(0));
    let for_app = presses.clone();
    let builder = Builder::new().connection("probe", |channel| {
        spawn(serve_probe(channel));
    });
    let app = desktop
        .grants(builder)
        .spawn("sample", move |startup: Startup| {
            synordel_appkit::run(startup, move |kit| sample(kit, &for_app))
        });
    let window = desktop.window().await;
    window.settle().await;
    Running {
        desktop,
        app,
        window,
        presses,
    }
}

const ENTER: u16 = 0x28;
const TAB: u16 = 0x2B;

#[test]
fn input_reaches_the_application_and_pictures_the_desktop() {
    block_on(async {
        let run = start(Desktop::new(400, 240)).await;
        let window = &run.window;
        assert_eq!(window.title(), "Probe ");
        let before = window.image();
        window.key(TAB, "\t", false, false);
        window.type_text("Hallo");
        window
            .until("the title follows", |w| w.title() == "Probe Hallo")
            .await;
        assert_eq!(window.subtitle(), "Hallo");
        window.settle().await;
        assert!(before.pixels() != window.image().pixels());
        window.key(TAB, "\t", false, false);
        window.key(ENTER, "\n", false, false);
        window.until("Enter", |_| run.presses.get() == 1).await;
        window.click(40, 72);
        window.until("a click", |_| run.presses.get() == 2).await;
        window.request_close();
        assert_eq!(run.app.exit_code().await, 0);
        window.closed().await;
    });
}

#[test]
fn the_clipboard_takes_short_and_long_texts() {
    block_on(async {
        let run = start(Desktop::new(400, 240)).await;
        let window = &run.window;
        window.key(TAB, "\t", false, false);
        for length in [5, 20_000] {
            run.desktop.set_clipboard(&"ä".repeat(length));
            window.key(0x04, "a", true, false);
            window.key(0x19, "v", true, false);
            let shown = ("Probe ".len() + length).min(300);
            window
                .until("the text is pasted", |w| w.title().chars().count() == shown)
                .await;
            run.desktop.set_clipboard("");
            window.key(0x04, "a", true, false);
            window.key(0x06, "c", true, false);
            let desktop = &run.desktop;
            window
                .until("the text is copied", |_| {
                    desktop.clipboard().chars().count() == length
                })
                .await;
        }
    });
}

#[test]
fn the_picture_follows_size_scale_and_theme() {
    block_on(async {
        let run = start(Desktop::new(400, 240)).await;
        let window = &run.window;
        // Faster than pictures can be shown, as when dragging an edge.
        for step in 0..60 {
            window.configure(|state| state.size.width = 400 + step * 7);
        }
        let last = 400 + 59 * 7;
        window
            .until("the last size", |w| w.image().width() == last)
            .await;
        window.configure(|state| {
            state.size.width = 1600;
            state.size.height = 1200;
            state.scale = 200;
        });
        window
            .until("the new size", |w| w.image().height() == 1200)
            .await;
        let corner = |window: &TestWindow| window.image().pixels()[0];
        let dark = corner(window);
        run.desktop
            .configure(|state| state.theme = synordel_appkit::contracts::compositor::Theme::Light);
        window.until("light", |w| corner(w) != dark).await;
    });
}

#[test]
fn a_restart_of_the_compositor_keeps_the_view() {
    block_on(async {
        let run = start(Desktop::new(400, 240)).await;
        run.window.key(TAB, "\t", false, false);
        run.window.type_text("bleibt");
        // To the button: the caret in the field blinks.
        run.window.key(TAB, "\t", false, false);
        run.window
            .until("the title follows", |w| w.title() == "Probe bleibt")
            .await;
        run.window.settle().await;
        let before = run.window.image();
        for _ in 0..3 {
            run.desktop.crash();
            let window = run.desktop.window().await;
            window.settle().await;
            assert_eq!(window.title(), "Probe bleibt");
            assert_eq!(window.subtitle(), "bleibt");
            assert!(before.pixels() == window.image().pixels());
        }
        // The new surface works like the first one.
        run.desktop.crash();
        let window = run.desktop.window().await;
        window.key(TAB, "\t", false, true);
        window.type_text("!");
        window
            .until("the title follows", |w| w.title() == "Probe !")
            .await;
        assert_eq!(run.app.terminate().await, 0);
    });
}

#[test]
fn a_missing_font_is_an_error() {
    block_on(async {
        let result = Rc::new(RefCell::new(None));
        let seen = result.clone();
        let app = Builder::new().spawn("sample", move |startup: Startup| async move {
            let end = synordel_appkit::run(startup, |_| -> Sample { unreachable!() }).await;
            seen.replace(Some(end));
        });
        app.exit_code().await;
        assert_eq!(result.take(), Some(Err(Failure::Fonts)));
    });
}

/// A layer that shows one word.
struct Word(&'static str);

impl App for Word {
    type Message = ();
    fn view(&self, _: &Cx) -> Element<()> {
        text(self.0).into()
    }
    fn update(&mut self, _: (), _: &Cx) -> Task<()> {
        Task::none()
    }
}

#[test]
fn layers_of_the_shell_share_one_component() {
    block_on(async {
        let desktop = Desktop::with(1280, 800, 200, false, "en-GB");
        let builder = desktop.shell_grant(desktop.grants(Builder::new()));
        let handles: Rc<RefCell<Vec<LayerHandle>>> = Rc::default();
        let given = handles.clone();
        let _shell = builder.spawn("shell", move |startup: Startup| async move {
            let kit = Kit::new(startup).unwrap();
            let link = kit.link::<ShellControl>("shell");
            let layer = |layer, edge, size, visible| {
                let options = LayerOptions {
                    layer,
                    edge,
                    size,
                    visible,
                };
                LayerHandle::new(&link, options)
            };
            let bar = layer(Layer::Panel, Edge::Top, (300, 36), true);
            let intent = layer(Layer::Overlay, Edge::Center, (640, 80), false);
            // The first of `join`, but made after the other one.
            let bar = bar.after(&intent);
            given.replace(vec![bar.clone(), intent.clone()]);
            let (first, second) = join(
                synordel_appkit::run_layer(&kit, &bar, Word("bar")),
                synordel_appkit::run_layer(&kit, &intent, Word("intent")),
            )
            .await;
            assert!(first.is_ok() && second.is_ok());
        });
        let mut windows = [desktop.window().await, desktop.window().await];
        windows.sort_by_key(|window| window.image().height());
        windows[1].settle().await;
        assert_eq!(windows[0].image().height(), 72);
        assert_eq!(windows[1].image().width(), 1280);
        assert!(windows[0].is_visible());
        let (bar, intent) = (handles.borrow()[0].clone(), handles.borrow()[1].clone());
        assert_eq!((intent.id(), bar.id()), (Some(1), Some(2)));
        bar.shown().await;
        intent.set_visible(true).await;
        assert!(windows[1].is_visible());
        intent.resize(640, 200).await;
        windows[1]
            .until("the new size", |w| w.image().height() == 400)
            .await;
    });
}

#[test]
fn a_service_that_is_away_is_named() {
    block_on(async {
        let desktop = Desktop::new(400, 240);
        let line: Rc<RefCell<Vec<_>>> = Rc::default();
        let present = Rc::new(Cell::new(true));
        let (lines, is_present) = (line.clone(), present.clone());
        let builder =
            Builder::new()
                .argument("unused", Value::None)
                .connection("probe", move |channel| {
                    if is_present.get() {
                        lines.borrow_mut().push(spawn(serve_probe(channel)));
                    }
                });
        let connections: Rc<RefCell<Option<Connections>>> = Rc::default();
        let given = connections.clone();
        let _app = desktop
            .grants(builder)
            .spawn("sample", move |startup: Startup| {
                synordel_appkit::run(startup, move |kit| {
                    given.replace(Some(kit.connections().clone()));
                    sample(kit, &Rc::default())
                })
            });
        let window = desktop.window().await;
        window.settle().await;
        let calm = window.image();
        let connections = connections.take().unwrap();
        let german = synordel_appkit::locale("de-DE");
        // A quick restart is not worth a word.
        line.take().iter().for_each(|task| task.cancel());
        window.settle().await;
        assert_eq!(connections.sentence(german), None);
        present.set(false);
        line.take().iter().for_each(|task| task.cancel());
        window
            .until("the notice", |w| calm.pixels() != w.image().pixels())
            .await;
        let sentence = connections.sentence(german);
        assert_eq!(sentence.as_deref(), Some("Ein Dienst startet neu …"));
        present.set(true);
        window
            .until("no notice", |w| calm.pixels() == w.image().pixels())
            .await;
        assert_eq!(connections.sentence(german), None);
    });
}
