//! Breaks every rule a component could break, and says how it went. The
//! compositor has to go on as if nothing had happened.

use alloc::vec::Vec;

use synordel_contracts::common::{Rect, Size};
use synordel_contracts::compositor::Compositor;
use synordel_contracts::compositor::compositor::Options;
use synordel_contracts::compositor::surface::SurfaceError;
use synordel_contracts::{CallError, Contract};
use synordel_rt::time::{Duration, sleep, timeout};
use synordel_rt::{Access, Channel, Memory, Rights, Startup, exec, info};

use crate::{Outcome, text};

const SIZE: Size = Size {
    width: 360,
    height: 200,
};
const EVERYTHING: Rect = Rect {
    x: i32::MIN,
    y: -5,
    width: u32::MAX,
    height: u32::MAX,
};

fn expect<T>(result: Result<T, CallError<SurfaceError>>, what: &str) -> Outcome {
    match result {
        Err(CallError::Service(_)) => Ok(()),
        Err(error) => Err(alloc::format!("{what}: {error:?}")),
        Ok(_) => Err(alloc::format!("{what} was accepted")),
    }
}

pub async fn run(startup: &Startup) -> Outcome {
    let compositor = startup
        .connect::<Compositor>("compositor")
        .await
        .map_err(text)?;
    // Its window lies above the others then.
    sleep(Duration::from_millis(500)).await;
    let options = Options {
        title: "Störer\n\u{7}mit einem sehr langen Titel, der nirgends hineinpasst".into(),
        size: SIZE,
        icon: "gibt-es-nicht".into(),
        ..Options::default()
    };
    let surface = compositor.create_surface(&options).await.map_err(text)?;
    let surface = surface.into_client();
    let size = surface.state().await.map_err(text)?.size;
    let (width, height, stride) = (size.width, size.height, size.width * 4);
    let bytes = (stride * height) as usize;

    // Buffers that are smaller than they claim, or claim nonsense
    for (memory, width, height, stride) in [
        (4096, width, height, stride),
        (bytes, width, height * 2, stride),
        (bytes, width, height, stride - 4),
        (bytes, width, height, stride + 1),
        (bytes, 0, 0, 0),
        (bytes, u32::MAX, u32::MAX, u32::MAX),
        (bytes, 100_000, 1, 400_000),
    ] {
        let memory = Memory::create(memory).map_err(text)?;
        let result = surface.attach_buffer(memory, width, height, stride).await;
        expect(result, "a wrong buffer")?;
    }
    expect(surface.commit(7, &[]).await, "an unknown buffer")?;
    expect(surface.detach_buffer(7).await, "an unknown buffer")?;

    // Memory it takes back while the compositor uses it
    let memory = Memory::create(bytes).map_err(text)?;
    let mut mapping = memory.map(Access::ReadWrite).map_err(text)?;
    mapping.as_mut_slice().fill(0x40);
    let (lent, lease) = memory.lease(Rights::ALL).map_err(text)?;
    let buffer = surface
        .attach_buffer(lent, width, height, stride)
        .await
        .map_err(text)?;
    surface.commit(buffer, &[EVERYTHING]).await.map_err(text)?;
    lease.revoke().map_err(text)?;
    let revoked = surface.commit(buffer, &[EVERYTHING]).await;
    expect(revoked, "memory that was taken back")?;

    // More pictures than the display can show, without waiting, with more
    // damage than a picture has pixels
    let buffer = surface
        .attach_buffer(memory, width, height, stride)
        .await
        .map_err(text)?;
    let damage: Vec<Rect> = (0..2000)
        .map(|index| Rect {
            x: index % width as i32,
            y: index % height as i32,
            width: 3,
            height: 3,
        })
        .collect();
    let flood = (0..50).map(|_| surface.commit(buffer, &damage));
    for result in exec::join_all(flood).await {
        result.map_err(text)?;
    }

    // A second connection that sends garbage
    let other = startup
        .connect::<Compositor>("compositor")
        .await
        .map_err(text)?;
    if let Ok(channel) = other.try_into_channel() {
        garbage(&channel)?;
        let ended = timeout(Duration::from_secs(5), channel.receive()).await;
        if !matches!(ended, Ok(Err(_))) {
            return Err("garbage did not end the connection".into());
        }
    }

    // More windows than anybody needs, all at once
    let mut windows = Vec::new();
    let refused = loop {
        match compositor.create_surface(&options).await {
            Ok(window) => windows.push(window),
            Err(CallError::Service(error)) => break error,
            Err(error) => return Err(text(error)),
        }
    };
    info!("demo: refused after {} windows: {refused:?}", windows.len());
    drop(windows);

    info!("demo: bad window is done and does not answer any more");
    // From here on it ignores everything, also the wish to close it.
    loop {
        sleep(Duration::from_secs(3600)).await;
        let _ = Compositor::NAME;
    }
}

fn garbage(channel: &Channel) -> Outcome {
    for length in [1usize, 15, 16, 17, 400] {
        let bytes: Vec<u8> = (0..length).map(|index| (index * 37 + 11) as u8).collect();
        match channel.write(&bytes, &mut Vec::new()) {
            Ok(()) => {}
            // It has ended after the first one.
            Err(_) => return Ok(()),
        }
    }
    Ok(())
}
