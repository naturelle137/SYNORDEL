//! The widgets. Each module has a function that starts the widget, for
//! example [`button`], and a type with its settings.

mod badge;
mod button;
mod chart;
mod choice;
mod custom;
mod dialog;
mod editor;
mod empty;
mod excerpt;
mod field;
mod flex;
mod grid;
mod icon;
mod image;
mod list;
pub mod menu;
mod progress;
mod rows;
mod scroll;
mod select;
mod slider;
mod split;
mod stack;
mod table;
mod tabs;
mod text;
mod textedit;
mod textfield;
mod timeline;
pub(crate) mod toast;
mod toggle;
mod tree;

pub use badge::{Badge, badge};
pub use button::{Button, button, icon_button, pressable};
pub use chart::{Chart, area_chart, bar_chart, sparkline};
pub use choice::{Segmented, radio, segmented};
pub use custom::{Custom, custom};
pub use dialog::{Dialog, dialog};
pub use editor::{EditorView, Mark, SAVE_DELAY, Sign, Underline, UnitLook, editor};
pub use empty::{EmptyState, empty_state};
pub use excerpt::{Excerpt, excerpt};
pub use field::{Bounds, Edge, Field, Tile, field};
pub use flex::{Flex, Justify, column, divider, row, spacer, vertical_divider};
pub use grid::{Grid, Track, grid, tile_grid};
pub use icon::{IconView, icon};
pub use image::{ImageView, image, image_view};
pub use list::{List, Row, Selection, list};
pub use menu::{Menu, menu_button};
pub use progress::{Progress, progress, working};
pub use scroll::{Scroll, scroll};
pub use select::{Select, select};
pub use slider::{Slider, slider};
pub use split::{Split, split};
pub use stack::{Stack, Wrap, stack, wrap};
pub use table::{Column, Table, table};
pub use tabs::{Tabs, tabs};
pub use text::{RichText, Text, TextSpan, rich_text, span, text};
pub use textfield::{TextField, text_field};
pub use timeline::{Timeline, TimelineEntry, timeline};
pub use toggle::{Toggle, checkbox, toggle};
pub use tree::{Tree, TreeNode, tree};

/// Children next to each other: `row![icon("note"), text("Note")].gap(8)`.
#[macro_export]
macro_rules! row {
    ($($child:expr),* $(,)?) => {
        $crate::row([$($crate::Element::from($child)),*])
    };
}

/// Children below each other. Not `column!`, which the standard library uses.
#[macro_export]
macro_rules! col {
    ($($child:expr),* $(,)?) => {
        $crate::column([$($crate::Element::from($child)),*])
    };
}

/// Children above each other, the last one in front.
#[macro_export]
macro_rules! stack {
    ($($child:expr),* $(,)?) => {
        $crate::stack([$($crate::Element::from($child)),*])
    };
}

/// Implements `From<$widget> for Element` for a widget without children.
macro_rules! leaf {
    ($widget:ident) => {
        impl<M: 'static> From<$widget> for $crate::Element<M> {
            fn from(widget: $widget) -> Self {
                $crate::Element::new(widget)
            }
        }
    };
    ($widget:ident<M>) => {
        impl<M: Clone + 'static> From<$widget<M>> for $crate::Element<M> {
            fn from(widget: $widget<M>) -> Self {
                $crate::Element::new(widget)
            }
        }
    };
}
pub(crate) use leaf;

/// Same for a builder around the widget in one of its fields.
macro_rules! leaf_from {
    ($builder:ident<M>, $field:ident) => {
        impl<M: Clone + 'static> From<$builder<M>> for $crate::Element<M> {
            fn from(builder: $builder<M>) -> Self {
                $crate::Element::new(builder.$field)
            }
        }
    };
}
pub(crate) use leaf_from;
