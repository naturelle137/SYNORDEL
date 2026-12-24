//! The component behind its contract.

use synordel_contracts::common::Size;
use synordel_contracts::image::ImageDecoder;
use synordel_contracts::image::image_decoder::{Colors, DecodeError};
use synordel_rt::exec::block_on;
use synordel_rt::testing::Component;
use synordel_rt::{Access, Memory};

fn memory(bytes: &[u8]) -> Memory {
    let memory = Memory::create(bytes.len().max(1)).unwrap();
    memory.write(0, bytes).unwrap();
    memory
}

fn picture(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let data: Vec<u8> = (0..width * height)
        .flat_map(|i| [(i % width) as u8, 20, 30])
        .collect();
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn pictures_through_the_contract() {
    block_on(async {
        let decoder = Component::spawn("decoder-png", synordel_decoder_png::run);
        let client = decoder.connect::<ImageDecoder>().unwrap();
        let file = picture(200, 100);
        let length = file.len() as u64;
        let done = client.decode(memory(&file), length, None).await.unwrap();
        assert_eq!(
            (done.size.width, done.size.height, done.rows),
            (200, 100, 100)
        );
        assert_eq!((done.info.colors, done.info.bits), (Colors::Rgb, 8));
        let pixels = done.pixels.map(Access::Read).unwrap();
        let pixels: &[u32] = pixels.as_slice_of();
        assert_eq!(pixels[150], 0xFF96_141E);

        let limit = Some(Size {
            width: 50,
            height: 50,
        });
        let done = client.decode(memory(&file), length, limit).await.unwrap();
        assert_eq!((done.size.width, done.size.height), (50, 25));
        assert_eq!((done.info.size.width, done.rows), (200, 100));

        // A length beyond the memory, something else, nothing.
        let refused = |result: Result<_, synordel_contracts::CallError<DecodeError>>| match result {
            Err(synordel_contracts::CallError::Service(error)) => error,
            _ => panic!("accepted"),
        };
        let far = client.decode(memory(&file), 1 << 20, None).await;
        assert_eq!(refused(far.map(drop)), DecodeError::Damaged);
        let huge = client.decode(memory(&file), u64::MAX, None).await;
        assert_eq!(refused(huge.map(drop)), DecodeError::TooLarge);
        let text = client.decode(memory(b"hello"), 5, None).await;
        assert_eq!(refused(text.map(drop)), DecodeError::Unsupported);
        let empty = client.decode(memory(b""), 0, None).await;
        assert_eq!(refused(empty.map(drop)), DecodeError::Unsupported);
    });
}
