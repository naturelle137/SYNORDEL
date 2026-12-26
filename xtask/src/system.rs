//! `system/system.toml` and `system/components/*.toml`, the desired state of
//! the system, and its compiled form for `init` (`contracts/manifest.sidl`).
//! The format is described in the first. `system/test.toml` adds components
//! for test images.
//!
//! Every mistake that can be found here is an error: `init` runs before
//! anything could show a message.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use synordel_abi::authority;
use synordel_contracts::endpoint::Endpoint;
use synordel_contracts::manifest::{
    ComponentSpec, GrantKind, GrantSpec, Manifest, PciMatch, Restart,
};
use synordel_contracts::network::Network;
use synordel_contracts::{Contract, DOCUMENT_WRITE};
use synordel_idl::wire::{self, Encode, Encoder};

use crate::bundle::Contents;
use crate::paths;

/// Bundle entry of the compiled manifest.
pub const ENTRY: &str = "system/manifest";
const SIZE_MAX: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct System {
    /// Only in `system.toml`.
    #[serde(default)]
    version: String,
    /// Bundle entry → file in the repository.
    #[serde(default)]
    files: BTreeMap<String, PathBuf>,
    #[serde(default)]
    component: Vec<Component>,
}

/// A file of `system/components/`: further components of `system.toml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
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
    /// Authority: names of `abi::authority` in lower case. Document: `write`.
    #[serde(default)]
    rights: Vec<String>,
    #[serde(default)]
    description: Text,
    /// Network: `name:port/tcp` or `name:port/udp`.
    #[serde(default)]
    hosts: Vec<String>,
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
    Network,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pci {
    #[serde(default)]
    class: u8,
    #[serde(default)]
    subclass: u8,
    #[serde(default)]
    interface: u8,
    vendor: Option<u16>,
    #[serde(default)]
    device: Vec<u16>,
}

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "kebab-case")]
enum Class {
    Deadline,
    /// Deadline with a short period and a small budget, for sound.
    Audio,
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
    let base = Manifest {
        commit: commit(),
        ..Manifest::default()
    };
    let parts = parts(&paths::root().join("system/components"))?;
    extend(contents, "system/system.toml", &parts, base)
}

/// Adds the components of `file`, such as `system/test.toml`, to the manifest
/// in the bundle.
pub fn add_tests(contents: &mut Contents, file: &str) -> Result<()> {
    let manifest = contents.get(ENTRY).context("the image has no manifest")?;
    let base = wire::from_bytes(manifest)
        .map_err(|error| anyhow::anyhow!("cannot read the manifest of the image: {error}"))?;
    extend(contents, file, &[], base)
}

/// Keeps only the components in the manifest of the bundle that `keep` wants.
pub fn retain(contents: &mut Contents, keep: impl Fn(&str) -> bool) -> Result<()> {
    let manifest = contents.get(ENTRY).context("the image has no manifest")?;
    let mut manifest: Manifest = wire::from_bytes(manifest)
        .map_err(|error| anyhow::anyhow!("cannot read the manifest of the image: {error}"))?;
    manifest.components.retain(|spec| keep(&spec.id));
    let bytes = wire::to_bytes(manifest)
        .map_err(|error| anyhow::anyhow!("cannot write the manifest: {error}"))?;
    contents.insert(ENTRY.to_owned(), bytes);
    Ok(())
}

/// The `.toml` files of `dir` with their text, sorted by name.
fn parts(dir: &Path) -> Result<Vec<(PathBuf, String)>> {
    let cannot = || format!("cannot read {}", dir.display());
    let mut parts = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(cannot)? {
        let path = entry.with_context(cannot)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            parts.push((path, text));
        }
    }
    parts.sort();
    Ok(parts)
}

fn extend(
    contents: &mut Contents,
    file: &str,
    parts: &[(PathBuf, String)],
    base: Manifest,
) -> Result<()> {
    let path = paths::root().join(file);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let manifest = compile(&text, parts, &paths::root(), contents, base)
        .with_context(|| path.display().to_string())?;
    contents.insert(ENTRY.to_owned(), manifest);
    Ok(())
}

/// Checks `text` and adds its components, then those of `parts`, behind those
/// of `base`.
fn compile(
    text: &str,
    parts: &[(PathBuf, String)],
    root: &Path,
    contents: &mut Contents,
    base: Manifest,
) -> Result<Vec<u8>> {
    let mut system: System = toml::from_str(text)?;
    for (path, text) in parts {
        let part: Part = toml::from_str(text).with_context(|| path.display().to_string())?;
        system.component.extend(part.component);
    }
    for (entry, file) in &system.files {
        let data = std::fs::read(root.join(file))
            .with_context(|| format!("[files] {entry}: cannot read {}", file.display()))?;
        ensure!(
            contents.insert(entry.clone(), data).is_none(),
            "[files] {entry}: the bundle has this entry already"
        );
    }
    let Manifest {
        version,
        commit,
        mut components,
    } = base;
    ensure!(
        version.is_empty() != system.version.is_empty(),
        "exactly the first file has a `version`"
    );
    let earlier: Vec<(String, Vec<String>)> = components
        .iter()
        .map(|component| (component.id.clone(), component.provides.clone()))
        .collect();
    let mut provided: BTreeMap<&str, &Vec<String>> = earlier
        .iter()
        .map(|(id, provides)| (id.as_str(), provides))
        .collect();
    for component in &system.component {
        ensure!(
            provided
                .insert(component.id.as_str(), &component.provides)
                .is_none(),
            "component {} is defined twice",
            component.id
        );
    }
    for component in &system.component {
        let component = compile_component(component, &provided, contents)
            .with_context(|| format!("component {}", component.id))?;
        components.push(component);
    }
    let manifest = Manifest {
        version: version + &system.version,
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
    let memory_limit = parse_size(&component.memory)?;
    // Core starts `init` and gives it no limit; everything else has one.
    ensure!(
        (memory_limit == 0) == (component.id == "init"),
        "`unlimited` is for init only, and init has no limit"
    );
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
            vendor: pci.vendor,
            devices: pci.device.clone(),
        }),
        class: match component.class {
            Class::Deadline => "deadline",
            Class::Audio => "audio",
            Class::Interactive => "interactive",
            Class::Normal => "normal",
            Class::Background => "background",
        }
        .to_owned(),
        memory_limit,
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
        &[Kind::Service, Kind::Bundle, Kind::Network],
    )?;
    allowed("hosts", !grant.hosts.is_empty(), &[Kind::Network])?;
    for host in &grant.hosts {
        ensure!(
            Endpoint::parse(host).is_some(),
            "`{host}` is not `name:port/tcp` or `name:port/udp` with a host name"
        );
    }
    allowed("contract", contract.is_some(), &[Kind::Service])?;
    // A document can always be read, so it may have none.
    let has_rights = !grant.rights.is_empty();
    if has_rights || grant.kind != Kind::Document {
        allowed("rights", has_rights, &[Kind::Authority, Kind::Document])?;
    }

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
            // The manifest itself joins the bundle when it is complete.
            ensure!(
                entry == ENTRY || contents.contains_key(entry),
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
        (Kind::Network, Some(provider), _) => {
            let contracts = provided
                .get(provider)
                .with_context(|| format!("there is no component {provider}"))?;
            ensure!(
                contracts.iter().any(|other| other == Network::NAME),
                "component {provider} does not provide {}",
                Network::NAME
            );
            GrantKind::Network
        }
        (Kind::Service | Kind::Bundle | Kind::Network, ..) => bail!("incomplete"),
    };
    let mut mask = 0;
    for name in &grant.rights {
        mask |= match grant.kind {
            Kind::Document => document_bit(name)?,
            _ => authority_bit(name)?,
        };
    }
    Ok(GrantSpec {
        name: grant.name.clone(),
        kind,
        provider: provider.unwrap_or_default().to_owned(),
        contract: match grant.kind {
            Kind::Network => Network::NAME.to_owned(),
            _ => contract.unwrap_or_default().to_owned(),
        },
        hosts: grant.hosts.clone(),
        mask,
        description_de: grant.description.de.clone(),
        description_en: grant.description.en.clone(),
    })
}

fn document_bit(name: &str) -> Result<u32> {
    match name {
        "write" => Ok(DOCUMENT_WRITE),
        _ => bail!("unknown right `{name}`, expected write"),
    }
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

/// `512 KiB`, `64 MiB`, `1 GiB`; `unlimited` is 0.
fn parse_size(text: &str) -> Result<u64> {
    if text == "unlimited" {
        return Ok(0);
    }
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
        [[component.grant]]
        name = "document"
        kind = "document"
        rights = ["write"]
    "#;

    fn run(text: &str) -> Result<Manifest> {
        let mut contents = Contents::from([
            ("component/storage".to_owned(), vec![1]),
            ("component/note".to_owned(), vec![2]),
        ]);
        let base = Manifest {
            commit: "abc".into(),
            ..Manifest::default()
        };
        let bytes = compile(text, &[], &paths::root(), &mut contents, base)?;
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
        assert_eq!(note.grants[2].mask, DOCUMENT_WRITE);
        // What is not said is not granted.
        let reads = run(&GOOD.replace("rights = [\"write\"]", "")).unwrap();
        assert_eq!(reads.components[1].grants[2].mask, 0);
    }

    #[test]
    fn test_images_have_more_components() {
        let mut contents = Contents::from([("component/tester".to_owned(), vec![1])]);
        let base = run(GOOD).unwrap();
        let more = r#"
            [[component]]
            id = "tester"
            label = { de = "Prüfer", en = "Tester" }
            memory = "1 MiB"
            [[component.grant]]
            name = "store"
            kind = "service"
            provider = "storage"
            contract = "synordel.storage.ObjectStore"
        "#;
        let mut extend = |text: &str| -> Result<Manifest> {
            let bytes = compile(text, &[], &paths::root(), &mut contents, base.clone())?;
            Ok(wire::from_bytes(&bytes).unwrap())
        };
        let manifest = extend(more).unwrap();
        assert_eq!((&*manifest.version, &*manifest.commit), ("0.1.0", "abc"));
        assert_eq!(manifest.components.len(), 3);
        assert_eq!(manifest.components[2].grants[0].provider, "storage");
        let twice = extend(&more.replace("\"tester\"", "\"note\"")).unwrap_err();
        assert!(format!("{twice:#}").contains("defined twice"));
    }

    #[test]
    fn the_manifest_can_be_granted() {
        let text = GOOD.replace("provider = \"font/test\"", "provider = \"system/manifest\"");
        assert_eq!(run(&text).unwrap().components[1].grants[1].provider, ENTRY);
        let unknown = GOOD.replace("provider = \"font/test\"", "provider = \"system/other\"");
        let error = run(&unknown).unwrap_err();
        assert!(format!("{error:#}").contains("no entry system/other"));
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
            ("\"write\"", "\"log\"", "expected write"),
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
            ("\"1 GiB\"", "\"unlimited\"", "for init only"),
            ("version = \"0.1.0\"", "", "has a `version`"),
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

    #[test]
    fn a_component_can_have_a_file_of_its_own() {
        let dir = std::env::temp_dir().join(format!("synordel-parts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tester = |id: &str| {
            format!(
                "[[component]]\nid = \"{id}\"\nprogram = \"component/note\"\n\
                 label = {{ de = \"P\", en = \"T\" }}\nmemory = \"1 MiB\"\n"
            )
        };
        std::fs::write(dir.join("b.toml"), tester("b")).unwrap();
        std::fs::write(dir.join("a.toml"), tester("a")).unwrap();
        std::fs::write(dir.join("README.md"), "not a component").unwrap();
        let found = parts(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let mut found = found.unwrap();
        // A grant of the first file may name a component of a part.
        let text = GOOD.replace(
            "name = \"font\"",
            "name = \"a\"\nkind = \"service\"\nprovider = \"a\"\ncontract = \"x\"\n\
             [[component.grant]]\nname = \"font\"",
        );
        found[0].1.push_str("provides = [\"x\"]\n");
        let mut contents = Contents::from([
            ("component/storage".to_owned(), vec![1]),
            ("component/note".to_owned(), vec![2]),
        ]);
        let bytes = compile(
            &text,
            &found,
            &paths::root(),
            &mut contents,
            Manifest::default(),
        );
        let manifest: Manifest = wire::from_bytes(&bytes.unwrap()).unwrap();
        let ids: Vec<&str> = manifest.components.iter().map(|c| &*c.id).collect();
        assert_eq!(ids, ["storage", "note", "a", "b"]);

        // A part holds components only.
        found[0].1 = format!("version = \"1.0.0\"\n{}", tester("a"));
        let mut contents = Contents::from([("component/note".to_owned(), vec![2])]);
        let error = compile(
            GOOD,
            &found,
            &paths::root(),
            &mut contents,
            Manifest::default(),
        );
        let error = format!("{:#}", error.unwrap_err());
        assert!(
            error.contains("a.toml") && error.contains("version"),
            "{error}"
        );
    }
}
