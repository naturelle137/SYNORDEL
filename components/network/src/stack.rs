//! smoltcp with its sockets over two queues of frames. No time passes and
//! nothing is sent here: the caller brings frames and the time, and takes
//! what is to be sent.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use smoltcp::iface::{Config, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, dns, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{
    DnsQueryType, EthernetAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address, Ipv4Cidr,
};

/// Frames that wait in either direction at most.
const QUEUE: usize = 128;
/// Buffer of a TCP connection in each direction.
pub const TCP_BUFFER: usize = 16 << 10;
/// Largest datagram: an Ethernet frame less the headers.
pub const DATAGRAM: usize = 1472;
/// Datagrams that wait on a socket.
const DATAGRAMS: usize = 8;
/// A peer that does not answer for this long is gone.
const SILENCE: Duration = Duration::from_secs(30);
const KEEP_ALIVE: Duration = Duration::from_secs(10);
/// First port that is picked for the own end.
const FIRST_PORT: u16 = 49152;

/// The configuration from the address server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub own: Ipv4Cidr,
    pub gateway: Option<Ipv4Address>,
    pub servers: Vec<Ipv4Address>,
}

#[derive(Default)]
struct Queues {
    mtu: usize,
    receive: VecDeque<Vec<u8>>,
    send: VecDeque<Vec<u8>>,
}

struct Arrived(Vec<u8>);

impl RxToken for Arrived {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

struct Outgoing<'a>(&'a mut VecDeque<Vec<u8>>);

impl TxToken for Outgoing<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, f: F) -> R {
        let mut frame = vec![0; length];
        let result = f(&mut frame);
        self.0.push_back(frame);
        result
    }
}

impl Device for Queues {
    type RxToken<'a> = Arrived;
    type TxToken<'a> = Outgoing<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Arrived, Outgoing<'_>)> {
        if self.send.len() >= QUEUE {
            return None;
        }
        let frame = self.receive.pop_front()?;
        Some((Arrived(frame), Outgoing(&mut self.send)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Outgoing<'_>> {
        (self.send.len() < QUEUE).then_some(Outgoing(&mut self.send))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = self.mtu + 14;
        capabilities
    }
}

pub struct Stack {
    interface: Interface,
    sockets: SocketSet<'static>,
    queues: Queues,
    dhcp: SocketHandle,
    dns: SocketHandle,
    address: Option<Address>,
    /// Counts up for the next port.
    port: u16,
}

impl Stack {
    /// `seed` makes ports and transaction numbers unpredictable.
    pub fn new(mac: [u8; 6], mtu: usize, seed: u64, now: Instant) -> Stack {
        let mut queues = Queues {
            mtu,
            ..Queues::default()
        };
        let mut config = Config::new(EthernetAddress(mac).into());
        config.random_seed = seed;
        let interface = Interface::new(config, &mut queues, now);
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(dhcpv4::Socket::new());
        let dns = sockets.add(dns::Socket::new(&[], Vec::new()));
        Stack {
            interface,
            sockets,
            queues,
            dhcp,
            dns,
            address: None,
            port: (seed >> 32) as u16,
        }
    }

    pub fn address(&self) -> Option<&Address> {
        self.address.as_ref()
    }

    /// A frame from the adapter.
    pub fn arrived(&mut self, frame: Vec<u8>) {
        if self.queues.receive.len() < QUEUE {
            self.queues.receive.push_back(frame);
        }
    }

    /// Frames that are to be sent.
    pub fn outgoing(&mut self) -> impl Iterator<Item = Vec<u8>> {
        self.queues.send.drain(..)
    }

    /// Works off what has arrived and what is due. True if something that
    /// somebody may wait for has changed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        loop {
            let result = self
                .interface
                .poll(now, &mut self.queues, &mut self.sockets);
            changed |= self.configure();
            if result == PollResult::None {
                return changed;
            }
            changed = true;
            // The caller has to send before there is room for more.
            if self.queues.send.len() >= QUEUE {
                return changed;
            }
        }
    }

    /// Time until [`Stack::poll`] has something to do by itself.
    pub fn delay(&mut self, now: Instant) -> Option<Duration> {
        self.interface.poll_delay(now, &self.sockets)
    }

    /// Takes over what the address server says.
    fn configure(&mut self) -> bool {
        let socket = self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp);
        let address = match socket.poll() {
            None => return false,
            Some(dhcpv4::Event::Deconfigured) => None,
            Some(dhcpv4::Event::Configured(config)) => Some(Address {
                own: config.address,
                gateway: config.router,
                servers: config.dns_servers.iter().copied().collect(),
            }),
        };
        if address == self.address {
            return false;
        }
        self.interface.update_ip_addrs(|addresses| {
            addresses.clear();
            if let Some(address) = &address {
                // There is room for one.
                let _ = addresses.push(IpCidr::Ipv4(address.own));
            }
        });
        let routes = self.interface.routes_mut();
        routes.remove_default_ipv4_route();
        let gateway = address.as_ref().and_then(|address| address.gateway);
        if let Some(gateway) = gateway {
            // There is room for one.
            let _ = routes.add_default_ipv4_route(gateway);
        }
        let servers: Vec<IpAddress> = address
            .iter()
            .flat_map(|address| &address.servers)
            .map(|&server| IpAddress::Ipv4(server))
            .collect();
        // The socket takes as many as it has room for.
        let room = servers.len().min(1);
        self.sockets
            .get_mut::<dns::Socket>(self.dns)
            .update_servers(&servers[..room]);
        self.address = address;
        true
    }

    fn next_port(&mut self) -> u16 {
        self.port = self.port.wrapping_add(1);
        FIRST_PORT + self.port % (u16::MAX - FIRST_PORT)
    }

    /// Asks the name server for the addresses of `name`.
    pub fn look_up(&mut self, name: &str) -> Option<dns::QueryHandle> {
        self.address.as_ref().filter(|a| !a.servers.is_empty())?;
        let context = self.interface.context();
        let socket = self.sockets.get_mut::<dns::Socket>(self.dns);
        socket.start_query(context, name, DnsQueryType::A).ok()
    }

    /// `None` while the answer is under way; empty if there is none. The
    /// handle is spent with the answer.
    pub fn answer(&mut self, query: dns::QueryHandle) -> Option<Vec<Ipv4Address>> {
        let socket = self.sockets.get_mut::<dns::Socket>(self.dns);
        match socket.get_query_result(query) {
            Err(dns::GetQueryResultError::Pending) => None,
            Err(dns::GetQueryResultError::Failed) => Some(Vec::new()),
            Ok(addresses) => Some(
                addresses
                    .iter()
                    .map(|&address| match address {
                        IpAddress::Ipv4(address) => address,
                    })
                    .collect(),
            ),
        }
    }

    /// Gives up a query whose answer has not been taken.
    pub fn forget(&mut self, query: dns::QueryHandle) {
        self.sockets
            .get_mut::<dns::Socket>(self.dns)
            .cancel_query(query);
    }

    /// Starts a TCP connection.
    pub fn connect(&mut self, host: Ipv4Address, port: u16) -> Option<SocketHandle> {
        let buffer = || tcp::SocketBuffer::new(vec![0; TCP_BUFFER]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        socket.set_timeout(Some(SILENCE));
        socket.set_keep_alive(Some(KEEP_ALIVE));
        let own = self.next_port();
        let remote = IpEndpoint::new(host.into(), port);
        socket.connect(self.interface.context(), remote, own).ok()?;
        Some(self.sockets.add(socket))
    }

    pub fn tcp(&mut self, handle: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut(handle)
    }

    /// A socket for datagrams.
    pub fn bind(&mut self) -> Option<SocketHandle> {
        let buffer = || {
            udp::PacketBuffer::new(
                vec![udp::PacketMetadata::EMPTY; DATAGRAMS],
                vec![0; DATAGRAMS * DATAGRAM],
            )
        };
        let mut socket = udp::Socket::new(buffer(), buffer());
        let own = self.next_port();
        socket.bind(own).ok()?;
        Some(self.sockets.add(socket))
    }

    pub fn udp(&mut self, handle: SocketHandle) -> &mut udp::Socket<'static> {
        self.sockets.get_mut(handle)
    }

    pub fn remove(&mut self, handle: SocketHandle) {
        self.sockets.remove(handle);
    }
}
