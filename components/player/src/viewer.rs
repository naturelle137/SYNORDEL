//! The window around one piece. The sound belongs to `playback`: it goes on
//! when this window is closed.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_appkit::contracts::content::fetch;
use synordel_appkit::contracts::media::audio_decoder::DecodeError;
use synordel_appkit::contracts::media::playback::{self, Now, Status, Trouble};
use synordel_appkit::contracts::media::{AudioDecoder, Playback};
use synordel_appkit::contracts::storage::{DataObject, ObjectInfo, StoreError, data_object};
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, Kit, Link, WindowHandle, glyph};
use synordel_idl::CallError;
use synordel_rt::{Memory, Rights, info};

use crate::texts::Texts;
use crate::wave::{JUMP, Wave, frame_at};

/// Frames per second of everything that is played.
const RATE: u64 = 48_000;
const COLUMNS: u32 = 1_000;
/// Largest file that is read.
const LARGEST: u64 = 128 << 20;
const SHARED: Rights = Rights(
    Rights::READ.0 | Rights::MAP.0 | Rights::TRANSFER.0 | Rights::INSPECT.0 | Rights::DUPLICATE.0,
);

/// What the decoder has said about the file.
pub struct Loaded {
    data: Memory,
    length: u64,
    title: String,
    artist: String,
    frames: u64,
    peaks: Rc<Vec<u8>>,
}

#[derive(Clone)]
pub enum Message {
    Connections,
    Seen(ObjectInfo),
    Gone,
    Read(Rc<Result<Loaded, Trouble>>),
    Played(Rc<Now>),
    Toggle,
    Seek(u64),
    TryAgain,
}

enum Phase {
    /// Started without an object.
    Empty,
    Reading,
    Shown(Rc<Loaded>),
    Failed(Trouble),
}

pub struct Viewer {
    connections: Connections,
    window: WindowHandle,
    link: Option<Link<DataObject>>,
    decoder: Link<AudioDecoder>,
    playback: Link<Playback>,
    phase: Phase,
    info: ObjectInfo,
    /// What the player plays, this piece or another one.
    now: Option<Rc<Now>>,
    /// Where this piece is to begin while it is not in the player.
    cursor: u64,
    gone: bool,
}

/// `3:07`, or `1:02:45`.
pub fn clock(frames: u64) -> String {
    let seconds = frames / RATE;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

fn trouble(error: CallError<DecodeError>) -> Trouble {
    match error {
        CallError::Service(DecodeError::Unsupported) => Trouble::Unsupported,
        CallError::Service(DecodeError::TooLarge) => Trouble::TooLarge,
        CallError::Service(DecodeError::Damaged) => Trouble::Damaged,
        _ => Trouble::Decoder,
    }
}

/// Reads the object and asks the decoder about it; a decoder that ends is
/// asked once more.
async fn read(decoder: Link<AudioDecoder>, object: data_object::Client) -> Result<Loaded, Trouble> {
    let (memory, length) = fetch(&object, None, LARGEST)
        .await
        .map_err(|_| Trouble::Damaged)?;
    let Some(data) = memory else {
        return Err(Trouble::TooLarge);
    };
    let mut result = Err(Trouble::Decoder);
    for _ in 0..3 {
        // A connection is about one piece.
        let Some(decoder) = decoder.separate().await else {
            break;
        };
        let copy = data.duplicate(SHARED).map_err(|_| Trouble::TooLarge)?;
        let ask = async {
            let info = decoder.open(copy, length).await?;
            Ok((info, decoder.waveform(COLUMNS).await?))
        };
        match ask.await {
            Ok((info, peaks)) => {
                return Ok(Loaded {
                    data,
                    length,
                    title: info.title,
                    artist: info.artist,
                    frames: info.frames,
                    peaks: Rc::new(peaks),
                });
            }
            Err(error @ CallError::Service(_)) => return Err(trouble(error)),
            Err(error) => result = Err(trouble(error)),
        }
    }
    result
}

impl Viewer {
    pub fn new(kit: &Kit) -> Viewer {
        let link = kit.document();
        Viewer {
            connections: kit.connections().clone(),
            window: kit.window().clone(),
            phase: match link {
                Some(_) => Phase::Reading,
                None => Phase::Empty,
            },
            link,
            decoder: kit.link("decoder"),
            playback: kit.link("playback"),
            info: ObjectInfo::default(),
            now: None,
            cursor: 0,
            gone: false,
        }
    }

    fn follow(&self) -> Task<Message> {
        let Some(link) = &self.link else {
            return Task::none();
        };
        link.follow(|object: data_object::Client, sender| async move {
            let mut events = object.events();
            loop {
                match object.info().await {
                    Ok(info) => sender.send(Message::Seen(info)),
                    Err(CallError::Service(StoreError::NotFound)) => sender.send(Message::Gone),
                    Err(_) => return,
                }
                if events.next().await.is_none() {
                    return;
                }
            }
        })
    }

    fn listen(&self) -> Task<Message> {
        self.playback
            .follow(|player: playback::Client, sender| async move {
                let mut events = player.events();
                if let Ok(now) = player.state().await {
                    sender.send(Message::Played(Rc::new(now)));
                }
                while let Some(playback::Event::Changed { now }) = events.next().await {
                    sender.send(Message::Played(Rc::new(now)));
                }
            })
    }

    fn load(&self) -> Task<Message> {
        let Some(link) = self.link.clone() else {
            return Task::none();
        };
        let decoder = self.decoder.clone();
        let work = async move {
            let object = link.client().await.ok_or(Trouble::Damaged)?;
            read(decoder, object).await
        };
        Task::perform(work, |result| Message::Read(Rc::new(result))).keyed("read")
    }

    /// What the player says about this piece, if it is the one in it.
    fn own(&self) -> Option<&Now> {
        self.now
            .as_deref()
            .filter(|now| now.status != Status::Empty && now.object == self.info.id)
    }

    fn position(&self) -> u64 {
        self.own().map_or(self.cursor, |now| now.position)
    }

    fn is_playing(&self) -> bool {
        self.own().is_some_and(|now| now.status == Status::Playing)
    }

    /// A request to the player; its answer counts at once.
    fn tell<F>(&self, request: impl Fn(playback::Client) -> F + 'static) -> Task<Message>
    where
        F: Future<Output = Result<Now, CallError>> + 'static,
    {
        let player = self.playback.clone();
        let work = async move { player.call(request).await.ok() };
        Task::perform(work, |now| match now {
            Some(now) => Message::Played(Rc::new(now)),
            None => Message::Connections,
        })
    }

    fn toggle(&self) -> Task<Message> {
        let Phase::Shown(loaded) = &self.phase else {
            return Task::none();
        };
        let broken = |now: &Now| now.status == Status::Failed && now.trouble != Trouble::NoDevice;
        match self.own() {
            Some(now) if now.status == Status::Playing => {
                self.tell(|player| async move { player.pause().await })
            }
            Some(now) if !broken(now) => self.tell(|player| async move { player.resume().await }),
            _ => {
                let player = self.playback.clone();
                let (loaded, object, from) = (loaded.clone(), self.info.id, self.cursor);
                let name = self.info.name.clone();
                let work = async move {
                    let data = loaded.data.duplicate(SHARED).ok()?;
                    let player = player.client().await?;
                    let now = player
                        .load(object, &name, data, loaded.length, from, true)
                        .await;
                    now.ok()
                };
                Task::perform(work, |now| match now {
                    Some(now) => Message::Played(Rc::new(now)),
                    None => Message::Connections,
                })
            }
        }
    }

    fn seek(&mut self, frame: u64) -> Task<Message> {
        let Phase::Shown(loaded) = &self.phase else {
            return Task::none();
        };
        let frame = frame.min(loaded.frames.saturating_sub(1));
        self.cursor = frame;
        match self.own() {
            Some(_) => self.tell(move |player| async move { player.seek(frame).await }),
            None => Task::none(),
        }
    }

    fn sentence(t: &Texts, trouble: Trouble) -> &'static str {
        match trouble {
            Trouble::Unsupported => t.failed_format(),
            Trouble::TooLarge => t.failed_large(),
            Trouble::NoDevice => t.failed_device(),
            Trouble::Decoder => t.failed_decoder(),
            Trouble::Damaged | Trouble::Nothing => t.failed_damaged(),
        }
    }

    fn piece(&self, cx: &Cx, loaded: &Rc<Loaded>) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let title = match loaded.title.as_str() {
            "" => self.info.name.clone(),
            title => title.to_string(),
        };
        let (position, frames) = (self.position().min(loaded.frames), loaded.frames);
        let playing = self.is_playing();
        let wave = Wave {
            peaks: loaded.peaks.clone(),
            position,
            frames,
        };
        let wave = custom(move |cx| wave.paint(cx))
            .label(format!(
                "{}: {} / {}",
                t.waveform(),
                clock(position),
                clock(frames)
            ))
            .on_pointer(move |pointer, size| {
                let pressed = matches!(pointer.action, PointerAction::Down(PointerButton::Left, _));
                pressed.then(|| Message::Seek(frame_at(pointer.x, size.w, frames)))
            })
            .on_key(move |key| {
                if !key.down || key.modifiers.control || key.modifiers.alt {
                    return None;
                }
                let jump = JUMP * RATE;
                Some(match key.key() {
                    Key::Space | Key::Enter => Message::Toggle,
                    Key::Left => Message::Seek(position.saturating_sub(jump)),
                    Key::Right => Message::Seek(position + jump),
                    Key::Home => Message::Seek(0),
                    Key::End => Message::Seek(frames),
                    _ => return None,
                })
            });
        let (icon_name, label) = match playing {
            true => ("pause", t.pause()),
            false => ("play", t.play()),
        };
        let problem = self
            .own()
            .filter(|now| now.status == Status::Failed)
            .map(|now| {
                row![
                    icon("warning").tone(Tone::Warning),
                    text(Self::sentence(&t, now.trouble))
                        .wrap()
                        .element()
                        .grow(1),
                ]
                .gap(8)
                .key("problem")
            });
        let mut head = col![text(title).role(TextRole::Heading).wrap()].gap(2);
        if !loaded.artist.is_empty() {
            head = head.push(text(loaded.artist.as_str()).secondary().wrap());
        }
        let controls = row![
            button(label)
                .primary()
                .icon(icon_name)
                .on_press(Message::Toggle)
                .tooltip(t.keys()),
            spacer(),
            text(format!("{} / {}", clock(position), clock(frames))).tabular(),
        ]
        .gap(12);
        col![head, wave.element().fill().autofocus().id("wave"),]
            .push_some(problem)
            .push(controls)
            .gap(12)
            .padding(16)
    }
}

impl App for Viewer {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.connections
            .watch(Message::Connections)
            .and(self.follow())
            .and(self.listen())
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let content: Element<Message> = match &self.phase {
            Phase::Empty => empty_state("sound", t.none_title())
                .hint(t.none_hint())
                .element()
                .fill(),
            Phase::Reading => col![spacer(), working().label(t.reading()), spacer()].padding(48),
            Phase::Failed(trouble) => {
                let state = empty_state("warning", t.failed_title());
                let state = state.hint(Self::sentence(&t, *trouble));
                match trouble {
                    Trouble::Decoder => {
                        state.action(button(t.try_again()).on_press(Message::TryAgain))
                    }
                    _ => state,
                }
                .element()
                .fill()
            }
            Phase::Shown(loaded) => self.piece(cx, loaded),
        };
        let gone = self.gone.then(|| {
            row![icon("warning").tone(Tone::Warning), text(t.gone()).wrap()]
                .gap(8)
                .padding_xy(16, 8)
                .key("gone")
        });
        col![]
            .push_some(gone)
            .push(content.grow(1))
            .push_some(self.connections.notice(cx.locale))
            .element()
    }

    fn update(&mut self, message: Message, _: &Cx) -> Task<Message> {
        match message {
            Message::Connections => {}
            Message::Seen(info) => {
                let other = info.head != self.info.head;
                self.window.set_object(Some(info.id), glyph(&info.kind));
                self.info = info;
                self.gone = false;
                if other {
                    return self.load();
                }
            }
            Message::Gone => self.gone = true,
            Message::Read(result) => {
                self.phase = match Rc::into_inner(result) {
                    Some(Ok(loaded)) => {
                        info!("shows a piece");
                        Phase::Shown(Rc::new(loaded))
                    }
                    Some(Err(trouble)) => {
                        info!("a piece cannot be shown");
                        Phase::Failed(trouble)
                    }
                    None => return self.load(),
                };
            }
            Message::Played(now) => {
                if now.object == self.info.id && now.status != Status::Empty {
                    self.cursor = now.position;
                }
                self.now = Some(now);
            }
            Message::Toggle => return self.toggle(),
            Message::Seek(frame) => return self.seek(frame),
            Message::TryAgain => {
                self.phase = Phase::Reading;
                return self.load();
            }
        }
        Task::none()
    }

    fn title(&self, cx: &Cx) -> Option<String> {
        Some(match self.info.name.as_str() {
            "" => Texts::new(cx.locale).title().into(),
            name => name.into(),
        })
    }

    fn background(&self) -> Tone {
        Tone::Canvas
    }
}
