//! The driver over a virtio-gpu that exists only in memory and keeps to the
//! specification: resources, their backing, transfers and the scan-out.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_contracts::CallError;
use synordel_contracts::common::Rect;
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{DisplayError, Event, Mode};
use synordel_display_virtio::{Gpu, LARGEST, SMALLEST, Screen, serve};
use synordel_rt::exec::block_on;
use synordel_rt::sync::Notify;
use synordel_rt::testing::Component;
use synordel_rt::{Access, Mapping, Memory};
use synordel_virtio::Error;

const PICTURE: u64 = 0x10_0000;
const CURSOR: u64 = 1 << 32;

#[derive(Default)]
struct Resource {
    format: u32,
    size: (u32, u32),
    backing: Option<(u64, u32)>,
    pixels: Vec<u32>,
}

/// Kind, position, resource and hot spot of a pointer command.
type Pointer = (u32, (u32, u32), u32, (u32, u32));

#[derive(Default)]
struct Model {
    wish: (u32, u32),
    resources: BTreeMap<u32, Resource>,
    scanout: Option<u32>,
    /// What the host shows.
    screen: Vec<u32>,
    size: (u32, u32),
    /// Kinds of the commands, and pixels transferred.
    commands: Vec<u32>,
    transferred: u64,
    /// The last one.
    pointer: Option<Pointer>,
    refuse: bool,
}

struct Fake {
    model: Rc<RefCell<Model>>,
    picture: (Memory, Mapping),
    cursor: (Memory, Mapping),
}

fn mapped(size: usize) -> (Memory, Mapping) {
    let memory = Memory::create(size).unwrap();
    let mapping = memory.map(Access::ReadWrite).unwrap();
    (memory, mapping)
}

impl Fake {
    fn new(wish: (u32, u32), room: (u32, u32)) -> (Fake, Rc<RefCell<Model>>) {
        let model = Rc::new(RefCell::new(Model {
            wish,
            ..Model::default()
        }));
        let fake = Fake {
            model: model.clone(),
            picture: mapped((room.0 * room.1 * 4) as usize),
            cursor: mapped(64 * 64 * 4),
        };
        (fake, model)
    }

    fn pixel(&self, address: u64) -> u32 {
        let (memory, offset) = match address >= CURSOR {
            true => (&self.cursor.0, address - CURSOR),
            false => (&self.picture.0, address - PICTURE),
        };
        let mut bytes = [0; 4];
        memory.read(offset as usize, &mut bytes).unwrap();
        u32::from_le_bytes(bytes)
    }

    fn run(&self, command: &[u8]) -> Vec<u8> {
        let word = |index: usize| {
            let at = 24 + 4 * index;
            u32::from_le_bytes(command[at..at + 4].try_into().unwrap())
        };
        let kind = u32::from_le_bytes(command[..4].try_into().unwrap());
        let mut model = self.model.borrow_mut();
        let model = &mut *model;
        model.commands.push(kind);
        let mut response = vec![0; 408];
        let mut answer = 0x1100u32;
        match kind {
            0x100 => {
                answer = 0x1101;
                let (width, height) = model.wish;
                for (at, value) in [(32, width), (36, height), (40, 1)] {
                    response[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
            0x101 => {
                let size = (word(2), word(3));
                let resource = Resource {
                    format: word(1),
                    size,
                    backing: None,
                    pixels: vec![0; (size.0 * size.1) as usize],
                };
                assert!(model.resources.insert(word(0), resource).is_none());
            }
            0x102 => {
                assert_ne!(model.scanout, Some(word(0)), "the scan-out is given away");
                assert!(model.resources.remove(&word(0)).is_some());
            }
            0x103 => {
                let resource = &model.resources[&word(5)];
                assert_eq!((word(2), word(3)), resource.size);
                model.scanout = Some(word(5));
                model.size = resource.size;
                model.screen = vec![0; resource.pixels.len()];
            }
            0x104 => {
                let id = word(4);
                if model.scanout == Some(id) {
                    model.screen = model.resources[&id].pixels.clone();
                }
            }
            0x105 => {
                let (x, y, width, height) = (word(0), word(1), word(2), word(3));
                let offset = u64::from(word(4)) | u64::from(word(5)) << 32;
                let resource = model.resources.get_mut(&word(6)).unwrap();
                let (row, rows) = resource.size;
                assert!(x + width <= row && y + height <= rows);
                let (address, length) = resource.backing.unwrap();
                assert!(length >= row * rows * 4);
                for line in 0..height {
                    for column in 0..width {
                        let from = offset + u64::from(line * row + column) * 4;
                        let to = (y + line) * row + x + column;
                        resource.pixels[to as usize] = self.pixel(address + from);
                        model.transferred += 1;
                    }
                }
            }
            0x106 => {
                assert_eq!(word(1), 1);
                let address = u64::from(word(2)) | u64::from(word(3)) << 32;
                model.resources.get_mut(&word(0)).unwrap().backing = Some((address, word(4)));
            }
            _ => panic!("unknown command {kind:#x}"),
        }
        if model.refuse {
            answer = 0x1200;
        }
        response[..4].copy_from_slice(&answer.to_le_bytes());
        response
    }
}

impl Gpu for Fake {
    async fn control(&mut self, commands: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, Error> {
        Ok(commands.iter().map(|command| self.run(command)).collect())
    }

    async fn pointer(&mut self, command: Vec<u8>) -> Result<(), Error> {
        let word = |index: usize| {
            let at = 24 + 4 * index;
            u32::from_le_bytes(command[at..at + 4].try_into().unwrap())
        };
        let kind = u32::from_le_bytes(command[..4].try_into().unwrap());
        self.model.borrow_mut().pointer =
            Some((kind, (word(1), word(2)), word(4), (word(5), word(6))));
        Ok(())
    }

    fn picture(&mut self) -> (&mut Mapping, u64) {
        (&mut self.picture.1, PICTURE)
    }

    fn cursor(&mut self) -> (&mut Mapping, u64) {
        (&mut self.cursor.1, CURSOR)
    }
}

/// A picture of `size` whose pixels say where they are.
fn picture(size: (u32, u32), seed: u32) -> (Memory, Mapping) {
    let (memory, mut mapping) = mapped((size.0 * size.1 * 4) as usize);
    for (index, pixel) in mapping.as_mut_slice_of::<u32>().iter_mut().enumerate() {
        *pixel = seed + index as u32;
    }
    (memory, mapping)
}

fn whole(size: (u32, u32)) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: size.0,
        height: size.1,
    }
}

#[test]
fn the_size_of_the_host_is_followed_without_an_empty_picture() {
    block_on(async {
        let (fake, model) = Fake::new((800, 600), LARGEST);
        let mut screen = Screen::new(fake).await.unwrap();
        assert_eq!((screen.mode().width, screen.mode().height), (800, 600));
        assert_eq!(
            model.borrow().scanout,
            None,
            "nothing changes before a picture"
        );

        let (_memory, pixels) = picture((800, 600), 7);
        let size = (800, 600);
        screen
            .present(&pixels, 3200, size, &[whole(size)])
            .await
            .unwrap();
        assert_eq!(
            model.borrow().screen,
            &pixels.as_slice_of::<u32>()[..(size.0 * size.1) as usize]
        );

        model.borrow_mut().wish = (1024, 700);
        assert!(screen.ask().await.unwrap());
        assert!(!screen.ask().await.unwrap(), "the same wish is no news");
        // Until there is a picture of the new size the old one stays.
        assert_eq!(model.borrow().size, (800, 600));
        let size = (1024, 700);
        let (_memory, pixels) = picture(size, 9);
        // Damage of a part, but the resource is new: everything is shown.
        screen.present(&pixels, 4096, size, &[]).await.unwrap();
        let model = model.borrow();
        assert_eq!(model.size, size);
        assert_eq!(
            model.screen,
            &pixels.as_slice_of::<u32>()[..(size.0 * size.1) as usize]
        );
        assert_eq!(model.resources.len(), 1, "the old resource is left over");
        assert_eq!(model.resources[&model.scanout.unwrap()].format, 2);
    });
}

#[test]
fn only_the_damage_is_transferred() {
    block_on(async {
        let size = (640, 480);
        let (fake, model) = Fake::new(size, LARGEST);
        let mut screen = Screen::new(fake).await.unwrap();
        let (_memory, mut pixels) = picture(size, 0);
        screen.present(&pixels, 2560, size, &[]).await.unwrap();
        model.borrow_mut().transferred = 0;
        pixels.as_mut_slice_of::<u32>().fill(5);
        let damage = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let areas = [
            damage(10, 20, 4, 3),
            damage(-5, -5, 7, 7),
            damage(638, 479, 99, 99),
        ];
        screen.present(&pixels, 2560, size, &areas).await.unwrap();
        assert_eq!(model.borrow().transferred, 12 + 4 + 2);
        assert_eq!(model.borrow().screen[20 * 640 + 10], 5);
        assert_eq!(model.borrow().screen[20 * 640 + 14], 20 * 640 + 14);
        // Nothing to see, nothing to say.
        let before = model.borrow().commands.len();
        screen
            .present(&pixels, 2560, size, &[damage(640, 0, 1, 1)])
            .await
            .unwrap();
        assert_eq!(model.borrow().commands.len(), before);
        // Many areas are joined, and never more than the picture is copied.
        for areas in [vec![damage(0, 0, 1, 1); 40], vec![whole(size); 8]] {
            model.borrow_mut().transferred = 0;
            screen.present(&pixels, 2560, size, &areas).await.unwrap();
            assert!(model.borrow().transferred <= 640 * 480);
        }
    });
}

#[test]
fn wishes_are_bounded_by_the_limits_and_the_memory() {
    block_on(async {
        for (wish, room, expected) in [
            ((100, 100), LARGEST, SMALLEST),
            ((u32::MAX, u32::MAX), LARGEST, LARGEST),
            ((3840, 2160), (2560, 1600), (3840, 1066)),
            ((2560, 1440), (2560, 1600), (2560, 1440)),
        ] {
            let (fake, _model) = Fake::new(wish, room);
            let mode = Screen::new(fake).await.unwrap().mode();
            assert_eq!((mode.width, mode.height), expected, "{wish:?}");
        }
    });
}

#[test]
fn a_refusing_device_is_an_error() {
    block_on(async {
        let size = (640, 480);
        let (fake, model) = Fake::new(size, LARGEST);
        let mut screen = Screen::new(fake).await.unwrap();
        model.borrow_mut().refuse = true;
        let (_memory, pixels) = picture(size, 0);
        assert!(screen.present(&pixels, 2560, size, &[]).await.is_err());
    });
}

#[test]
fn the_pointer_has_an_image_of_its_own() {
    block_on(async {
        let size = (640, 480);
        let (fake, model) = Fake::new(size, LARGEST);
        let mut screen = Screen::new(fake).await.unwrap();
        screen.move_cursor(3, 4).await;
        assert_eq!(model.borrow().pointer, None, "there is no pointer yet");
        let image = [0x55u8; 40 * 40 * 4];
        assert!(screen.set_cursor(&image, 40, 40, (2, 1)).await.unwrap());
        let (kind, at, resource, hot) = model.borrow().pointer.unwrap();
        assert_eq!((kind, at, hot), (0x300, (3, 4), (2, 1)));
        {
            let model = model.borrow();
            let cursor = &model.resources[&resource];
            assert_eq!((cursor.size, cursor.format), ((64, 64), 1));
            assert_eq!(cursor.pixels[39 * 64 + 39], 0x5555_5555);
            assert_eq!(cursor.pixels[39 * 64 + 40], 0);
            assert_eq!(cursor.pixels[40 * 64], 0);
        }
        screen.move_cursor(100, 200).await;
        let moved = (0x301, (100, 200), resource, (2, 1));
        assert_eq!(model.borrow().pointer, Some(moved));
        // A new size of the screen: the pointer is shown again.
        let (_memory, pixels) = picture(size, 0);
        screen.present(&pixels, 2560, size, &[]).await.unwrap();
        assert_eq!(model.borrow().pointer.unwrap().0, 0x300);
        // Too large, hidden.
        assert!(
            !screen
                .set_cursor(&[0; 65 * 65 * 4], 65, 65, (0, 0))
                .await
                .unwrap()
        );
        assert!(!screen.set_cursor(&image, 40, 40, (40, 0)).await.unwrap());
        assert!(
            !screen
                .set_cursor(&image[..16], 40, 40, (0, 0))
                .await
                .unwrap()
        );
        assert!(screen.set_cursor(&[], 0, 0, (0, 0)).await.unwrap());
        assert_eq!(model.borrow().pointer.unwrap().2, 0);
    });
}

#[test]
fn the_contract_tells_of_a_new_size() {
    block_on(async {
        let (fake, model) = Fake::new((800, 600), LARGEST);
        let screen = Screen::new(fake).await.unwrap();
        let changes = Rc::new(Notify::new());
        let raised = changes.clone();
        let driver = Component::spawn("display", |startup| serve(startup, screen, changes));
        driver.ready().await;
        let display = driver.connect::<Display>().unwrap();
        let mut events = display.events();
        let mode = display.mode().await.unwrap();
        assert_eq!((mode.width, mode.height), (800, 600));

        let refused = Err(CallError::Service(DisplayError::BadBuffer));
        let memory = || Memory::create(800 * 600 * 4).unwrap();
        for (width, height, stride) in [(801, 600, 3204), (800, 600, 3196), (800, 600, 3202)] {
            let result = display.attach_buffer(memory(), width, height, stride).await;
            assert_eq!(result, refused);
        }
        let first = display
            .attach_buffer(memory(), 800, 600, 3200)
            .await
            .unwrap();
        for _ in 0..3 {
            display
                .attach_buffer(memory(), 800, 600, 3200)
                .await
                .unwrap();
        }
        let fifth = display.attach_buffer(memory(), 800, 600, 3200).await;
        assert_eq!(fifth, refused);
        display.present(first, &[]).await.unwrap();
        display.detach_buffer(first).await.unwrap();
        assert_eq!(
            display.present(first, &[]).await,
            Err(CallError::Service(DisplayError::BadBuffer))
        );
        display
            .attach_buffer(memory(), 800, 600, 3200)
            .await
            .unwrap();

        model.borrow_mut().wish = (900, 700);
        raised.notify_one();
        let Some(Event::PreferredMode { mode }) = events.next().await else {
            panic!("no event");
        };
        assert_eq!((mode.width, mode.height), (900, 700));
        assert_eq!(display.set_mode(mode).await, Ok(()));
        let wrong = Mode { width: 100, ..mode };
        assert_eq!(
            display.set_mode(wrong).await,
            Err(CallError::Service(DisplayError::BadMode))
        );
        assert_eq!(driver.terminate().await, 0);
    });
}
