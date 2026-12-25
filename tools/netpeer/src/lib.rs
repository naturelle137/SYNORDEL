//! The network as a test sees it: one machine at the other end of the wire
//! that hands out an address, answers for a few names, tells the time and
//! echoes. It runs on the host, for the tests of `components/network` and,
//! behind QEMU's `-netdev stream`, for `cargo xtask test|shot`. Nothing here
//! ever reaches a real network.
//!
//! Frames go in with [`Peer::receive`] and out with [`Peer::poll`].

use std::collections::{BTreeMap, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant as StackTime;
use smoltcp::wire::{
    DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress, IpAddress, IpCidr, IpEndpoint,
    Ipv4Address,
};

/// The address the machine is given.
pub const GUEST: Ipv4Address = Ipv4Address::new(10, 0, 2, 15);
pub const GATEWAY: Ipv4Address = Ipv4Address::new(10, 0, 2, 2);
pub const NAME_SERVER: Ipv4Address = Ipv4Address::new(10, 0, 2, 3);
/// A public address as far as anybody can tell (documentation range).
pub const PUBLIC: Ipv4Address = Ipv4Address::new(203, 0, 113, 10);
/// An address inside somebody's home network.
pub const PRIVATE: Ipv4Address = Ipv4Address::new(192, 168, 77, 1);
/// The port that sends everything back, TCP and UDP.
pub const ECHO: u16 = 7;
/// The name the time component asks for.
pub const TIME_SERVER: &str = "ptbtime1.ptb.de";

const DHCP_SERVER: u16 = 67;
const DHCP_CLIENT: u16 = 68;
const DNS: u16 = 53;
const NTP: u16 = 123;
const MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
/// Seconds between 1900, where the time of the protocol begins, and 1970.
const NTP_EPOCH: u64 = 2_208_988_800;

#[derive(Default)]
struct Queues {
    receive: VecDeque<Vec<u8>>,
    send: Vec<Vec<u8>>,
}

struct Arrived(Vec<u8>);

impl RxToken for Arrived {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

struct Outgoing<'a>(&'a mut Vec<Vec<u8>>);

impl TxToken for Outgoing<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, f: F) -> R {
        let mut frame = vec![0; length];
        let result = f(&mut frame);
        self.0.push(frame);
        result
    }
}

impl Device for Queues {
    type RxToken<'a> = Arrived;
    type TxToken<'a> = Outgoing<'a>;

    fn receive(&mut self, _: StackTime) -> Option<(Arrived, Outgoing<'_>)> {
        let frame = self.receive.pop_front()?;
        Some((Arrived(frame), Outgoing(&mut self.send)))
    }

    fn transmit(&mut self, _: StackTime) -> Option<Outgoing<'_>> {
        Some(Outgoing(&mut self.send))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = 1514;
        capabilities
    }
}

pub struct Peer {
    interface: Interface,
    sockets: SocketSet<'static>,
    queues: Queues,
    dhcp: SocketHandle,
    dns: SocketHandle,
    ntp: SocketHandle,
    echo: SocketHandle,
    streams: Vec<SocketHandle>,
    names: BTreeMap<String, Ipv4Address>,
    started: Instant,
    /// What the time server adds to the time of this machine, in seconds.
    pub time_offset: i64,
    /// Frames the other side has sent, of any kind.
    pub frames: u64,
    /// What happened, for the log of a test.
    events: Vec<String>,
}

fn datagrams() -> udp::Socket<'static> {
    let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 32], vec![0; 64 << 10]);
    udp::Socket::new(buffer(), buffer())
}

impl Default for Peer {
    fn default() -> Peer {
        Peer::new()
    }
}

impl Peer {
    pub fn new() -> Peer {
        let mut queues = Queues::default();
        let started = Instant::now();
        let mut config = Config::new(EthernetAddress(MAC).into());
        config.random_seed = 1;
        let mut interface = Interface::new(config, &mut queues, StackTime::from_micros(0));
        interface.update_ip_addrs(|addresses| {
            for own in [GATEWAY, NAME_SERVER] {
                let _ = addresses.push(IpCidr::new(own.into(), 24));
            }
        });
        // It answers for any address behind the gateway.
        interface.set_any_ip(true);
        let _ = interface.routes_mut().add_default_ipv4_route(GATEWAY);
        let mut sockets = SocketSet::new(Vec::new());
        let mut bound = |port: u16| {
            let mut socket = datagrams();
            socket.bind(port).expect("a free port");
            sockets.add(socket)
        };
        let (dhcp, dns, ntp, echo) = (bound(DHCP_SERVER), bound(DNS), bound(NTP), bound(ECHO));
        let streams = (0..4)
            .map(|_| {
                let buffer = || tcp::SocketBuffer::new(vec![0; 16 << 10]);
                sockets.add(tcp::Socket::new(buffer(), buffer()))
            })
            .collect();
        let names = [
            ("allowed.test", PUBLIC),
            // Another name of the same machine.
            ("other.test", PUBLIC),
            // A name that leads into the home network.
            ("local.test", PRIVATE),
            (TIME_SERVER, Ipv4Address::new(203, 0, 113, 123)),
        ];
        Peer {
            interface,
            sockets,
            queues,
            dhcp,
            dns,
            ntp,
            echo,
            streams,
            names: names.map(|(name, at)| (name.to_owned(), at)).into(),
            started,
            time_offset: 0,
            frames: 0,
            events: Vec::new(),
        }
    }

    /// Makes `name` stand for `address`.
    pub fn set_name(&mut self, name: &str, address: Ipv4Address) {
        self.names.insert(name.to_owned(), address);
    }

    pub fn events(&mut self) -> Vec<String> {
        std::mem::take(&mut self.events)
    }

    /// A frame from the machine.
    pub fn receive(&mut self, frame: &[u8]) {
        self.frames += 1;
        self.queues.receive.push_back(frame.to_vec());
    }

    /// Works off what has arrived; returns the frames for the machine.
    pub fn poll(&mut self) -> Vec<Vec<u8>> {
        for _ in 0..8 {
            let now = StackTime::from_micros(self.started.elapsed().as_micros() as i64);
            self.interface
                .poll(now, &mut self.queues, &mut self.sockets);
            self.serve_dhcp();
            self.serve_names();
            self.serve_time();
            self.serve_echo();
            self.interface
                .poll(now, &mut self.queues, &mut self.sockets);
        }
        std::mem::take(&mut self.queues.send)
    }

    fn take(&mut self, socket: SocketHandle) -> Vec<(Vec<u8>, udp::UdpMetadata)> {
        let socket = self.sockets.get_mut::<udp::Socket>(socket);
        let mut arrived = Vec::new();
        while let Ok((data, from)) = socket.recv() {
            arrived.push((data.to_vec(), from));
        }
        arrived
    }

    /// Answers from the address that was asked.
    fn reply(&mut self, socket: SocketHandle, asked: udp::UdpMetadata, data: &[u8]) {
        let socket = self.sockets.get_mut::<udp::Socket>(socket);
        let mut to = udp::UdpMetadata::from(asked.endpoint);
        to.local_address = asked.local_address;
        let _ = socket.send_slice(data, to);
    }

    fn serve_dhcp(&mut self) {
        for (data, _) in self.take(self.dhcp) {
            let Ok(packet) = DhcpPacket::new_checked(&data[..]) else {
                continue;
            };
            let Ok(request) = DhcpRepr::parse(&packet) else {
                continue;
            };
            let message_type = match request.message_type {
                DhcpMessageType::Discover => DhcpMessageType::Offer,
                DhcpMessageType::Request => DhcpMessageType::Ack,
                _ => continue,
            };
            self.events.push(format!("dhcp {:?}", request.message_type));
            let mut dns_servers = Default::default();
            // There is room for one.
            Extend::<Ipv4Address>::extend(&mut dns_servers, [NAME_SERVER]);
            let answer = DhcpRepr {
                message_type,
                transaction_id: request.transaction_id,
                secs: 0,
                client_hardware_address: request.client_hardware_address,
                client_ip: Ipv4Address::UNSPECIFIED,
                your_ip: GUEST,
                server_ip: GATEWAY,
                router: Some(GATEWAY),
                subnet_mask: Some(Ipv4Address::new(255, 255, 255, 0)),
                relay_agent_ip: Ipv4Address::UNSPECIFIED,
                broadcast: false,
                requested_ip: None,
                client_identifier: None,
                server_identifier: Some(GATEWAY),
                parameter_request_list: None,
                dns_servers: Some(dns_servers),
                max_size: None,
                lease_duration: Some(86_400),
                renew_duration: None,
                rebind_duration: None,
                additional_options: &[],
            };
            let mut bytes = vec![0; answer.buffer_len()];
            let mut packet = DhcpPacket::new_unchecked(&mut bytes[..]);
            if answer.emit(&mut packet).is_ok() {
                let socket = self.sockets.get_mut::<udp::Socket>(self.dhcp);
                let everybody = IpEndpoint::new(IpAddress::v4(255, 255, 255, 255), DHCP_CLIENT);
                let _ = socket.send_slice(&bytes, everybody);
            }
        }
    }

    fn serve_names(&mut self) {
        for (query, from) in self.take(self.dns) {
            let Some((name, end)) = question(&query) else {
                continue;
            };
            self.events.push(format!("dns {name}"));
            let answer = dns_answer(&query[..end], self.names.get(&name).copied());
            self.reply(self.dns, from, &answer);
        }
    }

    fn serve_time(&mut self) {
        for (request, from) in self.take(self.ntp) {
            if request.len() < 48 {
                continue;
            }
            self.events.push("ntp".to_owned());
            let since = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let seconds = since.as_secs().wrapping_add_signed(self.time_offset) + NTP_EPOCH;
            let fraction = (u64::from(since.subsec_nanos()) << 32) / 1_000_000_000;
            let now = ((seconds << 32) | fraction).to_be_bytes();
            let mut answer = [0; 48];
            // No warning, version 4, a server; stratum 2
            answer[0] = 0x24;
            answer[1] = 2;
            answer[24..32].copy_from_slice(&request[40..48]);
            answer[32..40].copy_from_slice(&now);
            answer[40..48].copy_from_slice(&now);
            self.reply(self.ntp, from, &answer);
        }
    }

    fn serve_echo(&mut self) {
        for (data, from) in self.take(self.echo) {
            self.events.push(format!("udp {:?}", from.local_address));
            self.reply(self.echo, from, &data);
        }
        for &stream in &self.streams {
            let socket = self.sockets.get_mut::<tcp::Socket>(stream);
            match socket.state() {
                tcp::State::Closed => {
                    let _ = socket.listen(ECHO);
                }
                // The other side is done; so is this one.
                tcp::State::CloseWait if !socket.can_recv() => socket.close(),
                _ => {}
            }
            while socket.can_recv() && socket.can_send() {
                let room = socket.send_capacity() - socket.send_queue();
                let mut data = vec![0; room.min(socket.recv_queue())];
                let Ok(length) = socket.recv_slice(&mut data) else {
                    break;
                };
                let _ = socket.send_slice(&data[..length]);
                self.events.push(format!("tcp {length} bytes"));
            }
        }
    }
}

/// Name of the one question of a query and where the question ends.
fn question(query: &[u8]) -> Option<(String, usize)> {
    let mut at = 12;
    let mut name = String::new();
    loop {
        let length = usize::from(*query.get(at)?);
        at += 1;
        if length == 0 {
            break;
        }
        if length > 63 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(std::str::from_utf8(query.get(at..at + length)?).ok()?);
        at += length;
    }
    let end = at + 4;
    (end <= query.len()).then_some((name, end))
}

/// The answer to `question` (header and question): one address, or that there
/// is no such name.
fn dns_answer(question: &[u8], address: Option<Ipv4Address>) -> Vec<u8> {
    let mut answer = question.to_vec();
    let flags: u16 = if address.is_some() { 0x8180 } else { 0x8183 };
    answer[2..4].copy_from_slice(&flags.to_be_bytes());
    answer[6..8].copy_from_slice(&u16::from(address.is_some()).to_be_bytes());
    answer[8..12].fill(0);
    if let Some(address) = address {
        // Pointer to the name of the question; type A, class IN, 60 s
        answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        answer.extend(address.octets());
    }
    answer
}
