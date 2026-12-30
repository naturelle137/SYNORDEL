//! The desktop shell: the bar and the rail, the object field of the current
//! context, the overview, the intent overlay, and reports.
//!
//! | Module | Content |
//! |---|---|
//! | `state` | what all parts show, and what they can open |
//! | `shell` | connections, actions, reports |
//! | `contexts`, `layout`, `arrange` | contexts and their objects in the store, places of tiles |
//! | `session` | windows: contexts, opening, coming back after a restart |
//! | `goal` | goals in the user's words |
//! | `preferences`, `health`, `services` | what the shell learns from the services |
//! | `sound` | volume, media keys, system sounds |
//! | `previews` | pictures in the tiles of images |
//! | `offers` | contexts as actions for everybody |
//! | `view` | the parts themselves, one interface for each layer |
//!
//! Behaviour: `README.md`, looks: `docs/design.md`.
#![no_std]

extern crate alloc;

mod arrange;
mod contexts;
mod goal;
mod health;
mod layout;
mod music;
mod offers;
mod preferences;
mod previews;
mod services;
mod session;
mod shell;
mod sound;
mod state;
mod texts;
mod view;

use alloc::boxed::Box;
use alloc::rc::Rc;
use core::pin::Pin;
use core::time::Duration;

use synordel_appkit::contracts::compositor::shell_control::{Edge, Layer};
use synordel_appkit::ui::App;
use synordel_appkit::{Failure, Kit, LayerHandle, LayerOptions, run_layer};
use synordel_rt::exec::{Either, TaskSet, join, select, spawn};
use synordel_rt::time::{Instant, timeout};
use synordel_rt::{Startup, info, warn};

use shell::Shell;
use view::{BAR, Bar, NOTICE, Notices, Plane, RAIL, Rail, Stage, VOLUME, Volume};

/// The desktop appears without objects if the store does not answer.
const PATIENCE: Duration = Duration::from_millis(2500);

type Part<'a> = Pin<Box<dyn Future<Output = Result<(), Failure>> + 'a>>;

/// The component. Grants: `shell`, `storage`, `components`, `settings`,
/// `actions`, `consent`, `intent`, `audio`, `loudness`, `network`, `time`, and
/// the fonts.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let kit = Kit::new(startup.clone())?;
    let shell = Shell::new(&kit);

    // What the first picture needs: how it looks, and what lies on it.
    shell.prepare_preferences().await;
    match timeout(PATIENCE, shell.prepare_contexts()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!("the desktop starts without contexts: {error}"),
        Err(_) => warn!("the desktop starts without contexts: the store does not answer"),
    }

    let layer = |layer, edge, size, visible| {
        let options = LayerOptions {
            layer,
            edge,
            size,
            visible,
        };
        LayerHandle::new(&shell.links.desktop, options)
    };
    let bar = layer(Layer::Panel, Edge::Top, (0, BAR as u32), true);
    let rail = layer(Layer::Panel, Edge::Left, (RAIL as u32, 0), true).after(&bar);
    let plane = layer(Layer::Background, Edge::Fill, (0, 0), true).after(&rail);
    let notices = layer(Layer::Notice, Edge::Bottom, (NOTICE as u32, 44), false).after(&plane);
    let stage = layer(Layer::Overlay, Edge::Fill, (0, 0), false).after(&plane);
    let volume = layer(Layer::Display, Edge::Center, VOLUME, false).after(&plane);

    // The appearance is set before anything is drawn.
    let windows = spawn(shell.clone().follow_windows());
    let tasks = [
        windows,
        spawn(shell.clone().follow_preferences()),
        spawn(shell.clone().follow_store()),
        spawn(shell.clone().follow_loudness()),
        spawn(shell.clone().follow_music()),
        spawn(shell.clone().follow_components()),
        spawn(shell.clone().follow_network()),
        spawn(shell.clone().follow_time()),
        spawn(shell.clone().follow_actions()),
        spawn(shell.clone().follow_requests()),
        spawn(shell.clone().run_writer()),
        spawn(shell.clone().run_saver()),
    ]
    .map(|task| task.cancel_on_drop());
    offers::offer(&kit, &shell);

    // Each in memory of its own: together they are larger than the stack.
    let mut parts = TaskSet::new();
    parts.push(part(&kit, &bar, Bar::new(shell.clone())));
    parts.push(part(&kit, &rail, Rail::new(shell.clone())));
    parts.push(part(&kit, &plane, Plane::new(shell.clone())));
    parts.push(part(&kit, &stage, Stage::new(shell.clone(), stage.clone())));
    let view = Notices::new(shell.clone(), notices.clone());
    parts.push(part(&kit, &notices, view));
    let view = Volume::new(shell.clone(), volume.clone());
    parts.push(part(&kit, &volume, view));
    let beside: Pin<Box<dyn Future<Output = _>>> = Box::pin(join(
        shell.run_hints(&kit, &bar, &rail),
        announce(&shell, [&plane, &bar, &rail]),
    ));
    let desktop = select(parts.next(), beside);
    let result = match select(startup.terminating(), desktop).await {
        // None ends by itself, unless the compositor is gone for good.
        Either::Second(Either::First(Some(result))) => result,
        // The order of the end is that of the component manager.
        _ => Ok(()),
    };
    shell.offer.replace(None);
    drop(tasks);
    result
}

fn part<'a, A: App>(kit: &'a Kit, layer: &'a LayerHandle, view: A) -> Part<'a> {
    let run = async move { run_layer(kit, layer, view).await.map(drop) };
    Box::pin(run)
}

/// Says when the desktop is complete, and then opens what was open before.
async fn announce(shell: &Rc<Shell>, parts: [&LayerHandle; 3]) {
    for part in parts {
        part.shown().await;
    }
    info!(
        "synordel: desktop ready after {} ms",
        Instant::now().0 / 1_000_000
    );
    shell.spawn(|shell| shell.confirm_start());
    shell.begin_session().await;
    shell.greet();
    core::future::pending::<()>().await;
}
