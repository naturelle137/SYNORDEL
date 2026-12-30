//! The application with the real store and the real decoder. Pictures land in
//! `build/image`.

use std::rc::Rc;

use synordel_appkit::contracts::common::{ObjectId, Origin};
use synordel_appkit::contracts::image::ImageDecoder;
use synordel_appkit::ui::testing::Setup;
use synordel_i18n::Language;
use synordel_image::Viewer;
use synordel_objects_ui::testing::{Live, System};
use synordel_rt::exec::block_on;
use synordel_rt::testing::Component;

fn file(width: u32, height: u32, transparent: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_pixel_dims(Some(png::PixelDimensions {
        xppu: 2835,
        yppu: 2835,
        unit: png::Unit::Meter,
    }));
    let mut writer = encoder.write_header().unwrap();
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            // A diamond on a slope of colour.
            let (dx, dy) = ((x * 2).abs_diff(width), (y * 2).abs_diff(height));
            let inside = dx * height + dy * width < width * height / 2;
            let shade = (y * 160 / height) as u8;
            data.extend(match inside {
                true => [0x39, 0x7F, 0xCB, 255],
                false if transparent => [0, 0, 0, 0],
                false => [20, 40 + shade / 2, 60 + shade, 255],
            });
        }
    }
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    out
}

/// A photo as a camera writes it that was held upright: stored lying, with
/// the orientation in Exif.
fn photo(width: u16, height: u16, progressive: bool) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            // Sky on the left of the file, which is the top of the picture.
            let sky = x < width * 2 / 5;
            let shade = (u32::from(y) * 60 / u32::from(height)) as u8;
            data.extend(match sky {
                true => [90, 150, 200 + shade / 2],
                false => [40 + shade, 110, 60],
            });
        }
    }
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 90);
    encoder.set_progressive(progressive);
    // Exif with the orientation 6 alone.
    let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    encoder.add_app_segment(1, exif).unwrap();
    let color = jpeg_encoder::ColorType::Rgb;
    encoder.encode(&data, width, height, color).unwrap();
    out
}

fn setup() -> Setup {
    Setup {
        width: 960,
        height: 680,
        ..Setup::default()
    }
}

async fn show(
    system: &System,
    file: &[u8],
    setup: Setup,
    play: impl AsyncFnOnce(Live<Viewer>, ObjectId) + 'static,
) {
    let store = system.store.client();
    let kind = match file.starts_with(&[0xFF, 0xD8]) {
        true => "image/jpeg",
        false => "image/png",
    };
    let made = store.create(kind, "Skizze vom Balkon", file, &[], Origin::User, "test");
    let id = made.await.unwrap().id;
    let decoder = Component::spawn("decoder-png", synordel_decoder_png::run);
    decoder.ready().await;
    let jpeg = Component::spawn("decoder-jpeg", synordel_decoder_jpeg::run);
    jpeg.ready().await;
    let grants = system
        .application(id, "image")
        .service::<ImageDecoder>("decoder", &decoder)
        .service::<ImageDecoder>("decoder-jpeg", &jpeg);
    let run = system.run(
        "image",
        grants,
        setup,
        |kit| Viewer::new(kit),
        async move |live| play(live, id).await,
    );
    run.await;
}

#[test]
fn zoom_and_information() {
    block_on(async {
        let system = Rc::new(System::new().await);
        show(
            &system,
            &file(1600, 1000, false),
            setup(),
            async move |mut app, _| {
                app.expect("60\\u{a0}%").await;
                app.save("image", "fitting");
                app.press("Größer").await;
                app.expect("75\\u{a0}%").await;
                app.press("Originalgröße").await;
                app.expect("100\\u{a0}%").await;
                app.drag((400, 300), (300, 200));
                app.save("image", "original");
                app.press("Informationen").await;
                app.expect("1600 × 1000 Bildpunkte (1,6 MP)").await;
                assert!(app.outline().contains("72 Punkte pro Zoll"));
                app.press("Einpassen").await;
                app.save("image", "information");
                assert!(app.repaint_error().0 <= 2);
                app.keys("Ctrl+I").await;
                // By keyboard: the picture has the focus.
                app.press("Skizze vom Balkon").await;
                app.type_text("+");
                app.expect("75\\u{a0}%").await;
                app.type_text("0");
                app.expect("60\\u{a0}%").await;
            },
        )
        .await;
    });
}

#[test]
fn transparency_and_small_pictures() {
    block_on(async {
        let system = Rc::new(System::new().await);
        show(
            &system,
            &file(200, 160, true),
            setup(),
            async move |mut app, _| {
                app.expect("100\\u{a0}%").await;
                for _ in 0..6 {
                    app.press("Größer").await;
                }
                app.save("image", "transparent");
            },
        )
        .await;
    });
}

#[test]
fn damaged_and_foreign_files_are_explained() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let whole = file(400, 300, false);
        show(
            &system,
            &whole[..whole.len() / 2],
            setup(),
            async move |mut app, _| {
                app.expect("Das Bild ist beschädigt. Lesbar sind").await;
                app.save("image", "damaged");
            },
        )
        .await;
        let inner = system.clone();
        show(
            &system,
            b"GIF89a nichts",
            setup(),
            async move |mut app, id| {
                app.expect("Lesbar sind PNG und JPEG.").await;
                app.save("image", "foreign");
                // The object gets another content: shown at once.
                let store = inner.store.client();
                let access = synordel_appkit::contracts::storage::object_store::Access {
                    read: true,
                    write: true,
                    delegate: false,
                };
                let object = store.open(id, access, "test").await.unwrap().into_client();
                let head = object.info().await.unwrap().head;
                object
                    .commit(head, &file(300, 300, false), "Neu")
                    .await
                    .unwrap();
                app.expect("100\\u{a0}%").await;
            },
        )
        .await;
    });
}

#[test]
fn photos_stand_upright_and_damage_is_explained() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let file = photo(1600, 1200, false);
        show(&system, &file, setup(), async move |mut app, _| {
            app.expect("%").await;
            app.press("Informationen").await;
            app.expect("1200 × 1600 Bildpunkte (1,9 MP)").await;
            app.expect("Bild (JPEG)").await;
            app.save("image", "photo");
        })
        .await;
        for (progressive, sentence) in [
            (false, "Das Bild ist beschädigt. Lesbar sind"),
            (
                true,
                "Das Bild ist beschädigt und nur unvollständig lesbar.",
            ),
        ] {
            let file = photo(800, 600, progressive);
            let cut = &file[..file.len() * 2 / 3];
            show(&system, cut, setup(), async move |mut app, _| {
                app.expect(sentence).await;
                app.save("image", "photo-cut");
            })
            .await;
        }
        show(
            &system,
            b"\xff\xd8\xff nichts",
            setup(),
            async move |mut app, _| {
                app.expect("Das Bild ist beschädigt und lässt sich nicht lesen.")
                    .await;
            },
        )
        .await;
    });
}

#[test]
fn a_decoder_that_ends_does_not_take_the_viewer_with_it() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let store = system.store.client();
        let made = store.create("image/png", "Böse", b"x", &[], Origin::User, "test");
        let id = made.await.unwrap().id;
        // Takes the request and is gone.
        let grants = system.application(id, "image").connection("decoder", drop);
        let run = system.run(
            "image",
            grants,
            setup(),
            |kit| Viewer::new(kit),
            async |mut app| {
                app.expect("Das Bild konnte nicht gelesen werden.").await;
                app.save("image", "decoder-gone");
            },
        );
        run.await;
    });
}

#[test]
fn pictures_of_all_variants() {
    block_on(async {
        let system = Rc::new(System::new().await);
        for (name, language, dark, scale, width) in [
            ("light", Language::German, false, 100, 960),
            ("english", Language::English, true, 100, 960),
            ("large", Language::German, true, 150, 960),
            ("narrow", Language::German, true, 100, 420),
        ] {
            let setup = Setup {
                language,
                dark,
                scale,
                width,
                ..setup()
            };
            show(
                &system,
                &file(1200, 720, false),
                setup,
                async move |mut app, _| {
                    app.expect("%").await;
                    app.keys("Ctrl+I").await;
                    app.save("image", name);
                },
            )
            .await;
        }
    });
}
