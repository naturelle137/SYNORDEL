//! A surface with one buffer and a font: enough to draw into it.

use synordel_contracts::common::Rect;
use synordel_contracts::compositor::Theme;
use synordel_contracts::compositor::surface::{Client, Event, Events, State};
use synordel_gfx::text::LayoutOptions;
use synordel_gfx::{Canvas, Color, FontId, FontSystem, TextLayout, TextStyle};
use synordel_rt::{Access, Mapping, Memory, info};

use crate::{Outcome, text};

pub struct Board {
    /// For the log.
    name: &'static str,
    pub surface: Client,
    pub events: Events,
    pub state: State,
    fonts: FontSystem,
    font: FontId,
    buffer: Option<(u32, Mapping)>,
}

/// Colours for both themes.
pub struct Colors {
    pub ground: Color,
    pub plane: Color,
    pub raised: Color,
    pub line: Color,
    pub text: Color,
    pub accent: Color,
}

impl Board {
    pub async fn new(name: &'static str, surface: Client, font: &'static [u8]) -> Outcome<Board> {
        let mut fonts = FontSystem::new();
        let font = fonts.add(font).map_err(text)?;
        Ok(Board {
            name,
            events: surface.events(),
            state: surface.state().await.map_err(text)?,
            surface,
            fonts,
            font,
            buffer: None,
        })
    }

    pub fn colors(&self) -> Colors {
        let values = match self.state.theme {
            Theme::Dark => [0x16202A, 0x101820, 0x1D2935, 0x2B3A49, 0xF4F7FA, 0x397FCB],
            Theme::Light => [0xF4F7FA, 0xEDF2F6, 0xFFFFFF, 0xCBD6E0, 0x101820, 0x397FCB],
        };
        let [ground, plane, raised, line, text, accent] = values.map(Color::rgb);
        Colors {
            ground,
            plane,
            raised,
            line,
            text,
            accent,
        }
    }

    /// Logical to device pixels.
    pub fn px(&self, logical: i32) -> i32 {
        logical * self.state.scale as i32 / 100
    }

    /// Draws everything and waits until it is on screen.
    pub async fn draw(&mut self, draw: impl FnOnce(&mut Canvas, &mut Pen)) -> Outcome {
        let size = self.state.size;
        let stride = size.width * 4;
        if self.buffer.is_none() {
            let memory = Memory::create((stride * size.height) as usize).map_err(text)?;
            let mapping = memory.map(Access::ReadWrite).map_err(text)?;
            let id = self
                .surface
                .attach_buffer(memory, size.width, size.height, stride)
                .await
                .map_err(text)?;
            self.buffer = Some((id, mapping));
        }
        let (font, scale) = (self.font, self.state.scale);
        let (id, mapping) = self.buffer.as_mut().ok_or("no buffer")?;
        let mut canvas =
            Canvas::from_bytes(mapping.as_mut_slice(), size.width, size.height, stride)
                .ok_or("no canvas")?;
        let mut pen = Pen {
            fonts: &mut self.fonts,
            font,
            scale,
        };
        draw(&mut canvas, &mut pen);
        let everything = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let id = *id;
        self.surface.commit(id, &[everything]).await.map_err(text)
    }

    /// The next event; a new state is taken over first. `None`: the surface
    /// is gone.
    pub async fn next(&mut self) -> Option<Event> {
        let event = self.events.next().await?;
        if let Event::Configure { state } = &event {
            let size = state.size;
            if size != self.state.size {
                info!("demo: {} is {}x{}", self.name, size.width, size.height);
                if let Some((id, _)) = self.buffer.take() {
                    let _ = self.surface.detach_buffer(id).await;
                }
            }
            self.state = state.clone();
        }
        Some(event)
    }
}

pub struct Pen<'a> {
    fonts: &'a mut FontSystem,
    font: FontId,
    scale: u32,
}

impl Pen<'_> {
    /// Writes a line of 13 logical pixels and returns its width.
    pub fn write(&mut self, canvas: &mut Canvas, x: i32, y: i32, line: &str, color: Color) -> i32 {
        let size = 13.0 * self.scale as f32 / 100.0;
        let style = TextStyle::new(self.font, size, (18 * self.scale / 100) as i32);
        let layout = TextLayout::new(self.fonts, line, &style, &LayoutOptions::default());
        layout.draw(canvas, self.fonts, x, y, color);
        layout.width()
    }
}
