//! The loop between an application and its platform.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use synordel_ui::testing::fonts;
use synordel_ui::*;

struct Counter {
    count: u32,
}

#[derive(Clone)]
enum Msg {
    Add(u32),
    Close,
}

impl App for Counter {
    type Message = Msg;

    fn start(&mut self, _: &Cx) -> Task<Msg> {
        // A service that sends three events.
        Task::run(|sender| async move {
            for n in 1..=3 {
                yield_once().await;
                sender.send(Msg::Add(n));
            }
        })
    }

    fn view(&self, _: &Cx) -> Element<Msg> {
        text(format!("{}", self.count))
            .element()
            .shortcut(Shortcut::key(Key::Escape), Msg::Close)
    }

    fn update(&mut self, message: Msg, _: &Cx) -> Task<Msg> {
        match message {
            Msg::Add(n) => {
                self.count += n;
                Task::none()
            }
            Msg::Close => Task::close(),
        }
    }

    fn title(&self, _: &Cx) -> Option<String> {
        Some(format!("Zähler {}", self.count))
    }
}

async fn yield_once() {
    let mut first = true;
    std::future::poll_fn(|cx| {
        if std::mem::take(&mut first) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(())
    })
    .await
}

const SIZE: (u32, u32) = (120, 60);

/// Two buffers that become free only when the test says so.
struct Display {
    events: Rc<RefCell<VecDeque<Input>>>,
    memory: Vec<u8>,
    free: Rc<RefCell<Vec<u32>>>,
    shown: Rc<RefCell<Vec<(u32, i64)>>>,
    titles: Rc<RefCell<Vec<String>>>,
    waits: Rc<RefCell<Vec<Option<Duration>>>>,
}

impl Platform for Display {
    fn time(&self) -> Time {
        Time {
            monotonic: Duration::from_secs(5),
            wall: 0,
        }
    }

    async fn next(&mut self, deadline: Option<Duration>) -> Option<Input> {
        self.waits.borrow_mut().push(deadline);
        std::future::poll_fn(|_| match self.events.borrow_mut().pop_front() {
            Some(input) => Poll::Ready(Some(input)),
            None => Poll::Pending,
        })
        .await
    }

    fn buffer(&mut self, width: u32, height: u32) -> Option<Buffer<'_>> {
        assert_eq!((width, height), SIZE);
        let id = self.free.borrow().last().copied()?;
        // Rows are longer than the picture, as a compositor may want them.
        let stride = width * 4 + 64;
        self.memory.resize((stride * height) as usize, 0);
        Some(Buffer {
            id,
            pixels: &mut self.memory,
            width,
            height,
            stride,
        })
    }

    fn present(&mut self, id: u32, damage: &[gfx::Rect]) {
        self.free.borrow_mut().retain(|f| *f != id);
        let area = damage.iter().map(gfx::Rect::area).sum();
        self.shown.borrow_mut().push((id, area));
    }

    fn set_title(&mut self, title: &str) {
        self.titles.borrow_mut().push(title.into());
    }

    fn set_cursor(&mut self, _: Cursor) {}

    fn copy(&mut self, _: &str) {}

    fn paste(&mut self) -> Pin<Box<dyn Future<Output = Option<String>>>> {
        Box::pin(async { None })
    }
}

#[test]
fn paints_paced_by_buffers_and_ends_on_close() {
    let surface = Surface {
        width: SIZE.0 as i32,
        height: SIZE.1 as i32,
        scale: 100,
        dark: true,
        focused: true,
        maximized: false,
        locale: i18n::Locale::default(),
        motion: true,
    };
    let events = Rc::new(RefCell::new(VecDeque::new()));
    let free = Rc::new(RefCell::new(vec![1, 2]));
    let shown = Rc::new(RefCell::new(Vec::new()));
    let titles = Rc::new(RefCell::new(Vec::new()));
    let waits = Rc::new(RefCell::new(Vec::new()));
    let mut display = Display {
        events: events.clone(),
        memory: Vec::new(),
        free: free.clone(),
        shown: shown.clone(),
        titles: titles.clone(),
        waits: waits.clone(),
    };
    // The memory of a `Vec<u8>` may start anywhere; the canvas needs words.
    display.memory.reserve_exact(64 * 1024);
    let time = display.time();
    let ui = Ui::new(Counter { count: 0 }, fonts(), surface, time);
    let mut running = pin!(run(ui, &mut display));
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..10 {
        assert!(running.as_mut().poll(&mut cx).is_pending());
    }
    // Two pictures went out, the rest waits for a buffer without a deadline.
    assert_eq!(shown.borrow().len(), 2, "{:?}", shown.borrow());
    let whole = (SIZE.0 * SIZE.1) as i64;
    assert_eq!(shown.borrow()[0].1, whole);
    assert!(shown.borrow()[1].1 < whole);
    assert!(waits.borrow().len() < 20, "no spinning");
    assert_eq!(waits.borrow().last(), Some(&None));

    free.borrow_mut().push(1);
    events.borrow_mut().push_back(Input::BufferFree);
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert_eq!(shown.borrow().len(), 3);
    assert_eq!(titles.borrow().last().map(String::as_str), Some("Zähler 6"));

    events.borrow_mut().push_back(Input::Key(KeyEvent {
        usage: 0x29,
        down: true,
        repeat: false,
        text: String::new(),
        modifiers: Modifiers::NONE,
    }));
    let Poll::Ready(app) = running.as_mut().poll(&mut cx) else {
        panic!("still running");
    };
    assert_eq!(app.count, 6);
}
