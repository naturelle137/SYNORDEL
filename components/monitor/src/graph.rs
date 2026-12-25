//! Who uses whom, from the declared state of the system.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::components::components::GrantInfo;
use synordel_appkit::contracts::manifest::{ComponentSpec, GrantKind, GrantSpec};
use synordel_appkit::contracts::storage::DataObject;
use synordel_appkit::plain_grants;
use synordel_i18n::Language;
use synordel_idl::Contract;

/// Kind of a permission, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Means {
    /// Requests to another component.
    Service,
    /// Permission of the kernel.
    Authority,
    /// A device of its own.
    Device,
    /// Objects the user chooses.
    Document,
    /// Fixed data of the system.
    Data,
    /// The declared state of the system is not known, only the sentence.
    Unknown,
}

/// One thing a component may do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub means: Means,
    /// In plain words.
    pub sentence: String,
    /// Component that does it.
    pub provider: Option<String>,
}

/// A component with everything next to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Surroundings {
    /// Components that send requests to it.
    pub users: Vec<String>,
    pub accesses: Vec<Access>,
}

fn sentence(grant: &GrantSpec, language: Language) -> String {
    let text = match language {
        Language::German => &grant.description_de,
        Language::English => &grant.description_en,
    };
    if text.is_empty() { &grant.name } else { text }.clone()
}

/// The component behind a grant.
fn provider<'a>(specs: &'a [ComponentSpec], grant: &'a GrantSpec) -> Option<&'a str> {
    match grant.kind {
        GrantKind::Service | GrantKind::Network => Some(&grant.provider),
        // A chosen object is opened in the object store.
        GrantKind::Document => {
            let store = specs.iter().find(|spec| {
                let mut provides = spec.provides.iter();
                provides.any(|name| name == OBJECT_STORE || name == DataObject::NAME)
            });
            store.map(|spec| spec.id.as_str())
        }
        // The bus lends the devices.
        GrantKind::Device => {
            let bus = specs
                .iter()
                .find(|spec| spec.provides.iter().any(|name| name == PCI_BUS));
            bus.map(|spec| spec.id.as_str())
        }
        _ => None,
    }
}

const OBJECT_STORE: &str = <synordel_appkit::contracts::storage::ObjectStore as Contract>::NAME;
const PCI_BUS: &str = <synordel_appkit::contracts::pci::PciBus as Contract>::NAME;

fn means(kind: GrantKind) -> Means {
    match kind {
        GrantKind::Service | GrantKind::Network => Means::Service,
        GrantKind::Authority => Means::Authority,
        GrantKind::Device | GrantKind::Framebuffer => Means::Device,
        GrantKind::Document => Means::Document,
        GrantKind::Bundle | GrantKind::BootInfo => Means::Data,
    }
}

/// Everything next to the component `id`. Permissions that say the same are
/// one; those through other components come first.
pub fn surroundings(specs: &[ComponentSpec], id: &str, language: Language) -> Surroundings {
    let Some(own) = specs.iter().find(|spec| spec.id == id) else {
        return Surroundings::default();
    };
    let mut accesses: Vec<Access> = Vec::new();
    for grant in &own.grants {
        let access = Access {
            means: means(grant.kind),
            sentence: sentence(grant, language),
            provider: provider(specs, grant).map(String::from),
        };
        if !accesses.contains(&access) {
            accesses.push(access);
        }
    }
    accesses.sort_by_key(|access| access.provider.is_none());
    let uses = |spec: &&ComponentSpec| {
        let mut grants = spec.grants.iter();
        spec.id != id && grants.any(|grant| provider(specs, grant) == Some(id))
    };
    let users = specs.iter().filter(uses).map(|spec| spec.id.clone());
    Surroundings {
        users: users.collect(),
        accesses,
    }
}

/// What the component manager says about its permissions, for a program that
/// may not read the declared state: without the components behind them.
pub fn plain(grants: &[GrantInfo]) -> Surroundings {
    let access = |sentence| Access {
        means: Means::Unknown,
        sentence,
        provider: None,
    };
    Surroundings {
        users: Vec::new(),
        accesses: plain_grants(grants).into_iter().map(access).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(name: &str, kind: GrantKind, provider: &str, german: &str) -> GrantSpec {
        GrantSpec {
            name: name.into(),
            kind,
            provider: provider.into(),
            contract: String::new(),
            mask: 0,
            description_de: german.into(),
            description_en: String::new(),
            hosts: Vec::new(),
        }
    }

    fn component(id: &str, provides: &[&str], grants: Vec<GrantSpec>) -> ComponentSpec {
        ComponentSpec {
            id: id.into(),
            provides: provides.iter().map(|&name| name.into()).collect(),
            grants,
            ..ComponentSpec::default()
        }
    }

    #[test]
    fn neighbours_on_both_sides() {
        let specs = [
            component("pci", &[PCI_BUS], Vec::new()),
            component(
                "nvme",
                &[],
                Vec::from([grant("device", GrantKind::Device, "", "Das Laufwerk")]),
            ),
            component(
                "storage",
                &[OBJECT_STORE],
                Vec::from([grant("disk", GrantKind::Service, "nvme", "Daten schreiben")]),
            ),
            component(
                "note",
                &[],
                Vec::from([
                    grant("font/a", GrantKind::Bundle, "font/a", "Schriften lesen"),
                    grant("font/b", GrantKind::Bundle, "font/b", "Schriften lesen"),
                    grant("document", GrantKind::Document, "", "Die gewählte Notiz"),
                ]),
            ),
        ];
        let of = |id| surroundings(&specs, id, Language::German);
        assert_eq!(of("storage").users, ["note"]);
        assert_eq!(of("pci").users, ["nvme"]);
        let note = of("note").accesses;
        assert_eq!(note.len(), 2, "both fonts are one sentence");
        assert_eq!(note[0].provider.as_deref(), Some("storage"));
        assert_eq!(note[1].sentence, "Schriften lesen");
        // Without a text the name is better than nothing.
        let english = surroundings(&specs, "nvme", Language::English);
        assert_eq!(english.accesses[0].sentence, "device");
        assert_eq!(of("unknown"), Surroundings::default());
    }
}
