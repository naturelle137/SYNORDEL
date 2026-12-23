//! Cursors: own shapes of 45° and 90°, drawn for every scale. Dark with a
//! light border, so they are visible on everything.

use alloc::vec::Vec;

use synordel_contracts::compositor::CursorShape;
use synordel_gfx::{Color, FillRule, Image, Join, Path, Rect, Scale, Stroke, Transform};

/// Border around the shape, logical pixels.
const BORDER: f32 = 1.25;
/// The brand colours Ink and Frost; the cursor does not follow the theme.
const FILL: Color = Color::rgb(0x101820);
const LINE: Color = Color::rgb(0xF4F7FA);

/// Outline in logical pixels with the tip at the origin.
type Polygon = &'static [(f32, f32)];

const ARROW: Polygon = &[(0.0, 0.0), (11.5, 11.5), (5.0, 11.5), (0.0, 16.5)];
const TEXT: Polygon = &[
    (-3.5, -8.5),
    (-1.0, -8.5),
    (0.0, -7.5),
    (1.0, -8.5),
    (3.5, -8.5),
    (3.5, -7.0),
    (1.5, -7.0),
    (0.75, -6.25),
    (0.75, 6.25),
    (1.5, 7.0),
    (3.5, 7.0),
    (3.5, 8.5),
    (1.0, 8.5),
    (0.0, 7.5),
    (-1.0, 8.5),
    (-3.5, 8.5),
    (-3.5, 7.0),
    (-1.5, 7.0),
    (-0.75, 6.25),
    (-0.75, -6.25),
    (-1.5, -7.0),
    (-3.5, -7.0),
];
/// A finger above a hand with cut corners.
const HAND: Polygon = &[
    (-1.5, 1.0),
    (-0.5, 0.0),
    (0.5, 0.0),
    (1.5, 1.0),
    (1.5, 6.0),
    (7.0, 6.0),
    (8.5, 7.5),
    (8.5, 12.0),
    (6.5, 14.0),
    (6.5, 16.5),
    (-1.5, 16.5),
    (-1.5, 14.0),
    (-5.0, 10.5),
    (-5.0, 8.5),
    (-4.0, 7.5),
    (-1.5, 10.0),
];
const HORIZONTAL: Polygon = &[
    (-9.5, 0.0),
    (-5.0, -4.5),
    (-5.0, -1.0),
    (5.0, -1.0),
    (5.0, -4.5),
    (9.5, 0.0),
    (5.0, 4.5),
    (5.0, 1.0),
    (-5.0, 1.0),
    (-5.0, 4.5),
];
const MOVE: Polygon = &[
    (0.0, -10.0),
    (3.5, -6.5),
    (1.0, -6.5),
    (1.0, -1.0),
    (6.5, -1.0),
    (6.5, -3.5),
    (10.0, 0.0),
    (6.5, 3.5),
    (6.5, 1.0),
    (1.0, 1.0),
    (1.0, 6.5),
    (3.5, 6.5),
    (0.0, 10.0),
    (-3.5, 6.5),
    (-1.0, 6.5),
    (-1.0, 1.0),
    (-6.5, 1.0),
    (-6.5, 3.5),
    (-10.0, 0.0),
    (-6.5, -3.5),
    (-6.5, -1.0),
    (-1.0, -1.0),
    (-1.0, -6.5),
    (-3.5, -6.5),
];
/// An hourglass out of two triangles.
const WAIT: Polygon = &[
    (-6.0, -8.0),
    (6.0, -8.0),
    (6.0, -6.0),
    (0.75, -0.75),
    (0.75, 0.75),
    (6.0, 6.0),
    (6.0, 8.0),
    (-6.0, 8.0),
    (-6.0, 6.0),
    (-0.75, 0.75),
    (-0.75, -0.75),
    (-6.0, -6.0),
];

/// Shape and its rotation in eighths of a circle.
fn shape(shape: CursorShape) -> Option<(Polygon, f32)> {
    Some(match shape {
        CursorShape::Default => (ARROW, 0.0),
        CursorShape::Text => (TEXT, 0.0),
        CursorShape::Hand => (HAND, 0.0),
        CursorShape::Move => (MOVE, 0.0),
        CursorShape::ResizeHorizontal => (HORIZONTAL, 0.0),
        CursorShape::ResizeVertical => (HORIZONTAL, 2.0),
        CursorShape::ResizeDiagonalDown => (HORIZONTAL, 1.0),
        CursorShape::ResizeDiagonalUp => (HORIZONTAL, 3.0),
        CursorShape::Wait => (WAIT, 0.0),
        CursorShape::Hidden => return None,
    })
}

pub struct Cursor {
    shape: CursorShape,
    percent: u32,
    pub image: Image,
    /// Position of the image relative to the pointer.
    pub offset: (i32, i32),
}

impl Cursor {
    fn draw(shape_name: CursorShape, scale: Scale) -> Option<Cursor> {
        let (polygon, eighths) = shape(shape_name)?;
        let transform = Transform::rotate(eighths * core::f32::consts::FRAC_PI_4)
            .then(&Transform::scale_translate(scale.factor(), 0.0, 0.0));
        let mut path = Path::new();
        path.polygon(polygon);
        // Symmetric shapes have their centre in the middle of a pixel.
        let middle = if shape_name == CursorShape::Default || shape_name == CursorShape::Hand {
            0.0
        } else {
            0.5
        };
        let reach = polygon
            .iter()
            .map(|(x, y)| {
                let p = transform.apply(synordel_gfx::Point::new(*x, *y));
                p.x.abs().max(p.y.abs())
            })
            .fold(0.0, f32::max);
        let size = 2 * (reach + scale.pxf(BORDER) * 3.0) as i32 + 3;
        let half = size / 2;
        let mut image = Image::new(size as u32, size as u32);
        let mut canvas = image.canvas();
        let place = transform.then(&Transform::translate(
            half as f32 + middle,
            half as f32 + middle,
        ));
        let border = Stroke::new(2.0 * BORDER).join(Join::Miter);
        canvas.stroke_path(&path, &place, &border, LINE);
        canvas.fill_path(&path, &place, FillRule::NonZero, FILL);
        Some(Cursor {
            shape: shape_name,
            percent: scale.percent(),
            image,
            offset: (-half, -half),
        })
    }

    /// The image with the pointer at `x`, `y`.
    pub fn rect(&self, x: i32, y: i32) -> Rect {
        Rect::new(
            x + self.offset.0,
            y + self.offset.1,
            self.image.width() as i32,
            self.image.height() as i32,
        )
    }
}

/// The cursors drawn so far.
#[derive(Default)]
pub struct Cursors(Vec<Cursor>);

impl Cursors {
    pub fn find(&self, shape: CursorShape, scale: Scale) -> Option<&Cursor> {
        self.0
            .iter()
            .find(|cursor| cursor.shape == shape && cursor.percent == scale.percent())
    }

    /// `None` for the invisible one.
    pub fn get(&mut self, shape: CursorShape, scale: Scale) -> Option<&Cursor> {
        if self.find(shape, scale).is_none() {
            // Another scale does not come back soon.
            self.0.retain(|cursor| cursor.percent == scale.percent());
            self.0.push(Cursor::draw(shape, scale)?);
        }
        self.find(shape, scale)
    }
}
