//! User interface toolkit of Synordel.
//!
//! An application is a model with a `view` that describes the interface and
//! an `update` that changes the model when a message arrives ([`App`]). The
//! toolkit keeps the state of widgets, lays out, paints what changed and
//! routes input ([`Ui`]); a [`Platform`] connects it to a surface.
//!
//! How to write an application: `docs/ui-guide.md`.
#![cfg_attr(not(any(test, feature = "std")), no_std)]

extern crate alloc;

mod app;
mod context;
mod element;
mod hash;
mod input;
pub mod motion;
mod node;
mod platform;
mod scene;
mod task;
#[cfg(feature = "std")]
pub mod testing;
pub mod text;
mod textcache;
pub mod texts;
pub mod theme;
mod ui;
pub mod widgets;

pub use app::{App, Cx};
pub use context::{
    EditCommand, Event, EventCx, LayoutCx, PaintCx, Placement, Pointer, PointerAction, Request,
    UpdateCx,
};
pub use element::{
    Align, Children, Cut, Element, ElementExt, Focus, Key as ElementKey, Length, Limits, Role,
    Semantics, Size, UNBOUNDED, Widget,
};
pub use input::{
    Button as PointerButton, Cursor, Input, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
    Shortcut, Surface,
};
pub use node::{Node, NodeId};
pub use platform::{Buffer, Platform, run};
pub use scene::Picture;
pub use task::{Sender, Task, Toast};
pub use text::{Atom, Document, Find, Selection as TextSelection, TextBuffer};
pub use theme::{Fonts, TextRole, Theme, Tone};
pub use ui::{Described, Stats, Time, Ui};
pub use widgets::*;

pub use synordel_gfx as gfx;
pub use synordel_i18n as i18n;

/// The examples of the guide are compiled with the tests.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/ui-guide.md")]
struct Guide;
