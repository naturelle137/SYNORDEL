//! Halves and quarters of the desktop: where a window goes when it is dragged
//! to an edge or placed with the keyboard.

use synordel_gfx::Rect;

/// Half and quarter places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// How the frame of a window comes about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Free,
    Maximized,
    Snapped(Snap),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// What a key for placing a window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Place(Placement),
    Minimize,
    Nothing,
}

impl Snap {
    /// Frame inside of the work area. Both halves together have its width, also
    /// if that is odd.
    pub fn frame(self, area: Rect) -> Rect {
        let (x, y) = (area.x + area.w / 2, area.y + area.h / 2);
        let (left, right) = match self {
            Snap::Left | Snap::TopLeft | Snap::BottomLeft => (area.x, x),
            _ => (x, area.right()),
        };
        let (top, bottom) = match self {
            Snap::TopLeft | Snap::TopRight => (area.y, y),
            Snap::BottomLeft | Snap::BottomRight => (y, area.bottom()),
            _ => (area.y, area.bottom()),
        };
        Rect::from_edges(left, top, right, bottom)
    }
}

/// The place for a window that is dropped with the pointer at `x`, `y`.
/// `area` is the work area, `reach` how close to its edge the pointer has to
/// be, `corner` how much of an edge belongs to the corner.
pub fn zone(area: Rect, x: i32, y: i32, reach: i32, corner: i32) -> Option<Placement> {
    let (left, right) = (x < area.x + reach, x >= area.right() - reach);
    let (top, bottom) = (y < area.y + reach, y >= area.bottom() - reach);
    let upper = y < area.y + corner;
    let lower = y >= area.bottom() - corner;
    let place = match (left, right) {
        (true, _) if upper => Snap::TopLeft,
        (true, _) if lower => Snap::BottomLeft,
        (true, _) => Snap::Left,
        (_, true) if upper => Snap::TopRight,
        (_, true) if lower => Snap::BottomRight,
        (_, true) => Snap::Right,
        _ if top && x < area.x + corner => Snap::TopLeft,
        _ if top && x >= area.right() - corner => Snap::TopRight,
        _ if top => return Some(Placement::Maximized),
        _ if bottom && x < area.x + corner => Snap::BottomLeft,
        _ if bottom && x >= area.right() - corner => Snap::BottomRight,
        _ => return None,
    };
    Some(Placement::Snapped(place))
}

/// Moves a window through its places with the arrow keys.
pub fn step(from: Placement, direction: Direction) -> Step {
    use Direction::*;
    use Placement::*;
    use Snap::*;
    let place = match (from, direction) {
        (Free | Maximized, Direction::Left) => Snapped(Snap::Left),
        (Free | Maximized, Direction::Right) => Snapped(Snap::Right),
        (Free, Up) => Maximized,
        (Maximized, Up) => return Step::Nothing,
        (Maximized, Down) => Free,
        (Free, Down) => return Step::Minimize,
        (Snapped(place), direction) => match (place, direction) {
            // Beyond the edge: nothing. Towards the middle: free again.
            (Snap::Left, Direction::Left) | (Snap::Right, Direction::Right) => {
                return Step::Nothing;
            }
            (Snap::Left, Direction::Right) | (Snap::Right, Direction::Left) => Free,
            (Snap::Left, Up) => Snapped(TopLeft),
            (Snap::Left, Down) => Snapped(BottomLeft),
            (Snap::Right, Up) => Snapped(TopRight),
            (Snap::Right, Down) => Snapped(BottomRight),
            (TopLeft | TopRight, Up) => Maximized,
            (TopLeft, Down) | (BottomLeft, Up) => Snapped(Snap::Left),
            (TopRight, Down) | (BottomRight, Up) => Snapped(Snap::Right),
            (TopLeft | BottomLeft, Direction::Left)
            | (TopRight | BottomRight, Direction::Right) => {
                return Step::Nothing;
            }
            (TopLeft, Direction::Right) => Snapped(TopRight),
            (TopRight, Direction::Left) => Snapped(TopLeft),
            (BottomLeft, Direction::Right) => Snapped(BottomRight),
            (BottomRight, Direction::Left) => Snapped(BottomLeft),
            (BottomLeft | BottomRight, Down) => Free,
        },
    };
    Step::Place(place)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const AREA: Rect = Rect::new(56, 36, 1225, 765);

    #[test]
    fn places_cover_the_area_without_gaps() {
        for places in [
            &[Snap::Left, Snap::Right][..],
            &[
                Snap::TopLeft,
                Snap::TopRight,
                Snap::BottomLeft,
                Snap::BottomRight,
            ],
            &[Snap::Left, Snap::TopRight, Snap::BottomRight],
        ] {
            let frames: Vec<Rect> = places.iter().map(|place| place.frame(AREA)).collect();
            assert_eq!(frames.iter().map(Rect::area).sum::<i64>(), AREA.area());
            for (index, frame) in frames.iter().enumerate() {
                assert!(AREA.contains_rect(frame));
                assert!(frames[..index].iter().all(|other| !other.intersects(frame)));
            }
        }
    }

    #[test]
    fn zones() {
        let at = |x, y| zone(AREA, x, y, 8, 80);
        let snapped = |place| Some(Placement::Snapped(place));
        assert_eq!(at(600, 400), None);
        assert_eq!(at(0, 400), snapped(Snap::Left));
        assert_eq!(at(60, 400), snapped(Snap::Left));
        assert_eq!(at(1280, 400), snapped(Snap::Right));
        assert_eq!(at(600, 0), Some(Placement::Maximized));
        assert_eq!(at(600, 40), Some(Placement::Maximized));
        assert_eq!(at(600, 800), None);
        assert_eq!(at(0, 0), snapped(Snap::TopLeft));
        assert_eq!(at(100, 36), snapped(Snap::TopLeft));
        assert_eq!(at(1280, 100), snapped(Snap::TopRight));
        assert_eq!(at(1250, 40), snapped(Snap::TopRight));
        assert_eq!(at(58, 790), snapped(Snap::BottomLeft));
        assert_eq!(at(1230, 800), snapped(Snap::BottomRight));
    }

    #[test]
    fn every_place_is_reached_with_the_keyboard() {
        let mut reached = Vec::from([Placement::Free]);
        let mut index = 0;
        while index < reached.len() {
            for direction in [
                Direction::Left,
                Direction::Right,
                Direction::Up,
                Direction::Down,
            ] {
                if let Step::Place(place) = step(reached[index], direction)
                    && !reached.contains(&place)
                {
                    reached.push(place);
                }
            }
            index += 1;
        }
        assert_eq!(reached.len(), 8);
    }
}
