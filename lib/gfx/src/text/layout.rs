//! Shaped and broken text: measuring, drawing, caret and selection.

use super::font::Features;
use super::glyphs::{FontId, FontSystem};
use super::linebreak::{Break, breaks};
use crate::canvas::Canvas;
use crate::color::Color;
use crate::geom::Rect;
use crate::math;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Look of a piece of text. Lengths are device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub font: FontId,
    pub size: f32,
    /// Distance of baselines; whole pixels keep the rhythm even.
    pub line_height: i32,
    /// Added after every character.
    pub letter_spacing: f32,
    pub features: Features,
    /// Overrides the colour passed when drawing.
    pub color: Option<Color>,
}

impl TextStyle {
    pub const fn new(font: FontId, size: f32, line_height: i32) -> Self {
        Self {
            font,
            size,
            line_height,
            letter_spacing: 0.0,
            features: Features::NONE,
            color: None,
        }
    }

    pub const fn letter_spacing(self, letter_spacing: f32) -> Self {
        Self {
            letter_spacing,
            ..self
        }
    }

    pub const fn features(self, features: Features) -> Self {
        Self { features, ..self }
    }

    pub const fn color(self, color: Color) -> Self {
        Self {
            color: Some(color),
            ..self
        }
    }
}

/// Style for a byte range; ranges must ascend and end on character borders.
/// Text between spans uses the base style.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: TextStyle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wrap {
    /// Lines end only at newlines.
    #[default]
    None,
    /// At words; words longer than a line break anywhere.
    Word,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutOptions {
    /// Width for wrapping, alignment and the ellipsis.
    pub max_width: Option<f32>,
    pub wrap: Wrap,
    pub align: Align,
    /// Further lines are cut; 0 = no limit.
    pub max_lines: usize,
    /// Ends cut lines with "…".
    pub ellipsis: bool,
}

impl LayoutOptions {
    /// One line of a label that must not exceed `width`.
    pub fn label(width: f32) -> Self {
        Self {
            max_width: Some(width),
            max_lines: 1,
            ellipsis: true,
            ..Self::default()
        }
    }

    /// Paragraph wrapped at `width`.
    pub fn paragraph(width: f32) -> Self {
        Self {
            max_width: Some(width),
            wrap: Wrap::Word,
            ..Self::default()
        }
    }

    pub const fn align(self, align: Align) -> Self {
        Self { align, ..self }
    }
}

#[derive(Clone, Copy, Debug)]
struct Glyph {
    /// Byte offset of the character.
    cluster: u32,
    font: FontId,
    glyph: u16,
    /// Index into the styles of the layout.
    style: u16,
    /// Pen position from the start of the line.
    x: f32,
    /// Placement of marks relative to the pen.
    dx: f32,
    dy: i32,
    /// Including kerning; for a tab its full width.
    advance: f32,
    tab: bool,
}

impl Glyph {
    /// Advance when the pen is at `x`.
    fn advance_at(&self, x: f32) -> f32 {
        if !self.tab || self.advance <= 0.0 {
            return self.advance;
        }
        let stop = math::floor_i(x / self.advance + 0.01) + 1;
        stop as f32 * self.advance - x
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    /// Bytes shown on the line, including spaces at its end but not the
    /// newline.
    pub range: Range<usize>,
    /// Start of the visible part inside the layout.
    pub x: f32,
    pub top: i32,
    /// From the top of the layout.
    pub baseline: i32,
    pub height: i32,
    /// Without spaces at the end.
    pub width: f32,
    /// The text continues behind an ellipsis.
    pub truncated: bool,
    glyphs: Range<usize>,
}

/// Position of an insertion point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub x: f32,
    pub top: i32,
    pub height: i32,
    pub line: usize,
}

/// Immutable result of laying out a text. Keep it while text, style and width
/// stay the same; drawing is cheap.
#[derive(Clone, Debug)]
pub struct TextLayout {
    text: String,
    styles: Vec<TextStyle>,
    glyphs: Vec<Glyph>,
    lines: Vec<Line>,
    width: f32,
}

const TAB_CHARS: f32 = 4.0;
const SOFT_HYPHEN: char = '\u{AD}';

fn is_mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{0483}'..='\u{0489}')
}

/// Characters that take no space and show nothing.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, SOFT_HYPHEN | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}')
}

impl TextLayout {
    /// Text in one style.
    pub fn new(fonts: &FontSystem, text: &str, style: &TextStyle, options: &LayoutOptions) -> Self {
        Self::rich(fonts, text, style, &[], options)
    }

    /// Text with differently styled parts.
    pub fn rich(
        fonts: &FontSystem,
        text: &str,
        base: &TextStyle,
        spans: &[Span],
        options: &LayoutOptions,
    ) -> Self {
        let mut layout = Self {
            text: String::from(text),
            styles: vec![*base],
            glyphs: Vec::with_capacity(text.len()),
            lines: Vec::new(),
            width: 0.0,
        };
        layout.shape(fonts, spans);
        layout.break_lines(fonts, options);
        layout.align(options);
        layout
    }

    /// Fills `glyphs`, one per character, with advances including kerning.
    fn shape(&mut self, fonts: &FontSystem, spans: &[Span]) {
        self.styles
            .extend(spans.iter().take(u16::MAX as usize - 1).map(|s| s.style));
        let mut span = 0;
        let mut before: Option<Glyph> = None;
        for (at, c) in self.text.char_indices() {
            while spans.get(span).is_some_and(|s| s.range.end <= at) {
                span += 1;
            }
            let inside = spans.get(span).is_some_and(|s| s.range.contains(&at))
                && span + 1 < self.styles.len();
            let style_index = if inside { span as u16 + 1 } else { 0 };
            let style = &self.styles[style_index as usize];
            let mut glyph = Glyph {
                cluster: at as u32,
                font: style.font,
                glyph: 0,
                style: style_index,
                x: 0.0,
                dx: 0.0,
                dy: 0,
                advance: 0.0,
                tab: c == '\t',
            };
            if c == '\t' {
                let (font, space) = fonts.resolve(style.font, ' ', Features::NONE);
                // Becomes the distance to the next stop once the position on
                // the line is known.
                glyph.advance = TAB_CHARS * fonts.font(font).advance(space, style.size);
                (glyph.font, glyph.glyph) = (font, space);
                before = None;
            } else if is_invisible(c) {
                // Kerning looks through soft hyphens and the like.
                let (font, space) = fonts.resolve(style.font, ' ', Features::NONE);
                (glyph.font, glyph.glyph) = (font, space);
            } else {
                (glyph.font, glyph.glyph) = fonts.resolve(style.font, c, style.features);
                let font = fonts.font(glyph.font);
                let k = style.size / font.units_per_em();
                let base = before.filter(|b| b.font == glyph.font && b.style == style_index);
                if is_mark(c) {
                    // Marks take no space of their own.
                    if let Some(base) = before {
                        let own = font.advance(glyph.glyph, style.size);
                        let anchors = (base.font == glyph.font)
                            .then(|| font.mark_offset(base.glyph, glyph.glyph));
                        // The pen stands behind the base character already.
                        if let Some((dx, dy)) = anchors.flatten() {
                            glyph.dx = dx as f32 * k - base.advance;
                            glyph.dy = -math::round_i(dy as f32 * k);
                        } else if own > 0.0 {
                            glyph.dx = -(base.advance + own) * 0.5;
                        }
                    }
                    self.glyphs.push(glyph);
                    continue;
                }
                glyph.advance = font.advance(glyph.glyph, style.size) + style.letter_spacing;
                if let Some(base) = base {
                    let kern = font.kerning_units(base.glyph, glyph.glyph) as f32 * k;
                    let since = self.glyph_at(base.cluster as usize);
                    if kern != 0.0
                        && let Some((base, marks)) = self.glyphs[since..].split_first_mut()
                    {
                        base.advance += kern;
                        marks.iter_mut().for_each(|mark| mark.dx -= kern);
                    }
                }
                before = Some(glyph);
            }
            self.glyphs.push(glyph);
        }
    }

    /// Index of the first glyph at or behind byte `at`.
    fn glyph_at(&self, at: usize) -> usize {
        self.glyphs.partition_point(|g| (g.cluster as usize) < at)
    }

    fn break_lines(&mut self, fonts: &FontSystem, options: &LayoutOptions) {
        let limit = match options.max_width {
            Some(width) if options.wrap == Wrap::Word => width.max(0.0),
            _ => f32::INFINITY,
        };
        let text = core::mem::take(&mut self.text);
        // Every segment between two opportunities stays together.
        let mut line = 0;
        let mut start = 0;
        let mut width = 0.0;
        let end = Break {
            at: text.len(),
            mandatory: true,
        };
        let last_is_empty = text.is_empty() || text.ends_with(['\n', '\r', '\u{2028}', '\u{2029}']);
        for next in breaks(&text).chain([end]) {
            let mut segment = self.measure(start..next.at, width, &text);
            if segment.1 > limit && start > line {
                self.finish_line(fonts, &text, line..start);
                line = start;
                segment = self.measure(start..next.at, 0.0, &text);
            }
            if segment.1 > limit {
                // One word wider than the line: break between characters.
                let mut from = start;
                for (offset, _) in text[start..next.at].grapheme_indices(true).skip(1) {
                    let at = start + offset;
                    let after = start + offset + grapheme_len(&text[at..next.at]);
                    if self.measure(from..after, 0.0, &text).1 > limit {
                        self.finish_line(fonts, &text, from..at);
                        from = at;
                    }
                }
                line = from;
                segment = self.measure(from..next.at, 0.0, &text);
            }
            width = segment.0;
            start = next.at;
            if next.mandatory && (next.at < text.len() || line < next.at) {
                self.finish_line(fonts, &text, line..next.at);
                (line, width) = (next.at, 0.0);
            }
        }
        if last_is_empty {
            self.finish_line(fonts, &text, text.len()..text.len());
        }
        self.text = text;
        self.truncate(fonts, options);
        self.width = self.lines.iter().fold(0.0, |w, l| l.width.max(w));
    }

    /// Pen position after `range` when it starts at `x`, with and without
    /// spaces at the end.
    fn measure(&self, range: Range<usize>, mut x: f32, text: &str) -> (f32, f32) {
        let mut solid = x;
        for glyph in &self.glyphs[self.glyph_at(range.start)..self.glyph_at(range.end)] {
            x += glyph.advance_at(x);
            if !text[glyph.cluster as usize..].starts_with(char::is_whitespace) {
                solid = x;
            }
        }
        (x, solid)
    }

    /// Places the glyphs of `range` and appends the line.
    fn finish_line(&mut self, fonts: &FontSystem, text: &str, range: Range<usize>) {
        let soft_hyphen = text[range.clone()].ends_with(SOFT_HYPHEN) && range.end < text.len();
        let shown = text[range.clone()].trim_end_matches([
            '\n', '\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}',
        ]);
        let range = range.start..range.start + shown.len();
        let glyphs = self.glyph_at(range.start)..self.glyph_at(range.end);
        let (mut x, mut solid) = (0.0, 0.0);
        let (mut above, mut height, mut below) = (0.0f32, 0, 0);
        let mut extend = |style: &TextStyle| {
            let metrics = fonts.font(style.font).metrics(style.size);
            // Half of the leading goes above the letters.
            let free = style.line_height as f32 - metrics.ascent - metrics.descent;
            let baseline = math::round_i(metrics.ascent + free * 0.5);
            above = above.max(baseline as f32);
            below = below.max(style.line_height - baseline);
            height = above as i32 + below;
        };
        let mut extended = None;
        for i in glyphs.clone() {
            let glyph = &mut self.glyphs[i];
            glyph.advance = glyph.advance_at(x);
            (glyph.x, glyph.tab) = (x, false);
            x += glyph.advance;
            if !text[glyph.cluster as usize..].starts_with(char::is_whitespace) {
                solid = x;
            }
            if extended != Some(glyph.style) {
                extend(&self.styles[glyph.style as usize]);
                extended = Some(glyph.style);
            }
        }
        if soft_hyphen && let Some(glyph) = self.glyphs[glyphs.clone()].last_mut() {
            let style = &self.styles[glyph.style as usize];
            (glyph.font, glyph.glyph) = fonts.resolve(style.font, '-', Features::NONE);
            glyph.advance = fonts.font(glyph.font).advance(glyph.glyph, style.size);
            solid += glyph.advance;
        }
        if glyphs.is_empty() {
            extend(&self.styles[0]);
        }
        // Letter spacing separates characters; the last one has none after it.
        if let Some(glyph) = self.glyphs[glyphs.clone()].last()
            && solid > 0.0
        {
            solid -= self.styles[glyph.style as usize].letter_spacing;
        }
        let top = self.lines.last().map_or(0, |l| l.top + l.height);
        self.lines.push(Line {
            range,
            x: 0.0,
            top,
            baseline: top + above as i32,
            height,
            width: solid,
            truncated: false,
            glyphs,
        });
    }

    /// Applies the line limit and the ellipsis.
    fn truncate(&mut self, fonts: &FontSystem, options: &LayoutOptions) {
        let more = options.max_lines > 0 && self.lines.len() > options.max_lines;
        if more {
            self.lines.truncate(options.max_lines);
        }
        if !options.ellipsis {
            return;
        }
        let limit = options.max_width.unwrap_or(f32::INFINITY);
        let last = self.lines.len() - 1;
        // From the back: replacing glyphs shifts the indices behind them.
        for index in (0..=last).rev() {
            if self.lines[index].width > limit || (more && index == last) {
                self.cut_line(fonts, index, limit);
            }
        }
    }

    fn cut_line(&mut self, fonts: &FontSystem, index: usize, limit: f32) {
        let line = self.lines[index].clone();
        let style_index = self.glyphs.get(line.glyphs.start).map_or(0, |g| g.style);
        let style = self.styles[style_index as usize];
        let (font, dots) = fonts.resolve(style.font, '…', Features::NONE);
        let dots_width = fonts.font(font).advance(dots, style.size);
        let shown = &self.text[line.range.clone()];
        // Longest start that leaves room for the dots.
        let mut keep = 0;
        for (at, _) in shown.grapheme_indices(true) {
            let end = line.range.start + at;
            let x = self.x_in_line(&line, end);
            if at > 0 && x + dots_width > limit {
                break;
            }
            keep = at;
        }
        if line.width + dots_width <= limit {
            keep = shown.len();
        }
        let keep = shown[..keep].trim_end().len();
        let end = line.range.start + keep;
        let x = self.x_in_line(&line, end);
        let glyph = Glyph {
            cluster: end as u32,
            font,
            glyph: dots,
            style: style_index,
            x,
            dx: 0.0,
            dy: 0,
            advance: dots_width,
            tab: false,
        };
        let from = self.glyph_at(end).clamp(line.glyphs.start, line.glyphs.end);
        let removed = line.glyphs.end - from;
        self.glyphs.splice(from..line.glyphs.end, [glyph]);
        for later in &mut self.lines[index + 1..] {
            later.glyphs = later.glyphs.start + 1 - removed..later.glyphs.end + 1 - removed;
        }
        let line = &mut self.lines[index];
        line.range.end = end;
        line.glyphs.end = from + 1;
        line.width = x + dots_width;
        line.truncated = true;
    }

    fn align(&mut self, options: &LayoutOptions) {
        let area = options.max_width.unwrap_or(self.width);
        for line in &mut self.lines {
            let free = (area - line.width).max(0.0);
            line.x = match options.align {
                Align::Start => 0.0,
                Align::Center => free * 0.5,
                Align::End => free,
            };
        }
    }

    // Results --------------------------------------------------------------

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Width of the widest line in pixels, rounded up.
    pub fn width(&self) -> i32 {
        // Sums of advances miss whole numbers by rounding errors.
        math::ceil_i(self.width - 0.01)
    }

    pub fn height(&self) -> i32 {
        self.lines.last().map_or(0, |l| l.top + l.height)
    }

    /// At least one line, even for empty text.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Whether an ellipsis replaced something.
    pub fn is_truncated(&self) -> bool {
        self.lines.iter().any(|l| l.truncated)
    }

    /// Baseline of the first line below the top of the layout.
    pub fn first_baseline(&self) -> i32 {
        self.lines[0].baseline
    }

    /// Pen position of byte `at` from the start of the visible line.
    fn x_in_line(&self, line: &Line, at: usize) -> f32 {
        let glyphs = &self.glyphs[line.glyphs.clone()];
        let next = glyphs.partition_point(|g| (g.cluster as usize) < at);
        glyphs[..next]
            .last()
            .map_or(0.0, |before| before.x + before.advance)
    }

    /// Line that contains byte `at`. A position between two wrapped lines
    /// belongs to the second one.
    pub fn line_of(&self, at: usize) -> usize {
        self.lines
            .partition_point(|l| l.range.start <= at)
            .saturating_sub(1)
    }

    /// Insertion point before byte `at`.
    pub fn caret(&self, at: usize) -> Caret {
        let index = self.line_of(at);
        let line = &self.lines[index];
        let x = line.x + self.x_in_line(line, at.min(line.range.end));
        Caret {
            x,
            top: line.top,
            height: line.height,
            line: index,
        }
    }

    /// Byte offset of the insertion point closest to a position relative to
    /// the layout. Always on a border between grapheme clusters.
    pub fn hit(&self, x: f32, y: i32) -> usize {
        let line = self
            .lines
            .partition_point(|l| l.top + l.height <= y)
            .min(self.lines.len() - 1);
        self.hit_line(line, x)
    }

    /// Like [`TextLayout::hit`] inside a given line, for moving up and down.
    pub fn hit_line(&self, line: usize, x: f32) -> usize {
        let index = line.min(self.lines.len() - 1);
        let line = &self.lines[index];
        let x = x - line.x;
        let mut best = (f32::INFINITY, line.range.start);
        let shown = &self.text[line.range.clone()];
        for at in shown
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([shown.len()])
        {
            let at = line.range.start + at;
            // The end of a wrapped line is the start of the next one; the
            // caret would jump there.
            let wraps = self
                .lines
                .get(index + 1)
                .is_some_and(|next| next.range.start == at);
            let distance = (self.x_in_line(line, at) - x).abs();
            if distance < best.0 && !(wraps && at > line.range.start) {
                best = (distance, at);
            }
        }
        best.1
    }

    /// Rectangles behind the bytes of `range`, relative to the layout, one
    /// per line. Selected line ends show as a narrow strip.
    pub fn selection(&self, range: Range<usize>) -> Vec<Rect> {
        let mut rects = Vec::new();
        for line in &self.lines {
            let (from, to) = (
                range.start.max(line.range.start),
                range.end.min(line.range.end),
            );
            if range.is_empty()
                || from > to
                || range.start > line.range.end
                || range.end <= line.range.start
            {
                continue;
            }
            let left = math::floor_i(line.x + self.x_in_line(line, from));
            let mut right = math::ceil_i(line.x + self.x_in_line(line, to));
            let continues = self.text[line.range.end..].starts_with(['\n', '\r']);
            if range.end > line.range.end && continues {
                right += line.height / 4;
            }
            if right > left {
                rects.push(Rect::new(left, line.top, right - left, line.height));
            }
        }
        rects
    }

    /// Draws the text with the top left corner of the layout at `x`, `y`.
    pub fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        fonts: &mut FontSystem,
        x: i32,
        y: i32,
        color: Color,
    ) {
        self.draw_at(canvas, fonts, x as f32, y, color);
    }

    /// Like [`TextLayout::draw`] with a fractional horizontal position.
    pub fn draw_at(
        &self,
        canvas: &mut Canvas<'_>,
        fonts: &mut FontSystem,
        x: f32,
        y: i32,
        color: Color,
    ) {
        let clip = canvas.clip();
        for line in &self.lines {
            // Accents and descenders may leave the line, but not by more than
            // its height.
            let top = y.saturating_add(line.top);
            if top.saturating_add(line.height * 2) < clip.y {
                continue;
            }
            if top.saturating_sub(line.height) > clip.bottom() {
                break;
            }
            for glyph in &self.glyphs[line.glyphs.clone()] {
                let style = &self.styles[glyph.style as usize];
                let pen = x + line.x + glyph.x + glyph.dx;
                if pen > clip.right() as f32 + style.size {
                    break;
                }
                if pen + glyph.advance + style.size < clip.x as f32 {
                    continue;
                }
                canvas.draw_glyph(
                    fonts,
                    glyph.font,
                    glyph.glyph,
                    style.size,
                    (pen, y.saturating_add(line.baseline + glyph.dy)),
                    style.color.unwrap_or(color),
                );
            }
        }
    }

    // Editing --------------------------------------------------------------

    /// Next border between grapheme clusters after `at`.
    pub fn next_grapheme(&self, at: usize) -> usize {
        let mut cursor = GraphemeCursor::new(self.border(at), self.text.len(), true);
        cursor
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(self.text.len())
    }

    /// Border between grapheme clusters before `at`.
    pub fn previous_grapheme(&self, at: usize) -> usize {
        let mut cursor = GraphemeCursor::new(self.border(at), self.text.len(), true);
        cursor
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    /// Word around `at`, for a double click. Spaces between words count as
    /// one, too.
    pub fn word_at(&self, at: usize) -> Range<usize> {
        let at = self.border(at);
        let mut last = 0..0;
        for (start, word) in self.text.split_word_bound_indices() {
            last = start..start + word.len();
            if at < last.end {
                break;
            }
        }
        last
    }

    /// Start of the next word after `at`, for Ctrl+Right.
    pub fn next_word(&self, at: usize) -> usize {
        let at = self.border(at);
        let mut words = self.text.unicode_word_indices();
        words
            .find(|(start, _)| *start > at)
            .map_or(self.text.len(), |(start, _)| start)
    }

    /// Start of the word before `at`, for Ctrl+Left.
    pub fn previous_word(&self, at: usize) -> usize {
        let at = self.border(at);
        self.text
            .unicode_word_indices()
            .take_while(|(start, _)| *start < at)
            .last()
            .map_or(0, |(start, _)| start)
    }

    /// `at` moved back to a character border inside the text.
    fn border(&self, at: usize) -> usize {
        self.text.floor_char_boundary(at)
    }
}

fn grapheme_len(text: &str) -> usize {
    text.graphemes(true).next().map_or(0, str::len)
}
