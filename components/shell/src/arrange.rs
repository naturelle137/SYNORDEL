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
/// Between related tiles, with room for the line and its name, and the least
/// of it where the plane is narrow.
const REACH: i32 = 176;
const NEAREST: i32 = 128;
/// Between groups, and between the rows of one.
const APART: i32 = 64;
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
#[cfg(test)]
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

/// Tiles of one group of related objects, around its own corner.
struct Block {
    tiles: Vec<Tile>,
    size: (i32, i32),
}

/// Orders objects for a plane of this size. Each group of related objects
/// stands together, from left to right as one leads to the other (`links`:
/// from, to), and in further rows where the plane is too narrow. The groups
/// fill the plane row by row; objects without relations follow below.
pub fn arrange(
    objects: &[(ObjectId, (i32, i32))],
    links: &[(ObjectId, ObjectId)],
    (width, height): (i32, i32),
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
    // Every object has the number of its group, the first one in it.
    let mut group: Vec<usize> = (0..objects.len()).collect();
    for _ in 0..objects.len() {
        let mut changed = false;
        for &(from, to) in &links {
            let first = group[from].min(group[to]);
            changed |= group[from] != first || group[to] != first;
            (group[from], group[to]) = (first, first);
        }
        if !changed {
            break;
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, first) in group.into_iter().enumerate() {
        groups.entry(first).or_default().push(i);
    }
    let room = (
        (width - 2 * MARGIN).max(WIDTH),
        (height - 2 * MARGIN).max(HEIGHT),
    );
    let (linked, single): (Vec<_>, Vec<_>) = groups.into_values().partition(|g| g.len() > 1);
    let linked = linked.iter().map(|g| block(objects, &depth, g, room));
    let single = single.iter().map(|g| block(objects, &depth, g, room));
    let mut tiles = Vec::with_capacity(objects.len());
    let top = pack(&mut tiles, linked, MARGIN, APART, room.0);
    let top = if top > MARGIN { top + APART } else { top };
    pack(&mut tiles, single, top, GAP, room.0);
    tiles
}

fn block(
    objects: &[(ObjectId, (i32, i32))],
    depth: &[usize],
    members: &[usize],
    room: (i32, i32),
) -> Block {
    let mut levels: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &i in members {
        levels.entry(depth[i]).or_default().push(i);
    }
    // A column higher than the plane is continued beside itself.
    struct Column {
        members: Vec<usize>,
        size: (i32, i32),
        /// It continues the one before.
        more: bool,
    }
    let mut columns: Vec<Column> = Vec::new();
    for level in levels.into_values() {
        for (n, i) in level.into_iter().enumerate() {
            let (w, h) = objects[i].1;
            match columns.last_mut() {
                Some(column) if n > 0 && column.size.1 + GAP + h <= room.1 => {
                    column.members.push(i);
                    column.size = (column.size.0.max(w), column.size.1 + GAP + h);
                }
                _ => columns.push(Column {
                    members: Vec::from([i]),
                    size: (w, h),
                    more: n > 0,
                }),
            }
        }
    }
    // Narrower room for the names of the lines before anything is wrapped.
    let widths: i32 = columns.iter().map(|c| c.size.0).sum();
    let steps = columns.iter().skip(1).filter(|c| !c.more).count() as i32;
    let beside: i32 = columns.iter().skip(1).filter(|c| c.more).count() as i32 * GAP;
    let reach = match steps {
        0 => REACH,
        steps => ((room.0 - widths - beside) / steps / 8 * 8).clamp(NEAREST, REACH),
    };
    // Columns of a row with their places from its left end.
    struct Row {
        columns: Vec<(i32, Column)>,
        size: (i32, i32),
    }
    let mut rows: Vec<Row> = Vec::new();
    for column in columns {
        let gap = if column.more { GAP } else { reach };
        let (w, h) = column.size;
        match rows.last_mut() {
            Some(row) if row.size.0 + gap + w <= room.0 => {
                let x = row.size.0 + gap;
                row.size = (x + w, row.size.1.max(h));
                row.columns.push((x, column));
            }
            _ => rows.push(Row {
                columns: Vec::from([(0, column)]),
                size: (w, h),
            }),
        }
    }
    let mut out = Block {
        tiles: Vec::with_capacity(members.len()),
        size: (0, 0),
    };
    let mut top = 0;
    for Row { columns, size } in rows {
        let (wide, high) = size;
        for (x, column) in columns {
            // Every column in the middle, so that lines are short.
            let mut y = top + (high - column.size.1) / 16 * 8;
            for i in column.members {
                let (object, size) = objects[i];
                out.tiles.push(Tile {
                    object,
                    x,
                    y,
                    width: size.0,
                    height: size.1,
                });
                y += size.1 + GAP;
            }
        }
        out.size = (out.size.0.max(wide), top + high);
        top += high + APART;
    }
    out
}

/// Puts blocks into rows of the given width from `top` down, each into the
/// first row with room for it. Returns where the last row ends.
fn pack(
    tiles: &mut Vec<Tile>,
    blocks: impl Iterator<Item = Block>,
    top: i32,
    gap: i32,
    width: i32,
) -> i32 {
    // Top, height and used width of each row.
    let mut rows: Vec<(i32, i32, i32)> = Vec::new();
    for block in blocks {
        let (w, h) = block.size;
        let last = rows.len().wrapping_sub(1);
        let found = rows
            .iter()
            .enumerate()
            .position(|(at, row)| row.2 + gap + w <= width && (h <= row.1 || at == last));
        let (x, y) = match found {
            Some(at) => {
                let row = &mut rows[at];
                let x = row.2 + gap;
                (row.1, row.2) = (row.1.max(h), x + w);
                (x, row.0)
            }
            None => {
                let y = rows.last().map_or(top, |row| row.0 + row.1 + gap);
                rows.push((y, h, w));
                (0, y)
            }
        };
        tiles.extend(block.tiles.into_iter().map(|tile| Tile {
            x: MARGIN + x + tile.x,
            y: y + tile.y,
            ..tile
        }));
    }
    rows.last().map_or(top, |row| row.0 + row.1)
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
        let tiles = arrange(&objects, &links, (1224, 800));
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
        let tiles = arrange(&objects, &links, (1224, 600));
        assert_eq!(tiles.len(), 7);
        check(&tiles);
        let of = |n| tiles.iter().find(|tile| tile.object == id(n)).unwrap();
        assert!(of(0).x < of(1).x && of(1).x < of(2).x);
        assert_eq!(of(0).x, of(3).x);
        assert_eq!(of(1).y, of(2).y);
        // What has no relations stands below the group, side by side.
        assert!(of(4).y >= of(3).y + HEIGHT + APART);
        assert_eq!(of(4).y, of(6).y);
    }

    #[test]
    fn groups_stand_together_within_the_width() {
        let size = |n: u8| match n % 3 {
            0 => (480, 360),
            1 => (320, 208),
            _ => SMALLEST,
        };
        let objects: Vec<_> = (0..24).map(|n| (id(n), size(n))).collect();
        // A chain, a hub with many ends and two pairs.
        let mut links = vec![(id(0), id(1)), (id(1), id(2)), (id(2), id(3))];
        links.push((id(3), id(4)));
        links.extend((6..16).map(|n| (id(5), id(n))));
        links.extend([(id(16), id(17)), (id(18), id(19))]);
        for width in [600, 800, 1224, 1544] {
            let tiles = arrange(&objects, &links, (width, 736));
            assert_eq!(tiles.len(), objects.len());
            check(&tiles);
            for tile in &tiles {
                assert!(tile.x >= MARGIN, "{tile:?}");
                assert!(tile.x + tile.width <= width - MARGIN, "{width} {tile:?}");
            }
            // Nothing that belongs elsewhere stands inside a group.
            let of = |n| *tiles.iter().find(|tile| tile.object == id(n)).unwrap();
            let around = |group: &[u8]| {
                let tiles: Vec<Tile> = group.iter().map(|&n| of(n)).collect();
                let left = tiles.iter().map(|t| t.x).min().unwrap();
                let top = tiles.iter().map(|t| t.y).min().unwrap();
                let right = tiles.iter().map(|t| t.x + t.width).max().unwrap();
                let bottom = tiles.iter().map(|t| t.y + t.height).max().unwrap();
                Tile {
                    width: right - left,
                    height: bottom - top,
                    ..Tile::small(id(99), (left, top))
                }
            };
            let hub: Vec<u8> = (5..16).collect();
            let groups: [&[u8]; 4] = [&[0, 1, 2, 3, 4], &hub, &[16, 17], &[18, 19]];
            for (i, group) in groups.iter().enumerate() {
                let own = around(group);
                for other in 0..24u8 {
                    if !group.contains(&other) {
                        assert!(!overlaps(&own, &of(other)), "{width} {i} {other}");
                    }
                }
            }
        }
    }

    #[test]
    fn circles_come_to_an_end() {
        let objects = all(4);
        let links = [(id(0), id(1)), (id(1), id(0)), (id(2), id(2))];
        let tiles = arrange(&objects, &links, (1224, 600));
        assert_eq!(tiles.len(), 4);
        check(&tiles);
    }
}
