//! The application around the picture.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use core::cell::Cell;
use core::time::Duration;

use synordel_appkit::contracts::common::Value;
use synordel_appkit::contracts::image::image_decoder::Colors;
use synordel_appkit::contracts::storage::{DataObject, ObjectInfo, StoreError, data_object};
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, Explain, Kit, Link, WindowHandle, glyph, kind_name};
use synordel_idl::CallError;
use synordel_objects_ui::content::{self, Decoded, Decoders, Problem};
use synordel_rt::info;

use crate::canvas::{Canvas, Frame, Zoom};
use crate::texts::Texts;

const PANEL: i32 = 260;
const INFORMATION: Shortcut = Shortcut::ctrl('i');

#[derive(Clone)]
pub enum Message {
    Connections,
    Seen(ObjectInfo),
    Gone,
    Read(Rc<Result<Decoded, Problem>>),
    TryAgain,
    Zoom(Zoom),
    /// By a button: a factor.
    By(f32),
    Fit,
    Original,
    Information(bool),
}

enum Phase {
    /// Started without an object.
    Empty,
    Reading,
    Shown(Decoded),
    Failed(Problem),
}

pub struct Viewer {
    connections: Connections,
    window: WindowHandle,
    link: Option<Link<DataObject>>,
    decoders: Decoders,
    phase: Phase,
    info: ObjectInfo,
    transparent: bool,
    zoom: Zoom,
    frame: Rc<Cell<Frame>>,
    information: bool,
    gone: bool,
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
            decoders: Decoders::new(kit),
            info: ObjectInfo::default(),
            transparent: false,
            zoom: Zoom::default(),
            frame: Rc::default(),
            information: false,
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

    fn read(&self) -> Task<Message> {
        let Some(link) = self.link.clone() else {
            return Task::none();
        };
        let (decoders, version) = (self.decoders.clone(), self.info.head);
        let read = async move {
            let object = link.client().await;
            let object = object.ok_or(Problem::Store(CallError::Disconnected))?;
            content::decode(&decoders, &object, Some(version), None).await
        };
        Task::perform(read, |result| Message::Read(Rc::new(result))).keyed("read")
    }

    fn seen(&mut self, info: ObjectInfo) -> Task<Message> {
        let other = info.head != self.info.head || matches!(self.phase, Phase::Failed(_));
        self.window.set_object(Some(info.id), glyph(&info.kind));
        self.info = info;
        self.gone = false;
        if other { self.read() } else { Task::none() }
    }

    /// Second line of the title bar: `1280 × 800 · 80 %`.
    fn subtitle(&self) -> String {
        let Phase::Shown(decoded) = &self.phase else {
            return String::new();
        };
        let size = decoded.info.size;
        format!("{} × {}", size.width, size.height)
    }

    fn percent(&self, cx: &Cx) -> String {
        cx.locale.percent(self.frame.get().scale(self.zoom).into())
    }

    fn toolbar(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let shown = matches!(self.phase, Phase::Shown(_));
        let hint = |label: &str, key: &str| format!("{label} ({key})");
        // Painted from the area as it is laid out, which is later than here.
        let (frame, zoom, locale) = (self.frame.clone(), self.zoom, cx.locale);
        let percent = custom(move |cx| {
            if shown {
                let percent = locale.percent(frame.get().scale(zoom).into());
                let area = cx.area();
                cx.label(
                    &percent,
                    TextRole::Body,
                    Tone::Text,
                    area,
                    gfx::text::Align::Center,
                );
            }
        })
        .natural_size(56, 18)
        .label(self.percent(cx))
        .shrink(false);
        row![
            icon_button("minus", t.smaller())
                .enabled(shown && self.zoom.scale.is_some())
                .on_press(Message::By(0.8))
                .tooltip(hint(t.smaller(), "-")),
            percent,
            icon_button("plus", t.larger())
                .enabled(shown)
                .on_press(Message::By(1.25))
                .tooltip(hint(t.larger(), "+")),
            button(t.fit())
                .quiet()
                .enabled(shown)
                .selected(shown && self.zoom.scale.is_none())
                .on_press(Message::Fit)
                .tooltip(hint(t.fit_hint(), "0")),
            button(t.original())
                .quiet()
                .enabled(shown)
                .selected(shown && self.zoom.scale == Some(1.0))
                .on_press(Message::Original)
                .tooltip(hint(t.original_hint(), "1")),
            spacer(),
            match cx.width < 480 {
                true => icon_button("info", t.information()),
                false => button(t.information()).quiet().icon("info"),
            }
            .selected(self.information)
            .on_press(Message::Information(!self.information))
            .tooltip(hint(t.information(), &INFORMATION.label(cx.locale))),
        ]
        .gap(4)
        .padding_xy(8, 4)
        .background(Tone::Plane)
    }

    fn picture(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        match &self.phase {
            Phase::Empty => empty_state("image", t.none_title())
                .hint(t.none_hint())
                .element()
                .fill(),
            Phase::Reading => col![spacer(), working().label(t.reading()), spacer()].padding(48),
            Phase::Failed(problem) => {
                let state = empty_state("warning", t.failed_title());
                let state = state.hint(problem.explain(cx.locale));
                match problem {
                    // Another attempt would end the same way.
                    Problem::Unsupported | Problem::TooLarge => state,
                    _ => state.action(button(t.try_again()).on_press(Message::TryAgain)),
                }
                .element()
                .fill()
            }
            Phase::Shown(decoded) => Element::new(Canvas {
                picture: decoded.picture.clone(),
                label: self.info.name.clone(),
                transparent: self.transparent,
                zoom: self.zoom,
                on_zoom: Message::Zoom,
                frame: self.frame.clone(),
            })
            .fill()
            .autofocus()
            .id("picture"),
        }
    }

    fn panel(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let line = |label: &'static str, value: String| {
            col![
                text(label).role(TextRole::Small).secondary(),
                text(value).wrap().selectable(),
            ]
            .gap(2)
        };
        let info = &self.info;
        let mut lines = col![
            text(t.information()).role(TextRole::Heading),
            line(t.info_name(), info.name.clone()),
        ];
        if let Phase::Shown(decoded) = &self.phase {
            let picture = &decoded.info;
            let size = picture.size;
            let millions = f64::from(size.width) * f64::from(size.height) / 1e6;
            let digits = if millions < 10.0 { 1 } else { 0 };
            lines = lines
                .push(line(
                    t.info_size(),
                    // Without marks for thousands, as in the title.
                    t.info_pixels(
                        size.width.to_string(),
                        size.height.to_string(),
                        cx.locale.decimal(millions, digits),
                    ),
                ))
                .push(line(t.info_colors(), {
                    let colors = match picture.colors {
                        Colors::Grey => t.colors_grey(),
                        Colors::GreyAlpha => t.colors_grey_alpha(),
                        Colors::Rgb => t.colors_rgb(),
                        Colors::RgbAlpha => t.colors_rgb_alpha(),
                        Colors::Palette => t.colors_palette(),
                    };
                    t.info_depth(colors, picture.bits.into())
                }));
            if let Some(density) = picture.density {
                let per_inch = f64::from(density.width) * 0.0254;
                let value = cx.locale.number(libm::round(per_inch) as i64);
                lines = lines.push(line(t.info_density(), t.info_per_inch(value)));
            }
        }
        let tags = info.properties.iter().find(|p| p.name == "tags");
        let tags = tags.and_then(|property| match &property.value {
            Value::List(tags) => {
                let names = tags.iter().filter_map(|tag| match tag {
                    Value::Text(tag) => Some(tag.as_str()),
                    _ => None,
                });
                Some(names.collect::<alloc::vec::Vec<_>>().join(", "))
            }
            _ => None,
        });
        let kind = match info.kind.strip_prefix("image/") {
            Some(format) => format!(
                "{} ({})",
                kind_name(&info.kind, cx.locale),
                format.to_uppercase()
            ),
            None => kind_name(&info.kind, cx.locale).into(),
        };
        let content = lines
            .push(line(t.info_kind(), kind))
            .push(line(t.info_bytes(), cx.locale.size(info.size)))
            .push(line(t.info_created(), cx.locale.date_time(info.created)))
            .push(line(t.info_modified(), cx.locale.date_time(info.modified)))
            .push(line(
                t.info_version(),
                cx.locale.number(info.versions.into()),
            ))
            .push_some(tags.map(|tags| line(t.info_tags(), tags)))
            .gap(12)
            .padding(16);
        scroll(content).background(Tone::Plane)
    }

    fn notice(&self, cx: &Cx) -> Option<Element<Message>> {
        let t = Texts::new(cx.locale);
        let sentence = match &self.phase {
            _ if self.gone => t.gone().into(),
            _ if self.info.recovery => t.recovery().into(),
            Phase::Shown(decoded) if !decoded.is_complete() => {
                // Passes over the whole picture have no rows to count.
                match decoded.info.interlaced {
                    true => t.damaged_coarse().into(),
                    false => t.damaged(decoded.rows.into(), decoded.info.size.height.into()),
                }
            }
            _ => return None,
        };
        let line = row![
            icon("warning").tone(Tone::Warning),
            text(sentence).wrap().element().grow(1),
        ]
        .gap(8);
        Some(col![line.padding_xy(16, 8), divider()].key("notice"))
    }
}

/// Whether anything lets the background through.
fn is_transparent(picture: &Picture) -> bool {
    picture.pixels().iter().any(|pixel| pixel >> 24 != 0xFF)
}

impl App for Viewer {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.connections
            .watch(Message::Connections)
            .and(self.follow())
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let picture = self.picture(cx);
        let narrow = cx.width < 2 * PANEL;
        let content: Element<Message> = match self.information {
            true if narrow => self.panel(cx),
            true => row![
                picture.grow(1).fill_height(),
                vertical_divider(),
                self.panel(cx).width(PANEL).fill_height(),
            ]
            .into(),
            false => picture,
        };
        col![self.toolbar(cx), divider()]
            .push_some(self.notice(cx))
            .push(content.grow(1))
            .push_some(self.connections.notice(cx.locale))
            .element()
            .shortcut(INFORMATION, Message::Information(!self.information))
    }

    fn update(&mut self, message: Message, _: &Cx) -> Task<Message> {
        let frame = self.frame.get();
        match message {
            Message::Connections => {}
            Message::Seen(info) => return self.seen(info),
            Message::Gone => self.gone = true,
            Message::Read(result) => {
                self.phase = match &*result {
                    Ok(decoded) => {
                        let size = decoded.info.size;
                        info!("shows a picture of {} x {}", size.width, size.height);
                        self.transparent = is_transparent(&decoded.picture);
                        Phase::Shown(decoded.clone())
                    }
                    Err(problem) => Phase::Failed(problem.clone()),
                };
                self.window.set_subtitle(&self.subtitle());
                // For the label of the percentage, see `toolbar`.
                return Task::after(Duration::from_millis(1), Message::Connections);
            }
            Message::TryAgain => {
                self.phase = Phase::Reading;
                return self.read();
            }
            Message::Zoom(zoom) => self.zoom = zoom,
            Message::By(factor) => {
                self.zoom = frame.zoomed(self.zoom, factor, frame.middle());
            }
            Message::Fit => self.zoom = Zoom::default(),
            Message::Original => {
                let factor = 1.0 / frame.scale(self.zoom);
                self.zoom = frame.zoomed(self.zoom, factor, frame.middle());
            }
            Message::Information(shown) => self.information = shown,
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
