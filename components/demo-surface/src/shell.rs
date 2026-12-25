//! Background, two bars, an overlay for `intent` and a short report.

use alloc::rc::Rc;
use alloc::string::String;

use synordel_contracts::common::Size;
use synordel_contracts::components::Components;
use synordel_contracts::compositor::shell_control::{self, Edge, Layer};
use synordel_contracts::compositor::surface;
use synordel_contracts::compositor::{ShellControl, Theme};
use synordel_gfx::{Chamfer, Color, Rect};
use synordel_rt::time::{Duration, sleep};
use synordel_rt::{Startup, exec, info};

use crate::board::Board;
use crate::{Outcome, font, text};

async fn layer(
    shell: &shell_control::Client,
    font: &'static [u8],
    layer: Layer,
    edge: Edge,
    size: (u32, u32),
) -> Outcome<(u32, Board)> {
    let size = Size {
        width: size.0,
        height: size.1,
    };
    let made = shell.create_layer(layer, edge, size).await.map_err(text)?;
    let name = match layer {
        Layer::Background => "background",
        Layer::Panel => "bar",
        Layer::Overlay => "overlay",
        Layer::Notice => "notice",
        Layer::Display => "display",
    };
    let board = Board::new(name, made.surface.into_client(), font).await?;
    Ok((made.id, board))
}

pub async fn run(startup: &Startup) -> Outcome {
    let font = font(startup)?;
    let shell = startup
        .connect::<ShellControl>("shell")
        .await
        .map_err(text)?;
    let shell = Rc::new(shell);
    let components = startup
        .connect::<Components>("components")
        .await
        .map_err(text)?;
    let (_, background) = layer(&shell, font, Layer::Background, Edge::Fill, (0, 0)).await?;
    let (_, top) = layer(&shell, font, Layer::Panel, Edge::Top, (0, 36)).await?;
    let (_, rail) = layer(&shell, font, Layer::Panel, Edge::Left, (56, 0)).await?;
    let (id, overlay) = layer(&shell, font, Layer::Overlay, Edge::Center, (640, 96)).await?;
    exec::spawn(desktop(background));
    exec::spawn(bar(top, shell.clone()));
    exec::spawn(plain(rail));
    exec::spawn(prompt(overlay, shell.clone(), id));

    let mut events = shell.events();
    let mut dark = true;
    let mut scale = 100;
    while let Some(event) = events.next().await {
        match event {
            shell_control::Event::Shortcut { name } => {
                info!("demo: shortcut {name}");
                match name.as_str() {
                    "intent" => shell.set_layer_visible(id, true).await.map_err(text)?,
                    "lock" => {
                        dark = !dark;
                        let theme = if dark { Theme::Dark } else { Theme::Light };
                        shell.set_theme(theme).await.map_err(text)?;
                    }
                    "context-next" => {
                        scale = if scale == 100 { 150 } else { 100 };
                        shell.set_scale(scale).await.map_err(text)?;
                    }
                    "context-1" | "context-2" => {
                        let context = u32::from(name.ends_with('2'));
                        shell.set_context(context).await.map_err(text)?;
                    }
                    // As if they had crashed
                    "context-3" => components.terminate("xhci").await.map_err(text)?,
                    "context-4" => components.terminate("compositor").await.map_err(text)?,
                    "context-9" => report(&shell, font).await?,
                    _ => {}
                }
            }
            shell_control::Event::Unresponsive { id } => info!("demo: window {id} is silent"),
            shell_control::Event::WindowsChanged => {
                let windows = shell.windows().await.map_err(text)?;
                let focused = windows.iter().find(|window| window.focused);
                let title = focused.map_or("-", |window| window.title.as_str());
                info!("demo: {} windows, {title} is active", windows.len());
            }
        }
    }
    Ok(())
}

/// Desktop with a sparse grid of points.
async fn desktop(mut board: Board) {
    loop {
        let colors = board.colors();
        let step = board.px(32);
        let (width, height) = (board.state.size.width, board.state.size.height);
        let ground = match board.state.theme {
            Theme::Dark => Color::rgb(0x0B1118),
            Theme::Light => Color::rgb(0xE4EAF0),
        };
        let drawn = board.draw(|canvas, _| {
            canvas.clear(ground);
            for y in (step..height as i32).step_by(step as usize) {
                for x in (step..width as i32).step_by(step as usize) {
                    canvas.fill_rect(Rect::new(x, y, 1, 1), colors.line);
                }
            }
        });
        if drawn.await.is_err() || !until_changed(&mut board).await {
            return;
        }
    }
}

/// Waits for another state. False: the surface is gone.
async fn until_changed(board: &mut Board) -> bool {
    while let Some(event) = board.next().await {
        if let surface::Event::Configure { .. } = event {
            return true;
        }
    }
    false
}

async fn plain(mut board: Board) {
    loop {
        let colors = board.colors();
        let size = board.state.size;
        let drawn = board.draw(|canvas, _| {
            canvas.clear(colors.plane);
            canvas.vline(size.width as i32 - 1, 0, size.height as i32, 1, colors.line);
        });
        if drawn.await.is_err() || !until_changed(&mut board).await {
            return;
        }
    }
}

/// The bar at the top; a click opens the overlay.
async fn bar(mut board: Board, shell: Rc<shell_control::Client>) {
    loop {
        let colors = board.colors();
        let size = board.state.size;
        let margin = board.px(9);
        let drawn = board.draw(|canvas, pen| {
            canvas.clear(colors.plane);
            canvas.hline(0, size.height as i32 - 1, size.width as i32, 1, colors.line);
            pen.write(canvas, margin, margin, "SYNORDEL", colors.text);
        });
        if drawn.await.is_err() {
            return;
        }
        loop {
            match board.next().await {
                Some(surface::Event::Configure { .. }) => break,
                Some(surface::Event::Pointer { event })
                    if event.kind == surface::PointerKind::Down =>
                {
                    info!("demo: bar pressed at {},{}", event.x, event.y);
                    let _ = shell.windows().await;
                }
                Some(_) => {}
                None => return,
            }
        }
    }
}

/// One line of input above everything.
async fn prompt(mut board: Board, shell: Rc<shell_control::Client>, id: u32) {
    let mut line = String::new();
    loop {
        let colors = board.colors();
        let size = board.state.size;
        let margin = board.px(16);
        let drawn = board.draw(|canvas, pen| {
            let all = Rect::new(0, 0, size.width as i32, size.height as i32);
            canvas.clear(Color::TRANSPARENT);
            let shape = Chamfer::window(margin * 3 / 4);
            canvas.draw_chamfer(all, shape, colors.raised, colors.accent, 1);
            pen.write(canvas, margin, margin, "Absicht", colors.accent);
            pen.write(canvas, margin, 3 * margin, &line, colors.text);
        });
        if drawn.await.is_err() {
            return;
        }
        let Some(event) = board.next().await else {
            return;
        };
        match event {
            surface::Event::Key { event } if event.down => match event.usage {
                // Enter, Escape
                0x28 | 0x29 => {
                    info!("demo: intent {line:?}");
                    line.clear();
                    let _ = shell.set_layer_visible(id, false).await;
                }
                0x2A => drop(line.pop()),
                _ if !event.control => line.push_str(&event.text),
                _ => {}
            },
            surface::Event::CloseRequested => {
                info!("demo: overlay left");
                let _ = shell.set_layer_visible(id, false).await;
            }
            _ => {}
        }
    }
}

/// A line at the bottom for two seconds.
async fn report(shell: &shell_control::Client, font: &'static [u8]) -> Outcome {
    let (_, mut board) = layer(shell, font, Layer::Notice, Edge::Bottom, (360, 40)).await?;
    let colors = board.colors();
    let margin = board.px(11);
    let size = board.state.size;
    board
        .draw(|canvas, pen| {
            let all = Rect::new(0, 0, size.width as i32, size.height as i32);
            canvas.clear(Color::TRANSPARENT);
            canvas.draw_chamfer(
                all,
                Chamfer::control(margin / 2),
                colors.raised,
                colors.line,
                1,
            );
            pen.write(
                canvas,
                margin,
                margin,
                "Verschoben · Rückgängig",
                colors.text,
            );
        })
        .await?;
    exec::spawn(async move {
        sleep(Duration::from_secs(2)).await;
        drop(board);
    });
    Ok(())
}
