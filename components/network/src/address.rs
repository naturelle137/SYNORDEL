//! Which addresses stand for this machine or the network around it. A name
//! must not lead there: a grant is about a host out in the world.

use smoltcp::wire::{Ipv4Address, Ipv4Cidr};

/// `own` is the configured address with its prefix, `near` are gateway and
/// name servers.
pub fn is_local(address: Ipv4Address, own: Ipv4Cidr, near: &[Ipv4Address]) -> bool {
    let [a, b, c, _] = address.octets();
    let reserved = match a {
        0 | 10 | 127 => true,
        // Shared address space of providers
        100 => (64..128).contains(&b),
        // Link-local
        169 => b == 254,
        172 => (16..32).contains(&b),
        192 => b == 168 || (b == 0 && c == 0),
        // Benchmarks of devices
        198 => b == 18 || b == 19,
        // Multicast, reserved, broadcast
        224.. => true,
        _ => false,
    };
    reserved || own.contains_addr(&address) || near.contains(&address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_public_addresses() {
        let own = Ipv4Cidr::new(Ipv4Address::new(198, 51, 100, 7), 24);
        let near = [Ipv4Address::new(192, 0, 2, 1)];
        let local = |text: &str| is_local(text.parse().unwrap(), own, &near);
        for text in [
            "0.0.0.0",
            "10.1.2.3",
            "127.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.1.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "192.0.0.8",
            "198.18.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "198.51.100.200",
            "192.0.2.1",
        ] {
            assert!(local(text), "{text}");
        }
        for text in [
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.1.0.1",
            "203.0.113.10",
            "198.51.101.1",
        ] {
            assert!(!local(text), "{text}");
        }
    }
}
