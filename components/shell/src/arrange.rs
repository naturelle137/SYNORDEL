//! Places for tiles: a free one for a new object, and an order for all of them
//! that shows how they belong together.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::ObjectId;

use crate::layout::Tile;

/// Logical pixels, all multiples of the grid of 8.
pub const WIDTH: i32 = 240;
pub const HEIGHT: i32 = 56;
pub const SMALLEST: (i32, i32) = (WIDTH, HEIGHT);
pub const LARGEST: (i32, i32) = (960, 720);
const MARGIN: i32 = 32;
const GAP: i32 = 24;
/// Between related tiles, with room for the line and its name.
const REACH: i32 = 176;
const ROW: i32 = HEIGHT + GAP;
const COLUMN: i32 = WIDTH + GAP;

/// Whether two tiles cover each other or leave less than a step between them.
pub fn overlaps(a: &Tile, b: &Tile) -> bool {
    a.x < b.x + b.width + 8
        && b.x < a.x + a.width + 8
        && a.y < b.y + b.height + 8
        && b.y < a.y + a.height + 8
}

/// The first free place for a tile of this size on a plane of this height,
/// column by column.
pub fn free_place(taken: &[Tile], height: i32, size: (i32, i32)) -> (i32, i32) {
    next_free_place(&mut 0, taken, height, size)
}

/// Like [`free_place`] for several tiles of one size in a row: `from` is where
/// the search for the one before has ended.
pub fn next_free_place(
    from: &mut i32,
    taken: &[Tile],
    height: i32,
    size: (i32, i32),
) -> (i32, i32) {
    let rows = ((height - 2 * MARGIN + GAP) / ROW).max(1);
    loop {
        let index = *from;
        let row = index % rows;
        let place = (MARGIN + index / rows * COLUMN, MARGIN + row * ROW);
        let wanted = Tile {
            width: size.0,
            height: size.1,
            ..Tile::small(ObjectId::default(), place)
        };
        // A tile higher than the plane stands at its top.
        let fits = row == 0 || place.1 + size.1 <= height - MARGIN;
        if fits && !taken.iter().any(|tile| overlaps(tile, &wanted)) {
            return place;
        }
        *from += 1;
    }
}

/// Orders objects. Those with relations stand from left to right as one leads
/// to the other (`links`: from, to); the others follow in columns.
pub fn arrange(
    objects: &[(ObjectId, (i32, i32))],
    links: &[(ObjectId, ObjectId)],
    height: i32,
) -> Vec<Tile> {
    let index: BTreeMap<ObjectId, usize> = objects
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (*id, index))
        .collect();
    let links: Vec<(usize, usize)> = links
        .iter()
        .filter_map(|(from, to)| Some((*index.get(from)?, *index.get(to)?)))
        .filter(|(from, to)| from != to)
        .collect();
    let mut depth = vec![0usize; objects.len()];
    // Circles end after as many rounds as there are objects.
    for _ in 0..objects.len() {
        let mut changed = false;
        for &(from, to) in &links {
            if depth[to] <= depth[from] && depth[from] + 1 < objects.len() {
                depth[to] = depth[from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let is_linked = |i: usize| links.iter().any(|(from, to)| *from == i || *to == i);
    let mut tiles = Vec::with_capacity(objects.len());
    let mut columns: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in (0..objects.len()).filter(|i| is_linked(*i)) {
        columns.entry(depth[i]).or_default().push(i);
    }
    // What a column needs: its width, and its height with the gaps.
    let extent = |members: &Vec<usize>| {
        let width = members.iter().map(|&i| objects[i].1.0).max().unwrap_or(0);
        let heights = members.iter().map(|&i| objects[i].1.1 + GAP).sum::<i32>();
        (width, heights)
    };
    let tallest = columns.values().map(|m| extent(m).1).max().unwrap_or(0);
    let mut x = MARGIN;
    for members in columns.into_values() {
        let (width, heights) = extent(&members);
        // Every column in the middle, so that lines are short.
        let mut y = MARGIN + (tallest - heights) / 2;
        for i in members {
            let (object, size) = objects[i];
            tiles.push(Tile {
                object,
                x,
                y: y / 8 * 8,
                width: size.0,
                height: size.1,
            });
            y += size.1 + GAP;
        }
        x += width + REACH;
    }
    let top = tallest;
    let mut others: Vec<Tile> = Vec::new();
    for i in (0..objects.len()).filter(|i| !is_linked(*i)) {
        let (object, size) = objects[i];
        let room = (height - top).max(HEIGHT + 2 * MARGIN);
        let place = free_place(&others, room, size);
        let tile = Tile {
            object,
            x: place.0,
            y: place.1,
            width: size.0,
            height: size.1,
        };
        others.push(tile);
        tiles.push(Tile {
            y: place.1 + top,
            ..tile
        });
    }
    tiles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ObjectId {
        ObjectId { bytes: [n; 16] }
    }

    fn check(tiles: &[Tile]) {
        for (i, a) in tiles.iter().enumerate() {
            assert!(a.x % 8 == 0 && a.y % 8 == 0, "{a:?}");
            for b in &tiles[..i] {
                assert!(!overlaps(a, b), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn new_objects_find_a_free_place() {
        let mut tiles = Vec::new();
        for n in 0..40 {
            let (x, y) = free_place(&tiles, 400, SMALLEST);
            assert!(y + HEIGHT <= 400);
            tiles.push(Tile::small(id(n), (x, y)));
        }
        check(&tiles);
        // One that the user has moved between two places blocks both.
        let moved = Tile::small(id(1), (60, 40));
        let found = free_place(&[moved], 400, SMALLEST);
        assert_eq!(found, (MARGIN, MARGIN + ROW));
        // There is always a place, however small the plane is.
        assert_eq!(free_place(&[], 0, SMALLEST), (MARGIN, MARGIN));
        assert_eq!(free_place(&[], 100, LARGEST), (MARGIN, MARGIN));
    }

    #[test]
    fn new_tiles_leave_large_ones_alone() {
        let large = Tile {
            width: 640,
            height: 480,
            ..Tile::small(id(1), (32, 32))
        };
        let mut tiles = vec![large];
        for n in 2..30 {
            let size = if n % 5 == 0 { (320, 200) } else { SMALLEST };
            let (x, y) = free_place(&tiles, 700, size);
            tiles.push(Tile {
                width: size.0,
                height: size.1,
                ..Tile::small(id(n), (x, y))
            });
        }
        check(&tiles);
    }

    #[test]
    fn large_tiles_are_put_in_order_without_overlap() {
        let size = |n: u8| match n % 3 {
            0 => (480, 360),
            1 => (320, 208),
            _ => SMALLEST,
        };
        let objects: Vec<_> = (0..20).map(|n| (id(n), size(n))).collect();
        let links = [
            (id(0), id(1)),
            (id(0), id(2)),
            (id(2), id(3)),
            (id(4), id(3)),
        ];
        let tiles = arrange(&objects, &links, 800);
        assert_eq!(tiles.len(), 20);
        check(&tiles);
        for (object, size) in objects {
            let tile = tiles.iter().find(|tile| tile.object == object);
            assert_eq!(tile.map(Tile::size), Some(size));
        }
    }

    fn all(count: u8) -> Vec<(ObjectId, (i32, i32))> {
        (0..count).map(|n| (id(n), SMALLEST)).collect()
    }

    #[test]
    fn relations_lead_to_the_right() {
        let objects = all(7);
        let links = [
            (id(0), id(1)),
            (id(1), id(2)),
            (id(3), id(1)),
            (id(1), id(9)),
        ];
        let tiles = arrange(&objects, &links, 600);
        assert_eq!(tiles.len(), 7);
        check(&tiles);
        let of = |n| tiles.iter().find(|tile| tile.object == id(n)).unwrap();
        assert!(of(0).x < of(1).x && of(1).x < of(2).x);
        assert_eq!(of(0).x, of(3).x);
        assert_eq!(of(1).y, of(2).y);
        assert!(of(4).y > of(3).y);
    }

    #[test]
    fn circles_come_to_an_end() {
        let objects = all(4);
        let links = [(id(0), id(1)), (id(1), id(0)), (id(2), id(2))];
        let tiles = arrange(&objects, &links, 600);
        assert_eq!(tiles.len(), 4);
        check(&tiles);
    }
}
