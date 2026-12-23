//! `synordel.system.Intent`: the user says what they want, the service
//! proposes plans of typed actions, and carries out the one that was chosen.
//!
//! The service has no rights over objects of its own beyond reading them for
//! the index: every plan runs through the action service with a mandate for
//! exactly its actions, and is taken back as a whole if a step fails. See
//! `README.md`, and `lib/intent` for the rules.
#![no_std]

extern crate alloc;

mod service;
mod world;

use alloc::rc::Rc;
use core::cell::Cell;
use core::time::Duration;

use synordel_action_kit::{DEFAULT_LOCALE, follow_locale};
use synordel_contracts::Contract;
use synordel_contracts::intent::{Intent, intent};
use synordel_i18n::Language;
use synordel_rt::{Startup, exec, time};

use service::{Client, Hub};
use world::World;

synordel_i18n::catalogue!(Texts, "i18n");

/// How long clients wait for the first look at the objects.
const PATIENCE: Duration = Duration::from_secs(1);

/// The component. Grants: `storage` (reads), `actions`, `settings`.
pub async fn run(startup: Startup) {
    let hub = Rc::new(Hub {
        world: World::new(Rc::new(startup.service("storage"))),
        actions: Rc::new(startup.service("actions")),
        locale: Cell::new(DEFAULT_LOCALE),
    });
    let settings = startup.service("settings");
    let shared = hub.clone();
    let _settings = exec::spawn(async move {
        follow_locale(&settings, |locale| shared.locale.set(locale)).await;
    })
    .cancel_on_drop();
    let shared = hub.clone();
    let _objects = exec::spawn(async move { shared.world.follow_store().await }).cancel_on_drop();
    let _catalogues = Language::ALL.map(|language| {
        let (shared, startup) = (hub.clone(), startup.clone());
        exec::spawn(async move { shared.world.follow_actions(&startup, language).await })
            .cancel_on_drop()
    });
    let _ = time::timeout(PATIENCE, hub.world.prepare()).await;
    startup
        .serve_clients(|client| {
            let hub = hub.clone();
            async move {
                match client.contract.as_str() {
                    Intent::NAME => {
                        intent::serve(client.into_end::<Intent>(), Client::new(hub)).await
                    }
                    _ => Ok(()),
                }
            }
        })
        .await;
}
