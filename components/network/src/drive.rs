//! The one task that moves frames: it finds the adapter, switches it as the
//! setting says, and runs the stack.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::convert::Infallible;

use smoltcp::time::Instant as StackTime;
use synordel_contracts::CallError;
use synordel_contracts::common::Value;
use synordel_contracts::network::Nic;
use synordel_contracts::network::nic::{self, NicError};
use synordel_rt::exec::{Either3, select3};
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Startup, random, warn};

use crate::blocked;
use crate::core::{Adapter, Core};
use crate::stack::Stack;

/// Setting that switches the network.
const ENABLED: &str = "network.enabled";
/// Pause before the next look for an adapter.
const SEARCH: Duration = Duration::from_secs(5);
/// Longest sleep without anything due.
const IDLE: Duration = Duration::from_secs(3600);

fn now() -> StackTime {
    StackTime::from_micros((Instant::now().0 / 1000) as i64)
}

/// Follows the settings, also across restarts of their service. Who is blocked
/// is read before the switch: nothing moves before both are known.
pub async fn follow_setting(core: &Rc<Core>) -> Infallible {
    loop {
        if let Ok(client) = core.settings.available().await {
            let mut events = client.events();
            if blocked::load(core, &client).await {
                match client.get(ENABLED).await {
                    Ok(value) => apply(core, &value),
                    Err(error) => warn!("cannot read {ENABLED}: {error}"),
                }
                while let Some(event) = events.next().await {
                    let synordel_contracts::settings::settings::Event::Changed { key, value } =
                        event;
                    if key == ENABLED {
                        apply(core, &value);
                    } else if key == blocked::KEY {
                        blocked::load(core, &client).await;
                    }
                }
            }
        }
        sleep(Duration::from_millis(200)).await;
    }
}

fn apply(core: &Core, value: &Value) {
    if let Value::Bool(on) = value {
        core.enabled.set(Some(*on));
        core.report();
        core.wake.notify_one();
    }
}

/// Uses whatever adapter there is, one after the other.
pub async fn adapters(core: &Rc<Core>, startup: &Startup) -> Infallible {
    loop {
        let instances = startup.instances("adapter").await.unwrap_or_default();
        let mut usable = false;
        for instance in instances {
            let Ok(adapter) = startup.connect_instance::<Nic>("adapter", instance).await else {
                usable = true;
                continue;
            };
            match adapter.info().await {
                Ok(info) => {
                    usable = true;
                    session(core, &adapter, info.mac, info.mtu as usize, info.link).await;
                    core.drop_stack();
                    core.adapter.set(Adapter::Down);
                    core.report();
                    break;
                }
                Err(CallError::Service(NicError::Unsupported)) => {}
                Err(_) => usable = true,
            }
        }
        if !usable {
            core.adapter.set(Adapter::Missing);
            core.report();
        }
        sleep(if usable {
            Duration::from_millis(100)
        } else {
            SEARCH
        })
        .await;
    }
}

/// Runs the stack over `adapter` until the driver is gone.
async fn session(core: &Rc<Core>, adapter: &nic::Client, mac: [u8; 6], mtu: usize, link: bool) {
    let mut events = adapter.events();
    let mut link = link;
    let mut on = false;
    loop {
        core.adapter
            .set(if link { Adapter::Up } else { Adapter::Down });
        let wanted = core.enabled.get() == Some(true);
        // Without a link or with the switch off there is no stack, so nothing
        // could be sent even by mistake.
        if !wanted || !link {
            core.drop_stack();
        }
        if wanted != on {
            if adapter.set_enabled(wanted).await.is_err() {
                return;
            }
            on = wanted;
            // The link of a sleeping adapter may be another one by now.
            match adapter.info().await {
                Ok(info) => link = info.link,
                Err(_) => return,
            }
            continue;
        }
        if wanted && link && !core.has_stack() {
            core.start_stack(Stack::new(mac, mtu, random::u64(), now()));
        }
        let (changed, frames, delay) = core
            .with_stack(|stack| {
                let changed = stack.poll(now());
                let frames: Vec<Vec<u8>> = stack.outgoing().collect();
                let delay = stack.delay(now());
                (changed, frames, delay)
            })
            .unwrap_or_default();
        // After the poll: a reset is queued before its socket is removed.
        let closing = core.sweep();
        core.report();
        if changed {
            core.progress.notify_all();
        }
        for frame in &frames {
            // A full queue or a lost link is the network's business.
            match adapter.send(frame).await {
                Ok(()) | Err(CallError::Service(_)) => {}
                Err(_) => return,
            }
        }
        let delay = delay.map_or(IDLE, |d| Duration::from_micros(d.total_micros()));
        let delay = closing.map_or(delay, |closing| delay.min(closing));
        // Sending made room, so there may be more at once.
        let delay = if frames.is_empty() {
            delay
        } else {
            Duration::ZERO
        };
        match select3(events.next(), core.wake.notified(), sleep(delay)).await {
            Either3::First(Some(nic::Event::Received { frame })) => {
                core.with_stack(|stack| stack.arrived(frame));
            }
            Either3::First(Some(nic::Event::Link { up })) => link = up,
            Either3::First(None) => return,
            Either3::Second(()) | Either3::Third(()) => {}
        }
    }
}
