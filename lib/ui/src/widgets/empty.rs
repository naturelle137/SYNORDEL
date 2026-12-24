//! What a view says when there is nothing to show.

use super::{Button, icon, text};
use crate::element::{Align, Element, ElementExt};
use crate::theme::{TextRole, Tone};
use alloc::string::String;

pub struct EmptyState<M> {
    icon: String,
    title: String,
    hint: String,
    action: Option<Button<M>>,
}

/// Centred explanation: what belongs here and how to get it.
pub fn empty_state<M>(icon: impl Into<String>, title: impl Into<String>) -> EmptyState<M> {
    EmptyState {
        icon: icon.into(),
        title: title.into(),
        hint: String::new(),
        action: None,
    }
}

impl<M> EmptyState<M> {
    /// One sentence on what to do.
    pub fn hint(self, hint: impl Into<String>) -> Self {
        Self {
            hint: hint.into(),
            ..self
        }
    }

    pub fn action(self, action: Button<M>) -> Self {
        Self {
            action: Some(action),
            ..self
        }
    }
}

impl<M: Clone + 'static> From<EmptyState<M>> for Element<M> {
    fn from(state: EmptyState<M>) -> Self {
        let hint = (!state.hint.is_empty()).then(|| {
            text(state.hint)
                .tone(Tone::TextSecondary)
                .wrap()
                .centered()
                .max_width(340)
        });
        let content = crate::column([
            icon(&state.icon).size(32).tone(Tone::TextDisabled).into(),
            text(state.title)
                .role(TextRole::Heading)
                .wrap()
                .centered()
                .padding_each(0, 12, 0, 4),
        ])
        .push_some(hint)
        .push_some(state.action.map(|a| a.padding_each(0, 16, 0, 0)))
        .align_items(Align::Center);
        // The free space around keeps it in the middle of any area.
        crate::column([content.into()])
            .align_items(Align::Center)
            .justify(super::Justify::Center)
            .padding(24)
    }
}
