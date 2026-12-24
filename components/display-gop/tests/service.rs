//! The driver with a framebuffer in ordinary memory.

use synordel_contracts::common::{Rect, Value};
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{Client, DisplayError, Mode};
use synordel_contracts::{CallError, Contract};
use synordel_display_gop::{Screen, run};
use synordel_rt::exec::block_on;
use synordel_rt::testing::Builder;
use synordel_rt::{Memory, Rights, Startup};

const WIDTH: usize = 40;
const HEIGHT: usize = 20;
/// The hardware has longer rows than the picture.
const STRIDE: usize = 192;

async fn driver(startup: Startup) {
    let screen = Screen::from_grants(&startup).unwrap();
    run(startup, screen).await;
}

fn pixel(memory: &Memory, offset: usize) -> u32 {
    let mut bytes = [0; 4];
    memory.read(offset, &mut bytes).unwrap();
    u32::from_le_bytes(bytes)
}

fn with_driver<F: Future<Output = ()>>(format: i64, test: impl FnOnce(Client, Memory) -> F) {
    block_on(async {
        let memory = Memory::create(STRIDE * HEIGHT).unwrap();
        let grant = memory.duplicate(Rights::SAME).unwrap();
        let driver = Builder::new()
            .capability("framebuffer", grant)
            .argument("framebuffer.width", Value::Int(WIDTH as i64))
            .argument("framebuffer.height", Value::Int(HEIGHT as i64))
            .argument("framebuffer.stride", Value::Int(STRIDE as i64))
            .argument("framebuffer.format", Value::Int(format))
            .spawn("display", driver);
        test(driver.connect::<Display>().unwrap(), memory).await;
        assert_eq!(driver.terminate().await, 0);
    });
}

fn picture() -> Memory {
    let memory = Memory::create(WIDTH * HEIGHT * 4).unwrap();
    let pixels: Vec<u8> = (0..WIDTH * HEIGHT)
        .flat_map(|index| (0x0011_0000 + index as u32).to_le_bytes())
        .collect();
    memory.write(0, &pixels).unwrap();
    memory
}

#[test]
fn only_damaged_areas_are_copied() {
    assert_eq!(Display::NAME, "synordel.device.Display");
    for (format, expected) in [(0, 0x0011_00fd), (1, 0x00fd_0011)] {
        with_driver(format, |display, screen| async move {
            let id = display
                .attach_buffer(picture(), WIDTH as u32, HEIGHT as u32, WIDTH as u32 * 4)
                .await
                .unwrap();
            let damage = Rect {
                x: 10,
                y: 5,
                width: 20,
                height: 3,
            };
            display.present(id, &[damage]).await.unwrap();
            let at = |x: usize, y: usize| pixel(&screen, y * STRIDE + x * 4);
            assert_eq!(at(13, 6), expected);
            for (x, y) in [(9, 5), (30, 5), (10, 4), (10, 8)] {
                assert_eq!(at(x, y), 0, "{x} {y}");
            }
            for (x, y) in [(10, 5), (29, 5), (10, 7), (29, 7)] {
                assert_ne!(at(x, y), 0, "{x} {y}");
            }
        });
    }
}

#[test]
fn unusable_buffers_and_modes_are_refused() {
    with_driver(0, |display, _| async move {
        let mode = display.mode().await.unwrap();
        assert_eq!((mode.width, mode.height), (40, 20));
        assert_eq!(display.modes().await.unwrap(), [mode]);
        assert_eq!(display.set_mode(mode).await, Ok(()));
        let other = Mode { width: 41, ..mode };
        assert_eq!(
            display.set_mode(other).await,
            Err(CallError::Service(DisplayError::BadMode))
        );
        let refused = Err(CallError::Service(DisplayError::BadBuffer));
        for (width, height, stride) in [
            (39, 20, 160),
            (40, 21, 160),
            (40, 20, 156),
            (40, 20, 162),
            (40, 20, u32::MAX - 3),
            (40, 20, 4096),
        ] {
            let result = display.attach_buffer(picture(), width, height, stride);
            assert_eq!(result.await, refused);
        }
        for _ in 0..8 {
            display.attach_buffer(picture(), 40, 20, 160).await.unwrap();
        }
        let ninth = display.attach_buffer(picture(), 40, 20, 160).await;
        assert_eq!(ninth, refused);
        assert_eq!(
            display.present(99, &[]).await,
            Err(CallError::Service(DisplayError::BadBuffer))
        );
    });
}
