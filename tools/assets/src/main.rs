//! Generates everything in `brand/generated` from the brand sources:
//! `cargo run -p synordel-assets -- all`. The output is committed; run it
//! again after changing fonts, icons or logo sources.

mod brand;
mod icons;
mod sheet;
mod svg;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "usage: synordel-assets <command>
  all             fonts, icons, brand
  fonts           static font subsets (needs python3 with fonttools)
  icons           icon table from brand/icons
  brand           mark and wordmark outlines, logo SVGs, boot graphics
  sheet [folder]  contact sheets of icons and type as PNG (default: build/sheets)";

fn fonts(root: &Path) -> Result<(), String> {
    let status = Command::new("python3")
        .arg(root.join("tools/assets/fonts.py"))
        .arg(root)
        .status()
        .map_err(|e| format!("python3: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("fonts.py: {status}"))
    }
}

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository");
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let result = match command.as_str() {
        "all" => fonts(&root)
            .and_then(|()| icons::generate(&root))
            .and_then(|()| brand::generate(&root)),
        "fonts" => fonts(&root),
        "icons" => icons::generate(&root),
        "brand" => brand::generate(&root),
        "sheet" => {
            let folder = args
                .next()
                .map_or_else(|| root.join("build/sheets"), PathBuf::from);
            sheet::generate(&root, &folder)
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
