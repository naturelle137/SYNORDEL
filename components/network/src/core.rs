//! What the tasks of the service share: the stack while the network is in use,
//! its state for the desktop and the connections each component holds.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::Ipv4Cidr;
use synordel_contracts::Subscribers;
use synordel_contracts::network::network_control;
use synordel_contracts::network::network_status::{self, Link, State};
use synordel_contracts::network::{NetworkError, Usage};
use synordel_contracts::settings::Settings;
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::time::{Duration, Instant};
use synordel_rt::{Service, info};

use crate::activity::{Activity, Line};
use crate::policy::Policy;
use crate::stack::Stack;

/// Connections of one component, those still closing included.
pub const PER_COMPONENT: u32 = 8;
/// Connections of all components.
const ALL_CONNECTIONS: u32 = 64;
/// A connection that is not closed in order by then is cut off.
const CLOSING: Duration = Duration::from_secs(5);

/// What the adapter is like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Adapter {
    #[default]
    Missing,
    /// No link, or its driver is being started.
    Down,
    Up,
}

/// One place among the connections; given back when dropped.
pub struct Charge {
    core: Rc<Core>,
    component: String,
}

impl Drop for Charge {
    fn drop(&mut self) {
        let mut charges = self.core.charges.borrow_mut();
        if let Some(count) = charges.get_mut(&self.component) {
            *count -= 1;
            if *count == 0 {
                charges.remove(&self.component);
            }
        }
    }
}

/// A TCP socket whose client is gone and which still says goodbye.
struct Closing {
    socket: SocketHandle,
    since: Instant,
    charge: Charge,
}

pub struct Core {
    pub policy: Policy,
    stack: RefCell<Option<Stack>>,
    /// Which stack is there; sockets of an earlier one are gone.
    epoch: Cell<u64>,
    /// Something is to be done with the stack or the adapter.
    pub wake: Notify,
    /// Something a request may wait for has changed.
    pub progress: Notify,
    /// The setting `network.enabled`; `None` before it is known, which is
    /// like off.
    pub enabled: Cell<Option<bool>>,
    pub adapter: Cell<Adapter>,
    pub watchers: Subscribers<network_status::EventSender>,
    reported: RefCell<State>,
    charges: RefCell<BTreeMap<String, u32>>,
    closing: RefCell<Vec<Closing>>,
    pub activity: RefCell<Activity>,
    /// Components whose network access the user has taken away.
    pub blocked: RefCell<BTreeSet<String>>,
    /// Blocks that could not be saved yet; they hold nevertheless.
    pub unsaved: RefCell<BTreeSet<String>>,
    /// One change of the blocked list at a time, so that an older state of the
    /// setting never replaces a newer one.
    pub saving: Mutex<()>,
    pub settings: Service<Settings>,
    /// Those who show the activity.
    pub shows: Subscribers<network_control::EventSender>,
}

fn nothing() -> State {
    State {
        link: Link::Missing,
        address: String::new(),
        gateway: String::new(),
        name_server: String::new(),
    }
}

impl Core {
    pub fn new(policy: Policy, settings: Service<Settings>) -> Rc<Core> {
        Rc::new(Core {
            policy,
            stack: RefCell::new(None),
            epoch: Cell::new(0),
            wake: Notify::new(),
            progress: Notify::new(),
            enabled: Cell::new(None),
            adapter: Cell::default(),
            watchers: Subscribers::default(),
            reported: RefCell::new(nothing()),
            charges: RefCell::default(),
            closing: RefCell::default(),
            activity: RefCell::default(),
            blocked: RefCell::default(),
            unsaved: RefCell::default(),
            saving: Mutex::new(()),
            settings,
            shows: Subscribers::default(),
        })
    }

    pub fn is_blocked(&self, component: &str) -> bool {
        self.blocked.borrow().contains(component)
    }

    /// Sets who is blocked; what those have open ends at once.
    pub fn set_blocked(&self, blocked: BTreeSet<String>) {
        let new: Vec<String> = blocked
            .difference(&self.blocked.borrow())
            .cloned()
            .collect();
        self.blocked.replace(blocked);
        for component in new {
            info!("network access of {component} is taken away");
            let lines: Vec<Rc<Line>> = self
                .activity
                .borrow()
                .lines_of(&component)
                .cloned()
                .collect();
            for line in lines {
                self.end_line(&line);
            }
            // Those still saying goodbye are cut off, too.
            let mut closing = self.closing.borrow_mut();
            for entry in closing.iter_mut() {
                if entry.charge.component == component {
                    self.with_stack(|stack| stack.tcp(entry.socket).abort());
                }
            }
        }
        self.wake.notify_one();
        self.progress.notify_all();
    }

    fn end_line(&self, line: &Line) {
        line.ended.set(true);
        line.stop.notify_one();
    }

    /// Ends the open connection `id`; false if there is none.
    pub fn end(&self, id: u64) -> bool {
        let Some(line) = self.activity.borrow().line(id) else {
            return false;
        };
        info!("a connection of {} is ended by the user", line.component);
        self.end_line(&line);
        self.progress.notify_all();
        true
    }

    pub fn usage(&self) -> Vec<Usage> {
        let activity = self.activity.borrow();
        self.policy
            .components()
            .map(|(component, granted)| {
                activity.usage(component, granted, self.is_blocked(component))
            })
            .collect()
    }

    pub fn state(&self) -> State {
        let mut state = nothing();
        let stack = self.stack.borrow();
        let address = stack.as_ref().and_then(Stack::address);
        state.link = match (self.adapter.get(), self.enabled.get(), address) {
            (Adapter::Missing, ..) => Link::Missing,
            (_, Some(false), _) => Link::Off,
            (Adapter::Down, ..) | (_, None, _) => Link::Down,
            (_, _, None) => Link::Configuring,
            (_, _, Some(address)) => {
                state.address = address.own.address().to_string();
                let text = |a: Option<&smoltcp::wire::Ipv4Address>| {
                    a.map(ToString::to_string).unwrap_or_default()
                };
                state.gateway = text(address.gateway.as_ref());
                state.name_server = text(address.servers.first());
                Link::Online
            }
        };
        state
    }

    /// Tells the watchers if the state is another one than last time.
    pub fn report(&self) {
        let state = self.state();
        if *self.reported.borrow() == state {
            return;
        }
        let line = match state.link {
            Link::Online => format!(
                "online {}, gateway {}, name server {}",
                state.address, state.gateway, state.name_server
            ),
            Link::Missing => "no adapter".into(),
            Link::Off => "off".into(),
            Link::Down => "no link".into(),
            Link::Configuring => "waiting for an address".into(),
        };
        info!("network: {line}");
        self.reported.replace(state.clone());
        self.watchers.emit(|watcher| watcher.changed(&state));
        self.progress.notify_all();
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    pub fn has_stack(&self) -> bool {
        self.stack.borrow().is_some()
    }

    pub fn start_stack(&self, stack: Stack) {
        self.stack.replace(Some(stack));
    }

    /// Forgets the stack with all its sockets; nothing more is sent.
    pub fn drop_stack(&self) {
        if self.stack.take().is_some() {
            self.epoch.set(self.epoch.get() + 1);
            self.closing.take();
            self.progress.notify_all();
        }
    }

    /// Runs `work` with the stack, if there is one.
    pub fn with_stack<T>(&self, work: impl FnOnce(&mut Stack) -> T) -> Option<T> {
        self.stack.borrow_mut().as_mut().map(work)
    }

    /// The stack of `epoch` with the address `own`, or `Offline`: a connection
    /// does not outlive either.
    pub fn in_use<T>(
        &self,
        epoch: u64,
        own: Ipv4Cidr,
        work: impl FnOnce(&mut Stack) -> T,
    ) -> Result<T, NetworkError> {
        if epoch != self.epoch.get() {
            return Err(NetworkError::Offline);
        }
        let mut stack = self.stack.borrow_mut();
        let stack = stack
            .as_mut()
            .filter(|stack| stack.address().is_some_and(|a| a.own == own))
            .ok_or(NetworkError::Offline)?;
        Ok(work(stack))
    }

    /// Takes a place for one connection of `component`.
    pub fn charge(self: &Rc<Self>, component: &str) -> Result<Charge, NetworkError> {
        let mut charges = self.charges.borrow_mut();
        let all: u32 = charges.values().sum();
        let own = charges.get(component).copied().unwrap_or(0);
        if own >= PER_COMPONENT || all >= ALL_CONNECTIONS {
            return Err(NetworkError::Busy);
        }
        charges.insert(component.into(), own + 1);
        Ok(Charge {
            core: self.clone(),
            component: component.into(),
        })
    }

    /// Closes a TCP socket in order and removes it then.
    pub fn close(&self, socket: SocketHandle, charge: Charge, abort: bool) {
        self.with_stack(|stack| match abort {
            true => stack.tcp(socket).abort(),
            false => stack.tcp(socket).close(),
        });
        self.closing.borrow_mut().push(Closing {
            socket,
            since: Instant::now(),
            charge,
        });
        self.wake.notify_one();
    }

    /// Removes what has finished closing; returns when to look again.
    pub fn sweep(&self) -> Option<Duration> {
        let mut closing = self.closing.borrow_mut();
        let mut stack = self.stack.borrow_mut();
        let stack = stack.as_mut()?;
        closing.retain(|entry| {
            let socket = stack.tcp(entry.socket);
            let done = matches!(socket.state(), tcp::State::Closed | tcp::State::TimeWait)
                || entry.since.elapsed() >= CLOSING;
            if done {
                stack.remove(entry.socket);
            }
            !done
        });
        let next = closing.iter().map(|entry| entry.since).min()?;
        Some(CLOSING.saturating_sub(next.elapsed()))
    }
}
