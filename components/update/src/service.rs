//! `contracts/update.sidl`.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::exchange::Exchange;
use synordel_contracts::update::start::{self, ConfirmResult};
use synordel_contracts::update::update::{
    self, Package as Shown, Phase, Problem, State, Support, UpdateError,
};
use synordel_contracts::update::{Start, Update};
use synordel_contracts::{Connection, Subscribers};
use synordel_rt::sync::Mutex;
use synordel_rt::{Service, Startup, info, warn};
use synordel_update::{Error, Outcome, Package, Refusal, System, Version};

use crate::Machine;
use crate::disk::SystemDisk;
use crate::folder::{self, Unread};

/// A package of the folder as it was found.
#[derive(Clone)]
struct Found {
    file: String,
    size: u64,
    version: Option<Version>,
    notes_de: Vec<String>,
    notes_en: Vec<String>,
    problem: Problem,
}

struct Core {
    machine: Machine,
    exchange: Service<Exchange>,
    /// One at a time on the disk; `None` if there is no system disk.
    disk: Mutex<Option<SystemDisk>>,
    supported: Cell<bool>,
    found: RefCell<Vec<Found>>,
    folder: Cell<bool>,
    phase: Cell<Phase>,
    progress: Cell<u32>,
    /// Who listens, and the language of each.
    watchers: Subscribers<(update::EventSender, Rc<Cell<bool>>)>,
}

impl Core {
    fn support(&self) -> Support {
        match (self.supported.get(), self.machine.key) {
            (false, _) => Support::NoSystemDisk,
            (true, None) => Support::NoKey,
            (true, Some(_)) => Support::Ready,
        }
    }

    fn state(&self, english: bool) -> State {
        let found = self.found.borrow();
        let packages = found.iter().map(|found| Shown {
            file: found.file.clone(),
            version: found.version.map(|v| v.to_string()).unwrap_or_default(),
            notes: match english {
                true => found.notes_en.clone(),
                false => found.notes_de.clone(),
            },
            problem: found.problem,
        });
        State {
            support: self.support(),
            installed: self.machine.version.to_string(),
            phase: self.phase.get(),
            progress: self.progress.get(),
            packages: packages.collect(),
            folder: self.folder.get(),
        }
    }

    fn announce(&self) {
        self.watchers
            .emit(|(sender, english)| sender.changed(&self.state(english.get())));
    }

    /// Verifies a package and says whether it may be installed.
    fn examine(&self, file: &str, size: u64, data: Result<&[u8], Unread>) -> Found {
        let mut found = Found {
            file: file.into(),
            size,
            version: None,
            notes_de: Vec::new(),
            notes_en: Vec::new(),
            problem: Problem::Unreadable,
        };
        let (Ok(data), Some(key)) = (data, self.machine.key) else {
            return found;
        };
        match Package::open(data, &key) {
            Ok(package) => {
                let owned = |notes: &[&str]| notes.iter().map(|note| String::from(*note)).collect();
                found.version = Some(package.version);
                found.notes_de = owned(&package.notes_de);
                found.notes_en = owned(&package.notes_en);
                found.problem = match package.version > self.machine.version {
                    true => Problem::None,
                    false => Problem::Older,
                };
            }
            Err(refusal) => found.problem = problem(refusal),
        }
        found
    }

    async fn search(&self) {
        if self.phase.get() != Phase::Idle || self.support() != Support::Ready {
            return;
        }
        self.phase.set(Phase::Searching);
        self.announce();
        let files = folder::packages(&self.exchange).await;
        self.folder.set(!matches!(files, Err(Unread::NoFolder)));
        let mut found = Vec::new();
        for file in files.unwrap_or_default() {
            let data = folder::read(&self.exchange, &file.path, file.size).await;
            let data = data.as_deref().map_err(|unread| *unread);
            found.push(self.examine(&file.path, file.size, data));
        }
        // What can be installed first, the newest version on top.
        found.sort_by_key(|found| {
            let installable = found.problem == Problem::None;
            core::cmp::Reverse((installable, found.version))
        });
        self.found.replace(found);
        self.phase.set(Phase::Idle);
        self.announce();
    }

    async fn install(&self, file: &str) -> Result<(), UpdateError> {
        let (Support::Ready, Some(key)) = (self.support(), self.machine.key) else {
            return Err(UpdateError::Unsupported);
        };
        if self.phase.get() != Phase::Idle {
            return Err(UpdateError::Busy);
        }
        let size = self
            .found
            .borrow()
            .iter()
            .find(|found| found.file == file)
            .map(|found| found.size)
            .ok_or(UpdateError::Gone)?;
        self.phase.set(Phase::Installing);
        self.progress.set(0);
        self.announce();
        let result = self.write(file, size, key).await;
        self.phase.set(match result {
            Ok(()) => Phase::Installed,
            Err(_) => Phase::Idle,
        });
        self.announce();
        result
    }

    async fn write(&self, file: &str, size: u64, key: [u8; 32]) -> Result<(), UpdateError> {
        // Read and checked again: the folder belongs to the host.
        let data = folder::read(&self.exchange, file, size)
            .await
            .map_err(|unread| match unread {
                Unread::Gone | Unread::NoFolder => UpdateError::Gone,
                Unread::Unreadable => UpdateError::Refused,
            });
        let now = self.examine(file, size, data.as_deref().map_err(|_| Unread::Unreadable));
        let refused = now.problem != Problem::None;
        if let Some(known) = self.found.borrow_mut().iter_mut().find(|f| f.file == file) {
            *known = now;
        }
        let data = data?;
        if refused {
            return Err(UpdateError::Refused);
        }
        let package = Package::open(&data, &key).map_err(|_| UpdateError::Refused)?;

        let disk = self.disk.lock().await;
        let disk = disk.as_ref().ok_or(UpdateError::Unsupported)?;
        let mut system = System::open(disk).await.map_err(failed)?;
        info!("installing {} from {file}", package.version);
        let mut shown = 0;
        system
            .install(self.machine.generation, &package, &mut |percent| {
                if u32::from(percent) >= shown + 2 || percent == 100 {
                    shown = percent.into();
                    self.progress.set(shown);
                    self.announce();
                }
            })
            .await
            .map_err(|error| {
                warn!("{} is not installed: {error:?}", package.version);
                failed(error)
            })?;
        info!(
            "version {} installed as generation {}",
            package.version,
            system.next()
        );
        Ok(())
    }

    async fn confirm(&self) -> Outcome {
        let disk = self.disk.lock().await;
        let Some(disk) = disk.as_ref() else {
            return Outcome::Nothing;
        };
        let outcome = async {
            let mut system = System::open(disk).await?;
            system.confirm(self.machine.generation).await
        };
        match outcome.await {
            Ok(outcome) => {
                if outcome != Outcome::Nothing {
                    info!(
                        "start of generation {}: {outcome:?}",
                        self.machine.generation
                    );
                }
                outcome
            }
            Err(error) => {
                warn!("the start cannot be confirmed: {error:?}");
                Outcome::Nothing
            }
        }
    }
}

fn problem(refusal: Refusal) -> Problem {
    match refusal {
        Refusal::Damaged => Problem::Damaged,
        Refusal::Signature => Problem::Signature,
        Refusal::Older => Problem::Older,
    }
}

fn failed(error: Error) -> UpdateError {
    match error {
        Error::NoSystem => UpdateError::Unsupported,
        Error::Disk => UpdateError::Disk,
        Error::Full => UpdateError::NoRoom,
        Error::Unconfirmed => UpdateError::Unconfirmed,
    }
}

struct Updates {
    core: Rc<Core>,
    english: Rc<Cell<bool>>,
}

impl update::Server for Updates {
    async fn state(&self, _: &update::Context) -> State {
        self.core.state(self.english.get())
    }

    async fn search(&self, _: &update::Context) -> State {
        self.core.search().await;
        self.core.state(self.english.get())
    }

    async fn install(&self, _: &update::Context, file: String) -> Result<(), UpdateError> {
        self.core.install(&file).await
    }

    async fn set_locale(&self, _: &update::Context, locale: String) {
        self.english.set(locale.starts_with("en"));
    }
}

struct Starts(Rc<Core>);

impl start::Server for Starts {
    async fn confirm(&self, _: &start::Context) -> ConfirmResult {
        let outcome = match self.0.confirm().await {
            Outcome::Nothing => start::Outcome::Nothing,
            Outcome::Updated => start::Outcome::Updated,
            Outcome::Reverted => start::Outcome::Reverted,
        };
        ConfirmResult {
            outcome,
            version: self.0.machine.version.to_string(),
        }
    }
}

pub async fn serve(startup: Startup, machine: Machine) {
    let core = Rc::new(Core {
        machine,
        exchange: startup.service::<Exchange>("exchange"),
        disk: Mutex::new(None),
        supported: Cell::new(false),
        found: RefCell::default(),
        folder: Cell::new(true),
        phase: Cell::new(Phase::Idle),
        progress: Cell::new(0),
        watchers: Subscribers::default(),
    });
    // Clients wait until this component is ready.
    let disk = SystemDisk::find(&startup).await;
    if disk.is_none() {
        info!("no system disk that can be updated");
    }
    core.supported.set(disk.is_some());
    *core.disk.lock().await = disk;
    startup
        .serve_clients(|client| {
            let core = core.clone();
            async move {
                if client.contract == <Start as synordel_contracts::Contract>::NAME {
                    let connection: Connection<Start> = client.into_end::<Start>().into();
                    start::serve(connection, Starts(core)).await
                } else {
                    let connection: Connection<Update> = client.into_end::<Update>().into();
                    let english = Rc::new(Cell::new(false));
                    core.watchers.add((connection.events(), english.clone()));
                    update::serve(connection, Updates { core, english }).await
                }
            }
        })
        .await;
}
