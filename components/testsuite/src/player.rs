//! A piece through `playback` while all processors are busy and every second a
//! component ends, see `tests/system/player-load.steps` (a minute),
//! `player-load-flac.steps` (the last minute of a long FLAC) and
//! `player-ten-minutes.steps`.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

use rusty_flac::Encoder;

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
/// The long FLAC: hi-res and nearly the largest file the decoder accepts, so that
/// checking it as a whole takes much longer than a decoder lives in that run.
const FLAC_RATE: u32 = 96_000;
const FLAC_SECONDS: u32 = 2400;
/// Frames of one FLAC frame, a whole number of waves.
const BLOCK: usize = 4000;
/// Frames of one wave at `FLAC_RATE`, 480 Hz.
const FLAC_WAVE: usize = 200;
/// Time between two ends of the decoder in the run with the long FLAC.
const FLAC_DECODER_LIFE: Duration = Duration::from_millis(500);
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

/// CRC of the FLAC format, most significant bit first.
fn crc(bytes: &[u8], width: u32, polynomial: u32) -> u32 {
    let mut table = [0; 256];
    for (byte, entry) in table.iter_mut().enumerate() {
        let mut value = (byte as u32) << (width - 8);
        for _ in 0..8 {
            let carry = value >> (width - 1) & 1;
            value = (value << 1) ^ (carry * polynomial);
        }
        *entry = value & ((1 << width) - 1);
    }
    bytes.iter().fold(0, |sum, &byte| {
        let index = (sum >> (width - 8)) as u8 ^ byte;
        ((sum << 8) & ((1 << width) - 1)) ^ table[usize::from(index)]
    })
}

/// The same triangle as [`file`], as 16 bit stereo FLAC. One frame is encoded
/// and repeated with its own number: encoding all of them takes too long.
fn flac(seconds: u32) -> Result<Vec<u8>, String> {
    let wave = FLAC_WAVE as i64;
    let samples: Vec<i32> = (0..BLOCK)
        .flat_map(|n| {
            let at = ((n + FLAC_WAVE / 4) % FLAC_WAVE) as i64;
            let up = (4 * at - 2 * wave).abs() - wave;
            [(up * AMPLITUDE / wave) as i32; 2]
        })
        .collect();
    let mut encoder = Encoder::new(FLAC_RATE, 2, 16).map_err(text)?;
    encoder.set_block_size(BLOCK as u32).map_err(text)?;
    encoder.push_interleaved(&samples).map_err(text)?;
    let (frames, mut info) = encoder.finish_frames();
    let [frame] = &frames[..] else {
        return Err(alloc::format!("{} frames", frames.len()));
    };
    let frame = &frame.data;
    // Four bytes, the number (one byte for the first frame), two bytes of
    // block size, the CRC of the header; the CRC of the frame at the end.
    check!(
        frame.len() > 10 && frame[4] == 0 && u32::from(frame[7]) == crc(&frame[..7], 8, 0x07),
        "unexpected frame header {:?}",
        frame.get(..8)
    );

    let count = seconds * FLAC_RATE / BLOCK as u32;
    info.total_samples = u64::from(count) * BLOCK as u64;
    info.md5 = [0; 16];
    let mut file = info.stream_header().to_vec();
    let mut own = Vec::with_capacity(frame.len() + 4);
    for number in 0..count {
        own.clear();
        own.extend_from_slice(&frame[..4]);
        // The number is written like a character of UTF-8.
        let mut utf8 = [0; 4];
        let character = char::from_u32(number).filter(|_| number < 0xd800);
        match character {
            Some(character) => own.extend_from_slice(character.encode_utf8(&mut utf8).as_bytes()),
            None => own.extend_from_slice(&[
                0xf0 | (number >> 18) as u8,
                0x80 | (number >> 12 & 0x3f) as u8,
                0x80 | (number >> 6 & 0x3f) as u8,
                0x80 | (number & 0x3f) as u8,
            ]),
        }
        own.extend_from_slice(&frame[5..7]);
        own.push(crc(&own, 8, 0x07) as u8);
        own.extend_from_slice(&frame[8..frame.len() - 2]);
        let sum = crc(&own, 16, 0x8005) as u16;
        own.extend_from_slice(&sum.to_be_bytes());
        file.extend_from_slice(&own);
    }
    Ok(file)
}

pub async fn run(startup: &Startup) -> Outcome {
    let long_flac = startup.component() == "test-player-flac";
    // Seconds that are played.
    let seconds = match startup.component() {
        "test-player-long" => 600,
        _ => 60,
    };
    // Of the long FLAC the last minute is played: every new decoder has to
    // find a place far into the piece.
    let (bytes, from) = match long_flac {
        true => (
            flac(FLAC_SECONDS)?,
            u64::from(FLAC_SECONDS - seconds) * 48_000,
        ),
        false => (file(seconds), 0),
    };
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
    let asked = Instant::now();
    let now = player
        .load(
            ObjectId::default(),
            "Prüfstück",
            shared.map_err(text)?,
            bytes.len() as u64,
            from,
            true,
        )
        .await
        .map_err(text)?;
    check!(
        now.status == Status::Playing,
        "not playing: {:?}",
        now.trouble
    );
    if long_flac {
        let took = asked.elapsed();
        info!(
            "player: {} bytes checked in {} ms",
            bytes.len(),
            took.as_millis()
        );
        // Else the run proves nothing about a decoder that ends.
        check!(
            took > FLAC_DECODER_LIFE * 3 / 2,
            "checked too fast: {took:?}"
        );
    }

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
    // With the long FLAC only the decoder ends, and more often.
    let (victims, pause): (&[&str], _) = match long_flac {
        true => (&["decoder-audio"], FLAC_DECODER_LIFE),
        false => (&VICTIMS, Duration::from_secs(1)),
    };
    // A second of slack per minute, and the start.
    let limit = Duration::from_secs(u64::from(seconds + seconds / 60 + 30));
    let result = loop {
        sleep(pause).await;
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
        let victim = victims[round % victims.len()];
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
