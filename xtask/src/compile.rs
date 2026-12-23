//! Compiles the three worlds: loader, kernel, components.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;

use crate::paths;

const LOADER_TARGET: &str = "x86_64-unknown-uefi";
const KERNEL_TARGET: &str = "x86_64-unknown-none";
const COMPONENT_TARGET: &str = "x86_64-synordel";
const LOADER: [&str; 4] = ["-p", "synordel-boot", "--target", LOADER_TARGET];
const KERNEL: [&str; 4] = ["-p", "synordel-core", "--target", KERNEL_TARGET];

#[derive(Args, Clone, Default)]
#[group(skip)]
pub struct Options {
    /// Build without optimisation of the release profile (faster, with checks).
    #[arg(long)]
    pub debug: bool,
    /// Use this kernel instead of compiling `core/`, e.g. to compare.
    #[arg(long, value_name = "ELF")]
    pub core: Option<PathBuf>,
}

impl Options {
    fn profile(&self) -> &'static str {
        if self.debug { "debug" } else { "release" }
    }
}

/// Finished programs, ready for the image.
pub struct Artifacts {
    pub loader: PathBuf,
    pub core: PathBuf,
    /// Bundle name without `component/` → program.
    pub components: BTreeMap<String, PathBuf>,
}

pub fn build(options: &Options) -> Result<Artifacts> {
    let profile = options.profile();
    let stripped = paths::output().join("programs");
    fs::create_dir_all(&stripped)?;

    cargo("build", options, &LOADER, &[])?;
    if options.core.is_none() {
        cargo("build", options, &KERNEL, &[])?;
    }
    let core = stripped.join("core.elf");
    strip(&kernel(options), &core)?;

    let components = compile_found(options, false)?;
    Ok(Artifacts {
        loader: paths::target()
            .join(LOADER_TARGET)
            .join(profile)
            .join("synordel-boot.efi"),
        core,
        components,
    })
}

/// The compiled kernel with its symbols.
pub fn kernel(options: &Options) -> PathBuf {
    options.core.clone().unwrap_or_else(|| {
        paths::target()
            .join(KERNEL_TARGET)
            .join(options.profile())
            .join("synordel-core")
    })
}

/// Components with `test = true`, which are only in test images: bundle name
/// without `component/` → program.
pub fn test_components(options: &Options) -> Result<BTreeMap<String, PathBuf>> {
    compile_found(options, true)
}

fn compile_found(options: &Options, test: bool) -> Result<BTreeMap<String, PathBuf>> {
    let mut found = find_components(&paths::root().join("components"))?;
    found.retain(|_, component| component.test == test);
    let names: Vec<&str> = found.values().map(|c| c.package.as_str()).collect();
    let programs = compile_components(options, &names)?;
    Ok(found.into_keys().zip(programs).collect())
}

/// Compiles a single component that is not part of the system.
pub fn component(options: &Options, package: &str) -> Result<PathBuf> {
    let programs = compile_components(options, &[package])?;
    programs.into_iter().next().context("no program")
}

/// Compiles programs for Synordel's own target; result in the same order.
fn compile_components(options: &Options, packages: &[&str]) -> Result<Vec<PathBuf>> {
    if packages.is_empty() {
        return Ok(Vec::new());
    }
    cargo("build", options, &component_arguments(packages)?, &[])?;
    let programs = paths::target()
        .join(COMPONENT_TARGET)
        .join(options.profile());
    packages
        .iter()
        .map(|package| {
            let stripped = paths::output().join("programs").join(package);
            strip(&programs.join(package), &stripped)?;
            Ok(stripped)
        })
        .collect()
}

fn component_arguments(packages: &[&str]) -> Result<Vec<String>> {
    let target = paths::root()
        .join("targets")
        .join(COMPONENT_TARGET)
        .with_extension("json");
    let mut arguments = vec![
        "-Zjson-target-spec".to_owned(),
        "-Zbuild-std=core,alloc,compiler_builtins".to_owned(),
        "-Zbuild-std-features=compiler-builtins-mem".to_owned(),
        "--target".to_owned(),
        target.to_str().context("path is not UTF-8")?.to_owned(),
    ];
    for package in packages {
        arguments.extend(["-p".to_owned(), (*package).to_owned()]);
    }
    Ok(arguments)
}

/// Clippy for everything that is not compiled for the host.
pub fn lint() -> Result<()> {
    let options = Options::default();
    let deny = ["--", "--deny", "warnings"];
    cargo("clippy", &options, &LOADER, &deny)?;
    cargo("clippy", &options, &KERNEL, &deny)?;
    let packages = find_components(&paths::root().join("components"))?;
    if !packages.is_empty() {
        let names: Vec<&str> = packages.values().map(|c| c.package.as_str()).collect();
        cargo("clippy", &options, &component_arguments(&names)?, &deny)?;
    }
    Ok(())
}

fn cargo(
    command: &str,
    options: &Options,
    arguments: &[impl AsRef<OsStr>],
    trailing: &[&str],
) -> Result<()> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut process = Command::new(cargo);
    process
        .arg(command)
        .args(arguments)
        .current_dir(paths::root());
    if !options.debug {
        process.arg("--release");
    }
    process.args(trailing);
    let status = process.status().context("cannot start cargo")?;
    ensure!(status.success(), "cargo {command} failed");
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Component {
    /// The program must be called like the package.
    package: String,
    /// Not part of the system, only of test images.
    test: bool,
}

/// Crates below `directory` with `[package.metadata.synordel] name = "…"`,
/// by this name.
fn find_components(directory: &Path) -> Result<BTreeMap<String, Component>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![directory.to_owned()];
    while let Some(directory) = pending.pop() {
        if !directory.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if entry.file_name() == "Cargo.toml" {
                let text = fs::read_to_string(&path)?;
                let Some((name, component)) = component_of(&text)
                    .with_context(|| format!("cannot read {}", path.display()))?
                else {
                    continue;
                };
                let package = component.package.clone();
                if let Some(other) = found.insert(name.clone(), component) {
                    bail!(
                        "component {name} is defined by {} and {package}",
                        other.package
                    );
                }
            }
        }
    }
    Ok(found)
}

fn component_of(manifest: &str) -> Result<Option<(String, Component)>> {
    let manifest: toml::Table = manifest.parse()?;
    let Some(package) = manifest.get("package") else {
        return Ok(None);
    };
    let Some(component) = package
        .get("metadata")
        .and_then(|data| data.get("synordel"))
    else {
        return Ok(None);
    };
    let text = |table: &toml::Value| {
        table
            .get("name")
            .and_then(|name| name.as_str())
            .map(str::to_owned)
    };
    let name = text(component).context("package.metadata.synordel has no name")?;
    let package = text(package).context("package has no name")?;
    let test = match component.get("test") {
        Some(test) => test
            .as_bool()
            .context("package.metadata.synordel: test is true or false")?,
        None => false,
    };
    Ok(Some((name, Component { package, test })))
}

/// Copies a program without symbols and debug information. The original stays
/// in cargo's directory for debugging.
fn strip(program: &Path, target: &Path) -> Result<()> {
    let status = Command::new(tool("llvm-objcopy")?)
        .arg("--strip-all")
        .args([program, target])
        .status()
        .context("cannot start llvm-objcopy")?;
    ensure!(status.success(), "cannot strip {}", program.display());
    Ok(())
}

/// A program of the `llvm-tools` component of the pinned toolchain.
pub fn tool(name: &str) -> Result<PathBuf> {
    let output = Command::new("rustc")
        .args(["--print", "sysroot"])
        .current_dir(paths::root())
        .output()
        .context("cannot start rustc")?;
    let sysroot = PathBuf::from(String::from_utf8(output.stdout)?.trim());
    let tool = fs::read_dir(sysroot.join("lib/rustlib"))?
        .filter_map(|entry| Some(entry.ok()?.path().join("bin").join(name)))
        .find(|path| path.is_file());
    tool.with_context(|| format!("{name} not found: rustup component add llvm-tools"))
}

#[cfg(test)]
mod tests {
    use super::{Component, component_of};

    #[test]
    fn components_are_recognised_by_metadata() {
        let component =
            "[package]\nname = \"synordel-nvme\"\n[package.metadata.synordel]\nname = \"nvme\"";
        let expected = |test| {
            let package = "synordel-nvme".into();
            Some(("nvme".to_owned(), Component { package, test }))
        };
        assert_eq!(component_of(component).unwrap(), expected(false));
        let test = component.to_owned() + "\ntest = true";
        assert_eq!(component_of(&test).unwrap(), expected(true));
        assert!(component_of(&(component.to_owned() + "\ntest = 1")).is_err());
        assert_eq!(component_of("[package]\nname = \"helper\"").unwrap(), None);
        assert_eq!(component_of("[workspace]").unwrap(), None);
        assert!(component_of("[package]\nname = \"x\"\n[package.metadata.synordel]").is_err());
    }
}
