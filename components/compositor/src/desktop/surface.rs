//! Everything a component can draw into: windows, layers, popups.

use alloc::boxed::Box;
use alloc::string::String;

use synordel_contracts::common::ObjectId;
use synordel_contracts::compositor::shell_control::{Edge, Layer};
use synordel_contracts::compositor::surface::State;
use synordel_contracts::compositor::{CursorShape, Returns};
use synordel_gfx::{Icon, Rect};
use synordel_rt::time::Duration;
use synordel_ui::motion::Motion;

use super::decor::Bar;
use super::picture::Picture;
use super::snap::Placement;

/// Number of a surface, also of a window in `ShellControl`. Never reused.
pub type Id = u32;

/// Who a surface belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Owner {
    pub component: String,
    pub instance: u64,
    /// Limits count per connection.
    pub connection: u64,
}

/// Something the user did in a surface that permits access to the clipboard.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gesture {
    /// Last key or click: the component may copy.
    pub any: Option<Duration>,
    /// Last one that can mean "paste". Used up by one paste.
    pub paste: Option<Duration>,
    /// The user has turned to this window: clicked, chosen it or used a key
    /// that is not for typing. Before that a key may be meant for another one.
    pub turned: bool,
}

pub struct Surface {
    pub owner: Owner,
    pub kind: Kind,
    pub picture: Picture,
    /// Has a picture. Before that it is not visible.
    pub mapped: bool,
    pub cursor: CursorShape,
    /// What the component knows.
    pub sent: Option<State>,
    pub gesture: Gesture,
    /// Opacity.
    pub fade: Motion,
    /// The opacity on screen is not the final one.
    pub fading: bool,
}

pub enum Kind {
    Window(Box<Window>),
    Layer(LayerInfo),
    Popup(Popup),
}

/// An edge of a window that follows the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

/// A new size that the component has not drawn yet. The window keeps its old
/// one meanwhile, so nobody sees a gap; but not longer than `deadline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Awaiting {
    pub deadline: Duration,
    /// While the user drags these edges every size on the way is welcome.
    pub dragged: Option<Edges>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Closing {
    #[default]
    No,
    /// The component has to react until then.
    Asked(Duration),
    /// It has not.
    Silent,
}

pub struct Window {
    pub title: String,
    pub subtitle: String,
    pub icon: Option<Icon>,
    pub object: Option<ObjectId>,
    pub context: u32,
    /// Fixed size.
    pub dialog: bool,
    /// Content the component has asked for, and the smallest one, in logical
    /// pixels.
    pub size: (i32, i32),
    pub min: (i32, i32),
    /// Where it is on screen, with its decoration.
    pub frame: Rect,
    /// `frame` is that of a maximised window.
    pub frame_maximized: bool,
    /// Where it will be as soon as the component has drawn that size.
    pub target: Rect,
    pub placement: Placement,
    pub awaiting: Option<Awaiting>,
    /// Frame to return to from another placement.
    pub free: Rect,
    /// A larger scale has left no room for it as it was.
    pub cramped: Option<Cramped>,
    pub minimized: bool,
    pub closing: Closing,
    /// Whether it comes back after the end of an earlier compositor.
    pub returns: Returns,
    /// The shell has said where it belongs.
    pub placed: bool,
    /// Drawn title bar.
    pub bar: Bar,
}

/// What a window was like before it had to be fitted into the screen, so that
/// the way back to the former scale leads to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cramped {
    /// `free` as long as nobody has moved it since.
    pub fitted: Rect,
    /// From the corner of the area, at this scale.
    pub wished: Rect,
    pub percent: u32,
}

pub struct LayerInfo {
    pub layer: Layer,
    pub edge: Edge,
    /// Logical pixels.
    pub size: (i32, i32),
    pub visible: bool,
    pub rect: Rect,
}

pub struct Popup {
    pub parent: Id,
    /// Relative to the content of the parent.
    pub offset: (i32, i32),
    pub size: (i32, i32),
    /// Gets the keys that choose, see `synordel.desktop.Chooser`.
    pub chooser: bool,
}

impl Surface {
    pub fn new(owner: Owner, kind: Kind) -> Surface {
        Surface {
            owner,
            kind,
            picture: Picture::default(),
            mapped: false,
            cursor: CursorShape::Default,
            sent: None,
            gesture: Gesture::default(),
            fade: Motion::at(1.0),
            fading: false,
        }
    }

    /// Fades in from now on.
    pub fn appear(&mut self, now: Duration, motion: bool) {
        self.fade = Motion::at(0.0);
        self.fade.go(1.0, now, motion);
        self.fading = motion;
    }

    /// Whether its pixels count as opaque, whatever their alpha.
    pub fn is_opaque(&self) -> bool {
        match &self.kind {
            Kind::Window(_) => true,
            Kind::Layer(layer) => super::compose::is_opaque(layer.layer),
            Kind::Popup(_) => false,
        }
    }

    pub fn window(&self) -> Option<&Window> {
        match &self.kind {
            Kind::Window(window) => Some(window),
            _ => None,
        }
    }

    pub fn window_mut(&mut self) -> Option<&mut Window> {
        match &mut self.kind {
            Kind::Window(window) => Some(window),
            _ => None,
        }
    }

    pub fn layer(&self) -> Option<&LayerInfo> {
        match &self.kind {
            Kind::Layer(layer) => Some(layer),
            _ => None,
        }
    }

    pub fn is_layer(&self, layer: Layer) -> bool {
        self.layer().is_some_and(|own| own.layer == layer)
    }

    /// A layer that lies over others and appears with a fade.
    pub fn floats(&self) -> bool {
        self.layer()
            .is_some_and(|own| matches!(own.layer, Layer::Overlay | Layer::Notice | Layer::Display))
    }
}
