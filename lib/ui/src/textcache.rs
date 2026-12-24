//! Shaped texts kept between frames. Widgets ask for a text whenever they
//! measure or paint; only new combinations are laid out.

use crate::hash::Hash64;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use synordel_gfx::text::{LayoutOptions, Span};
use synordel_gfx::{FontSystem, TextLayout, TextStyle};

struct Entry {
    style: TextStyle,
    spans: Vec<Span>,
    options: LayoutOptions,
    layout: Rc<TextLayout>,
    used: u32,
}

#[derive(Default)]
pub struct TextCache {
    entries: BTreeMap<u64, Entry>,
    frame: u32,
    laid_out: u64,
}

fn style_hash(hash: &mut Hash64, style: &TextStyle) {
    let color = style.color.map_or(0, |c| {
        1 << 32 | u32::from_le_bytes([c.r, c.g, c.b, c.a]) as u64
    });
    hash.word(crate::hash::of(&(style.font, style.features)))
        .word(style.size.to_bits() as u64 | (style.letter_spacing.to_bits() as u64) << 32)
        .word(style.line_height as u64)
        .word(color);
}

impl TextCache {
    /// Frames an unused text survives: long enough to scroll back and forth.
    const KEEP: u32 = 120;

    pub fn get(
        &mut self,
        fonts: &FontSystem,
        text: &str,
        style: &TextStyle,
        spans: &[Span],
        options: &LayoutOptions,
    ) -> Rc<TextLayout> {
        let mut hash = Hash64::new();
        hash.bytes(text.as_bytes());
        style_hash(&mut hash, style);
        for span in spans {
            hash.word(span.range.start as u64)
                .word(span.range.end as u64);
            style_hash(&mut hash, &span.style);
        }
        hash.word(options.max_width.map_or(u64::MAX, |w| w.to_bits() as u64))
            .word(options.max_lines as u64)
            .word(
                options.wrap as u64 | (options.align as u64) << 8 | (options.ellipsis as u64) << 16,
            );
        let key = hash.finish();
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.layout.text() == text
            && entry.style == *style
            && entry.options == *options
            && entry.spans == spans
        {
            entry.used = self.frame;
            return entry.layout.clone();
        }
        self.laid_out += 1;
        let layout = Rc::new(TextLayout::rich(fonts, text, style, spans, options));
        let entry = Entry {
            style: *style,
            spans: spans.to_vec(),
            options: *options,
            layout: layout.clone(),
            used: self.frame,
        };
        self.entries.insert(key, entry);
        layout
    }

    /// Forgets texts nobody asked for lately.
    pub fn end_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.frame.is_multiple_of(Self::KEEP / 4) {
            let frame = self.frame;
            self.entries
                .retain(|_, e| frame.wrapping_sub(e.used) < Self::KEEP);
        }
    }

    /// Number of layouts made since the start, for tests and tuning.
    pub fn laid_out(&self) -> u64 {
        self.laid_out
    }
}
