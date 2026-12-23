//! Pictures to the display, at most 60 per second. The first change after a
//! pause is shown at once, so a pause costs no time.

use synordel_contracts::common::Rect;
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{Client, Event, Events, Mode};
use synordel_gfx::{Canvas, Region};
use synordel_rt::time::{Duration, Instant, sleep, sleep_until};
use synordel_rt::{Access, ConnectError, Mapping, Memory, Rights, Service, exec, info, warn};

use super::{Shared, splash};
use crate::desktop::to_contract;

const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// Before another attempt with a display that refuses buffers.
const PAUSE: Duration = Duration::from_millis(500);
/// Rows begin with a cache line.
const ALIGNMENT: u32 = 64;

/// Connection to the display with a picture in memory.
pub struct Output {
    client: Client,
    events: Events,
    mode: Mode,
    pixels: Mapping,
    stride: u32,
    buffer: u32,
}

impl Output {
    /// Waits for the display if necessary.
    pub async fn open(display: &Service<Display>) -> Result<Output, ConnectError> {
        loop {
            let client = display.available().await?;
            match Output::attach(client).await {
                Some(output) => return Ok(output),
                None => sleep(PAUSE).await,
            }
        }
    }

    async fn attach(client: Client) -> Option<Output> {
        let mode = client.mode().await.ok()?;
        let stride = (mode.width * 4).next_multiple_of(ALIGNMENT);
        let memory = Memory::create_committed(stride as usize * mode.height as usize)
            .inspect_err(|error| warn!("no memory for a picture: {error:?}"))
            .ok()?;
        let pixels = memory.map(Access::ReadWrite).ok()?;
        // The driver only reads it.
        let rights = Rights::READ | Rights::MAP | Rights::TRANSFER | Rights::INSPECT;
        let shared = memory.duplicate(rights).ok()?;
        let buffer = client
            .attach_buffer(shared, mode.width, mode.height, stride)
            .await
            .inspect_err(|error| warn!("the display refuses the picture: {error}"))
            .ok()?;
        Some(Output {
            events: client.events(),
            client,
            mode,
            pixels,
            stride,
            buffer,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.mode.width, self.mode.height)
    }

    fn canvas(&mut self) -> Canvas<'_> {
        let (width, height, stride) = (self.mode.width, self.mode.height, self.stride);
        Canvas::new(
            self.pixels.as_mut_slice_of::<u32>(),
            width,
            height,
            stride as usize / 4,
        )
        .expect("the memory was made for this size")
    }

    /// Shows the desktop until the display is gone or has another size.
    pub async fn show(&mut self, shared: &Shared) {
        let (width, height) = self.size();
        shared.change(|desktop| desktop.resize(width, height));
        // The first display still shows the picture of the loader.
        let mut damage = Region::new();
        splash::draw(&mut self.canvas());
        if shared.begun.get() > 0 {
            damage = Region::from(shared.desktop.borrow().screen());
        }
        let mut progress = 0;
        let mut last = Instant(0);
        loop {
            while damage.is_empty() && !shared.desktop.borrow().wants_frame() {
                let event = match exec::select(shared.work.notified(), self.events.next()).await {
                    exec::Either::First(()) => continue,
                    exec::Either::Second(event) => event,
                };
                if self.has_changed(event).await {
                    return;
                }
            }
            let turn = last + PERIOD;
            sleep_until(turn).await;
            let now = Instant::now();
            // A little late, the rhythm stays; after a pause it begins anew.
            last = if now - turn < PERIOD / 4 { turn } else { now };
            shared.begun.set(shared.begun.get() + 1);

            let (started, changed) = shared.change(|desktop| {
                let started = desktop.is_started();
                if started && !shared.announced.replace(true) {
                    info!("the desktop is there after {} ms", last.0 / 1_000_000);
                }
                (started, desktop.frame())
            });
            if started {
                if !changed.is_empty() {
                    let mut canvas = self.canvas();
                    shared.desktop.borrow_mut().render(&mut canvas, &changed);
                }
                damage = join(damage, changed);
            } else {
                let next = shared.desktop.borrow().start_progress();
                if next > progress {
                    progress = next;
                    let line = splash::advance(&mut self.canvas(), progress);
                    damage.add_damage(line);
                }
            }
            if !damage.is_empty() && !self.present(&damage).await {
                shared.end_picture();
                return;
            }
            damage.clear();
            shared.end_picture();
        }
    }

    async fn present(&self, damage: &Region) -> bool {
        let damage: alloc::vec::Vec<Rect> = damage.rects().iter().map(to_contract).collect();
        self.client.present(self.buffer, &damage).await.is_ok()
    }

    /// The display has said something: true if it has to be opened again.
    async fn has_changed(&self, event: Option<Event>) -> bool {
        match event {
            None => true,
            Some(Event::PreferredMode { mode }) if mode != self.mode => {
                match self.client.set_mode(mode).await {
                    Ok(()) => true,
                    Err(error) => {
                        warn!("the display refuses a mode it has asked for: {error}");
                        error.is_disconnected()
                    }
                }
            }
            Some(Event::PreferredMode { .. }) => false,
        }
    }
}

fn join(mut first: Region, second: Region) -> Region {
    if first.is_empty() {
        return second;
    }
    for rect in second.rects() {
        first.add_damage(*rect);
    }
    first
}

impl Shared {
    fn end_picture(&self) {
        self.finished.set(self.begun.get());
        self.shown.notify_all();
    }
}
