//! All formats through [`Piece`], and files that are broken at random.

#[path = "../../../xtask/src/tone.rs"]
mod tone;

use synordel_decoder_audio::{Error, Frame, Piece, RATE};

fn piece(seconds: u32, rate: u32) -> tone::Piece<'static> {
    tone::Piece {
        title: "Abendlied",
        artist: "Zoë Müller",
        seconds,
        rate,
    }
}

fn all(seconds: u32, rate: u32) -> [(&'static str, Vec<u8>); 3] {
    let piece = piece(seconds, rate);
    [
        ("wav", tone::wav(&piece)),
        ("flac", tone::flac(&piece)),
        ("mp3", tone::mp3(&piece)),
    ]
}

fn read(piece: &mut Piece, from: u64, count: usize) -> Vec<Frame> {
    let mut out = Vec::new();
    piece.read(from, count, &mut out).expect("a sound file");
    out
}

fn whole(piece: &mut Piece) -> Vec<Frame> {
    let mut out = Vec::new();
    while (out.len() as u64) < piece.frames() {
        out.extend(read(piece, out.len() as u64, RATE as usize / 3));
    }
    out
}

fn peak(frames: &[Frame]) -> u16 {
    frames
        .iter()
        .map(|f| f[0].unsigned_abs())
        .max()
        .unwrap_or(0)
}

#[test]
fn every_format_says_what_it_is_and_has_its_length() {
    for (format, file) in all(3, 44_100) {
        let mut piece = Piece::open(file).unwrap_or_else(|e| panic!("{format}: {e:?}"));
        let tags = piece.tags();
        assert_eq!(
            (&*tags.title, &*tags.artist),
            ("Abendlied", "Zoë Müller"),
            "{format}"
        );
        let seconds = piece.frames() as f64 / f64::from(RATE);
        assert!((3.0..3.03).contains(&seconds), "{format}: {seconds}");
        let samples = whole(&mut piece);
        assert_eq!(samples.len() as u64, piece.frames(), "{format}");
        assert!(peak(&samples) > 2_000, "{format}: {}", peak(&samples));
        assert!(
            samples.iter().all(|f| f[0] == f[1]),
            "{format}: mono on both sides"
        );
    }
}

#[test]
fn reading_anywhere_gives_what_reading_through_gives() {
    for rate in [48_000, 44_100, 22_050, 96_000] {
        for (format, file) in all(2, rate) {
            let mut piece = Piece::open(file).expect("a sound file");
            let samples = whole(&mut piece);
            for from in [50_000, 7, 30_011, 29_000, 0, piece.frames() - 9u64] {
                let part = read(&mut piece, from, 1_000);
                let expected = &samples[from as usize..samples.len().min(from as usize + 1_000)];
                assert_eq!(part, expected, "{format} at {rate} from {from}");
            }
            let end = piece.frames();
            assert!(read(&mut piece, end, 10).is_empty(), "{format}");
        }
    }
}

#[test]
fn lossless_formats_keep_the_samples_and_resampling_keeps_the_tone() {
    let original = tone::samples(1, 48_000);
    let same = piece(1, 48_000);
    for file in [tone::wav(&same), tone::flac(&same)] {
        let samples = whole(&mut Piece::open(file).expect("a sound file"));
        assert!(samples.iter().map(|f| f[0]).eq(original.iter().copied()));
    }
    // The same tone at another rate is as loud and crosses zero as often.
    let crossings = |frames: &[Frame]| {
        frames
            .windows(2)
            .filter(|w| w[0][0] < 0 && w[1][0] >= 0)
            .count()
    };
    let mut slow = Piece::open(tone::wav(&piece(1, 22_050))).expect("a sound file");
    let slow = whole(&mut slow);
    assert!(
        (438..=452).contains(&crossings(&slow)),
        "{}",
        crossings(&slow)
    );
    assert!(peak(&slow).abs_diff(16_000) < 800, "{}", peak(&slow));
}

#[test]
fn the_waveform_follows_the_loudness() {
    for (format, file) in all(3, 44_100) {
        let mut piece = Piece::open(file).expect("a sound file");
        let peaks = piece.waveform(24).expect("a sound file");
        assert_eq!(peaks.len(), 24, "{format}");
        assert!(peaks.iter().all(|&p| p > 0), "{format}: {peaks:?}");
        if format != "mp3" {
            assert!(peaks[2] > 2 * peaks[7], "{format}: {peaks:?}");
        }
    }
}

#[test]
fn what_is_no_music_is_refused() {
    let refused = |file: &[u8]| Piece::open(file.to_vec()).err();
    assert_eq!(refused(b""), Some(Error::Damaged));
    assert_eq!(refused(b"x"), Some(Error::Damaged));
    assert_eq!(refused(b"RIFF\0\0\0\0WAVE"), Some(Error::Damaged));
    assert_eq!(refused(b"fLaC\x80\0\0\x22"), Some(Error::Damaged));
    assert_eq!(refused(b"OggS\0\x02"), Some(Error::Unsupported));
    assert_eq!(refused(&[0xff; 4096]), Some(Error::Damaged));
}

#[test]
fn a_lossless_file_that_is_cut_off_or_damaged_is_refused_at_once() {
    let file = tone::flac(&piece(3, 44_100));
    let refused = |file: Vec<u8>| {
        Piece::open(file)
            .and_then(|mut piece| piece.check())
            .err()
    };
    // Anywhere, also between two frames, where nothing but the length tells.
    let second = (1..file.len())
        .rev()
        .find(|&at| file[at..].starts_with(&[0xff, 0xf8]))
        .expect("a frame");
    for end in [file.len() / 10, file.len() / 2, second, file.len() - 1] {
        assert_eq!(refused(file[..end].to_vec()), Some(Error::Damaged), "{end}");
    }
    let mut broken = file.clone();
    broken[file.len() / 2] ^= 1;
    assert_eq!(refused(broken), Some(Error::Damaged));
    // What stands behind the last frame does not matter.
    let mut tagged = file;
    tagged.extend_from_slice(b"TAG");
    tagged.resize(tagged.len() + 125, 0);
    assert_eq!(refused(tagged), None);
}

#[test]
fn a_checked_file_is_opened_again_without_decoding_it() {
    // More frames than the index names.
    for (format, file) in all(110, 44_100) {
        let mut first = Piece::open(file.clone()).expect("a sound file");
        let index = first.check().expect("a sound file");
        assert!(index.len() <= 8 + 16 * 1024, "{format}: {}", index.len());
        let mut again = Piece::reopen(file, &index).expect("a checked file");
        assert_eq!(again.frames(), first.frames(), "{format}");
        let end = first.frames();
        for from in [end - 70_000, 5, 2_000_000, end - 9] {
            for at in (from..).step_by(10_000).take(8) {
                assert_eq!(
                    read(&mut again, at, 10_000),
                    read(&mut first, at, 10_000),
                    "{format} from {at}"
                );
            }
        }
    }
    // Damage in the middle of the file does not show: nothing there is read.
    let file = tone::flac(&piece(3, 44_100));
    let index = Piece::open(file.clone()).expect("sound").check();
    let index = index.expect("sound");
    let mut broken = file.clone();
    broken[file.len() / 2] ^= 1;
    let mut again = Piece::reopen(broken, &index).expect("only the headers are read");
    assert_eq!(read(&mut again, 0, 100).len(), 100);
    // An index that does not belong to a file is refused or ends in an error.
    for at in 0..index.len() {
        let mut wrong = index.clone();
        wrong[at] ^= 0x55;
        if let Ok(mut piece) = Piece::reopen(file.clone(), &wrong) {
            let from = piece.frames().saturating_sub(100).min(100_000);
            let _ = piece.read(from, 100, &mut Vec::new());
        }
    }
    for length in 0..index.len() {
        let _ = Piece::reopen(file.clone(), &index[..length]);
    }
}

#[test]
fn broken_files_never_panic() {
    let rounds: u64 = std::env::var("FUZZ_ROUNDS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(600);
    let files = all(1, 8_000);
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..rounds {
        let mut file = files[(round % 3) as usize].1.clone();
        for _ in 0..1 + random() % 8 {
            // Mostly in the headers, where the sizes are.
            let range = if random() % 2 == 0 { 160 } else { file.len() };
            let at = random() as usize % range.min(file.len());
            file[at] = random() as u8;
        }
        if random() % 4 == 0 {
            file.truncate(random() as usize % file.len());
        }
        let Ok(mut piece) = Piece::open(file) else {
            continue;
        };
        let frames = piece.frames();
        // A lying header can promise hours.
        if frames < 100 * u64::from(RATE) {
            let _ = piece.check();
        }
        let mut out = Vec::new();
        let _ = piece.read(random() % frames.max(1), 4_000, &mut out);
        let _ = piece.read(0, 4_000, &mut out);
        // A lying header can promise hours.
        if frames < 100 * u64::from(RATE) {
            let _ = piece.waveform(64);
        }
    }
}
