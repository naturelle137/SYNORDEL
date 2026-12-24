//! Text: fonts, shaping, glyph cache, line layout.
//!
//! Own shaping instead of a HarfBuzz port: the interface uses Latin, Greek
//! and Cyrillic, which need kerning, mark placement and tabular figures but no
//! contextual substitution. Right-to-left and complex scripts are not covered.

mod font;
pub mod gamma;
mod glyphs;
mod layout;
mod linebreak;

pub use font::{Features, Font, FontError, Metrics};
pub use glyphs::{FontId, FontSystem};
pub use layout::{Align, Caret, LayoutOptions, Line, Span, TextLayout, TextStyle, Wrap};
pub use linebreak::{Break, breaks};
