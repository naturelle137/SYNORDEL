//! The platform on Synordel Core.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use synordel_contracts::components::components::System;
use synordel_contracts::manifest::{ComponentSpec, GrantKind, GrantSpec};
use synordel_contracts::startup::Startup;
use synordel_rt::abi::{Class, DomainOptions, PowerAction, Profile, domain_state};
use synordel_rt::bundle::{self, Bundle};
use synordel_rt::init::Boot;
use synordel_rt::{Domain, Error, Handle, Rights, Thread, loader, system, thread, warn};

use crate::platform::{End, Ended, Platform, Process, Resource, StartError, Usage};

/// One picture at 60 Hz, half of it for the component.
const DEADLINE_PERIOD_NS: u64 = 16_666_667;
const DEADLINE_BUDGET_NS: u64 = 8_000_000;
/// Half a period of the sound device, a fifth of it for the mixer: what it
/// reserves fits beside the compositor even on one processor.
const AUDIO_PERIOD_NS: u64 = 5_000_000;
const AUDIO_BUDGET_NS: u64 = 1_000_000;

pub struct Kernel {
    boot: Boot,
    bundle: Bundle<'static>,
}

impl Kernel {
    pub fn new(boot: Boot, bundle: Bundle<'static>) -> Self {
        // Every connection between components is made here, so waiting behind
        // ordinary programs would slow down all of them.
        let own = Thread::current().and_then(|own| {
            own.set_profile(&thread::profile(Class::Interactive), Some(&boot.authority))
        });
        if let Err(error) = own {
            warn!("cannot raise the own priority: {error:?}");
        }
        Kernel { boot, bundle }
    }

    fn try_start(
        &self,
        spec: &ComponentSpec,
        name: &str,
        startup: Startup,
        profile: Profile,
    ) -> Result<Domain, loader::StartError> {
        let entry = self
            .bundle
            .find(&spec.program)
            .ok_or(loader::StartError::Kernel(Error::NotFound))?;
        let options = loader::Options {
            limits: DomainOptions {
                memory_limit: spec.memory_limit,
                ..DomainOptions::default()
            },
            profile: Some((profile, Some(&self.boot.authority))),
            ..loader::Options::new(name)
        };
        loader::start(
            &self.boot.authority,
            &self.boot.bundle,
            entry.offset,
            entry.data,
            &options,
            startup,
        )
    }
}

fn profile(class: &str) -> Profile {
    match class {
        "deadline" => Profile {
            period_ns: DEADLINE_PERIOD_NS,
            budget_ns: DEADLINE_BUDGET_NS,
            ..thread::profile(Class::Deadline)
        },
        "audio" => Profile {
            period_ns: AUDIO_PERIOD_NS,
            budget_ns: AUDIO_BUDGET_NS,
            ..thread::profile(Class::Deadline)
        },
        "interactive" => thread::profile(Class::Interactive),
        "background" => thread::profile(Class::Background),
        _ => thread::NORMAL,
    }
}

impl Platform for Kernel {
    fn start(
        &self,
        spec: &ComponentSpec,
        name: &str,
        startup: Startup,
    ) -> Result<Box<dyn Process>, StartError> {
        match self.try_start(spec, name, startup, profile(&spec.class)) {
            Ok(domain) => Ok(Box::new(Component(domain))),
            Err(loader::StartError::Kernel(Error::NotFound)) => Err(StartError::Permanent(
                format!("the bundle has no {}", spec.program),
            )),
            Err(loader::StartError::Kernel(error)) => Err(error.into()),
            Err(error) => Err(StartError::Permanent(format!("{error}"))),
        }
    }

    fn resource(&self, grant: &GrantSpec) -> Result<Resource, StartError> {
        let boot = &self.boot;
        let shared = Rights::READ | Rights::MAP | Rights::INSPECT | Rights::TRANSFER;
        match grant.kind {
            GrantKind::Authority => Ok(Resource {
                capability: Some(boot.authority.restrict(grant.mask)?.into()),
                facts: Vec::new(),
            }),
            GrantKind::Framebuffer => {
                let memory = boot.framebuffer_memory.as_ref().ok_or_else(|| {
                    StartError::Permanent("the machine has no framebuffer".into())
                })?;
                let memory = memory.duplicate(shared | Rights::WRITE)?;
                let geometry = &boot.framebuffer;
                Ok(Resource {
                    capability: Some(memory.into()),
                    facts: Vec::from([
                        ("width", geometry.width.into()),
                        ("height", geometry.height.into()),
                        ("stride", geometry.stride.into()),
                        ("format", geometry.format.into()),
                    ]),
                })
            }
            GrantKind::Bundle => {
                let entry = self.bundle.find(&grant.provider).ok_or_else(|| {
                    StartError::Permanent(format!("the bundle has no {}", grant.provider))
                })?;
                let memory = bundle::entry_memory(&boot.bundle, &entry)?;
                let memory: Handle = memory.duplicate(shared | Rights::DUPLICATE)?.into();
                Ok(Resource {
                    capability: Some(memory),
                    facts: Vec::from([("size", entry.data.len() as u64)]),
                })
            }
            GrantKind::BootInfo => Ok(Resource {
                capability: None,
                facts: Vec::from([
                    ("acpi_rsdp", boot.acpi_rsdp),
                    ("pcie_base", boot.pcie_ecam_base),
                    ("pcie_first_bus", boot.pcie_first_bus.into()),
                    ("pcie_last_bus", boot.pcie_last_bus.into()),
                    ("generation", boot.generation.into()),
                ]),
            }),
            GrantKind::Service | GrantKind::Network | GrantKind::Device | GrantKind::Document => {
                Err(StartError::Permanent(format!(
                    "{} is not a resource of the machine",
                    grant.name
                )))
            }
        }
    }

    fn boot_arguments(&self) -> Vec<(&'static str, i64)> {
        // Only scripts set it: keys that repeat only when held this long.
        let floor = self.boot.option("key-repeat-floor");
        let floor = floor.and_then(|value| value.parse::<u32>().ok());
        floor
            .map(|ms| ("keys.repeat_floor", i64::from(ms)))
            .into_iter()
            .collect()
    }

    fn system(&self) -> Result<System, Error> {
        let stats = system::stats(&self.boot.authority)?;
        let processors = system::processors(&self.boot.authority)?;
        Ok(System {
            generation: self.boot.generation,
            uptime_ns: stats.uptime_ns,
            processors: stats.processors,
            cpu_busy_ns: processors.iter().map(|cpu| cpu.busy_ns).collect(),
            memory_total: stats.memory_total,
            memory_free: stats.memory_free,
            ..System::default()
        })
    }

    fn own_usage(&self) -> Usage {
        Domain::current().map_or(Usage::default(), |own| usage(&own))
    }

    fn read_log(&self, buffer: &mut [u8], offset: &mut u64) -> Result<usize, Error> {
        system::log_read(&self.boot.authority, buffer, offset)
    }

    fn power(&self, reboot: bool) -> Result<(), Error> {
        let action = if reboot {
            PowerAction::Reboot
        } else {
            PowerAction::Shutdown
        };
        system::power(&self.boot.authority, action)
    }
}

struct Component(Domain);

fn usage(domain: &Domain) -> Usage {
    domain.stats().map_or(Usage::default(), |stats| Usage {
        memory: stats.memory_bytes,
        cpu_ns: stats.cpu_ns,
    })
}

impl Process for Component {
    fn ended(&self) -> Ended<'_> {
        Box::pin(async {
            let _ = self.0.terminated().await;
            match self.0.stats() {
                Ok(stats) if stats.state == domain_state::EXITED => End::Exited(stats.exit_code),
                Ok(stats) if stats.state == domain_state::FAULTED => End::Faulted(stats.exit_code),
                _ => End::Killed,
            }
        })
    }

    fn is_running(&self) -> bool {
        self.0
            .stats()
            .is_ok_and(|stats| stats.state == domain_state::RUNNING)
    }

    fn kill(&self) {
        // Fails only if it has ended already.
        let _ = self.0.kill(-1);
    }

    fn usage(&self) -> Usage {
        usage(&self.0)
    }
}
