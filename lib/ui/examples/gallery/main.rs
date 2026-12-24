//! Renders the widgets to PNG files.
//!
//! ```text
//! cargo run -p synordel-ui --example gallery                 all to build/gallery
//! cargo run -p synordel-ui --example gallery -- note --light --en --scale 200
//! cargo run -p synordel-ui --example gallery -- controls --play script.txt
//! ```
//!
//! Options: `--light --dark --de --en --scale N --size WxH --out DIR --play
//! FILE`. Without a theme or language all combinations are drawn. A script is
//! described at `testing::Stage::play`.

mod scenes;

use std::path::{Path, PathBuf};

use scenes::{Gallery, SHOTS, Scene, language};
use synordel_ui::gfx::Image;
use synordel_ui::testing::{Setup, Stage};

fn save(path: &Path, image: &Image) {
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut encoder = png::Encoder::new(file, image.width(), image.height());
        encoder.set_color(png::ColorType::Rgb);
        let bytes: Vec<u8> = image
            .pixels()
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .collect();
        encoder.write_header()?.write_image_data(&bytes)?;
        Ok(())
    };
    match write() {
        Ok(()) => println!("{}", path.display()),
        Err(error) => {
            eprintln!("{}: {error}", path.display());
            std::process::exit(1);
        }
    }
}

struct Options {
    shots: Vec<(&'static str, Scene, &'static str)>,
    dark: Vec<bool>,
    languages: Vec<String>,
    scale: u32,
    size: (i32, i32),
    out: PathBuf,
    script: Option<String>,
}

fn options() -> Result<Options, String> {
    let mut options = Options {
        shots: Vec::new(),
        dark: Vec::new(),
        languages: Vec::new(),
        scale: 100,
        size: (1000, 640),
        out: "build/gallery".into(),
        script: None,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--dark" => options.dark.push(true),
            "--light" => options.dark.push(false),
            "--de" | "--en" => options.languages.push(argument[2..].into()),
            "--scale" => options.scale = value()?.parse().map_err(|_| "bad scale")?,
            "--size" => {
                let text = value()?;
                let sides = text
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                options.size = sides.ok_or("--size needs WIDTHxHEIGHT")?;
            }
            "--out" => options.out = value()?.into(),
            "--play" => {
                let path = value()?;
                let script = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                options.script = Some(script);
            }
            name => {
                let shot = SHOTS.into_iter().find(|s| s.0 == name);
                let shot = shot.ok_or(format!("no picture or option {name:?}"))?;
                options.shots.push(shot);
            }
        }
    }
    if options.shots.is_empty() {
        options.shots = SHOTS.to_vec();
    }
    if options.dark.is_empty() {
        options.dark = vec![true, false];
    }
    if options.languages.is_empty() {
        options.languages = vec!["de".into(), "en".into()];
    }
    Ok(options)
}

fn main() {
    let options = options().unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });
    for (name, scene, before) in &options.shots {
        for &dark in &options.dark {
            for code in &options.languages {
                let setup = Setup {
                    width: options.size.0,
                    height: options.size.1,
                    scale: options.scale,
                    dark,
                    language: language(code),
                    ..Setup::default()
                };
                let mut stage = Stage::new(Gallery::new(*scene), setup);
                stage.rest();
                let theme = if dark { "dark" } else { "light" };
                let path = |part: &str| {
                    let scale = options.scale;
                    options
                        .out
                        .join(format!("{name}{part}-{theme}-{code}-{scale}.png"))
                };
                if let Err(error) = stage.play(before, |_, _| {}) {
                    eprintln!("{name}: {error}");
                    std::process::exit(1);
                }
                let Some(script) = &options.script else {
                    save(&path(""), stage.image());
                    continue;
                };
                let shots = |part: &str, image: &Image| save(&path(&format!("-{part}")), image);
                if let Err(error) = stage.play(script, shots) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
    }
}
