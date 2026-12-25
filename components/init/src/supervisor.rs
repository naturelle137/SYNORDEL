//! The life of one instance: a task for each that starts the process, waits
//! for its end and decides what comes then.

use alloc::format;
use alloc::rc::Rc;
use core::convert::Infallible;
use core::future::pending;
use core::pin::pin;
use core::time::Duration;

use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::components::components::{ComponentError, State};
use synordel_contracts::manifest::{GrantKind, GrantSpec, Restart};
use synordel_contracts::startup::{Grant, Host, Startup, host};
use synordel_contracts::storage::{ObjectStore, StoreError, object_store};
use synordel_contracts::{CallError, Connection, Contract, DOCUMENT_WRITE, pair};
use synordel_rt::exec::{Either, Either3, select, select3};
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{Handle, error, info, warn};

use crate::detach;
use crate::host::Line;
use crate::instance::{Goal, Instance, Purpose};
use crate::manager::Manager;
use crate::platform::{End, Process, StartError};

/// Time a component has to finish.
const FINISH: Duration = Duration::from_secs(2);
/// A start that takes longer is worth a line in the log.
const SLOW_START: Duration = Duration::from_secs(10);

const FIRST_PAUSE: Duration = Duration::from_millis(50);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
/// Whoever ran this long has recovered; the next failure is a new one.
const RECOVERED: Duration = Duration::from_secs(30);
/// Failures in a row until the component counts as failed.
const FAILURES: u32 = 7;

/// Pause before the next start after a number of failures in a row. The first
/// one is repaired at once: clients are waiting.
fn pause(failures: u32) -> Duration {
    match failures {
        0 | 1 => Duration::ZERO,
        more => (FIRST_PAUSE * (1 << (more - 2).min(16))).min(LONGEST_PAUSE),
    }
}

impl Manager {
    /// Fills the place from now on.
    pub(crate) fn supervise(self: &Rc<Self>, instance: &Rc<Instance>) {
        if self.is_shutting_down() || instance.supervised.replace(true) {
            return;
        }
        instance.goal.set(Goal::Run);
        self.set_state(instance, State::Starting);
        let (manager, instance) = (self.clone(), instance.clone());
        detach(async move {
            let state = manager.live(&instance).await;
            instance.supervised.set(false);
            if let Purpose::Launch { .. } = instance.purpose {
                let component = &instance.component;
                component.crashed.set(state == State::Failed);
                component
                    .instances
                    .borrow_mut()
                    .retain(|other| other.number != instance.number);
            }
            instance.state.set(state);
            // Also if the state is the same: `supervised` has changed.
            manager.announce(&instance.component);
        });
    }

    /// Runs processes until one ends for good; returns the state after that.
    async fn live(self: &Rc<Self>, instance: &Rc<Instance>) -> State {
        let name = instance.name();
        let supervised = instance.component.spec.restart == Restart::Always;
        let mut failures = 0;
        loop {
            self.set_state(instance, State::Starting);
            instance.ended_on_request.set(false);
            let start = Instant::now();
            let result = self.run_process(instance).await;
            instance.line.take();
            instance.process.take();
            if let Ok(end) = result {
                instance.end.set(Some(end));
            }

            match instance.goal.get() {
                Goal::Stop => return State::Stopped,
                Goal::Restart => {
                    failures = 0;
                    instance.goal.set(Goal::Run);
                    continue;
                }
                Goal::Run => {}
            }
            // Ended by the user: no sign that something is wrong with it.
            let requested = instance.ended_on_request.get();
            let mut refused = false;
            let again = match result {
                Ok(end) => {
                    if end.is_clean() {
                        info!("{name} {end}");
                    } else {
                        warn!("{name} {end}");
                    }
                    if !supervised {
                        return match requested || end.is_clean() {
                            true => State::Stopped,
                            false => State::Failed,
                        };
                    }
                    true
                }
                Err(error) => {
                    error!("cannot start {name}: {error}");
                    let answered = match error {
                        StartError::Denied => ComponentError::Denied,
                        _ => ComponentError::Failed,
                    };
                    // A launch that did not work is answered, not repeated.
                    refused = answer(instance, Err(answered));
                    !refused && supervised && matches!(error, StartError::Temporary(_))
                }
            };
            if start.elapsed() >= RECOVERED {
                failures = 0;
            }
            if !requested {
                failures += 1;
            }
            if !again || failures > FAILURES {
                if !refused {
                    error!("{name} has failed");
                }
                return State::Failed;
            }
            let restarts = &instance.component.restarts;
            restarts.set(restarts.get() + 1);
            self.set_state(instance, State::Restarting);
            // Somebody may not want to wait, or not want it any more.
            select(sleep(pause(failures)), instance.wait_redirected()).await;
            if instance.goal.get() == Goal::Stop {
                return State::Stopped;
            }
        }
    }

    /// Starts one process and returns how it ended.
    async fn run_process(self: &Rc<Self>, instance: &Rc<Instance>) -> Result<End, StartError> {
        // Collecting the grants can take long, if a service is starting.
        let startup = match select(instance.wait_redirected(), self.startup(instance)).await {
            Either::First(()) => return Ok(End::Killed),
            Either::Second(startup) => startup,
        };
        let mut startup = startup?;
        let (client, server) = pair::<Host>()?;
        startup.grants.push(Grant {
            name: "host".into(),
            capability: client.into(),
        });
        let connection: Connection<Host> = server.into();
        let name = instance.name();
        // Ready to answer before the process can ask.
        instance.line.replace(Some(connection.events()));
        let process: Rc<dyn Process> = self
            .platform
            .start(&instance.component.spec, &name, startup)?
            .into();
        instance.process.replace(Some(process.clone()));
        self.changed.notify_all();
        answer(instance, Ok(()));

        let line = Line::new(self.clone(), instance.clone());
        let life = async {
            let mut ended = pin!(process.ended());
            match select(ended.as_mut(), instance.wait_redirected()).await {
                Either::First(end) => end,
                Either::Second(()) => {
                    let asked = match &*instance.line.borrow() {
                        Some(line) => line.terminate().is_ok(),
                        None => false,
                    };
                    if asked && let Ok(end) = timeout(FINISH, ended.as_mut()).await {
                        return end;
                    }
                    warn!("{name} does not finish and is ended");
                    process.kill();
                    ended.await
                }
            }
        };
        // Answers the component as long as it lives, also while it finishes.
        let line = async {
            match host::serve(connection, line).await {
                Err(error) => warn!("{name} broke the contract and is ended: {error}"),
                Ok(()) => {
                    // The normal order: the end of the process follows.
                    sleep(FINISH).await;
                    warn!("{name} has left the component manager and is ended");
                }
            }
            process.kill();
            pending::<Infallible>().await
        };
        let slow = async {
            sleep(SLOW_START).await;
            if instance.state.get() == State::Starting {
                warn!("{name} is not ready after {} s", SLOW_START.as_secs());
            }
            pending::<Infallible>().await
        };
        match select3(life, line, slow).await {
            Either3::First(end) => Ok(end),
            Either3::Second(never) => match never {},
            Either3::Third(never) => match never {},
        }
    }

    /// Collects what the manifest grants, and nothing else.
    async fn startup(self: &Rc<Self>, instance: &Rc<Instance>) -> Result<Startup, StartError> {
        let spec = &instance.component.spec;
        let mut startup = Startup {
            component: spec.id.clone(),
            ..Startup::default()
        };
        let mut launched = &[][..];
        if let Purpose::Launch { arguments, .. } = &instance.purpose {
            launched = arguments;
        }
        // For texts that are made without a client, who would say what it wants.
        startup.arguments.push(Property {
            name: "locale".into(),
            value: Value::Text(self.language().into()),
        });
        for (name, number) in self.platform.boot_arguments() {
            startup.arguments.push(Property {
                name: name.into(),
                value: Value::Int(number),
            });
        }
        for grant in &spec.grants {
            let capability = match grant.kind {
                // Opened through `Host.connect` when the component wants it.
                GrantKind::Service | GrantKind::Network => None,
                GrantKind::Device => match instance.purpose {
                    Purpose::Device(address) => Some(self.open_device(address).await?),
                    _ => None,
                },
                GrantKind::Document => match instance.purpose {
                    Purpose::Launch {
                        object: Some(object),
                        ..
                    } => Some(self.open_document(instance, grant, object).await?),
                    _ => None,
                },
                GrantKind::Authority
                | GrantKind::Framebuffer
                | GrantKind::Bundle
                | GrantKind::BootInfo => {
                    let resource = self.platform.resource(grant)?;
                    for (what, number) in resource.facts {
                        startup.arguments.push(Property {
                            name: format!("{}.{what}", grant.name),
                            value: Value::Int(number.cast_signed()),
                        });
                    }
                    resource.capability
                }
            };
            if let Some(capability) = capability {
                startup.grants.push(Grant {
                    name: grant.name.clone(),
                    capability,
                });
            }
        }
        // Behind those above: a name that is there twice means the first one.
        startup.arguments.extend_from_slice(launched);
        Ok(startup)
    }

    /// A capability on the one object that the user has chosen, to change it
    /// only if the manifest says so.
    pub(crate) async fn open_document(
        self: &Rc<Self>,
        instance: &Instance,
        grant: &GrantSpec,
        object: ObjectId,
    ) -> Result<Handle, StartError> {
        let component = &instance.component;
        let missing = || StartError::Temporary("the object store is not available".into());
        let store = self.provider_of(ObjectStore::NAME).ok_or_else(missing)?;
        let store = self
            .connect(self.as_client(), store, None, ObjectStore::NAME)
            .await
            .map_err(|_| missing())?;
        let store = object_store::Client::from_channel(store);
        let failed = |error: CallError<StoreError>| {
            StartError::Temporary(format!("the object cannot be opened: {error}"))
        };
        let info = store.info(object).await.map_err(failed)?;
        if !component.opens(&info.kind) {
            return Err(StartError::Denied);
        }
        let access = object_store::Access {
            read: true,
            write: grant.mask & DOCUMENT_WRITE != 0,
            delegate: false,
        };
        let id = &component.spec.id;
        let document = store.open(object, access, id).await.map_err(failed)?;
        Ok(document.into())
    }
}

/// Tells the one who launched the instance; false if nobody waits.
fn answer(instance: &Instance, result: Result<(), ComponentError>) -> bool {
    match instance.launched.take() {
        // The desktop may have ended meanwhile.
        Some(sender) => {
            let _ = sender.send(result);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_grow_up_to_a_limit() {
        assert_eq!(pause(1), Duration::ZERO);
        assert_eq!(pause(2), Duration::from_millis(50));
        assert_eq!(pause(5), Duration::from_millis(400));
        assert_eq!(pause(9), LONGEST_PAUSE);
        assert_eq!(pause(u32::MAX), LONGEST_PAUSE);
        let total: Duration = (1..=FAILURES).map(pause).sum();
        assert!(total < Duration::from_secs(5), "{total:?}");
    }
}
