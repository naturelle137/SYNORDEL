//! A desktop with components that draw what they are told.
#![allow(dead_code)] // Every test program uses a part of it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use synordel_compositor::desktop::{Desktop, Effect, Format, Id, Owner, Source};
use synordel_contracts::common::Size;
use synordel_contracts::compositor::SurfaceRole;
use synordel_contracts::compositor::compositor::Options;
use synordel_contracts::compositor::shell_control::{Edge, Layer};
use synordel_contracts::compositor::surface::{KeyEvent, PointerEvent, PointerKind, State};
use synordel_contracts::input::sink::Button;
use synordel_gfx::{Canvas, Rect, Region};
use synordel_rt::time::Duration;

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 16
    }

    pub fn below(&mut self, limit: i32) -> i32 {
        (self.next() % limit.max(1) as u64) as i32
    }

    pub fn chance(&mut self, percent: i32) -> bool {
        self.below(100) < percent
    }
}

/// Pixels of a component, with a stride of its own.
struct Pixels<'a>(&'a [u32]);

impl Source for Pixels<'_> {
    fn read(&self, offset: usize, buffer: &mut [u32]) -> bool {
        match self.0.get(offset / 4..offset / 4 + buffer.len()) {
            Some(part) => buffer.copy_from_slice(part),
            None => return false,
        }
        true
    }
}

/// What a component knows and has drawn.
#[derive(Default)]
pub struct Client {
    pub state: Option<State>,
    pub keys: Vec<KeyEvent>,
    pub pointer: Vec<PointerEvent>,
    pub close: u32,
    pixels: Vec<u32>,
    size: (u32, u32),
    held: BTreeSet<u16>,
    inside: bool,
}

pub struct Stage {
    pub desktop: Desktop,
    pub now: Duration,
    pub size: (u32, u32),
    /// What the display shows after all pictures so far.
    pub screen: Vec<u32>,
    pub clients: BTreeMap<Id, Client>,
    pub shortcuts: Vec<&'static str>,
    pub gone: Vec<Id>,
    pub unresponsive: Vec<Id>,
    /// Pixels drawn by the last frame.
    pub drawn: i64,
    /// Components draw new sizes at once.
    pub obedient: bool,
    /// For messages.
    pub story: String,
    color: RefCell<u32>,
}

impl Stage {
    pub fn new(width: u32, height: u32) -> Stage {
        let fonts = synordel_ui::testing::fonts();
        Stage {
            desktop: Desktop::new(fonts, width, height, Duration::ZERO),
            now: Duration::ZERO,
            size: (width, height),
            screen: vec![0; (width * height) as usize],
            clients: BTreeMap::new(),
            shortcuts: Vec::new(),
            gone: Vec::new(),
            unresponsive: Vec::new(),
            drawn: 0,
            obedient: true,
            story: String::new(),
            color: RefCell::new(0x00_3050),
        }
    }

    /// A desktop with background, a bar at the top and one at the left.
    pub fn with_shell() -> Stage {
        let mut stage = Stage::new(1000, 700);
        stage.desktop.set_motion(false);
        stage.layer(Layer::Background, Edge::Fill, 0, 0);
        stage.layer(Layer::Panel, Edge::Top, 0, 36);
        stage.layer(Layer::Panel, Edge::Left, 56, 0);
        stage.frame();
        stage
    }

    pub fn owner(connection: u64) -> Owner {
        Owner {
            component: format!("component-{connection}"),
            instance: connection,
            connection,
        }
    }

    pub fn layer(&mut self, layer: Layer, edge: Edge, width: u32, height: u32) -> Id {
        let size = Size { width, height };
        let id = self
            .desktop
            .create_layer(Self::owner(1), layer, edge, size)
            .unwrap();
        self.admit(id);
        self.draw(id);
        id
    }

    pub fn window(&mut self, title: &str, width: u32, height: u32) -> Id {
        self.window_of(2, title, width, height, SurfaceRole::Window)
    }

    pub fn window_of(
        &mut self,
        connection: u64,
        title: &str,
        width: u32,
        height: u32,
        role: SurfaceRole,
    ) -> Id {
        let options = Options {
            title: title.into(),
            role,
            size: Size { width, height },
            icon: "note".into(),
            ..Options::default()
        };
        let id = self
            .desktop
            .create_window(Self::owner(connection), options)
            .unwrap();
        self.admit(id);
        self.draw(id);
        self.settle();
        id
    }

    pub fn popup(&mut self, parent: Id, anchor: Rect, width: u32, height: u32) -> Option<Id> {
        let size = Size { width, height };
        let id = self.desktop.create_popup(parent, anchor, size).ok()?;
        self.admit(id);
        self.draw(id);
        Some(id)
    }

    /// The component asks for its state.
    pub fn admit(&mut self, id: Id) {
        let state = self.desktop.ask_state(id);
        let client = Client {
            state,
            ..Client::default()
        };
        self.clients.insert(id, client);
    }

    /// A component draws its surface in the size it was told.
    pub fn draw(&mut self, id: Id) {
        let size = self.clients[&id].state.as_ref().unwrap().size;
        self.draw_size(id, size.width, size.height);
    }

    pub fn draw_size(&mut self, id: Id, width: u32, height: u32) {
        let color = {
            let mut color = self.color.borrow_mut();
            *color = color.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *color
        };
        let client = self.clients.get_mut(&id).unwrap();
        client.size = (width, height);
        client.pixels = (0..width * height)
            // Every pixel differs from its neighbours; alpha is arbitrary.
            .map(|index| color ^ index.wrapping_mul(0x0101_0307))
            .map(premultiplied)
            .collect();
        self.commit(id, &[Rect::new(0, 0, width as i32, height as i32)]);
    }

    /// A component changes a part of its picture.
    pub fn change(&mut self, id: Id, area: Rect, color: u32) {
        let client = self.clients.get_mut(&id).unwrap();
        let (width, height) = client.size;
        let area = area.intersect(&Rect::new(0, 0, width as i32, height as i32));
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                client.pixels[y as usize * width as usize + x as usize] = premultiplied(color);
            }
        }
        self.commit(id, &[area]);
    }

    pub fn commit(&mut self, id: Id, damage: &[Rect]) {
        let client = &self.clients[&id];
        let (width, height) = client.size;
        let format = Format {
            width,
            height,
            stride: width * 4,
        };
        let result = self.desktop.at(self.now).commit(
            id,
            &Pixels(&client.pixels),
            format,
            damage.iter().copied(),
        );
        // A display that has become smaller takes the old size no more.
        assert!(result.is_ok() || !self.desktop.accepts(format));
        self.take_effects();
    }

    pub fn remove(&mut self, id: Id) {
        self.desktop.at(self.now).remove(id);
        self.clients.remove(&id);
        self.take_effects();
    }

    /// Lets something happen and passes everything on.
    pub fn act<R>(&mut self, act: impl FnOnce(&mut Desktop) -> R) -> R {
        let result = act(self.desktop.at(self.now));
        self.take_effects();
        result
    }

    pub fn take_effects(&mut self) {
        for effect in self.desktop.take_effects() {
            match effect {
                Effect::State(id, state) => {
                    if let Some(client) = self.clients.get_mut(&id) {
                        assert_ne!(client.state.as_ref(), Some(&state), "told twice");
                        client.state = Some(state);
                    }
                }
                Effect::Key(id, event) => {
                    let story = &self.story;
                    let Some(client) = self.clients.get_mut(&id) else {
                        panic!("{event:?} for {id}, which is gone; {story}");
                    };
                    if event.down {
                        let new = client.held.insert(event.usage);
                        assert!(new != event.repeat, "{event:?}");
                    } else {
                        assert!(client.held.remove(&event.usage), "{event:?}");
                    }
                    client.keys.push(event);
                }
                Effect::Pointer(id, event) => {
                    let client = self.clients.get_mut(&id).expect("a surface that exists");
                    match event.kind {
                        PointerKind::Enter => {
                            assert!(!core::mem::replace(&mut client.inside, true))
                        }
                        PointerKind::Leave => assert!(core::mem::take(&mut client.inside)),
                        _ => assert!(client.inside, "{event:?} without `Enter`"),
                    }
                    client.pointer.push(event);
                }
                Effect::Close(id) => {
                    if let Some(client) = self.clients.get_mut(&id) {
                        client.close += 1;
                    }
                }
                Effect::Gone(id) => {
                    self.clients.remove(&id);
                    self.gone.push(id);
                }
                Effect::Shortcut(name) => self.shortcuts.push(name),
                Effect::Unresponsive(id) => self.unresponsive.push(id),
                Effect::Windows | Effect::Lights(_) => {}
            }
        }
    }

    /// Time passes; what is due happens.
    pub fn wait(&mut self, milliseconds: u64) {
        let end = self.now + Duration::from_millis(milliseconds);
        while let Some(due) = self.desktop.deadline().filter(|due| *due <= end) {
            self.now = self.now.max(due);
            self.act(|desktop| desktop.tick());
            assert!(
                self.desktop.deadline().is_none_or(|next| next > due),
                "a deadline that stays"
            );
        }
        self.now = end;
    }

    /// Draws a frame like the service does.
    pub fn frame(&mut self) {
        self.desktop.at(self.now).is_started();
        let damage = self.desktop.frame();
        self.take_effects();
        self.drawn = damage.area();
        let (width, height) = self.size;
        let mut canvas = Canvas::new(&mut self.screen, width, height, width as usize).unwrap();
        self.desktop.render(&mut canvas, &damage);
    }

    /// Frames until nothing changes any more. Components that obey draw their
    /// new sizes.
    pub fn settle(&mut self) {
        for _ in 0..100 {
            if self.obedient {
                self.obey();
            }
            if !self.desktop.wants_frame() {
                return;
            }
            self.frame();
            self.now += Duration::from_millis(17);
        }
        panic!("the desktop does not come to rest");
    }

    pub fn obey(&mut self) {
        let wrong = |client: &Client| {
            let size = client.state.as_ref().unwrap().size;
            (size.width, size.height) != client.size
        };
        let wrong: Vec<Id> = self
            .clients
            .iter()
            .filter(|(_, client)| !client.pixels.is_empty() && wrong(client))
            .map(|(id, _)| *id)
            .collect();
        for id in wrong {
            self.draw(id);
        }
    }

    /// The same picture drawn as a whole.
    pub fn whole(&mut self) -> Vec<u32> {
        let (width, height) = self.size;
        let mut pixels = vec![0xdead_beef; (width * height) as usize];
        let mut canvas = Canvas::new(&mut pixels, width, height, width as usize).unwrap();
        let everything = Region::from(self.desktop.screen());
        self.desktop.render(&mut canvas, &everything);
        pixels
    }

    /// Compares what the display shows with the whole picture.
    pub fn check(&mut self, what: &str) {
        let whole = self.whole();
        for (index, (shown, right)) in self.screen.iter().zip(&whole).enumerate() {
            // Lines of the preview may differ by a rounding.
            let same = [0, 8, 16]
                .into_iter()
                .all(|shift| (shown >> shift & 0xff).abs_diff(right >> shift & 0xff) <= 1);
            let (x, y) = (index as u32 % self.size.0, index as u32 / self.size.0);
            assert!(same, "{what}: {x},{y} is {shown:08x}, not {right:08x}");
        }
    }

    // ---- input ------------------------------------------------------------

    pub fn point(&mut self, x: i32, y: i32) {
        let (width, height) = self.size;
        let at = |value: i32, size: u32| (value as u32 * 0x1_0000 + 0x8000) / size;
        self.act(|desktop| desktop.pointer_absolute(at(x, width), at(y, height)));
    }

    pub fn press(&mut self, x: i32, y: i32) {
        self.point(x, y);
        self.act(|desktop| desktop.button(Button::Left, true));
    }

    pub fn release(&mut self) {
        self.act(|desktop| desktop.button(Button::Left, false));
    }

    pub fn click(&mut self, x: i32, y: i32) {
        self.press(x, y);
        self.release();
    }

    pub fn drag(&mut self, from: (i32, i32), to: (i32, i32)) {
        self.press(from.0, from.1);
        for step in 1..=8 {
            let along = |a: i32, b: i32| a + (b - a) * step / 8;
            self.point(along(from.0, to.0), along(from.1, to.1));
            self.settle();
        }
        self.release();
        self.settle();
    }

    pub fn key(&mut self, usage: u16, down: bool) {
        self.act(|desktop| desktop.key(usage, down));
    }

    /// Presses keys together, releases them in reverse order.
    pub fn chord(&mut self, keys: &[u16]) {
        for key in keys {
            self.key(*key, true);
        }
        for key in keys.iter().rev() {
            self.key(*key, false);
        }
    }

    pub fn frame_of(&self, id: Id) -> Rect {
        let window = self.window_info(id);
        Rect::new(
            window.frame.x,
            window.frame.y,
            window.frame.width as i32,
            window.frame.height as i32,
        )
    }

    pub fn window_info(&self, id: Id) -> synordel_contracts::compositor::shell_control::Window {
        let windows = self.desktop.windows();
        let window = windows
            .into_iter()
            .find(|window| window.id == u64::from(id));
        window.expect("a window with a picture")
    }

    pub fn focused(&self) -> Option<Id> {
        let has = |client: &Client| client.state.as_ref().is_some_and(|state| state.focused);
        let mut focused = self.clients.iter().filter(|(_, client)| has(client));
        let id = focused.next().map(|(id, _)| *id);
        assert!(focused.next().is_none(), "two surfaces have the keyboard");
        id
    }

    /// Text that has arrived at a surface since the last call.
    pub fn typed(&mut self, id: Id) -> String {
        let keys = core::mem::take(&mut self.clients.get_mut(&id).unwrap().keys);
        keys.into_iter()
            .filter(|event| event.down)
            .map(|event| event.text)
            .collect()
    }
}

/// Valid pixel out of arbitrary bits.
fn premultiplied(color: u32) -> u32 {
    let alpha = color >> 24;
    let part = |shift: u32| ((color >> shift & 0xff) * alpha / 255) << shift;
    alpha << 24 | part(16) | part(8) | part(0)
}
