//! A window that shows what is typed, and one that shows what the pointer
//! does.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::{Rect, Size};
use synordel_contracts::compositor::compositor::Options;
use synordel_contracts::compositor::surface::{Event, KeyEvent, PointerKind};
use synordel_contracts::compositor::{Compositor, CursorShape, SurfaceRole, compositor};
use synordel_gfx::Rect as Area;
use synordel_rt::sync::Notify;
use synordel_rt::{Startup, exec, info};

use crate::board::Board;
use crate::{Outcome, font, text};

pub async fn run(startup: &Startup) -> Outcome {
    let font = font(startup)?;
    let compositor = startup
        .connect::<Compositor>("compositor")
        .await
        .map_err(text)?;
    let first_is_there = Notify::new();
    // The second window is always above the first one.
    let (first, second) = exec::join(typing(&compositor, font, &first_is_there), async {
        first_is_there.notified().await;
        pointing(&compositor, font).await
    })
    .await;
    first.and(second)
}

async fn window(
    compositor: &compositor::Client,
    font: &'static [u8],
    title: &'static str,
    icon: &str,
    size: (u32, u32),
) -> Outcome<Board> {
    let options = Options {
        title: title.into(),
        role: SurfaceRole::Window,
        size: Size {
            width: size.0,
            height: size.1,
        },
        min_size: Size {
            width: 240,
            height: 120,
        },
        icon: icon.into(),
        object: None,
        returns: Default::default(),
    };
    let surface = compositor.create_surface(&options).await.map_err(text)?;
    Board::new(title, surface.into_client(), font).await
}

/// `strg+umschalt+z` and the like, for keys that are commands.
fn command(event: &KeyEvent) -> Option<String> {
    let mut name = String::new();
    for (held, modifier) in [
        (event.control, "ctrl+"),
        (event.alt, "alt+"),
        (event.super_key, "super+"),
    ] {
        if held {
            name.push_str(modifier);
        }
    }
    if name.is_empty() || event.text.is_empty() {
        return None;
    }
    if event.shift {
        name.push_str("shift+");
    }
    name.push_str(&event.text);
    Some(name)
}

/// Lines of text. Enter reports the line, F2 opens a dialog, Ctrl+C copies
/// the line, Ctrl+V pastes.
async fn typing(
    compositor: &compositor::Client,
    font: &'static [u8],
    is_there: &Notify,
) -> Outcome {
    let mut board = window(compositor, font, "Notiz", "note", (520, 320)).await?;
    board
        .surface
        .set_subtitle("Version 7 · gespeichert")
        .map_err(text)?;
    board.surface.set_cursor(CursorShape::Text).map_err(text)?;
    let mut lines: Vec<String> = Vec::from([String::new()]);
    let mut first = true;
    loop {
        let colors = board.colors();
        let (margin, step) = (board.px(16), board.px(22));
        let focused = board.state.focused;
        let bar = board.px(2);
        board
            .draw(|canvas, pen| {
                canvas.clear(colors.ground);
                let mut y = margin;
                let mut end = 0;
                for line in &lines {
                    end = pen.write(canvas, margin, y, line, colors.text);
                    y += step;
                }
                if focused {
                    canvas.vline(margin + end + 1, y - step, step, bar, colors.accent);
                }
            })
            .await?;
        if core::mem::take(&mut first) {
            is_there.notify_one();
        }
        let Some(event) = board.next().await else {
            return Ok(());
        };
        let line = lines.last_mut().ok_or("no line")?;
        match event {
            Event::Key { event } if event.down => {
                if let Some(name) = command(&event) {
                    info!("demo: command {name}");
                    match name.as_str() {
                        "ctrl+c" => board.surface.copy(line).await.map_err(text)?,
                        "ctrl+v" => {
                            let pasted = board.surface.paste().await.map_err(text)?;
                            info!("demo: pasted {pasted:?}");
                            line.push_str(&pasted.unwrap_or_default());
                        }
                        // Without the gesture of the user there is nothing.
                        "ctrl+x" => {
                            let pasted = board.surface.paste().await.map_err(text)?;
                            info!("demo: sneaked {pasted:?}");
                        }
                        _ => {}
                    }
                    continue;
                }
                match event.usage {
                    0x28 | 0x58 => {
                        info!("demo: line {line:?}");
                        lines.push(String::new());
                    }
                    0x2A => drop(line.pop()),
                    0x3B => {
                        // F2
                        dialog(compositor, font).await?;
                    }
                    _ => {
                        if event.repeat {
                            info!("demo: repeated");
                        }
                        line.push_str(&event.text);
                    }
                }
            }
            Event::CloseRequested => {
                info!("demo: text window closes");
                return Ok(());
            }
            _ => {}
        }
    }
}

/// A window of fixed size, until any key.
async fn dialog(compositor: &compositor::Client, font: &'static [u8]) -> Outcome {
    let options = Options {
        title: "Frage".into(),
        role: SurfaceRole::Dialog,
        size: Size {
            width: 300,
            height: 110,
        },
        icon: "info".into(),
        ..Options::default()
    };
    let surface = compositor.create_surface(&options).await.map_err(text)?;
    let mut board = Board::new("dialog", surface.into_client(), font).await?;
    loop {
        let colors = board.colors();
        let margin = board.px(16);
        board
            .draw(|canvas, pen| {
                canvas.clear(colors.raised);
                pen.write(canvas, margin, margin, "Eine Taste schließt.", colors.text);
            })
            .await?;
        match board.next().await {
            Some(Event::Key { event }) if event.down => return Ok(()),
            None | Some(Event::CloseRequested) => return Ok(()),
            _ => {}
        }
    }
}

/// Lines where the pointer was dragged. The right button opens a popup, any
/// key reports where the pointer is.
async fn pointing(compositor: &compositor::Client, font: &'static [u8]) -> Outcome {
    let mut board = window(compositor, font, "Zeiger", "field-view", (480, 300)).await?;
    board.surface.set_cursor(CursorShape::Hand).map_err(text)?;
    let mut points: Vec<(i32, i32)> = Vec::new();
    let mut scrolled = 0;
    let mut position = (0, 0);
    let mut dragging = false;
    let mut first = true;
    loop {
        let colors = board.colors();
        let margin = board.px(16);
        let dot = board.px(3);
        let drawn = board.draw(|canvas, pen| {
            canvas.clear(colors.ground);
            let title = alloc::format!("{} Punkte, {scrolled} gedreht", points.len());
            pen.write(canvas, margin, margin, &title, colors.text);
            for (x, y) in &points {
                canvas.fill_rect(Area::new(x - dot / 2, y - dot / 2, dot, dot), colors.accent);
            }
        });
        drawn.await?;
        if core::mem::take(&mut first) {
            info!("demo: windows are there");
        }
        let Some(event) = board.next().await else {
            return Ok(());
        };
        let event = match event {
            Event::Pointer { event } => event,
            Event::CloseRequested => {
                info!("demo: pointer window closes");
                return Ok(());
            }
            Event::Key { event } if event.down && !event.text.is_empty() => {
                info!("demo: pointer at {},{}", position.0, position.1);
                continue;
            }
            _ => continue,
        };
        let (x, y) = (event.x, event.y);
        position = (x, y);
        match event.kind {
            PointerKind::Down => {
                let (button, clicks) = (event.button, event.clicks);
                info!("demo: down {x},{y} button {button} clicks {clicks}");
                if button == 1 {
                    popup(&board, font, (x, y)).await?;
                    continue;
                }
                dragging = button == 0;
                points.push((x, y));
            }
            PointerKind::Move if dragging => points.push((x, y)),
            PointerKind::Up => {
                dragging = false;
                info!("demo: up {x},{y} button {}", event.button);
            }
            PointerKind::Wheel => {
                scrolled += event.wheel_y;
                info!("demo: wheel {scrolled}");
            }
            _ => {}
        }
    }
}

/// A menu below a position, until a click anywhere.
async fn popup(parent: &Board, font: &'static [u8], (x, y): (i32, i32)) -> Outcome {
    let anchor = Rect {
        x,
        y,
        width: 1,
        height: 1,
    };
    let size = Size {
        width: parent.px(180) as u32,
        height: parent.px(72) as u32,
    };
    let surface = parent
        .surface
        .create_popup(anchor, size)
        .await
        .map_err(text)?;
    let mut board = Board::new("popup", surface.into_client(), font).await?;
    loop {
        let colors = board.colors();
        let margin = board.px(12);
        let size = board.state.size;
        board
            .draw(|canvas, pen| {
                let all = Area::new(0, 0, size.width as i32, size.height as i32);
                canvas.clear(synordel_gfx::Color::TRANSPARENT);
                let shape = synordel_gfx::Chamfer::control(margin / 2);
                canvas.draw_chamfer(all, shape, colors.raised, colors.line, 1);
                pen.write(canvas, margin, margin, "Öffnen", colors.text);
                pen.write(canvas, margin, 3 * margin, "Umbenennen", colors.text);
            })
            .await?;
        match board.next().await {
            None | Some(Event::CloseRequested) => {
                info!("demo: popup closes");
                return Ok(());
            }
            Some(Event::Pointer { event }) if event.kind == PointerKind::Up => {
                info!("demo: popup chosen {},{}", event.x, event.y);
                return Ok(());
            }
            _ => {}
        }
    }
}
