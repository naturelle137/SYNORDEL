//! How long it takes from a key to the picture, with several large windows.
//! Plays the input driver and the window at the same time, so it sees both
//! ends. Results are lines for `cargo xtask bench`.

use alloc::vec::Vec;

use synordel_contracts::common::{Rect, Size};
use synordel_contracts::compositor::Compositor;
use synordel_contracts::compositor::compositor::Options;
use synordel_contracts::compositor::surface::{Client, Event};
use synordel_contracts::input::Sink;
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Access, Mapping, Memory, Startup, info};

use crate::{Outcome, text};

const ROUNDS: usize = 100;
const WINDOWS: u32 = 6;

struct Board {
    surface: Client,
    size: Size,
    mapping: Mapping,
    buffer: u32,
}

impl Board {
    fn fill(&mut self, area: Rect, color: u32) {
        let width = self.size.width as usize;
        let pixels = self.mapping.as_mut_slice_of::<u32>();
        for y in area.y as usize..area.y as usize + area.height as usize {
            let start = y * width + area.x as usize;
            pixels[start..start + area.width as usize].fill(color);
        }
    }

    fn everything(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.size.width,
            height: self.size.height,
        }
    }

    async fn show(&self, area: Rect) -> Outcome {
        self.surface
            .commit(self.buffer, &[area])
            .await
            .map_err(text)
    }
}

/// Median and largest of some times in microseconds.
fn report(name: &str, mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    let (Some(median), Some(longest)) = (times.get(times.len() / 2), times.last()) else {
        return Duration::ZERO;
    };
    info!("bench desktop-{name} {} us", median.as_micros());
    info!("bench desktop-{name}-longest {} us", longest.as_micros());
    *median
}

pub async fn run(startup: &Startup) -> Outcome {
    let compositor = startup
        .connect::<Compositor>("compositor")
        .await
        .map_err(text)?;
    let driver = startup.connect::<Sink>("input").await.map_err(text)?;
    let mut boards = Vec::new();
    for index in 0..WINDOWS {
        let options = Options {
            title: "Messung".into(),
            size: Size {
                width: 1000 + index * 40,
                height: 700 + index * 20,
            },
            ..Options::default()
        };
        let surface = compositor.create_surface(&options).await.map_err(text)?;
        let surface = surface.into_client();
        let size = surface.state().await.map_err(text)?.size;
        let memory =
            Memory::create_committed((size.width * size.height * 4) as usize).map_err(text)?;
        let mapping = memory.map(Access::ReadWrite).map_err(text)?;
        let buffer = surface
            .attach_buffer(memory, size.width, size.height, size.width * 4)
            .await
            .map_err(text)?;
        let mut board = Board {
            surface,
            size,
            mapping,
            buffer,
        };
        board.fill(board.everything(), 0xff16_202a + index * 0x0004_0404);
        board.show(board.everything()).await?;
        boards.push(board);
    }
    // Fading in is over, everybody rests.
    sleep(Duration::from_secs(1)).await;

    let board = boards.last_mut().ok_or("no window")?;
    let mut events = board.surface.events();
    let mut times = Vec::new();
    for round in 0..ROUNDS {
        let start = Instant::now();
        driver.key(0x04, true).map_err(text)?;
        loop {
            match events.next().await.ok_or("the window is gone")? {
                Event::Key { event } if event.down => break,
                _ => {}
            }
        }
        // A letter
        let letter = Rect {
            x: 20 + round as i32 * 8,
            y: 40,
            width: 10,
            height: 18,
        };
        board.fill(letter, 0xfff4_f7fa);
        board.show(letter).await?;
        times.push(start.elapsed());
        driver.key(0x04, false).map_err(text)?;
        // Longer than a period: the next one does not wait for its turn.
        sleep(Duration::from_millis(23)).await;
    }
    let median = report("key-to-picture", times);

    let mut times = Vec::new();
    for round in 0..ROUNDS as u32 {
        board.fill(board.everything(), 0xff16_202a + round);
        let start = Instant::now();
        board.show(board.everything()).await?;
        times.push(start.elapsed());
        sleep(Duration::from_millis(23)).await;
    }
    report("large-picture", times);

    // Without a pause: one picture for each period of the display.
    let mut times = Vec::new();
    let mut last = Instant::now();
    for round in 0..ROUNDS as u32 {
        board.fill(board.everything(), 0xff16_202a + round);
        board.show(board.everything()).await?;
        let now = Instant::now();
        times.push(now - last);
        last = now;
    }
    // The first one had no other before it.
    times.remove(0);
    report("period", times);

    let result = if median < Duration::from_millis(17) {
        "ok"
    } else {
        "FAILED: later than the next picture"
    };
    info!("test desktop-latency ... {result}");
    Ok(())
}
