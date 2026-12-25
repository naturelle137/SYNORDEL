//! Connections of clients: `Network.connect` and `Connection`.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use smoltcp::iface::SocketHandle;
use smoltcp::socket::{dns, tcp};
use smoltcp::wire::{IpEndpoint, Ipv4Address, Ipv4Cidr};
use synordel_contracts::network::{
    Connection, NetworkError, Protocol, Refusal, connection, network,
};
use synordel_contracts::{ClientEnd, pair};
use synordel_rt::exec::{self, Either, Either3, select, select3};
use synordel_rt::time::{Duration, timeout, unix_time};
use synordel_rt::warn;

use crate::activity::{Line, target};
use crate::address::is_local;
use crate::core::{Charge, Core};
use crate::stack::{DATAGRAM, TCP_BUFFER};

/// Longest wait for a name and for a TCP connection.
const PATIENCE: Duration = Duration::from_secs(15);

/// A socket of one client; closed when dropped.
struct Open {
    core: Rc<Core>,
    epoch: u64,
    own: Ipv4Cidr,
    socket: SocketHandle,
    /// The other end of a socket for datagrams.
    datagrams: Option<IpEndpoint>,
    charge: Option<Charge>,
    line: Rc<Line>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.core.activity.borrow_mut().close(self.line.id);
        // The sockets of an earlier stack went with it.
        if self.epoch != self.core.epoch() {
            return;
        }
        let abort = self.line.ended.get() || self.core.is_blocked(&self.line.component);
        match (self.datagrams, self.charge.take()) {
            (None, Some(charge)) => self.core.close(self.socket, charge, abort),
            _ => {
                let socket = self.socket;
                self.core.with_stack(|stack| stack.remove(socket));
            }
        }
    }
}

impl Open {
    fn tcp<T>(&self, work: impl FnOnce(&mut tcp::Socket) -> T) -> Result<T, NetworkError> {
        self.core
            .in_use(self.epoch, self.own, |stack| work(stack.tcp(self.socket)))
    }

    fn count(&self, sent: usize, received: usize) {
        let mut activity = self.core.activity.borrow_mut();
        activity.moved(&self.line, sent as u64, received as u64, unix_time());
    }

    /// Nothing moves over a connection that the user has ended.
    fn allowed(&self) -> Result<(), NetworkError> {
        if self.core.is_blocked(&self.line.component) {
            return Err(NetworkError::Blocked);
        }
        match self.line.ended.get() {
            true => Err(NetworkError::Closed),
            false => Ok(()),
        }
    }

    /// Waits for a change, or gives up when the client is gone.
    async fn wait(&self, cx: &connection::Context) -> Result<(), NetworkError> {
        match select(self.core.progress.notified(), cx.closed()).await {
            Either::First(()) => Ok(()),
            Either::Second(()) => Err(NetworkError::Closed),
        }
    }

    async fn send(&self, cx: &connection::Context, data: &[u8]) -> Result<u32, NetworkError> {
        loop {
            self.allowed()?;
            let sent = match self.datagrams {
                None => self.tcp(|socket| match socket.may_send() {
                    true => socket.send_slice(data).map_err(|_| NetworkError::Closed),
                    false => Err(NetworkError::Closed),
                })??,
                Some(remote) => {
                    if data.len() > DATAGRAM {
                        return Err(NetworkError::TooLarge);
                    }
                    let sent = self.core.in_use(self.epoch, self.own, |stack| {
                        stack.udp(self.socket).send_slice(data, remote).is_ok()
                    })?;
                    if sent {
                        self.count(data.len(), 0);
                        self.core.wake.notify_one();
                        return Ok(data.len() as u32);
                    }
                    0
                }
            };
            if sent > 0 || data.is_empty() {
                if sent > 0 {
                    self.count(sent, 0);
                }
                self.core.wake.notify_one();
                return Ok(sent as u32);
            }
            self.wait(cx).await?;
        }
    }

    async fn receive(&self, cx: &connection::Context, max: u32) -> Result<Vec<u8>, NetworkError> {
        let max = (max as usize).clamp(1, TCP_BUFFER);
        loop {
            self.allowed()?;
            let received = match self.datagrams {
                None => self.tcp(|socket| {
                    if socket.can_recv() {
                        let mut data = vec![0; max.min(socket.recv_queue())];
                        let length = socket.recv_slice(&mut data).unwrap_or(0);
                        data.truncate(length);
                        return Some(Ok(data));
                    }
                    match socket.state() {
                        // Cut off, not finished.
                        tcp::State::Closed => Some(Err(NetworkError::Closed)),
                        _ => (!socket.may_recv()).then(|| Ok(Vec::new())),
                    }
                })?,
                Some(remote) => self.core.in_use(self.epoch, self.own, |stack| {
                    let socket = stack.udp(self.socket);
                    while let Ok((data, from)) = socket.recv() {
                        // Datagrams of others are not for this connection.
                        if from.endpoint == remote {
                            return Some(Ok(data[..data.len().min(max)].to_vec()));
                        }
                    }
                    None
                })?,
            };
            if let Some(received) = received {
                if let Ok(data) = &received
                    && !data.is_empty()
                {
                    self.count(0, data.len());
                }
                // There is room again.
                self.core.wake.notify_one();
                return received;
            }
            self.wait(cx).await?;
        }
    }
}

struct Served(Open);

impl connection::Server for Served {
    async fn send(&self, cx: &connection::Context, data: Vec<u8>) -> Result<u32, NetworkError> {
        self.0.send(cx, &data).await
    }

    async fn receive(&self, cx: &connection::Context, max: u32) -> Result<Vec<u8>, NetworkError> {
        self.0.receive(cx, max).await
    }
}

/// A query that is given up with its owner.
struct Query<'a> {
    core: &'a Core,
    epoch: u64,
    handle: Option<dns::QueryHandle>,
}

impl Drop for Query<'_> {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take()
            && self.epoch == self.core.epoch()
        {
            self.core.with_stack(|stack| stack.forget(handle));
        }
    }
}

async fn resolve(
    core: &Core,
    epoch: u64,
    own: Ipv4Cidr,
    name: &str,
) -> Result<Vec<Ipv4Address>, NetworkError> {
    let handle = core
        .in_use(epoch, own, |stack| stack.look_up(name))?
        .ok_or(NetworkError::Unresolved)?;
    let mut query = Query {
        core,
        epoch,
        handle: Some(handle),
    };
    core.wake.notify_one();
    loop {
        if let Some(addresses) = core.in_use(epoch, own, |stack| stack.answer(handle))? {
            query.handle = None;
            return match addresses.is_empty() {
                true => Err(NetworkError::Unresolved),
                false => Ok(addresses),
            };
        }
        core.progress.notified().await;
    }
}

async fn open(
    core: &Rc<Core>,
    charge: Charge,
    component: &str,
    host: &str,
    port: u16,
    protocol: Protocol,
) -> Result<Open, NetworkError> {
    let epoch = core.epoch();
    let address = core
        .with_stack(|stack| stack.address().cloned())
        .flatten()
        .ok_or(NetworkError::Offline)?;
    let own = address.own;
    let found = timeout(PATIENCE, resolve(core, epoch, own, host))
        .await
        .map_err(|_| NetworkError::TimedOut)??;
    let near: Vec<Ipv4Address> = address
        .gateway
        .into_iter()
        .chain(address.servers.iter().copied())
        .collect();
    // One local address among them and the name is not what was granted.
    if found.iter().any(|&a| is_local(a, own, &near)) {
        let target = target(host, port, protocol);
        let mut activity = core.activity.borrow_mut();
        if activity.refused(component, target, Refusal::LocalAddress, unix_time()) {
            warn!("{host} stands for an address of this network and is refused");
        }
        return Err(NetworkError::LocalAddress);
    }
    let remote = found[0];
    let socket = core.in_use(epoch, own, |stack| match protocol {
        Protocol::Tcp => stack.connect(remote, port),
        Protocol::Udp => stack.bind(),
    })?;
    let open = Open {
        core: core.clone(),
        epoch,
        own,
        socket: socket.ok_or(NetworkError::Busy)?,
        datagrams: (protocol == Protocol::Udp).then(|| IpEndpoint::new(remote.into(), port)),
        charge: Some(charge),
        line: core
            .activity
            .borrow_mut()
            .open(component, target(host, port, protocol), unix_time()),
    };
    core.wake.notify_one();
    if protocol == Protocol::Tcp {
        let established = async {
            loop {
                match open.tcp(|socket| socket.state())? {
                    tcp::State::SynSent | tcp::State::SynReceived => {}
                    tcp::State::Closed => return Err(NetworkError::Refused),
                    _ => return Ok(()),
                }
                core.progress.notified().await;
            }
        };
        timeout(PATIENCE, established)
            .await
            .map_err(|_| NetworkError::TimedOut)??;
        // The host has been reached, whether or not anything is said.
        open.count(0, 0);
    }
    Ok(open)
}

/// `Network` for the component `component`.
pub struct Connector {
    pub core: Rc<Core>,
    pub component: String,
}

impl network::Server for Connector {
    async fn connect(
        &self,
        cx: &network::Context,
        host: String,
        port: u16,
        protocol: Protocol,
    ) -> Result<ClientEnd<Connection>, NetworkError> {
        let refusal = if self.core.is_blocked(&self.component) {
            Some((Refusal::Blocked, NetworkError::Blocked))
        } else if !self
            .core
            .policy
            .allows(&self.component, &host, port, protocol)
        {
            Some((Refusal::NotGranted, NetworkError::NotGranted))
        } else {
            None
        };
        if let Some((reason, error)) = refusal {
            let target = target(&host, port, protocol);
            let mut activity = self.core.activity.borrow_mut();
            if activity.refused(&self.component, target, reason, unix_time()) {
                warn!("{} is refused a connection: {reason:?}", self.component);
            }
            return Err(error);
        }
        let charge = self.core.charge(&self.component)?;
        let opening = open(&self.core, charge, &self.component, &host, port, protocol);
        // The access may be taken away while the name is resolved.
        let blocked = async {
            while !self.core.is_blocked(&self.component) {
                self.core.progress.notified().await;
            }
        };
        let open = match select3(opening, cx.closed(), blocked).await {
            Either3::First(open) => open?,
            Either3::Second(()) => return Err(NetworkError::Closed),
            Either3::Third(()) => return Err(NetworkError::Blocked),
        };
        if self.core.is_blocked(&self.component) {
            return Err(NetworkError::Blocked);
        }
        let line = open.line.clone();
        let (client, server) = pair::<Connection>().map_err(|_| NetworkError::Busy)?;
        exec::spawn(async move {
            // Ending it drops the server's end of the channel.
            let serve = connection::serve(server, Served(open));
            match select(serve, line.stop.notified()).await {
                Either::First(Err(error)) => warn!("a connection ended: {error}"),
                _ => {}
            }
        });
        Ok(client)
    }
}
