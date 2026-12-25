//! What the manifest grants: the hosts each component may reach.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::endpoint::Endpoint;
use synordel_contracts::manifest::{GrantKind, Manifest};
use synordel_contracts::network::{Protocol, Target};

use crate::activity::target;

#[derive(Default)]
pub struct Policy {
    components: BTreeMap<String, Vec<Endpoint>>,
}

impl Policy {
    pub fn new(manifest: &Manifest) -> Policy {
        let mut components = BTreeMap::new();
        for component in &manifest.components {
            let grants = component.grants.iter();
            let hosts: Vec<Endpoint> = grants
                .filter(|grant| grant.kind == GrantKind::Network)
                .flat_map(|grant| &grant.hosts)
                .filter_map(|host| Endpoint::parse(host))
                .collect();
            if !hosts.is_empty() {
                components.insert(component.id.clone(), hosts);
            }
        }
        Policy { components }
    }

    /// Every component with a network grant and what it names.
    pub fn components(&self) -> impl Iterator<Item = (&str, Vec<Target>)> {
        self.components.iter().map(|(component, hosts)| {
            let targets = hosts
                .iter()
                .map(|e| target(&e.host, e.port, e.protocol))
                .collect();
            (component.as_str(), targets)
        })
    }

    pub fn knows(&self, component: &str) -> bool {
        self.components.contains_key(component)
    }

    /// Exactly this name, port and protocol.
    pub fn allows(&self, component: &str, host: &str, port: u16, protocol: Protocol) -> bool {
        let granted = self.components.get(component);
        granted.is_some_and(|hosts| {
            hosts.iter().any(|endpoint| {
                endpoint.host == host && endpoint.port == port && endpoint.protocol == protocol
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use synordel_contracts::manifest::{ComponentSpec, GrantSpec};

    #[test]
    fn only_what_is_named() {
        let grant = |kind, host: &str| GrantSpec {
            kind,
            hosts: vec![host.into()],
            ..GrantSpec::default()
        };
        let manifest = Manifest {
            components: vec![ComponentSpec {
                id: "time".into(),
                grants: vec![
                    grant(GrantKind::Network, "time.example:123/udp"),
                    // Hosts of another kind of grant count for nothing.
                    grant(GrantKind::Service, "other.example:80/tcp"),
                ],
                ..ComponentSpec::default()
            }],
            ..Manifest::default()
        };
        let policy = Policy::new(&manifest);
        let allows =
            |component, host, port, protocol| policy.allows(component, host, port, protocol);
        assert!(allows("time", "time.example", 123, Protocol::Udp));
        for (component, host, port, protocol) in [
            ("time", "time.example", 123, Protocol::Tcp),
            ("time", "time.example", 124, Protocol::Udp),
            ("time", "TIME.example", 123, Protocol::Udp),
            ("time", "time.example.", 123, Protocol::Udp),
            ("time", "other.example", 80, Protocol::Tcp),
            ("time", "203.0.113.1", 123, Protocol::Udp),
            ("shell", "time.example", 123, Protocol::Udp),
        ] {
            assert!(
                !allows(component, host, port, protocol),
                "{component} {host}:{port}"
            );
        }
    }
}
