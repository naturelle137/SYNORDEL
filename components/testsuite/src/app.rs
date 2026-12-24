//! `test-app`: an application that behaves as its argument says.

use alloc::vec;
use alloc::vec::Vec;

use synordel_contracts::CallError;
use synordel_contracts::common::Value;
use synordel_contracts::example::{Counter, counter};
use synordel_contracts::storage::{DataObject, StoreError};
use synordel_rt::{Memory, Startup, error, warn};

use crate::{Outcome, check, text};

pub async fn run(startup: Startup) -> i32 {
    startup.ready();
    let mode = match startup.argument("mode") {
        Some(Value::Text(mode)) => mode.as_str(),
        _ => "",
    };
    let result = match mode {
        "document" => document(&startup).await,
        "no-document" => no_document(&startup).await,
        "count" => count(&startup).await,
        "hoard" => hoard(&startup).await,
        "wait" => {
            startup.terminating().await;
            Ok(())
        }
        _ => {
            fail(mode).await;
            Err("still there".into())
        }
    };
    match result {
        Ok(()) => 0,
        Err(reason) => {
            error!("{mode}: {reason}");
            1
        }
    }
}

/// The object that was chosen at launch, and no other one.
async fn document(startup: &Startup) -> Outcome {
    let document = startup
        .take_client::<DataObject>("document")
        .map_err(text)?;
    let info = document.info().await.map_err(text)?;
    check!(info.name == "Chosen", "{info:?}");
    let content = document.read(0, 100).await.map_err(text)?;
    check!(content == b"for test-app", "{content:?}");
    let version = document.commit(info.head, b"changed", "").await;
    let version = version.map_err(text)?;
    check!(version.author == "test-app", "{version:?}");
    let info = document.info().await.map_err(text)?;
    // As after a restart of the store.
    let again = startup
        .connect::<DataObject>("document")
        .await
        .map_err(text)?;
    check!(again.info().await == Ok(info));
    check!(startup.connect::<DataObject>("storage").await.is_err());
    // The same object without the right to change it.
    let read = startup.take_client::<DataObject>("document-read");
    let read = read.map_err(text)?;
    let info = read.info().await.map_err(text)?;
    let changed = read.commit(info.head, b"again", "").await;
    check!(changed == Err(CallError::Service(StoreError::Denied)));
    let renamed = read.rename("Other").await;
    check!(renamed == Err(CallError::Service(StoreError::Denied)));
    Ok(())
}

async fn no_document(startup: &Startup) -> Outcome {
    check!(startup.take_client::<DataObject>("document").is_err());
    check!(startup.connect::<DataObject>("document").await.is_err());
    Ok(())
}

/// Counts although the service is ended again and again.
async fn count(startup: &Startup) -> Outcome {
    let service = startup.service::<Counter>("counter");
    let mut failures = 0;
    for _ in 0..200 {
        let add = async |counter: counter::Client| counter.add(1).await;
        if service.call(add).await.is_err() {
            failures += 1;
        }
    }
    // Each repeats a call once; two ends in a row can still hit it.
    if failures > 0 {
        warn!("{failures} calls were lost");
    }
    check!(failures < 20, "{failures} calls were lost");
    Ok(())
}

/// Takes as much memory as it gets and keeps it.
async fn hoard(startup: &Startup) -> Outcome {
    let mut hoard = Vec::new();
    while let Ok(memory) = Memory::create_committed(256 * 1024) {
        check!(hoard.len() < 1000, "there is no limit");
        hoard.push(memory);
    }
    check!(hoard.len() > 10, "only {} blocks", hoard.len());
    startup.terminating().await;
    Ok(())
}

#[inline(never)]
fn recurse(depth: u64) -> u64 {
    let block = core::hint::black_box([depth; 64]);
    if depth == u64::MAX {
        return 0;
    }
    recurse(depth + 1) + block[(depth % 64) as usize]
}

async fn fail(mode: &str) {
    match mode {
        "panic" => panic!("on purpose"),
        "null" => {
            let nowhere = core::hint::black_box(core::ptr::null::<u8>());
            // SAFETY: none; the kernel has to stop this.
            let _ = unsafe { nowhere.read_volatile() };
        }
        "overflow-stack" => {
            core::hint::black_box(recurse(0));
        }
        "exhaust-memory" => {
            let mut blocks = Vec::new();
            loop {
                blocks.push(vec![1u8; 100_000]);
                core::hint::black_box(&blocks);
            }
        }
        "privileged" => {
            // SAFETY: none; the processor has to refuse this.
            unsafe { core::arch::asm!("cli") };
        }
        // Never gives the processor back by itself.
        "hang" => loop {
            core::hint::spin_loop();
        },
        _ => {}
    }
}
