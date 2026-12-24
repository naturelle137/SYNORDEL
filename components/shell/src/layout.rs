//! What a context remembers in the store: where its tiles lie and which views
//! were open. Both are properties of the context object, a line for each
//! entry. Lines nobody understands are left out, so a damaged or newer value
//! costs an arrangement and nothing else.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::{ObjectId, Rect};
use synordel_appkit::values::{object_id, parse_object_id};

/// First line of both values.
const VERSION: &str = "1";
/// Places kept, those of the tiles moved last; properties of an object have
/// 40 KiB together.
pub const TILES: usize = 400;
const VIEWS: usize = 64;
/// Positions beyond any display.
const FAR: i32 = 1 << 15;

/// Place of an object on the plane, logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub object: ObjectId,
    pub x: i32,
    pub y: i32,
}

/// A view that was open, from the bottom to the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub component: String,
    pub object: Option<ObjectId>,
    /// Device pixels.
    pub frame: Rect,
    pub minimized: bool,
    pub maximized: bool,
}

fn lines(value: &[u8]) -> impl Iterator<Item = &str> {
    let text = core::str::from_utf8(value).unwrap_or("");
    let mut lines = text.lines();
    let known = lines.next() == Some(VERSION);
    lines.filter(move |_| known)
}

pub fn read_tiles(value: &[u8]) -> Vec<Tile> {
    let tile = |line: &str| {
        let mut words = line.split(' ');
        let object = parse_object_id(words.next()?)?;
        let mut place = || Some(words.next()?.parse::<i32>().ok()?.clamp(-FAR, FAR));
        Some(Tile {
            object,
            x: place()?,
            y: place()?,
        })
    };
    let mut tiles: Vec<Tile> = Vec::new();
    for tile in lines(value).take(TILES).filter_map(tile) {
        if tiles.iter().all(|other| other.object != tile.object) {
            tiles.push(tile);
        }
    }
    tiles
}

pub fn write_tiles(tiles: &[Tile]) -> Vec<u8> {
    let mut out = String::from(VERSION);
    for tile in &tiles[tiles.len().saturating_sub(TILES)..] {
        let id = object_id(&tile.object);
        out.push_str(&format!("\n{id} {} {}", tile.x, tile.y));
    }
    out.into_bytes()
}

pub fn read_views(value: &[u8]) -> Vec<View> {
    let view = |line: &str| {
        let mut words = line.split(' ');
        let component = words.next().filter(|name| !name.is_empty())?;
        let object = match words.next()? {
            "-" => None,
            id => Some(parse_object_id(id)?),
        };
        let mut number = || words.next()?.parse::<i32>().ok();
        let (x, y) = (number()?.clamp(-FAR, FAR), number()?.clamp(-FAR, FAR));
        let mut length = || u32::try_from(number()?.clamp(0, FAR)).ok();
        let (width, height) = (length()?, length()?);
        let state = words.next()?;
        Some(View {
            component: component.into(),
            object,
            frame: Rect {
                x,
                y,
                width,
                height,
            },
            minimized: state.contains('m'),
            maximized: state.contains('M'),
        })
    };
    lines(value).take(VIEWS).filter_map(view).collect()
}

pub fn write_views(views: &[View]) -> Vec<u8> {
    let mut out = String::from(VERSION);
    for view in views.iter().take(VIEWS) {
        let id = view.object.as_ref().map_or_else(|| "-".into(), object_id);
        let state = match (view.minimized, view.maximized) {
            (false, false) => "-",
            (true, false) => "m",
            (false, true) => "M",
            (true, true) => "mM",
        };
        let Rect {
            x,
            y,
            width,
            height,
        } = view.frame;
        let component = &view.component;
        out.push_str(&format!(
            "\n{component} {id} {x} {y} {width} {height} {state}"
        ));
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn id(n: u8) -> ObjectId {
        ObjectId { bytes: [n; 16] }
    }

    #[test]
    fn both_survive_the_store() {
        let tile = |n, x, y| Tile {
            object: id(n),
            x,
            y,
        };
        let tiles = vec![tile(1, 32, -8), tile(200, 1024, 640)];
        assert_eq!(read_tiles(&write_tiles(&tiles)), tiles);
        let view = |object, minimized, maximized| View {
            component: "note".into(),
            object,
            frame: Rect {
                x: -20,
                y: 40,
                width: 900,
                height: 620,
            },
            minimized,
            maximized,
        };
        let views = vec![
            view(None, false, false),
            view(Some(id(7)), true, false),
            view(Some(id(8)), false, true),
            view(Some(id(8)), true, true),
        ];
        assert_eq!(read_views(&write_views(&views)), views);
        assert!(read_tiles(&write_tiles(&[])).is_empty());
    }

    #[test]
    fn nonsense_is_left_out() {
        let good = "01010101010101010101010101010101";
        let text = format!("1\n{good} 5 6\nx\n{good} 9 9\n{good}\n{good} a 1\n\n");
        let tiles = read_tiles(text.as_bytes());
        assert_eq!(tiles.len(), 1);
        assert_eq!((tiles[0].x, tiles[0].y), (5, 6));
        let far = format!("1\n{good} 99999999 -99999999");
        assert_eq!(read_tiles(far.as_bytes())[0].x, FAR);
        for value in [&b""[..], b"2\nabc", b"\xff\xfe", b"1"] {
            assert!(read_tiles(value).is_empty() && read_views(value).is_empty());
        }
        let views = format!("1\nnote - 1 2 3 4\nnote - 1 2 -3 4 -\nnote {good}0 1 2 3 4 -\n");
        let views = read_views(views.as_bytes());
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].frame.width, 0);
    }
}
