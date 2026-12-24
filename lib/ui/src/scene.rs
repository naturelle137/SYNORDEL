//! The picture of a surface as a list of drawing commands.
//!
//! Every frame records the whole picture, which costs microseconds, and
//! compares it with the one before. Only the difference is drawn, so widgets
//! never declare what changed and cannot forget anything.

use crate::hash::Hash64;
use crate::theme::Fonts;
use alloc::rc::Rc;
use alloc::vec::Vec;
use synordel_gfx::{
    Canvas, Chamfer, Color, FillRule, Icon, Image, Path, PathData, Rect, Region, Stroke,
    TextLayout, Transform,
};

/// Shared picture. Two pictures are the same if they are the same allocation.
pub type Picture = Rc<Image>;

#[derive(Clone)]
pub(crate) enum Draw {
    Fill(Rect, Color),
    Shape {
        rect: Rect,
        cut: Chamfer,
        fill: Color,
        line: Color,
        width: i32,
    },
    Text(Rc<TextLayout>, i32, i32, Color),
    Icon(Icon, Rect, Color, Color),
    Picture(Picture, Rect, u8),
    Path(Rc<Path>, Option<Stroke>, Color),
    /// Squares of a size, a step apart in both directions, starting at a
    /// point. One command, because a desktop has thousands of them.
    Dots {
        rect: Rect,
        from: (i32, i32),
        step: i32,
        size: i32,
        color: Color,
    },
    /// Brand outline of a height.
    Outline(&'static PathData, i32, i32, i32, Color),
}

#[derive(Clone)]
pub(crate) struct Item {
    draw: Draw,
    /// Nothing outside is touched, whatever the command would draw.
    bounds: Rect,
    hash: u64,
}

fn color_bits(c: Color) -> u64 {
    u32::from_le_bytes([c.r, c.g, c.b, c.a]) as u64
}

fn rect_hash(hash: &mut Hash64, r: &Rect) {
    hash.pair(r.x, r.y).pair(r.w, r.h);
}

impl Draw {
    fn hash(&self, text_key: u64) -> u64 {
        let mut hash = Hash64::new();
        match self {
            Self::Fill(rect, color) => {
                rect_hash(hash.word(1), rect);
                hash.word(color_bits(*color));
            }
            Self::Shape {
                rect,
                cut,
                fill,
                line,
                width,
            } => {
                rect_hash(hash.word(2), rect);
                hash.pair(cut.top_left, cut.top_right)
                    .pair(cut.bottom_right, cut.bottom_left)
                    .word(color_bits(*fill) | color_bits(*line) << 32)
                    .word(*width as u64);
            }
            Self::Text(_, x, y, color) => {
                hash.word(3)
                    .word(text_key)
                    .pair(*x, *y)
                    .word(color_bits(*color));
            }
            Self::Icon(icon, rect, primary, accent) => {
                rect_hash(hash.word(4), rect);
                hash.bytes(icon.name().as_bytes())
                    .word(color_bits(*primary) | color_bits(*accent) << 32);
            }
            Self::Picture(picture, rect, opacity) => {
                rect_hash(hash.word(5), rect);
                hash.word(Rc::as_ptr(picture) as usize as u64)
                    .word(*opacity as u64);
            }
            Self::Path(path, stroke, color) => {
                hash.word(6).word(color_bits(*color));
                for verb in path.verbs() {
                    hash.word(*verb as u64);
                }
                for p in path.points() {
                    hash.pair(p.x.to_bits() as i32, p.y.to_bits() as i32);
                }
                if let Some(s) = stroke {
                    hash.pair(s.width.to_bits() as i32, s.miter_limit.to_bits() as i32)
                        .word(s.cap as u64 | (s.join as u64) << 8);
                }
            }
            Self::Dots {
                rect,
                from,
                step,
                size,
                color,
            } => {
                rect_hash(hash.word(8), rect);
                hash.pair(from.0, from.1)
                    .pair(*step, *size)
                    .word(color_bits(*color));
            }
            Self::Outline(outline, x, y, height, color) => {
                hash.word(7)
                    .word(core::ptr::from_ref(*outline) as usize as u64)
                    .pair(*x, *y)
                    .word(*height as u64)
                    .word(color_bits(*color));
            }
        }
        hash.finish()
    }

    /// Area the command may touch.
    fn extent(&self) -> Rect {
        match self {
            Self::Fill(rect, _) | Self::Shape { rect, .. } => *rect,
            Self::Icon(_, rect, ..) | Self::Picture(_, rect, _) | Self::Dots { rect, .. } => *rect,
            Self::Text(layout, x, y, _) => {
                // Accents, descenders and slanted letters leave the lines.
                let lines = layout.lines();
                let over = lines.first().map_or(0, |l| l.height).max(6) / 3;
                let right = lines
                    .iter()
                    .fold(0.0f32, |right, l| right.max(l.x + l.width));
                let left = lines.iter().fold(f32::INFINITY, |left, l| left.min(l.x));
                Rect::from_edges(
                    x + left.min(right) as i32 - over,
                    y - over,
                    x + right as i32 + 1 + over,
                    y + layout.height() + over,
                )
            }
            Self::Path(path, stroke, _) => {
                let r = path.bounds();
                let reach = stroke.map_or(0.0, |s| s.width * s.miter_limit.max(1.0) * 0.5);
                r.inset(-(reach as i32 + 1))
            }
            Self::Outline(outline, x, y, height, _) => {
                let width = outline.width * *height as f32 / outline.height;
                Rect::new(x - 1, y - 1, width as i32 + 3, height + 2)
            }
        }
    }

    fn is_visible(&self) -> bool {
        match self {
            Self::Fill(_, c)
            | Self::Text(.., c)
            | Self::Path(.., c)
            | Self::Dots { color: c, .. }
            | Self::Outline(.., c) => c.a > 0,
            Self::Shape {
                fill, line, width, ..
            } => fill.a > 0 || line.a > 0 && *width > 0,
            Self::Icon(_, _, a, b) => a.a > 0 || b.a > 0,
            Self::Picture(.., opacity) => *opacity > 0,
        }
    }
}

/// Identity of a text layout for comparing pictures: the shaped result
/// depends only on these inputs, which the cache holds unique.
fn text_key(layout: &Rc<TextLayout>) -> u64 {
    Rc::as_ptr(layout) as usize as u64
}

#[derive(Default)]
pub(crate) struct Scene {
    items: Vec<Item>,
}

impl Scene {
    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn push(&mut self, draw: Draw, clip: &Rect) {
        let bounds = draw.extent().intersect(clip);
        if bounds.is_empty() || !draw.is_visible() {
            return;
        }
        let key = match &draw {
            Draw::Text(layout, ..) => text_key(layout),
            _ => 0,
        };
        let mut hash = Hash64::new();
        hash.word(draw.hash(key));
        rect_hash(&mut hash, &bounds);
        self.items.push(Item {
            draw,
            bounds,
            hash: hash.finish(),
        });
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Texts that end with an ellipsis.
    pub fn cut_texts(&self) -> usize {
        let cut =
            |item: &&Item| matches!(&item.draw, Draw::Text(layout, ..) if layout.is_truncated());
        self.items.iter().filter(cut).count()
    }

    /// Adds every pixel that may differ between two pictures to `damage`.
    ///
    /// Commands that appear in both lists in the same order are matched. A
    /// pixel outside all unmatched ones is made by the same commands in the
    /// same order and therefore equal. The longest such match is found, so the
    /// damage is small as well.
    pub fn difference(&self, before: &Scene, damage: &mut Region) {
        let (old, new) = (&before.items, &self.items);
        let same = |a: &Item, b: &Item| a.hash == b.hash && a.bounds == b.bounds;
        let head = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
        let (old, new) = (&old[head..], &new[head..]);
        let tail = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|(a, b)| same(a, b))
            .count();
        let (old, new) = (&old[..old.len() - tail], &new[..new.len() - tail]);
        if old.is_empty() && new.is_empty() {
            return;
        }

        // Old positions by hash; equal commands are used up in order.
        let mut index: Vec<(u64, usize)> =
            old.iter().enumerate().map(|(i, x)| (x.hash, i)).collect();
        index.sort_unstable();
        let mut used = alloc::vec![false; index.len()];
        let pairs: Vec<(usize, usize)> = new
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let mut at = index.partition_point(|(hash, _)| *hash < item.hash);
                while index.get(at).is_some_and(|(hash, _)| *hash == item.hash) {
                    if !used[at] {
                        used[at] = true;
                        return Some((i, index[at].1));
                    }
                    at += 1;
                }
                None
            })
            .collect();

        // Longest increasing sequence of old positions (patience sorting).
        let mut tops: Vec<usize> = Vec::new();
        let mut previous = alloc::vec![usize::MAX; pairs.len()];
        for (i, pair) in pairs.iter().enumerate() {
            let pile = tops.partition_point(|&top| pairs[top].1 < pair.1);
            if pile > 0 {
                previous[i] = tops[pile - 1];
            }
            match tops.get_mut(pile) {
                Some(top) => *top = i,
                None => tops.push(i),
            }
        }
        let (mut kept_old, mut kept_new) =
            (alloc::vec![false; old.len()], alloc::vec![false; new.len()]);
        let mut at = tops.last().copied().unwrap_or(usize::MAX);
        while let Some(&(i, j)) = pairs.get(at) {
            (kept_new[i], kept_old[j]) = (true, true);
            at = previous[at];
        }
        let changed = |items: &[Item], kept: &[bool], damage: &mut Region| {
            for (item, _) in items.iter().zip(kept).filter(|(_, kept)| !**kept) {
                damage.add_damage(item.bounds);
            }
        };
        changed(old, &kept_old, damage);
        changed(new, &kept_new, damage);
    }

    /// Draws the parts inside `region`.
    pub fn draw(&self, canvas: &mut Canvas<'_>, fonts: &mut Fonts, region: &Region) {
        for &area in region.rects() {
            // Nothing below the last command that covers the area is seen.
            let covers = |item: &Item| match &item.draw {
                Draw::Fill(_, color) => color.is_opaque() && item.bounds.contains_rect(&area),
                _ => false,
            };
            let first = self.items.iter().rposition(covers).unwrap_or(0);
            for item in &self.items[first..] {
                if item.bounds.intersects(&area) {
                    canvas.clipped(area.intersect(&item.bounds), |canvas| {
                        item.draw(canvas, fonts)
                    });
                }
            }
        }
    }
}

impl Item {
    fn draw(&self, canvas: &mut Canvas<'_>, fonts: &mut Fonts) {
        match &self.draw {
            Draw::Fill(rect, color) => canvas.fill_rect(*rect, *color),
            Draw::Shape {
                rect,
                cut,
                fill,
                line,
                width,
            } => {
                if line.a == 0 || *width == 0 {
                    canvas.fill_chamfer(*rect, *cut, *fill);
                } else if fill.a == 0 {
                    canvas.stroke_chamfer(*rect, *cut, *width, *line);
                } else {
                    canvas.draw_chamfer(*rect, *cut, *fill, *line, *width);
                }
            }
            Draw::Text(layout, x, y, color) => {
                layout.draw(canvas, &mut fonts.system, *x, *y, *color)
            }
            Draw::Icon(icon, rect, primary, accent) => {
                canvas.draw_icon(icon, rect.x, rect.y, rect.w, *primary, *accent)
            }
            Draw::Picture(picture, rect, opacity) => {
                canvas.draw_image_scaled(&picture.as_ref().as_ref(), *rect, *opacity)
            }
            Draw::Path(path, stroke, color) => match stroke {
                Some(stroke) => canvas.stroke_path(path, &Transform::IDENTITY, stroke, *color),
                None => canvas.fill_path(path, &Transform::IDENTITY, FillRule::NonZero, *color),
            },
            Draw::Dots {
                from,
                step,
                size,
                color,
                ..
            } => {
                let clip = canvas.clip();
                let step = (*step).max(1);
                let first = |origin: i32, edge: i32| edge - (edge - origin).rem_euclid(step);
                let mut y = first(from.1, clip.y);
                while y < clip.bottom() {
                    let mut x = first(from.0, clip.x);
                    while x < clip.right() {
                        canvas.fill_rect(Rect::new(x, y, *size, *size), *color);
                        x += step;
                    }
                    y += step;
                }
            }
            Draw::Outline(outline, x, y, height, color) => {
                canvas.draw_outline(outline, *x as f32, *y as f32, *height as f32, *color)
            }
        }
    }
}
