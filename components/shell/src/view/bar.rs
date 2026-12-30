//! The bar at the top: the contexts, what is in front, and what the machine
//! is doing.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::network::network_status::{Link, State as NetworkState};
use synordel_appkit::contracts::network::time_sync::{Source, State as TimeState};
use synordel_appkit::ui::gfx::{Rect, brand};
use synordel_appkit::ui::*;
use synordel_i18n::{Language, Locale};

use super::widgets::{Tab, TabEvent, balance, spot, tab_strip};
use super::{BAR, RAIL, key};
use crate::offers::{CLOSE, context_argument};
use crate::shell::Shell;
use crate::state::{Anchor, Hint, Opening, State};
use crate::texts::Texts;

const MINUTE: i64 = 60_000_000_000;

pub struct Bar {
    shell: Rc<Shell>,
}

#[derive(Clone)]
pub enum Message {
    Changed,
    Minute,
    Overview,
    Goal,
    Tabs(TabEvent),
    Calendar(Rect),
    Keymap(Rect),
    Sound(Rect),
    Play,
    Music,
    Activity(Rect),
    Network(Rect),
    Hint(String, Option<Rect>),
}

impl Bar {
    pub fn new(shell: Rc<Shell>) -> Bar {
        Bar { shell }
    }

    fn title(&self, state: &State, t: &Texts) -> Element<Message> {
        let content = match state.focused() {
            Some(window) => {
                let title = text(window.title.as_str()).role(TextRole::Label);
                row![icon(&window.icon).two_tone(), title].gap(8)
            }
            None => row![
                icon("intent").tone(Tone::AccentText),
                text(t.bar_ask()).tone(Tone::TextSecondary),
                text(t.key_goal())
                    .role(TextRole::Small)
                    .tone(Tone::TextDisabled),
            ]
            .gap(8),
        };
        let hint = t.bar_goal();
        spot(content.padding_xy(12, 0).height(28), hint)
            .on_press(|_| Message::Goal)
            .on_hover(move |at| Message::Hint(hint.into(), at))
            .into()
    }

    fn status(&self, state: &State, t: &Texts, now: i64) -> Element<Message> {
        let locale = state.locale;
        let warning = state.is_volatile().then(|| {
            let hint = t.bar_volatile();
            spot(small_icon("warning", Tone::Warning), hint)
                .on_press(Message::Activity)
                .on_hover(move |at| Message::Hint(hint.into(), at))
        });
        let away = self.shell.connections.sentence(locale).map(|sentence| {
            let line = text(sentence)
                .role(TextRole::Small)
                .tone(Tone::TextSecondary);
            row![icon("restart"), line.element().max_width(260)]
                .gap(6)
                .padding_xy(8, 0)
                .key("away")
        });
        let requests = state.requests.len();
        let activity = match (state.jobs.last(), requests) {
            (_, 1..) => {
                let count = text(locale.number(requests as i64)).role(TextRole::SmallLabel);
                row![icon("agent").tone(Tone::Warning), count].gap(6)
            }
            (Some(job), _) => {
                let line = text(job.text.as_str()).role(TextRole::Small);
                row![working().element().width(24), line.element().max_width(180)].gap(8)
            }
            _ => row![icon("clock")],
        };
        let hint = match requests {
            0 => t.bar_activity().into(),
            count => t.bar_requests(count as i64),
        };
        let label = hint.clone();
        let activity = spot(activity.padding_xy(8, 0).height(28), label)
            .on_press(Message::Activity)
            .on_hover(move |at| Message::Hint(hint.clone(), at));
        let keymap = state.preferences.keymap.to_uppercase();
        let keymap = text(keymap).role(TextRole::SmallLabel);
        let keymap = spot(row![keymap].padding_xy(8, 0).height(28), t.bar_keymap())
            .on_press(Message::Keymap)
            .on_hover({
                let hint = t.bar_keymap();
                move |at| Message::Hint(hint.into(), at)
            });
        let (name, hint) = super::volume::glyph(state.sound.as_ref(), t);
        let tone = match &state.sound {
            Some(sound) if sound.device => Tone::Text,
            _ => Tone::TextDisabled,
        };
        let sound = spot(small_icon(name, tone), hint.clone())
            .on_press(Message::Sound)
            .on_hover(move |at| Message::Hint(hint.clone(), at));
        let clock = row![
            text(short_date(now, locale)).tone(Tone::TextSecondary),
            text(locale.time(now)).role(TextRole::Label).tabular(),
        ];
        let clock = spot(clock.gap(8).padding_xy(10, 0).height(28), t.bar_calendar())
            .on_press(Message::Calendar);
        // Without an adapter there is no connection to speak of.
        let network = state.network.as_ref().filter(|n| n.link != Link::Missing);
        let network = network.map(|network| {
            let tone = match network.link {
                Link::Online => Tone::Text,
                Link::Off => Tone::TextDisabled,
                _ => Tone::Warning,
            };
            let hint = network_line(network, state.time.as_ref(), t);
            let label = hint.clone();
            spot(small_icon("network", tone), label)
                .on_press(Message::Network)
                .on_hover(move |at| Message::Hint(hint.clone(), at))
        });
        let music = state.music.as_ref().map(|music| {
            let (name, hint) = match music.playing {
                true => ("pause", t.bar_pause()),
                false => ("play", t.bar_play()),
            };
            let toggle = spot(small_icon(name, Tone::Text), hint)
                .on_press(|_| Message::Play)
                .on_hover(move |at| Message::Hint(hint.into(), at));
            let title = text(music.title.as_str()).role(TextRole::Small);
            let open = t.bar_music();
            let title = spot(
                row![title.element().max_width(160)]
                    .padding_xy(6, 0)
                    .height(28),
                music.title.as_str(),
            )
            .on_press(|_| Message::Music)
            .on_hover(move |at| Message::Hint(open.into(), at));
            row![toggle, title].key("music")
        });
        row![]
            .push_some(warning)
            .push_some(music)
            .push_some(away)
            .push_some(network)
            .push(activity)
            .push(keymap)
            .push(sound)
            .push(clock)
            .gap(2)
            .padding_each(0, 0, 6, 0)
    }

    fn tabs(&self, event: TabEvent) {
        let shell = &self.shell;
        let menu = |id, r| Opening::ContextMenu(id, Anchor::Below(r));
        match event {
            TabEvent::Choose(key) => {
                if let Some(id) = shell.context_by_key(key) {
                    shell.switch(id);
                }
            }
            TabEvent::Menu(key, r) => {
                if let Some(id) = shell.context_by_key(key) {
                    shell.open(menu(id, r));
                }
            }
            TabEvent::Rename(key, r) => {
                let found = shell.context_by_key(key);
                let name = found.and_then(|id| {
                    let state = shell.state.borrow();
                    state.context(id).map(|context| context.name.clone())
                });
                if let (Some(id), Some(name)) = (found, name) {
                    shell.open(Opening::Rename(id, name, Anchor::Below(r)));
                }
            }
            TabEvent::Move(key, to) => {
                if let Some(id) = shell.context_by_key(key) {
                    shell.reorder(id, to);
                }
            }
            TabEvent::Close(key) => {
                if let Some(id) = shell.context_by_key(key) {
                    shell.act(CLOSE, [context_argument(id)].into());
                }
            }
            TabEvent::Add(r) => shell.open(Opening::NewContext(Anchor::Below(r))),
            TabEvent::More => shell.open(Opening::Overview),
        }
    }
}

/// What the connection does, in words.
pub(super) fn link_word(link: Link, t: &Texts) -> &'static str {
    match link {
        Link::Missing => t.network_missing(),
        Link::Off => t.network_off(),
        Link::Down => t.network_down(),
        Link::Configuring => t.network_configuring(),
        Link::Online => t.network_online(),
    }
}

/// Where the time of the clock comes from.
pub(super) fn time_word(time: Option<&TimeState>, t: &Texts) -> &'static str {
    match time.map(|time| time.source) {
        Some(Source::Network) => t.network_time_network(),
        _ => t.network_time_machine(),
    }
}

/// State, address and time source in one line.
fn network_line(network: &NetworkState, time: Option<&TimeState>, t: &Texts) -> String {
    let mut line = String::from(link_word(network.link, t));
    if !network.address.is_empty() {
        line.push_str(" · ");
        line.push_str(&network.address);
    }
    line.push_str(" · ");
    line.push_str(time_word(time, t));
    line
}

fn small_icon<M: 'static>(name: &str, tone: Tone) -> Element<M> {
    row![icon(name).tone(tone)].padding_xy(8, 0).height(28)
}

/// `Mi. 23. Dez.` or `Wed 23 Dec`.
pub fn short_date(now: i64, locale: Locale) -> String {
    let weekday = locale.weekday(now);
    let letters = match locale.language {
        Language::German => 2,
        Language::English => 3,
    };
    let date = locale.date_short(now);
    let date = date.rsplit_once(' ').map_or(&*date, |(date, _year)| date);
    let short: String = weekday.chars().take(letters).collect();
    let dot = if letters == 2 { "." } else { "" };
    alloc::format!("{short}{dot} {date}")
}

/// Time until the next full minute.
pub(super) fn next_minute(now: i64) -> Duration {
    Duration::from_nanos((MINUTE - now.rem_euclid(MINUTE)) as u64)
}

impl App for Bar {
    type Message = Message;

    fn start(&mut self, cx: &Cx) -> Task<Message> {
        let connections = self.shell.connections.watch(Message::Changed);
        let clock = Task::after(next_minute(cx.now), Message::Minute).keyed("clock");
        self.shell
            .watch
            .follow(Message::Changed)
            .and(connections)
            .and(clock)
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let state = self.shell.state.borrow();
        let t = Texts::new(state.locale);
        let mark = custom(|cx| {
            let (size, height) = (cx.size(), cx.px(18));
            let outline = &brand::MARK;
            let width = (outline.width * height as f32 / outline.height) as i32;
            let color = cx.color(Tone::Accent);
            let (x, y) = ((size.w - width) / 2, (size.h - height) / 2);
            cx.outline(outline, x, y, height, color);
        });
        let hint = t.bar_overview();
        let mark = spot(mark.natural_size(40, 28), hint)
            .on_press(|_| Message::Overview)
            .on_hover(move |at| Message::Hint(hint.into(), at));
        let tabs: Vec<Tab> = state
            .contexts
            .iter()
            .map(|context| Tab {
                key: key(&context.id),
                name: context.name.clone(),
            })
            .collect();
        let active = state.current.as_ref().map(key);
        let left = row![
            row![mark].padding_xy(8, 0).width(RAIL),
            tab_strip(tabs, active, t.context_new(), Message::Tabs).height(BAR - 1),
        ];
        let content = balance(
            left,
            self.title(&state, &t),
            self.status(&state, &t, cx.now),
        );
        col![content.grow(1), divider()].into()
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        let shell = &self.shell;
        match message {
            Message::Changed => {}
            Message::Minute => {
                return Task::after(next_minute(cx.now), Message::Minute).keyed("clock");
            }
            Message::Overview => shell.open(Opening::Overview),
            Message::Goal => shell.open(Opening::Goal),
            Message::Tabs(event) => self.tabs(event),
            Message::Calendar(r) => shell.open(Opening::Calendar(Anchor::Below(r))),
            Message::Keymap(r) => shell.open(Opening::Keymap(Anchor::Below(r))),
            Message::Sound(r) => shell.open(Opening::Sound(Anchor::Below(r))),
            Message::Play => {
                // The label would still name what the button did before.
                shell.hint(String::new(), None, false);
                shell.toggle_music();
            }
            Message::Music => shell.show_music(),
            Message::Activity(r) => shell.open(Opening::Activity(Anchor::Below(r))),
            Message::Network(r) => shell.open(Opening::Network(Anchor::Below(r))),
            Message::Hint(text, at) => shell.hint(text, at, false),
        }
        Task::none()
    }

    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        Task::none()
    }

    fn background(&self) -> Tone {
        Tone::Plane
    }
}

impl Shell {
    /// Shows or hides the label of something in a bar.
    pub(crate) fn hint(&self, text: String, at: Option<Rect>, rail: bool) {
        let hint = at.map(|at| Hint { text, at, rail });
        let is_other = {
            let state = self.state.borrow();
            let shown = &state.hint;
            // The one that is left does not take away the next one.
            let foreign = hint.is_none() && shown.as_ref().is_some_and(|shown| shown.rail != rail);
            *shown != hint && !foreign && !(state.open && hint.is_some())
        };
        if is_other {
            self.change(|state| state.hint = hint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_short() {
        let now = 1_798_012_920_000_000_000;
        let german = Locale::new(Language::German);
        assert_eq!(short_date(now, german), "Mi. 23. Dez.");
        assert_eq!(
            short_date(now, Locale::new(Language::English)),
            "Wed 23 Dec"
        );
        assert_eq!(next_minute(3 * MINUTE), Duration::from_secs(60));
        assert_eq!(next_minute(3 * MINUTE - 1), Duration::from_nanos(1));
    }
}
