//! Compiles the three worlds: loader, kernel, components.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;

use crate::paths;

const LOADER_TARGET: &str = "x86_64-unknown-uefi";
const KERNEL_TARGET: &str = "x86_64-unknown-none";
const COMPONENT_TARGET: &str = "x86_64-synordel";

#[derive(Args, Clone, Default)]
pub struct Options {
    /// Build without optimisation of the release profile (faster, with checks).
    #[arg(long)]
    pub debug: bool,
    /// Use this kernel instead of compiling `core/`, e.g. to compare.
    #[arg(long, value_name = "ELF")]
    pub core: Option<PathBuf>,
}

/// Finished programs, ready for the image.
pub struct Artifacts {
    pub loader: PathBuf,
    pub core: PathBuf,
    /// Bundle name without `component/` → program.
    pub components: BTreeMap<String, PathBuf>,
}

pub fn build(options: &Options) -> Result<Artifacts> {
    let profile = if options.debug { "debug" } else { "release" };
    let stripped = paths::output().join("programs");
    fs::create_dir_all(&stripped)?;

    cargo(options, &["-p", "synordel-boot", "--target", LOADER_TARGET])?;
    let kernel = match &options.core {
        Some(kernel) => kernel.clone(),
        None => {
            cargo(options, &["-p", "synordel-core", "--target", KERNEL_TARGET])?;
            let programs = paths::target().join(KERNEL_TARGET).join(profile);
            programs.join("synordel-core")
        }
    };
    let core = stripped.join("core.elf");
    strip(&kernel, &core)?;

    let packages = find_components(&paths::root().join("components"))?;
    let mut components = BTreeMap::new();
    if !packages.is_empty() {
        let target = paths::root()
            .join("targets")
            .join(COMPONENT_TARGET)
            .with_extension("json");
        let target = target.to_str().context("path is not UTF-8")?;
        let mut arguments = vec![
            "-Zjson-target-spec",
            "-Zbuild-std=core,alloc,compiler_builtins",
            "-Zbuild-std-features=compiler-builtins-mem",
            "--target",
            target,
        ];
        for package in packages.values() {
            arguments.extend(["-p", package]);
        }
        cargo(options, &arguments)?;
        let programs = paths::target().join(COMPONENT_TARGET).join(profile);
        for (name, package) in &packages {
            let program = stripped.join(format!("component-{}", name.replace('/', "-")));
            strip(&programs.join(package), &program)?;
            components.insert(name.clone(), program);
        }
    }
    Ok(Artifacts {
        loader: paths::target()
            .join(LOADER_TARGET)
            .join(profile)
            .join("synordel-boot.efi"),
        core,
        components,
    })
}

fn cargo(options: &Options, arguments: &[&str]) -> Result<()> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut command = Command::new(cargo);
    command.arg("build").args(arguments).current_dir(paths::root());
    if !options.debug {
        command.arg("--release");
    }
    let status = command.status().context("cannot start cargo")?;
    ensure!(status.success(), "compilation failed");
    Ok(())
}

/// Crates below `directory` with `[package.metadata.synordel] name = "…"`:
/// bundle name → package name. The program must be called like the package.
fn find_components(directory: &Path) -> Result<BTreeMap<String, String>> {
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
                let Some((name, package)) = component_of(&text)
                    .with_context(|| format!("cannot read {}", path.display()))?
                else {
                    continue;
                };
                if let Some(other) = found.insert(name.clone(), package.clone()) {
                    bail!("component {name} is defined by {other} and {package}");
                }
            }
        }
    }
    Ok(found)
}

fn component_of(manifest: &str) -> Result<Option<(String, String)>> {
    let manifest: toml::Table = manifest.parse()?;
    let Some(package) = manifest.get("package") else {
        return Ok(None);
    };
    let Some(component) = package.get("metadata").and_then(|data| data.get("synordel")) else {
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
    Ok(Some((name, package)))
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
    use super::component_of;

    #[test]
    fn components_are_recognised_by_metadata() {
        let component = "[package]\nname = \"synordel-nvme\"\n[package.metadata.synordel]\nname = \"nvme\"";
        assert_eq!(
            component_of(component).unwrap(),
            Some(("nvme".into(), "synordel-nvme".into()))
        );
        assert_eq!(component_of("[package]\nname = \"helper\"").unwrap(), None);
        assert_eq!(component_of("[workspace]").unwrap(), None);
        assert!(component_of("[package]\nname = \"x\"\n[package.metadata.synordel]").is_err());
    }
}
