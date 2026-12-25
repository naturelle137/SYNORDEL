//! Pictures to the display, at most 60 per second. The first change after a
//! pause is shown at once, so a pause costs no time.
//!
//! There are two displays: a driver of its own where the machine has one, and
//! the framebuffer of the firmware. The first is taken whenever it is there.

use alloc::vec::Vec;
use core::future::pending;
use core::pin::pin;

use synordel_contracts::common::Rect;
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{Client, Event, Events, Mode};
use synordel_gfx::{Canvas, Image, Region};
use synordel_rt::time::{Duration, Instant, sleep, sleep_until, timeout};
use synordel_rt::{Access, ConnectError, Mapping, Memory, Rights, Service, exec, info, warn};

use super::{Shared, splash};
use crate::desktop::to_contract;

const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// Before another attempt with a display that refuses buffers.
const PAUSE: Duration = Duration::from_millis(500);
/// Rows begin with a cache line.
const ALIGNMENT: u32 = 64;
/// How long the start waits for the driver before it takes the framebuffer of
/// the firmware.
const PREFERRED: Duration = Duration::from_millis(700);
/// How long a new size waits for the components to draw it, so that nobody
/// sees the desktop half done.
const HOLD: Duration = Duration::from_millis(60);
/// Pointers up to this side go to the display.
const POINTER: u32 = 64;

/// The displays of the machine.
pub struct Screens {
    /// The driver that follows the size of the window.
    pub preferred: Service<Display>,
    /// The framebuffer of the firmware.
    pub firmware: Service<Display>,
}

struct Picture {
    pixels: Mapping,
    stride: u32,
    buffer: u32,
}

/// Connection to a display with a picture in memory.
pub struct Output {
    client: Client,
    events: Events,
    mode: Mode,
    picture: Picture,
    /// Not the framebuffer of the firmware.
    preferred: bool,
    /// What the display knows about the pointer.
    pointer: Pointer,
}

#[derive(Default)]
struct Pointer {
    /// Shape and scale of the image it has; `None`: it shows none.
    image: Option<(u32, u32)>,
    position: (u32, u32),
    /// It refuses, so the pointer is part of the picture.
    refused: bool,
}

/// What an event of the display means.
enum Change {
    None,
    /// The connection is of no use any more.
    Gone,
    Size(Mode),
}

impl Screens {
    /// Waits for a display if necessary.
    pub async fn open(&self) -> Result<Output, ConnectError> {
        if let Ok(Ok(client)) = timeout(PREFERRED, self.preferred.client()).await
            && let Some(output) = Output::attach(client, true).await
        {
            return Ok(output);
        }
        loop {
            let client = self.firmware.available().await?;
            match Output::attach(client, false).await {
                Some(output) => return Ok(output),
                None => sleep(PAUSE).await,
            }
        }
    }

    /// Completes when the driver is there; never if it cannot be.
    async fn better(&self) -> Output {
        loop {
            let Ok(client) = self.preferred.available().await else {
                return pending().await;
            };
            match Output::attach(client, true).await {
                Some(output) => return output,
                None => sleep(PAUSE * 4).await,
            }
        }
    }
}

async fn picture(client: &Client, mode: Mode) -> Option<Picture> {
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
    Some(Picture {
        pixels,
        stride,
        buffer,
    })
}

/// The image with straight alpha, as displays take pointers.
fn straight(image: &Image) -> Option<Memory> {
    let view = image.as_ref();
    let mut bytes = Vec::with_capacity(view.width() as usize * view.height() as usize * 4);
    for y in 0..view.height() {
        for &pixel in view.row(y) {
            let [blue, green, red, alpha] = pixel.to_le_bytes();
            let full = |c: u8| (u32::from(c) * 255 / u32::from(alpha.max(1))).min(255) as u8;
            bytes.extend([full(blue), full(green), full(red), alpha]);
        }
    }
    let memory = Memory::create(bytes.len().max(1)).ok()?;
    memory.write(0, &bytes).ok()?;
    Some(memory)
}

impl Output {
    async fn attach(client: Client, preferred: bool) -> Option<Output> {
        let mode = client.mode().await.ok()?;
        let picture = picture(&client, mode).await?;
        Some(Output {
            events: client.events(),
            client,
            mode,
            picture,
            preferred,
            pointer: Pointer::default(),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.mode.width, self.mode.height)
    }

    fn canvas(&mut self) -> Canvas<'_> {
        let (width, height, stride) = (self.mode.width, self.mode.height, self.picture.stride);
        Canvas::new(
            self.picture.pixels.as_mut_slice_of::<u32>(),
            width,
            height,
            stride as usize / 4,
        )
        .expect("the memory was made for this size")
    }

    /// Takes a picture of the new size. The old one stays on screen until
    /// this one is presented.
    async fn resize(&mut self, mode: Mode) -> bool {
        if let Err(error) = self.client.set_mode(mode).await {
            warn!("the display refuses a mode it has asked for: {error}");
            return !error.is_disconnected();
        }
        let Some(picture) = picture(&self.client, mode).await else {
            return false;
        };
        let old = core::mem::replace(&mut self.picture, picture);
        self.mode = mode;
        // The display has its own copy of what it shows.
        let _ = self.client.detach_buffer(old.buffer).await;
        true
    }

    /// Shows the desktop until the display is gone, or a better one is there:
    /// that one is returned.
    pub async fn show(&mut self, shared: &Shared, screens: &Screens) -> Option<Output> {
        let (width, height) = self.size();
        shared.change(|desktop| {
            desktop.resize(width, height);
            desktop.set_hardware_cursor(false);
        });
        // The first display still shows the picture of the loader.
        let mut damage = Region::new();
        splash::draw(&mut self.canvas());
        if shared.begun.get() > 0 {
            damage = Region::from(shared.desktop.borrow().screen());
        }
        let mut progress = 0;
        let mut last = Instant(0);
        // A new size: since when, and how long the old picture stays.
        let mut held: Option<(Instant, Instant)> = None;
        let preferred = self.preferred;
        let mut better = pin!(async {
            if preferred {
                return pending().await;
            }
            screens.better().await
        });
        loop {
            loop {
                let due = held.is_some_and(|(_, until)| {
                    Instant::now() >= until || shared.desktop.borrow().is_redrawn()
                });
                if due || !damage.is_empty() || shared.desktop.borrow().wants_frame() {
                    break;
                }
                let waited = async {
                    match held {
                        Some((_, until)) => sleep_until(until).await,
                        None => pending().await,
                    }
                };
                let others = exec::select(waited, better.as_mut());
                let event = exec::select(self.events.next(), others);
                let event = match exec::select(shared.work.notified(), event).await {
                    exec::Either::Second(exec::Either::First(event)) => event,
                    exec::Either::Second(exec::Either::Second(exec::Either::Second(output))) => {
                        // Lets go of the picture on the firmware's display.
                        let _ = self.client.detach_buffer(self.picture.buffer).await;
                        return Some(output);
                    }
                    _ => continue,
                };
                match self.change_of(event) {
                    Change::None => {}
                    Change::Gone => return None,
                    Change::Size(mode) => {
                        let since = Instant::now();
                        if !self.resize(mode).await {
                            return None;
                        }
                        shared.change(|desktop| desktop.resize(mode.width, mode.height));
                        if shared.desktop.borrow_mut().is_started() {
                            let since = held.map_or(since, |(first, _)| first);
                            held = Some((since, since + HOLD));
                        } else {
                            splash::draw(&mut self.canvas());
                            progress = 0;
                            damage = Region::from(shared.desktop.borrow().screen());
                        }
                    }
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
                if self.preferred && !self.pointer(shared).await {
                    shared.end_picture();
                    return None;
                }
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
            let mut shown_after = None;
            if let Some((since, until)) = held {
                if Instant::now() < until && !shared.desktop.borrow().is_redrawn() {
                    // Components get their replies and draw on.
                    damage.clear();
                    shared.end_picture();
                    continue;
                }
                held = None;
                damage = Region::from(shared.desktop.borrow().screen());
                shown_after = Some(since);
            }
            if !damage.is_empty() && !self.present(&damage).await {
                shared.end_picture();
                return None;
            }
            if let Some(since) = shown_after {
                let (width, height) = self.size();
                let passed = (Instant::now() - since).as_millis();
                info!("the desktop has {width}x{height} after {passed} ms");
            }
            damage.clear();
            shared.end_picture();
        }
    }

    async fn present(&self, damage: &Region) -> bool {
        let damage: Vec<Rect> = damage.rects().iter().map(to_contract).collect();
        let buffer = self.picture.buffer;
        self.client.present(buffer, &damage).await.is_ok()
    }

    /// Tells the display where the pointer is and what it looks like. False if
    /// the display is gone.
    async fn pointer(&mut self, shared: &Shared) -> bool {
        if self.pointer.refused {
            return true;
        }
        // What has to be sent is taken out before the desktop is let go.
        let (key, position, image) = {
            let desktop = shared.desktop.borrow();
            match desktop.pointer_image() {
                Some(pointer) => {
                    let key = (pointer.shape as u32, pointer.percent);
                    let size = pointer.image.as_ref();
                    let fits = size.width() <= POINTER && size.height() <= POINTER;
                    let image = (self.pointer.image != Some(key) && fits).then(|| {
                        let sides = (size.width(), size.height());
                        (straight(pointer.image), sides, pointer.hot)
                    });
                    (fits.then_some(key), pointer.position, image)
                }
                None => (None, self.pointer.position, None),
            }
        };
        // Nothing to say: an image the display has, or none as before.
        let hidden = key.is_none() && self.pointer.image.is_some();
        if image.is_some() || hidden {
            let (memory, (width, height), (x, y)) = match image {
                Some((Some(memory), sides, hot)) => (memory, sides, hot),
                _ => match Memory::create(1) {
                    Ok(memory) => (memory, (0, 0), (0, 0)),
                    Err(_) => return true,
                },
            };
            match self.client.set_cursor(memory, width, height, x, y).await {
                Ok(()) => self.pointer.image = key.filter(|_| width > 0),
                Err(error) if error.is_disconnected() => return false,
                Err(error) => {
                    info!("the pointer is drawn into the picture: {error}");
                    self.pointer.refused = true;
                }
            }
        }
        // Too large for the display, or refused: part of the picture.
        let hardware = !self.pointer.refused && self.pointer.image.is_some();
        shared.change(|desktop| desktop.set_hardware_cursor(hardware));
        if hardware && position != self.pointer.position {
            self.pointer.position = position;
            if self.client.move_cursor(position.0, position.1).is_err() {
                return false;
            }
        }
        true
    }

    fn change_of(&self, event: Option<Event>) -> Change {
        match event {
            None => Change::Gone,
            Some(Event::PreferredMode { mode })
                if (mode.width, mode.height) != self.size() =>
            {
                Change::Size(mode)
            }
            Some(Event::PreferredMode { .. }) => Change::None,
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
