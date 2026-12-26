//! A piece through `playback` while all processors are busy and every second a
//! component ends, see `tests/system/player-load.steps` (a minute) and
//! `player-ten-minutes.steps`.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

use synordel_contracts::common::ObjectId;
use synordel_contracts::components::Components;
use synordel_contracts::media::Playback;
use synordel_contracts::media::playback::Status;
use synordel_rt::time::{Instant, sleep};
use synordel_rt::{Memory, Rights, Startup, info, thread};

use crate::{Outcome, check, text};

/// Threads that only compute, more than the machine has processors.
const BUSY: usize = 6;
/// Frames per second of the file, so that the decoder has to resample.
const RATE: u32 = 22_050;
/// Frames of one wave, about 440 Hz.
const WAVE: u64 = 50;
const AMPLITUDE: i64 = 8_192;
/// Ended one after the other. All but what carries the sound itself:
/// `playback`, `audio` and `hda`; the decoder every other time.
const VICTIMS: [&str; 24] = [
    "decoder-audio",
    "shell",
    "decoder-audio",
    "compositor",
    "decoder-audio",
    "storage",
    "decoder-audio",
    "settings",
    "decoder-audio",
    "actions",
    "decoder-audio",
    "intent",
    "decoder-audio",
    "network",
    "decoder-audio",
    "time",
    "decoder-audio",
    "exchange",
    "decoder-audio",
    "nvme",
    "decoder-audio",
    "xhci",
    "decoder-audio",
    "display-virtio",
];

/// A triangle of one loudness as a WAV file: a gap in it is a gap in what is
/// heard.
fn file(seconds: u32) -> Vec<u8> {
    let frames = seconds * RATE;
    let mut file = Vec::with_capacity(44 + frames as usize * 2);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + frames * 2).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    for word in [16, 0x0001_0001, RATE, RATE * 2, 0x0010_0002] {
        file.extend_from_slice(&word.to_le_bytes());
    }
    file.extend_from_slice(b"data");
    file.extend_from_slice(&(frames * 2).to_le_bytes());
    let wave = WAVE as i64;
    for n in 0..u64::from(frames) {
        // From near zero: a file that begins with a step rings when resampled.
        let at = ((n + WAVE / 4) % WAVE) as i64;
        let up = (4 * at - 2 * wave).abs() - wave;
        file.extend_from_slice(&((up * AMPLITUDE / wave) as i16).to_le_bytes());
    }
    file
}

pub async fn run(startup: &Startup) -> Outcome {
    let seconds = match startup.component() {
        "test-player-long" => 600,
        _ => 60,
    };
    let bytes = file(seconds);
    let data = Memory::create(bytes.len()).map_err(text)?;
    data.write(0, &bytes).map_err(text)?;
    let player = startup
        .connect::<Playback>("playback")
        .await
        .map_err(text)?;
    let components = startup.connect::<Components>("components").await;
    let components = components.map_err(text)?;
    let shared = data.duplicate(Rights(
        Rights::READ.0
            | Rights::MAP.0
            | Rights::TRANSFER.0
            | Rights::INSPECT.0
            | Rights::DUPLICATE.0,
    ));
    // The device may still be starting.
    sleep(Duration::from_secs(3)).await;
    let now = player
        .load(
            ObjectId::default(),
            "Prüfstück",
            shared.map_err(text)?,
            bytes.len() as u64,
            0,
            true,
        )
        .await
        .map_err(text)?;
    check!(
        now.status == Status::Playing,
        "not playing: {:?}",
        now.trouble
    );

    let stop = Arc::new(AtomicBool::new(false));
    let busy: Vec<_> = (0..BUSY)
        .map(|_| {
            let stop = stop.clone();
            thread::spawn("busy", move || {
                while !stop.load(Ordering::Relaxed) {
                    core::hint::spin_loop();
                }
            })
        })
        .collect();

    let start = Instant::now();
    let (mut round, mut ended, mut decoders) = (0, 0, 0);
    // A second of slack per minute, and the start.
    let limit = Duration::from_secs(u64::from(seconds + seconds / 60 + 30));
    let result = loop {
        sleep(Duration::from_secs(1)).await;
        let now = player.state().await.map_err(text)?;
        if now.status == Status::Ended {
            break Ok(());
        }
        if now.status != Status::Playing || start.elapsed() > limit {
            break Err(alloc::format!(
                "{:?} {:?} at {} of {}",
                now.status,
                now.trouble,
                now.position,
                now.frames
            ));
        }
        let victim = VICTIMS[round % VICTIMS.len()];
        round += 1;
        // One that is not running cannot end.
        if components.terminate(victim).await.is_ok() {
            ended += 1;
            decoders += u32::from(victim == "decoder-audio");
        }
    };
    stop.store(true, Ordering::Relaxed);
    for thread in busy {
        thread.map_err(text)?;
    }
    result?;
    // Most seconds ended something.
    check!(ended >= seconds / 2, "only {ended} components ended");
    check!(decoders >= seconds / 5, "only {decoders} decoders ended");
    info!("player: done, {ended} components ended, {decoders} of them decoders");
    // The stream ends with the connection to the player, not with this one.
    core::future::pending().await
}
