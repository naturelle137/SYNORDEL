//! Volume: the icon of the bar, the card below it, and the short display in
//! the middle of the screen that a volume key brings.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::string::ToString;
use core::time::Duration;

use synordel_appkit::LayerHandle;
use synordel_appkit::contracts::audio::audio_control;
use synordel_appkit::ui::gfx::Rect;
use synordel_appkit::ui::*;

use super::popover::Message as Card;
use crate::shell::Shell;
use crate::state::State;
use crate::texts::Texts;

/// Logical size of the display.
pub const SIZE: (u32, u32) = (280, 64);
const SHOWN: Duration = Duration::from_millis(1600);
const WIDTH: i32 = 240;

/// The icon for the state, and what it means in words.
pub fn glyph(sound: Option<&audio_control::State>, t: &Texts) -> (&'static str, String) {
    match sound {
        Some(sound) if !sound.device => ("sound-off", t.sound_none().into()),
        Some(sound) if sound.muted => ("sound-off", t.sound_muted().into()),
        Some(sound) => {
            let name = if sound.volume == 0 {
                "sound-off"
            } else {
                "sound"
            };
            (name, t.sound_level(sound.volume.to_string()))
        }
        None => ("sound-off", t.sound_none().into()),
    }
}

/// Below the icon of the bar.
pub fn card<M: Clone + 'static>(state: &State, t: &Texts, send: fn(Card) -> M) -> Element<M> {
    let title = text(t.sound_title())
        .role(TextRole::SmallLabel)
        .tone(Tone::TextSecondary);
    let sound = state.sound.as_ref().filter(|sound| sound.device);
    let content = match sound {
        None => col![
            row![icon("sound-off").tone(Tone::Warning), text(t.sound_none())].gap(8),
            text(t.sound_none_text())
                .role(TextRole::Small)
                .secondary()
                .wrap(),
        ]
        .gap(8),
        Some(sound) => {
            let level = slider(sound.volume as f32, 0.0, 100.0)
                .step(1.0)
                .label(t.sound_title())
                .on_change(move |volume| send(Card::Volume(volume as u32)));
            let percent = text(t.sound_percent(sound.volume.to_string()))
                .role(TextRole::Label)
                .tabular();
            col![
                title,
                row![level.width(180), percent].gap(8),
                toggle(t.sound_mute(), sound.muted)
                    .on_change(move |muted| send(Card::Muted(muted))),
                button(t.sound_settings())
                    .icon("configuration")
                    .compact()
                    .on_press(send(Card::SoundSettings)),
            ]
            .gap(8)
        }
    };
    content.width(WIDTH).padding(12)
}

pub struct Volume {
    shell: Rc<Shell>,
    layer: LayerHandle,
    seen: u64,
    visible: bool,
}

#[derive(Clone)]
pub enum Message {
    Changed,
    Hide,
}

impl Volume {
    pub fn new(shell: Rc<Shell>, layer: LayerHandle) -> Volume {
        Volume {
            shell,
            layer,
            seen: 0,
            visible: false,
        }
    }

    fn show(&mut self, visible: bool) -> Task<Message> {
        self.visible = visible;
        let layer = self.layer.clone();
        // In the order they are asked for.
        Task::run(move |_| async move { layer.set_visible(visible).await }).keyed("layer")
    }
}

impl App for Volume {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.shell.watch.follow(Message::Changed)
    }

    fn view(&self, _: &Cx) -> Element<Message> {
        let state = self.shell.state.borrow();
        let t = Texts::new(state.locale);
        let sound = state.sound.as_ref();
        let (name, words) = glyph(sound, &t);
        let glyph = icon(name).size(24);
        let content = match sound.filter(|sound| sound.device) {
            None => row![glyph.tone(Tone::Warning), text(words)].gap(12),
            Some(sound) => {
                let percent = if sound.muted { 0 } else { sound.volume };
                let bar = custom(move |cx| {
                    let size = cx.size();
                    let height = cx.px(4);
                    let y = (size.h - height) / 2;
                    cx.fill(Rect::new(0, y, size.w, height), cx.color(Tone::LineStrong));
                    let filled = size.w * percent as i32 / 100;
                    cx.fill(Rect::new(0, y, filled, height), cx.color(Tone::Accent));
                })
                .natural_size(150, 24)
                .label(words.clone());
                let label = match sound.muted {
                    true => t.sound_muted().into(),
                    false => t.sound_percent(percent.to_string()),
                };
                let label = text(label).role(TextRole::Label).tabular();
                row![glyph, bar, label].gap(12)
            }
        };
        row![spacer(), content, spacer()]
            .padding_xy(12, 0)
            .height(SIZE.1 as i32)
            .background(Tone::Raised)
            .border(Tone::LineStrong)
            .cut(Cut::Control)
    }

    fn update(&mut self, message: Message, _: &Cx) -> Task<Message> {
        match message {
            Message::Changed => {
                let presses = self.shell.state.borrow().volume_shown;
                if presses == self.seen {
                    return Task::none();
                }
                self.seen = presses;
                let hide = Task::after(SHOWN, Message::Hide).keyed("hide");
                self.show(true).and(hide)
            }
            Message::Hide => self.show(false),
        }
    }

    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        Task::none()
    }

    fn background(&self) -> Tone {
        Tone::Transparent
    }
}
