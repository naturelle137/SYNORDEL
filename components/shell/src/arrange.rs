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
const MARGIN: i32 = 32;
const GAP: i32 = 24;
/// Between related tiles, with room for the line and its name.
const REACH: i32 = 176;
const ROW: i32 = HEIGHT + GAP;
const COLUMN: i32 = WIDTH + GAP;

fn overlaps(a: (i32, i32), b: (i32, i32)) -> bool {
    (a.0 - b.0).abs() < WIDTH + 8 && (a.1 - b.1).abs() < HEIGHT + 8
}

/// The first free place of a plane of this height, column by column.
pub fn free_place(taken: &[Tile], height: i32) -> (i32, i32) {
    next_free_place(&mut 0, taken, height)
}

/// Like [`free_place`] for several tiles in a row: `from` is where the search
/// for the one before has ended.
pub fn next_free_place(from: &mut i32, taken: &[Tile], height: i32) -> (i32, i32) {
    let rows = ((height - 2 * MARGIN + GAP) / ROW).max(1);
    loop {
        let index = *from;
        let place = (MARGIN + index / rows * COLUMN, MARGIN + index % rows * ROW);
        if !taken.iter().any(|tile| overlaps((tile.x, tile.y), place)) {
            return place;
        }
        *from += 1;
    }
}

/// Orders objects. Those with relations stand from left to right as one leads
/// to the other (`links`: from, to); the others follow in columns.
pub fn arrange(objects: &[ObjectId], links: &[(ObjectId, ObjectId)], height: i32) -> Vec<Tile> {
    let index: BTreeMap<ObjectId, usize> = objects
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, index))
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
    let tallest = columns.values().map(Vec::len).max().unwrap_or(0) as i32;
    for (column, members) in columns.into_values().enumerate() {
        // Every column in the middle, so that lines are short.
        let free = (tallest - members.len() as i32) * ROW / 2;
        for (row, i) in members.into_iter().enumerate() {
            tiles.push(Tile {
                object: objects[i],
                x: MARGIN + column as i32 * (WIDTH + REACH),
                y: MARGIN + (free + row as i32 * ROW) / 8 * 8,
            });
        }
    }
    let top = tallest * ROW;
    let mut others = Vec::new();
    for i in (0..objects.len()).filter(|i| !is_linked(*i)) {
        let place = free_place(&others, (height - top).max(HEIGHT + 2 * MARGIN));
        let tile = Tile {
            object: objects[i],
            x: place.0,
            y: place.1,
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
                assert!(!overlaps((a.x, a.y), (b.x, b.y)), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn new_objects_find_a_free_place() {
        let mut tiles = Vec::new();
        for n in 0..40 {
            let (x, y) = free_place(&tiles, 400);
            assert!(y + HEIGHT <= 400);
            tiles.push(Tile {
                object: id(n),
                x,
                y,
            });
        }
        check(&tiles);
        // One that the user has moved between two places blocks both.
        let moved = Tile {
            object: id(1),
            x: 60,
            y: 40,
        };
        assert_eq!(free_place(&[moved], 400), (MARGIN, MARGIN + ROW));
        // There is always a place, however small the plane is.
        assert_eq!(free_place(&[], 0), (MARGIN, MARGIN));
    }

    #[test]
    fn relations_lead_to_the_right() {
        let objects: Vec<ObjectId> = (0..7).map(id).collect();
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
        let objects: Vec<ObjectId> = (0..4).map(id).collect();
        let links = [(id(0), id(1)), (id(1), id(0)), (id(2), id(2))];
        let tiles = arrange(&objects, &links, 600);
        assert_eq!(tiles.len(), 4);
        check(&tiles);
    }
}
