//! Plays a tone through the mixer, see `tests/system/sound-load.steps` and
//! `sound-mix.steps`.
//!
//! | Id | Tone |
//! |---|---|
//! | `test-tone` | a minute at a quarter of full scale, all processors busy |
//! | `test-tone-low`, `test-tone-high` | ten seconds at full scale; the first sets the volume to 100 |

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::audio::audio::{AudioError, Client, Event, Stream};
use synordel_contracts::audio::{Audio, AudioControl};
use synordel_rt::time::sleep;
use synordel_rt::{Access, Startup, info, thread};

use crate::{Outcome, check, text};

/// Threads that only compute, more than the machine has processors.
const BUSY: usize = 6;
/// Frames written at once.
const PART: u64 = 2_400;
/// Attempts to find the device, which may still be starting.
const PATIENCE: u32 = 300;

struct Tone {
    /// Frames of one wave.
    wave: u64,
    amplitude: i32,
    seconds: u64,
    load: bool,
}

pub async fn run(startup: &Startup) -> Outcome {
    let tone = match startup.component() {
        "test-tone" => Tone {
            wave: 96,
            amplitude: 8_192,
            seconds: 60,
            load: true,
        },
        "test-tone-low" => Tone {
            wave: 96,
            amplitude: 32_767,
            seconds: 10,
            load: false,
        },
        _ => Tone {
            wave: 64,
            amplitude: 32_767,
            seconds: 10,
            load: false,
        },
    };
    let audio = startup.connect::<Audio>("audio").await.map_err(text)?;
    if startup.component() == "test-tone-low" {
        // Full volume, so that the two tones together are far too loud.
        let loudness = startup.connect::<AudioControl>("loudness").await;
        loudness
            .map_err(text)?
            .set_volume(100)
            .await
            .map_err(text)?;
    }
    let stream = open(&audio).await?;
    let stop = Arc::new(AtomicBool::new(false));
    let busy: Vec<_> = (0..if tone.load { BUSY } else { 0 })
        .map(|_| {
            let stop = stop.clone();
            thread::spawn("busy", move || {
                while !stop.load(Ordering::Relaxed) {
                    core::hint::spin_loop();
                }
            })
        })
        .collect();
    let result = play(&audio, &stream, &tone).await;
    stop.store(true, Ordering::Relaxed);
    for thread in busy {
        thread.map_err(text)?;
    }
    result?;
    info!("tone: done");
    // The stream ends with the connection, so what is queued would be lost.
    core::future::pending().await
}

async fn open(audio: &Client) -> Outcome<Stream> {
    for _ in 0..PATIENCE {
        match audio.open_stream().await {
            Ok(stream) => return Ok(stream),
            Err(CallError::Service(AudioError::NoDevice)) => {
                sleep(Duration::from_millis(100)).await
            }
            Err(error) => return Err(text(error)),
        }
    }
    Err("there is no sound device".into())
}

/// A triangle, the simplest wave without steps.
fn sample(tone: &Tone, frame: u64) -> i16 {
    let at = (frame % tone.wave) as i32;
    let quarter = tone.wave as i32 / 4;
    let up = match at / quarter {
        0 => at,
        1 | 2 => 2 * quarter - at,
        _ => at - 4 * quarter,
    };
    (up * tone.amplitude / quarter) as i16
}

async fn play(audio: &Client, stream: &Stream, tone: &Tone) -> Outcome {
    let frames = u64::from(stream.frames);
    let ring = stream.samples.map(Access::ReadWrite).map_err(text)?;
    let end = tone.seconds * u64::from(stream.rate);
    let mut events = audio.events();
    let (mut written, mut consumed) = (0, 0);
    while consumed < end {
        let until = end.min(consumed + frames);
        if written < until && (until - written >= PART || until == end) {
            for frame in written..until {
                let [a, b] = sample(tone, frame).to_le_bytes();
                let at = (frame % frames) as usize * 4;
                ring.write_bytes(at, &[a, b, a, b]).map_err(text)?;
            }
            written = until;
            audio.write(written).await.map_err(text)?;
        }
        let Some(Event::Consumed { frames }) = events.next().await else {
            return Err("the mixer is gone".into());
        };
        check!(frames >= consumed && frames <= written, "consumed {frames}");
        consumed = frames;
    }
    Ok(())
}
