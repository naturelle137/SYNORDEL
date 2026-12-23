//! `system/system.toml`, the desired state of the system, and its compiled
//! form for `init` (`contracts/manifest.sidl`). Format: `xtask/README.md`.
//!
//! Every mistake that can be found here is an error: `init` runs before
//! anything could show a message.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use synordel_abi::authority;
use synordel_contracts::manifest::{
    ComponentSpec, GrantKind, GrantSpec, Manifest, PciMatch, Restart,
};
use synordel_idl::wire::{Encode, Encoder};

use crate::bundle::Contents;
use crate::paths;

/// Bundle entry of the compiled manifest.
pub const ENTRY: &str = "system/manifest";
const SIZE_MAX: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct System {
    version: String,
    /// Bundle entry → file in the repository.
    #[serde(default)]
    files: BTreeMap<String, PathBuf>,
    #[serde(default)]
    component: Vec<Component>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Component {
    id: String,
    /// Bundle entry, default `component/<id>`.
    program: Option<String>,
    label: Text,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    application: bool,
    #[serde(default)]
    multiple: bool,
    #[serde(default)]
    opens: Vec<String>,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    grant: Vec<Grant>,
    pci: Option<Pci>,
    #[serde(default)]
    class: Class,
    /// `64 MiB`
    memory: String,
    #[serde(default)]
    restart: RestartRule,
    #[serde(default)]
    autostart: bool,
}

#[derive(Deserialize, Clone, Default)]
#[serde(deny_unknown_fields)]
struct Text {
    de: String,
    en: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    name: String,
    kind: Kind,
    /// Service: component. Bundle: entry.
    provider: Option<String>,
    contract: Option<String>,
    /// Authority: names of `abi::authority` in lower case.
    #[serde(default)]
    rights: Vec<String>,
    #[serde(default)]
    description: Text,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Authority,
    Service,
    Framebuffer,
    Bundle,
    Device,
    Document,
    BootInfo,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pci {
    class: u8,
    subclass: u8,
    interface: u8,
}

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "kebab-case")]
enum Class {
    Deadline,
    Interactive,
    #[default]
    Normal,
    Background,
}

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "kebab-case")]
enum RestartRule {
    #[default]
    Never,
    Always,
}

/// Adds the files named in `system/system.toml` and the compiled manifest to
/// the bundle, which already holds the programs.
pub fn add(contents: &mut Contents) -> Result<()> {
    let path = paths::root().join("system/system.toml");
    if !path.exists() {
        eprintln!("note: no system/system.toml, the image has no manifest");
        return Ok(());
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let manifest = compile(&text, &paths::root(), contents, commit())
        .with_context(|| path.display().to_string())?;
    contents.insert(ENTRY.to_owned(), manifest);
    Ok(())
}

fn compile(text: &str, root: &Path, contents: &mut Contents, commit: String) -> Result<Vec<u8>> {
    let system: System = toml::from_str(text)?;
    for (entry, file) in &system.files {
        let data = std::fs::read(root.join(file))
            .with_context(|| format!("[files] {entry}: cannot read {}", file.display()))?;
        ensure!(
            contents.insert(entry.clone(), data).is_none(),
            "[files] {entry}: the bundle has this entry already"
        );
    }
    let mut provided = BTreeMap::new();
    for component in &system.component {
        ensure!(
            provided
                .insert(component.id.as_str(), &component.provides)
                .is_none(),
            "component {} is defined twice",
            component.id
        );
    }
    let components = system
        .component
        .iter()
        .map(|component| {
            compile_component(component, &provided, contents)
                .with_context(|| format!("component {}", component.id))
        })
        .collect::<Result<Vec<_>>>()?;
    let manifest = Manifest {
        version: system.version,
        commit,
        components,
    };
    let mut encoder = Encoder::new(SIZE_MAX);
    manifest
        .encode(&mut encoder)
        .map_err(|error| anyhow::anyhow!("cannot encode the manifest: {error:?}"))?;
    Ok(encoder.finish().bytes)
}

fn compile_component(
    component: &Component,
    provided: &BTreeMap<&str, &Vec<String>>,
    contents: &Contents,
) -> Result<ComponentSpec> {
    let program = component
        .program
        .clone()
        .unwrap_or_else(|| format!("component/{}", component.id));
    ensure!(
        contents.contains_key(&program),
        "program {program} is not in the bundle; is there a crate below components/ with \
         [package.metadata.synordel] name = \"{}\"?",
        program.trim_start_matches("component/")
    );
    let mut names = BTreeSet::new();
    let mut grants = Vec::new();
    for grant in &component.grant {
        ensure!(
            names.insert(&grant.name),
            "grant {} exists twice",
            grant.name
        );
        grants.push(
            compile_grant(grant, component, provided, contents)
                .with_context(|| format!("grant {}", grant.name))?,
        );
    }
    Ok(ComponentSpec {
        id: component.id.clone(),
        program,
        label_de: component.label.de.clone(),
        label_en: component.label.en.clone(),
        icon: component.icon.clone(),
        application: component.application,
        multiple: component.multiple,
        opens: component.opens.clone(),
        provides: component.provides.clone(),
        grants,
        pci: component.pci.as_ref().map(|pci| PciMatch {
            class: pci.class,
            subclass: pci.subclass,
            interface: pci.interface,
        }),
        class: match component.class {
            Class::Deadline => "deadline",
            Class::Interactive => "interactive",
            Class::Normal => "normal",
            Class::Background => "background",
        }
        .to_owned(),
        memory_limit: parse_size(&component.memory)?,
        restart: match component.restart {
            RestartRule::Never => Restart::Never,
            RestartRule::Always => Restart::Always,
        },
        autostart: component.autostart,
    })
}

fn compile_grant(
    grant: &Grant,
    component: &Component,
    provided: &BTreeMap<&str, &Vec<String>>,
    contents: &Contents,
) -> Result<GrantSpec> {
    let provider = grant.provider.as_deref();
    let contract = grant.contract.as_deref();
    let allowed = |field: &str, present: bool, kinds: &[Kind]| {
        ensure!(
            present == kinds.contains(&grant.kind),
            "`{field}` is {} for this kind",
            if present { "not possible" } else { "missing" }
        );
        Ok(())
    };
    allowed(
        "provider",
        provider.is_some(),
        &[Kind::Service, Kind::Bundle],
    )?;
    allowed("contract", contract.is_some(), &[Kind::Service])?;
    allowed("rights", !grant.rights.is_empty(), &[Kind::Authority])?;

    let kind = match (grant.kind, provider, contract) {
        (Kind::Service, Some(provider), Some(contract)) => {
            let contracts = provided
                .get(provider)
                .with_context(|| format!("there is no component {provider}"))?;
            ensure!(
                contracts.iter().any(|other| other == contract),
                "component {provider} does not provide {contract}"
            );
            GrantKind::Service
        }
        (Kind::Bundle, Some(entry), _) => {
            ensure!(
                contents.contains_key(entry),
                "the bundle has no entry {entry}"
            );
            GrantKind::Bundle
        }
        (Kind::Device, ..) => {
            ensure!(component.pci.is_some(), "only for components with `pci`");
            GrantKind::Device
        }
        (Kind::Authority, ..) => GrantKind::Authority,
        (Kind::Framebuffer, ..) => GrantKind::Framebuffer,
        (Kind::Document, ..) => GrantKind::Document,
        (Kind::BootInfo, ..) => GrantKind::BootInfo,
        (Kind::Service | Kind::Bundle, ..) => bail!("incomplete"),
    };
    let mut mask = 0;
    for name in &grant.rights {
        mask |= authority_bit(name)?;
    }
    Ok(GrantSpec {
        name: grant.name.clone(),
        kind,
        provider: provider.unwrap_or_default().to_owned(),
        contract: contract.unwrap_or_default().to_owned(),
        mask,
        description_de: grant.description.de.clone(),
        description_en: grant.description.en.clone(),
    })
}

fn authority_bit(name: &str) -> Result<u32> {
    const BITS: [(&str, u32); 11] = [
        ("domains", authority::DOMAINS),
        ("mmio", authority::MMIO),
        ("io-ports", authority::IO_PORTS),
        ("interrupts", authority::INTERRUPTS),
        ("dma", authority::DMA),
        ("scheduling", authority::SCHEDULING),
        ("system-info", authority::SYSTEM_INFO),
        ("power", authority::POWER),
        ("log", authority::LOG),
        ("log-read", authority::LOG_READ),
        ("clock", authority::CLOCK),
    ];
    match BITS.iter().find(|(other, _)| *other == name) {
        Some((_, bit)) => Ok(*bit),
        None => bail!(
            "unknown right `{name}`, expected one of {}",
            BITS.map(|(name, _)| name).join(", ")
        ),
    }
}

/// `512 KiB`, `64 MiB`, `1 GiB`
fn parse_size(text: &str) -> Result<u64> {
    let parse = || {
        let (number, unit) = text.split_once(' ')?;
        let shift = match unit {
            "KiB" => 10,
            "MiB" => 20,
            "GiB" => 30,
            _ => return None,
        };
        number.parse::<u32>().ok().map(|n| u64::from(n) << shift)
    };
    parse()
        .filter(|&size| size > 0)
        .with_context(|| format!("memory `{text}`: expected a size such as 64 MiB"))
}

/// Short commit of the checkout, `+` if files were changed.
fn commit() -> String {
    let git = |arguments: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(paths::root())
            .args(arguments)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let Some(commit) = git(&["rev-parse", "--short=12", "HEAD"]) else {
        return "unknown".to_owned();
    };
    match git(&["status", "--porcelain", "--untracked-files=no"]) {
        Some(changes) if changes.is_empty() => commit,
        _ => commit + "+",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_idl::wire::{Decode, Decoder};

    const GOOD: &str = r#"
        version = "0.1.0"
        [files]
        "font/test" = "Cargo.toml"

        [[component]]
        id = "storage"
        label = { de = "Speicher", en = "Storage" }
        provides = ["synordel.storage.ObjectStore"]
        memory = "64 MiB"
        restart = "always"
        class = "interactive"
        autostart = true
        [[component.grant]]
        name = "log"
        kind = "authority"
        rights = ["log", "clock"]

        [[component]]
        id = "note"
        label = { de = "Notiz", en = "Note" }
        application = true
        memory = "1 GiB"
        [[component.grant]]
        name = "storage"
        kind = "service"
        provider = "storage"
        contract = "synordel.storage.ObjectStore"
        description = { de = "Objekte lesen", en = "Read objects" }
        [[component.grant]]
        name = "font"
        kind = "bundle"
        provider = "font/test"
    "#;

    fn run(text: &str) -> Result<Manifest> {
        let mut contents = Contents::from([
            ("component/storage".to_owned(), vec![1]),
            ("component/note".to_owned(), vec![2]),
        ]);
        let bytes = compile(text, &paths::root(), &mut contents, "abc".to_owned())?;
        assert!(contents.contains_key("font/test"));
        let mut decoder = Decoder::new(&bytes, Vec::new());
        let manifest = Manifest::decode(&mut decoder).expect("decodes");
        decoder.finish().expect("nothing left");
        Ok(manifest)
    }

    #[test]
    fn compiles_and_decodes() {
        let manifest = run(GOOD).unwrap();
        assert_eq!(manifest.commit, "abc");
        let [storage, note] = manifest.components.as_slice() else {
            panic!("two components");
        };
        assert_eq!(storage.program, "component/storage");
        assert_eq!(storage.memory_limit, 64 << 20);
        assert_eq!(storage.grants[0].mask, authority::LOG | authority::CLOCK);
        assert_eq!(storage.class, "interactive");
        assert_eq!(note.memory_limit, 1 << 30);
        assert_eq!(note.grants[0].provider, "storage");
        assert_eq!(note.grants[0].description_de, "Objekte lesen");
        assert!(note.application && !note.autostart);
    }

    #[test]
    fn mistakes_have_helpful_messages() {
        for (from, to, message) in [
            (
                "autostart = true",
                "autostrat = true",
                "unknown field `autostrat`",
            ),
            ("\"log\", \"clock\"", "\"root\"", "unknown right `root`"),
            (
                "provider = \"storage\"",
                "provider = \"disk\"",
                "no component disk",
            ),
            (
                "contract = \"synordel.storage.ObjectStore\"",
                "contract = \"x\"",
                "storage does not provide x",
            ),
            ("id = \"note\"", "id = \"nota\"", "components/ with"),
            ("id = \"note\"", "id = \"storage\"", "defined twice"),
            ("\"1 GiB\"", "\"1 GB\"", "such as 64 MiB"),
            (
                "provider = \"font/test\"",
                "provider = \"font/x\"",
                "no entry font/x",
            ),
            ("name = \"font\"", "name = \"storage\"", "exists twice"),
            (
                "kind = \"bundle\"",
                "kind = \"framebuffer\"",
                "`provider` is not possible",
            ),
            (
                "kind = \"authority\"",
                "kind = \"device\"",
                "`rights` is not possible",
            ),
            ("= \"Cargo.toml\"", "= \"missing\"", "cannot read missing"),
        ] {
            let changed = GOOD.replacen(from, to, 1);
            assert_ne!(changed, GOOD, "{from}");
            let error = format!("{:#}", run(&changed).unwrap_err());
            assert!(error.contains(message), "`{message}` not in: {error}");
        }
    }
}
