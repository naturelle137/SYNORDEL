//! What the device shows: one resource of the size of the mode, filled from
//! memory of the driver, and the pointer.

use alloc::vec::Vec;

use synordel_contracts::common::Rect;
use synordel_contracts::display::display::Mode;
use synordel_rt::{Mapping, warn};
use synordel_virtio::Error;

use crate::protocol::{self, Area};

/// Sizes the driver shows. A larger window gets the largest one.
pub const SMALLEST: (u32, u32) = (640, 480);
pub const LARGEST: (u32, u32) = (3840, 2160);
/// Without a wish of the host.
const DEFAULT: (u32, u32) = (1280, 800);
/// Side of the image of the pointer.
pub const CURSOR: u32 = 64;
/// More areas of damage are joined into one.
const AREAS: usize = 16;

/// The device as far as the screen needs it.
pub trait Gpu {
    /// Has the device run the commands in order and returns their responses.
    fn control(
        &mut self,
        commands: &[Vec<u8>],
    ) -> impl Future<Output = Result<Vec<Vec<u8>>, Error>>;

    /// One command of the queue of the pointer.
    fn pointer(&mut self, command: Vec<u8>) -> impl Future<Output = Result<(), Error>>;

    /// Memory the device reads the picture from, and its address.
    fn picture(&mut self) -> (&mut Mapping, u64);

    /// The same for the image of the pointer.
    fn cursor(&mut self) -> (&mut Mapping, u64);
}

pub struct Screen<G> {
    gpu: G,
    mode: (u32, u32),
    /// Number and size of the resource on screen.
    shown: Option<(u32, (u32, u32))>,
    last: u32,
    /// Resource of the pointer, once there is one.
    cursor: Option<u32>,
    pointer: (u32, u32),
    hot: (u32, u32),
    visible: bool,
}

impl<G: Gpu> Screen<G> {
    /// Asks the device for the size; nothing changes on screen.
    pub async fn new(gpu: G) -> Result<Screen<G>, Error> {
        let mut screen = Screen {
            gpu,
            mode: DEFAULT,
            shown: None,
            last: 0,
            cursor: None,
            pointer: (0, 0),
            hot: (0, 0),
            visible: false,
        };
        screen.mode = screen.fit(DEFAULT);
        screen.ask().await?;
        Ok(screen)
    }

    pub fn mode(&self) -> Mode {
        Mode {
            width: self.mode.0,
            height: self.mode.1,
            // Nobody tells.
            refresh_millihertz: 0,
        }
    }

    /// The nearest size that can be shown.
    fn fit(&mut self, size: (u32, u32)) -> (u32, u32) {
        let room = (self.gpu.picture().0.len() / 4) as u64;
        let width = size.0.clamp(SMALLEST.0, LARGEST.0);
        let height = size.1.clamp(SMALLEST.1, LARGEST.1);
        let rows = (room / u64::from(width)).min(u64::from(height)) as u32;
        (width, rows)
    }

    /// Reads which size the host wants now. True if it is another one.
    pub async fn ask(&mut self) -> Result<bool, Error> {
        let response = self.run(&[protocol::display_info()]).await?;
        let wanted = response.first().and_then(|r| protocol::preferred_size(r));
        let Some(wanted) = wanted else {
            return Ok(false);
        };
        let wanted = self.fit(wanted);
        Ok(core::mem::replace(&mut self.mode, wanted) != wanted)
    }

    /// Takes a mode of the client. False if it cannot be shown.
    pub fn set_mode(&mut self, mode: &Mode) -> bool {
        let size = (mode.width, mode.height);
        if self.fit(size) != size {
            return false;
        }
        self.mode = size;
        true
    }

    /// Commands that must all succeed, except for the display information.
    async fn run(&mut self, commands: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, Error> {
        let responses = self.gpu.control(commands).await?;
        let fine = responses.len() == commands.len()
            && responses.iter().all(|response| {
                matches!(
                    protocol::kind(response),
                    Some(protocol::OK_NODATA | protocol::OK_DISPLAY_INFO)
                )
            });
        match fine {
            true => Ok(responses),
            false => Err(Error("the device refuses a command")),
        }
    }

    /// Copies the damaged areas of a picture of `size` to the screen. `picture`
    /// covers `stride * height` bytes. A picture of another size than the last
    /// one is shown completely and replaces it at once.
    pub async fn present(
        &mut self,
        picture: &Mapping,
        stride: usize,
        size: (u32, u32),
        damage: &[Rect],
    ) -> Result<(), Error> {
        let whole = Area {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        match self.shown {
            Some((resource, shown)) if shown == size => {
                let areas = areas(damage, size);
                let mut commands = Vec::with_capacity(2 * areas.len());
                for area in &areas {
                    self.copy(picture, stride, size.0, *area)?;
                    commands.push(protocol::transfer(resource, *area, size.0));
                }
                commands.extend(areas.iter().map(|area| protocol::flush(resource, *area)));
                if !commands.is_empty() {
                    self.run(&commands).await?;
                }
            }
            old => {
                self.copy(picture, stride, size.0, whole)?;
                self.last += 1;
                let resource = self.last;
                let length = size.0 * size.1 * 4;
                let address = self.gpu.picture().1;
                let mut commands = Vec::from([
                    protocol::create(resource, protocol::B8G8R8X8, size.0, size.1),
                    protocol::attach(resource, address, length),
                    protocol::transfer(resource, whole, size.0),
                    protocol::set_scanout(resource, whole),
                    protocol::flush(resource, whole),
                ]);
                commands.extend(old.map(|(old, _)| protocol::unref(old)));
                self.run(&commands).await?;
                self.shown = Some((resource, size));
                // The host may have forgotten it with the old size.
                if self.visible {
                    self.update_pointer().await?;
                }
            }
        }
        Ok(())
    }

    fn copy(
        &mut self,
        source: &Mapping,
        stride: usize,
        width: u32,
        area: Area,
    ) -> Result<(), Error> {
        let (target, _) = self.gpu.picture();
        let bytes = area.width as usize * 4;
        let mut row = alloc::vec![0; bytes];
        for y in area.y as usize..(area.y + area.height) as usize {
            let from = y * stride + area.x as usize * 4;
            let to = (y * width as usize + area.x as usize) * 4;
            source
                .read_bytes(from, &mut row)
                .and_then(|()| target.write_bytes(to, &row))
                .map_err(|_| Error("a picture does not fit"))?;
        }
        Ok(())
    }

    /// Sets the image of the pointer, `width` by `height` pixels of 4 bytes
    /// with straight alpha; nothing hides it. False if it is too large.
    pub async fn set_cursor(
        &mut self,
        image: &[u8],
        width: u32,
        height: u32,
        hot: (u32, u32),
    ) -> Result<bool, Error> {
        if width == 0 || height == 0 {
            self.visible = false;
            if self.cursor.is_some() {
                self.update_pointer().await?;
            }
            return Ok(true);
        }
        let fits = width <= CURSOR
            && height <= CURSOR
            && hot.0 < width
            && hot.1 < height
            && image.len() >= width as usize * height as usize * 4;
        if !fits {
            return Ok(false);
        }
        let side = CURSOR as usize * 4;
        let mut square = alloc::vec![0; side * CURSOR as usize];
        let row = width as usize * 4;
        for (target, source) in square
            .chunks_mut(side)
            .zip(image.chunks(row))
            .take(height as usize)
        {
            target[..row].copy_from_slice(&source[..row]);
        }
        let (memory, address) = self.gpu.cursor();
        memory
            .write_bytes(0, &square)
            .map_err(|_| Error("no memory for the pointer"))?;
        let whole = Area {
            x: 0,
            y: 0,
            width: CURSOR,
            height: CURSOR,
        };
        let mut commands = Vec::new();
        let resource = match self.cursor {
            Some(resource) => resource,
            None => {
                self.last += 1;
                let resource = self.last;
                commands.push(protocol::create(
                    resource,
                    protocol::B8G8R8A8,
                    CURSOR,
                    CURSOR,
                ));
                commands.push(protocol::attach(resource, address, square.len() as u32));
                resource
            }
        };
        commands.push(protocol::transfer(resource, whole, CURSOR));
        self.run(&commands).await?;
        self.cursor = Some(resource);
        self.hot = hot;
        self.visible = true;
        self.update_pointer().await?;
        Ok(true)
    }

    async fn update_pointer(&mut self) -> Result<(), Error> {
        let resource = self.cursor.filter(|_| self.visible).unwrap_or(0);
        let (x, y) = self.pointer;
        let command = protocol::cursor(protocol::UPDATE_CURSOR, x, y, resource, self.hot);
        self.gpu.pointer(command).await
    }

    pub async fn move_cursor(&mut self, x: u32, y: u32) {
        if self.pointer == (x, y) {
            return;
        }
        self.pointer = (x, y);
        let Some(resource) = self.cursor.filter(|_| self.visible) else {
            return;
        };
        let command = protocol::cursor(protocol::MOVE_CURSOR, x, y, resource, self.hot);
        if let Err(error) = self.gpu.pointer(command).await {
            warn!("the pointer does not move: {error}");
        }
    }
}

/// The visible parts of the damage: never more than the whole picture and
/// never more than [`AREAS`].
fn areas(damage: &[Rect], size: (u32, u32)) -> Vec<Area> {
    let clip = |start: i32, length: u32, limit: u32| {
        let end = (i64::from(start) + i64::from(length)).clamp(0, limit.into());
        let start = i64::from(start).clamp(0, limit.into());
        (start < end).then_some((start as u32, (end - start) as u32))
    };
    let mut areas: Vec<Area> = damage
        .iter()
        .filter_map(|rect| {
            let (x, width) = clip(rect.x, rect.width, size.0)?;
            let (y, height) = clip(rect.y, rect.height, size.1)?;
            Some(Area {
                x,
                y,
                width,
                height,
            })
        })
        .collect();
    let pixels = |area: &Area| u64::from(area.width) * u64::from(area.height);
    let total: u64 = areas.iter().map(pixels).sum();
    if areas.len() > AREAS || total > u64::from(size.0) * u64::from(size.1) {
        let joined = areas.iter().copied().reduce(|a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Area {
                x,
                y,
                width: (a.x + a.width).max(b.x + b.width) - x,
                height: (a.y + a.height).max(b.y + b.height) - y,
            }
        });
        areas = joined.into_iter().collect();
    }
    areas
}
