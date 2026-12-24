//! The application side: a model, a view of it and messages that change it.

use crate::element::Element;
use crate::task::Task;
use crate::theme::Tone;
use alloc::string::String;
use synordel_i18n::Locale;

/// Surroundings an application may take into account.
#[derive(Clone, Copy, Debug)]
pub struct Cx {
    pub locale: Locale,
    /// Nanoseconds since 1970 UTC.
    pub now: i64,
    /// Size of the surface in logical pixels.
    pub width: i32,
    pub height: i32,
    pub dark: bool,
    pub focused: bool,
}

pub trait App: 'static {
    type Message: Clone + 'static;

    /// Called once before the first view, to load data.
    fn start(&mut self, _cx: &Cx) -> Task<Self::Message> {
        Task::none()
    }

    /// Describes the interface for the current state. Called after every
    /// message, so it must be cheap: share large data with `Rc` and leave long
    /// lists to [`crate::list`].
    fn view(&self, cx: &Cx) -> Element<Self::Message>;

    fn update(&mut self, message: Self::Message, cx: &Cx) -> Task<Self::Message>;

    /// Title of the window, usually the name of the object.
    fn title(&self, _cx: &Cx) -> Option<String> {
        None
    }

    /// The user closes the view. Save first and return [`Task::close`] later
    /// if that takes time.
    fn close_requested(&mut self, _cx: &Cx) -> Task<Self::Message> {
        Task::close()
    }

    /// Colour below the view.
    fn background(&self) -> Tone {
        Tone::Surface
    }
}
