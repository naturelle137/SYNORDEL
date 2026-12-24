//! A component of the manifest and the places of its instances.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::common::{ObjectId, Property};
use synordel_contracts::components::components::{ComponentError, State};
use synordel_contracts::manifest::{ComponentSpec, GrantKind};
use synordel_contracts::pci::PciAddress;
use synordel_contracts::startup::host;
use synordel_rt::sync::{Notify, OneshotSender};

use crate::platform::{End, Process};

/// Why an instance exists.
#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    /// The only instance of a service.
    Service,
    /// Driver of one PCI function.
    Device(PciAddress),
    /// Started by the user.
    Launch {
        object: Option<ObjectId>,
        arguments: Vec<Property>,
    },
}

/// What is to become of the running process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Run,
    /// Finish in an orderly way, then start again.
    Restart,
    /// Finish for good.
    Stop,
}

/// Place of one instance. It outlives the processes that fill it one after
/// the other.
pub struct Instance {
    pub component: Rc<Component>,
    /// Unique in this session, kept over restarts.
    pub number: u64,
    pub purpose: Purpose,
    /// Changed by the manager only, which tells the others.
    pub state: Cell<State>,
    pub goal: Cell<Goal>,
    /// `goal` has changed.
    pub redirected: Notify,
    /// Somebody has asked for the end of the process.
    pub ended_on_request: Cell<bool>,
    /// A task looks after it.
    pub supervised: Cell<bool>,
    /// The connection to the running process.
    pub line: RefCell<Option<host::EventSender>>,
    pub process: RefCell<Option<Rc<dyn Process>>>,
    /// End of the last process.
    pub end: Cell<Option<End>>,
    /// Tells `launch` how the first start went.
    pub launched: RefCell<Option<OneshotSender<Result<(), ComponentError>>>>,
}

impl Instance {
    pub fn new(component: &Rc<Component>, number: u64, purpose: Purpose) -> Rc<Instance> {
        Rc::new(Instance {
            component: component.clone(),
            number,
            purpose,
            state: Cell::new(State::Stopped),
            goal: Cell::new(Goal::Run),
            redirected: Notify::new(),
            ended_on_request: Cell::new(false),
            supervised: Cell::new(false),
            line: RefCell::new(None),
            process: RefCell::new(None),
            end: Cell::new(None),
            launched: RefCell::new(None),
        })
    }

    /// Name of the domain, as it appears in the log.
    pub fn name(&self) -> String {
        let id = &self.component.spec.id;
        match self.purpose {
            Purpose::Service => id.clone(),
            _ => format!("{id}#{}", self.number),
        }
    }

    /// Completes when the process is not to run on.
    pub async fn wait_redirected(&self) {
        while self.goal.get() == Goal::Run {
            self.redirected.notified().await;
        }
    }

    /// Stopping is final: a restart that comes later does not change it.
    pub fn redirect(&self, goal: Goal) {
        if self.goal.get() != Goal::Stop {
            self.goal.set(goal);
            self.redirected.notify_all();
        }
    }

    /// Ends the process as if it had failed.
    pub fn kill(&self) {
        let process = self.process.borrow().clone();
        if let Some(process) = process {
            process.kill();
        }
    }

    /// Whether a new connection can be handed to the process. A process whose
    /// end has begun cannot answer, although its line may still be open.
    pub fn accepts_clients(&self) -> bool {
        self.goal.get() == Goal::Run
            && self
                .process
                .borrow()
                .as_ref()
                .is_some_and(|process| process.is_running())
    }
}

/// One entry of the manifest.
pub struct Component {
    pub spec: ComponentSpec,
    /// Position in the manifest.
    pub index: usize,
    /// In the order of their numbers.
    pub instances: RefCell<Vec<Rc<Instance>>>,
    /// Started again after a failure, since boot.
    pub restarts: Cell<u32>,
    /// Drivers: there is an instance for every matching function.
    pub devices_known: Cell<bool>,
    /// Drivers: somebody needs them, so instances are started when found.
    pub wanted: Cell<bool>,
    /// The last instance of an application ended with a failure.
    pub crashed: Cell<bool>,
}

impl Component {
    pub fn new(spec: ComponentSpec, index: usize) -> Component {
        Component {
            spec,
            index,
            instances: RefCell::default(),
            restarts: Cell::new(0),
            devices_known: Cell::new(false),
            wanted: Cell::new(false),
            crashed: Cell::new(false),
        }
    }

    pub fn is_driver(&self) -> bool {
        self.spec.pci.is_some()
    }

    pub fn has_grant(&self, kind: GrantKind) -> bool {
        self.spec.grants.iter().any(|grant| grant.kind == kind)
    }

    pub fn instances(&self) -> Vec<Rc<Instance>> {
        self.instances.borrow().clone()
    }

    /// The state of all instances in one word: the best one counts.
    pub fn state(&self) -> State {
        let instances = self.instances.borrow();
        [
            State::Running,
            State::Starting,
            State::Restarting,
            State::Failed,
        ]
        .into_iter()
        .find(|state| instances.iter().any(|i| i.state.get() == *state))
        .unwrap_or(match self.crashed.get() {
            true => State::Failed,
            false => State::Stopped,
        })
    }

    /// Nothing about the instances will change without a new reason.
    pub fn is_settled(&self) -> bool {
        (!self.is_driver() || self.devices_known.get())
            && self
                .instances
                .borrow()
                .iter()
                .all(|i| !is_pending(i.state.get()))
    }

    /// Whether it opens objects of `kind`; `image/*` stands for a group.
    pub fn opens(&self, kind: &str) -> bool {
        self.spec.opens.iter().any(|pattern| {
            pattern == "*"
                || pattern == kind
                || pattern
                    .strip_suffix('*')
                    .is_some_and(|group| group.ends_with('/') && kind.starts_with(group))
        })
    }
}

/// Will be running soon, or fail.
pub fn is_pending(state: State) -> bool {
    matches!(state, State::Starting | State::Restarting)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn kinds_are_matched_exactly_or_by_group() {
        let spec = ComponentSpec {
            opens: vec!["text/note".into(), "image/*".into(), "audio*".into()],
            ..ComponentSpec::default()
        };
        let component = Component::new(spec, 0);
        assert!(component.opens("text/note") && component.opens("image/png"));
        for kind in ["text/notes", "text", "image", "imagery/x", "audio/x", ""] {
            assert!(!component.opens(kind), "{kind}");
        }
    }

    #[test]
    fn the_best_instance_decides_the_state() {
        let component = Rc::new(Component::new(ComponentSpec::default(), 0));
        assert_eq!(component.state(), State::Stopped);
        component.crashed.set(true);
        assert_eq!(component.state(), State::Failed);
        for (number, state) in [
            (1, State::Failed),
            (2, State::Restarting),
            (3, State::Running),
        ] {
            let instance = Instance::new(&component, number, Purpose::Service);
            instance.state.set(state);
            component.instances.borrow_mut().push(instance);
            assert_eq!(component.state(), state);
        }
        assert!(!component.is_settled());
    }
}
