//! Update packages (`lib/update/src/package.rs`), made from a system image.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Args;
use synordel_contracts::manifest::Manifest;
use synordel_idl::wire;
use synordel_update::Version;
use synordel_update::package::{self, Contents, TEST_SEED};

use crate::{bundle, image, system};

#[derive(Args)]
#[group(skip)]
pub struct Options {
    /// System image whose default generation goes into the package.
    #[arg(long, value_name = "IMAGE")]
    pub image: PathBuf,
    /// Result, such as `synordel-0.2.0.update`.
    #[arg(long, value_name = "FILE")]
    pub output: PathBuf,
    /// File with the 32 bytes of the signing key; default is the public test
    /// key, which only development images accept.
    #[arg(long, value_name = "FILE")]
    pub key: Option<PathBuf>,
    /// Says that the package is this version instead of the image's.
    #[arg(long, value_name = "X.Y.Z")]
    pub version: Option<String>,
    /// Changes in German, a Markdown list.
    #[arg(long, value_name = "FILE")]
    pub notes_de: Option<PathBuf>,
    /// Changes in English, a Markdown list.
    #[arg(long, value_name = "FILE")]
    pub notes_en: Option<PathBuf>,
}

pub fn package(options: &Options) -> Result<()> {
    let seed = match &options.key {
        None => TEST_SEED,
        Some(path) => {
            let data = fs::read(path).with_context(|| path.display().to_string())?;
            let data = data.try_into().ok();
            data.context("the key file has not 32 bytes")?
        }
    };
    let notes = |file: &Option<PathBuf>| -> Result<Vec<String>> {
        match file {
            None => Ok(Vec::new()),
            Some(path) => {
                let text = fs::read_to_string(path).with_context(|| path.display().to_string())?;
                Ok(list(&text))
            }
        }
    };
    let mut parts = Parts::read(&options.image, options.version.as_deref())?;
    parts.notes_de = notes(&options.notes_de)?;
    parts.notes_en = notes(&options.notes_en)?;
    fs::write(&options.output, parts.sign(seed)?)
        .with_context(|| format!("cannot write {}", options.output.display()))?;
    println!("{}", options.output.display());
    Ok(())
}

/// The items of a Markdown list, each in one line.
fn list(text: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(item) = trimmed.strip_prefix("- ") {
            items.push(item.to_owned());
        } else if line.starts_with(' ') && !trimmed.is_empty() {
            if let Some(last) = items.last_mut() {
                last.push(' ');
                last.push_str(trimmed);
            }
        }
    }
    items
}

/// What a package is made of.
pub struct Parts {
    pub version: Version,
    pub notes_de: Vec<String>,
    pub notes_en: Vec<String>,
    pub core: Vec<u8>,
    pub bundle: Vec<u8>,
}

impl Parts {
    /// The default generation of `image`; with `version` it says it is that
    /// one, inside of the bundle as well.
    pub fn read(image: &Path, version: Option<&str>) -> Result<Parts> {
        let (_, generation) = image::read_system(image)?;
        let mut contents = bundle::read(&generation.bundle)?;
        let entry = contents
            .get(system::ENTRY)
            .context("the image has no manifest")?;
        let mut manifest: Manifest =
            wire::from_bytes(entry).map_err(|error| anyhow::anyhow!("manifest: {error}"))?;
        if let Some(version) = version {
            manifest.version = version.to_owned();
        }
        let version = Version::parse(&manifest.version)
            .with_context(|| format!("`{}` is not a version", manifest.version))?;
        let bytes =
            wire::to_bytes(manifest).map_err(|error| anyhow::anyhow!("manifest: {error}"))?;
        contents.insert(system::ENTRY.to_owned(), bytes);
        Ok(Parts {
            version,
            notes_de: Vec::new(),
            notes_en: Vec::new(),
            core: generation.core,
            bundle: bundle::write(generation.number, &contents)?,
        })
    }

    pub fn sign(&self, seed: [u8; 32]) -> Result<Vec<u8>> {
        let de: Vec<&str> = self.notes_de.iter().map(String::as_str).collect();
        let en: Vec<&str> = self.notes_en.iter().map(String::as_str).collect();
        let contents = Contents {
            version: self.version,
            notes_de: &de,
            notes_en: &en,
            core: &self.core,
            bundle: &self.bundle,
        };
        let file = package::write(&contents, seed).context("the notes are too long")?;
        ensure!(
            file.len() as u64 <= package::PACKAGE_MAX,
            "the package is larger than a system reads"
        );
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_the_items_of_a_list() {
        let text = "## 0.2.0\n\n- One thing\n  over two lines.\n- Another.\n\nA remark.\n";
        assert_eq!(list(text), ["One thing over two lines.", "Another."]);
    }
}
