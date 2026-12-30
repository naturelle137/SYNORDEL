//! `synordel.media.Playback`: one piece, decoded ahead by `decoder-audio` and
//! written into a stream of the mixer. A decoder or mixer that ends is taken
//! up again where the sound is.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod deck;

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;

use synordel_contracts::audio::Audio;
use synordel_contracts::audio::audio::{self, Event};
use synordel_contracts::common::ObjectId;
use synordel_contracts::media::audio_decoder::{self, DecodeError, Info};
use synordel_contracts::media::playback::{self, Now, Status, Trouble};
use synordel_contracts::media::{AudioDecoder, Playback};
use synordel_contracts::{CallError, Connection, Contract, Subscribers};
use synordel_rt::exec::{Either, join3, select};
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::{Access, Memory, Rights, Startup, info, time, warn};

use deck::{Deck, FRAME};

/// Frames asked from the decoder at once, half a second.
const CHUNK: u32 = 24_000;
/// Frames written into the ring of the mixer ahead of what is heard.
const RING_AHEAD: u64 = 48_000;
/// Frames between two events while playing, a quarter of a second.
const STEP: u64 = 12_000;
/// Attempts to have a file opened or read; a decoder may be restarted.
const ATTEMPTS: u32 = 5;
/// Attempts, `RETRY` apart, to get a stream of a mixer that is starting.
const PATIENCE: u32 = 100;
const RETRY: Duration = Duration::from_millis(50);

const SHARED: Rights = Rights(
    Rights::READ.0 | Rights::MAP.0 | Rights::TRANSFER.0 | Rights::INSPECT.0 | Rights::DUPLICATE.0,
);

/// The file that is in the player.
struct Piece {
    object: ObjectId,
    name: String,
    title: String,
    artist: String,
    data: Memory,
    length: u64,
    /// What a new decoder needs to open the file without checking it again.
    index: Vec<u8>,
}

struct Player {
    startup: Startup,
    deck: RefCell<Deck>,
    piece: RefCell<Option<Rc<Piece>>>,
    /// The decoder that has this piece open.
    decoder: RefCell<Option<(Rc<Piece>, audio_decoder::Client)>>,
    watchers: Subscribers<playback::EventSender>,
    /// Something is to be decoded.
    fill: Notify,
    /// Something is to be played, or not any more.
    feed: Notify,
    /// One load after the other.
    loading: Mutex<()>,
}

/// Why a file is not open.
enum Refused {
    File(Trouble),
    /// The decoder is gone each time.
    Decoder,
}

fn trouble(error: DecodeError) -> Trouble {
    match error {
        DecodeError::Unsupported => Trouble::Unsupported,
        DecodeError::Damaged => Trouble::Damaged,
        DecodeError::TooLarge => Trouble::TooLarge,
        DecodeError::NotOpen => Trouble::Decoder,
    }
}

impl Player {
    fn now(&self) -> Now {
        let deck = self.deck.borrow();
        let mut now = Now {
            status: deck.status,
            trouble: deck.trouble,
            object: ObjectId::default(),
            name: String::new(),
            title: String::new(),
            artist: String::new(),
            position: deck.position,
            frames: deck.frames,
        };
        if let Some(piece) = &*self.piece.borrow() {
            now.object = piece.object;
            now.name = piece.name.clone();
            now.title = piece.title.clone();
            now.artist = piece.artist.clone();
        }
        now
    }

    fn announce(&self) {
        let now = self.now();
        self.watchers.emit(|watcher| watcher.changed(&now));
    }

    /// Changes the deck, and tells everybody and both tasks.
    fn change(&self, change: impl FnOnce(&mut Deck) -> bool) -> Now {
        let changed = change(&mut self.deck.borrow_mut());
        if changed {
            self.announce();
            self.fill.notify_one();
            self.feed.notify_one();
        }
        self.now()
    }

    /// A new decoder and the file for it.
    async fn connect(&self, data: &Memory) -> Result<(audio_decoder::Client, Memory), Refused> {
        let decoder = self.startup.connect::<AudioDecoder>("decoder").await;
        let Ok(decoder) = decoder else {
            return Err(Refused::Decoder);
        };
        let Ok(copy) = data.duplicate(SHARED) else {
            return Err(Refused::File(Trouble::TooLarge));
        };
        Ok((decoder, copy))
    }

    /// A decoder with the file open and checked as a whole, once for each
    /// load: damage must not show after the piece has replaced another one.
    async fn open(
        &self,
        data: &Memory,
        length: u64,
    ) -> Result<(audio_decoder::Client, Info, Vec<u8>), Refused> {
        for _ in 0..ATTEMPTS {
            let (decoder, copy) = self.connect(data).await?;
            let checked = async {
                let info = decoder.open(copy, length).await?;
                Ok((info, decoder.check().await?))
            };
            match checked.await {
                Ok((info, index)) => return Ok((decoder, info, index)),
                Err(CallError::Service(error)) => return Err(Refused::File(trouble(error))),
                Err(error) => warn!("the decoder is gone: {error}"),
            }
        }
        Err(Refused::Decoder)
    }

    async fn load(
        &self,
        object: ObjectId,
        name: String,
        data: Memory,
        length: u64,
        from: u64,
        play: bool,
    ) -> Now {
        let _one = self.loading.lock().await;
        let opened = self.open(&data, length).await;
        let mut piece = Piece {
            object,
            name,
            title: String::new(),
            artist: String::new(),
            data,
            length,
            index: Vec::new(),
        };
        match opened {
            Ok((decoder, info, index)) => {
                piece.index = index;
                piece.title = info.title;
                piece.artist = info.artist;
                let piece = Rc::new(piece);
                self.piece.replace(Some(piece.clone()));
                self.decoder.replace(Some((piece, decoder)));
                info!("playback: a piece of {} frames", info.frames);
                self.change(|deck| {
                    deck.insert(info.frames, from, play);
                    true
                })
            }
            Err(refused) => {
                // A file that ends the decoder every time is a broken one.
                let why = match refused {
                    Refused::File(why) => why,
                    Refused::Decoder => Trouble::Decoder,
                };
                info!("playback: a file cannot be played");
                // What is heard or waits stays; only the answer says why.
                if matches!(self.deck.borrow().status, Status::Playing | Status::Paused) {
                    return Now {
                        status: Status::Failed,
                        trouble: why,
                        object,
                        name: piece.name,
                        title: String::new(),
                        artist: String::new(),
                        position: 0,
                        frames: 0,
                    };
                }
                self.piece.replace(Some(Rc::new(piece)));
                self.decoder.replace(None);
                self.change(|deck| {
                    deck.frames = 0;
                    deck.position = 0;
                    deck.fail(why);
                    true
                })
            }
        }
    }

    /// The decoder of the piece, a new one if the last has ended.
    async fn decoder(&self, piece: &Rc<Piece>) -> Result<audio_decoder::Client, Refused> {
        if let Some((open, decoder)) = &*self.decoder.borrow()
            && Rc::ptr_eq(open, piece)
        {
            return Ok(decoder.clone());
        }
        for _ in 0..ATTEMPTS {
            let (decoder, copy) = self.connect(&piece.data).await?;
            match decoder.reopen(copy, piece.length, &piece.index).await {
                Ok(()) => {
                    info!("playback: the decoder is back");
                    self.decoder.replace(Some((piece.clone(), decoder.clone())));
                    return Ok(decoder);
                }
                Err(CallError::Service(error)) => return Err(Refused::File(trouble(error))),
                Err(error) => warn!("the decoder is gone: {error}"),
            }
        }
        Err(Refused::Decoder)
    }

    /// Keeps the deck filled.
    async fn decode(&self) {
        let mut failures = 0;
        loop {
            let piece = self.piece.borrow().clone();
            let (wanted, epoch) = {
                let deck = self.deck.borrow();
                (deck.wanted(), deck.epoch)
            };
            let (Some(piece), Some(from)) = (piece, wanted) else {
                self.fill.notified().await;
                continue;
            };
            let answer = match self.decoder(&piece).await {
                Ok(decoder) => decoder.read(from, CHUNK).await,
                Err(refused) => {
                    let why = match refused {
                        Refused::File(why) => why,
                        Refused::Decoder => Trouble::Decoder,
                    };
                    self.change(|deck| {
                        deck.fail(why);
                        true
                    });
                    continue;
                }
            };
            // Seek or another piece meanwhile.
            if self.deck.borrow().epoch != epoch || self.deck.borrow().wanted() != Some(from) {
                continue;
            }
            match answer {
                Ok(chunk) => {
                    let mut pcm = vec![0; chunk.frames.min(CHUNK) as usize * FRAME];
                    if chunk.pcm.read(0, &mut pcm).is_ok() {
                        failures = 0;
                        self.deck.borrow_mut().take(&pcm);
                        self.feed.notify_one();
                        continue;
                    }
                    failures += 1;
                }
                Err(CallError::Service(DecodeError::NotOpen)) => failures += 1,
                Err(CallError::Service(error)) => {
                    let why = trouble(error);
                    self.change(|deck| {
                        deck.fail(why);
                        true
                    });
                    continue;
                }
                Err(error) => {
                    warn!("the decoder is gone: {error}");
                    failures += 1;
                }
            }
            self.decoder.replace(None);
            if failures >= ATTEMPTS {
                failures = 0;
                self.change(|deck| {
                    deck.fail(Trouble::Decoder);
                    true
                });
            }
        }
    }

    /// A stream of the mixer, which may be starting.
    async fn stream(&self) -> Option<(audio::Client, audio::Stream)> {
        for _ in 0..PATIENCE {
            let mixer = self.startup.connect::<Audio>("audio").await.ok()?;
            match mixer.open_stream().await {
                Ok(stream) => return Some((mixer, stream)),
                Err(error) => warn!("no stream yet: {error}"),
            }
            time::sleep(RETRY).await;
        }
        None
    }

    /// Writes into the mixer while the deck plays. The stream ends with its
    /// connection, so a pause is heard at once.
    async fn play(&self) {
        loop {
            if self.deck.borrow().status != Status::Playing {
                self.feed.notified().await;
                continue;
            }
            let run = self.deck.borrow().run;
            let stream = self.stream().await;
            if self.deck.borrow().run != run {
                continue;
            }
            let ring = stream.as_ref().and_then(|(_, stream)| {
                let mapping = stream.samples.map(Access::ReadWrite).ok()?;
                let bytes = stream.frames as usize * FRAME;
                (stream.frames > 0 && mapping.len() >= bytes).then_some(mapping)
            });
            let (Some((mixer, stream)), Some(ring)) = (stream, ring) else {
                self.change(|deck| {
                    deck.fail(Trouble::NoDevice);
                    true
                });
                continue;
            };
            let size = u64::from(stream.frames);
            let mut events = mixer.events();
            let base = self.deck.borrow().position;
            let (mut written, mut told) = (0, base);
            while self.deck.borrow().run == run {
                let room = RING_AHEAD
                    .min(size)
                    .saturating_sub(base + written - self.deck.borrow().position);
                let samples = self.deck.borrow().samples(base + written, room);
                if !samples.is_empty() {
                    // The ring is a whole number of frames.
                    let at = (written % size) as usize * FRAME;
                    let first = samples.len().min(size as usize * FRAME - at);
                    let _ = ring.write_bytes(at, &samples[..first]);
                    let _ = ring.write_bytes(0, &samples[first..]);
                    written += (samples.len() / FRAME) as u64;
                    if mixer.write(written).await.is_err() {
                        break;
                    }
                    continue;
                }
                match select(events.next(), self.feed.notified()).await {
                    Either::First(None) => break,
                    Either::First(Some(Event::Consumed { frames })) => {
                        if self.deck.borrow().run != run {
                            break;
                        }
                        let (position, ended) = {
                            let mut deck = self.deck.borrow_mut();
                            deck.heard(base + frames.min(written));
                            (deck.position, deck.finish())
                        };
                        if ended || position >= told + STEP {
                            told = position;
                            self.announce();
                        }
                        self.fill.notify_one();
                    }
                    Either::Second(()) => {}
                }
                // The piece turned out to be shorter than it said.
                if self.deck.borrow_mut().finish() {
                    self.announce();
                }
            }
        }
    }
}

struct Client(Rc<Player>);

impl playback::Server for Client {
    async fn load(
        &self,
        _: &playback::Context,
        object: ObjectId,
        name: String,
        data: Memory,
        length: u64,
        from: u64,
        play: bool,
    ) -> Now {
        self.0.load(object, name, data, length, from, play).await
    }

    async fn resume(&self, _: &playback::Context) -> Now {
        self.0.change(Deck::resume)
    }

    async fn pause(&self, _: &playback::Context) -> Now {
        self.0.change(Deck::pause)
    }

    async fn seek(&self, _: &playback::Context, frame: u64) -> Now {
        self.0.change(|deck| deck.seek(frame))
    }

    async fn state(&self, _: &playback::Context) -> Now {
        self.0.now()
    }
}

pub async fn run(startup: Startup) {
    let player = Rc::new(Player {
        startup: startup.clone(),
        deck: RefCell::default(),
        piece: RefCell::default(),
        decoder: RefCell::default(),
        watchers: Subscribers::default(),
        fill: Notify::new(),
        feed: Notify::new(),
        loading: Mutex::new(()),
    });
    let clients = startup.serve_clients(|client| {
        let player = player.clone();
        async move {
            if client.contract != Playback::NAME {
                return Ok(());
            }
            let connection: Connection<Playback> = client.channel.into();
            let events = connection.events();
            player.watchers.add(events);
            playback::serve(connection, Client(player.clone())).await
        }
    });
    join3(clients, player.decode(), player.play()).await;
}
